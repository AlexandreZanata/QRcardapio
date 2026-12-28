//! Read-only timing projection of `fleet_deliveries` for the `analytics.operations` consumer.
//! Kept separate from `fleet_deliveries.rs` to keep modules cohesive and small.

use sqlx::{Sqlite, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeliveryTimingRow {
    pub courier_id: Option<String>,
    pub picked_up_at: Option<String>,
    pub delivered_at: Option<String>,
}

pub async fn timing_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
) -> AppResult<Option<DeliveryTimingRow>> {
    Ok(sqlx::query_as(
        "SELECT courier_id, picked_up_at, delivered_at
         FROM fleet_deliveries
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .fetch_optional(&mut **tx)
    .await?)
}
