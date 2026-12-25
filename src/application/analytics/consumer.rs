//! Outbox consumer `analytics`. Each event is applied once: the dispatcher commits its
//! receipt in the same transaction as these increments.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sqlx::{Sqlite, Transaction};

use super::bucket_at;
use crate::application::commerce::order_facts;
use crate::application::loyalty::ledger_facts;
use crate::application::pos::tender_facts::{self, MethodAmounts};
use crate::domain::analytics::metrics::Sales;
use crate::domain::analytics::{Bucket, NO_METHOD};
use crate::domain::events::EventType;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::analytics_aggregates as aggregates;
use crate::infrastructure::database::queries::domain_events::StoredEvent;

pub const NAME: &str = "analytics";
/// Counter sales count through the order and payment events, so `PosSaleRegistered` is left out.
pub const EVENT_TYPES: &[EventType] = &[
    EventType::CatalogPublished,
    EventType::OrderCreated,
    EventType::OrderRejected,
    EventType::OrderCompleted,
    EventType::OrderCancelled,
    EventType::PaymentConfirmed,
    EventType::PaymentRefunded,
    EventType::LoyaltyPointsGranted,
    EventType::LoyaltyPointsReversed,
];

#[derive(Deserialize)]
struct OrderCreated {
    channel: String,
}

#[derive(Deserialize)]
struct OrderOutcome {
    order_id: String,
}

#[derive(Deserialize)]
struct PaymentConfirmed {
    payment_id: String,
    order_id: String,
    amount_centavos: i64,
    method: String,
}

#[derive(Deserialize)]
struct PaymentRefunded {
    payment_id: String,
    order_id: String,
    refund_id: String,
    amount_centavos: i64,
}

#[derive(Deserialize)]
struct PointsGranted {
    points: i64,
}

#[derive(Deserialize)]
struct PointsReversed {
    reverses_entry_id: String,
    points: i64,
}

#[derive(Deserialize)]
struct CatalogPublished {
    channel: String,
    publication_version: i64,
}

/// Errors are retried by the dispatcher and end as dead letters, never as partial counts.
pub async fn handle(tx: &mut Transaction<'_, Sqlite>, event: &StoredEvent) -> AppResult<()> {
    let kind = EVENT_TYPES
        .iter()
        .copied()
        .find(|kind| kind.as_str() == event.event_type)
        .ok_or_else(|| AppError::Internal("unexpected analytics event type".into()))?;
    if event.event_version != i64::from(kind.version()) {
        return Err(AppError::Internal("unsupported event version".into()));
    }
    let establishment = event.establishment_id.as_str();
    let zone = aggregates::time_zone(&mut **tx, establishment).await?;
    let occurred_at = DateTime::parse_from_rfc3339(&event.occurred_at)
        .map_err(|_| AppError::Internal("invalid event timestamp".into()))?
        .with_timezone(&Utc);
    let bucket = bucket_at(occurred_at, zone.as_deref())?;

    match kind {
        EventType::OrderCreated => order_created(tx, establishment, bucket, payload(event)?).await,
        EventType::OrderCompleted => {
            let order: OrderOutcome = payload(event)?;
            let sales = Sales {
                orders_completed: 1,
                ..Sales::default()
            };
            add_outcome(tx, establishment, bucket, &order.order_id, &sales).await?;
            for line in order_facts::sold_products_in(tx, establishment, &order.order_id).await? {
                aggregates::add_product_in(
                    tx,
                    establishment,
                    bucket.date,
                    &line.product_id,
                    &line.name,
                    line.quantity,
                    line.gross_centavos,
                )
                .await?;
            }
            Ok(())
        }
        EventType::OrderCancelled => {
            let order: OrderOutcome = payload(event)?;
            let sales = Sales {
                orders_cancelled: 1,
                ..Sales::default()
            };
            add_outcome(tx, establishment, bucket, &order.order_id, &sales).await
        }
        EventType::OrderRejected => {
            let order: OrderOutcome = payload(event)?;
            let sales = Sales {
                orders_rejected: 1,
                ..Sales::default()
            };
            add_outcome(tx, establishment, bucket, &order.order_id, &sales).await
        }
        EventType::PaymentConfirmed => {
            payment_confirmed(tx, establishment, bucket, payload(event)?).await
        }
        EventType::PaymentRefunded => {
            payment_refunded(tx, establishment, bucket, payload(event)?).await
        }
        EventType::LoyaltyPointsGranted => {
            let granted: PointsGranted = payload(event)?;
            aggregates::add_points_in(tx, establishment, bucket.date, granted.points, 0).await
        }
        EventType::LoyaltyPointsReversed => {
            let reversed: PointsReversed = payload(event)?;
            // Undoing a debit or a redemption takes back no granted points.
            if ledger_facts::is_credit_in(tx, establishment, &reversed.reverses_entry_id)
                .await?
                .ok_or_else(|| missing("ledger entry"))?
            {
                aggregates::add_points_in(tx, establishment, bucket.date, 0, reversed.points)
                    .await?;
            }
            Ok(())
        }
        EventType::CatalogPublished => {
            let published: CatalogPublished = payload(event)?;
            aggregates::record_publication_in(
                tx,
                establishment,
                &published.channel,
                published.publication_version,
                bucket.date,
                &event.occurred_at,
            )
            .await
        }
        _ => Err(AppError::Internal("unexpected analytics event type".into())),
    }
}

