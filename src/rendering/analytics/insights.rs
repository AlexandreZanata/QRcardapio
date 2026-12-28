//! View helpers for dashboard overview alerts, monthly goals and the 7-day forecast.

use serde_json::json;

use super::operations::format_duration;
use crate::domain::analytics::insights::OverviewAlert;
use crate::domain::analytics::metrics::div_round_half_up;
use crate::i18n::{Catalog, Locale};

/// Pre-rendered single-sentence alert with i18n key and JSON arguments for live language switching.
#[derive(Debug, Clone)]
pub struct AnalyticsAlertView {
    pub key: &'static str,
    pub args: String,
    pub message: String,
    pub href: &'static str,
}

const fn weak_sales_key(weekday: usize) -> &'static str {
    match weekday {
        0 => "analytics.alert.weak_sales.0",
        1 => "analytics.alert.weak_sales.1",
        2 => "analytics.alert.weak_sales.2",
        3 => "analytics.alert.weak_sales.3",
        4 => "analytics.alert.weak_sales.4",
        5 => "analytics.alert.weak_sales.5",
        _ => "analytics.alert.weak_sales.6",
    }
}

impl AnalyticsAlertView {
    pub fn from_alert(alert: &OverviewAlert, locale: Locale) -> Self {
        let catalog = Catalog::global();
        let (key, args, message) = match alert {
            OverviewAlert::WeakSales {
                weekday,
                percent_of_normal,
            } => {
                let key = weak_sales_key(*weekday);
                let args = json!({ "percent": percent_of_normal }).to_string();
                let message = catalog
                    .t(locale, key)
                    .replace("{percent}", &percent_of_normal.to_string());
                (key, args, message)
            }
            OverviewAlert::HighRejections {
                rejected,
                created,
                rate_bps,
            } => {
                let pct = format!("{}%", div_round_half_up(*rate_bps, 100).unwrap_or(0));
                let key = "analytics.alert.high_rejections";
                let args = json!({
                    "rejected": rejected,
                    "created": created,
                    "percent": pct,
                })
                .to_string();
                let message = catalog
                    .t(locale, key)
                    .replace("{rejected}", &rejected.to_string())
                    .replace("{created}", &created.to_string())
                    .replace("{percent}", &pct);
                (key, args, message)
            }
            OverviewAlert::SlowKitchen {
                station_name,
                average_seconds,
                warn_minutes,
            } => {
                let avg = format_duration(*average_seconds);
                let limit = format_duration(warn_minutes.saturating_mul(60));
                let key = "analytics.alert.slow_kitchen";
                let args = json!({
                    "station": station_name,
                    "avg": avg,
                    "limit": limit,
                })
                .to_string();
                let message = catalog
                    .t(locale, key)
                    .replace("{station}", station_name)
                    .replace("{avg}", &avg)
                    .replace("{limit}", &limit);
                (key, args, message)
            }
        };
        Self {
            key,
            args,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_views_use_language_neutral_args_and_formatted_limits() {
        let weak = AnalyticsAlertView::from_alert(
            &OverviewAlert::WeakSales {
                weekday: 1,
                percent_of_normal: 38,
            },
            Locale::PtBr,
        );
        assert_eq!(weak.key, "analytics.alert.weak_sales.1");
        assert_eq!(weak.args, r#"{"percent":38}"#);
        assert!(weak.message.contains("38%"));
        assert!(weak.message.contains("terça-feira"));

        let rej = AnalyticsAlertView::from_alert(
            &OverviewAlert::HighRejections {
                rejected: 3,
                created: 10,
                rate_bps: 3_000,
            },
            Locale::PtBr,
        );
        assert_eq!(rej.key, "analytics.alert.high_rejections");
        assert!(rej.message.contains("30%"));
        let rej_args: serde_json::Value = serde_json::from_str(&rej.args).unwrap();
        assert_eq!(rej_args["percent"], "30%");

        let slow = AnalyticsAlertView::from_alert(
            &OverviewAlert::SlowKitchen {
                station_name: "Forno".into(),
                average_seconds: 930,
                warn_minutes: 15,
            },
            Locale::PtBr,
        );
        assert_eq!(slow.key, "analytics.alert.slow_kitchen");
        assert!(slow.message.contains("praça Forno"));
        assert!(slow.message.contains("16 min"));
        assert!(slow.message.contains("limite: 15 min"));

        let long_limit = AnalyticsAlertView::from_alert(
            &OverviewAlert::SlowKitchen {
                station_name: "Forno".into(),
                average_seconds: 4_800,
                warn_minutes: 75,
            },
            Locale::En,
        );
        assert!(long_limit.message.contains("1 h 20"));
        assert!(long_limit.message.contains("1 h 15"));
    }
}
