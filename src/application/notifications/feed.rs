//! Direct transactional notification enqueues, isolated in savepoints so a failure never aborts
//! the calling offer, assignment, trip, pickup, rating, or table call.

use chrono::{DateTime, Utc};
use sqlx::{Acquire, Sqlite, Transaction};

use crate::domain::notifications::{NotificationKind, Surface, TABLE_CALL_DEDUPE_SECONDS};
use crate::error::AppResult;
use crate::infrastructure::database::queries::notification_queue;

async fn courier_account_id(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT account_id FROM fleet_couriers
         WHERE establishment_id = ?1 AND id = ?2 AND is_active = 1 AND account_id IS NOT NULL",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_optional(&mut **tx)
    .await?
    .flatten())
}

async fn finish_savepoint(
    sp: Transaction<'_, Sqlite>,
    establishment_id: &str,
    kind: NotificationKind,
    res: AppResult<()>,
) {
    match res {
        Ok(()) => {
            if let Err(error) = sp.commit().await {
                tracing::warn!(
                    establishment_id = %establishment_id,
                    kind = kind.as_str(),
                    %error,
                    "Notification savepoint commit failed"
                );
            }
        }
        Err(error) => {
            let _ = sp.rollback().await;
            tracing::warn!(
                establishment_id = %establishment_id,
                kind = kind.as_str(),
                %error,
                "Notification enqueue skipped after error"
            );
        }
    }
}

async fn begin_savepoint<'a, 'tx>(
    tx: &'a mut Transaction<'tx, Sqlite>,
    establishment_id: &str,
    kind: NotificationKind,
) -> Option<Transaction<'a, Sqlite>> {
    match tx.begin().await {
        Ok(sp) => Some(sp),
        Err(error) => {
            tracing::warn!(
                establishment_id = %establishment_id,
                kind = kind.as_str(),
                %error,
                "Could not open notification savepoint"
            );
            None
        }
    }
}

pub async fn enqueue_courier_offer_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    courier_id: &str,
    expires_at: i64,
    now_unix: i64,
) {
    let kind = NotificationKind::CourierOffer;
    let Some(mut sp) = begin_savepoint(tx, establishment_id, kind).await else {
        return;
    };
    let res = async {
        let Some(account_id) = courier_account_id(&mut sp, establishment_id, courier_id).await?
        else {
            return Ok(());
        };
        let subject_key = format!("offer:{delivery_id}:{courier_id}");
        notification_queue::enqueue_for_devices_in(
            &mut sp,
            establishment_id,
            Surface::Courier,
            kind,
            &subject_key,
            delivery_id,
            None,
            Some(&account_id),
            None,
            now_unix,
            expires_at,
        )
        .await?;
        Ok(())
    }
    .await;
    finish_savepoint(sp, establishment_id, kind, res).await;
}

pub async fn enqueue_courier_assigned_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    courier_id: &str,
    assignment_no: i64,
    now_unix: i64,
) {
    let kind = NotificationKind::CourierAssigned;
    let expires_at = now_unix.saturating_add(kind.default_lifetime_secs());
    let Some(mut sp) = begin_savepoint(tx, establishment_id, kind).await else {
        return;
    };
    let res = async {
        let Some(account_id) = courier_account_id(&mut sp, establishment_id, courier_id).await?
        else {
            return Ok(());
        };
        let subject_key = format!("assigned:{delivery_id}:{assignment_no}");
        notification_queue::enqueue_for_devices_in(
            &mut sp,
            establishment_id,
            Surface::Courier,
            kind,
            &subject_key,
            delivery_id,
            Some(assignment_no),
            Some(&account_id),
            None,
            now_unix,
            expires_at,
        )
        .await?;
        Ok(())
    }
    .await;
    finish_savepoint(sp, establishment_id, kind, res).await;
}

pub async fn enqueue_courier_trip_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    trip_id: &str,
    courier_id: &str,
    now_unix: i64,
) {
    let kind = NotificationKind::CourierTrip;
    let expires_at = now_unix.saturating_add(kind.default_lifetime_secs());
    let Some(mut sp) = begin_savepoint(tx, establishment_id, kind).await else {
        return;
    };
    let res = async {
        let Some(account_id) = courier_account_id(&mut sp, establishment_id, courier_id).await?
        else {
            return Ok(());
        };
        let subject_key = format!("trip:{trip_id}");
        notification_queue::enqueue_for_devices_in(
            &mut sp,
            establishment_id,
            Surface::Courier,
            kind,
            &subject_key,
            trip_id,
            None,
            Some(&account_id),
            None,
            now_unix,
            expires_at,
        )
        .await?;
        Ok(())
    }
    .await;
    finish_savepoint(sp, establishment_id, kind, res).await;
}

