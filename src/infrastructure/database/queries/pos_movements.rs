//! Persistence for immutable cash drawer movements and exact reconciliation queries.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::domain::pos::CashSummary;
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosCashMovement {
    pub id: String,
    pub establishment_id: String,
    pub cash_session_id: String,
    pub operator_id: String,
    pub operator_code: String,
    pub kind: String,
    pub amount_centavos: i64,
    pub gross_centavos: i64,
    pub change_centavos: i64,
    pub reason: String,
    pub approved_by_account_id: Option<String>,
    pub reference_kind: Option<String>,
    pub reference_id: Option<String>,
    pub created_at: String,
}

pub struct NewCashMovement<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub cash_session_id: &'a str,
    pub operator_id: &'a str,
    pub kind: &'a str,
    pub amount_centavos: i64,
    pub gross_centavos: i64,
    pub change_centavos: i64,
    pub reason: &'a str,
    pub approved_by_account_id: Option<&'a str>,
    pub reference_kind: Option<&'a str>,
    pub reference_id: Option<&'a str>,
    /// Form key of a supply or withdrawal. Other movements belong to a record that is
    /// already unique.
    pub idempotency_key: Option<&'a str>,
    pub created_at: &'a str,
}

pub async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewCashMovement<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_cash_movements (
            id, establishment_id, cash_session_id, operator_id, kind,
            amount_centavos, gross_centavos, change_centavos, reason,
            approved_by_account_id, reference_kind, reference_id, idempotency_key, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.id)
    .bind(input.establishment_id)
    .bind(input.cash_session_id)
    .bind(input.operator_id)
    .bind(input.kind)
    .bind(input.amount_centavos)
    .bind(input.gross_centavos)
    .bind(input.change_centavos)
    .bind(input.reason)
    .bind(input.approved_by_account_id)
    .bind(input.reference_kind)
    .bind(input.reference_id)
    .bind(input.idempotency_key)
    .bind(input.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The supply or withdrawal a form key already wrote.
#[derive(Debug, sqlx::FromRow)]
pub struct SubmittedMovement {
    pub id: String,
    pub cash_session_id: String,
    pub kind: String,
    pub amount_centavos: i64,
}

pub async fn find_by_idempotency_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    idempotency_key: &str,
) -> AppResult<Option<SubmittedMovement>> {
    Ok(sqlx::query_as(
        "SELECT id, cash_session_id, kind, amount_centavos FROM pos_cash_movements
         WHERE establishment_id = ? AND idempotency_key = ?",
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
) -> AppResult<Vec<PosCashMovement>> {
    Ok(sqlx::query_as(
        "SELECT m.id, m.establishment_id, m.cash_session_id, m.operator_id,
                o.display_code AS operator_code, m.kind, m.amount_centavos,
                m.gross_centavos, m.change_centavos, m.reason,
                m.approved_by_account_id, m.reference_kind, m.reference_id, m.created_at
         FROM pos_cash_movements m
         JOIN pos_operators o ON o.establishment_id = m.establishment_id AND o.id = m.operator_id
         WHERE m.establishment_id = ? AND m.cash_session_id = ?
         ORDER BY m.created_at ASC, m.id ASC",
    )
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_all(executor)
    .await?)
}

pub async fn list_all_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosCashMovement>> {
    Ok(sqlx::query_as(
        "SELECT m.id, m.establishment_id, m.cash_session_id, m.operator_id,
                o.display_code AS operator_code, m.kind, m.amount_centavos,
                m.gross_centavos, m.change_centavos, m.reason,
                m.approved_by_account_id, m.reference_kind, m.reference_id, m.created_at
         FROM pos_cash_movements m
         JOIN pos_operators o ON o.establishment_id = m.establishment_id AND o.id = m.operator_id
         WHERE m.establishment_id = ?
         ORDER BY m.created_at ASC, m.id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

#[derive(sqlx::FromRow)]
struct SummaryRow {
    opening_float: i64,
    supplies: i64,
    withdrawals: i64,
    cash_gross: i64,
    cash_change: i64,
    cash_refunds: i64,
}

/// Computes exact cash movement aggregates directly from append-only `pos_cash_movements`.
pub async fn summarize_session<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    cash_session_id: &str,
) -> AppResult<CashSummary> {
    let row: SummaryRow = sqlx::query_as(
        "SELECT
            COALESCE(SUM(CASE WHEN kind = 'opening_float' THEN amount_centavos ELSE 0 END), 0) AS opening_float,
            COALESCE(SUM(CASE WHEN kind = 'supply' THEN amount_centavos ELSE 0 END), 0) AS supplies,
            COALESCE(SUM(CASE WHEN kind = 'withdrawal' THEN amount_centavos ELSE 0 END), 0) AS withdrawals,
            COALESCE(SUM(CASE WHEN kind = 'cash_sale' THEN gross_centavos ELSE 0 END), 0) AS cash_gross,
            COALESCE(SUM(CASE WHEN kind = 'cash_sale' THEN change_centavos ELSE 0 END), 0) AS cash_change,
            COALESCE(SUM(CASE WHEN kind = 'cash_refund' THEN amount_centavos ELSE 0 END), 0) AS cash_refunds
         FROM pos_cash_movements
         WHERE establishment_id = ? AND cash_session_id = ?",
    )
    .bind(establishment_id)
    .bind(cash_session_id)
    .fetch_one(executor)
    .await?;
    Ok(CashSummary {
        opening_float_centavos: row.opening_float,
        supplies_centavos: row.supplies,
        withdrawals_centavos: row.withdrawals,
        cash_gross_centavos: row.cash_gross,
        cash_change_centavos: row.cash_change,
        cash_refunds_centavos: row.cash_refunds,
    })
}
