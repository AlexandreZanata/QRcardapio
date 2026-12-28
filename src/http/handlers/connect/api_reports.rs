//! Read-only `/api/v1/reports/*` handlers for QR Connect with `analytics.read` scope.
//! Enforces a second authorization check for QR Analytics (`Operation::AnalyticsReportRead`)
//! before parsing query parameters. Never exposes courier, operator, register or consumer data.

use std::collections::BTreeMap;

use axum::extract::{Query, State, rejection::QueryRejection};
use axum::response::Response;
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::api_support::ApiGuard;
use crate::app::AppState;
use crate::application::analytics::{local_today, operations_reports, reports};
use crate::application::entitlements::{Denial, authorize_with_catalog};
use crate::domain::analytics::metrics::{Sales, ratio_bps};
use crate::domain::analytics::operations::{DurationKind, DurationSummary};
use crate::domain::analytics::period::{Compare, DEFAULT_PERIOD_DAYS, MAX_PERIOD_DAYS, Period};
use crate::domain::analytics::{NO_METHOD, SourceFilter};
use crate::domain::billing::billing_now;
use crate::domain::entitlements::{ActorRole, Operation};
use crate::error::{AppError, AppResult};

#[derive(Deserialize)]
pub(super) struct ReportQuery {
    from: Option<String>,
    to: Option<String>,
    days: Option<i64>,
    source: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct TimesQuery {
    from: Option<String>,
    to: Option<String>,
    days: Option<i64>,
}

pub(super) async fn sales_report(
    State(state): State<AppState>,
    guard: ApiGuard,
    query: Result<Query<ReportQuery>, QueryRejection>,
) -> Response {
    if let Err(err) = authorize_analytics(&state, &guard).await {
        return guard.refuse_error(&state, err);
    }
    let body = async {
        let Query(q) = query.map_err(|_| invalid_query())?;
        let today = local_today(&state.pool, guard.establishment_id(), Utc::now()).await?;
        let period = parse_api_period(q.from.as_deref(), q.to.as_deref(), q.days, today)?;
        let source = parse_api_source(q.source.as_deref())?;
        let report = reports::load(
            &state.pool,
            guard.establishment_id(),
            period,
            Compare::None,
            source,
        )
        .await?;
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
        Ok(Some(json!({
            "period": period_json(period),
            "source": source.as_str(),
            "totals": {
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
            },
            "daily": daily,
        })))
    }
    .await;
    guard.respond(&state, body)
}

pub(super) async fn channels_report(
    State(state): State<AppState>,
    guard: ApiGuard,
    query: Result<Query<ReportQuery>, QueryRejection>,
) -> Response {
    if let Err(err) = authorize_analytics(&state, &guard).await {
        return guard.refuse_error(&state, err);
    }
    let body = async {
        let Query(q) = query.map_err(|_| invalid_query())?;
        let today = local_today(&state.pool, guard.establishment_id(), Utc::now()).await?;
        let period = parse_api_period(q.from.as_deref(), q.to.as_deref(), q.days, today)?;
        let source = parse_api_source(q.source.as_deref())?;
        let report = reports::load(
            &state.pool,
            guard.establishment_id(),
            period,
            Compare::None,
            source,
        )
        .await?;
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
        let channels: Vec<Value> = by_channel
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
        let payment_methods: Vec<Value> = by_method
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
        Ok(Some(json!({
            "period": period_json(period),
            "source": source.as_str(),
            "channels": channels,
            "payment_methods": payment_methods,
        })))
    }
    .await;
    guard.respond(&state, body)
}

pub(super) async fn products_report(
    State(state): State<AppState>,
    guard: ApiGuard,
    query: Result<Query<ReportQuery>, QueryRejection>,
) -> Response {
    if let Err(err) = authorize_analytics(&state, &guard).await {
        return guard.refuse_error(&state, err);
    }
    let body = async {
        let Query(q) = query.map_err(|_| invalid_query())?;
        let today = local_today(&state.pool, guard.establishment_id(), Utc::now()).await?;
        let period = parse_api_period(q.from.as_deref(), q.to.as_deref(), q.days, today)?;
        let source = parse_api_source(q.source.as_deref())?;
        let report = reports::load(
            &state.pool,
            guard.establishment_id(),
            period,
            Compare::None,
            source,
        )
        .await?;
        let total_products = report.products.first().map_or(0, |r| r.products);
        let products: Vec<Value> = report
            .products
            .into_iter()
            .map(|row| {
                json!({
                    "product_label": row.product_label,
                    "quantity": row.quantity,
                    "gross_centavos": row.gross_centavos,
                })
            })
            .collect();
        Ok(Some(json!({
            "period": period_json(period),
            "source": source.as_str(),
            "total_products": total_products,
            "products": products,
        })))
    }
    .await;
    guard.respond(&state, body)
}

pub(super) async fn times_report(
    State(state): State<AppState>,
    guard: ApiGuard,
    query: Result<Query<TimesQuery>, QueryRejection>,
) -> Response {
    if let Err(err) = authorize_analytics(&state, &guard).await {
        return guard.refuse_error(&state, err);
    }
    let body = async {
        let Query(q) = query.map_err(|_| invalid_query())?;
        let today = local_today(&state.pool, guard.establishment_id(), Utc::now()).await?;
        let period = parse_api_period(q.from.as_deref(), q.to.as_deref(), q.days, today)?;
        let report =
            operations_reports::load_api(&state.pool, guard.establishment_id(), period).await?;
        let get = |kind: DurationKind| report.current.get(&kind).copied().unwrap_or_default();
        let stations: Vec<Value> = report
            .stations
            .into_iter()
            .map(|s| {
                json!({
                    "station_id": s.id,
                    "station_name": (!s.name.is_empty()).then_some(s.name),
                    "samples": s.summary.samples,
                    "average_seconds": s.summary.average_seconds(),
                    "max_seconds": (s.summary.samples > 0).then_some(s.summary.max_seconds),
                    "bands": bands_json(&s.summary),
                })
            })
            .collect();
        Ok(Some(json!({
            "period": period_json(period),
            "ticket_prep": duration_json(&get(DurationKind::TicketPrep)),
            "order_prep": duration_json(&get(DurationKind::OrderPrep)),
            "order_delivery": duration_json(&get(DurationKind::OrderDelivery)),
            "courier_trip": duration_json(&get(DurationKind::CourierTrip)),
            "stations": stations,
        })))
    }
    .await;
    guard.respond(&state, body)
}

async fn authorize_analytics(state: &AppState, guard: &ApiGuard) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        guard.establishment_id(),
        ActorRole::IntegrationCredential,
        Operation::AnalyticsReportRead,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    Ok(())
}

