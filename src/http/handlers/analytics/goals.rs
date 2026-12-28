use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;

use super::report::{ReportRequest, parse_period, parse_source, render_report};
use super::{authorize, check_rate};
use crate::app::AppState;
use crate::application::analytics::{goals, local_today};
use crate::domain::analytics::goals::{GoalMetric, GoalMonth, parse_goal_target};
use crate::domain::analytics::period::{Compare, DEFAULT_PERIOD_DAYS, Period};
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing_changes::{first_value, parse_form_pairs};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;
use crate::rendering::analytics::report::GoalProblem;

pub async fn save_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    let field = |name| first_value(&pairs, name).unwrap_or_default();
    verify_csrf(&tenant.auth, &field("_csrf"))?;
    // Authorize before validating form values so unauthorized roles always get 403.
    authorize(&state, &tenant, Operation::AnalyticsReportAdvanced).await?;
    check_rate(&state, &tenant)?;

    let period = parse_period(&field("from"), &field("to")).ok();
    let source = parse_source(&field("source")).ok();
    let compare = Compare::parse(&field("compare")).unwrap_or_default();

    let month = GoalMonth::parse(&field("month"));
    let net_sales = parse_goal_target(GoalMetric::NetSales, &field("net_sales"));
    let orders = parse_goal_target(GoalMetric::Orders, &field("orders"));
    let (month, net_sales, orders) = match (month, net_sales, orders) {
        (Ok(month), Ok(net_sales), Ok(orders)) => (month, net_sales, orders),
        (month, net_sales, orders) => {
            // Refused: the report comes back with what was typed and the reason by each field.
            let problem = GoalProblem {
                net_sales: field("net_sales"),
                orders: field("orders"),
                month_error: refusal(month)?,
                net_sales_error: refusal(net_sales)?,
                orders_error: refusal(orders)?,
            };
            let today = local_today(&state.pool, &tenant.establishment.id, Utc::now()).await?;
            let request = ReportRequest {
                period: period.unwrap_or_else(|| Period::trailing(today, DEFAULT_PERIOD_DAYS)),
                compare,
                source: source.unwrap_or_default(),
            };
            let page = render_report(&state, &tenant, locale, request, None, Some(problem)).await?;
            return Ok(page.into_response());
        }
    };

    goals::save(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        month,
        net_sales,
        orders,
        Utc::now(),
    )
    .await?;

    let back = match (period, source) {
        (Some(period), Some(source)) => format!(
            "/dashboard/analytics?from={}&to={}&compare={}&source={}#analytics-goals",
            period.from,
            period.to,
            compare.as_str(),
            source.as_str()
        ),
        _ => String::from("/dashboard/analytics#analytics-goals"),
    };

    Ok(with_flash_redirect(
        jar,
        &back,
        false,
        "analytics.flash.goals_saved",
        state.config.cookie_secure,
    )
    .into_response())
}

/// The message of a refused value. Other failures are still errors.
fn refusal<T>(parsed: AppResult<T>) -> AppResult<Option<&'static str>> {
    match parsed {
        Ok(_) => Ok(None),
        Err(AppError::Validation(key)) => Ok(Some(key)),
        Err(error) => Err(error),
    }
}
