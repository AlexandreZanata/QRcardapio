//! Persistence for the active PIN-switched POS operator attached to a login session.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosActiveOperator {
    pub session_id: String,
    pub establishment_id: String,
    pub switch_id: String,
    pub operator_id: String,
    pub started_at: String,
    pub last_used_at: String,
}

pub async fn get<'e>(
    executor: impl SqliteExecutor<'e>,
    session_id: &str,
) -> AppResult<Option<PosActiveOperator>> {
    Ok(sqlx::query_as(
        "SELECT session_id, establishment_id, switch_id, operator_id, started_at, last_used_at
         FROM pos_active_operators
         WHERE session_id = ?",
    )
    .bind(session_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn exists_for_session<'e>(
    executor: impl SqliteExecutor<'e>,
    session_id: &str,
) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pos_active_operators WHERE session_id = ?)",
        )
        .bind(session_id)
        .fetch_one(executor)
        .await?,
    )
}

pub async fn exists_for_token_hash<'e>(
    executor: impl SqliteExecutor<'e>,
    token_hash: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM pos_active_operators ao
             JOIN sessions s ON s.id = ao.session_id
             WHERE s.token_hash = ?
         )",
    )
    .bind(token_hash)
    .fetch_one(executor)
    .await?)
}

pub async fn delete_for_token_hash<'e>(
    executor: impl SqliteExecutor<'e>,
    token_hash: &str,
) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM pos_active_operators
         WHERE session_id = (SELECT id FROM sessions WHERE token_hash = ?)",
    )
    .bind(token_hash)
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn upsert_in(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    establishment_id: &str,
    switch_id: &str,
    operator_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_active_operators (
            session_id, establishment_id, switch_id, operator_id, started_at, last_used_at
         ) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (session_id) DO UPDATE SET
            establishment_id = excluded.establishment_id,
            switch_id = excluded.switch_id,
            operator_id = excluded.operator_id,
            started_at = excluded.started_at,
            last_used_at = excluded.last_used_at",
    )
    .bind(session_id)
    .bind(establishment_id)
    .bind(switch_id)
    .bind(operator_id)
    .bind(now)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Locks every terminal switched to this operator until somebody types a valid PIN there. The row
/// stays, so no terminal falls back to its signed-in account. The new `switch_id` also stops open
/// forms and a `touch` that runs at the same time.
pub async fn lock_terminals_of_operator_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    operator_id: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE pos_active_operators
         SET switch_id = lower(hex(randomblob(32))), last_used_at = '1970-01-01T00:00:00+00:00'
         WHERE establishment_id = ? AND operator_id = ?",
    )
    .bind(establishment_id)
    .bind(operator_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn touch_in(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query("UPDATE pos_active_operators SET last_used_at = ? WHERE session_id = ?")
        .bind(now)
        .bind(session_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn touch<'e>(
    executor: impl SqliteExecutor<'e>,
    session_id: &str,
    switch_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE pos_active_operators SET last_used_at = ?
         WHERE session_id = ? AND switch_id = ?",
    )
    .bind(now)
    .bind(session_id)
    .bind(switch_id)
    .execute(executor)
    .await?;
    Ok(())
}
