//! Background worker for full establishment data export jobs.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use super::{file_path, remove_file_if_exists, writer};
use crate::config::Config;
use crate::domain::data_export::{EXPORT_READY_DAYS, MAX_ATTEMPTS};
use crate::error::AppResult;
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::data_export;

const POLL_INTERVAL: Duration = Duration::from_secs(10);
const READY_SECONDS: i64 = EXPORT_READY_DAYS * 86_400;

/// Moves any `running` job left by an interrupted process back to `queued` (or `failed` after
/// `MAX_ATTEMPTS`), leaving `discarded` jobs untouched.
pub async fn requeue_stale_on_startup(pool: &SqlitePool) -> AppResult<u64> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let affected = data_export::requeue_stale_running_in(&mut tx, MAX_ATTEMPTS).await?;
    tx.commit().await?;
    Ok(affected)
}

/// Processes at most one queued export job. Returns `true` when a job was claimed and handled.
pub async fn run_next(pool: &SqlitePool, config: &Config, now: DateTime<Utc>) -> AppResult<bool> {
    let claimed = {
        let (_turn, mut tx) = commerce_writes::begin(pool).await?;
        let next = data_export::claim_next_queued_in(&mut tx, now.timestamp()).await?;
        tx.commit().await?;
        next
    };
    let Some((job_id, est_id)) = claimed else {
        return Ok(false);
    };
    let started = Instant::now();
    match writer::write_establishment_export(pool, config, &est_id, &job_id, now).await {
        Ok(stats) => {
            let finished_at = Utc::now().timestamp();
            let expires_at = finished_at + READY_SECONDS;
            let marked = {
                let (_turn, mut tx) = commerce_writes::begin(pool).await?;
                let ok = data_export::mark_ready_in(
                    &mut tx,
                    &job_id,
                    finished_at,
                    expires_at,
                    stats.byte_size,
                    &stats.sha256,
                )
                .await?;
                tx.commit().await?;
                ok
            };
            if marked {
                tracing::info!(
                    job_id = %job_id,
                    establishment_id = %est_id,
                    byte_size = stats.byte_size,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "Data export completed"
                );
            } else {
                // Customer erasure discarded the job while it was running: remove the file now.
                if let Ok(path) = file_path(config, &est_id, &job_id) {
                    let _ = remove_file_if_exists(path).await;
                }
                tracing::info!(
                    job_id = %job_id,
                    establishment_id = %est_id,
                    "Data export discarded before completion"
                );
            }
        }
        Err(_) => {
            if let Ok(path) = file_path(config, &est_id, &job_id) {
                let _ = remove_file_if_exists(path).await;
            }
            let (_turn, mut tx) = commerce_writes::begin(pool).await?;
            let _ = data_export::mark_failed_or_requeue_in(&mut tx, &job_id, MAX_ATTEMPTS).await?;
            tx.commit().await?;
            tracing::warn!(
                job_id = %job_id,
                establishment_id = %est_id,
                duration_ms = started.elapsed().as_millis() as u64,
                "Data export failed"
            );
        }
    }
    Ok(true)
}

/// Long-running single-process export worker loop (one job at a time).
pub async fn run(pool: SqlitePool, config: Config) {
    if let Err(error) = requeue_stale_on_startup(&pool).await {
        tracing::warn!(%error, "Failed to requeue stale data export jobs");
    }
    let mut interval = tokio::time::interval(POLL_INTERVAL);
    loop {
        interval.tick().await;
        loop {
            match run_next(&pool, &config, Utc::now()).await {
                Ok(true) => continue,
                Ok(false) => break,
                Err(error) => {
                    tracing::warn!(%error, "Data export worker tick failed");
                    break;
                }
            }
        }
    }
}
