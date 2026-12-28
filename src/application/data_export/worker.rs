//! Background worker for full establishment data export jobs.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use tokio::time::MissedTickBehavior;

use super::writer::{self, Checkpoint, ExportStep, ExportWriteStats};
use super::{error_class, file_path, remove_file_if_exists};
use crate::config::Config;
use crate::domain::data_export::{EXPORT_READY_DAYS, MAX_ATTEMPTS, RETRY_PAUSE_SECONDS};
use crate::error::AppResult;
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::data_export;

const POLL_INTERVAL: Duration = Duration::from_secs(10);
const READY_SECONDS: i64 = EXPORT_READY_DAYS * 86_400;
const CLOSE_TRIES: u32 = 3;
const CLOSE_PAUSE: Duration = Duration::from_millis(500);

/// Processes at most one queued export job. Returns `true` when a job was claimed and handled.
pub async fn run_next(pool: &SqlitePool, config: &Config, now: DateTime<Utc>) -> AppResult<bool> {
    run_next_with(pool, config, now, &|_| Box::pin(async {})).await
}

/// `run_next` with a place for tests to act between two steps of the job.
pub async fn run_next_with(
    pool: &SqlitePool,
    config: &Config,
    now: DateTime<Utc>,
    checkpoint: Checkpoint<'_>,
) -> AppResult<bool> {
    let Some((job_id, est_id)) = claim(pool, now).await? else {
        return Ok(false);
    };
    let started = Instant::now();
    let written =
        writer::write_establishment_export(pool, config, &est_id, &job_id, now, checkpoint).await;
    checkpoint(ExportStep::BeforeClose).await;
    let closed = close_with_retries(pool, &job_id, written.as_ref().ok()).await?;
    let duration_ms = started.elapsed().as_millis() as u64;
    match written {
        Ok(stats) if closed => tracing::info!(
            job_id = %job_id,
            establishment_id = %est_id,
            byte_size = stats.byte_size,
            duration_ms,
            "Data export completed"
        ),
        Ok(_) => {
            // Customer erasure discarded the job while it was running: remove the file now.
            remove_job_file(config, &est_id, &job_id).await;
            tracing::info!(
                job_id = %job_id,
                establishment_id = %est_id,
                "Data export discarded before completion"
            );
        }
        Err(error) => {
            remove_job_file(config, &est_id, &job_id).await;
            tracing::warn!(
                job_id = %job_id,
                establishment_id = %est_id,
                duration_ms,
                cause = %error_class(&error),
                "Data export failed"
            );
        }
    }
    Ok(true)
}

/// Takes the oldest job that may run now. One process runs one job at a time, so a job that is
/// still `running` here was left by a restart or by a closing write that failed: it is queued
/// again and waits `RETRY_PAUSE_SECONDS`, or it is `failed` after `MAX_ATTEMPTS`. Without work the
/// write lock is not taken.
async fn claim(pool: &SqlitePool, now: DateTime<Utc>) -> AppResult<Option<(String, String)>> {
    let now_unix = now.timestamp();
    let retry_before = now_unix - RETRY_PAUSE_SECONDS;
    if !data_export::has_work(pool, retry_before).await? {
        return Ok(None);
    }
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    data_export::requeue_stale_running_in(&mut tx, MAX_ATTEMPTS, now_unix).await?;
    let next = data_export::claim_next_queued_in(&mut tx, now_unix, retry_before).await?;
    tx.commit().await?;
    Ok(next)
}

/// Writes the result of the job, a few times if the database is busy. Returns whether the job
/// was still `running`. If every try fails, the next tick finds the job and queues it again.
async fn close_with_retries(
    pool: &SqlitePool,
    job_id: &str,
    stats: Option<&ExportWriteStats>,
) -> AppResult<bool> {
    let mut tries = 1;
    loop {
        match close(pool, job_id, stats).await {
            Err(error) if tries < CLOSE_TRIES => {
                tracing::warn!(
                    job_id = %job_id,
                    cause = %error_class(&error),
                    "Data export result not saved, trying again"
                );
                tries += 1;
                tokio::time::sleep(CLOSE_PAUSE).await;
            }
            result => return result,
        }
    }
}

async fn close(
    pool: &SqlitePool,
    job_id: &str,
    stats: Option<&ExportWriteStats>,
) -> AppResult<bool> {
    let finished_at = Utc::now().timestamp();
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let changed = match stats {
        Some(stats) => {
            data_export::mark_ready_in(
                &mut tx,
                job_id,
                finished_at,
                finished_at + READY_SECONDS,
                stats.byte_size,
                &stats.sha256,
            )
            .await?
        }
        None => {
            data_export::mark_failed_or_requeue_in(&mut tx, job_id, MAX_ATTEMPTS, finished_at)
                .await?
        }
    };
    tx.commit().await?;
    Ok(changed)
}

/// The hourly sweep tries again when this fails, because the job is no longer `ready`.
async fn remove_job_file(config: &Config, est_id: &str, job_id: &str) {
    let removed = match file_path(config, est_id, job_id) {
        Ok(path) => remove_file_if_exists(path).await,
        Err(error) => Err(error),
    };
    if let Err(error) = removed {
        tracing::warn!(
            job_id = %job_id,
            establishment_id = %est_id,
            cause = %error_class(&error),
            "Data export file not removed"
        );
    }
}

/// Long-running single-process export worker loop (one job at a time).
pub async fn run(pool: SqlitePool, config: Config) {
    let mut interval = tokio::time::interval(POLL_INTERVAL);
    // A long export must not be followed by a burst of the ticks that it missed.
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        loop {
            match run_next(&pool, &config, Utc::now()).await {
                Ok(true) => continue,
                Ok(false) => break,
                Err(error) => {
                    tracing::warn!(cause = %error_class(&error), "Data export worker tick failed");
                    break;
                }
            }
        }
    }
}
