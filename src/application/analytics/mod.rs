pub mod access;
pub mod consumer;
pub mod exports;
pub mod goals;
pub mod imports;
pub mod insights;
pub mod jobs;
pub mod menu_views;
pub mod operations;
pub mod operations_reports;
pub mod report_json;
pub mod reports;

use chrono::{DateTime, NaiveDate, Utc};
use jiff::tz::TimeZone;
use sqlx::SqliteExecutor;

use crate::domain::analytics::Bucket;
use crate::domain::commerce::business_hours::{SUPPORTED_ZONES, zone};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::analytics_aggregates;

/// Zone of the reporting day. Establishments without saved hours use the default zone.
fn reporting_zone(name: Option<&str>) -> AppResult<TimeZone> {
    zone(name.unwrap_or(SUPPORTED_ZONES[0]))
        .ok_or_else(|| AppError::Internal("unsupported establishment time zone".into()))
}

fn bucket_at(instant: DateTime<Utc>, zone_name: Option<&str>) -> AppResult<Bucket> {
    Bucket::at(instant, &reporting_zone(zone_name)?)
        .ok_or_else(|| AppError::Internal("analytics instant out of range".into()))
}

/// Current local date of the establishment.
pub async fn local_today<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    now: DateTime<Utc>,
) -> AppResult<NaiveDate> {
    let zone_name = analytics_aggregates::time_zone(executor, establishment_id).await?;
    Ok(bucket_at(now, zone_name.as_deref())?.date)
}
