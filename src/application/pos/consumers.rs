//! Transactional outbox consumers that keep the drawers in step with QR Tables: a closed bill
//! enters the cash session of whoever settled it, and its later refunds leave a session.

use chrono::Utc;
use serde::Deserialize;
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use super::access::module_grants_allowed;
use super::movements::expected_cash_in;
use crate::domain::commerce::state_machine::CashSessionState;
use crate::domain::commercial::{CommercialCatalog, catalog};
use crate::domain::pos::CashMovementKind;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::domain_events::StoredEvent;
use crate::infrastructure::database::queries::{
    pos_movements, pos_operators, pos_refunds, pos_sessions, pos_table_bills, table_sessions,
};

#[derive(Deserialize)]
struct TableBillClosedPayload {
    session_id: String,
    total_centavos: i64,
}

#[derive(Deserialize)]
struct PaymentRefundedPayload {
    payment_id: String,
    refund_id: String,
}

pub async fn handle_table_bill_closed(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    handle_table_bill_closed_with_catalog(tx, event, catalog()).await
}

pub async fn handle_table_bill_closed_with_catalog(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    commercial_catalog: &CommercialCatalog,
) -> AppResult<()> {
    if !module_grants_allowed(commercial_catalog) {
        return Ok(());
    }
    let payload: TableBillClosedPayload = serde_json::from_str(&event.payload)
        .map_err(|_| AppError::Internal("invalid TableBillClosed payload".into()))?;
    if event.event_type != "TableBillClosed"
        || event.aggregate_type != "table_session"
        || event.event_version != 1
        || payload.session_id != event.aggregate_id
        || payload.total_centavos < 0
    {
        return Err(AppError::Internal(
            "invalid TableBillClosed envelope".into(),
        ));
    }

    // The dispatcher records one receipt per consumer and event, and the attribution is
    // unique per table session, so a second delivery changes nothing. A trigger marks the
    // payments it counts, and `late_payments` records the ones confirmed after it.
    let now = Utc::now().to_rfc3339();
    let settled_by =
        table_sessions::closed_by_account_in(tx, &event.establishment_id, &payload.session_id)
            .await?;

    let payments =
        pos_table_bills::load_payments_in(tx, &event.establishment_id, &payload.session_id).await?;

    let (cash_session_id, operator_id) = match settled_by.as_deref() {
        Some(account_id) => {
            // The drawer must have been open when the bill was settled and still be open now.
            let sid = pos_sessions::find_open_for_account_in(
                tx,
                &event.establishment_id,
                account_id,
                &event.occurred_at,
            )
            .await?;
            let oid = pos_operators::get_by_account(&mut **tx, &event.establishment_id, account_id)
                .await?
                .map(|op| op.id);
            (sid, oid)
        }
        None => (None, None),
    };

    let inserted = pos_table_bills::insert_in(
        tx,
        &Uuid::now_v7().to_string(),
        &event.establishment_id,
        &payload.session_id,
        cash_session_id.as_deref(),
        settled_by.as_deref(),
        payload.total_centavos,
        payments.cash_centavos,
        payments.pix_centavos,
        payments.card_centavos,
        &now,
    )
    .await?;
    if inserted {
        pos_refunds::insert_refunds_in_bill_in(
            tx,
            &event.establishment_id,
            &payload.session_id,
            None,
            &now,
        )
        .await?;
    }

    if inserted
        && let (Some(sid), Some(oid)) = (cash_session_id.as_deref(), operator_id.as_deref())
        && payments.cash_centavos > 0
    {
        pos_movements::insert_in(
            tx,
            pos_movements::NewCashMovement {
                id: &Uuid::now_v7().to_string(),
                establishment_id: &event.establishment_id,
                cash_session_id: sid,
                operator_id: oid,
                kind: CashMovementKind::CashSale.as_str(),
                amount_centavos: payments.cash_centavos,
                gross_centavos: payments.cash_centavos,
                change_centavos: 0,
                reason: "table_bill_closed",
                approved_by_account_id: None,
                reference_kind: Some("table_bill"),
                reference_id: Some(&payload.session_id),
                idempotency_key: None,
                created_at: &now,
            },
        )
        .await?;
    }

    Ok(())
}

