use axum::Form;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::loyalty::access::staff_access;
use crate::application::loyalty::referral as referral_app;
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::domain::loyalty::DEFAULT_TIMEZONE;
use crate::domain::loyalty::referral::ReferralState;
use crate::domain::product::parse_price_centavos;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;
use crate::infrastructure::database::queries::{
    analytics_aggregates, loyalty_programs, loyalty_referral_lists,
};
use crate::rendering::loyalty_card::format_card_timestamp;
use crate::rendering::loyalty_referral::{LoyaltyReferralsTemplate, ReferralListItemView};
use crate::rendering::{PageMeta, render_html};

const PAGE_SIZE: i64 = 50;

#[derive(Deserialize)]
pub struct ReferralSettingsForm {
    _csrf: String,
    #[serde(default)]
    referrer_points: String,
    #[serde(default)]
    referred_points: String,
    #[serde(default)]
    min_order: String,
    #[serde(default)]
    monthly_limit: String,
}

#[derive(Deserialize)]
pub struct ReferralsQuery {
    #[serde(default)]
    page: Option<i64>,
}

pub async fn save_referral_settings_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<ReferralSettingsForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::LoyaltyRewardConfigure,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;

    let (Ok(referrer_points), Ok(referred_points), Ok(monthly_limit)) = (
        form.referrer_points.trim().parse::<i64>(),
        form.referred_points.trim().parse::<i64>(),
        form.monthly_limit.trim().parse::<i64>(),
    ) else {
        return Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            true,
            "loyalty.error.invalid_referral",
            state.config.cookie_secure,
        ));
    };
    let min_order_centavos = if form.min_order.trim().is_empty() {
        0
    } else {
        match parse_price_centavos(&form.min_order) {
            Ok(v) => v,
            Err(_) => {
                return Ok(with_flash_redirect(
                    jar,
                    "/dashboard/loyalty/program",
                    true,
                    "loyalty.error.invalid_referral",
                    state.config.cookie_secure,
                ));
            }
        }
    };

    match referral_app::save_settings(
        &state.pool,
        &tenant.establishment.id,
        referrer_points,
        referred_points,
        min_order_centavos,
        monthly_limit,
    )
    .await
    {
        Ok(()) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            false,
            "loyalty.flash.referral_saved",
            state.config.cookie_secure,
        )),
        Err(AppError::Validation(key)) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn referrals_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<ReferralsQuery>,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
    )
    .await?;
    // Reading stays allowed after expiry via `loyalty.points.reverse` (owner and manager).
    if !(access.configure || access.reverse) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }

    let page = query.page.unwrap_or(1).clamp(1, 10_000);
    let offset = (page - 1) * PAGE_SIZE;
    let mut rows =
        loyalty_referral_lists::list_for_dashboard(&state.pool, &est.id, PAGE_SIZE + 1, offset)
            .await?;
    let totals = loyalty_referral_lists::totals(&state.pool, &est.id).await?;
    let next_page = (rows.len() > PAGE_SIZE as usize).then_some(page + 1);
    rows.truncate(PAGE_SIZE as usize);

    let program_tz = loyalty_programs::get_program(&state.pool, &est.id)
        .await?
        .map_or_else(|| DEFAULT_TIMEZONE.to_owned(), |p| p.timezone);
    let tz = analytics_aggregates::time_zone(&state.pool, &est.id)
        .await?
        .unwrap_or(program_tz);

    let items = rows
        .into_iter()
        .map(|r| {
            let state_key = ReferralState::parse(&r.state)
                .unwrap_or(ReferralState::Cancelled)
                .i18n_key();
            ReferralListItemView {
                created_display: format_card_timestamp(&r.created_at, &tz, locale),
                referrer_name: r.referrer_name.filter(|s| !s.trim().is_empty()),
                referred_name: r.referred_name.filter(|s| !s.trim().is_empty()),
                state_key,
                referrer_points: r.referrer_points,
                referred_points: r.referred_points,
            }
        })
        .collect();

    let tpl = LoyaltyReferralsTemplate {
        page: PageMeta::new(locale, "loyalty.referral.list_heading", None)
            .with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "loyalty",
        csrf_token: tenant.auth.csrf_token,
        can_configure: access.configure,
        items,
        totals_text: state
            .catalog
            .t(locale, "loyalty.referral.totals")
            .replace("{pending}", &totals.pending.to_string())
            .replace("{rewarded}", &totals.rewarded.to_string())
            .replace("{closed}", &totals.closed.to_string()),
        totals_args: serde_json::json!({
            "pending": totals.pending,
            "rewarded": totals.rewarded,
            "closed": totals.closed,
        })
        .to_string(),
        previous_page: (page > 1).then_some(page - 1),
        next_page,
    };
    Ok(render_html(&tpl, StatusCode::OK)?.into_response())
}
