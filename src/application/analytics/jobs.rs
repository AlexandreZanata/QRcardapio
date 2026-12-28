//! Periodic work of QR Analytics: menu view flush, retention and the operator rebuild.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use sqlx::SqlitePool;
use tokio::sync::Notify;
use tokio::time::{MissedTickBehavior, interval};

use super::{consumer, exports, imports, menu_views::MenuViews, operations};
use crate::config::Config;
use crate::error::AppResult;
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{analytics_aggregates, analytics_operations};

const FLUSH_EVERY: Duration = Duration::from_secs(60);
const CLEAN_EVERY: Duration = Duration::from_secs(3_600);

/// Runs until `stop` is notified. The running step ends first and the last views are written,
/// because dropping this future in the middle of a flush would lose them.
pub async fn run(pool: SqlitePool, config: Arc<Config>, views: MenuViews, stop: Arc<Notify>) {
    let mut flush = interval(FLUSH_EVERY);
    let mut clean = interval(CLEAN_EVERY);
    for timer in [&mut flush, &mut clean] {
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    }
    loop {
        tokio::select! {
            () = stop.notified() => return flush_views(&pool, &views).await,
            _ = flush.tick() => flush_views(&pool, &views).await,
            _ = clean.tick() => {
                if let Err(error) = clean_up(&pool, &config).await {
                    tracing::warn!(%error, "Analytics cleanup failed");
                }
            }
        }
    }
}

async fn flush_views(pool: &SqlitePool, views: &MenuViews) {
    if let Err(error) = views.flush(pool).await {
        tracing::warn!(%error, "Analytics menu view flush failed");
    }
}

pub async fn clean_up(pool: &SqlitePool, config: &Config) -> AppResult<()> {
    let now = Utc::now();
    imports::prune(pool, now).await?;
    exports::sweep(pool, config, now).await
}

/// Drops live sales, timing and cash session aggregates and rewinds both consumers. The running
/// server then replays the outbox and rebuilds them. Goals, imports and menu views stay.
pub async fn rebuild(pool: &SqlitePool) -> AppResult<()> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    analytics_aggregates::reset_live_in(&mut tx, consumer::NAME).await?;
    analytics_operations::reset_operations_in(&mut tx, operations::NAME).await?;
    tx.commit().await?;
    Ok(())
}
