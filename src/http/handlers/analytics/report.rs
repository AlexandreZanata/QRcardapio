use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{NaiveDate, Utc};
use serde::Deserialize;

use super::{access, authorize};
use crate::app::AppState;
use crate::application::analytics::{goals, insights, local_today, reports};
use crate::domain::account::AccountRole;
use crate::domain::analytics::SourceFilter;
use crate::domain::analytics::period::{Compare, DEFAULT_PERIOD_DAYS, Period};
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::i18n::Locale;
use crate::infrastructure::database::queries::analytics_exports;
use crate::rendering::analytics::report::{GoalProblem, ReportTemplate, ReportView};
use crate::rendering::{FlashMessage, PageMeta, render_html};

const INVALID_PERIOD: AppError = AppError::Validation("analytics.error.invalid_period");

/// Empty values come from untouched form fields and mean "not given".
#[derive(Deserialize)]
pub struct ReportQuery {
    #[serde(default)]
    days: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    compare: String,
    #[serde(default)]
    source: String,
}

pub async fn report_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<ReportQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    authorize(&state, &tenant, Operation::AnalyticsReportAdvanced).await?;
    let est = &tenant.establishment;
    let now = Utc::now();
    let today = local_today(&state.pool, &est.id, now).await?;
    let period = requested_period(&query, today)?;
    let compare = choice(&query.compare, Compare::parse)?;
    let source = parse_source(&query.source)?;
    let (jar, flash) = take_flash(jar);
    let view = ReportRequest {
        period,
        compare,
        source,
    };
    let page = render_report(&state, &tenant, locale, view, flash, None).await?;
    Ok((jar, page).into_response())
}

/// The filters the report is shown with.
pub(super) struct ReportRequest {
    pub period: Period,
    pub compare: Compare,
    pub source: SourceFilter,
}

/// The report page. A refused goals form comes back on it, with status 422.
pub(super) async fn render_report(
    state: &AppState,
    tenant: &TenantContext,
    locale: Locale,
    request: ReportRequest,
    flash: Option<FlashMessage>,
    goal_problem: Option<GoalProblem>,
) -> AppResult<Response> {
    let ReportRequest {
        period,
        compare,
        source,
    } = request;
    let est = &tenant.establishment;
    let now = Utc::now();
    let today = local_today(&state.pool, &est.id, now).await?;
    let status = if goal_problem.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    let report = reports::load(&state.pool, &est.id, period, compare, source).await?;
    let goals = goals::load(&state.pool, &est.id, today).await?;
    let forecast = insights::forecast(&state.pool, &est.id, today).await?;
    let exports = analytics_exports::list_active(&state.pool, &est.id, &now.to_rfc3339()).await?;
    let can_import = access(state, tenant).await?.import;

    let tpl = ReportTemplate {
        page: PageMeta::new(locale, "analytics.report.heading", flash)
            .with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "analytics",
        csrf_token: tenant.auth.csrf_token.clone(),
        can_import,
        period,
        compare,
        source,
        view: ReportView::new(period, report),
        exports,
        goals,
        goal_problem,
        forecast,
    };
    render_html(&tpl, status)
}

pub(super) fn parse_source(raw: &str) -> AppResult<SourceFilter> {
    choice(raw, SourceFilter::parse)
}

pub(super) fn parse_period(from: &str, to: &str) -> AppResult<Period> {
    let date = |raw: &str| raw.parse::<NaiveDate>().map_err(|_| INVALID_PERIOD);
    Period::new(date(from)?, date(to)?)
}

fn choice<T: Default>(raw: &str, parse: impl Fn(&str) -> Option<T>) -> AppResult<T> {
    if raw.is_empty() {
        return Ok(T::default());
    }
    parse(raw).ok_or(INVALID_PERIOD)
}

/// A preset wins over the date fields, because its links carry only `days`.
fn requested_period(query: &ReportQuery, today: NaiveDate) -> AppResult<Period> {
    requested_period_raw(&query.days, &query.from, &query.to, today)
}

pub(super) fn requested_period_raw(
    days: &str,
    from: &str,
    to: &str,
    today: NaiveDate,
) -> AppResult<Period> {
    if !days.is_empty() {
        let days = days.parse().map_err(|_| INVALID_PERIOD)?;
        return Ok(Period::trailing(today, days));
    }
    if from.is_empty() && to.is_empty() {
        return Ok(Period::trailing(today, DEFAULT_PERIOD_DAYS));
    }
    parse_period(from, to)
}
