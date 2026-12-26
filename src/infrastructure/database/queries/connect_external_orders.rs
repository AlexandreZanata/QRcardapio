//! Persistence for QR Connect external order metadata and staff dashboard queries.

use sqlx::{SqliteConnection, SqlitePool};

use crate::error::AppResult;

pub struct NewExternalOrder<'a> {
    pub order_id: &'a str,
    pub establishment_id: &'a str,
    pub credential_id: &'a str,
    pub external_reference: &'a str,
    pub label: &'a str,
    pub note: &'a str,
    pub created_at: &'a str,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExternalOrderRow {
    pub order_id: String,
    pub order_number: i64,
    pub business_date: String,
    pub fulfillment: String,
    pub state: String,
    pub version: i64,
    pub total_centavos: i64,
    pub placed_at: String,
    pub external_reference: String,
    pub label: String,
    pub note: String,
    pub payment_id: Option<String>,
    pub payment_method: Option<String>,
    pub payment_state: Option<String>,
    pub payment_version: Option<i64>,
    pub payment_amount_centavos: Option<i64>,
    pub payment_refunded_centavos: Option<i64>,
    pub payment_refund_due_centavos: Option<i64>,
    pub payment_change_for_centavos: Option<i64>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExternalOrderItemRow {
    pub order_id: String,
    pub id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub variation_name: Option<String>,
    pub variation_name_en: Option<String>,
    pub variation_name_es: Option<String>,
    pub quantity: i64,
    pub note: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExternalOrderItemOptionRow {
    pub order_item_id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub quantity: i64,
}

pub async fn find_by_reference_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    external_reference: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT order_id FROM connect_external_orders
         WHERE establishment_id = ? AND external_reference = ?",
    )
    .bind(est_id)
    .bind(external_reference)
    .fetch_optional(conn)
    .await?)
}

pub async fn insert_in(
    conn: &mut SqliteConnection,
    record: &NewExternalOrder<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO connect_external_orders (
            order_id, establishment_id, credential_id, external_reference, label, note, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(record.order_id)
    .bind(record.establishment_id)
    .bind(record.credential_id)
    .bind(record.external_reference)
    .bind(record.label)
    .bind(record.note)
    .bind(record.created_at)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn has_external_orders(pool: &SqlitePool, est_id: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM connect_external_orders WHERE establishment_id = ?)",
    )
    .bind(est_id)
    .fetch_one(pool)
    .await?)
}

/// Lists external orders created at or after `since_iso`, plus any older external order that
/// still has `refund_due_centavos > 0`, active orders first, newest first.
pub async fn list_recent_for_dashboard(
    pool: &SqlitePool,
    est_id: &str,
    since_iso: &str,
) -> AppResult<(
    Vec<ExternalOrderRow>,
    Vec<ExternalOrderItemRow>,
    Vec<ExternalOrderItemOptionRow>,
)> {
    let orders: Vec<ExternalOrderRow> = sqlx::query_as(
        "SELECT o.id AS order_id, o.order_number, o.business_date, o.fulfillment,
                o.state, o.version, o.total_centavos, o.placed_at,
                x.external_reference, x.label, x.note,
                p.id AS payment_id, p.method AS payment_method, p.state AS payment_state,
                p.version AS payment_version, p.amount_centavos AS payment_amount_centavos,
                p.refunded_centavos AS payment_refunded_centavos,
                p.refund_due_centavos AS payment_refund_due_centavos,
                p.change_for_centavos AS payment_change_for_centavos
         FROM connect_external_orders x
         INNER JOIN orders o
            ON o.id = x.order_id AND o.establishment_id = x.establishment_id
         LEFT JOIN order_payments p
            ON p.id = (
                SELECT p2.id FROM order_payments p2
                WHERE p2.establishment_id = o.establishment_id AND p2.order_id = o.id
                ORDER BY p2.created_at DESC, p2.id DESC
                LIMIT 1
            )
         WHERE x.establishment_id = ? AND o.channel = 'external'
           AND (
               o.placed_at >= ?
               OR EXISTS (
                   SELECT 1 FROM order_payments p3
                   WHERE p3.establishment_id = o.establishment_id
                     AND p3.order_id = o.id
                     AND p3.refund_due_centavos > 0
               )
           )
         ORDER BY
            CASE WHEN o.state IN ('placed', 'accepted', 'preparing', 'ready') THEN 0 ELSE 1 END ASC,
            o.placed_at DESC,
            o.id DESC",
    )
    .bind(est_id)
    .bind(since_iso)
    .fetch_all(pool)
    .await?;

    if orders.is_empty() {
        return Ok((orders, Vec::new(), Vec::new()));
    }

    let items: Vec<ExternalOrderItemRow> = sqlx::query_as(
        "SELECT oi.order_id, oi.id, oi.name, oi.name_en, oi.name_es,
                oi.variation_name, oi.variation_name_en, oi.variation_name_es, oi.quantity,
                COALESCE(n.note, '') AS note
         FROM order_items oi
         INNER JOIN connect_external_orders x
            ON x.order_id = oi.order_id AND x.establishment_id = oi.establishment_id
         INNER JOIN orders o
            ON o.id = oi.order_id AND o.establishment_id = oi.establishment_id
         LEFT JOIN delivery_order_item_notes n
            ON n.establishment_id = oi.establishment_id AND n.order_item_id = oi.id
         WHERE oi.establishment_id = ? AND o.channel = 'external'
           AND (
               o.placed_at >= ?
               OR EXISTS (
                   SELECT 1 FROM order_payments p3
                   WHERE p3.establishment_id = o.establishment_id
                     AND p3.order_id = o.id
                     AND p3.refund_due_centavos > 0
               )
           )
         ORDER BY oi.order_id ASC, oi.position ASC, oi.id ASC",
    )
    .bind(est_id)
    .bind(since_iso)
    .fetch_all(pool)
    .await?;

    let options: Vec<ExternalOrderItemOptionRow> = sqlx::query_as(
        "SELECT opt.order_item_id, opt.name, opt.name_en, opt.name_es, opt.quantity
         FROM order_item_options opt
         INNER JOIN order_items oi
            ON oi.id = opt.order_item_id AND oi.establishment_id = opt.establishment_id
         INNER JOIN connect_external_orders x
            ON x.order_id = oi.order_id AND x.establishment_id = oi.establishment_id
         INNER JOIN orders o
            ON o.id = oi.order_id AND o.establishment_id = oi.establishment_id
         WHERE opt.establishment_id = ? AND o.channel = 'external'
           AND (
               o.placed_at >= ?
               OR EXISTS (
                   SELECT 1 FROM order_payments p3
                   WHERE p3.establishment_id = o.establishment_id
                     AND p3.order_id = o.id
                     AND p3.refund_due_centavos > 0
               )
           )
         ORDER BY opt.order_item_id ASC, opt.group_id ASC, opt.option_id ASC",
    )
    .bind(est_id)
    .bind(since_iso)
    .fetch_all(pool)
    .await?;

    Ok((orders, items, options))
}
