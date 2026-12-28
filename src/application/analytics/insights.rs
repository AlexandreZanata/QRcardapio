//! On-read overview alerts (one bounded read snapshot) and the 7-day weekday-average forecast.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use sqlx::SqlitePool;

use super::bucket_at;
use crate::application::kitchen::ticket_facts;
use crate::domain::analytics::insights::{
    DaySnapshot, FORECAST_DAYS, ForecastDay, HISTORY_WEEKS, KITCHEN_ALERT_MIN_SAMPLES,
    OverviewAlert, StationPrepInput, compute_alerts, compute_forecast,
};
use crate::domain::analytics::metrics::div_round_half_up;
use crate::error::AppResult;
use crate::infrastructure::database::queries::{analytics_aggregates, analytics_operations as ops};

/// Called by the dashboard overview only when `analytics.report` is granted.
pub async fn overview_alerts(
    pool: &SqlitePool,
    establishment_id: &str,
    now: DateTime<Utc>,
) -> AppResult<Vec<OverviewAlert>> {
    let mut tx = pool.begin().await?;
    let zone_name = analytics_aggregates::time_zone(&mut *tx, establishment_id).await?;
    let today = bucket_at(now, zone_name.as_deref())?.date;
    let Some(yesterday) = today.checked_sub_signed(Duration::days(1)) else {
        return Ok(Vec::new());
    };
    let mut dates = Vec::with_capacity(HISTORY_WEEKS as usize + 1);
    dates.push(yesterday);
    for k in 1..=HISTORY_WEEKS {
        if let Some(d) = yesterday.checked_sub_signed(Duration::days(k * 7)) {
            dates.push(d);
        }
    }

    let first_activity = ops::first_live_date(&mut *tx, establishment_id).await?;
    let daily: HashMap<NaiveDate, DaySnapshot> =
        ops::live_daily_for_dates(&mut *tx, establishment_id, &dates)
            .await?
            .into_iter()
            .collect();
    let station_rows = ops::station_prep_for_date(&mut *tx, establishment_id, yesterday).await?;
    let has_enough_kitchen = station_rows
        .iter()
        .any(|(_, samples, _)| *samples >= KITCHEN_ALERT_MIN_SAMPLES);
    let stations: Vec<StationPrepInput> = if has_enough_kitchen {
        let thresholds = ticket_facts::station_thresholds(&mut *tx, establishment_id).await?;
        station_rows
            .into_iter()
            .filter_map(|(station_id, samples, total_seconds)| {
                let (station_name, warn_minutes) = thresholds.get(&station_id)?.clone();
                let average_seconds = div_round_half_up(total_seconds, samples)?;
                Some(StationPrepInput {
                    station_id,
                    station_name,
                    samples,
                    average_seconds,
                    warn_minutes,
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    Ok(compute_alerts(yesterday, first_activity, &daily, &stations))
}

/// Seven-day live average of the same weekdays. Never mixes imported history.
pub async fn forecast(
    pool: &SqlitePool,
    establishment_id: &str,
    today: NaiveDate,
) -> AppResult<Vec<ForecastDay>> {
    let mut unique = BTreeSet::new();
    for offset in 1..=FORECAST_DAYS {
        if let Some(target) = today.checked_add_signed(Duration::days(offset)) {
            for k in 1..=HISTORY_WEEKS {
                if let Some(past) = target.checked_sub_signed(Duration::days(k * 7))
                    && past < today
                {
                    unique.insert(past);
                }
            }
        }
    }
    let dates: Vec<NaiveDate> = unique.into_iter().collect();
    let mut tx = pool.begin().await?;
    let first_activity = ops::first_live_date(&mut *tx, establishment_id).await?;
    let daily: HashMap<NaiveDate, DaySnapshot> = if first_activity.is_some() {
        ops::live_daily_for_dates(&mut *tx, establishment_id, &dates)
            .await?
            .into_iter()
            .collect()
    } else {
        HashMap::new()
    };
    Ok(compute_forecast(today, first_activity, &daily))
}
