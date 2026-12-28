//! Read-only timing projection of `kitchen_tickets` for the `analytics.operations` consumer.
//! Kept separate from `kitchen_tickets.rs` to keep modules cohesive and small.

use sqlx::{Sqlite, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TicketTimingRow {
    pub station_id: String,
    pub started_at: Option<String>,
    pub ready_at: Option<String>,
}

pub async fn timing_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
) -> AppResult<Option<TicketTimingRow>> {
    Ok(sqlx::query_as(
        "SELECT station_id, started_at, ready_at
         FROM kitchen_tickets
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(ticket_id)
    .fetch_optional(&mut **tx)
    .await?)
}
