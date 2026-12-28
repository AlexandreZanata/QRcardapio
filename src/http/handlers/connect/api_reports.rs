//! Read-only `/api/v1/reports/*` handlers for QR Connect with `analytics.read` scope.
//! Enforces a second authorization check for QR Analytics (`Operation::AnalyticsReportRead`)
//! before parsing query parameters. Never exposes courier, operator, register or consumer data.

use axum::extract::{Query, State, rejection::QueryRejection};
use axum::response::Response;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use super::api_support::ApiGuard;
use crate::app::AppState;
use crate::application::analytics::{local_today, operations_reports, report_json, reports};
use crate::application::entitlements::{Denial, authorize_with_catalog};
use crate::domain::analytics::operations::{DurationKind, DurationSummary};
use crate::domain::analytics::period::Compare;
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
        let period = report_json::parse_period(
            q.from.as_deref(),
            q.to.as_deref(),
            q.days,
            today,
            "connect.error.invalid_query",
        )?;
        let source = report_json::parse_source(q.source.as_deref(), "connect.error.invalid_query")?;
        let report = reports::load(
            &state.pool,
            guard.establishment_id(),
            period,
            Compare::None,
            source,
        )
        .await?;
        Ok(Some(report_json::sales_report_json(
            period, source, &report,
        )))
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
        let period = report_json::parse_period(
            q.from.as_deref(),
            q.to.as_deref(),
            q.days,
            today,
            "connect.error.invalid_query",
        )?;
        let source = report_json::parse_source(q.source.as_deref(), "connect.error.invalid_query")?;
        let report = reports::load(
            &state.pool,
            guard.establishment_id(),
            period,
            Compare::None,
            source,
        )
        .await?;
        let (channels, payment_methods) = report_json::channels_breakdown_json(&report);
        Ok(Some(json!({
            "period": report_json::period_json(period),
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
        let period = report_json::parse_period(
            q.from.as_deref(),
            q.to.as_deref(),
            q.days,
            today,
            "connect.error.invalid_query",
        )?;
        let source = report_json::parse_source(q.source.as_deref(), "connect.error.invalid_query")?;
        let report = reports::load(
            &state.pool,
            guard.establishment_id(),
            period,
            Compare::None,
            source,
        )
        .await?;
        let total_products = report.products.first().map_or(0, |r| r.products);
        let products = report_json::top_products_json(&report);
        Ok(Some(json!({
            "period": report_json::period_json(period),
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
        let period = report_json::parse_period(
            q.from.as_deref(),
            q.to.as_deref(),
            q.days,
            today,
            "connect.error.invalid_query",
        )?;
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
            "period": report_json::period_json(period),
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
