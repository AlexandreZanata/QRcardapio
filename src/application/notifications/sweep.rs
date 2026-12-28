//! Minute housekeeping for phone notifications (runs even when no VAPID key is configured).

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use crate::domain::notifications::QUEUE_RETENTION_SECS;
use crate::error::AppResult;
use crate::infrastructure::database::queries::{
    notification_devices, notification_orders, notification_queue,
};

const BATCH_LIMIT: i64 = 1000;

pub async fn run_once(pool: &SqlitePool, now: DateTime<Utc>) -> AppResult<()> {
    let now_unix = now.timestamp();
    if notification_queue::has_expirable(pool, now_unix).await? {
        notification_queue::finish_expired(pool, now_unix, BATCH_LIMIT).await?;
    }
    let cutoff = now_unix.saturating_sub(QUEUE_RETENTION_SECS);
    if notification_queue::has_prunable(pool, cutoff).await? {
        notification_queue::prune_finished(pool, cutoff, BATCH_LIMIT).await?;
    }
    if notification_devices::has_roleless_devices(pool).await? {
        notification_devices::delete_roleless_devices(pool, 500).await?;
    }
    if notification_orders::has_stale_order_subs(pool, now_unix).await? {
        notification_orders::delete_stale_order_subs(pool, now_unix, 500).await?;
    }
    Ok(())
}
