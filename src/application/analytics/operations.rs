//! Second outbox consumer `analytics.operations`: preparation/delivery timings and closed POS
//! cash sessions. Runs separately from `analytics` so adding these event types backfills from
//! sequence 0 without losing history or breaking rollback (ADR-030).
//!
//! Replay from sequence 0 is harmless because `jobs::rebuild` clears
//! `analytics_duration_aggregates` and `analytics_cash_sessions` together with this consumer's
//! receipts, failures and checkpoint; normal execution commits each receipt atomically with the
//! aggregate write in the dispatcher's `BEGIN IMMEDIATE` transaction.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sqlx::{Sqlite, Transaction};

use super::bucket_at;
use crate::application::commerce::order_facts;
use crate::application::fleet::delivery_facts;
use crate::application::kitchen::ticket_facts;
use crate::application::pos::session_facts;
use crate::domain::analytics::operations::{DurationKind, measure_seconds};
use crate::domain::events::EventType;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::analytics_aggregates as aggregates;
use crate::infrastructure::database::queries::analytics_operations as ops;
use crate::infrastructure::database::queries::domain_events::StoredEvent;

pub const NAME: &str = "analytics.operations";
pub const EVENT_TYPES: &[EventType] = &[
    EventType::KitchenTicketReady,
    EventType::OrderReady,
    EventType::OrderCompleted,
    EventType::DeliveryCompleted,
    EventType::CashRegisterClosed,
];

#[derive(Deserialize)]
struct TicketReady {
    ticket_id: String,
}

#[derive(Deserialize)]
struct OrderEvent {
    order_id: String,
}

#[derive(Deserialize)]
struct DeliveryEvent {
    delivery_id: String,
}

#[derive(Deserialize)]
struct CashClosed {
    cash_session_id: String,
}

pub async fn handle(tx: &mut Transaction<'_, Sqlite>, event: &StoredEvent) -> AppResult<()> {
    let kind = EVENT_TYPES
        .iter()
        .copied()
        .find(|kind| kind.as_str() == event.event_type)
        .ok_or_else(|| AppError::Internal("unexpected analytics.operations event type".into()))?;
    if event.event_version != i64::from(kind.version()) {
        return Err(AppError::Internal("unsupported event version".into()));
    }
    let est = event.establishment_id.as_str();
    let zone = aggregates::time_zone(&mut **tx, est).await?;

    match kind {
        EventType::KitchenTicketReady => {
            let p: TicketReady = payload(event)?;
            let timing = ticket_facts::timing_in(tx, est, &p.ticket_id)
                .await?
                .ok_or_else(|| missing("kitchen ticket"))?;
            if let (Some(start), Some(end)) = (timing.started_at, timing.ready_at) {
                record_duration(
                    tx,
                    est,
                    zone.as_deref(),
                    DurationKind::TicketPrep,
                    &timing.station_id,
                    start,
                    end,
                )
                .await?;
            }
            Ok(())
        }
        EventType::OrderReady => {
            let p: OrderEvent = payload(event)?;
            let timing = order_facts::timing_in(tx, est, &p.order_id)
                .await?
                .ok_or_else(|| missing("order"))?;
            // Counter and scheduled orders count only when the kitchen moved them to preparing.
            // Same-instant counter sales and those advanced by hand without preparing_at stay out.
            let start = if timing.is_scheduled || timing.channel == "counter" {
                timing.preparing_at
            } else {
                timing.preparing_at.or(timing.accepted_at)
            };
            if let (Some(start), Some(end)) = (start, timing.ready_at) {
                record_duration(
                    tx,
                    est,
                    zone.as_deref(),
                    DurationKind::OrderPrep,
                    "",
                    start,
                    end,
                )
                .await?;
            }
            Ok(())
        }
        EventType::OrderCompleted => {
            let p: OrderEvent = payload(event)?;
            let timing = order_facts::timing_in(tx, est, &p.order_id)
                .await?
                .ok_or_else(|| missing("order"))?;
            if timing.fulfillment != "delivery" {
                return Ok(());
            }
            if let (Some(start), Some(end)) = (timing.ready_at, timing.completed_at) {
                record_duration(
                    tx,
                    est,
                    zone.as_deref(),
                    DurationKind::OrderDelivery,
                    "",
                    start,
                    end,
                )
                .await?;
            }
            Ok(())
        }
        EventType::DeliveryCompleted => {
            let p: DeliveryEvent = payload(event)?;
            let timing = delivery_facts::timing_in(tx, est, &p.delivery_id)
                .await?
                .ok_or_else(|| missing("delivery"))?;
            if let (Some(courier_id), Some(start), Some(end)) =
                (timing.courier_id, timing.picked_up_at, timing.delivered_at)
            {
                record_duration(
                    tx,
                    est,
                    zone.as_deref(),
                    DurationKind::CourierTrip,
                    &courier_id,
                    start,
                    end,
                )
                .await?;
            }
            Ok(())
        }
        EventType::CashRegisterClosed => {
            let p: CashClosed = payload(event)?;
            let facts = session_facts::closed_session_in(tx, est, &p.cash_session_id)
                .await?
                .ok_or_else(|| missing("cash session"))?;
            let opened_at = DateTime::parse_from_rfc3339(&facts.opened_at)
                .map_err(|_| AppError::Internal("invalid cash session opened_at".into()))?
                .with_timezone(&Utc);
            let business_date = bucket_at(opened_at, zone.as_deref())?.date;
            ops::record_cash_session_in(tx, est, business_date, &facts).await
        }
        _ => Err(AppError::Internal(
            "unexpected analytics.operations event type".into(),
        )),
    }
}

async fn record_duration(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    zone: Option<&str>,
    kind: DurationKind,
    subject_id: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<()> {
    let Some(seconds) = measure_seconds(start, end) else {
        return Ok(());
    };
    let bucket = bucket_at(end, zone)?;
    ops::add_duration_in(tx, establishment_id, bucket, kind, subject_id, seconds).await
}

fn payload<T: DeserializeOwned>(event: &StoredEvent) -> AppResult<T> {
    serde_json::from_str(&event.payload)
        .map_err(|_| AppError::Internal(format!("invalid {} payload", event.event_type)))
}

fn missing(record: &str) -> AppError {
    AppError::Internal(format!("the event refers to a missing {record}"))
}
