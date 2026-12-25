use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::domain::connect::DISABLE_AFTER_CONSECUTIVE_FAILURES;
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeliveryLogRow {
    pub id: String,
    pub endpoint_id: String,
    pub event_id: String,
    pub event_type: String,
    pub status: String,
    pub attempts: i64,
    pub last_status_code: Option<i64>,
    pub last_error_code: Option<String>,
    pub delivered_at: Option<String>,
    pub created_at: String,
}

pub struct NewDelivery<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub endpoint_id: &'a str,
    pub event_id: &'a str,
    pub event_seq: i64,
    pub event_type: &'a str,
    pub aggregate_type: &'a str,
    pub aggregate_id: &'a str,
    pub envelope_json: &'a str,
    pub next_attempt_at_ms: i64,
    pub first_attempt_deadline_ms: i64,
    pub created_at_ms: i64,
    pub now: &'a str,
}

/// Inserts a delivery row inside the outbox transaction. Duplicate `(endpoint_id, event_id)` is ignored.
pub async fn enqueue_in(
    tx: &mut Transaction<'_, Sqlite>,
    row: &NewDelivery<'_>,
) -> AppResult<bool> {
    let res = sqlx::query(
        "INSERT INTO connect_webhook_deliveries (
            id, establishment_id, endpoint_id, event_id, event_seq,
            event_type, aggregate_type, aggregate_id, envelope_json,
            status, attempts, next_attempt_at_ms, first_attempt_deadline_ms,
            created_at_ms, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', 0, ?, ?, ?, ?, ?)
         ON CONFLICT (endpoint_id, event_id) DO NOTHING",
    )
    .bind(row.id)
    .bind(row.establishment_id)
    .bind(row.endpoint_id)
    .bind(row.event_id)
    .bind(row.event_seq)
    .bind(row.event_type)
    .bind(row.aggregate_type)
    .bind(row.aggregate_id)
    .bind(row.envelope_json)
    .bind(row.next_attempt_at_ms)
    .bind(row.first_attempt_deadline_ms)
    .bind(row.created_at_ms)
    .bind(row.now)
    .bind(row.now)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn mark_delivered(
    pool: &SqlitePool,
    est_id: &str,
    endpoint_id: &str,
    delivery_id: &str,
    lease_token: &str,
    status_code: i64,
    now: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let updated = sqlx::query(
        "UPDATE connect_webhook_deliveries
         SET status = 'delivered', attempts = attempts + 1, last_status_code = ?,
             last_error_code = NULL, delivered_at = ?, lease_token = NULL,
             lease_until_ms = NULL, updated_at = ?
         WHERE id = ? AND establishment_id = ? AND lease_token = ? AND status = 'in_flight'",
    )
    .bind(status_code)
    .bind(now)
    .bind(now)
    .bind(delivery_id)
    .bind(est_id)
    .bind(lease_token)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 1 {
        sqlx::query(
            "UPDATE connect_webhook_endpoints
             SET consecutive_failures = 0, last_delivery_at = ?,
                 last_status_code = ?, updated_at = ?
             WHERE id = ? AND establishment_id = ?",
        )
        .bind(now)
        .bind(status_code)
        .bind(now)
        .bind(endpoint_id)
        .bind(est_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Records a failed attempt. A delivery that gives up disables its endpoint when the last attempts
/// to that endpoint all failed.
#[allow(clippy::too_many_arguments)]
pub async fn mark_failed(
    pool: &SqlitePool,
    est_id: &str,
    endpoint_id: &str,
    delivery_id: &str,
    lease_token: &str,
    dead_letter: bool,
    next_attempt_at_ms: i64,
    status_code: Option<i64>,
    error_code: &str,
    now: &str,
) -> AppResult<()> {
    let next_status = if dead_letter {
        "dead_letter"
    } else {
        "pending"
    };
    let mut tx = begin_immediate(pool).await?;
    let updated = sqlx::query(
        "UPDATE connect_webhook_deliveries
         SET status = ?, attempts = attempts + 1, next_attempt_at_ms = ?,
             last_status_code = ?, last_error_code = ?, lease_token = NULL,
             lease_until_ms = NULL, updated_at = ?
         WHERE id = ? AND establishment_id = ? AND lease_token = ? AND status = 'in_flight'",
    )
    .bind(next_status)
    .bind(next_attempt_at_ms)
    .bind(status_code)
    .bind(error_code)
    .bind(now)
    .bind(delivery_id)
    .bind(est_id)
    .bind(lease_token)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 1 {
        sqlx::query(
            "UPDATE connect_webhook_endpoints
             SET consecutive_failures = consecutive_failures + 1,
                 last_delivery_at = ?,
                 last_status_code = ?,
                 updated_at = ?
             WHERE id = ? AND establishment_id = ?",
        )
        .bind(now)
        .bind(status_code)
        .bind(now)
        .bind(endpoint_id)
        .bind(est_id)
        .execute(&mut *tx)
        .await?;
        if dead_letter {
            sqlx::query(
                "UPDATE connect_webhook_endpoints
                 SET enabled = 0, disabled_reason = 'repeated_failures'
                 WHERE id = ? AND establishment_id = ? AND enabled = 1
                   AND consecutive_failures >= ?",
            )
            .bind(endpoint_id)
            .bind(est_id)
            .bind(DISABLE_AFTER_CONSECUTIVE_FAILURES)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

pub async fn list_recent_for_est(
    pool: &SqlitePool,
    est_id: &str,
    limit: i64,
) -> AppResult<Vec<DeliveryLogRow>> {
    Ok(sqlx::query_as(
        "SELECT id, endpoint_id, event_id, event_type, status, attempts,
                last_status_code, last_error_code, delivered_at, created_at
         FROM connect_webhook_deliveries
         WHERE establishment_id = ?
         ORDER BY created_at_ms DESC, id DESC
         LIMIT ?",
    )
    .bind(est_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn prune_older_than(pool: &SqlitePool, cutoff_ms: i64, limit: i64) -> AppResult<u64> {
    let res = sqlx::query(
        "DELETE FROM connect_webhook_deliveries
         WHERE id IN (
             SELECT id FROM connect_webhook_deliveries
             WHERE created_at_ms < ? AND status IN ('delivered', 'dead_letter')
             LIMIT ?
         )",
    )
    .bind(cutoff_ms)
    .bind(limit)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
