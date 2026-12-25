//! Persistence for monotonic per-establishment non-fiscal receipt numbers and snapshots.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosReceipt {
    pub id: String,
    pub establishment_id: String,
    pub order_id: String,
    pub receipt_number: i64,
    pub kind: String,
    pub locale: String,
    pub non_fiscal_label: String,
    pub snapshot_json: String,
    pub reprint_count: i64,
    pub issued_at: String,
}

pub async fn next_receipt_number_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "INSERT INTO pos_receipt_sequences (establishment_id, last_number)
         VALUES (?1, 1)
         ON CONFLICT (establishment_id) DO UPDATE SET last_number = last_number + 1
         WHERE establishment_id = ?1
         RETURNING last_number",
    )
    .bind(establishment_id)
    .fetch_one(&mut **tx)
    .await?)
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    establishment_id: &str,
    order_id: &str,
    receipt_number: i64,
    kind: &str,
    locale: &str,
    non_fiscal_label: &str,
    snapshot_json: &str,
    issued_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_receipts (
            id, establishment_id, order_id, receipt_number, kind,
            locale, non_fiscal_label, snapshot_json, reprint_count, issued_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?)",
    )
    .bind(id)
    .bind(establishment_id)
    .bind(order_id)
    .bind(receipt_number)
    .bind(kind)
    .bind(locale)
    .bind(non_fiscal_label)
    .bind(snapshot_json)
    .bind(issued_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    id: &str,
) -> AppResult<Option<PosReceipt>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, order_id, receipt_number, kind,
                locale, non_fiscal_label, snapshot_json, reprint_count, issued_at
         FROM pos_receipts WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(id)
    .fetch_optional(executor)
    .await?)
}

pub async fn get_by_order_kind<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
    kind: &str,
) -> AppResult<Option<PosReceipt>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, order_id, receipt_number, kind,
                locale, non_fiscal_label, snapshot_json, reprint_count, issued_at
         FROM pos_receipts WHERE establishment_id = ? AND order_id = ? AND kind = ?",
    )
    .bind(establishment_id)
    .bind(order_id)
    .bind(kind)
    .fetch_optional(executor)
    .await?)
}

pub async fn increment_reprint<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    id: &str,
) -> AppResult<Option<i64>> {
    Ok(sqlx::query_scalar(
        "UPDATE pos_receipts SET reprint_count = reprint_count + 1
         WHERE establishment_id = ? AND id = ?
         RETURNING reprint_count",
    )
    .bind(establishment_id)
    .bind(id)
    .fetch_optional(executor)
    .await?)
}

pub async fn list_all_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosReceipt>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, order_id, receipt_number, kind,
                locale, non_fiscal_label, snapshot_json, reprint_count, issued_at
         FROM pos_receipts WHERE establishment_id = ?
         ORDER BY receipt_number ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}
