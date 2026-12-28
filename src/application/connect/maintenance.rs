//! Background upkeep of QR Connect logs, independent of webhook delivery.

use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use tokio::time::{MissedTickBehavior, interval, sleep};

use super::log_buffer::ConnectLogBuffer;
use crate::domain::connect::LOG_RETENTION_DAYS;
use crate::error::AppResult;
use crate::infrastructure::database::queries::{
    connect_automations, connect_deliveries, connect_delivery_claims, connect_idempotency,
    connect_logs,
};

const BATCH: i64 = 1000;
/// Lets other writers take the SQLite lock between two batches of a long cleanup.
const BATCH_PAUSE: Duration = Duration::from_millis(20);

/// Writes buffered request logs every second and prunes old rows every minute. Both run side by
/// side, so a long cleanup does not let the log buffer fill up.
pub async fn run(pool: &SqlitePool, logs: &ConnectLogBuffer) {
    tokio::join!(flush_logs(pool, logs), prune(pool));
}

async fn flush_logs(pool: &SqlitePool, logs: &ConnectLogBuffer) {
    let mut tick = interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if let Err(error) = logs.flush(pool).await {
            tracing::warn!(%error, "QR Connect request log flush failed");
        }
    }
}

async fn prune(pool: &SqlitePool) {
    let mut tick = interval(Duration::from_secs(60));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if let Err(error) = clean_up(pool, Utc::now()).await {
            tracing::warn!(%error, "QR Connect cleanup failed");
        }
    }
}

/// Dead-letters deliveries that never left within their window (endpoint disabled, Connect
/// expired or establishment suspended) and deletes logs older than the retention period. Ends
/// only when nothing is left, so retention holds whatever the volume was.
pub async fn clean_up(pool: &SqlitePool, now: DateTime<Utc>) -> AppResult<()> {
    let now_ms = now.timestamp_millis();
    let cutoff_ms = (now - chrono::Duration::days(LOG_RETENTION_DAYS)).timestamp_millis();
    let updated_at = now.to_rfc3339();
    loop {
        let changed = [
            connect_delivery_claims::expire_unsent(pool, now_ms, &updated_at, BATCH).await?,
            connect_deliveries::prune_older_than(pool, cutoff_ms, BATCH).await?,
            connect_logs::prune_older_than(pool, cutoff_ms, BATCH).await?,
            connect_idempotency::prune_expired(pool, now_ms, BATCH).await?,
            connect_automations::prune_runs_older_than(pool, cutoff_ms, BATCH).await?,
        ];
        if changed.iter().all(|rows| *rows < BATCH as u64) {
            return Ok(());
        }
        sleep(BATCH_PAUSE).await;
    }
}
