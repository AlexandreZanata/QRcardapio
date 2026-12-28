use axum::Form;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::loyalty::access::staff_access;
use crate::application::loyalty::programs::{
    self, CreateCampaignInput, CreateRewardInput, SaveProgramInput,
};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::delivery::coupon_rules::format_weekdays_label;
use crate::domain::entitlements::Operation;
use crate::domain::loyalty::growth::{
    MAX_LOYALTY_TIERS, format_multiplier_bps, format_multiplier_input,
};
use crate::domain::loyalty::{DEFAULT_DAILY_MANUAL_CAP, DEFAULT_EXPIRATION_DAYS};
use crate::domain::product::{format_price_input, parse_price_centavos};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::infrastructure::database::queries::{
    loyalty_growth, loyalty_programs, loyalty_referral_settings,
};
use crate::rendering::loyalty::{CampaignView, LoyaltyProgramTemplate, RewardView, TierView};
use crate::rendering::loyalty_card::format_coupon_label;
use crate::rendering::loyalty_referral::ReferralSettingsView;
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct ProgramForm {
    _csrf: String,
    points_per_real: i64,
    min_eligible: Option<String>,
    /// Older name, in centavos; accepted while open pages may still send it.
    min_eligible_centavos: Option<i64>,
    expiration_days: i64,
    daily_manual_cap_points: i64,
    status: String,
}

#[derive(Deserialize)]
pub struct RewardForm {
    _csrf: String,
    kind: String,
    name: String,
    #[serde(default)]
    name_en: String,
    #[serde(default)]
    name_es: String,
    cost_points: i64,
    #[serde(default)]
    coupon_valid_days: i64,
    #[serde(default)]
    coupon_discount_kind: String,
    #[serde(default)]
    coupon_discount_value: String,
}

#[derive(Deserialize)]
pub struct CampaignForm {
    _csrf: String,
    name: String,
    kind: String,
    #[serde(default)]
    multiplier: Option<String>,
    /// Older name, in basis points; accepted while open pages may still send it.
    #[serde(default)]
    multiplier_bps: Option<String>,
    #[serde(default)]
    bonus_points: Option<String>,
    starts_on: String,
    ends_on: String,
    #[serde(default)]
    has_weekdays: Option<String>,
    #[serde(default)]
    weekday_0: Option<String>,
    #[serde(default)]
    weekday_1: Option<String>,
    #[serde(default)]
    weekday_2: Option<String>,
    #[serde(default)]
    weekday_3: Option<String>,
    #[serde(default)]
    weekday_4: Option<String>,
    #[serde(default)]
    weekday_5: Option<String>,
    #[serde(default)]
    weekday_6: Option<String>,
}

#[derive(Deserialize)]
pub struct ToggleForm {
    _csrf: String,
}

