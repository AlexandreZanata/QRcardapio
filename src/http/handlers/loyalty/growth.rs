use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;

use super::card::{CardLangQuery, enforce_card_same_origin, render_card};
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::loyalty::growth as growth_app;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::domain::loyalty::growth::parse_multiplier_bps;
use crate::domain::loyalty::is_valid_card_token;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{ClientIp, TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;

#[derive(Deserialize)]
pub struct GrowthSettingsForm {
    _csrf: String,
    #[serde(default)]
    tier_period_days: String,
    #[serde(default)]
    birthday_bonus_points: String,
}

#[derive(Deserialize)]
pub struct TierForm {
    _csrf: String,
    #[serde(default)]
    name_pt: String,
    #[serde(default)]
    name_en: String,
    #[serde(default)]
    name_es: String,
    #[serde(default)]
    min_points: String,
    #[serde(default)]
    multiplier: String,
}

#[derive(Deserialize)]
pub struct DeleteTierForm {
    _csrf: String,
}

#[derive(Deserialize)]
pub struct StaffBirthdayForm {
    _csrf: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    birth_day: String,
    #[serde(default)]
    birth_month: String,
    #[serde(default)]
    consent: String,
}

#[derive(Deserialize)]
pub struct CardBirthdayForm {
    #[serde(default)]
    action: String,
    #[serde(default)]
    birth_day: String,
    #[serde(default)]
    birth_month: String,
    #[serde(default)]
    consent: String,
}

pub async fn save_growth_settings_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<GrowthSettingsForm>,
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

    let Ok(tier_period_days) = form.tier_period_days.trim().parse::<i64>() else {
        return Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            true,
            "loyalty.error.invalid_tier",
            state.config.cookie_secure,
        ));
    };
    let Ok(birthday_bonus_points) = form.birthday_bonus_points.trim().parse::<i64>() else {
        return Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            true,
            "loyalty.error.invalid_birthday",
            state.config.cookie_secure,
        ));
    };
    match growth_app::save_growth_settings(
        &state.pool,
        &tenant.establishment.id,
        tier_period_days,
        birthday_bonus_points,
    )
    .await
    {
        Ok(()) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            false,
            "loyalty.flash.growth_saved",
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

pub async fn create_tier_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<TierForm>,
) -> AppResult<Response> {
    save_tier_inner(&state, &tenant, jar, None, form).await
}

pub async fn update_tier_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(tier_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<TierForm>,
) -> AppResult<Response> {
    save_tier_inner(&state, &tenant, jar, Some(&tier_id), form).await
}

async fn save_tier_inner(
    state: &AppState,
    tenant: &TenantContext,
    jar: CookieJar,
    tier_id: Option<&str>,
    form: TierForm,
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

    let bps = match parse_multiplier_bps(&form.multiplier) {
        Ok(v) => v,
        Err(key) => {
            return Ok(with_flash_redirect(
                jar,
                "/dashboard/loyalty/program",
                true,
                key,
                state.config.cookie_secure,
            ));
        }
    };

    let Ok(min_points) = form.min_points.trim().parse::<i64>() else {
        return Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            true,
            "loyalty.error.invalid_tier",
            state.config.cookie_secure,
        ));
    };
    match growth_app::save_tier(
        &state.pool,
        growth_app::SaveTierInput {
            establishment_id: &tenant.establishment.id,
            tier_id,
            name_pt: &form.name_pt,
            name_en: &form.name_en,
            name_es: &form.name_es,
            min_points,
            multiplier_bps: bps,
        },
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            false,
            "loyalty.flash.tier_saved",
            state.config.cookie_secure,
        )),
        Err(AppError::Validation(key)) | Err(AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty/program",
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn delete_tier_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(tier_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<DeleteTierForm>,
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

    growth_app::delete_tier(&state.pool, &tenant.establishment.id, &tier_id).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/loyalty/program",
        false,
        "loyalty.flash.tier_deleted",
        state.config.cookie_secure,
    ))
}

