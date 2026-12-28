//! Direct transactional notification enqueues, isolated in savepoints so a failure never aborts
//! the calling offer, assignment, trip, pickup, rating, or table call.

use chrono::{DateTime, Utc};
use sqlx::{Acquire, Sqlite, Transaction};

use crate::domain::notifications::{NotificationKind, Surface, TABLE_CALL_DEDUPE_SECONDS};
use crate::error::AppResult;
use crate::infrastructure::database::queries::{notification_queue, notification_subjects};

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
        let Some(account_id) =
            notification_subjects::courier_account_id(&mut *sp, establishment_id, courier_id)
                .await?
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
        let Some(account_id) =
            notification_subjects::courier_account_id(&mut *sp, establishment_id, courier_id)
                .await?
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
        let Some(account_id) =
            notification_subjects::courier_account_id(&mut *sp, establishment_id, courier_id)
                .await?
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
        let Some(account_id) =
            notification_subjects::courier_account_id(&mut *sp, establishment_id, courier_id)
                .await?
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
        let recent = notification_subjects::other_open_call_times(
            &mut *sp,
            establishment_id,
            session_id,
            call_kind,
            call_id,
        )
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
        let order = notification_subjects::order(&mut *sp, establishment_id, order_id).await?;
        if order.is_none_or(|order| {
            matches!(order.state.as_str(), "completed" | "cancelled" | "rejected")
        }) {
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
