//! Leases that hand queued QR Connect webhook deliveries to the sender.

use sqlx::SqlitePool;

use crate::domain::connect::MAX_SENDS_PER_ESTABLISHMENT;
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ClaimedDelivery {
    pub id: String,
    pub establishment_id: String,
    pub endpoint_id: String,
    pub event_id: String,
    pub event_seq: i64,
    pub event_type: String,
    pub envelope_json: String,
    pub attempts: i64,
    pub first_attempt_deadline_ms: i64,
    pub url: String,
    pub secret_version: i64,
    pub previous_secret_version: Option<i64>,
    pub previous_secret_expires_at_ms: Option<i64>,
}

/// Due deliveries of active establishments and enabled endpoints, in claim order. Later events of
/// an aggregate wait for the earlier ones of the same endpoint. `turn` numbers the deliveries of
/// each establishment after those it already has in flight, so establishments alternate.
const CLAIMABLE: &str = "WITH due AS (
         SELECT d.id, d.next_attempt_at_ms, d.event_seq,
                ROW_NUMBER() OVER (
                    PARTITION BY d.establishment_id
                    ORDER BY d.next_attempt_at_ms, d.event_seq, d.id
                ) + (
                    SELECT COUNT(*) FROM connect_webhook_deliveries busy
                    WHERE busy.status = 'in_flight'
                      AND busy.establishment_id = d.establishment_id
                ) AS turn
         FROM connect_webhook_deliveries d
         INNER JOIN connect_webhook_endpoints e
            ON e.id = d.endpoint_id AND e.establishment_id = d.establishment_id
         WHERE d.status = 'pending'
           AND d.next_attempt_at_ms <= ?1
           AND d.first_attempt_deadline_ms > ?1
           AND e.enabled = 1
           AND COALESCE(
               (SELECT s.status FROM establishment_operational_states s
                WHERE s.establishment_id = d.establishment_id),
               'active'
           ) = 'active'
           AND NOT EXISTS (
               SELECT 1 FROM connect_webhook_deliveries earlier
               WHERE earlier.endpoint_id = d.endpoint_id
                 AND earlier.aggregate_type = d.aggregate_type
                 AND earlier.aggregate_id = d.aggregate_id
                 AND earlier.status IN ('pending', 'in_flight')
                 AND earlier.event_seq < d.event_seq
           )
     )
     SELECT d.id, d.establishment_id, d.endpoint_id, d.event_id, d.event_seq,
            d.event_type, d.envelope_json, d.attempts, d.first_attempt_deadline_ms,
            e.url, e.secret_version, e.previous_secret_version, e.previous_secret_expires_at_ms
     FROM due
     INNER JOIN connect_webhook_deliveries d ON d.id = due.id
     INNER JOIN connect_webhook_endpoints e
        ON e.id = d.endpoint_id AND e.establishment_id = d.establishment_id
     WHERE due.turn <= ?2
     ORDER BY due.turn, due.next_attempt_at_ms, due.event_seq, due.id
     LIMIT ?3";

/// Read-only check that keeps the sender away from the SQLite write lock while nothing can be
/// claimed, including when every due delivery waits for its turn.
pub async fn has_claimable(pool: &SqlitePool, now_ms: i64) -> AppResult<bool> {
    let expired_lease: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM connect_webhook_deliveries
             WHERE status = 'in_flight' AND lease_until_ms <= ?
         )",
    )
    .bind(now_ms)
    .fetch_one(pool)
    .await?;
    if expired_lease {
        return Ok(true);
    }
    let next: Option<ClaimedDelivery> = sqlx::query_as(CLAIMABLE)
        .bind(now_ms)
        .bind(MAX_SENDS_PER_ESTABLISHMENT)
        .bind(1)
        .fetch_optional(pool)
        .await?;
    Ok(next.is_some())
}

/// Leases up to `limit` claimable deliveries, at most `MAX_SENDS_PER_ESTABLISHMENT` in flight for
/// each establishment.
pub async fn claim_due_batch(
    pool: &SqlitePool,
    now_ms: i64,
    lease_token: &str,
    lease_duration_ms: i64,
    limit: i64,
) -> AppResult<Vec<ClaimedDelivery>> {
    let mut tx = begin_immediate(pool).await?;

    sqlx::query(
        "UPDATE connect_webhook_deliveries
         SET status = 'pending', lease_token = NULL, lease_until_ms = NULL
         WHERE status = 'in_flight' AND lease_until_ms <= ?",
    )
    .bind(now_ms)
    .execute(&mut *tx)
    .await?;

    let rows: Vec<ClaimedDelivery> = sqlx::query_as(CLAIMABLE)
        .bind(now_ms)
        .bind(MAX_SENDS_PER_ESTABLISHMENT)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

    let lease_until_ms = now_ms.saturating_add(lease_duration_ms);
    for row in &rows {
        sqlx::query(
            "UPDATE connect_webhook_deliveries
             SET status = 'in_flight', lease_token = ?, lease_until_ms = ?
             WHERE id = ? AND establishment_id = ? AND status = 'pending'",
        )
        .bind(lease_token)
        .bind(lease_until_ms)
        .bind(&row.id)
        .bind(&row.establishment_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(rows)
}

/// Releases an in-flight delivery without counting a failure (Connect is not entitled now).
pub async fn release_paused(
    pool: &SqlitePool,
    est_id: &str,
    delivery_id: &str,
    lease_token: &str,
    next_attempt_at_ms: i64,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE connect_webhook_deliveries
         SET status = 'pending', next_attempt_at_ms = ?,
             lease_token = NULL, lease_until_ms = NULL
         WHERE id = ? AND establishment_id = ? AND lease_token = ? AND status = 'in_flight'",
    )
    .bind(next_attempt_at_ms)
    .bind(delivery_id)
    .bind(est_id)
    .bind(lease_token)
    .execute(pool)
    .await?;
    Ok(())
}

/// Dead-letters queued deliveries whose window ended before they could be sent.
pub async fn expire_unsent(
    pool: &SqlitePool,
    now_ms: i64,
    updated_at: &str,
    limit: i64,
) -> AppResult<u64> {
    let res = sqlx::query(
        "UPDATE connect_webhook_deliveries
         SET status = 'dead_letter', last_error_code = 'connect.webhook.window_expired',
             updated_at = ?
         WHERE id IN (
             SELECT id FROM connect_webhook_deliveries
             WHERE status = 'pending' AND first_attempt_deadline_ms <= ?
             LIMIT ?
         )",
    )
    .bind(updated_at)
    .bind(now_ms)
    .bind(limit)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
