use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use axum_extra::extract::CookieJar;
use chrono::Utc;

use super::report::{parse_period, parse_source};
use super::{authorize, check_rate};
use crate::app::AppState;
use crate::application::analytics::goals;
use crate::domain::analytics::goals::{GoalMetric, GoalMonth, parse_goal_target};
use crate::domain::analytics::period::Compare;
use crate::domain::entitlements::Operation;
use crate::error::AppResult;
use crate::http::handlers::billing_changes::{first_value, parse_form_pairs};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::responses::with_flash_redirect;

pub async fn save_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    let csrf = first_value(&pairs, "_csrf").unwrap_or_default();
    verify_csrf(&tenant.auth, &csrf)?;
    // Authorize before validating form values so unauthorized roles always get 403.
    authorize(&state, &tenant, Operation::AnalyticsReportAdvanced).await?;
    check_rate(&state, &tenant)?;

    let month = GoalMonth::parse(first_value(&pairs, "month").as_deref().unwrap_or(""))?;
    let net_sales_raw = first_value(&pairs, "net_sales").unwrap_or_default();
    let orders_raw = first_value(&pairs, "orders").unwrap_or_default();
    let net_sales = parse_goal_target(GoalMetric::NetSales, &net_sales_raw)?;
    let orders = parse_goal_target(GoalMetric::Orders, &orders_raw)?;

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

    let from = first_value(&pairs, "from").unwrap_or_default();
    let to = first_value(&pairs, "to").unwrap_or_default();
    let source = first_value(&pairs, "source").unwrap_or_default();
    let compare = first_value(&pairs, "compare").unwrap_or_default();
    let back = match (parse_period(&from, &to), parse_source(&source)) {
        (Ok(period), Ok(source)) => {
            let cmp = Compare::parse(&compare).unwrap_or_default();
            format!(
                "/dashboard/analytics?from={}&to={}&compare={}&source={}#analytics-goals",
                period.from,
                period.to,
                cmp.as_str(),
                source.as_str()
            )
        }
        _ => String::from("/dashboard/analytics#analytics-goals"),
    };

    Ok(with_flash_redirect(
        jar,
        &back,
        false,
        "analytics.flash.goals_saved",
        state.config.cookie_secure,
    ))
}