fn parse_api_period(
    from: Option<&str>,
    to: Option<&str>,
    days: Option<i64>,
    today: NaiveDate,
) -> AppResult<Period> {
    let from = from.map(str::trim).filter(|s| !s.is_empty());
    let to = to.map(str::trim).filter(|s| !s.is_empty());
    match (from, to, days) {
        (None, None, None) => Ok(Period::trailing(today, DEFAULT_PERIOD_DAYS)),
        (None, None, Some(d)) if (1..=MAX_PERIOD_DAYS).contains(&d) => {
            Ok(Period::trailing(today, d))
        }
        (Some(f), Some(t), None) => {
            let start = f.parse::<NaiveDate>().map_err(|_| invalid_query())?;
            let end = t.parse::<NaiveDate>().map_err(|_| invalid_query())?;
            Period::new(start, end).map_err(|_| invalid_query())
        }
        _ => Err(invalid_query()),
    }
}

fn parse_api_source(raw: Option<&str>) -> AppResult<SourceFilter> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(SourceFilter::Live),
        Some(value) => SourceFilter::parse(value).ok_or_else(invalid_query),
    }
}

fn period_json(period: Period) -> Value {
    json!({
        "from": period.from.to_string(),
        "to": period.to.to_string(),
        "days": period.days(),
    })
}

fn bands_json(s: &DurationSummary) -> Value {
    json!({
        "le_15m": s.b_le_15m,
        "b_15_30m": s.b_15_30m,
        "b_30_45m": s.b_30_45m,
        "gt_45m": s.b_gt_45m,
    })
}

fn duration_json(s: &DurationSummary) -> Value {
    json!({
        "samples": s.samples,
        "average_seconds": s.average_seconds(),
        "max_seconds": (s.samples > 0).then_some(s.max_seconds),
        "bands": bands_json(s),
    })
}

fn invalid_query() -> AppError {
    AppError::Validation("connect.error.invalid_query")
}
