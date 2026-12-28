//! Persistence for counter sale links and per-line discounts.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosSaleRow {
    pub order_id: String,
    pub order_number: i64,
    pub order_state: String,
    pub order_version: i64,
    pub cash_session_id: String,
    pub operator_id: String,
    pub operator_code: String,
    pub idempotency_key: String,
    pub items_subtotal_centavos: i64,
    pub discount_centavos: i64,
    pub line_discount_total_centavos: i64,
    pub order_discount_centavos: i64,
    pub total_centavos: i64,
    pub total_change_centavos: i64,
    pub discount_reason: String,
    pub discount_approved_by_account_id: Option<String>,
    pub payment_id: Option<String>,
    pub payment_state: Option<String>,
    pub payment_version: Option<i64>,
    pub refunded_centavos: i64,
    pub sale_receipt_id: Option<String>,
    pub sale_receipt_number: Option<i64>,
    pub cancel_receipt_id: Option<String>,
    pub created_at: String,
}

macro_rules! select_sale {
    () => {
        "SELECT ps.order_id, o.order_number, o.state AS order_state, o.version AS order_version,
                ps.cash_session_id, ps.operator_id, op.display_code AS operator_code,
                ps.idempotency_key, o.items_subtotal_centavos, o.discount_centavos,
                ps.line_discount_total_centavos, ps.order_discount_centavos, o.total_centavos,
                ps.total_change_centavos, ps.discount_reason, ps.discount_approved_by_account_id,
                p.id AS payment_id, p.state AS payment_state, p.version AS payment_version,
                COALESCE(p.refunded_centavos, 0) AS refunded_centavos,
                rs.id AS sale_receipt_id, rs.receipt_number AS sale_receipt_number,
                rc.id AS cancel_receipt_id, ps.created_at
         FROM pos_sales ps
         JOIN orders o ON o.establishment_id = ps.establishment_id AND o.id = ps.order_id
         JOIN pos_operators op ON op.establishment_id = ps.establishment_id AND op.id = ps.operator_id
         LEFT JOIN order_payments p
             ON p.establishment_id = ps.establishment_id AND p.order_id = ps.order_id AND p.state <> 'cancelled'
         LEFT JOIN pos_receipts rs
             ON rs.establishment_id = ps.establishment_id AND rs.order_id = ps.order_id AND rs.kind = 'sale'
         LEFT JOIN pos_receipts rc
             ON rc.establishment_id = ps.establishment_id AND rc.order_id = ps.order_id AND rc.kind = 'cancellation'"
    };
}

pub async fn get_by_order<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<PosSaleRow>> {
    Ok(sqlx::query_as(concat!(
        select_sale!(),
        " WHERE ps.establishment_id = ? AND ps.order_id = ?"
    ))
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

/// Receipt id of the sale already stored under `idempotency_key`, if any.
pub async fn receipt_id_for_idempotency<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    idempotency_key: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT rs.id
         FROM pos_sales ps
         JOIN pos_receipts rs
             ON rs.establishment_id = ps.establishment_id
            AND rs.order_id = ps.order_id
            AND rs.kind = 'sale'
         WHERE ps.establishment_id = ? AND ps.idempotency_key = ?",
    )
    .bind(establishment_id)
    .bind(idempotency_key)
    .fetch_optional(executor)
    .await?)
}

