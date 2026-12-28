//! HTTP handlers for creating, clearing, configuring, and switching QR POS operator PINs.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;

use super::actor::{PosContext, verify_csrf_half};
use super::redirect_outcome;
use crate::app::AppState;
use crate::application::pos::access::authorize_op;
use crate::application::pos::pin as pin_service;
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::dialog_error;

const COUNTER: &str = "/dashboard/pos";

#[derive(Deserialize)]
pub struct CreatePinForm {
    #[serde(default)]
    _csrf: String,
    #[serde(default)]
    pin: String,
    #[serde(default)]
    pin_confirm: Option<String>,
}

#[derive(Deserialize)]
pub struct ClearPinForm {
    #[serde(default)]
    _csrf: String,
}

#[derive(Deserialize)]
pub struct PinSettingsForm {
    #[serde(default)]
    _csrf: String,
    #[serde(default)]
    idle_minutes: String,
}

#[derive(Deserialize)]
pub struct SwitchOperatorForm {
    #[serde(default)]
    _csrf: String,
    #[serde(default)]
    operator_id: String,
    #[serde(default)]
    pin: String,
}

pub async fn create_pin_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CreatePinForm>,
) -> AppResult<Response> {
    verify_csrf_half(&tenant.auth, &form._csrf)?;
    // Authorize before rate limiting or validating the PIN so disallowed roles always get 403.
    authorize_op(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::PosSaleRegister,
    )
    .await?;
    if state
        .rate_limiters
        .pos_pin_account
        .check_key(&tenant.auth.account.id)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }
    let result = pin_service::create_pin(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.passwords,
        &tenant.auth.session_id,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        &form.pin,
        form.pin_confirm.as_deref(),
    )
    .await
    .map(|()| (COUNTER.to_owned(), "pos.flash.pin_saved"));
    redirect_outcome(&state, jar, COUNTER, result)
}

pub async fn clear_pin_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(operator_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<ClearPinForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        pin_service::clear_pin(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            &ctx.tenant.auth.account.id,
            &operator_id,
        )
        .await
    }
    .await
    .map(|()| (COUNTER.to_owned(), "pos.flash.pin_cleared"));
    redirect_outcome(&state, jar, COUNTER, result)
}

pub async fn save_pin_settings_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    jar: CookieJar,
    Form(form): Form<PinSettingsForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        authorize_op(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            Operation::PosDiscountApprove,
        )
        .await?;
        let minutes: i64 = form
            .idle_minutes
            .trim()
            .parse()
            .map_err(|_| AppError::Validation("pos.error.invalid_pin_settings"))?;
        pin_service::save_idle_minutes(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            minutes,
        )
        .await
    }
    .await
    .map(|_| (COUNTER.to_owned(), "pos.flash.pin_settings_saved"));
    redirect_outcome(&state, jar, COUNTER, result)
}

pub async fn switch_operator_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<SwitchOperatorForm>,
) -> AppResult<Response> {
    let wants_json = crate::http::responses::prefers_dialog_response(&headers);
    let outcome = async {
        verify_csrf_half(&tenant.auth, &form._csrf)?;
        authorize_op(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &tenant.establishment.id,
            tenant.role,
            Operation::PosCashRegisterClose,
        )
        .await?;
        if state
            .rate_limiters
            .pos_pin_account
            .check_key(&tenant.auth.account.id)
            .is_err()
        {
            return Err(AppError::RateLimited);
        }
        pin_service::switch_operator(
            &state.pool,
            &state.passwords,
            &tenant.auth.session_id,
            &tenant.auth.csrf_token,
            &tenant.establishment.id,
            &tenant.auth.account.id,
            form.operator_id.trim(),
            &form.pin,
            Utc::now(),
        )
        .await
    }
    .await;

    if wants_json {
        return match outcome {
            Ok(switched) => Ok((
                StatusCode::OK,
                Json(json!({
                    "operator_id": switched.operator_id,
                    "token": switched.token,
                })),
            )
                .into_response()),
            Err(err) => Ok(dialog_error(state.catalog, locale, &err)),
        };
    }

    redirect_outcome(
        &state,
        jar,
        COUNTER,
        outcome.map(|_| (COUNTER.to_owned(), "pos.flash.operator_switched")),
    )
}