pub async fn wallet_birthday_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(wallet_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<StaffBirthdayForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let today = billing_now().date_naive();
    let is_remove = form.action.trim() == "remove";
    if is_remove {
        let credit = authorize_with_catalog(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &tenant.establishment.id,
            tenant.role,
            Operation::LoyaltyPointsCredit,
            today,
        )
        .await?;
        if credit.is_err() {
            authorize_with_catalog(
                &state.pool,
                &state.commercial_catalog,
                state.billing.enforcement(),
                &tenant.establishment.id,
                tenant.role,
                Operation::LoyaltyPointsReverse,
                today,
            )
            .await?
            .map_err(|d| d.into_error())?;
        }
    } else {
        authorize_with_catalog(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &tenant.establishment.id,
            tenant.role,
            Operation::LoyaltyPointsCredit,
            today,
        )
        .await?
        .map_err(|d| d.into_error())?;
    }

    let back = format!("/dashboard/loyalty/wallets/{wallet_id}");
    let res = if is_remove {
        growth_app::delete_birthday_by_staff(&state.pool, &tenant.establishment.id, &wallet_id)
            .await
            .map(|()| "loyalty.flash.birthday_removed")
    } else {
        let (Ok(day), Ok(month)) = (
            form.birth_day.trim().parse::<i64>(),
            form.birth_month.trim().parse::<i64>(),
        ) else {
            return Ok(with_flash_redirect(
                jar,
                &back,
                true,
                "loyalty.error.invalid_birthday",
                state.config.cookie_secure,
            ));
        };
        let consent = matches!(form.consent.as_str(), "on" | "1" | "true" | "yes");
        growth_app::save_birthday_by_staff(
            &state.pool,
            &tenant.establishment.id,
            &wallet_id,
            day,
            month,
            consent,
            &tenant.auth.account.id,
            Utc::now(),
        )
        .await
        .map(|()| "loyalty.flash.birthday_saved")
    };
    match res {
        Ok(flash_key) => Ok(with_flash_redirect(
            jar,
            &back,
            false,
            flash_key,
            state.config.cookie_secure,
        )),
        Err(AppError::Validation(key)) | Err(AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            &back,
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn card_birthday_get_redirect(
    Path(token): Path<String>,
    Query(query): Query<CardLangQuery>,
) -> AppResult<Response> {
    if !is_valid_card_token(&token) {
        return Err(AppError::NotFound("loyalty_card.error.not_found"));
    }
    let target = match query.lang.as_deref() {
        Some(lang @ ("pt-BR" | "en" | "es")) => format!("/f/{token}?lang={lang}"),
        _ => format!("/f/{token}"),
    };
    Ok(Redirect::to(&target).into_response())
}

pub async fn card_birthday_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
    Query(query): Query<CardLangQuery>,
    headers: HeaderMap,
    Form(form): Form<CardBirthdayForm>,
) -> AppResult<Response> {
    if state
        .rate_limiters
        .loyalty_card_redeem_ip
        .check_key(&ip)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }
    enforce_card_same_origin(&headers, &state.config.public_base_url)?;
    let res = if form.action.trim() == "remove" {
        growth_app::delete_birthday_by_card(&state.pool, &token)
            .await
            .map(|()| "birthday_removed")
    } else {
        let (Ok(day), Ok(month)) = (
            form.birth_day.trim().parse::<i64>(),
            form.birth_month.trim().parse::<i64>(),
        ) else {
            return render_card(
                &state,
                locale,
                &token,
                Some("loyalty.error.invalid_birthday"),
                true,
                None,
                StatusCode::BAD_REQUEST,
            )
            .await;
        };
        let consent = matches!(form.consent.as_str(), "1" | "on" | "true" | "yes");
        growth_app::save_birthday_by_card(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &token,
            day,
            month,
            consent,
            Utc::now(),
        )
        .await
        .map(|()| "birthday_saved")
    };
    match res {
        Ok(notice) => {
            let target = match query.lang.as_deref() {
                Some(lang @ ("pt-BR" | "en" | "es")) => {
                    format!("/f/{token}?lang={lang}&notice={notice}")
                }
                _ => format!("/f/{token}?notice={notice}"),
            };
            Ok(Redirect::to(&target).into_response())
        }
        Err(AppError::NotFound(_)) => Err(AppError::NotFound("loyalty_card.error.not_found")),
        Err(err @ AppError::Validation(_))
        | Err(err @ AppError::Conflict(_))
        | Err(err @ AppError::Forbidden(_)) => {
            render_card(
                &state,
                locale,
                &token,
                Some(err.i18n_key()),
                true,
                None,
                err.status_code(),
            )
            .await
        }
        Err(err) => Err(err),
    }
}
