//! Persistence for QR POS operator PIN hashes, lockout counters, idle settings, and audit events.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::domain::pos::pin::DEFAULT_IDLE_MINUTES;
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosOperatorPin {
    pub operator_id: String,
    pub establishment_id: String,
    pub pin_hash: String,
    pub failed_attempts: i64,
    pub first_failed_at: Option<String>,
    pub locked_until: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosOperatorPinSummary {
    pub operator_id: String,
    pub locked_until: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosOperatorEventRow {
    pub id: String,
    pub operator_id: String,
    pub operator_code: String,
    pub kind: String,
    pub created_at: String,
    /// Code or e-mail of the signed-in account, when it is not the account of the operator.
    pub signed_in_as: Option<String>,
}

pub async fn get_pin<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    operator_id: &str,
) -> AppResult<Option<PosOperatorPin>> {
    Ok(sqlx::query_as(
        "SELECT operator_id, establishment_id, pin_hash, failed_attempts,
                first_failed_at, locked_until, created_at, updated_at
         FROM pos_operator_pins
         WHERE establishment_id = ? AND operator_id = ?",
    )
    .bind(establishment_id)
    .bind(operator_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn list_pin_summaries<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosOperatorPinSummary>> {
    Ok(sqlx::query_as(
        "SELECT operator_id, locked_until
         FROM pos_operator_pins
         WHERE establishment_id = ?",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn upsert_pin_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    operator_id: &str,
    pin_hash: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_operator_pins (
            operator_id, establishment_id, pin_hash, failed_attempts,
            first_failed_at, locked_until, created_at, updated_at
         ) VALUES (?, ?, ?, 0, NULL, NULL, ?, ?)
         ON CONFLICT (operator_id) DO UPDATE SET
            pin_hash = excluded.pin_hash,
            failed_attempts = 0,
            first_failed_at = NULL,
            locked_until = NULL,
            updated_at = excluded.updated_at
         WHERE establishment_id = excluded.establishment_id",
    )
    .bind(operator_id)
    .bind(establishment_id)
    .bind(pin_hash)
    .bind(now)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn delete_pin_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    operator_id: &str,
) -> AppResult<bool> {
    let result =
        sqlx::query("DELETE FROM pos_operator_pins WHERE establishment_id = ? AND operator_id = ?")
            .bind(establishment_id)
            .bind(operator_id)
            .execute(&mut **tx)
            .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn update_failures_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    operator_id: &str,
    failed_attempts: i64,
    first_failed_at: Option<&str>,
    locked_until: Option<&str>,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE pos_operator_pins
         SET failed_attempts = ?, first_failed_at = ?, locked_until = ?, updated_at = ?
         WHERE establishment_id = ? AND operator_id = ?",
    )
    .bind(failed_attempts)
    .bind(first_failed_at)
    .bind(locked_until)
    .bind(now)
    .bind(establishment_id)
    .bind(operator_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn reset_failures_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    operator_id: &str,
    now: &str,
) -> AppResult<()> {
    update_failures_in(tx, establishment_id, operator_id, 0, None, None, now).await
}

pub async fn idle_minutes_or_default<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<i64> {
    let row: Option<i64> =
        sqlx::query_scalar("SELECT idle_minutes FROM pos_pin_settings WHERE establishment_id = ?")
            .bind(establishment_id)
            .fetch_optional(executor)
            .await?;
    Ok(row.unwrap_or(DEFAULT_IDLE_MINUTES))
}

pub async fn upsert_idle_minutes<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    idle_minutes: i64,
    updated_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_pin_settings (establishment_id, idle_minutes, updated_at)
         VALUES (?, ?, ?)
         ON CONFLICT (establishment_id) DO UPDATE SET
            idle_minutes = excluded.idle_minutes,
            updated_at = excluded.updated_at",
    )
    .bind(establishment_id)
    .bind(idle_minutes)
    .bind(updated_at)
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn append_event_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    establishment_id: &str,
    operator_id: &str,
    kind: &str,
    signed_in_account_id: &str,
    created_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_operator_events (
            id, establishment_id, operator_id, kind, signed_in_account_id, created_at
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(establishment_id)
    .bind(operator_id)
    .bind(kind)
    .bind(signed_in_account_id)
    .bind(created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_recent_events<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    limit: i64,
) -> AppResult<Vec<PosOperatorEventRow>> {
    Ok(sqlx::query_as(
        "SELECT e.id, e.operator_id, op.display_code AS operator_code, e.kind, e.created_at,
                CASE WHEN e.signed_in_account_id <> op.account_id
                     THEN COALESCE(signed.display_code, a.email) END AS signed_in_as
         FROM pos_operator_events e
         JOIN pos_operators op
             ON op.establishment_id = e.establishment_id AND op.id = e.operator_id
         JOIN accounts a ON a.id = e.signed_in_account_id
         LEFT JOIN pos_operators signed
             ON signed.establishment_id = e.establishment_id
            AND signed.account_id = e.signed_in_account_id
         WHERE e.establishment_id = ?
         ORDER BY e.created_at DESC, e.id DESC
         LIMIT ?",
    )
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn list_all_events_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosOperatorEventRow>> {
    list_recent_events(executor, establishment_id, i64::MAX).await
}
