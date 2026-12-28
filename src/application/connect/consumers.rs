//! Outbox consumer that queues QR Connect webhook deliveries.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use crate::application::entitlements::{Enforcement, resolve_capability_with_catalog};
use crate::domain::billing::billing_date;
use crate::domain::commercial::{CommercialCatalog, catalog};
use crate::domain::connect::{is_consumed_webhook_event, next_delivery_deadline_ms};
use crate::domain::entitlements::{Capability, OperationalStatus};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::connect_deliveries::{self, NewDelivery};
use crate::infrastructure::database::queries::domain_events::StoredEvent;
use crate::infrastructure::database::queries::{connect_webhooks, entitlements as ent_queries};
use crate::infrastructure::events::dispatcher::Handler;

/// Name of the outbox consumer, which also keys its checkpoint.
pub const NAME: &str = "connect.webhooks";

pub const PRODUCTION: Enforcement = Enforcement::Enforced {
    environment: "production",
};
const SANDBOX: Enforcement = Enforcement::Enforced {
    environment: "sandbox",
};

/// Handler for the way this deployment bills. Outbox handlers are plain functions and cannot carry
/// the mode, so each mode has its own.
pub fn handler(enforcement: Enforcement) -> Handler {
    match enforcement {
        Enforcement::NotEnforced => {
            |tx, event| Box::pin(enqueue(tx, event, Enforcement::NotEnforced))
        }
        SANDBOX => |tx, event| Box::pin(enqueue(tx, event, SANDBOX)),
        Enforcement::Enforced { .. } => |tx, event| Box::pin(enqueue(tx, event, PRODUCTION)),
    }
}

async fn enqueue(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    enforcement: Enforcement,
) -> AppResult<()> {
    enqueue_event_with_catalog(tx, event, catalog(), enforcement).await
}

/// Queues one delivery for each endpoint subscribed to the event, if Connect was available to the
/// establishment when it occurred. Never performs network calls inside the transaction.
pub async fn enqueue_event_with_catalog(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
) -> AppResult<()> {
    if !is_consumed_webhook_event(&event.event_type) {
        return Ok(());
    }
    let occurred_at = DateTime::parse_from_rfc3339(&event.occurred_at)
        .map(|dt| dt.to_utc())
        .unwrap_or_else(|_| Utc::now());
    let decision = resolve_capability_with_catalog(
        &mut **tx,
        commercial_catalog,
        enforcement,
        &event.establishment_id,
        Capability::ConnectWebhookManage,
        billing_date(occurred_at),
    )
    .await?;
    if !decision.is_allowed() {
        return Ok(());
    }
    let op_status = ent_queries::operational_status(&mut **tx, &event.establishment_id).await?;
    if OperationalStatus::parse(&op_status) != Some(OperationalStatus::Active) {
        return Ok(());
    }

    let endpoints = connect_webhooks::list_enabled_in(tx, &event.establishment_id).await?;
    if endpoints.is_empty() {
        return Ok(());
    }

    let envelope_json = envelope_json(event)?;

    let now = Utc::now();
    let now_ms = now.timestamp_millis();
    let now_str = now.to_rfc3339();
    let deadline_ms = next_delivery_deadline_ms(now_ms);

    for endpoint in endpoints {
        let subscribed: Vec<String> =
            serde_json::from_str(&endpoint.event_types_json).unwrap_or_default();
        if !subscribed.iter().any(|t| t == &event.event_type) {
            continue;
        }
        let delivery_id = Uuid::now_v7().to_string();
        connect_deliveries::enqueue_in(
            tx,
            &NewDelivery {
                id: &delivery_id,
                establishment_id: &event.establishment_id,
                endpoint_id: &endpoint.id,
                event_id: &event.event_id,
                event_seq: event.seq,
                event_type: &event.event_type,
                aggregate_type: &event.aggregate_type,
                aggregate_id: &event.aggregate_id,
                envelope_json: &envelope_json,
                next_attempt_at_ms: now_ms,
                first_attempt_deadline_ms: deadline_ms,
                created_at_ms: now_ms,
                now: &now_str,
            },
        )
        .await?;
    }
    Ok(())
}

/// Builds the contracted webhook event envelope JSON shared by webhooks and automations.
pub fn envelope_json(event: &StoredEvent) -> AppResult<String> {
    let payload: Value = serde_json::from_str(&event.payload)
        .map_err(|e| AppError::Internal(format!("invalid event payload json: {e}")))?;
    let envelope = json!({
        "event_id": event.event_id,
        "event_type": event.event_type,
        "event_version": event.event_version,
        "establishment_id": event.establishment_id,
        "aggregate_type": event.aggregate_type,
        "aggregate_id": event.aggregate_id,
        "correlation_id": event.correlation_id,
        "causation_id": event.causation_id,
        "occurred_at": event.occurred_at,
        "payload": payload,
    });
    serde_json::to_string(&envelope)
        .map_err(|e| AppError::Internal(format!("serialize webhook envelope: {e}")))
}
