//! Pure on-read alerts for the dashboard overview and 7-day weekday-average forecast.
//! All thresholds live here as named constants; no floats and no stored alert rows.

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};

use super::metrics::{div_round_half_up, ratio_bps};
use super::weekday_index;

pub const MAX_ALERTS: usize = 3;
pub const HISTORY_WEEKS: i64 = 8;
pub const SALES_ALERT_MIN_WEEKS: i64 = 4;
/// Alert when yesterday's net sales fall below 50% of the same-weekday average.
pub const SALES_ALERT_BELOW_BPS: i64 = 5_000;
pub const REJECTION_ALERT_MIN_ORDERS: i64 = 10;
pub const REJECTION_ALERT_MIN_REJECTED: i64 = 3;
/// Alert when yesterday's rejection rate reaches 15%.
pub const REJECTION_ALERT_BPS: i64 = 1_500;
pub const KITCHEN_ALERT_MIN_SAMPLES: i64 = 5;

pub const FORECAST_DAYS: i64 = 7;
pub const FORECAST_MIN_WEEKS: i64 = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DaySnapshot {
    pub orders_created: i64,
    pub orders_rejected: i64,
    pub net_centavos: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationPrepInput {
    pub station_id: String,
    pub station_name: String,
    pub samples: i64,
    pub average_seconds: i64,
    pub warn_minutes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverviewAlert {
    WeakSales {
        /// Monday-first (0..=6).
        weekday: usize,
        /// Clamped to `0..=49`.
        percent_of_normal: i64,
    },
    HighRejections {
        rejected: i64,
        created: i64,
        rate_bps: i64,
    },
    SlowKitchen {
        station_name: String,
        average_seconds: i64,
        warn_minutes: i64,
    },
}

impl OverviewAlert {
    pub const fn href(&self) -> &'static str {
        match self {
            Self::WeakSales { .. } | Self::HighRejections { .. } => "/dashboard/analytics?days=7",
            Self::SlowKitchen { .. } => "/dashboard/analytics/operations?days=7",
        }
    }
}

/// Evaluates up to three overview alerts from yesterday's data and previous same weekdays.
pub fn compute_alerts(
    yesterday: NaiveDate,
    first_activity: Option<NaiveDate>,
    daily: &HashMap<NaiveDate, DaySnapshot>,
    stations: &[StationPrepInput],
) -> Vec<OverviewAlert> {
    let mut alerts = Vec::with_capacity(MAX_ALERTS);
    if let Some(first) = first_activity
        && first <= yesterday
    {
        if let Some(alert) = weak_sales_alert(yesterday, daily) {
            alerts.push(alert);
        }
        if let Some(day) = daily.get(&yesterday)
            && let Some(alert) = rejection_alert(*day)
        {
            alerts.push(alert);
        }
    }
    if let Some(alert) = slow_kitchen_alert(stations) {
        alerts.push(alert);
    }
    alerts.truncate(MAX_ALERTS);
    alerts
}

fn weak_sales_alert(
    yesterday: NaiveDate,
    daily: &HashMap<NaiveDate, DaySnapshot>,
) -> Option<OverviewAlert> {
    let mut weeks: i64 = 0;
    let mut sum_net: i64 = 0;
    for k in 1..=HISTORY_WEEKS {
        let Some(prev_day) = yesterday.checked_sub_signed(Duration::days(k * 7)) else {
            continue;
        };
        if let Some(snap) = daily.get(&prev_day)
            && snap.net_centavos > 0
        {
            weeks += 1;
            sum_net = sum_net.saturating_add(snap.net_centavos);
        }
    }
    if weeks < SALES_ALERT_MIN_WEEKS {
        return None;
    }
    let avg_net = div_round_half_up(sum_net, weeks)?;
    if avg_net <= 0 {
        return None;
    }
    let yesterday_net = daily.get(&yesterday).map_or(0, |d| d.net_centavos).max(0);
    let bps = ratio_bps(yesterday_net, avg_net)?;
    if bps >= SALES_ALERT_BELOW_BPS {
        return None;
    }
    let percent_of_normal = div_round_half_up(bps, 100).unwrap_or(0).clamp(0, 49);
    Some(OverviewAlert::WeakSales {
        weekday: weekday_index(yesterday),
        percent_of_normal,
    })
}

fn rejection_alert(day: DaySnapshot) -> Option<OverviewAlert> {
    if day.orders_created < REJECTION_ALERT_MIN_ORDERS
        || day.orders_rejected < REJECTION_ALERT_MIN_REJECTED
    {
        return None;
    }
    let rate_bps = ratio_bps(day.orders_rejected, day.orders_created)?;
    (rate_bps >= REJECTION_ALERT_BPS).then_some(OverviewAlert::HighRejections {
        rejected: day.orders_rejected,
        created: day.orders_created,
        rate_bps,
    })
}

fn slow_kitchen_alert(stations: &[StationPrepInput]) -> Option<OverviewAlert> {
    let worst = stations
        .iter()
        .filter(|s| {
            s.samples >= KITCHEN_ALERT_MIN_SAMPLES
                && s.warn_minutes > 0
                && div_round_half_up(s.average_seconds, 60)
                    .is_some_and(|minutes| minutes > s.warn_minutes)
        })
        .max_by_key(|s| {
            let threshold = s.warn_minutes.saturating_mul(60).max(1);
            ratio_bps(s.average_seconds, threshold).unwrap_or(0)
        })?;
    Some(OverviewAlert::SlowKitchen {
        station_name: worst.station_name.clone(),
        average_seconds: worst.average_seconds,
        warn_minutes: worst.warn_minutes,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForecastDay {
    pub date: NaiveDate,
    pub weekday: usize,
    pub samples: i64,
    pub net_centavos: Option<i64>,
    pub orders_created: Option<i64>,
}

/// Average of the same weekdays across the last 8 weeks, excluding `today` and any date
/// before `first_activity`. Returns `None` amounts when fewer than `FORECAST_MIN_WEEKS` apply.
pub fn compute_forecast(
    today: NaiveDate,
    first_activity: Option<NaiveDate>,
    daily: &HashMap<NaiveDate, DaySnapshot>,
) -> Vec<ForecastDay> {
    (1..=FORECAST_DAYS)
        .filter_map(|offset| today.checked_add_signed(Duration::days(offset)))
        .map(|target| {
            let mut samples: i64 = 0;
            let mut sum_net: i64 = 0;
            let mut sum_orders: i64 = 0;
            if let Some(first) = first_activity {
                for k in 1..=HISTORY_WEEKS {
                    let Some(past) = target.checked_sub_signed(Duration::days(k * 7)) else {
                        continue;
                    };
                    if past >= today || past < first {
                        continue;
                    }
                    samples += 1;
                    if let Some(snap) = daily.get(&past) {
                        sum_net = sum_net.saturating_add(snap.net_centavos);
                        sum_orders = sum_orders.saturating_add(snap.orders_created);
                    }
                }
            }
            let (net_centavos, orders_created) = if samples >= FORECAST_MIN_WEEKS {
                (
                    div_round_half_up(sum_net, samples),
                    div_round_half_up(sum_orders, samples),
                )
            } else {
                (None, None)
            };
            ForecastDay {
                date: target,
                weekday: weekday_index(target),
                samples,
                net_centavos,
                orders_created,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    #[test]
    fn alerts_require_enough_history_and_cap_at_three() {
        let yesterday = d("2026-12-22"); // Tuesday
        let mut daily = HashMap::new();
        for w in 1..=3 {
            daily.insert(
                yesterday - Duration::days(w * 7),
                DaySnapshot {
                    orders_created: 10,
                    orders_rejected: 0,
                    net_centavos: 100_000,
                },
            );
        }
        daily.insert(
            yesterday,
            DaySnapshot {
                orders_created: 10,
                orders_rejected: 3,
                net_centavos: 38_000,
            },
        );
        // Only 3 prior weeks -> no weak sales alert, only rejection alert.
        let alerts = compute_alerts(yesterday, Some(d("2026-11-01")), &daily, &[]);
        assert_eq!(alerts.len(), 1);
        assert!(matches!(alerts[0], OverviewAlert::HighRejections { .. }));

        // 4th prior week unlocks weak sales alert (38% of normal).
        daily.insert(
            yesterday - Duration::days(28),
            DaySnapshot {
                orders_created: 10,
                orders_rejected: 0,
                net_centavos: 100_000,
            },
        );
        let stations = [
            StationPrepInput {
                station_id: "s1".into(),
                station_name: "Grill".into(),
                samples: 4,
                average_seconds: 3_000,
                warn_minutes: 15,
            },
            StationPrepInput {
                station_id: "s2".into(),
                station_name: "Pizza".into(),
                samples: 6,
                average_seconds: 1_500,
                warn_minutes: 20,
            },
        ];
        let alerts = compute_alerts(yesterday, Some(d("2026-11-01")), &daily, &stations);
        assert_eq!(alerts.len(), 3);
        assert_eq!(
            alerts[0],
            OverviewAlert::WeakSales {
                weekday: 1,
                percent_of_normal: 38,
            }
        );
        assert!(
            matches!(alerts[2], OverviewAlert::SlowKitchen { ref station_name, .. } if station_name == "Pizza")
        );
    }

    #[test]
    fn slow_kitchen_alert_compares_rounded_minutes() {
        let yesterday = d("2026-12-22");
        let daily = HashMap::new();
        let just_over = [StationPrepInput {
            station_id: "s1".into(),
            station_name: "Forno".into(),
            samples: 5,
            average_seconds: 905,
            warn_minutes: 15,
        }];
        assert!(compute_alerts(yesterday, Some(d("2026-11-01")), &daily, &just_over).is_empty());

        let rounded_over = [StationPrepInput {
            station_id: "s1".into(),
            station_name: "Forno".into(),
            samples: 5,
            average_seconds: 930,
            warn_minutes: 15,
        }];
        assert_eq!(
            compute_alerts(yesterday, Some(d("2026-11-01")), &daily, &rounded_over),
            vec![OverviewAlert::SlowKitchen {
                station_name: "Forno".into(),
                average_seconds: 930,
                warn_minutes: 15,
            }]
        );
    }

    #[test]
    fn sales_alert_boundary_at_fifty_percent() {
        let yesterday = d("2026-12-22");
        let mut daily = HashMap::new();
        for w in 1..=4 {
            daily.insert(
                yesterday - Duration::days(w * 7),
                DaySnapshot {
                    orders_created: 5,
                    orders_rejected: 0,
                    net_centavos: 10_000,
                },
            );
        }
        daily.insert(
            yesterday,
            DaySnapshot {
                orders_created: 5,
                orders_rejected: 0,
                net_centavos: 5_000,
            },
        );
        assert!(compute_alerts(yesterday, Some(d("2026-11-01")), &daily, &[]).is_empty());
    }

    #[test]
    fn forecast_skips_today_and_dates_before_first_activity() {
        let today = d("2026-12-27"); // Sunday
        let first = d("2026-12-07"); // Monday 20 days ago -> 3 Mondays before today (Dec 7, 14, 21)
        let mut daily = HashMap::new();
        daily.insert(
            d("2026-12-07"),
            DaySnapshot {
                orders_created: 10,
                orders_rejected: 0,
                net_centavos: 10_000,
            },
        );
        daily.insert(
            d("2026-12-14"),
            DaySnapshot {
                orders_created: 20,
                orders_rejected: 0,
                net_centavos: 20_000,
            },
        );
        daily.insert(
            d("2026-12-21"),
            DaySnapshot {
                orders_created: 30,
                orders_rejected: 0,
                net_centavos: 30_000,
            },
        );
        // Today must never be included even if populated.
        daily.insert(
            today,
            DaySnapshot {
                orders_created: 999,
                orders_rejected: 0,
                net_centavos: 999_000,
            },
        );
        let forecast = compute_forecast(today, Some(first), &daily);
        assert_eq!(forecast.len(), 7);
        assert_eq!(forecast[0].date, d("2026-12-28")); // Monday: 3 samples
        assert_eq!(forecast[0].samples, 3);
        assert_eq!(forecast[0].orders_created, Some(20));
        assert_eq!(forecast[0].net_centavos, Some(20_000));
        // Sunday (2027-01-03): only Dec 13 and Dec 20 (< today and >= Dec 7) -> 2 samples -> None
        assert_eq!(forecast[6].date, d("2027-01-03"));
        assert_eq!(forecast[6].samples, 2);
        assert_eq!(forecast[6].net_centavos, None);
    }
}
