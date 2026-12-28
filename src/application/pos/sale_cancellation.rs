//! Cancellation of counter sales that are not completed yet.

use chrono::Utc;
use sqlx::{Sqlite, SqlitePool, Transaction};

use super::access::{authorize_op, ledger_actor_in};
use super::receipts::{self, ReceiptSnapshot};
use super::sale_refunds::{RefundCommand, record_refund_in, tender_balances_in};
use super::stock;
use crate::application::commerce::order_transitions;
use crate::application::entitlements::Enforcement;
use crate::domain::commerce::order::{
    CancelReason, OrderAction, OrderEventContext, TransitionOrder,
};
use crate::domain::commerce::order_payment::RefundReason;
use crate::domain::commerce::state_machine::{OrderPaymentState, OrderState};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::ReceiptKind;
use crate::domain::pos::refunds::allocate_cancellation;
use crate::error::{AppError, AppResult};
use crate::i18n::Locale;
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{order_payments, orders, pos_receipts, pos_sales};
use crate::infrastructure::events::dispatcher::notify_committed;

pub struct CancelSaleInput<'a> {
    pub establishment_id: &'a str,
    pub order_id: &'a str,
    pub actor_account_id: &'a str,
    pub actor_role: MemberRole,
    pub locale: Locale,
    pub reason: CancelReason,
    /// Session that gives the money back, as in [`super::sale_refunds::RefundSaleInput`].
    pub cash_session_id: Option<&'a str>,
}

/// Cancels a counter sale (`accepted`/`preparing`/`ready -> cancelled`), refunds what its
/// payment still holds, reverses stock, and returns the id of the cancellation receipt.
pub async fn cancel_sale(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    input: CancelSaleInput<'_>,
) -> AppResult<String> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        input.establishment_id,
        input.actor_role,
        Operation::PosSaleCancel,
    )
    .await?;

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let sale = pos_sales::get_by_order(&mut *tx, input.establishment_id, input.order_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let order = orders::get(&mut *tx, input.establishment_id, input.order_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if order.state == OrderState::Completed {
        return Err(AppError::Conflict("pos.error.completed_must_refund"));
    }

    let ledger_actor =
        ledger_actor_in(&mut tx, input.establishment_id, input.actor_account_id).await?;
    order_transitions::transition_in(
        &mut tx,
        input.establishment_id,
        input.order_id,
        TransitionOrder {
            expected_state: order.state,
            expected_version: order.version,
            action: OrderAction::Cancel {
                reason: input.reason,
            },
            actor: ledger_actor,
            actor_account_id: Some(input.actor_account_id),
            event_context: OrderEventContext::default(),
        },
        now,
    )
    .await?;

    let payment = order_payments::current(&mut *tx, input.establishment_id, input.order_id)
        .await?
        .filter(|payment| {
            matches!(
                payment.state,
                OrderPaymentState::Confirmed | OrderPaymentState::PartiallyRefunded
            ) && payment.amount_centavos > payment.refunded_centavos
        });
    if let Some(payment) = payment {
        let balances = tender_balances_in(&mut tx, input.establishment_id, input.order_id).await?;
        let remaining = payment.amount_centavos - payment.refunded_centavos;
        let parts = allocate_cancellation(&balances, remaining)
            .ok_or_else(|| AppError::Internal("sale tenders do not cover its payment".into()))?;
        record_refund_in(
            &mut tx,
            RefundCommand {
                establishment_id: input.establishment_id,
                payment: &payment,
                parts: &parts,
                explicit_session_id: input.cash_session_id,
                sale_session_id: &sale.cash_session_id,
                actor_account_id: input.actor_account_id,
                reason: RefundReason::OrderCancelled,
                movement_reason: "sale_cancelled_refund",
            },
            now,
        )
        .await?;
    }

    stock::reverse_sale_in(
        &mut tx,
        input.establishment_id,
        input.order_id,
        input.actor_account_id,
        &now_str,
    )
    .await?;

    let mut snapshot = sale_snapshot_in(&mut tx, input.establishment_id, input.order_id).await?;
    let (receipt_id, _) = receipts::issue_in(
        &mut tx,
        input.establishment_id,
        input.order_id,
        ReceiptKind::Cancellation,
        input.locale,
        &mut snapshot,
        &now_str,
    )
    .await?;

    tx.commit().await?;
    notify_committed();
    Ok(receipt_id)
}

/// The cancellation receipt repeats the lines and tenders of the sale receipt, which is
/// written in the same transaction as the sale and never edited.
async fn sale_snapshot_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<ReceiptSnapshot> {
    let receipt = pos_receipts::get_by_order_kind(
        &mut **tx,
        establishment_id,
        order_id,
        ReceiptKind::Sale.as_str(),
    )
    .await?
    .ok_or_else(|| AppError::Internal("counter sale has no receipt".into()))?;
    serde_json::from_str(&receipt.snapshot_json)
        .map_err(|_| AppError::Internal("invalid stored receipt snapshot".into()))
}
