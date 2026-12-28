use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::domain::connect::MAX_WEBHOOK_ENDPOINTS;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WebhookEndpointRow {
    pub id: String,
    pub establishment_id: String,
    pub label: String,
    pub url: String,
    pub event_types_json: String,
    pub secret_version: i64,
    pub previous_secret_version: Option<i64>,
    pub previous_secret_expires_at_ms: Option<i64>,
    pub enabled: i64,
    pub disabled_reason: Option<String>,
    pub consecutive_failures: i64,
    pub last_delivery_at: Option<String>,
    pub last_status_code: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

pub struct NewWebhookEndpoint<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub secret_version: i64,
    pub label: &'a str,
    pub url: &'a str,
    pub event_types_json: &'a str,
    pub created_by: &'a str,
    pub now: &'a str,
}

/// Creates the endpoint and answers its secret version. The same form sent again answers the
/// endpoint it already created, so the owner never holds a secret of a second one.
pub async fn insert(pool: &SqlitePool, ep: &NewWebhookEndpoint<'_>) -> AppResult<i64> {
    let mut tx = begin_immediate(pool).await?;
    let existing: Option<(String, String, String, String, i64)> = sqlx::query_as(
        "SELECT establishment_id, label, url, event_types_json, secret_version
         FROM connect_webhook_endpoints WHERE id = ?",
    )
    .bind(ep.id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((establishment_id, label, url, event_types_json, secret_version)) = existing {
        let same_form = establishment_id == ep.establishment_id
            && label == ep.label
            && url == ep.url
            && event_types_json == ep.event_types_json;
        return if same_form {
            Ok(secret_version)
        } else {
            Err(AppError::Conflict("connect.error.webhook_already_created"))
        };
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connect_webhook_endpoints WHERE establishment_id = ?",
    )
    .bind(ep.establishment_id)
    .fetch_one(&mut *tx)
    .await?;

    if count >= MAX_WEBHOOK_ENDPOINTS {
        return Err(AppError::Conflict("connect.error.webhook_limit"));
    }

    sqlx::query(
        "INSERT INTO connect_webhook_endpoints (
            id, establishment_id, label, url, event_types_json,
            secret_version, enabled, consecutive_failures,
            created_by, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, 1, 0, ?, ?, ?)",
    )
    .bind(ep.id)
    .bind(ep.establishment_id)
    .bind(ep.label)
    .bind(ep.url)
    .bind(ep.event_types_json)
    .bind(ep.secret_version)
    .bind(ep.created_by)
    .bind(ep.now)
    .bind(ep.now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(ep.secret_version)
}

pub async fn list_for_est(pool: &SqlitePool, est_id: &str) -> AppResult<Vec<WebhookEndpointRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, label, url, event_types_json,
                secret_version, previous_secret_version, previous_secret_expires_at_ms,
                enabled, disabled_reason, consecutive_failures,
                last_delivery_at, last_status_code, created_at, updated_at
         FROM connect_webhook_endpoints
         WHERE establishment_id = ?
         ORDER BY created_at DESC, id DESC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?)
}

pub async fn list_enabled_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
) -> AppResult<Vec<WebhookEndpointRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, label, url, event_types_json,
                secret_version, previous_secret_version, previous_secret_expires_at_ms,
                enabled, disabled_reason, consecutive_failures,
                last_delivery_at, last_status_code, created_at, updated_at
         FROM connect_webhook_endpoints
         WHERE establishment_id = ? AND enabled = 1",
    )
    .bind(est_id)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn find_for_est(
    pool: &SqlitePool,
    est_id: &str,
    endpoint_id: &str,
) -> AppResult<Option<WebhookEndpointRow>> {
    let mut conn = pool.acquire().await?;
    find_for_est_in(&mut conn, est_id, endpoint_id).await
}

pub async fn find_for_est_in(
    conn: &mut sqlx::SqliteConnection,
    est_id: &str,
    endpoint_id: &str,
) -> AppResult<Option<WebhookEndpointRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, label, url, event_types_json,
                secret_version, previous_secret_version, previous_secret_expires_at_ms,
                enabled, disabled_reason, consecutive_failures,
                last_delivery_at, last_status_code, created_at, updated_at
         FROM connect_webhook_endpoints
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(endpoint_id)
    .bind(est_id)
    .fetch_optional(conn)
    .await?)
}

/// Replaces `expected_version` by the next one and keeps it valid until `overlap_expires_at_ms`.
/// Returns `None` when the endpoint is missing or already has another version.
pub async fn rotate_secret(
    pool: &SqlitePool,
    est_id: &str,
    endpoint_id: &str,
    expected_version: i64,
    overlap_expires_at_ms: i64,
    now: &str,
) -> AppResult<Option<i64>> {
    Ok(sqlx::query_scalar(
        "UPDATE connect_webhook_endpoints
         SET previous_secret_version = secret_version,
             previous_secret_expires_at_ms = ?,
             secret_version = secret_version + 1,
             updated_at = ?
         WHERE id = ? AND establishment_id = ? AND secret_version = ?
         RETURNING secret_version",
    )
    .bind(overlap_expires_at_ms)
    .bind(now)
    .bind(endpoint_id)
    .bind(est_id)
    .bind(expected_version)
    .fetch_optional(pool)
    .await?)
}

pub async fn enable(
    pool: &SqlitePool,
    est_id: &str,
    endpoint_id: &str,
    now: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE connect_webhook_endpoints
         SET enabled = 1, disabled_reason = NULL, consecutive_failures = 0, updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(now)
    .bind(endpoint_id)
    .bind(est_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn disable(
    pool: &SqlitePool,
    est_id: &str,
    endpoint_id: &str,
    now: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE connect_webhook_endpoints
         SET enabled = 0, disabled_reason = 'manual', updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(now)
    .bind(endpoint_id)
    .bind(est_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn delete(pool: &SqlitePool, est_id: &str, endpoint_id: &str) -> AppResult<bool> {
    let res =
        sqlx::query("DELETE FROM connect_webhook_endpoints WHERE id = ? AND establishment_id = ?")
            .bind(endpoint_id)
            .bind(est_id)
            .execute(pool)
            .await?;
    Ok(res.rows_affected() == 1)
}
