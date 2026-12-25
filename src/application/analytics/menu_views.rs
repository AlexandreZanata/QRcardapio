//! Approximate public menu reach (ADR-015). Requests only increment memory: no SQLite, no
//! cookie, no IP and no user agent is kept. A job writes the hourly totals.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use super::bucket_at;
use crate::error::AppResult;
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::analytics_menu_views;

const SECONDS_PER_HOUR: i64 = 3_600;
const FLUSH_BATCH: usize = 500;

type Counts = HashMap<i64, HashMap<Box<str>, i64>>;

/// Views per UTC hour and slug since the last flush. Callers record published slugs only, so
/// the map is bounded by the number of establishments.
#[derive(Clone, Default)]
pub struct MenuViews(Arc<Mutex<Counts>>);

impl MenuViews {
    pub fn record(&self, slug: &str, now: DateTime<Utc>) {
        self.add(now.timestamp().div_euclid(SECONDS_PER_HOUR), slug, 1);
    }

    /// Persists and clears the counts. On failure the unwritten ones go back to memory.
    pub async fn flush(&self, pool: &SqlitePool) -> AppResult<()> {
        let pending: Vec<(i64, Box<str>, i64)> = std::mem::take(&mut *self.counts())
            .into_iter()
            .flat_map(|(hour, slugs)| {
                slugs
                    .into_iter()
                    .map(move |(slug, views)| (hour, slug, views))
            })
            .collect();
        let mut written = 0;
        while written < pending.len() {
            let batch = &pending[written..pending.len().min(written + FLUSH_BATCH)];
            if let Err(error) = write_batch(pool, batch).await {
                for (hour, slug, views) in &pending[written..] {
                    self.add(*hour, slug, *views);
                }
                return Err(error);
            }
            written += batch.len();
        }
        Ok(())
    }

    fn add(&self, hour: i64, slug: &str, views: i64) {
        let mut counts = self.counts();
        let slugs = counts.entry(hour).or_default();
        if let Some(total) = slugs.get_mut(slug) {
            *total += views;
        } else {
            slugs.insert(slug.into(), views);
        }
    }

    fn counts(&self) -> MutexGuard<'_, Counts> {
        // Counters stay valid even if another thread panicked while holding the lock.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

async fn write_batch(pool: &SqlitePool, batch: &[(i64, Box<str>, i64)]) -> AppResult<()> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    for (hour, slug, views) in batch {
        let Some((establishment_id, zone)) =
            analytics_menu_views::tenant_by_slug_in(&mut tx, slug).await?
        else {
            continue;
        };
        let instant = DateTime::from_timestamp(hour * SECONDS_PER_HOUR, 0).unwrap_or_default();
        let bucket = bucket_at(instant, zone.as_deref())?;
        analytics_menu_views::add_in(&mut tx, &establishment_id, bucket, *views).await?;
    }
    tx.commit().await?;
    Ok(())
}
