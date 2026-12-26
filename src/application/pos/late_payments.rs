//! Outbox consumer for the payments of a table confirmed after its bill was attributed: a bill
//! closed with a pending balance and paid later at the counter.

use chrono::Utc;
use serde::Deserialize;
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use super::access::module_grants_allowed;
use crate::domain::commercial::{CommercialCatalog, catalog};
use crate::domain::pos::CashMovementKind;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::domain_events::StoredEvent;
use crate::infrastructure::database::queries::{
    pos_bill_payments, pos_movements, pos_operators, pos_refunds, pos_sessions,
};

#[derive(Deserialize)]
struct PaymentConfirmedPayload {
    payment_id: String,
}

pub async fn handle_payment_confirmed(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    handle_payment_confirmed_with_catalog(tx, event, catalog()).await
}

/// Puts the payment in the session its confirmer had open, or in none, and the next closing
/// report lists it. A payment confirmed before the attribution is counted by it, whichever
/// event comes first, and counter sales record their own.
pub async fn handle_payment_confirmed_with_catalog(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    commercial_catalog: &CommercialCatalog,
) -> AppResult<()> {
    if !module_grants_allowed(commercial_catalog) {
        return Ok(());
    }
    let payload: PaymentConfirmedPayload = serde_json::from_str(&event.payload)
        .map_err(|_| AppError::Internal("invalid PaymentConfirmed payload".into()))?;
    if event.event_type != "PaymentConfirmed"
        || event.aggregate_type != "order_payment"
        || event.event_version != 1
        || payload.payment_id != event.aggregate_id
    {
        return Err(AppError::Internal(
            "invalid PaymentConfirmed envelope".into(),
        ));
    }
    let est_id = &event.establishment_id;
    let Some(payment) = pos_bill_payments::find_late_in(tx, est_id, &payload.payment_id).await?
    else {
        return Ok(());
    };

    let now = Utc::now().to_rfc3339();
    let drawer = match payment.confirmed_by_account_id.as_deref() {
        Some(account_id) => {
            let session =
                pos_sessions::find_open_for_account_in(tx, est_id, account_id, &event.occurred_at)
                    .await?;
            let operator = pos_operators::get_by_account(&mut **tx, est_id, account_id).await?;
            session.zip(operator)
        }
        None => None,
    };
    let session_id = drawer.as_ref().map(|(session_id, _)| session_id.as_str());
    pos_bill_payments::insert_late_in(tx, est_id, &payment, session_id, &event.occurred_at, &now)
        .await?;
    // The amount is net of the refunds made meanwhile, whose own events are then skipped.
    pos_refunds::insert_refunds_in_bill_in(
        tx,
        est_id,
        &payment.table_session_id,
        Some(&payment.payment_id),
        &now,
    )
    .await?;
    if let Some((session_id, operator)) = &drawer
        && payment.method == "cash"
        && payment.amount_centavos > 0
    {
        pos_movements::insert_in(
            tx,
            pos_movements::NewCashMovement {
                id: &Uuid::now_v7().to_string(),
                establishment_id: est_id,
                cash_session_id: session_id,
                operator_id: &operator.id,
                kind: CashMovementKind::CashSale.as_str(),
                amount_centavos: payment.amount_centavos,
                gross_centavos: payment.amount_centavos,
                change_centavos: 0,
                reason: "table_late_payment",
                approved_by_account_id: None,
                reference_kind: Some("order"),
                reference_id: Some(&payment.order_id),
                idempotency_key: None,
                created_at: &now,
            },
        )
        .await?;
    }
    Ok(())
}
