//! Persistence for append-only discarded offline counter sales.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosDiscardedSale {
    pub id: String,
    pub establishment_id: String,
    pub idempotency_key: String,
    pub operator_id: String,
    pub cash_session_id: String,
    pub total_centavos: i64,
    pub reason: String,
    pub sold_at: Option<String>,
    pub discarded_by_account_id: String,
    pub discarded_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosDiscardedSaleExportRow {
    pub id: String,
    pub operator_code: String,
    pub cash_session_id: String,
    pub total_centavos: i64,
    pub reason: String,
    pub sold_at: Option<String>,
    pub discarded_at: String,
}

pub struct NewDiscardedSale<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub idempotency_key: &'a str,
    pub operator_id: &'a str,
    pub cash_session_id: &'a str,
    pub total_centavos: i64,
    pub reason: &'a str,
    pub sold_at: Option<&'a str>,
    pub discarded_by_account_id: &'a str,
    pub discarded_at: &'a str,
}

pub async fn find_by_idempotency_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    idempotency_key: &str,
) -> AppResult<Option<PosDiscardedSale>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, idempotency_key, operator_id, cash_session_id,
                total_centavos, reason, sold_at, discarded_by_account_id, discarded_at
         FROM pos_discarded_sales
         WHERE establishment_id = ? AND idempotency_key = ?",
    )
    .bind(establishment_id)
    .bind(idempotency_key)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn exists_by_idempotency_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    idempotency_key: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM pos_discarded_sales
             WHERE establishment_id = ? AND idempotency_key = ?
         )",
    )
    .bind(establishment_id)
    .bind(idempotency_key)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewDiscardedSale<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_discarded_sales (
            id, establishment_id, idempotency_key, operator_id, cash_session_id,
            total_centavos, reason, sold_at, discarded_by_account_id, discarded_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.id)
    .bind(input.establishment_id)
    .bind(input.idempotency_key)
    .bind(input.operator_id)
    .bind(input.cash_session_id)
    .bind(input.total_centavos)
    .bind(input.reason)
    .bind(input.sold_at)
    .bind(input.discarded_by_account_id)
    .bind(input.discarded_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Export rows intentionally omit `idempotency_key` (same policy as `pos_sales`).
pub async fn list_all_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosDiscardedSaleExportRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, op.display_code AS operator_code, d.cash_session_id,
                d.total_centavos, d.reason, d.sold_at, d.discarded_at
         FROM pos_discarded_sales d
         JOIN pos_operators op
             ON op.establishment_id = d.establishment_id AND op.id = d.operator_id
         WHERE d.establishment_id = ?
         ORDER BY d.discarded_at ASC, d.id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}