pub async fn enqueue_courier_removed_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    courier_id: &str,
    assignment_no: i64,
    now_unix: i64,
) {
    let kind = NotificationKind::CourierRemoved;
    let expires_at = now_unix.saturating_add(kind.default_lifetime_secs());
    let Some(mut sp) = begin_savepoint(tx, establishment_id, kind).await else {
        return;
    };
    let res = async {
        let Some(account_id) = courier_account_id(&mut sp, establishment_id, courier_id).await?
        else {
            return Ok(());
        };
        let subject_key = format!("removed:{delivery_id}:{assignment_no}");
        notification_queue::enqueue_for_devices_in(
            &mut sp,
            establishment_id,
            Surface::Courier,
            kind,
            &subject_key,
            delivery_id,
            Some(assignment_no),
            Some(&account_id),
            None,
            now_unix,
            expires_at,
        )
        .await?;
        Ok(())
    }
    .await;
    finish_savepoint(sp, establishment_id, kind, res).await;
}

pub async fn enqueue_low_rating_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    now_unix: i64,
) {
    let kind = NotificationKind::LowRating;
    let expires_at = now_unix.saturating_add(kind.default_lifetime_secs());
    let Some(mut sp) = begin_savepoint(tx, establishment_id, kind).await else {
        return;
    };
    let res = async {
        let subject_key = format!("rating:{order_id}");
        notification_queue::enqueue_for_devices_in(
            &mut sp,
            establishment_id,
            Surface::Team,
            kind,
            &subject_key,
            order_id,
            None,
            None,
            None,
            now_unix,
            expires_at,
        )
        .await?;
        Ok(())
    }
    .await;
    finish_savepoint(sp, establishment_id, kind, res).await;
}

pub async fn enqueue_table_call_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
    call_id: &str,
    call_kind: &str,
    now: DateTime<Utc>,
) {
    let kind = NotificationKind::TableCall;
    let now_unix = now.timestamp();
    let expires_at = now_unix.saturating_add(kind.default_lifetime_secs());
    let Some(mut sp) = begin_savepoint(tx, establishment_id, kind).await else {
        return;
    };
    let res = async {
        // Suppress repeats of the same open call kind within 30 s on this session.
        // Timestamps are parsed instead of compared as text (`Z` vs `+00:00`).
        let recent: Vec<String> = sqlx::query_scalar(
            "SELECT created_at FROM table_waiter_calls
             WHERE establishment_id = ?1 AND session_id = ?2
               AND status = 'open' AND kind = ?3 AND id <> ?4
             ORDER BY created_at DESC LIMIT 20",
        )
        .bind(establishment_id)
        .bind(session_id)
        .bind(call_kind)
        .bind(call_id)
        .fetch_all(&mut *sp)
        .await?;
        let suppressed = recent.iter().any(|raw| {
            DateTime::parse_from_rfc3339(raw)
                .map(|dt| {
                    let age = now
                        .signed_duration_since(dt.with_timezone(&Utc))
                        .num_seconds();
                    (0..TABLE_CALL_DEDUPE_SECONDS).contains(&age)
                })
                .unwrap_or(false)
        });
        if suppressed {
            return Ok(());
        }
        let subject_key = format!("call:{call_id}");
        notification_queue::enqueue_for_devices_in(
            &mut sp,
            establishment_id,
            Surface::Team,
            kind,
            &subject_key,
            call_id,
            None,
            None,
            None,
            now_unix,
            expires_at,
        )
        .await?;
        Ok(())
    }
    .await;
    finish_savepoint(sp, establishment_id, kind, res).await;
}

pub async fn enqueue_customer_on_the_way_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    order_id: &str,
    assignment_no: i64,
    now_unix: i64,
) {
    let kind = NotificationKind::CustomerOnTheWay;
    let expires_at = now_unix.saturating_add(kind.default_lifetime_secs());
    let Some(mut sp) = begin_savepoint(tx, establishment_id, kind).await else {
        return;
    };
    let res = async {
        let order_state: Option<String> =
            sqlx::query_scalar("SELECT state FROM orders WHERE establishment_id = ?1 AND id = ?2")
                .bind(establishment_id)
                .bind(order_id)
                .fetch_optional(&mut *sp)
                .await?;
        if matches!(
            order_state.as_deref(),
            None | Some("completed" | "cancelled" | "rejected")
        ) {
            return Ok(());
        }
        let subject_key = format!("pickup:{delivery_id}:{assignment_no}");
        notification_queue::enqueue_for_order_subs_in(
            &mut sp,
            establishment_id,
            order_id,
            kind,
            &subject_key,
            delivery_id,
            Some(assignment_no),
            None,
            now_unix,
            expires_at,
        )
        .await?;
        Ok(())
    }
    .await;
    finish_savepoint(sp, establishment_id, kind, res).await;
}
