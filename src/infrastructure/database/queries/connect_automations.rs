//! Tenant-scoped SQL queries for QR Connect automations (`connect_automations`).

mod runs;

pub use runs::*;

use sqlx::{Sqlite, SqliteConnection, SqlitePool, Transaction};

use crate::domain::connect::automations::MAX_AUTOMATIONS;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AutomationRow {
    pub id: String,
    pub establishment_id: String,
    pub recipe: String,
    pub trigger_event: String,
    pub amount_centavos: Option<i64>,
    pub webhook_endpoint_id: Option<String>,
    pub enabled: i64,
    pub disabled_reason: Option<String>,
    pub enabled_at_ms: i64,
    pub created_at: String,
    pub updated_at: String,
}

pub struct NewAutomation<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub recipe: &'a str,
    pub trigger_event: &'a str,
    pub amount_centavos: Option<i64>,
    pub webhook_endpoint_id: Option<&'a str>,
    pub enabled_at_ms: i64,
    pub created_by: &'a str,
    pub now: &'a str,
}

#[derive(sqlx::FromRow)]
struct ExistingAutomation {
    establishment_id: String,
    recipe: String,
    trigger_event: String,
    amount_centavos: Option<i64>,
    webhook_endpoint_id: Option<String>,
}

/// Inserts an automation idempotently by `form_id`. Returns `Ok(true)` when newly created,
/// `Ok(false)` when the same form was submitted again with identical fields.
pub async fn insert_automation(pool: &SqlitePool, row: &NewAutomation<'_>) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let existing: Option<ExistingAutomation> = sqlx::query_as(
        "SELECT establishment_id, recipe, trigger_event, amount_centavos, webhook_endpoint_id
         FROM connect_automations WHERE id = ?",
    )
    .bind(row.id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(ex) = existing {
        let same = ex.establishment_id == row.establishment_id
            && ex.recipe == row.recipe
            && ex.trigger_event == row.trigger_event
            && ex.amount_centavos == row.amount_centavos
            && ex.webhook_endpoint_id.as_deref() == row.webhook_endpoint_id;
        return if same {
            Ok(false)
        } else {
            Err(AppError::Conflict(
                "connect.automations.error.already_created",
            ))
        };
    }
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connect_automations WHERE establishment_id = ?")
            .bind(row.establishment_id)
            .fetch_one(&mut *tx)
            .await?;
    if count >= MAX_AUTOMATIONS {
        return Err(AppError::Conflict("connect.automations.error.limit"));
    }
    sqlx::query(
        "INSERT INTO connect_automations (
            id, establishment_id, recipe, trigger_event, amount_centavos, webhook_endpoint_id,
            enabled, disabled_reason, enabled_at_ms, created_by, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, 1, NULL, ?, ?, ?, ?)",
    )
    .bind(row.id)
    .bind(row.establishment_id)
    .bind(row.recipe)
    .bind(row.trigger_event)
    .bind(row.amount_centavos)
    .bind(row.webhook_endpoint_id)
    .bind(row.enabled_at_ms)
    .bind(row.created_by)
    .bind(row.now)
    .bind(row.now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn has_automations(pool: &SqlitePool, est_id: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM connect_automations WHERE establishment_id = ?)",
    )
    .bind(est_id)
    .fetch_one(pool)
    .await?)
}

pub async fn list_for_est(pool: &SqlitePool, est_id: &str) -> AppResult<Vec<AutomationRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, recipe, trigger_event, amount_centavos, webhook_endpoint_id,
                enabled, disabled_reason, enabled_at_ms, created_at, updated_at
         FROM connect_automations
         WHERE establishment_id = ?
         ORDER BY created_at DESC, id DESC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?)
}

pub async fn find_for_est(
    pool: &SqlitePool,
    est_id: &str,
    id: &str,
) -> AppResult<Option<AutomationRow>> {
    let mut conn = pool.acquire().await?;
    load_automation_in(&mut conn, est_id, id).await
}

pub async fn load_automation_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    id: &str,
) -> AppResult<Option<AutomationRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, recipe, trigger_event, amount_centavos, webhook_endpoint_id,
                enabled, disabled_reason, enabled_at_ms, created_at, updated_at
         FROM connect_automations
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(id)
    .bind(est_id)
    .fetch_optional(conn)
    .await?)
}

pub async fn list_enabled_for_event_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    event_type: &str,
) -> AppResult<Vec<AutomationRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, recipe, trigger_event, amount_centavos, webhook_endpoint_id,
                enabled, disabled_reason, enabled_at_ms, created_at, updated_at
         FROM connect_automations
         WHERE establishment_id = ? AND trigger_event = ? AND enabled = 1",
    )
    .bind(est_id)
    .bind(event_type)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn enable(
    pool: &SqlitePool,
    est_id: &str,
    id: &str,
    enabled_at_ms: i64,
    now: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE connect_automations
         SET enabled = 1, disabled_reason = NULL, enabled_at_ms = ?, updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(enabled_at_ms)
    .bind(now)
    .bind(id)
    .bind(est_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn disable(
    pool: &SqlitePool,
    est_id: &str,
    id: &str,
    reason: &str,
    now: &str,
) -> AppResult<bool> {
    let mut conn = pool.acquire().await?;
    disable_in(&mut conn, est_id, id, reason, now).await
}

pub async fn disable_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    id: &str,
    reason: &str,
    now: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE connect_automations
         SET disabled_reason = CASE WHEN enabled = 1 THEN ? ELSE disabled_reason END,
             enabled = 0,
             updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(reason)
    .bind(now)
    .bind(id)
    .bind(est_id)
    .execute(conn)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn delete(pool: &SqlitePool, est_id: &str, id: &str) -> AppResult<bool> {
    let res = sqlx::query("DELETE FROM connect_automations WHERE id = ? AND establishment_id = ?")
        .bind(id)
        .bind(est_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() == 1)
}
