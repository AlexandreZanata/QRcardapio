//! Persistence for refunds of attributed table bills.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

/// Method names of the drawer for the ones of `order_payments p`.
macro_rules! tender_method {
    () => {
        "CASE p.method WHEN 'cash' THEN 'cash' WHEN 'pix_on_delivery' THEN 'pix' ELSE 'card' END"
    };
}
pub(super) use tender_method;

/// A Commerce Core refund of a table payment whose bill is attributed.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BillRefund {
    pub payment_refund_id: String,
    pub table_session_id: String,
    pub order_id: String,
    pub method: String,
    pub amount_centavos: i64,
    pub refunded_at: String,
    /// Drawer that took the payment, with its bill or after it, if any.
    pub payment_cash_session_id: Option<String>,
    pub refunded_by_account_id: Option<String>,
}

/// `None` when the payment is not from an attributed bill, or when the refund is already
/// recorded, so a second delivery of the event changes nothing. Also `None` while a late payment
/// waits for its own event, which nets the refunds made until then.
pub async fn find_new_bill_refund_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    payment_refund_id: &str,
) -> AppResult<Option<BillRefund>> {
    Ok(sqlx::query_as(concat!(
        "SELECT pr.id AS payment_refund_id, b.table_session_id, p.order_id, ",
        tender_method!(),
        " AS method, pr.amount_centavos, pr.recorded_at AS refunded_at,
                CASE counted.in_bill WHEN 1 THEN b.cash_session_id
                     ELSE counted.cash_session_id END AS payment_cash_session_id,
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
         JOIN pos_table_bill_payments counted
             ON counted.establishment_id = p.establishment_id AND counted.payment_id = p.id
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

/// Records the refunds made before the bill was attributed, or before one late payment was
/// recorded. The amounts written are already net of them, so their own events, delivered
/// before or after, must not count them again.
pub async fn insert_refunds_in_bill_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    table_session_id: &str,
    late_payment_id: Option<&str>,
    created_at: &str,
) -> AppResult<()> {
    sqlx::query(concat!(
        "INSERT INTO pos_table_bill_refunds (
            payment_refund_id, establishment_id, table_session_id, order_id, method,
            amount_centavos, in_bill, cash_session_id, refunded_at, created_at
         )
         SELECT pr.id, pr.establishment_id, tso.session_id, p.order_id, ",
        tender_method!(),
        ", pr.amount_centavos, 1, NULL, pr.recorded_at, ?1
         FROM table_session_orders tso
         JOIN order_payments p
             ON p.establishment_id = tso.establishment_id AND p.order_id = tso.order_id
         JOIN payment_refunds pr
             ON pr.establishment_id = p.establishment_id AND pr.payment_id = p.id
         WHERE tso.establishment_id = ?2 AND tso.session_id = ?3
           AND (?4 IS NULL OR p.id = ?4)
           AND NOT EXISTS (
               SELECT 1 FROM pos_table_bill_refunds known
               WHERE known.establishment_id = pr.establishment_id
                 AND known.payment_refund_id = pr.id
           )"
    ))
    .bind(created_at)
    .bind(establishment_id)
    .bind(table_session_id)
    .bind(late_payment_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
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
