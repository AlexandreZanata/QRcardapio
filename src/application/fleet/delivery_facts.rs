//! Read port for modules that report on courier delivery trip times and courier labels.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;
use crate::infrastructure::database::queries::{fleet_couriers, fleet_delivery_facts};

#[derive(Debug, Clone)]
pub struct DeliveryTiming {
    pub courier_id: Option<String>,
    pub picked_up_at: Option<DateTime<Utc>>,
    pub delivered_at: Option<DateTime<Utc>>,
}

pub async fn timing_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
) -> AppResult<Option<DeliveryTiming>> {
    let Some(row) = fleet_delivery_facts::timing_in(tx, establishment_id, delivery_id).await?
    else {
        return Ok(None);
    };
    Ok(Some(DeliveryTiming {
        courier_id: row.courier_id,
        picked_up_at: parse_opt(row.picked_up_at.as_deref()),
        delivered_at: parse_opt(row.delivered_at.as_deref()),
    }))
}

/// Courier display names keyed by id, including inactive couriers.
/// Callers must never expose this map through public APIs.
pub async fn courier_names<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<HashMap<String, String>> {
    let rows = fleet_couriers::list_couriers(executor, establishment_id).await?;
    Ok(rows.into_iter().map(|c| (c.id, c.display_name)).collect())
}

fn parse_opt(raw: Option<&str>) -> Option<DateTime<Utc>> {
    raw.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}
