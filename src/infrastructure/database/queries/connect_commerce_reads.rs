//! Tenant-scoped, PII-free order and payment reads for QR Connect `/api/v1/*`.

use serde::Serialize;
use sqlx::{SqliteConnection, SqlitePool};

use crate::error::AppResult;

/// PII-free order summary exposed by `/api/v1/orders`. `orders.public_id` stays out: it opens the
/// tracking page of the consumer.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiOrder {
    pub id: String,
    pub order_number: i64,
    pub business_date: String,
    pub channel: String,
    pub fulfillment: String,
    pub state: String,
    pub version: i64,
    pub catalog_channel: String,
    pub catalog_version: i64,
    pub items_subtotal_centavos: i64,
    pub discount_centavos: i64,
    pub delivery_fee_centavos: i64,
    pub total_centavos: i64,
    pub placed_at: String,
    pub acceptance_deadline_at: String,
    pub accepted_at: Option<String>,
    pub promised_at: Option<String>,
    pub scheduled_for: Option<String>,
    pub preparing_at: Option<String>,
    pub ready_at: Option<String>,
    pub completed_at: Option<String>,
    pub rejected_at: Option<String>,
    pub cancelled_at: Option<String>,
    pub reason_code: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiOrderItemOption {
    #[serde(skip_serializing)]
    pub order_item_id: String,
    pub option_id: String,
    pub group_id: String,
    pub group_name: String,
    pub name: String,
    pub unit_price_centavos: i64,
    pub quantity: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RawApiOrderItem {
    id: String,
    position: i64,
    product_id: String,
    name: String,
    variation_id: Option<String>,
    variation_name: Option<String>,
    base_price_centavos: i64,
    unit_price_centavos: i64,
    quantity: i64,
    line_total_centavos: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiOrderItemHalf {
    #[serde(skip_serializing)]
    pub order_item_id: String,
    pub position: i64,
    pub product_id: String,
    pub name: String,
    pub whole_price_centavos: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiOrderItem {
    pub id: String,
    pub position: i64,
    pub product_id: String,
    pub name: String,
    pub variation_id: Option<String>,
    pub variation_name: Option<String>,
    pub base_price_centavos: i64,
    pub unit_price_centavos: i64,
    pub quantity: i64,
    pub line_total_centavos: i64,
    pub options: Vec<ApiOrderItemOption>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub halves: Vec<ApiOrderItemHalf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiOrderDetail {
    #[serde(flatten)]
    pub order: ApiOrder,
    pub items: Vec<ApiOrderItem>,
}

/// PII-free payment record exposed by `/api/v1/payments`.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiPayment {
    pub id: String,
    pub public_id: String,
    pub order_id: String,
    pub requested_method: String,
    pub method: String,
    pub state: String,
    pub version: i64,
    pub amount_centavos: i64,
    pub refunded_centavos: i64,
    pub change_for_centavos: Option<i64>,
    pub refund_due_centavos: i64,
    pub refund_due_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

pub async fn orders_page(
    pool: &SqlitePool,
    est_id: &str,
    state: Option<&str>,
    cursor: Option<&str>,
    limit: i64,
) -> AppResult<(Vec<ApiOrder>, Option<String>)> {
    let fetch_limit = limit.saturating_add(1);
    let rows: Vec<ApiOrder> = sqlx::query_as(
        "SELECT o.id, o.order_number, o.business_date, o.channel, o.fulfillment,
                o.state, o.version, o.catalog_channel, o.catalog_version,
                o.items_subtotal_centavos, o.discount_centavos, o.delivery_fee_centavos,
                o.total_centavos, o.placed_at, o.acceptance_deadline_at, o.accepted_at,
                o.promised_at, s.scheduled_for, o.preparing_at, o.ready_at, o.completed_at,
                o.rejected_at, o.cancelled_at, o.reason_code, o.updated_at
         FROM orders o
         LEFT JOIN scheduled_orders s
           ON s.establishment_id = o.establishment_id AND s.order_id = o.id
         WHERE o.establishment_id = ?
           AND (? IS NULL OR o.state = ?)
           AND (? IS NULL OR o.id < ?)
         ORDER BY o.id DESC
         LIMIT ?",
    )
    .bind(est_id)
    .bind(state)
    .bind(state)
    .bind(cursor)
    .bind(cursor)
    .bind(fetch_limit)
    .fetch_all(pool)
    .await?;

    let has_more = rows.len() as i64 > limit;
    let mut items = rows;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = has_more
        .then(|| items.last().map(|o| o.id.clone()))
        .flatten();
    Ok((items, next_cursor))
}

/// Separate SQL without `(? IS NULL OR ...)` on `business_date`, so SQLite uses
/// `UNIQUE (establishment_id, business_date, order_number)`.
pub async fn orders_page_in_range(
    pool: &SqlitePool,
    est_id: &str,
    from_bound: &str,
    to_bound: &str,
    state: Option<&str>,
    cursor: Option<&str>,
    limit: i64,
) -> AppResult<(Vec<ApiOrder>, Option<String>)> {
    let fetch_limit = limit.saturating_add(1);
    let rows: Vec<ApiOrder> = sqlx::query_as(
        "SELECT o.id, o.order_number, o.business_date, o.channel, o.fulfillment,
                o.state, o.version, o.catalog_channel, o.catalog_version,
                o.items_subtotal_centavos, o.discount_centavos, o.delivery_fee_centavos,
                o.total_centavos, o.placed_at, o.acceptance_deadline_at, o.accepted_at,
                o.promised_at, s.scheduled_for, o.preparing_at, o.ready_at, o.completed_at,
                o.rejected_at, o.cancelled_at, o.reason_code, o.updated_at
         FROM orders o
         LEFT JOIN scheduled_orders s
           ON s.establishment_id = o.establishment_id AND s.order_id = o.id
         WHERE o.establishment_id = ?
           AND o.business_date BETWEEN ? AND ?
           AND (? IS NULL OR o.state = ?)
           AND (? IS NULL OR o.id < ?)
         ORDER BY o.id DESC
         LIMIT ?",
    )
    .bind(est_id)
    .bind(from_bound)
    .bind(to_bound)
    .bind(state)
    .bind(state)
    .bind(cursor)
    .bind(cursor)
    .bind(fetch_limit)
    .fetch_all(pool)
    .await?;

    let has_more = rows.len() as i64 > limit;
    let mut items = rows;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = has_more
        .then(|| items.last().map(|o| o.id.clone()))
        .flatten();
    Ok((items, next_cursor))
}

pub async fn order_detail(
    pool: &SqlitePool,
    est_id: &str,
    order_id: &str,
) -> AppResult<Option<ApiOrderDetail>> {
    let mut conn = pool.acquire().await?;
    order_detail_in(&mut conn, est_id, order_id).await
}

pub async fn order_detail_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    order_id: &str,
) -> AppResult<Option<ApiOrderDetail>> {
    let order: Option<ApiOrder> = sqlx::query_as(
        "SELECT o.id, o.order_number, o.business_date, o.channel, o.fulfillment,
                o.state, o.version, o.catalog_channel, o.catalog_version,
                o.items_subtotal_centavos, o.discount_centavos, o.delivery_fee_centavos,
                o.total_centavos, o.placed_at, o.acceptance_deadline_at, o.accepted_at,
                o.promised_at, s.scheduled_for, o.preparing_at, o.ready_at, o.completed_at,
                o.rejected_at, o.cancelled_at, o.reason_code, o.updated_at
         FROM orders o
         LEFT JOIN scheduled_orders s
           ON s.establishment_id = o.establishment_id AND s.order_id = o.id
         WHERE o.establishment_id = ? AND o.id = ?",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(order) = order else {
        return Ok(None);
    };

    let raw_items: Vec<RawApiOrderItem> = sqlx::query_as(
        "SELECT id, position, product_id, name, variation_id, variation_name,
                base_price_centavos, unit_price_centavos, quantity, line_total_centavos
         FROM order_items
         WHERE establishment_id = ? AND order_id = ?
         ORDER BY position ASC, id ASC",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_all(&mut *conn)
    .await?;

    let options: Vec<ApiOrderItemOption> = sqlx::query_as(
        "SELECT o.order_item_id, o.option_id, o.group_id, o.group_name, o.name,
                o.unit_price_centavos, o.quantity
         FROM order_item_options o
         INNER JOIN order_items i ON i.id = o.order_item_id AND i.establishment_id = o.establishment_id
         WHERE o.establishment_id = ? AND i.order_id = ?
         ORDER BY o.order_item_id ASC, o.group_id ASC, o.option_id ASC",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_all(&mut *conn)
    .await?;

    let halves: Vec<ApiOrderItemHalf> = sqlx::query_as(
        "SELECT h.order_item_id, h.position, h.product_id, h.name, h.whole_price_centavos
         FROM order_item_halves h
         INNER JOIN order_items i ON i.id = h.order_item_id AND i.establishment_id = h.establishment_id
         WHERE h.establishment_id = ? AND i.order_id = ?
         ORDER BY h.order_item_id ASC, h.position ASC",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_all(&mut *conn)
    .await?;

    let items = raw_items
        .into_iter()
        .map(|it| ApiOrderItem {
            options: options
                .iter()
                .filter(|opt| opt.order_item_id == it.id)
                .cloned()
                .collect(),
            halves: halves
                .iter()
                .filter(|half| half.order_item_id == it.id)
                .cloned()
                .collect(),
            id: it.id,
            position: it.position,
            product_id: it.product_id,
            name: it.name,
            variation_id: it.variation_id,
            variation_name: it.variation_name,
            base_price_centavos: it.base_price_centavos,
            unit_price_centavos: it.unit_price_centavos,
            quantity: it.quantity,
            line_total_centavos: it.line_total_centavos,
        })
        .collect();

    Ok(Some(ApiOrderDetail { order, items }))
}

pub async fn payments_page(
    pool: &SqlitePool,
    est_id: &str,
    order_id: Option<&str>,
    cursor: Option<&str>,
    limit: i64,
) -> AppResult<(Vec<ApiPayment>, Option<String>)> {
    let fetch_limit = limit.saturating_add(1);
    let rows: Vec<ApiPayment> = sqlx::query_as(
        "SELECT id, public_id, order_id, requested_method, method, state, version,
                amount_centavos, refunded_centavos, change_for_centavos,
                refund_due_centavos, refund_due_at, created_at, updated_at
         FROM order_payments
         WHERE establishment_id = ?
           AND (? IS NULL OR order_id = ?)
           AND (? IS NULL OR id < ?)
         ORDER BY id DESC
         LIMIT ?",
    )
    .bind(est_id)
    .bind(order_id)
    .bind(order_id)
    .bind(cursor)
    .bind(cursor)
    .bind(fetch_limit)
    .fetch_all(pool)
    .await?;

    let has_more = rows.len() as i64 > limit;
    let mut items = rows;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = has_more
        .then(|| items.last().map(|p| p.id.clone()))
        .flatten();
    Ok((items, next_cursor))
}

/// Starts from `orders` (`CROSS JOIN order_payments`) so SQLite narrows by
/// `UNIQUE (establishment_id, business_date, order_number)` instead of scanning all payments.
pub async fn payments_page_in_range(
    pool: &SqlitePool,
    est_id: &str,
    from_bound: &str,
    to_bound: &str,
    order_id: Option<&str>,
    cursor: Option<&str>,
    limit: i64,
) -> AppResult<(Vec<ApiPayment>, Option<String>)> {
    let fetch_limit = limit.saturating_add(1);
    let rows: Vec<ApiPayment> = sqlx::query_as(
        "SELECT p.id, p.public_id, p.order_id, p.requested_method, p.method, p.state, p.version,
                p.amount_centavos, p.refunded_centavos, p.change_for_centavos,
                p.refund_due_centavos, p.refund_due_at, p.created_at, p.updated_at
         FROM orders o
         CROSS JOIN order_payments p
           ON p.establishment_id = o.establishment_id AND p.order_id = o.id
         WHERE o.establishment_id = ?
           AND o.business_date BETWEEN ? AND ?
           AND (? IS NULL OR p.order_id = ?)
           AND (? IS NULL OR p.id < ?)
         ORDER BY p.id DESC
         LIMIT ?",
    )
    .bind(est_id)
    .bind(from_bound)
    .bind(to_bound)
    .bind(order_id)
    .bind(order_id)
    .bind(cursor)
    .bind(cursor)
    .bind(fetch_limit)
    .fetch_all(pool)
    .await?;

    let has_more = rows.len() as i64 > limit;
    let mut items = rows;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = has_more
        .then(|| items.last().map(|p| p.id.clone()))
        .flatten();
    Ok((items, next_cursor))
}

pub async fn payment_detail(
    pool: &SqlitePool,
    est_id: &str,
    payment_id: &str,
) -> AppResult<Option<ApiPayment>> {
    Ok(sqlx::query_as(
        "SELECT id, public_id, order_id, requested_method, method, state, version,
                amount_centavos, refunded_centavos, change_for_centavos,
                refund_due_centavos, refund_due_at, created_at, updated_at
         FROM order_payments
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(est_id)
    .bind(payment_id)
    .fetch_optional(pool)
    .await?)
}
