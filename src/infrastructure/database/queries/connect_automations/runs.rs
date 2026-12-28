//! Run-log queries for QR Connect automations (`connect_automation_runs`).

use sqlx::{Sqlite, SqliteConnection, SqlitePool, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AutomationRunRow {
    pub id: String,
    pub establishment_id: String,
    pub automation_id: String,
    pub event_id: String,
    pub event_seq: i64,
    pub event_type: String,
    pub order_id: String,
    pub occurred_at_ms: i64,
    pub status: String,
    pub reason_code: Option<String>,
    pub attempts: i64,
    pub next_attempt_at_ms: i64,
    pub created_at_ms: i64,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DueRunCandidate {
    pub id: String,
    pub establishment_id: String,
    pub automation_id: String,
    pub attempts: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AutomationStatusCount {
    pub automation_id: String,
    pub status: String,
    pub total: i64,
}

pub struct NewAutomationRun<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub automation_id: &'a str,
    pub event_id: &'a str,
    pub event_seq: i64,
    pub event_type: &'a str,
    pub order_id: &'a str,
    pub occurred_at_ms: i64,
    pub next_attempt_at_ms: i64,
    pub created_at_ms: i64,
}

pub async fn event_caused_by_run_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    order_id: &str,
    causation_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM connect_automation_runs
            WHERE event_id = ? AND establishment_id = ? AND order_id = ?
        )",
    )
    .bind(causation_id)
    .bind(est_id)
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn has_run_for_event_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    automation_id: &str,
    event_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM connect_automation_runs
            WHERE automation_id = ? AND event_id = ? AND establishment_id = ?
        )",
    )
    .bind(automation_id)
    .bind(event_id)
    .bind(est_id)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn count_runs_since_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    automation_id: &str,
    since_ms: i64,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM connect_automation_runs
         WHERE automation_id = ? AND establishment_id = ? AND created_at_ms >= ?",
    )
    .bind(automation_id)
    .bind(est_id)
    .bind(since_ms)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn enqueue_run_in(
    tx: &mut Transaction<'_, Sqlite>,
    row: &NewAutomationRun<'_>,
) -> AppResult<bool> {
    let res = sqlx::query(
        "INSERT INTO connect_automation_runs (
            id, establishment_id, automation_id, event_id, event_seq, event_type,
            order_id, occurred_at_ms, status, reason_code, attempts, next_attempt_at_ms,
            created_at_ms, finished_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'pending', NULL, 0, ?, ?, NULL)
         ON CONFLICT (automation_id, event_id) DO NOTHING",
    )
    .bind(row.id)
    .bind(row.establishment_id)
    .bind(row.automation_id)
    .bind(row.event_id)
    .bind(row.event_seq)
    .bind(row.event_type)
    .bind(row.order_id)
    .bind(row.occurred_at_ms)
    .bind(row.next_attempt_at_ms)
    .bind(row.created_at_ms)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn counts_since_for_est(
    pool: &SqlitePool,
    est_id: &str,
    since_ms: i64,
) -> AppResult<Vec<AutomationStatusCount>> {
    Ok(sqlx::query_as(
        "SELECT r.automation_id, r.status, COUNT(*) AS total
         FROM connect_automations a
         CROSS JOIN connect_automation_runs r
           ON r.automation_id = a.id AND r.establishment_id = a.establishment_id
         WHERE a.establishment_id = ? AND r.created_at_ms >= ?
         GROUP BY r.automation_id, r.status",
    )
    .bind(est_id)
    .bind(since_ms)
    .fetch_all(pool)
    .await?)
}

pub async fn recent_runs_for_rule(
    pool: &SqlitePool,
    est_id: &str,
    automation_id: &str,
    limit: i64,
) -> AppResult<Vec<AutomationRunRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, automation_id, event_id, event_seq, event_type,
                order_id, occurred_at_ms, status, reason_code, attempts,
                next_attempt_at_ms, created_at_ms, finished_at
         FROM connect_automation_runs
         WHERE automation_id = ? AND establishment_id = ?
         ORDER BY created_at_ms DESC, id DESC
         LIMIT ?",
    )
    .bind(automation_id)
    .bind(est_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn due_runs(
    pool: &SqlitePool,
    now_ms: i64,
    limit: i64,
) -> AppResult<Vec<DueRunCandidate>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, automation_id, attempts
         FROM connect_automation_runs
         WHERE status = 'pending' AND next_attempt_at_ms <= ?
         ORDER BY next_attempt_at_ms ASC, id ASC
         LIMIT ?",
    )
    .bind(now_ms)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn load_run_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    run_id: &str,
) -> AppResult<Option<AutomationRunRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, automation_id, event_id, event_seq, event_type,
                order_id, occurred_at_ms, status, reason_code, attempts,
                next_attempt_at_ms, created_at_ms, finished_at
         FROM connect_automation_runs
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(run_id)
    .bind(est_id)
    .fetch_optional(conn)
    .await?)
}

pub async fn finish_run_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    run_id: &str,
    status: &str,
    reason_code: Option<&str>,
    attempts: i64,
    finished_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE connect_automation_runs
         SET status = ?, reason_code = ?, attempts = ?, finished_at = ?
         WHERE id = ? AND establishment_id = ? AND status = 'pending'",
    )
    .bind(status)
    .bind(reason_code)
    .bind(attempts)
    .bind(finished_at)
    .bind(run_id)
    .bind(est_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn retry_run_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    run_id: &str,
    attempts: i64,
    next_attempt_at_ms: i64,
    reason_code: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE connect_automation_runs
         SET attempts = ?, next_attempt_at_ms = ?, reason_code = ?
         WHERE id = ? AND establishment_id = ? AND status = 'pending'",
    )
    .bind(attempts)
    .bind(next_attempt_at_ms)
    .bind(reason_code)
    .bind(run_id)
    .bind(est_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn prune_runs_older_than(
    pool: &SqlitePool,
    cutoff_ms: i64,
    limit: i64,
) -> AppResult<u64> {
    let res = sqlx::query(
        "DELETE FROM connect_automation_runs
         WHERE id IN (
             SELECT id FROM connect_automation_runs
             WHERE created_at_ms < ? AND status IN ('succeeded', 'skipped', 'failed')
             LIMIT ?
         )",
    )
    .bind(cutoff_ms)
    .bind(limit)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