/// Order registered with this key, and the hash of its request when one was stored.
pub async fn find_by_idempotency_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    idempotency_key: &str,
) -> AppResult<Option<(String, Option<String>)>> {
    Ok(sqlx::query_as(
        "SELECT ps.order_id, r.request_hash
         FROM pos_sales ps
         LEFT JOIN pos_sale_requests r
             ON r.establishment_id = ps.establishment_id AND r.order_id = ps.order_id
         WHERE ps.establishment_id = ? AND ps.idempotency_key = ?",
    )
    .bind(establishment_id)
    .bind(idempotency_key)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn list_for_session<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<Vec<PosSaleRow>> {
    Ok(sqlx::query_as(concat!(
        select_sale!(),
        " WHERE ps.establishment_id = ? AND ps.cash_session_id = ?
          ORDER BY ps.created_at DESC, ps.order_id DESC"
    ))
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?)
}

pub async fn list_recent<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    limit: i64,
) -> AppResult<Vec<PosSaleRow>> {
    Ok(sqlx::query_as(concat!(
        select_sale!(),
        " WHERE ps.establishment_id = ?
          ORDER BY ps.created_at DESC, ps.order_id DESC LIMIT ?"
    ))
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub struct NewPosSale<'a> {
    pub order_id: &'a str,
    pub establishment_id: &'a str,
    pub cash_session_id: &'a str,
    pub operator_id: &'a str,
    pub idempotency_key: &'a str,
    pub request_hash: &'a str,
    pub line_discount_total_centavos: i64,
    pub order_discount_centavos: i64,
    pub discount_reason: &'a str,
    pub discount_approved_by_account_id: Option<&'a str>,
    pub total_change_centavos: i64,
    pub created_at: &'a str,
}

pub async fn insert_in(tx: &mut Transaction<'_, Sqlite>, input: NewPosSale<'_>) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_sales (
            order_id, establishment_id, cash_session_id, operator_id, idempotency_key,
            line_discount_total_centavos, order_discount_centavos, discount_reason,
            discount_approved_by_account_id, total_change_centavos, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.order_id)
    .bind(input.establishment_id)
    .bind(input.cash_session_id)
    .bind(input.operator_id)
    .bind(input.idempotency_key)
    .bind(input.line_discount_total_centavos)
    .bind(input.order_discount_centavos)
    .bind(input.discount_reason)
    .bind(input.discount_approved_by_account_id)
    .bind(input.total_change_centavos)
    .bind(input.created_at)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO pos_sale_requests (order_id, establishment_id, request_hash) VALUES (?, ?, ?)",
    )
    .bind(input.order_id)
    .bind(input.establishment_id)
    .bind(input.request_hash)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub struct NewLineDiscount<'a> {
    pub establishment_id: &'a str,
    pub order_id: &'a str,
    pub order_item_id: &'a str,
    pub gross_line_centavos: i64,
    pub discount_kind: &'a str,
    pub discount_value: i64,
    pub discount_centavos: i64,
    pub net_line_centavos: i64,
}

pub async fn insert_line_discount_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewLineDiscount<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_sale_line_discounts (
            establishment_id, order_id, order_item_id, gross_line_centavos,
            discount_kind, discount_value, discount_centavos, net_line_centavos
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.establishment_id)
    .bind(input.order_id)
    .bind(input.order_item_id)
    .bind(input.gross_line_centavos)
    .bind(input.discount_kind)
    .bind(input.discount_value)
    .bind(input.discount_centavos)
    .bind(input.net_line_centavos)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SoldItemRow {
    pub id: String,
    pub product_id: String,
    pub name: String,
    /// Names of the add-ons of the line, separated by commas. Empty when it has none.
    pub addons: String,
    pub quantity: i64,
    pub unit_price_centavos: i64,
    pub line_total_centavos: i64,
}

pub async fn list_order_items<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<SoldItemRow>> {
    Ok(sqlx::query_as(
        "SELECT i.id, i.product_id,
                CASE WHEN i.variation_name IS NULL THEN i.name
                     ELSE i.name || ' (' || i.variation_name || ')' END AS name,
                COALESCE((
                    SELECT GROUP_CONCAT(
                        CASE WHEN a.quantity > 1 THEN a.quantity || 'x ' || a.name ELSE a.name END,
                        ', ' ORDER BY a.group_name, a.name
                    )
                    FROM order_item_options a
                    WHERE a.establishment_id = i.establishment_id AND a.order_item_id = i.id
                ), '') AS addons,
                i.quantity, i.unit_price_centavos, i.line_total_centavos
         FROM order_items i
         WHERE i.establishment_id = ? AND i.order_id = ?
         ORDER BY i.position ASC",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(executor)
    .await?)
}