pub async fn handle_payment_refunded(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    handle_payment_refunded_with_catalog(tx, event, catalog()).await
}

/// Takes the refund of an attributed table bill out of a drawer. Refunds of counter sales are
/// recorded by the sale itself, and one that comes before the attribution is netted by it.
pub async fn handle_payment_refunded_with_catalog(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    commercial_catalog: &CommercialCatalog,
) -> AppResult<()> {
    if !module_grants_allowed(commercial_catalog) {
        return Ok(());
    }
    let payload: PaymentRefundedPayload = serde_json::from_str(&event.payload)
        .map_err(|_| AppError::Internal("invalid PaymentRefunded payload".into()))?;
    if event.event_type != "PaymentRefunded"
        || event.aggregate_type != "order_payment"
        || event.event_version != 1
        || payload.payment_id != event.aggregate_id
    {
        return Err(AppError::Internal(
            "invalid PaymentRefunded envelope".into(),
        ));
    }
    let est_id = &event.establishment_id;
    let Some(refund) = pos_refunds::find_new_bill_refund_in(tx, est_id, &payload.refund_id).await?
    else {
        return Ok(());
    };

    let now = Utc::now().to_rfc3339();
    let session_id = refund_session_in(tx, est_id, &refund, &event.occurred_at).await?;
    if refund.method != "cash" {
        let session_id = session_id.as_deref();
        return pos_refunds::insert_bill_refund_in(tx, est_id, &refund, session_id, &now).await;
    }

    // Cash leaves a drawer in the name of an operator and never beyond what it holds. The
    // money is already with the customer, so what no drawer can take is listed in the report.
    let operator = match refund.refunded_by_account_id.as_deref() {
        Some(account_id) => pos_operators::get_by_account(&mut **tx, est_id, account_id).await?,
        None => None,
    };
    let drawer = match (session_id, operator) {
        (Some(session_id), Some(operator))
            if expected_cash_in(tx, est_id, &session_id).await? >= refund.amount_centavos =>
        {
            Some((session_id, operator.id))
        }
        _ => None,
    };
    let drawer_id = drawer.as_ref().map(|(session_id, _)| session_id.as_str());
    pos_refunds::insert_bill_refund_in(tx, est_id, &refund, drawer_id, &now).await?;
    if let Some((session_id, operator_id)) = &drawer {
        pos_movements::insert_in(
            tx,
            pos_movements::NewCashMovement {
                id: &Uuid::now_v7().to_string(),
                establishment_id: est_id,
                cash_session_id: session_id,
                operator_id,
                kind: CashMovementKind::CashRefund.as_str(),
                amount_centavos: refund.amount_centavos,
                gross_centavos: refund.amount_centavos,
                change_centavos: 0,
                reason: "table_bill_refund",
                approved_by_account_id: None,
                reference_kind: Some("order_refund"),
                reference_id: Some(&refund.order_id),
                idempotency_key: None,
                created_at: &now,
            },
        )
        .await?;
    }
    Ok(())
}

/// Same order as a counter refund: the session that took the payment while it is open, then
/// the one that whoever refunded had open at the time.
async fn refund_session_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    refund: &pos_refunds::BillRefund,
    refunded_at: &str,
) -> AppResult<Option<String>> {
    if let Some(session_id) = refund.payment_cash_session_id.as_deref() {
        let open = pos_sessions::get(&mut **tx, establishment_id, session_id)
            .await?
            .is_some_and(|session| session.state == CashSessionState::Open.as_str());
        if open {
            return Ok(Some(session_id.to_owned()));
        }
    }
    let Some(account_id) = refund.refunded_by_account_id.as_deref() else {
        return Ok(None);
    };
    pos_sessions::find_open_for_account_in(tx, establishment_id, account_id, refunded_at).await
}
