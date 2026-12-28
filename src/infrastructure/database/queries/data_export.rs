//! SQLite queries for full establishment data export jobs (`data_export_jobs`).

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DataExportJobRow {
    pub id: String,
    pub establishment_id: String,
    pub requested_by: Option<String>,
    pub requested_by_email: Option<String>,
    pub state: String,
    pub attempts: i64,
    pub requested_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub byte_size: Option<i64>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportSweepRow {
    pub id: String,
    pub establishment_id: String,
    pub state: String,
}

pub async fn has_running_or_ready_for_est<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    now_unix: i64,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM data_export_jobs
            WHERE establishment_id = ?
              AND (state = 'running' OR (state = 'ready' AND expires_at > ?))
         )",
    )
    .bind(est_id)
    .bind(now_unix)
    .fetch_one(executor)
    .await?)
}

pub async fn list_recent_for_est<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    limit: i64,
) -> AppResult<Vec<DataExportJobRow>> {
    Ok(sqlx::query_as(
        "SELECT j.id, j.establishment_id, j.requested_by, a.email AS requested_by_email,
                j.state, j.attempts, j.requested_at, j.started_at, j.finished_at,
                j.expires_at, j.byte_size, j.sha256
         FROM data_export_jobs j
         LEFT JOIN accounts a ON a.id = j.requested_by
         WHERE j.establishment_id = ?
         ORDER BY j.requested_at DESC, j.id DESC
         LIMIT ?",
    )
    .bind(est_id)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn get_job_for_est<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    job_id: &str,
) -> AppResult<Option<DataExportJobRow>> {
    Ok(sqlx::query_as(
        "SELECT j.id, j.establishment_id, j.requested_by, a.email AS requested_by_email,
                j.state, j.attempts, j.requested_at, j.started_at, j.finished_at,
                j.expires_at, j.byte_size, j.sha256
         FROM data_export_jobs j
         LEFT JOIN accounts a ON a.id = j.requested_by
         WHERE j.establishment_id = ? AND j.id = ?",
    )
    .bind(est_id)
    .bind(job_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn find_active_id_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM data_export_jobs
         WHERE establishment_id = ? AND state IN ('queued', 'running')
         LIMIT 1",
    )
    .bind(est_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn count_recent_counted_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    since_unix: i64,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM data_export_jobs
         WHERE establishment_id = ?
           AND requested_at > ?
           AND state NOT IN ('failed', 'discarded')",
    )
    .bind(est_id)
    .bind(since_unix)
    .fetch_one(executor)
    .await?)
}

pub async fn insert_queued_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    est_id: &str,
    requested_by: &str,
    now_unix: i64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO data_export_jobs (
            id, establishment_id, requested_by, state, attempts, requested_at
         ) VALUES (?, ?, ?, 'queued', 0, ?)",
    )
    .bind(id)
    .bind(est_id)
    .bind(requested_by)
    .bind(now_unix)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Ends the attempt of every job that is still `running`. It counts as ended now, so the next
/// attempt waits like the one after a failure.
pub async fn requeue_stale_running_in(
    tx: &mut Transaction<'_, Sqlite>,
    max_attempts: i64,
    now_unix: i64,
) -> AppResult<u64> {
    let res = sqlx::query(
        "UPDATE data_export_jobs
         SET state = CASE WHEN attempts < ? THEN 'queued' ELSE 'failed' END, finished_at = ?
         WHERE state = 'running'",
    )
    .bind(max_attempts)
    .bind(now_unix)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// Whether a job is `running` or may be claimed. Read before the write lock is taken.
pub async fn has_work<'e>(executor: impl SqliteExecutor<'e>, retry_before: i64) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM data_export_jobs
            WHERE state = 'running'
               OR (state = 'queued' AND (finished_at IS NULL OR finished_at <= ?))
         )",
    )
    .bind(retry_before)
    .fetch_one(executor)
    .await?)
}

/// Claims the oldest queued job. One whose last attempt ended after `retry_before` waits, and
/// does not hold back the jobs behind it.
pub async fn claim_next_queued_in(
    tx: &mut Transaction<'_, Sqlite>,
    now_unix: i64,
    retry_before: i64,
) -> AppResult<Option<(String, String)>> {
    let picked: Option<(String, String)> = sqlx::query_as(
        "SELECT id, establishment_id FROM data_export_jobs
         WHERE state = 'queued' AND (finished_at IS NULL OR finished_at <= ?)
         ORDER BY requested_at ASC, id ASC
         LIMIT 1",
    )
    .bind(retry_before)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((id, est_id)) = picked else {
        return Ok(None);
    };
    let res = sqlx::query(
        "UPDATE data_export_jobs
         SET state = 'running', attempts = attempts + 1, started_at = ?
         WHERE id = ? AND state = 'queued'",
    )
    .bind(now_unix)
    .bind(&id)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() == 1 {
        Ok(Some((id, est_id)))
    } else {
        Ok(None)
    }
}

pub async fn mark_ready_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    finished_at: i64,
    expires_at: i64,
    byte_size: i64,
    sha256: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE data_export_jobs
         SET state = 'ready', finished_at = ?, expires_at = ?, byte_size = ?, sha256 = ?
         WHERE id = ? AND state = 'running'",
    )
    .bind(finished_at)
    .bind(expires_at)
    .bind(byte_size)
    .bind(sha256)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn mark_failed_or_requeue_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    max_attempts: i64,
    finished_at: i64,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE data_export_jobs
         SET state = CASE WHEN attempts < ? THEN 'queued' ELSE 'failed' END, finished_at = ?
         WHERE id = ? AND state = 'running'",
    )
    .bind(max_attempts)
    .bind(finished_at)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn list_jobs_for_sweep<'e>(
    executor: impl SqliteExecutor<'e>,
    now_unix: i64,
) -> AppResult<Vec<ExportSweepRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, state
         FROM data_export_jobs
         WHERE (state = 'ready' AND expires_at <= ?)
            OR state IN ('discarded', 'failed')",
    )
    .bind(now_unix)
    .fetch_all(executor)
    .await?)
}

pub async fn list_discarded_for_est<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<Vec<ExportSweepRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, state
         FROM data_export_jobs
         WHERE establishment_id = ? AND state = 'discarded'",
    )
    .bind(est_id)
    .fetch_all(executor)
    .await?)
}

pub async fn mark_expired_in(tx: &mut Transaction<'_, Sqlite>, id: &str) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE data_export_jobs
         SET state = 'expired'
         WHERE id = ? AND state = 'ready'",
    )
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn all_kept_file_ids<'e>(
    executor: impl SqliteExecutor<'e>,
) -> AppResult<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT establishment_id, id FROM data_export_jobs
         WHERE state IN ('running', 'ready')",
    )
    .fetch_all(executor)
    .await?)
}