pub async fn program_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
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
    if !access.configure {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let program = loyalty_programs::get_program(&state.pool, &est.id).await?;
    let growth_settings = loyalty_growth::get_settings_or_default(&state.pool, &est.id).await?;
    let referral_settings =
        loyalty_referral_settings::get_settings_or_default(&state.pool, &est.id).await?;
    let referral = build_referral_settings_view(referral_settings, locale);
    let tiers_db = loyalty_growth::list_tiers(&state.pool, &est.id).await?;
    let rewards_db = loyalty_programs::list_rewards(&state.pool, &est.id).await?;
    let campaigns_db = loyalty_programs::list_campaigns(&state.pool, &est.id).await?;
    let can_add_tier = tiers_db.len() < MAX_LOYALTY_TIERS;
    let tiers = tiers_db
        .into_iter()
        .map(|t| {
            let display_name = t.localized_name(locale).to_owned();
            let multiplier_display = format_multiplier_bps(t.multiplier_bps, locale);
            let multiplier_input = format_multiplier_input(t.multiplier_bps);
            TierView {
                id: t.id,
                name_pt: t.name_pt,
                name_en: t.name_en,
                name_es: t.name_es,
                display_name,
                min_points: t.min_points,
                multiplier_display,
                multiplier_input,
            }
        })
        .collect();
    let (jar, flash) = take_flash(jar);

    let tpl = LoyaltyProgramTemplate {
        page: PageMeta::new(locale, "loyalty.program.heading", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "loyalty",
        csrf_token: tenant.auth.csrf_token,
        can_configure: access.configure,
        rule_version: program.as_ref().map_or(0, |p| p.rule_version),
        points_per_real: program.as_ref().map_or(1, |p| p.points_per_real),
        min_eligible_input: format_price_input(
            program.as_ref().map_or(0, |p| p.min_eligible_centavos),
        ),
        expiration_days: program
            .as_ref()
            .map_or(DEFAULT_EXPIRATION_DAYS, |p| p.expiration_days),
        daily_manual_cap_points: program
            .as_ref()
            .map_or(DEFAULT_DAILY_MANUAL_CAP, |p| p.daily_manual_cap_points),
        status: program
            .as_ref()
            .map_or_else(|| "active".into(), |p| p.status.clone()),
        tier_period_days: growth_settings.tier_period_days,
        birthday_bonus_points: growth_settings.birthday_bonus_points,
        referral,
        can_add_tier,
        tiers,
        rewards: rewards_db
            .into_iter()
            .map(|r| RewardView {
                id: r.id,
                kind: r.kind,
                name: r.name,
                cost_points: r.cost_points,
                coupon_label: format_coupon_label(
                    r.coupon_value_centavos,
                    r.coupon_value_bps,
                    locale,
                ),
                coupon_valid_days: r.coupon_valid_days,
                is_active: r.is_active == 1,
            })
            .collect(),
        campaigns: campaigns_db
            .into_iter()
            .map(|c| {
                let (benefit_comma, benefit_dot) = match c.kind.as_str() {
                    "multiplier" => {
                        let comma =
                            format_price_input(c.multiplier_bps.unwrap_or(10_000) / 100) + "×";
                        let dot = comma.replace(',', ".");
                        (comma, dot)
                    }
                    _ => {
                        let points = format!("+{} pts", c.bonus_points.unwrap_or(0));
                        (points.clone(), points)
                    }
                };
                let benefit_label = match locale {
                    crate::i18n::Locale::En => benefit_dot.clone(),
                    _ => benefit_comma.clone(),
                };
                let (weekdays_pt, weekdays_en, weekdays_es) = if c.weekdays_mask == 127 {
                    (String::new(), String::new(), String::new())
                } else {
                    (
                        format_weekdays_label(c.weekdays_mask, crate::i18n::Locale::PtBr),
                        format_weekdays_label(c.weekdays_mask, crate::i18n::Locale::En),
                        format_weekdays_label(c.weekdays_mask, crate::i18n::Locale::Es),
                    )
                };
                let weekdays_label = match locale {
                    crate::i18n::Locale::PtBr => weekdays_pt.clone(),
                    crate::i18n::Locale::En => weekdays_en.clone(),
                    crate::i18n::Locale::Es => weekdays_es.clone(),
                };
                CampaignView {
                    id: c.id,
                    name: c.name,
                    kind: c.kind,
                    benefit_label,
                    benefit_comma,
                    benefit_dot,
                    weekdays_label,
                    weekdays_pt,
                    weekdays_en,
                    weekdays_es,
                    starts_on: c.starts_on,
                    ends_on: c.ends_on,
                    is_active: c.is_active == 1,
                }
            })
            .collect(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn save_program_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<ProgramForm>,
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

    let min_eligible = match (form.min_eligible.as_deref(), form.min_eligible_centavos) {
        (Some(reais), _) if reais.trim().is_empty() => Some(0),
        (Some(reais), _) => parse_price_centavos(reais).ok(),
        (None, legacy) => legacy,
    };
    let Some(min_eligible_centavos) = min_eligible else {
        return Ok(program_error(&state, jar, "loyalty.error.invalid_amount"));
    };

    match programs::save_program(
        &state.pool,
        SaveProgramInput {
            establishment_id: &tenant.establishment.id,
            points_per_real: form.points_per_real,
            min_eligible_centavos,
            expiration_days: form.expiration_days,
            daily_manual_cap_points: form.daily_manual_cap_points,
            status: &form.status,
            actor_account_id: Some(&tenant.auth.account.id),
        },
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            false,
            "loyalty.flash.program_saved",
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

pub async fn create_reward_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<RewardForm>,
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

    let valid_days = if form.coupon_valid_days <= 0 {
        30
    } else {
        form.coupon_valid_days
    };
    let (coupon_value_centavos, coupon_value_bps) = match parse_coupon_discount(
        &form.kind,
        &form.coupon_discount_kind,
        &form.coupon_discount_value,
    ) {
        Ok(pair) => pair,
        Err(AppError::Validation(key)) => {
            return Ok(with_flash_redirect(
                jar,
                "/dashboard/loyalty/program",
                true,
                key,
                state.config.cookie_secure,
            ));
        }
        Err(err) => return Err(err),
    };
    match programs::create_reward(
        &state.pool,
        CreateRewardInput {
            establishment_id: &tenant.establishment.id,
            kind: &form.kind,
            name: &form.name,
            name_en: &form.name_en,
            name_es: &form.name_es,
            cost_points: form.cost_points,
            product_id: None,
            coupon_value_centavos,
            coupon_value_bps,
            coupon_valid_days: valid_days,
        },
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            false,
            "loyalty.flash.reward_saved",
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

pub async fn toggle_reward_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(reward_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<ToggleForm>,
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
    programs::toggle_reward(&state.pool, &tenant.establishment.id, &reward_id).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/loyalty/program",
        false,
        "loyalty.flash.reward_updated",
        state.config.cookie_secure,
    ))
}

pub async fn create_campaign_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CampaignForm>,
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
    let (multiplier_bps, bonus_points) = match parse_campaign_benefit(&form) {
        Ok(pair) => pair,
        Err(key) => return Ok(program_error(&state, jar, key)),
    };
    match programs::create_campaign(
        &state.pool,
        CreateCampaignInput {
            establishment_id: &tenant.establishment.id,
            name: &form.name,
            kind: &form.kind,
            multiplier_bps,
            bonus_points,
            starts_on: &form.starts_on,
            ends_on: &form.ends_on,
            weekdays_mask: if form.has_weekdays.is_some() {
                [
                    form.weekday_0.is_some(),
                    form.weekday_1.is_some(),
                    form.weekday_2.is_some(),
                    form.weekday_3.is_some(),
                    form.weekday_4.is_some(),
                    form.weekday_5.is_some(),
                    form.weekday_6.is_some(),
                ]
                .iter()
                .enumerate()
                .fold(0i64, |acc, (i, on)| if *on { acc | (1 << i) } else { acc })
            } else {
                127
            },
        },
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            false,
            "loyalty.flash.campaign_saved",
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

pub async fn toggle_campaign_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(campaign_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<ToggleForm>,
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
    programs::toggle_campaign(&state.pool, &tenant.establishment.id, &campaign_id).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/loyalty/program",
        false,
        "loyalty.flash.campaign_updated",
        state.config.cookie_secure,
    ))
}

fn build_referral_settings_view(
    s: crate::domain::loyalty::referral::ReferralSettings,
    locale: crate::i18n::Locale,
) -> ReferralSettingsView {
    let cat = crate::i18n::Catalog::global();
    let is_enabled = s.is_enabled();
    let (summary_key, summary_args, summary_text) = if !is_enabled {
        (
            "loyalty.referral.disabled_summary",
            String::new(),
            cat.t(locale, "loyalty.referral.disabled_summary")
                .to_owned(),
        )
    } else if s.min_order_centavos > 0 {
        let min = crate::i18n::format_price(s.min_order_centavos, locale);
        let key = "loyalty.referral.enabled_summary_min";
        (
            key,
            serde_json::json!({
                "referrer": s.referrer_points,
                "referred": s.referred_points,
                "min": min,
            })
            .to_string(),
            cat.t(locale, key)
                .replace("{referrer}", &s.referrer_points.to_string())
                .replace("{referred}", &s.referred_points.to_string())
                .replace("{min}", &min),
        )
    } else {
        let key = "loyalty.referral.enabled_summary";
        (
            key,
            serde_json::json!({
                "referrer": s.referrer_points,
                "referred": s.referred_points,
            })
            .to_string(),
            cat.t(locale, key)
                .replace("{referrer}", &s.referrer_points.to_string())
                .replace("{referred}", &s.referred_points.to_string()),
        )
    };
    ReferralSettingsView {
        is_enabled,
        referrer_points: s.referrer_points,
        referred_points: s.referred_points,
        min_order_input: format_price_input(s.min_order_centavos),
        monthly_limit: s.monthly_limit,
        summary_key,
        summary_args,
        summary_text,
    }
}

fn program_error(state: &AppState, jar: CookieJar, key: &'static str) -> Response {
    with_flash_redirect(
        jar,
        "/dashboard/loyalty/program",
        true,
        key,
        state.config.cookie_secure,
    )
    .into_response()
}

/// Only the field of the chosen kind counts; without JavaScript both arrive, one may be empty.
fn parse_campaign_benefit(form: &CampaignForm) -> Result<(Option<i64>, Option<i64>), &'static str> {
    const INVALID: &str = "loyalty.error.invalid_campaign";
    let filled = |raw: &Option<String>| {
        raw.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let integer = |raw: Option<String>| {
        raw.map(|s| s.parse::<i64>())
            .transpose()
            .map_err(|_| INVALID)
    };
    if form.kind == "multiplier" {
        let bps = match filled(&form.multiplier) {
            // "1,50" reads like a price (150 hundredths); the campaign range is checked later.
            Some(typed) => parse_price_centavos(typed.trim_end_matches(['x', 'X']))
                .map_err(|_| INVALID)?
                .checked_mul(100),
            None => integer(filled(&form.multiplier_bps))?,
        };
        Ok((bps, None))
    } else {
        Ok((None, integer(filled(&form.bonus_points))?))
    }
}

fn parse_coupon_discount(
    reward_kind: &str,
    discount_kind: &str,
    raw_value: &str,
) -> AppResult<(Option<i64>, Option<i64>)> {
    if reward_kind.trim() != "coupon" || raw_value.trim().is_empty() {
        return Ok((None, None));
    }
    let parsed = parse_price_centavos(raw_value)
        .map_err(|_| AppError::Validation("loyalty.error.invalid_reward"))?;
    match discount_kind.trim() {
        "amount_centavos" if parsed > 0 => Ok((Some(parsed), None)),
        "percent_bps" if (1..=10_000).contains(&parsed) => Ok((None, Some(parsed))),
        _ => Err(AppError::Validation("loyalty.error.invalid_reward")),
    }
}
