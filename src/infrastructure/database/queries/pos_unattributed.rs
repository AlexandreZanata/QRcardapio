//! Table bills, payments and refunds that no cash session took, as the closing reports list them.

use sqlx::SqliteExecutor;

use super::pos_table_bills::TableBillAttribution;
use crate::error::AppResult;

/// Whether the report of session `s` lists something recorded at this moment: after the
/// previous closing of any register and up to the closing of `s`, so each entry is in one
/// report only. Without a previous closing it starts at the first session, because what came
/// before the establishment used the counter belongs to no shift. The application also leaves
/// out what came between two periods of the module. `?1` is the establishment.
macro_rules! in_report_of_session {
    ($recorded_at:literal) => {
        concat!(
            "(s.closed_at IS NULL OR ",
            $recorded_at,
            " <= s.closed_at) AND ",
            $recorded_at,
            " > COALESCE((
                 SELECT MAX(p.closed_at) FROM pos_cash_sessions p
                 WHERE p.establishment_id = ?1 AND p.id <> s.id AND p.closed_at IS NOT NULL
                   AND (s.closed_at IS NULL OR p.closed_at < s.closed_at)
             ), (
                 SELECT MIN(f.opened_at) FROM pos_cash_sessions f WHERE f.establishment_id = ?1
             ))"
        )
    };
}

/// Payment or refund of one order, as a closing report lists it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OrderAmount {
    pub order_number: i64,
    pub method: String,
    pub amount_centavos: i64,
    pub recorded_at: String,
}

pub async fn list_bills<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<Vec<TableBillAttribution>> {
    Ok(sqlx::query_as(concat!(
        "SELECT b.id, b.establishment_id, b.table_session_id, b.cash_session_id,
                b.settled_by_account_id, b.total_centavos, b.cash_centavos,
                b.pix_centavos, b.card_centavos, b.attributed_at
         FROM pos_table_bill_attributions b
         JOIN pos_cash_sessions s ON s.establishment_id = b.establishment_id AND s.id = ?2
         WHERE b.establishment_id = ?1 AND b.cash_session_id IS NULL AND ",
        in_report_of_session!("b.attributed_at"),
        " ORDER BY b.attributed_at DESC, b.id DESC"
    ))
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?)
}

/// Payments confirmed after their table bill was attributed.
pub async fn list_payments<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<Vec<OrderAmount>> {
    Ok(sqlx::query_as(concat!(
        "SELECT o.order_number, b.method, b.amount_centavos, b.created_at AS recorded_at
         FROM pos_table_bill_payments b
         JOIN orders o ON o.establishment_id = ?1 AND o.id = b.order_id
         JOIN pos_cash_sessions s ON s.establishment_id = ?1 AND s.id = ?2
         WHERE b.establishment_id = ?1 AND b.cash_session_id IS NULL AND b.in_bill = 0
           AND b.amount_centavos > 0 AND ",
        in_report_of_session!("b.created_at"),
        " ORDER BY b.created_at DESC, o.order_number DESC"
    ))
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?)
}

/// Refunds of counter sales and of table bills.
pub async fn list_refunds<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<Vec<OrderAmount>> {
    Ok(sqlx::query_as(concat!(
        "WITH refunds AS (
             SELECT order_id, method, amount_centavos, created_at
             FROM pos_sale_tender_refunds
             WHERE establishment_id = ?1 AND cash_session_id IS NULL
             UNION ALL
             SELECT order_id, method, amount_centavos, created_at
             FROM pos_table_bill_refunds
             WHERE establishment_id = ?1 AND cash_session_id IS NULL AND in_bill = 0
         )
         SELECT o.order_number, r.method, r.amount_centavos, r.created_at AS recorded_at
         FROM refunds r
         JOIN orders o ON o.establishment_id = ?1 AND o.id = r.order_id
         JOIN pos_cash_sessions s ON s.establishment_id = ?1 AND s.id = ?2
         WHERE ",
        in_report_of_session!("r.created_at"),
        " ORDER BY r.created_at DESC, o.order_number DESC, r.method"
    ))
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?)
}
