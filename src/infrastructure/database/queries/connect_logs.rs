use sqlx::SqlitePool;

use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone)]
pub struct NewRequestLog {
    pub id: String,
    pub establishment_id: String,
    pub credential_id: Option<String>,
    pub method: String,
    pub route_template: String,
    pub status_code: i64,
    pub reason_code: Option<String>,
    pub latency_ms: i64,
    pub request_id: String,
    pub created_at_ms: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RequestLogRow {
    pub id: String,
    pub credential_label: Option<String>,
    pub method: String,
    pub route_template: String,
    pub status_code: i64,
    pub reason_code: Option<String>,
    pub latency_ms: i64,
    pub request_id: String,
    pub created_at: String,
}

/// Inserts one batch. Rows of an establishment deleted in the meantime are skipped, so they
/// cannot fail the rows of the others.
pub async fn insert_batch(pool: &SqlitePool, batch: &[NewRequestLog]) -> AppResult<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut tx = begin_immediate(pool).await?;
    for entry in batch {
        sqlx::query(
            "INSERT INTO connect_request_logs (
                id, establishment_id, credential_id, method, route_template,
                status_code, reason_code, latency_ms, request_id,
                created_at_ms, created_at
             ) SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
             WHERE EXISTS (SELECT 1 FROM establishments WHERE id = ?)",
        )
        .bind(&entry.id)
        .bind(&entry.establishment_id)
        .bind(entry.credential_id.as_deref())
        .bind(&entry.method)
        .bind(&entry.route_template)
        .bind(entry.status_code)
        .bind(entry.reason_code.as_deref())
        .bind(entry.latency_ms)
        .bind(&entry.request_id)
        .bind(entry.created_at_ms)
        .bind(&entry.created_at)
        .bind(&entry.establishment_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn list_recent_for_est(
    pool: &SqlitePool,
    est_id: &str,
    limit: i64,
) -> AppResult<Vec<RequestLogRow>> {
    Ok(sqlx::query_as(
        "SELECT l.id, c.label AS credential_label, l.method, l.route_template, l.status_code,
                l.reason_code, l.latency_ms, l.request_id, l.created_at
         FROM connect_request_logs l
         LEFT JOIN connect_credentials c
            ON c.id = l.credential_id AND c.establishment_id = l.establishment_id
         WHERE l.establishment_id = ?
         ORDER BY l.created_at_ms DESC, l.id DESC
         LIMIT ?",
    )
    .bind(est_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn prune_older_than(pool: &SqlitePool, cutoff_ms: i64, limit: i64) -> AppResult<u64> {
    let res = sqlx::query(
        "DELETE FROM connect_request_logs
         WHERE id IN (
             SELECT id FROM connect_request_logs
             WHERE created_at_ms < ?
             LIMIT ?
         )",
    )
    .bind(cutoff_ms)
    .bind(limit)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
