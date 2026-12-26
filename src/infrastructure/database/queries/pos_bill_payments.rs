//! Persistence for payments of attributed table bills. The ones an attribution counts are
//! written with it by a trigger (`in_bill = 1`); the ones confirmed later are written here.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use super::pos_refunds::tender_method;
use super::pos_unattributed::OrderAmount;
use crate::error::AppResult;

/// A payment confirmed after its bill was attributed.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LateBillPayment {
    pub payment_id: String,
    pub table_session_id: String,
    pub order_id: String,
    pub method: String,
    /// Net of the refunds that no session or report has yet.
    pub amount_centavos: i64,
    pub confirmed_by_account_id: Option<String>,
}

/// `None` when the payment is not from an attributed bill, or when it is already counted, by
/// the attribution or by an earlier delivery of the event.
pub async fn find_late_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    payment_id: &str,
) -> AppResult<Option<LateBillPayment>> {
    Ok(sqlx::query_as(concat!(
        "SELECT p.id AS payment_id, b.table_session_id, p.order_id, ",
        tender_method!(),
        " AS method,
                p.amount_centavos - COALESCE((
                    SELECT SUM(pr.amount_centavos) FROM payment_refunds pr
                    WHERE pr.establishment_id = p.establishment_id AND pr.payment_id = p.id
                      AND NOT EXISTS (
                          SELECT 1 FROM pos_table_bill_refunds known
                          WHERE known.establishment_id = pr.establishment_id
                            AND known.payment_refund_id = pr.id
                      )
                ), 0) AS amount_centavos,
                (SELECT t.actor_account_id FROM order_payment_transitions t
                 WHERE t.establishment_id = p.establishment_id AND t.payment_id = p.id
                   AND t.to_state = 'confirmed'
                 ORDER BY t.version LIMIT 1) AS confirmed_by_account_id
         FROM order_payments p
         JOIN table_session_orders tso
             ON tso.establishment_id = p.establishment_id AND tso.order_id = p.order_id
         JOIN pos_table_bill_attributions b
             ON b.establishment_id = tso.establishment_id AND b.table_session_id = tso.session_id
         WHERE p.establishment_id = ? AND p.id = ?
           AND NOT EXISTS (
               SELECT 1 FROM pos_table_bill_payments counted
               WHERE counted.establishment_id = p.establishment_id AND counted.payment_id = p.id
           )"
    ))
    .bind(establishment_id)
    .bind(payment_id)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn insert_late_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    payment: &LateBillPayment,
    cash_session_id: Option<&str>,
    confirmed_at: &str,
    created_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_table_bill_payments (
            payment_id, establishment_id, table_session_id, order_id, method,
            amount_centavos, in_bill, cash_session_id, confirmed_at, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?, ?)",
    )
    .bind(&payment.payment_id)
    .bind(establishment_id)
    .bind(&payment.table_session_id)
    .bind(&payment.order_id)
    .bind(&payment.method)
    .bind(payment.amount_centavos)
    .bind(cash_session_id)
    .bind(confirmed_at)
    .bind(created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Late payments this session took. Its totals count them, and the lines of their bills do not.
pub async fn list_late_for_session<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<Vec<OrderAmount>> {
    Ok(sqlx::query_as(
        "SELECT o.order_number, b.method, b.amount_centavos, b.created_at AS recorded_at
         FROM pos_table_bill_payments b
         JOIN orders o ON o.establishment_id = b.establishment_id AND o.id = b.order_id
         WHERE b.establishment_id = ? AND b.cash_session_id = ? AND b.in_bill = 0
           AND b.amount_centavos > 0
         ORDER BY b.created_at, o.order_number",
    )
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportedBillPayment {
    pub payment_id: String,
    pub table_session_id: String,
    pub order_id: String,
    pub method: String,
    pub amount_centavos: i64,
    pub in_bill: bool,
    pub cash_session_id: Option<String>,
    pub confirmed_at: String,
}

pub async fn list_all_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<ExportedBillPayment>> {
    Ok(sqlx::query_as(
        "SELECT payment_id, table_session_id, order_id, method, amount_centavos,
                in_bill, cash_session_id, confirmed_at
         FROM pos_table_bill_payments WHERE establishment_id = ?
         ORDER BY confirmed_at ASC, payment_id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}
