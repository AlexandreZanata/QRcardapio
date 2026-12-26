//! Persistence for split tenders, their refunds, and per-method session totals.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosSaleTender {
    pub id: String,
    pub order_id: String,
    pub payment_id: String,
    pub method: String,
    pub amount_centavos: i64,
    pub tendered_centavos: i64,
    pub change_centavos: i64,
    pub refunded_centavos: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MethodTotals {
    pub cash_net_centavos: i64,
    pub pix_net_centavos: i64,
    pub card_net_centavos: i64,
    pub sales_count: i64,
    pub gross_sales_centavos: i64,
    pub discount_total_centavos: i64,
    pub refunds_total_centavos: i64,
}

pub struct NewTender<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub order_id: &'a str,
    pub payment_id: &'a str,
    pub method: &'a str,
    pub amount_centavos: i64,
    pub tendered_centavos: i64,
    pub change_centavos: i64,
    pub created_at: &'a str,
}

pub async fn insert_in(tx: &mut Transaction<'_, Sqlite>, input: NewTender<'_>) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_sale_tenders (
            id, establishment_id, order_id, payment_id, method,
            amount_centavos, tendered_centavos, change_centavos, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.id)
    .bind(input.establishment_id)
    .bind(input.order_id)
    .bind(input.payment_id)
    .bind(input.method)
    .bind(input.amount_centavos)
    .bind(input.tendered_centavos)
    .bind(input.change_centavos)
    .bind(input.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub struct NewTenderRefund<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub order_id: &'a str,
    pub payment_refund_id: &'a str,
    pub tender_id: Option<&'a str>,
    pub method: &'a str,
    pub amount_centavos: i64,
    pub cash_session_id: Option<&'a str>,
    pub actor_account_id: &'a str,
    pub created_at: &'a str,
}

pub async fn insert_refund_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewTenderRefund<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_sale_tender_refunds (
            id, establishment_id, order_id, payment_refund_id, tender_id,
            method, amount_centavos, cash_session_id, actor_account_id, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.id)
    .bind(input.establishment_id)
    .bind(input.order_id)
    .bind(input.payment_refund_id)
    .bind(input.tender_id)
    .bind(input.method)
    .bind(input.amount_centavos)
    .bind(input.cash_session_id)
    .bind(input.actor_account_id)
    .bind(input.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_for_order<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<PosSaleTender>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.order_id, t.payment_id, t.method,
                t.amount_centavos, t.tendered_centavos, t.change_centavos,
                COALESCE((
                    SELECT SUM(r.amount_centavos) FROM pos_sale_tender_refunds r
                    WHERE r.establishment_id = t.establishment_id AND r.tender_id = t.id
                ), 0) AS refunded_centavos
         FROM pos_sale_tenders t
         WHERE t.establishment_id = ? AND t.order_id = ?
         ORDER BY t.created_at ASC, t.id ASC",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(executor)
    .await?)
}

/// Amount per tender method of one payment.
pub async fn settled_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    payment_id: &str,
) -> AppResult<Vec<(String, i64)>> {
    Ok(sqlx::query_as(
        "SELECT method, SUM(amount_centavos) FROM pos_sale_tenders
         WHERE establishment_id = ? AND order_id = ? AND payment_id = ?
         GROUP BY method ORDER BY method",
    )
    .bind(establishment_id)
    .bind(order_id)
    .bind(payment_id)
    .fetch_all(&mut **tx)
    .await?)
}

/// Amount per method of one Commerce Core refund.
pub async fn refunded_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    payment_refund_id: &str,
) -> AppResult<Vec<(String, i64)>> {
    Ok(sqlx::query_as(
        "SELECT method, SUM(amount_centavos) FROM pos_sale_tender_refunds
         WHERE establishment_id = ? AND order_id = ? AND payment_refund_id = ?
         GROUP BY method ORDER BY method",
    )
    .bind(establishment_id)
    .bind(order_id)
    .bind(payment_refund_id)
    .fetch_all(&mut **tx)
    .await?)
}

