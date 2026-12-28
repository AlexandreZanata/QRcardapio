//! View helpers for dashboard overview alerts, monthly goals and the 7-day forecast.

use super::operations::format_duration;
use crate::domain::analytics::insights::OverviewAlert;
use crate::i18n::{Catalog, Locale};

/// Pre-rendered single-sentence alert shown on the dashboard overview card.
#[derive(Debug, Clone)]
pub struct AnalyticsAlertView {
    pub message: String,
    pub href: &'static str,
}

impl AnalyticsAlertView {
    pub fn from_alert(alert: &OverviewAlert, locale: Locale) -> Self {
        let catalog = Catalog::global();
        let message = match alert {
            OverviewAlert::WeakSales {
                weekday,
                percent_of_normal,
            } => {
                let day_key = format!("analytics.weekday_full.{weekday}");
                let day = catalog.t(locale, &day_key);
                catalog
                    .t(locale, "analytics.alert.weak_sales")
                    .replace("{percent}", &percent_of_normal.to_string())
                    .replace("{weekday}", day)
            }
            OverviewAlert::HighRejections {
                rejected,
                created,
                rate_bps,
            } => {
                let pct = super::format_percent(*rate_bps, locale);
                catalog
                    .t(locale, "analytics.alert.high_rejections")
                    .replace("{rejected}", &rejected.to_string())
                    .replace("{created}", &created.to_string())
                    .replace("{percent}", &pct)
            }
            OverviewAlert::SlowKitchen {
                station_name,
                average_seconds,
                warn_minutes,
            } => catalog
                .t(locale, "analytics.alert.slow_kitchen")
                .replace("{station}", station_name)
                .replace("{avg}", &format_duration(*average_seconds))
                .replace("{limit}", &format!("{warn_minutes} min")),
        };
        Self {
            message,
            href: alert.href(),
        }
    }
}

/// Plain integer money input value for pre-filling goal forms (`10000,00` or `10000.00`).
pub fn format_goal_money_input(centavos: i64, locale: Locale) -> String {
    let mark = if locale == Locale::En { '.' } else { ',' };
    let val = centavos.unsigned_abs();
    format!("{}{mark}{:02}", val / 100, val % 100)
}
