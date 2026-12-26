//! Per-credential idempotency storage for non-GET `/api/v1/*` calls.

use sqlx::{SqliteConnection, SqlitePool};

use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct IdempotencyRecord {
    pub request_hash: String,
    pub status_code: i64,
    pub response_body: String,
    pub expires_at_ms: i64,
}

pub struct NewIdempotencyRecord<'a> {
    pub establishment_id: &'a str,
    pub credential_id: &'a str,
    pub idempotency_key: &'a str,
    pub request_hash: &'a str,
    pub status_code: i64,
    pub response_body: &'a str,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

pub async fn find_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    credential_id: &str,
    key: &str,
) -> AppResult<Option<IdempotencyRecord>> {
    Ok(sqlx::query_as(
        "SELECT request_hash, status_code, response_body, expires_at_ms
         FROM connect_idempotency_records
         WHERE establishment_id = ? AND credential_id = ? AND idempotency_key = ?",
    )
    .bind(est_id)
    .bind(credential_id)
    .bind(key)
    .fetch_optional(conn)
    .await?)
}

pub async fn find_live(
    pool: &SqlitePool,
    est_id: &str,
    credential_id: &str,
    key: &str,
    now_ms: i64,
) -> AppResult<Option<IdempotencyRecord>> {
    Ok(sqlx::query_as(
        "SELECT request_hash, status_code, response_body, expires_at_ms
         FROM connect_idempotency_records
         WHERE establishment_id = ? AND credential_id = ? AND idempotency_key = ?
           AND expires_at_ms > ?",
    )
    .bind(est_id)
    .bind(credential_id)
    .bind(key)
    .bind(now_ms)
    .fetch_optional(pool)
    .await?)
}

/// Inserts a final response record, replacing any already-expired row for the same key.
pub async fn save_in(
    conn: &mut SqliteConnection,
    record: &NewIdempotencyRecord<'_>,
) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM connect_idempotency_records
         WHERE establishment_id = ? AND credential_id = ? AND idempotency_key = ?
           AND expires_at_ms <= ?",
    )
    .bind(record.establishment_id)
    .bind(record.credential_id)
    .bind(record.idempotency_key)
    .bind(record.created_at_ms)
    .execute(&mut *conn)
    .await?;

    sqlx::query(
        "INSERT INTO connect_idempotency_records (
            establishment_id, credential_id, idempotency_key, request_hash,
            status_code, response_body, created_at_ms, expires_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(record.establishment_id)
    .bind(record.credential_id)
    .bind(record.idempotency_key)
    .bind(record.request_hash)
    .bind(record.status_code)
    .bind(record.response_body)
    .bind(record.created_at_ms)
    .bind(record.expires_at_ms)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn save(pool: &SqlitePool, record: &NewIdempotencyRecord<'_>) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    save_in(&mut tx, record).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn prune_expired(pool: &SqlitePool, now_ms: i64, limit: i64) -> AppResult<u64> {
    let res = sqlx::query(
        "DELETE FROM connect_idempotency_records
         WHERE (credential_id, idempotency_key) IN (
             SELECT credential_id, idempotency_key FROM connect_idempotency_records
             WHERE expires_at_ms <= ?
             LIMIT ?
         )",
    )
    .bind(now_ms)
    .bind(limit)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