/// Per-method nets and sale counts of a session, with its table bills and late payments. A refund belongs to the
/// session open where it was made. A sale cancelled in its own session, before it closed,
/// leaves both the sales and the refunds, so what was sold less what was given back still adds
/// up to the nets.
pub async fn session_totals<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<MethodTotals> {
    let row: MethodTotals = sqlx::query_as(
        "WITH cancelled_here AS (
             SELECT ps.order_id
             FROM pos_sales ps
             JOIN orders o ON o.establishment_id = ps.establishment_id AND o.id = ps.order_id
             JOIN pos_cash_sessions s
                 ON s.establishment_id = ps.establishment_id AND s.id = ps.cash_session_id
             WHERE ps.establishment_id = ?1 AND ps.cash_session_id = ?2 AND o.state = 'cancelled'
               AND (s.closed_at IS NULL OR o.cancelled_at <= s.closed_at)
               AND NOT EXISTS (
                   SELECT 1 FROM pos_sale_tender_refunds r
                   WHERE r.establishment_id = ps.establishment_id AND r.order_id = ps.order_id
                     AND r.cash_session_id IS NOT ps.cash_session_id
               )
         ),
         sale_stats AS (
             SELECT COUNT(*) AS sales_count,
                    COALESCE(SUM(o.total_centavos), 0) AS gross_sales_centavos,
                    COALESCE(SUM(o.discount_centavos), 0) AS discount_total_centavos
             FROM pos_sales ps
             JOIN orders o ON o.establishment_id = ps.establishment_id AND o.id = ps.order_id
             WHERE ps.establishment_id = ?1 AND ps.cash_session_id = ?2
               AND ps.order_id NOT IN (SELECT order_id FROM cancelled_here)
         ),
         tender_stats AS (
             SELECT
                 COALESCE(SUM(CASE WHEN t.method = 'cash' THEN t.amount_centavos ELSE 0 END), 0) AS cash_t,
                 COALESCE(SUM(CASE WHEN t.method = 'pix' THEN t.amount_centavos ELSE 0 END), 0) AS pix_t,
                 COALESCE(SUM(CASE WHEN t.method = 'card' THEN t.amount_centavos ELSE 0 END), 0) AS card_t
             FROM pos_sale_tenders t
             JOIN pos_sales ps ON ps.establishment_id = t.establishment_id AND ps.order_id = t.order_id
             WHERE ps.establishment_id = ?1 AND ps.cash_session_id = ?2
         ),
         refund_stats AS (
             SELECT
                 COALESCE(SUM(CASE WHEN r.method = 'cash' THEN r.amount_centavos ELSE 0 END), 0) AS cash_r,
                 COALESCE(SUM(CASE WHEN r.method = 'pix' THEN r.amount_centavos ELSE 0 END), 0) AS pix_r,
                 COALESCE(SUM(CASE WHEN r.method = 'card' THEN r.amount_centavos ELSE 0 END), 0) AS card_r,
                 COALESCE(SUM(r.amount_centavos) FILTER (
                     WHERE r.order_id NOT IN (SELECT order_id FROM cancelled_here)
                 ), 0) AS total_r
             FROM (
                 SELECT order_id, method, amount_centavos FROM pos_sale_tender_refunds
                 WHERE establishment_id = ?1 AND cash_session_id = ?2
                 UNION ALL
                 SELECT order_id, method, amount_centavos FROM pos_table_bill_refunds
                 WHERE establishment_id = ?1 AND cash_session_id = ?2 AND in_bill = 0
             ) r
         ),
         table_stats AS (
             SELECT
                 COALESCE(SUM(cash), 0) AS cash_tb,
                 COALESCE(SUM(pix), 0) AS pix_tb,
                 COALESCE(SUM(card), 0) AS card_tb
             FROM (
                 SELECT cash_centavos AS cash, pix_centavos AS pix, card_centavos AS card
                 FROM pos_table_bill_attributions
                 WHERE establishment_id = ?1 AND cash_session_id = ?2
                 UNION ALL
                 SELECT CASE method WHEN 'cash' THEN amount_centavos ELSE 0 END,
                        CASE method WHEN 'pix' THEN amount_centavos ELSE 0 END,
                        CASE method WHEN 'card' THEN amount_centavos ELSE 0 END
                 FROM pos_table_bill_payments
                 WHERE establishment_id = ?1 AND cash_session_id = ?2 AND in_bill = 0
             )
         )
         SELECT
             (ts.cash_t - rs.cash_r + tb.cash_tb) AS cash_net_centavos,
             (ts.pix_t - rs.pix_r + tb.pix_tb) AS pix_net_centavos,
             (ts.card_t - rs.card_r + tb.card_tb) AS card_net_centavos,
             ss.sales_count,
             ss.gross_sales_centavos,
             ss.discount_total_centavos,
             rs.total_r AS refunds_total_centavos
         FROM sale_stats ss, tender_stats ts, refund_stats rs, table_stats tb",
    )
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_one(executor)
    .await?;
    Ok(row)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportedTender {
    pub id: String,
    pub order_id: String,
    pub method: String,
    pub amount_centavos: i64,
    pub tendered_centavos: i64,
    pub change_centavos: i64,
    pub created_at: String,
}

pub async fn list_all_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<ExportedTender>> {
    Ok(sqlx::query_as(
        "SELECT id, order_id, method, amount_centavos, tendered_centavos, change_centavos, created_at
         FROM pos_sale_tenders WHERE establishment_id = ?
         ORDER BY created_at ASC, id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportedTenderRefund {
    pub id: String,
    pub order_id: String,
    pub payment_refund_id: String,
    pub tender_id: Option<String>,
    pub method: String,
    pub amount_centavos: i64,
    pub cash_session_id: Option<String>,
    pub created_at: String,
}

pub async fn list_refunds_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<ExportedTenderRefund>> {
    Ok(sqlx::query_as(
        "SELECT id, order_id, payment_refund_id, tender_id, method, amount_centavos,
                cash_session_id, created_at
         FROM pos_sale_tender_refunds WHERE establishment_id = ?
         ORDER BY created_at ASC, id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}
