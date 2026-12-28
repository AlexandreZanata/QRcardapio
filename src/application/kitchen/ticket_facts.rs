//! Read port for modules that report on kitchen preparation times and station labels.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;
use crate::infrastructure::database::queries::{kitchen_stations, kitchen_ticket_facts};

#[derive(Debug, Clone)]
pub struct TicketTiming {
    pub station_id: String,
    pub started_at: Option<DateTime<Utc>>,
    pub ready_at: Option<DateTime<Utc>>,
}

pub async fn timing_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
) -> AppResult<Option<TicketTiming>> {
    let Some(row) = kitchen_ticket_facts::timing_in(tx, establishment_id, ticket_id).await? else {
        return Ok(None);
    };
    Ok(Some(TicketTiming {
        station_id: row.station_id,
        started_at: parse_opt(row.started_at.as_deref()),
        ready_at: parse_opt(row.ready_at.as_deref()),
    }))
}

/// Station names keyed by id, including inactive stations.
pub async fn station_names<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<HashMap<String, String>> {
    let rows = kitchen_stations::list_stations(executor, establishment_id).await?;
    Ok(rows.into_iter().map(|s| (s.id, s.name)).collect())
}

/// Station names and warning thresholds in minutes, keyed by station id.
pub async fn station_thresholds<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<HashMap<String, (String, i64)>> {
    let rows = kitchen_stations::list_stations(executor, establishment_id).await?;
    Ok(rows
        .into_iter()
        .map(|s| (s.id, (s.name, s.delay_warn_minutes)))
        .collect())
}

fn parse_opt(raw: Option<&str>) -> Option<DateTime<Utc>> {
    raw.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}
