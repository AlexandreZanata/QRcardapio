//! Persistence for basic stock items and append-only stock movements.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosStockItem {
    pub id: String,
    pub establishment_id: String,
    pub product_id: Option<String>,
    pub product_name: Option<String>,
    pub name: String,
    pub unit: String,
    pub balance_units: i64,
    pub low_stock_threshold: i64,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosStockMovement {
    pub id: String,
    pub establishment_id: String,
    pub stock_item_id: String,
    pub item_name: String,
    pub kind: String,
    pub delta_units: i64,
    pub reason: String,
    pub reference_order_id: Option<String>,
    pub actor_account_id: String,
    pub created_at: String,
}

macro_rules! select_item {
    () => {
        "SELECT si.id, si.establishment_id, si.product_id, p.name AS product_name,
                si.name, si.unit, si.balance_units, si.low_stock_threshold,
                si.is_active, si.created_at, si.updated_at
         FROM pos_stock_items si
         LEFT JOIN products p ON p.establishment_id = si.establishment_id AND p.id = si.product_id"
    };
}

pub async fn get_item<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    id: &str,
) -> AppResult<Option<PosStockItem>> {
    Ok(sqlx::query_as(concat!(
        select_item!(),
        " WHERE si.establishment_id = ? AND si.id = ?"
    ))
    .bind(establishment_id)
    .bind(id)
    .fetch_optional(executor)
    .await?)
}

pub async fn product_belongs_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    product_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM products WHERE establishment_id = ? AND id = ?)",
    )
    .bind(establishment_id)
    .bind(product_id)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn find_by_product_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    product_id: &str,
) -> AppResult<Option<PosStockItem>> {
    Ok(sqlx::query_as(concat!(
        select_item!(),
        " WHERE si.establishment_id = ? AND si.product_id = ? AND si.is_active = 1"
    ))
    .bind(establishment_id)
    .bind(product_id)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn list_items<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosStockItem>> {
    Ok(sqlx::query_as(concat!(
        select_item!(),
        " WHERE si.establishment_id = ? ORDER BY si.name ASC"
    ))
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_item_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    establishment_id: &str,
    product_id: Option<&str>,
    name: &str,
    unit: &str,
    low_stock_threshold: i64,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_stock_items (
            id, establishment_id, product_id, name, unit, balance_units,
            low_stock_threshold, is_active, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 0, ?, 1, ?, ?)",
    )
    .bind(id)
    .bind(establishment_id)
    .bind(product_id)
    .bind(name)
    .bind(unit)
    .bind(low_stock_threshold)
    .bind(now)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn apply_movement_in(
    tx: &mut Transaction<'_, Sqlite>,
    movement_id: &str,
    establishment_id: &str,
    stock_item_id: &str,
    kind: &str,
    delta_units: i64,
    reason: &str,
    reference_order_id: Option<&str>,
    actor_account_id: &str,
    idempotency_key: Option<&str>,
    now: &str,
) -> AppResult<(i64, i64)> {
    // Returns (new_balance, low_stock_threshold). Negative balances are allowed with a warning.
    let updated: (i64, i64) = sqlx::query_as(
        "UPDATE pos_stock_items
         SET balance_units = balance_units + ?, updated_at = ?
         WHERE establishment_id = ? AND id = ?
         RETURNING balance_units, low_stock_threshold",
    )
    .bind(delta_units)
    .bind(now)
    .bind(establishment_id)
    .bind(stock_item_id)
    .fetch_one(&mut **tx)
    .await?;

    sqlx::query(
        "INSERT INTO pos_stock_movements (
            id, establishment_id, stock_item_id, kind, delta_units,
            reason, reference_order_id, actor_account_id, idempotency_key, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(movement_id)
    .bind(establishment_id)
    .bind(stock_item_id)
    .bind(kind)
    .bind(delta_units)
    .bind(reason)
    .bind(reference_order_id)
    .bind(actor_account_id)
    .bind(idempotency_key)
    .bind(now)
    .execute(&mut **tx)
    .await?;

    Ok(updated)
}

/// The manual movement a form key already wrote.
#[derive(Debug, sqlx::FromRow)]
pub struct SubmittedStockMovement {
    pub stock_item_id: String,
    pub kind: String,
    pub delta_units: i64,
}

pub async fn find_by_idempotency_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    idempotency_key: &str,
) -> AppResult<Option<SubmittedStockMovement>> {
    Ok(sqlx::query_as(
        "SELECT stock_item_id, kind, delta_units FROM pos_stock_movements
         WHERE establishment_id = ? AND idempotency_key = ?",
    )
    .bind(establishment_id)
    .bind(idempotency_key)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn list_recent_movements<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    limit: i64,
) -> AppResult<Vec<PosStockMovement>> {
    Ok(sqlx::query_as(
        "SELECT sm.id, sm.establishment_id, sm.stock_item_id, si.name AS item_name,
                sm.kind, sm.delta_units, sm.reason, sm.reference_order_id,
                sm.actor_account_id, sm.created_at
         FROM pos_stock_movements sm
         JOIN pos_stock_items si
             ON si.establishment_id = sm.establishment_id AND si.id = sm.stock_item_id
         WHERE sm.establishment_id = ?
         ORDER BY sm.created_at DESC, sm.id DESC LIMIT ?",
    )
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn list_sale_movements_for_order_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<(String, i64)>> {
    Ok(sqlx::query_as(
        "SELECT stock_item_id, delta_units
         FROM pos_stock_movements
         WHERE establishment_id = ? AND reference_order_id = ? AND kind = 'sale'",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn has_sale_reversal_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM pos_stock_movements
            WHERE establishment_id = ? AND reference_order_id = ? AND kind = 'sale_reversal'
         )",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await?)
}
