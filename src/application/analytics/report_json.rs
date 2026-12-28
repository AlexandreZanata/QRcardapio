//! Shared period parsing and JSON serializers for `/api/v1/reports/*` and MCP `get_sales_report`.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde_json::{Value, json};

use super::reports::{Report, Totals};
use crate::domain::analytics::NO_METHOD;
use crate::domain::analytics::SourceFilter;
use crate::domain::analytics::metrics::{Sales, ratio_bps};
use crate::domain::analytics::period::{DEFAULT_PERIOD_DAYS, MAX_PERIOD_DAYS, Period};
use crate::error::{AppError, AppResult};

pub fn parse_period(
    from: Option<&str>,
    to: Option<&str>,
    days: Option<i64>,
    today: NaiveDate,
    err_key: &'static str,
) -> AppResult<Period> {
    let from = from.map(str::trim).filter(|s| !s.is_empty());
    let to = to.map(str::trim).filter(|s| !s.is_empty());
    match (from, to, days) {
        (None, None, None) => Ok(Period::trailing(today, DEFAULT_PERIOD_DAYS)),
        (None, None, Some(d)) if (1..=MAX_PERIOD_DAYS).contains(&d) => {
            Ok(Period::trailing(today, d))
        }
        (Some(f), Some(t), None) => {
            let start = f
                .parse::<NaiveDate>()
                .map_err(|_| AppError::Validation(err_key))?;
            let end = t
                .parse::<NaiveDate>()
                .map_err(|_| AppError::Validation(err_key))?;
            Period::new(start, end).map_err(|_| AppError::Validation(err_key))
        }
        _ => Err(AppError::Validation(err_key)),
    }
}

pub fn parse_source(raw: Option<&str>, err_key: &'static str) -> AppResult<SourceFilter> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(SourceFilter::Live),
        Some(value) => SourceFilter::parse(value).ok_or(AppError::Validation(err_key)),
    }
}

pub fn period_json(period: Period) -> Value {
    json!({
        "from": period.from.to_string(),
        "to": period.to.to_string(),
        "days": period.days(),
    })
}

pub fn sales_totals_json(cur: &Totals) -> Value {
    json!({
        "orders_created": cur.sales.orders_created,
        "orders_completed": cur.sales.orders_completed,
        "orders_cancelled": cur.sales.orders_cancelled,
        "orders_rejected": cur.sales.orders_rejected,
        "gross_centavos": cur.sales.gross_centavos,
        "refunded_centavos": cur.sales.refunded_centavos,
        "net_centavos": cur.sales.net_centavos(),
        "average_ticket_centavos": cur.sales.average_ticket_centavos(),
        "cancellation_bps": cur.sales.cancellation_bps(),
        "rejection_bps": cur.sales.rejection_bps(),
        "refund_bps": cur.sales.refund_bps(),
        "points_granted": cur.points_granted,
        "points_reversed": cur.points_reversed,
        "menu_views": cur.menu_views,
    })
}

pub fn sales_report_json(period: Period, source: SourceFilter, report: &Report) -> Value {
    let cur = &report.current;
    let daily: Vec<Value> = cur
        .daily
        .iter()
        .map(|row| {
            json!({
                "date": row.local_date.to_string(),
                "orders_created": row.sales.orders_created,
                "orders_completed": row.sales.orders_completed,
                "orders_cancelled": row.sales.orders_cancelled,
                "orders_rejected": row.sales.orders_rejected,
                "gross_centavos": row.sales.gross_centavos,
                "refunded_centavos": row.sales.refunded_centavos,
                "net_centavos": row.sales.net_centavos(),
                "points_granted": row.points_granted,
                "points_reversed": row.points_reversed,
            })
        })
        .collect();
    json!({
        "period": period_json(period),
        "source": source.as_str(),
        "totals": sales_totals_json(cur),
        "daily": daily,
    })
}

pub fn channels_breakdown_json(report: &Report) -> (Vec<Value>, Vec<Value>) {
    let mut by_channel: BTreeMap<&str, Sales> = BTreeMap::new();
    let mut by_method: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for row in &report.channels {
        by_channel.entry(&row.channel).or_default().add(&row.sales);
        if row.payment_method != NO_METHOD {
            let entry = by_method.entry(&row.payment_method).or_default();
            entry.0 = entry.0.saturating_add(row.sales.gross_centavos);
            entry.1 = entry.1.saturating_add(row.sales.refunded_centavos);
        }
    }
    let total_collected: i64 = by_method.values().map(|(g, _)| g).sum();
    let channels = by_channel
        .into_iter()
        .map(|(channel, s)| {
            json!({
                "channel": channel,
                "orders_created": s.orders_created,
                "orders_completed": s.orders_completed,
                "orders_cancelled": s.orders_cancelled,
                "orders_rejected": s.orders_rejected,
                "gross_centavos": s.gross_centavos,
                "refunded_centavos": s.refunded_centavos,
                "net_centavos": s.net_centavos(),
                "cancellation_bps": s.cancellation_bps(),
                "rejection_bps": s.rejection_bps(),
                "refund_bps": s.refund_bps(),
            })
        })
        .collect();
    let payment_methods = by_method
        .into_iter()
        .map(|(method, (gross, refunded))| {
            json!({
                "method": method,
                "gross_centavos": gross,
                "refunded_centavos": refunded,
                "share_bps": ratio_bps(gross, total_collected),
            })
        })
        .collect();
    (channels, payment_methods)
}

pub fn top_products_json(report: &Report) -> Vec<Value> {
    report
        .products
        .iter()
        .map(|row| {
            json!({
                "product_label": row.product_label,
                "quantity": row.quantity,
                "gross_centavos": row.gross_centavos,
            })
        })
        .collect()
}

pub fn mcp_sales_summary_json(period: Period, report: &Report) -> Value {
    let (channels, _) = channels_breakdown_json(report);
    json!({
        "period": period_json(period),
        "totals": sales_totals_json(&report.current),
        "channels": channels,
        "top_products": top_products_json(report),
    })
}
