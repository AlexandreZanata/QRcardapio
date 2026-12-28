use axum::extract::{Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{NaiveDate, Utc};
use serde::Deserialize;

use super::authorize;
use super::report::requested_period_raw;
use crate::app::AppState;
use crate::application::analytics::{local_today, operations_reports};
use crate::domain::account::AccountRole;
use crate::domain::analytics::operations::DurationKind;
use crate::domain::analytics::period::Compare;
use crate::domain::csv::text_cell;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::i18n::{Catalog, Locale};
use crate::rendering::analytics::operations::{
    OperationsTemplate, OperationsView, format_duration,
};
use crate::rendering::{PageMeta, render_html};

const INVALID_PERIOD: AppError = AppError::Validation("analytics.error.invalid_period");

#[derive(Deserialize)]
pub struct OperationsQuery {
    #[serde(default)]
    days: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    compare: String,
    #[serde(default)]
    kind: String,
}

pub async fn operations_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<OperationsQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    authorize(&state, &tenant, Operation::AnalyticsReportAdvanced).await?;
    let est = &tenant.establishment;
    let now = Utc::now();
    let today = local_today(&state.pool, &est.id, now).await?;
    let period = requested_period_raw(&query.days, &query.from, &query.to, today)?;
    let compare = if query.compare.is_empty() {
        Compare::default()
    } else {
        Compare::parse(&query.compare).ok_or(INVALID_PERIOD)?
    };
    let heat_kind = if query.kind.is_empty() {
        None
    } else {
        Some(DurationKind::parse(&query.kind).ok_or(INVALID_PERIOD)?)
    };
    let report =
        operations_reports::load_dashboard(&state.pool, &est.id, period, compare, heat_kind)
            .await?;
    let can_open_pos_report = if report.cash_sessions.is_empty() {
        false
    } else {
        crate::application::pos::access::staff_access(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &est.id,
            tenant.role,
        )
        .await?
        .board
    };
    let (jar, flash) = take_flash(jar);
    let tpl = OperationsTemplate {
        page: PageMeta::new(locale, "analytics.ops.heading", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "analytics",
        csrf_token: tenant.auth.csrf_token.clone(),
        period,
        compare,
        can_export_csv: tenant.role == MemberRole::Owner,
        can_open_pos_report,
        view: OperationsView::new(report, locale),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

/// Direct owner-only CSV download of the times report without writing a stored export file.
pub async fn operations_csv(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<OperationsQuery>,
) -> AppResult<Response> {
    // Owner-only QR Core `data.export` check first, then Analytics entitlement check.
    authorize(&state, &tenant, Operation::ExportData).await?;
    authorize(&state, &tenant, Operation::AnalyticsReportAdvanced).await?;
    let est = &tenant.establishment;
    let today = local_today(&state.pool, &est.id, Utc::now()).await?;
    let period = requested_period_raw(&query.days, &query.from, &query.to, today)?;
    let report =
        operations_reports::load_dashboard(&state.pool, &est.id, period, Compare::None, None)
            .await?;
    let csv = render_times_csv(&report, period.from, period.to, locale);
    let filename = format!(
        "attachment; filename=\"qr-analytics-times-{}-{}.csv\"",
        period.from, period.to
    );
    let mut response = (StatusCode::OK, csv).into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&filename)
            .map_err(|_| AppError::Internal("invalid export file name".into()))?,
    );
    Ok(response)
}

fn render_times_csv(
    report: &operations_reports::OperationsReport,
    from: NaiveDate,
    to: NaiveDate,
    locale: Locale,
) -> String {
    let cat = Catalog::global();
    let delim = if locale == Locale::En { "," } else { ";" };
    let mut out = String::from("\u{feff}");
    let header = [
        "analytics.ops.col_section",
        "analytics.ops.col_name",
        "analytics.ops.col_samples",
        "analytics.ops.col_average",
        "analytics.ops.col_slowest",
        "analytics.ops.band_le_15m",
        "analytics.ops.band_15_30m",
        "analytics.ops.band_30_45m",
        "analytics.ops.band_gt_45m",
        "analytics.column.date",
    ]
    .into_iter()
    .map(|key| text_cell(cat.t(locale, key)))
    .collect::<Vec<_>>()
    .join(delim);
    out.push_str(&header);
    out.push_str("\r\n");

    let range = format!("{from}..{to}");
    let push_row = |out: &mut String,
                    section: &str,
                    name: &str,
                    s: &crate::domain::analytics::operations::DurationSummary| {
        let avg = s
            .average_seconds()
            .map_or_else(|| String::from("—"), format_duration);
        let max = if s.samples > 0 {
            format_duration(s.max_seconds)
        } else {
            String::from("—")
        };
        let row = [
            text_cell(section),
            text_cell(name),
            s.samples.to_string(),
            text_cell(&avg),
            text_cell(&max),
            s.b_le_15m.to_string(),
            s.b_15_30m.to_string(),
            s.b_30_45m.to_string(),
            s.b_gt_45m.to_string(),
            text_cell(&range),
        ]
        .join(delim);
        out.push_str(&row);
        out.push_str("\r\n");
    };

    let summary_section = cat.t(locale, "analytics.ops.summary_heading");
    for kind in DurationKind::ALL {
        let summary = report.current.get(&kind).copied().unwrap_or_default();
        push_row(
            &mut out,
            summary_section,
            cat.t(locale, kind.label_key()),
            &summary,
        );
    }
    let station_section = cat.t(locale, "analytics.ops.stations_heading");
    let removed_station = cat.t(locale, "analytics.ops.removed_station");
    for item in &report.stations {
        let name = if item.name.trim().is_empty() {
            removed_station
        } else {
            &item.name
        };
        push_row(&mut out, station_section, name, &item.summary);
    }
    let courier_section = cat.t(locale, "analytics.ops.couriers_heading");
    let removed_courier = cat.t(locale, "analytics.ops.removed_courier");
    for item in &report.couriers {
        let name = if item.name.trim().is_empty() {
            removed_courier
        } else {
            &item.name
        };
        push_row(&mut out, courier_section, name, &item.summary);
    }
    out
}
