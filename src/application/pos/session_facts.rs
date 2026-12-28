//! Read port for modules that report on closed POS cash sessions and register labels.
//! No operator names or emails are exposed here.

use std::collections::HashMap;

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;
use crate::infrastructure::database::queries::{pos_registers, pos_sessions, pos_tenders};

#[derive(Debug, Clone)]
pub struct ClosedSessionFacts {
    pub cash_session_id: String,
    pub business_date: String,
    pub cash_register_id: String,
    pub opened_at: String,
    pub closed_at: String,
    pub expected_cash_centavos: i64,
    pub counted_cash_centavos: i64,
    pub difference_cash_centavos: i64,
    pub expected_pix_centavos: i64,
    pub counted_pix_centavos: i64,
    pub difference_pix_centavos: i64,
    pub expected_card_centavos: i64,
    pub counted_card_centavos: i64,
    pub difference_card_centavos: i64,
    pub sales_count: i64,
    pub gross_sales_centavos: i64,
    pub discount_total_centavos: i64,
    pub refunds_total_centavos: i64,
}

/// Returns the reconciliation snapshot of a closed session, or `None` if missing or not closed.
pub async fn closed_session_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Option<ClosedSessionFacts>> {
    let Some(session) = pos_sessions::get(&mut **tx, establishment_id, session_id).await? else {
        return Ok(None);
    };
    if session.state != "closed" {
        return Ok(None);
    }
    let (
        Some(closed_at),
        Some(expected_cash_centavos),
        Some(counted_cash_centavos),
        Some(difference_cash_centavos),
        Some(expected_pix_centavos),
        Some(counted_pix_centavos),
        Some(difference_pix_centavos),
        Some(expected_card_centavos),
        Some(counted_card_centavos),
        Some(difference_card_centavos),
    ) = (
        session.closed_at,
        session.expected_cash_centavos,
        session.counted_cash_centavos,
        session.difference_cash_centavos,
        session.expected_pix_centavos,
        session.counted_pix_centavos,
        session.difference_pix_centavos,
        session.expected_card_centavos,
        session.counted_card_centavos,
        session.difference_card_centavos,
    )
    else {
        return Ok(None);
    };
    let totals = pos_tenders::session_totals(&mut **tx, establishment_id, session_id).await?;
    Ok(Some(ClosedSessionFacts {
        cash_session_id: session.id,
        business_date: session.business_date,
        cash_register_id: session.cash_register_id,
        opened_at: session.opened_at,
        closed_at,
        expected_cash_centavos,
        counted_cash_centavos,
        difference_cash_centavos,
        expected_pix_centavos,
        counted_pix_centavos,
        difference_pix_centavos,
        expected_card_centavos,
        counted_card_centavos,
        difference_card_centavos,
        sales_count: totals.sales_count,
        gross_sales_centavos: totals.gross_sales_centavos,
        discount_total_centavos: totals.discount_total_centavos,
        refunds_total_centavos: totals.refunds_total_centavos,
    }))
}

/// Register names keyed by id, including inactive registers.
pub async fn register_names<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<HashMap<String, String>> {
    let rows = pos_registers::list(executor, establishment_id).await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}
