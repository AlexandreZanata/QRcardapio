//! Persistence for table bills attributed to cash sessions through `TableBillClosed`.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TableBillAttribution {
    pub id: String,
    pub establishment_id: String,
    pub table_session_id: String,
    pub cash_session_id: Option<String>,
    pub settled_by_account_id: Option<String>,
    pub total_centavos: i64,
    pub cash_centavos: i64,
    pub pix_centavos: i64,
    pub card_centavos: i64,
    pub attributed_at: String,
}

#[derive(sqlx::FromRow)]
pub struct BillPaymentTotals {
    pub cash_centavos: i64,
    pub pix_centavos: i64,
    pub card_centavos: i64,
}

pub async fn load_payments_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    table_session_id: &str,
) -> AppResult<BillPaymentTotals> {
    let row: BillPaymentTotals = sqlx::query_as(
        "SELECT
            COALESCE(SUM(CASE WHEN p.method = 'cash' THEN p.amount_centavos - p.refunded_centavos ELSE 0 END), 0) AS cash_centavos,
            COALESCE(SUM(CASE WHEN p.method = 'pix_on_delivery' THEN p.amount_centavos - p.refunded_centavos ELSE 0 END), 0) AS pix_centavos,
            COALESCE(SUM(CASE WHEN p.method = 'card_on_delivery' THEN p.amount_centavos - p.refunded_centavos ELSE 0 END), 0) AS card_centavos
         FROM table_session_orders tso
         JOIN order_payments p
             ON p.establishment_id = tso.establishment_id AND p.order_id = tso.order_id
         WHERE tso.establishment_id = ? AND tso.session_id = ?
           AND p.state IN ('confirmed', 'partially_refunded')",
    )
    .bind(establishment_id)
    .bind(table_session_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(row)
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    establishment_id: &str,
    table_session_id: &str,
    cash_session_id: Option<&str>,
    settled_by_account_id: Option<&str>,
    total_centavos: i64,
    cash_centavos: i64,
    pix_centavos: i64,
    card_centavos: i64,
    attributed_at: &str,
) -> AppResult<bool> {
    let result = sqlx::query(
        "INSERT OR IGNORE INTO pos_table_bill_attributions (
            id, establishment_id, table_session_id, cash_session_id, settled_by_account_id,
            total_centavos, cash_centavos, pix_centavos, card_centavos, attributed_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(establishment_id)
    .bind(table_session_id)
    .bind(cash_session_id)
    .bind(settled_by_account_id)
    .bind(total_centavos)
    .bind(cash_centavos)
    .bind(pix_centavos)
    .bind(card_centavos)
    .bind(attributed_at)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn list_for_session<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<Vec<TableBillAttribution>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, table_session_id, cash_session_id,
                settled_by_account_id, total_centavos, cash_centavos,
                pix_centavos, card_centavos, attributed_at
         FROM pos_table_bill_attributions
         WHERE establishment_id = ? AND cash_session_id = ?
         ORDER BY attributed_at ASC",
    )
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?)
}

pub async fn list_all_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<TableBillAttribution>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, table_session_id, cash_session_id,
                settled_by_account_id, total_centavos, cash_centavos,
                pix_centavos, card_centavos, attributed_at
         FROM pos_table_bill_attributions WHERE establishment_id = ?
         ORDER BY attributed_at ASC, id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}
