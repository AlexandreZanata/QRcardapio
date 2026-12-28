//! Counter sale refunds over the single Commerce Core payment, with their tender rows and
//! drawer movement.

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use super::access::{authorize_op, ledger_actor_in, require_operator};
use super::movements::ensure_cash_available_in;
use crate::application::commerce::payments;
use crate::application::entitlements::Enforcement;
use crate::domain::commerce::order::OrderEventContext;
use crate::domain::commerce::order_payment::{OrderPayment, PaymentOperation, RefundReason};
use crate::domain::commerce::state_machine::{CashSessionState, OrderState};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::CashMovementKind;
use crate::domain::pos::refunds::{RefundPart, TenderBalance, allocate_refund, cash_centavos};
use crate::domain::pos::tenders::TenderMethod;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    order_payments, orders, pos_movements, pos_sales, pos_sessions, pos_tenders,
};
use crate::infrastructure::events::dispatcher::notify_committed;

pub struct RefundSaleInput<'a> {
    pub establishment_id: &'a str,
    pub order_id: &'a str,
    pub actor_account_id: &'a str,
    pub actor_role: MemberRole,
    pub method: TenderMethod,
    pub amount_centavos: i64,
    pub reason: RefundReason,
    /// Payment version the operator saw, so a repeated submission never refunds twice.
    pub expected_payment_version: i64,
    /// Session where the refund is made. Defaults to the session of the sale while it is open,
    /// then to the open session of the operator.
    pub cash_session_id: Option<&'a str>,
}

/// Refunds part or all of a completed counter sale. A cash refund leaves an `open` drawer
/// that holds the amount, and appends a `cash_refund` movement.
pub async fn refund_sale(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    input: RefundSaleInput<'_>,
) -> AppResult<String> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        input.establishment_id,
        input.actor_role,
        Operation::PosSaleRefund,
    )
    .await?;
    if input.amount_centavos <= 0 {
        return Err(AppError::Validation("pos.error.invalid_amount"));
    }

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let sale = pos_sales::get_by_order(&mut *tx, input.establishment_id, input.order_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let order = orders::get(&mut *tx, input.establishment_id, input.order_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if order.state != OrderState::Completed {
        return Err(AppError::Conflict("pos.error.refund_requires_completed"));
    }
    let payment = order_payments::current(&mut *tx, input.establishment_id, input.order_id)
        .await?
        .filter(|payment| payment.version == input.expected_payment_version)
        .ok_or(AppError::Conflict("commerce.payment_state_conflict"))?;
    if input.amount_centavos > payment.amount_centavos - payment.refunded_centavos {
        return Err(AppError::Validation("commerce.invalid_refund_amount"));
    }

    let balances = tender_balances_in(&mut tx, input.establishment_id, input.order_id).await?;
    let parts = allocate_refund(&balances, input.method, input.amount_centavos);
    let refund_id = record_refund_in(
        &mut tx,
        RefundCommand {
            establishment_id: input.establishment_id,
            payment: &payment,
            parts: &parts,
            explicit_session_id: input.cash_session_id,
            sale_session_id: &sale.cash_session_id,
            actor_account_id: input.actor_account_id,
            reason: input.reason,
            movement_reason: "counter_refund",
        },
        Utc::now(),
    )
    .await?;

    tx.commit().await?;
    notify_committed();
    Ok(refund_id)
}

pub(super) struct RefundCommand<'a> {
    pub establishment_id: &'a str,
    pub payment: &'a OrderPayment,
    pub parts: &'a [RefundPart],
    pub explicit_session_id: Option<&'a str>,
    pub sale_session_id: &'a str,
    pub actor_account_id: &'a str,
    pub reason: RefundReason,
    pub movement_reason: &'a str,
}

