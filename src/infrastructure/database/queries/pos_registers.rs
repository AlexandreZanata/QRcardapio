//! Persistence for physical counter cash registers.

use sqlx::{SqliteExecutor, SqlitePool};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosCashRegister {
    pub id: String,
    pub establishment_id: String,
    pub name: String,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

pub async fn get<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    id: &str,
) -> AppResult<Option<PosCashRegister>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, name, is_active, created_at, updated_at
         FROM pos_cash_registers WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(id)
    .fetch_optional(executor)
    .await?)
}

pub async fn list<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosCashRegister>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, name, is_active, created_at, updated_at
         FROM pos_cash_registers WHERE establishment_id = ?
         ORDER BY is_active DESC, name ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn insert(
    pool: &SqlitePool,
    id: &str,
    establishment_id: &str,
    name: &str,
    now: &str,
) -> AppResult<PosCashRegister> {
    Ok(sqlx::query_as(
        "INSERT INTO pos_cash_registers (id, establishment_id, name, is_active, created_at, updated_at)
         VALUES (?, ?, ?, 1, ?, ?)
         RETURNING id, establishment_id, name, is_active, created_at, updated_at",
    )
    .bind(id)
    .bind(establishment_id)
    .bind(name)
    .bind(now)
    .bind(now)
    .fetch_one(pool)
    .await?)
}

pub async fn toggle_active<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    id: &str,
    now: &str,
) -> AppResult<Option<bool>> {
    Ok(sqlx::query_scalar(
        "UPDATE pos_cash_registers SET is_active = CASE WHEN is_active = 1 THEN 0 ELSE 1 END, updated_at = ?
         WHERE establishment_id = ? AND id = ?
         RETURNING is_active",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(id)
    .fetch_optional(executor)
    .await?)
}
