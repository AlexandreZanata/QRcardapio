//! Use cases for full establishment JSON data exports (ADR-034).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::auth::is_unique_violation;
use crate::config::Config;
use crate::domain::data_export::{DataExportState, MAX_DAILY_JOBS};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::data_export::{self, DataExportJobRow};
use crate::infrastructure::storage::resolve_safe_subpath;

pub mod worker;
pub mod writer;

const STAGING: &str = ".tmp";
const ORPHAN_GRACE: std::time::Duration = std::time::Duration::from_secs(3_600);
const DAILY_WINDOW_SECONDS: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestExportOutcome {
    Queued(String),
    AlreadyActive(String),
}

pub enum DownloadLookup {
    Ready {
        job: Box<DataExportJobRow>,
        path: PathBuf,
    },
    FileMissing,
}

/// Queues one full export job for `est_id`, enforcing at most 1 active job and 2 counted jobs/day.
/// Repeated clicks while a job is queued or running return `AlreadyActive` instead of an error.
pub async fn request_export(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    now: DateTime<Utc>,
) -> AppResult<RequestExportOutcome> {
    let now_unix = now.timestamp();
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    if let Some(existing_id) = data_export::find_active_id_in(&mut *tx, est_id).await? {
        tx.commit().await?;
        return Ok(RequestExportOutcome::AlreadyActive(existing_id));
    }
    let count =
        data_export::count_recent_counted_in(&mut *tx, est_id, now_unix - DAILY_WINDOW_SECONDS)
            .await?;
    if count >= MAX_DAILY_JOBS {
        tx.rollback().await?;
        return Err(AppError::Conflict("data_export.error.daily_limit"));
    }
    let id = Uuid::now_v7().to_string();
    match data_export::insert_queued_in(&mut tx, &id, est_id, account_id, now_unix).await {
        Ok(()) => {
            tx.commit().await?;
            Ok(RequestExportOutcome::Queued(id))
        }
        Err(err) if is_unique_violation(&err) => {
            if let Some(existing_id) = data_export::find_active_id_in(&mut *tx, est_id).await? {
                tx.commit().await?;
                return Ok(RequestExportOutcome::AlreadyActive(existing_id));
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

/// Verifies ownership, `ready` state, and expiry timestamp before resolving the safe file path
/// solely from IDs read from the database row (never from URL input).
pub async fn find_download(
    pool: &SqlitePool,
    config: &Config,
    est_id: &str,
    job_id: &str,
    now: DateTime<Utc>,
) -> AppResult<DownloadLookup> {
    let job = data_export::get_job_for_est(pool, est_id, job_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let state = DataExportState::parse(&job.state);
    let expires_at = job.expires_at.unwrap_or(0);
    if state != Some(DataExportState::Ready) || expires_at <= now.timestamp() {
        return Err(AppError::NotFound("error.not_found"));
    }
    let path = file_path(config, &job.establishment_id, &job.id)?;
    let exists = tokio::fs::try_exists(&path).await.unwrap_or(false);
    if !exists {
        return Ok(DownloadLookup::FileMissing);
    }
    Ok(DownloadLookup::Ready {
        job: Box::new(job),
        path,
    })
}

/// Hourly sweep: expires overdue `ready` jobs (one transaction per job), deletes files of
/// `expired`, `discarded`, and `failed` jobs, and removes orphan files older than 1 hour.
pub async fn sweep(pool: &SqlitePool, config: &Config, now: DateTime<Utc>) -> AppResult<()> {
    let now_unix = now.timestamp();
    let jobs = data_export::list_jobs_for_sweep(pool, now_unix).await?;
    for job in jobs {
        let path = file_path(config, &job.establishment_id, &job.id)?;
        remove_file_if_exists(path).await?;
        if job.state == DataExportState::Ready.as_str() {
            let (_turn, mut tx) = commerce_writes::begin(pool).await?;
            let _ = data_export::mark_expired_in(&mut tx, &job.id).await?;
            tx.commit().await?;
        }
    }
    let kept: HashSet<PathBuf> = data_export::all_kept_file_ids(pool)
        .await?
        .iter()
        .map(|(est_id, id)| file_path(config, est_id, id))
        .collect::<AppResult<_>>()?;
    let kept_dirs: HashSet<PathBuf> = kept
        .iter()
        .filter_map(|p| p.parent().map(Path::to_path_buf))
        .collect();
    let base = config.data_exports_dir();
    blocking(move || remove_orphans(&base, &kept, &kept_dirs)).await
}

/// Immediately deletes files belonging to jobs marked `discarded` after a customer erasure.
pub async fn delete_discarded_files_for_est(
    pool: &SqlitePool,
    config: &Config,
    est_id: &str,
) -> AppResult<()> {
    let jobs = data_export::list_discarded_for_est(pool, est_id).await?;
    for job in jobs {
        let path = file_path(config, &job.establishment_id, &job.id)?;
        remove_file_if_exists(path).await?;
    }
    Ok(())
}

pub(crate) fn file_path(config: &Config, est_id: &str, job_id: &str) -> AppResult<PathBuf> {
    resolve_safe_subpath(
        &config.data_exports_dir(),
        &format!("{est_id}/{job_id}.json"),
    )
}

pub(crate) async fn remove_file_if_exists(path: PathBuf) -> AppResult<()> {
    blocking(move || match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    })
    .await
}

fn remove_orphans(
    base: &Path,
    kept: &HashSet<PathBuf>,
    kept_dirs: &HashSet<PathBuf>,
) -> AppResult<()> {
    let directories = match std::fs::read_dir(base) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for directory in directories {
        let directory = directory?.path();
        if !directory.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(&directory)? {
            let file = file?;
            let age = SystemTime::now()
                .duration_since(file.metadata()?.modified()?)
                .unwrap_or_default();
            if !kept.contains(&file.path()) && age > ORPHAN_GRACE {
                let _ = std::fs::remove_file(file.path());
            }
        }
        if !directory.ends_with(STAGING) && !kept_dirs.contains(&directory) {
            let _ = std::fs::remove_dir(&directory);
        }
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| AppError::Internal("data export file task stopped".into()))?
}
