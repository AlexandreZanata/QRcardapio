//! Persistence for informational records of counter sales made offline.

use std::collections::HashMap;

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosOfflineSaleExportRow {
    pub order_id: String,
    pub operator_code: String,
    pub sold_at: String,
    pub received_at: String,
}

pub async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    order_id: &str,
    establishment_id: &str,
    operator_id: &str,
    sold_at: &str,
    received_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_offline_sales (order_id, establishment_id, operator_id, sold_at, received_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(order_id)
    .bind(establishment_id)
    .bind(operator_id)
    .bind(sold_at)
    .bind(received_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get_sold_at_for_order<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT sold_at FROM pos_offline_sales
         WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn sold_at_map_for_session<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<HashMap<String, String>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT os.order_id, os.sold_at
         FROM pos_offline_sales os
         JOIN pos_sales ps
             ON ps.establishment_id = os.establishment_id AND ps.order_id = os.order_id
         WHERE os.establishment_id = ? AND ps.cash_session_id = ?",
    )
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().collect())
}

pub async fn list_all_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosOfflineSaleExportRow>> {
    Ok(sqlx::query_as(
        "SELECT os.order_id, op.display_code AS operator_code, os.sold_at, os.received_at
         FROM pos_offline_sales os
         JOIN pos_operators op
             ON op.establishment_id = os.establishment_id AND op.id = os.operator_id
         WHERE os.establishment_id = ?
         ORDER BY os.received_at ASC, os.order_id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}
