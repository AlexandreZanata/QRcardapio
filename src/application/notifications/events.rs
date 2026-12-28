//! Outbox consumer `commerce.phone_notifications`.
//!
//! First-start replay safety: events older than their kind's lifetime are dropped immediately,
//! and devices/subscriptions only receive events with `occurred_at >= registered_at`.
//! Replays and deleted checkpoints hit the partial unique indexes on `(target, subject_key)`.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Sqlite, Transaction};

use crate::domain::notifications::{NotificationKind, Surface};
use crate::error::AppResult;
use crate::infrastructure::database::queries::domain_events::StoredEvent;
use crate::infrastructure::database::queries::notification_queue;

pub const CONSUMER_NAME: &str = "commerce.phone_notifications";

pub async fn handle(tx: &mut Transaction<'_, Sqlite>, event: &StoredEvent) -> AppResult<()> {
    if event.event_version != 1 {
        return Ok(());
    }
    let Ok(occurred_at) = DateTime::parse_from_rfc3339(&event.occurred_at) else {
        return Ok(());
    };
    let occurred_unix = occurred_at.with_timezone(&Utc).timestamp();
    let now_unix = Utc::now().timestamp();
    let payload: Value = serde_json::from_str(&event.payload).unwrap_or(Value::Null);
    let subject_key = format!("event:{}", event.event_id);

    match event.event_type.as_str() {
        "OrderCreated" => enqueue_new_order(tx, event, &subject_key, occurred_unix, now_unix).await,
        "OrderAccepted" => {
            enqueue_customer_event(
                tx,
                event,
                NotificationKind::CustomerAccepted,
                &subject_key,
                occurred_unix,
                now_unix,
            )
            .await
        }
        "OrderRejected" => {
            enqueue_customer_event(
                tx,
                event,
                NotificationKind::CustomerRejected,
                &subject_key,
                occurred_unix,
                now_unix,
            )
            .await
        }
        "OrderReady" => {
            // Do not filter Fleet deliveries here: `fleet.deliveries.ready` may run right before
            // or after retries; the sender checks active Fleet deliveries at send time.
            enqueue_customer_event(
                tx,
                event,
                NotificationKind::CustomerReady,
                &subject_key,
                occurred_unix,
                now_unix,
            )
            .await
        }
        "OrderCancelled" => {
            let cancelled_by = payload.get("cancelled_by").and_then(Value::as_str);
            let reason_code = payload.get("reason_code").and_then(Value::as_str);
            let team_should_notify = cancelled_by == Some("consumer")
                || (cancelled_by == Some("integration") && reason_code == Some("consumer_request"));
            if team_should_notify {
                let expires_at = occurred_unix
                    .saturating_add(NotificationKind::OrderCancelled.default_lifetime_secs());
                if expires_at > now_unix {
                    let channel: Option<String> = sqlx::query_scalar(
                        "SELECT channel FROM orders WHERE establishment_id = ?1 AND id = ?2",
                    )
                    .bind(&event.establishment_id)
                    .bind(&event.aggregate_id)
                    .fetch_optional(&mut **tx)
                    .await?;
                    if channel.as_deref().is_some_and(|c| c != "manual") {
                        notification_queue::enqueue_for_devices_in(
                            tx,
                            &event.establishment_id,
                            Surface::Team,
                            NotificationKind::OrderCancelled,
                            &subject_key,
                            &event.aggregate_id,
                            None,
                            None,
                            Some(occurred_unix),
                            now_unix,
                            expires_at,
                        )
                        .await?;
                    }
                }
            }
            if cancelled_by != Some("consumer") {
                enqueue_customer_event(
                    tx,
                    event,
                    NotificationKind::CustomerCancelled,
                    &subject_key,
                    occurred_unix,
                    now_unix,
                )
                .await?;
            }
            Ok(())
        }
        "PaymentRefunded" => {
            let expires_at = occurred_unix
                .saturating_add(NotificationKind::PaymentRefunded.default_lifetime_secs());
            if expires_at <= now_unix {
                return Ok(());
            }
            let Some(order_id) = payload.get("order_id").and_then(Value::as_str) else {
                return Ok(());
            };
            let channel: Option<String> = sqlx::query_scalar(
                "SELECT channel FROM orders WHERE establishment_id = ?1 AND id = ?2",
            )
            .bind(&event.establishment_id)
            .bind(order_id)
            .fetch_optional(&mut **tx)
            .await?;
            if channel.as_deref().is_none_or(|c| c == "manual") {
                return Ok(());
            }
            notification_queue::enqueue_for_devices_in(
                tx,
                &event.establishment_id,
                Surface::Team,
                NotificationKind::PaymentRefunded,
                &subject_key,
                order_id,
                None,
                None,
                Some(occurred_unix),
                now_unix,
                expires_at,
            )
            .await?;
            Ok(())
        }
        _ => Ok(()),
    }
}

async fn enqueue_new_order(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    subject_key: &str,
    occurred_unix: i64,
    now_unix: i64,
) -> AppResult<()> {
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT channel, state, acceptance_deadline_at FROM orders
         WHERE establishment_id = ?1 AND id = ?2",
    )
    .bind(&event.establishment_id)
    .bind(&event.aggregate_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((channel, state, deadline_raw)) = row else {
        return Ok(());
    };
    if channel == "manual" || state != "placed" {
        return Ok(());
    }
    let Ok(deadline) = DateTime::parse_from_rfc3339(&deadline_raw) else {
        return Ok(());
    };
    let expires_at = deadline.with_timezone(&Utc).timestamp();
    if expires_at <= now_unix {
        return Ok(());
    }
    notification_queue::enqueue_for_devices_in(
        tx,
        &event.establishment_id,
        Surface::Team,
        NotificationKind::NewOrder,
        subject_key,
        &event.aggregate_id,
        None,
        None,
        Some(occurred_unix),
        now_unix,
        expires_at,
    )
    .await?;
    Ok(())
}

async fn enqueue_customer_event(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    kind: NotificationKind,
    subject_key: &str,
    occurred_unix: i64,
    now_unix: i64,
) -> AppResult<()> {
    let expires_at = occurred_unix.saturating_add(kind.default_lifetime_secs());
    if expires_at <= now_unix {
        return Ok(());
    }
    notification_queue::enqueue_for_order_subs_in(
        tx,
        &event.establishment_id,
        &event.aggregate_id,
        kind,
        subject_key,
        &event.aggregate_id,
        None,
        Some(occurred_unix),
        now_unix,
        expires_at,
    )
    .await?;
    Ok(())
}
