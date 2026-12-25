//! Persistence for refunds of attributed table bills, and refunds that no drawer took.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

/// Method names of the drawer for the ones of `order_payments p`.
macro_rules! tender_method {
    () => {
        "CASE p.method WHEN 'cash' THEN 'cash' WHEN 'pix_on_delivery' THEN 'pix' ELSE 'card' END"
    };
}

/// A Commerce Core refund of a table payment whose bill is attributed.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BillRefund {
    pub payment_refund_id: String,
    pub table_session_id: String,
    pub order_id: String,
    pub method: String,
    pub amount_centavos: i64,
    pub refunded_at: String,
    /// Drawer of the bill, when one took it.
    pub bill_cash_session_id: Option<String>,
    pub refunded_by_account_id: Option<String>,
}

/// `None` when the payment is not from an attributed bill, or when the refund is already
/// recorded, so a second delivery of the event changes nothing.
pub async fn find_new_bill_refund_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    payment_refund_id: &str,
) -> AppResult<Option<BillRefund>> {
    Ok(sqlx::query_as(concat!(
        "SELECT pr.id AS payment_refund_id, b.table_session_id, p.order_id, ",
        tender_method!(),
        " AS method, pr.amount_centavos, pr.recorded_at AS refunded_at,
                b.cash_session_id AS bill_cash_session_id,
                (SELECT t.actor_account_id FROM order_payment_transitions t
                 WHERE t.establishment_id = p.establishment_id AND t.payment_id = p.id
                   AND t.to_state IN ('partially_refunded', 'refunded')
                   AND t.occurred_at = pr.recorded_at
                 ORDER BY t.version DESC LIMIT 1) AS refunded_by_account_id
         FROM payment_refunds pr
         JOIN order_payments p ON p.establishment_id = pr.establishment_id AND p.id = pr.payment_id
         JOIN table_session_orders tso
             ON tso.establishment_id = p.establishment_id AND tso.order_id = p.order_id
         JOIN pos_table_bill_attributions b
             ON b.establishment_id = tso.establishment_id AND b.table_session_id = tso.session_id
         WHERE pr.establishment_id = ? AND pr.id = ?
           AND NOT EXISTS (
               SELECT 1 FROM pos_table_bill_refunds known
               WHERE known.establishment_id = pr.establishment_id
                 AND known.payment_refund_id = pr.id
           )"
    ))
    .bind(establishment_id)
    .bind(payment_refund_id)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn insert_bill_refund_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    refund: &BillRefund,
    cash_session_id: Option<&str>,
    created_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_table_bill_refunds (
            payment_refund_id, establishment_id, table_session_id, order_id, method,
            amount_centavos, in_bill, cash_session_id, refunded_at, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?, ?)",
    )
    .bind(&refund.payment_refund_id)
    .bind(establishment_id)
    .bind(&refund.table_session_id)
    .bind(&refund.order_id)
    .bind(&refund.method)
    .bind(refund.amount_centavos)
    .bind(cash_session_id)
    .bind(&refund.refunded_at)
    .bind(created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Records the refunds made before the bill was attributed. Its amounts are already net of
/// them, so their own events, delivered before or after, must not count them again.
pub async fn insert_refunds_in_bill_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    table_session_id: &str,
    created_at: &str,
) -> AppResult<()> {
    sqlx::query(concat!(
        "INSERT INTO pos_table_bill_refunds (
            payment_refund_id, establishment_id, table_session_id, order_id, method,
            amount_centavos, in_bill, cash_session_id, refunded_at, created_at
         )
         SELECT pr.id, pr.establishment_id, tso.session_id, p.order_id, ",
        tender_method!(),
        ", pr.amount_centavos, 1, NULL, pr.recorded_at, ?
         FROM table_session_orders tso
         JOIN order_payments p
             ON p.establishment_id = tso.establishment_id AND p.order_id = tso.order_id
         JOIN payment_refunds pr
             ON pr.establishment_id = p.establishment_id AND pr.payment_id = p.id
         WHERE tso.establishment_id = ? AND tso.session_id = ?"
    ))
    .bind(created_at)
    .bind(establishment_id)
    .bind(table_session_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Money given back while no drawer could take the refund.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UnattributedRefund {
    pub order_number: i64,
    pub method: String,
    pub amount_centavos: i64,
}

/// Counter and table refunds without a session, made since the previous closing of any
/// register and up to the closing of this one, so each is listed in the next report only.
pub async fn list_unattributed_for_session<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<Vec<UnattributedRefund>> {
    Ok(sqlx::query_as(
        "WITH refunds AS (
             SELECT order_id, method, amount_centavos, created_at
             FROM pos_sale_tender_refunds
             WHERE establishment_id = ?1 AND cash_session_id IS NULL
             UNION ALL
             SELECT order_id, method, amount_centavos, created_at
             FROM pos_table_bill_refunds
             WHERE establishment_id = ?1 AND cash_session_id IS NULL AND in_bill = 0
         )
         SELECT o.order_number, r.method, r.amount_centavos
         FROM refunds r
         JOIN orders o ON o.establishment_id = ?1 AND o.id = r.order_id
         JOIN pos_cash_sessions s ON s.establishment_id = ?1 AND s.id = ?2
         WHERE (s.closed_at IS NULL OR r.created_at <= s.closed_at)
           AND r.created_at > COALESCE((
               SELECT MAX(p.closed_at) FROM pos_cash_sessions p
               WHERE p.establishment_id = ?1 AND p.id <> s.id AND p.closed_at IS NOT NULL
                 AND (s.closed_at IS NULL OR p.closed_at < s.closed_at)
           ), '')
         ORDER BY r.created_at DESC, o.order_number DESC, r.method",
    )
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportedBillRefund {
    pub payment_refund_id: String,
    pub table_session_id: String,
    pub order_id: String,
    pub method: String,
    pub amount_centavos: i64,
    pub in_bill: bool,
    pub cash_session_id: Option<String>,
    pub refunded_at: String,
}

pub async fn list_bill_refunds_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<ExportedBillRefund>> {
    Ok(sqlx::query_as(
        "SELECT payment_refund_id, table_session_id, order_id, method, amount_centavos,
                in_bill, cash_session_id, refunded_at
         FROM pos_table_bill_refunds WHERE establishment_id = ?
         ORDER BY refunded_at ASC, payment_refund_id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}