/// Records one Commerce Core refund for the sum of `parts`, one row per part, and one drawer
/// movement for the cash among them. Every part belongs to the session open where the refund
/// is made, because that shift gives the money back whatever the method. Only cash requires
/// one: a Pix or card refund without a session is listed as unattributed.
pub(super) async fn record_refund_in(
    tx: &mut Transaction<'_, Sqlite>,
    command: RefundCommand<'_>,
    now: DateTime<Utc>,
) -> AppResult<String> {
    let cash = cash_centavos(command.parts);
    let session_id = resolve_session_in(tx, &command, now).await?;
    let drawer = if cash > 0 {
        let session_id = session_id.as_deref().ok_or(AppError::Conflict(
            "pos.error.cash_session_required_for_cash_refund",
        ))?;
        let operator = require_operator(
            &mut **tx,
            command.establishment_id,
            command.actor_account_id,
        )
        .await?;
        ensure_cash_available_in(tx, command.establishment_id, session_id, cash).await?;
        Some((session_id, operator))
    } else {
        None
    };

    let total = command.parts.iter().map(|part| part.amount_centavos).sum();
    let ledger_actor =
        ledger_actor_in(tx, command.establishment_id, command.actor_account_id).await?;
    let (_, refund) = payments::refund_in(
        tx,
        PaymentOperation {
            establishment_id: command.establishment_id,
            order_id: &command.payment.order_id,
            payment_id: &command.payment.id,
            expected_version: command.payment.version,
            actor: ledger_actor,
            actor_account_id: command.actor_account_id,
            event_context: OrderEventContext::default(),
        },
        total,
        command.reason,
        now,
    )
    .await?;

    let created_at = now.to_rfc3339();
    for part in command.parts {
        pos_tenders::insert_refund_in(
            tx,
            pos_tenders::NewTenderRefund {
                id: &Uuid::now_v7().to_string(),
                establishment_id: command.establishment_id,
                order_id: &command.payment.order_id,
                payment_refund_id: &refund.id,
                tender_id: part.tender_id.as_deref(),
                method: part.method.as_str(),
                amount_centavos: part.amount_centavos,
                cash_session_id: session_id.as_deref(),
                actor_account_id: command.actor_account_id,
                created_at: &created_at,
            },
        )
        .await?;
    }
    if let Some((session_id, operator)) = drawer {
        pos_movements::insert_in(
            tx,
            pos_movements::NewCashMovement {
                id: &Uuid::now_v7().to_string(),
                establishment_id: command.establishment_id,
                cash_session_id: session_id,
                operator_id: &operator.id,
                kind: CashMovementKind::CashRefund.as_str(),
                amount_centavos: cash,
                gross_centavos: cash,
                change_centavos: 0,
                reason: command.movement_reason,
                approved_by_account_id: None,
                reference_kind: Some("order_refund"),
                reference_id: Some(&command.payment.order_id),
                idempotency_key: None,
                created_at: &created_at,
            },
        )
        .await?;
    }
    Ok(refund.id)
}

pub(super) async fn tender_balances_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<TenderBalance>> {
    pos_tenders::list_for_order(&mut **tx, establishment_id, order_id)
        .await?
        .into_iter()
        .map(|tender| {
            Ok(TenderBalance {
                method: TenderMethod::parse(&tender.method)
                    .ok_or_else(|| AppError::Internal("invalid stored tender method".into()))?,
                remaining_centavos: tender.amount_centavos - tender.refunded_centavos,
                tender_id: tender.id,
            })
        })
        .collect()
}

/// Picks the open session where the refund is made. It never takes the register of someone
/// else unless the operator named it or the sale was made there.
async fn resolve_session_in(
    tx: &mut Transaction<'_, Sqlite>,
    command: &RefundCommand<'_>,
    now: DateTime<Utc>,
) -> AppResult<Option<String>> {
    let establishment_id = command.establishment_id;
    let is_open =
        |session: &pos_sessions::PosCashSession| session.state == CashSessionState::Open.as_str();
    if let Some(session_id) = command.explicit_session_id {
        let session = pos_sessions::get(&mut **tx, establishment_id, session_id)
            .await?
            .ok_or(AppError::NotFound("error.not_found"))?;
        if !is_open(&session) {
            return Err(AppError::Conflict("pos.error.session_not_open"));
        }
        return Ok(Some(session.id));
    }
    let of_sale = pos_sessions::get(&mut **tx, establishment_id, command.sale_session_id)
        .await?
        .filter(is_open);
    if let Some(session) = of_sale {
        return Ok(Some(session.id));
    }
    pos_sessions::find_open_for_account_in(
        tx,
        establishment_id,
        command.actor_account_id,
        &now.to_rfc3339(),
    )
    .await
}