fn payload<T: DeserializeOwned>(event: &StoredEvent) -> AppResult<T> {
    // The parser message can quote payload values, so only the event type is reported.
    serde_json::from_str(&event.payload)
        .map_err(|_| AppError::Internal(format!("invalid {} payload", event.event_type)))
}

async fn order_created(
    tx: &mut Transaction<'_, Sqlite>,
    establishment: &str,
    bucket: Bucket,
    order: OrderCreated,
) -> AppResult<()> {
    let sales = Sales {
        orders_created: 1,
        ..Sales::default()
    };
    aggregates::add_sales_in(
        tx,
        establishment,
        bucket.date,
        &order.channel,
        NO_METHOD,
        &sales,
    )
    .await?;
    aggregates::add_hourly_in(tx, establishment, bucket, 1, 0).await
}

async fn add_outcome(
    tx: &mut Transaction<'_, Sqlite>,
    establishment: &str,
    bucket: Bucket,
    order_id: &str,
    sales: &Sales,
) -> AppResult<()> {
    let channel = order_channel(tx, establishment, order_id).await?;
    aggregates::add_sales_in(tx, establishment, bucket.date, &channel, NO_METHOD, sales).await
}

async fn payment_confirmed(
    tx: &mut Transaction<'_, Sqlite>,
    establishment: &str,
    bucket: Bucket,
    payment: PaymentConfirmed,
) -> AppResult<()> {
    let channel = order_channel(tx, establishment, &payment.order_id).await?;
    let split =
        tender_facts::settled_in(tx, establishment, &payment.order_id, &payment.payment_id).await?;
    for (method, gross_centavos) in by_method(&split, &payment.method, payment.amount_centavos) {
        let sales = Sales {
            gross_centavos,
            ..Sales::default()
        };
        aggregates::add_sales_in(tx, establishment, bucket.date, &channel, method, &sales).await?;
    }
    aggregates::add_hourly_in(tx, establishment, bucket, 0, payment.amount_centavos).await
}

/// Booked on the day of the refund. The day of the sale never changes.
async fn payment_refunded(
    tx: &mut Transaction<'_, Sqlite>,
    establishment: &str,
    bucket: Bucket,
    refund: PaymentRefunded,
) -> AppResult<()> {
    let (channel, method) = order_facts::payment_origin_in(tx, establishment, &refund.payment_id)
        .await?
        .ok_or_else(|| missing("payment"))?;
    let split =
        tender_facts::refunded_in(tx, establishment, &refund.order_id, &refund.refund_id).await?;
    for (method, refunded_centavos) in by_method(&split, &method, refund.amount_centavos) {
        let sales = Sales {
            refunded_centavos,
            ..Sales::default()
        };
        aggregates::add_sales_in(tx, establishment, bucket.date, &channel, method, &sales).await?;
    }
    Ok(())
}

/// The split of a counter sale, or the whole amount on the method of the payment. The event
/// decides the total, so a split that does not match it is ignored.
fn by_method<'a>(split: &MethodAmounts, method: &'a str, total: i64) -> Vec<(&'a str, i64)> {
    if split.iter().map(|(_, amount)| amount).sum::<i64>() == total && !split.is_empty() {
        split.clone()
    } else {
        vec![(method, total)]
    }
}

/// Read from the order itself, because the events of one order and of its payments can
/// arrive in any order.
async fn order_channel(
    tx: &mut Transaction<'_, Sqlite>,
    establishment: &str,
    order_id: &str,
) -> AppResult<String> {
    order_facts::channel_in(tx, establishment, order_id)
        .await?
        .ok_or_else(|| missing("order"))
}

fn missing(record: &str) -> AppError {
    AppError::Internal(format!("the event refers to a missing {record}"))
}
