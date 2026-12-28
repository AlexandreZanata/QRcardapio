//! QR POS setup handlers: settings, operators, and cash registers.

use axum::Form;
use axum::extract::{Path, State};
use axum::response::Response;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::actor::PosContext;
use super::redirect_outcome;
use crate::app::AppState;
use crate::application::pos::setup;
use crate::domain::pos::amounts::{parse_amount, parse_percent};
use crate::error::{AppError, AppResult};

#[derive(Deserialize)]
pub struct SettingsForm {
    _csrf: String,
    /// Percentage, like `10` or `12,5`.
    discount_threshold: String,
    /// Reais, like `200,00`.
    withdrawal_threshold: String,
    default_printer_width: String,
}

#[derive(Deserialize)]
pub struct OperatorForm {
    _csrf: String,
    account_id: String,
    display_code: String,
}

#[derive(Deserialize)]
pub struct RegisterForm {
    _csrf: String,
    name: String,
}

#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
}

pub async fn save_settings_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    jar: CookieJar,
    Form(form): Form<SettingsForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        let discount_threshold_bps = parse_percent(&form.discount_threshold)
            .ok_or(AppError::Validation("pos.error.invalid_threshold"))?;
        let withdrawal_threshold_centavos =
            parse_amount(&form.withdrawal_threshold).map_err(AppError::Validation)?;
        setup::save_settings(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            discount_threshold_bps,
            withdrawal_threshold_centavos,
            &form.default_printer_width,
        )
        .await
    }
    .await
    .map(|_| ("/dashboard/pos".to_owned(), "pos.flash.settings_saved"));
    redirect_outcome(&state, jar, "/dashboard/pos", result)
}

pub async fn upsert_operator_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    jar: CookieJar,
    Form(form): Form<OperatorForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        setup::upsert_operator(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            &form.account_id,
            &form.display_code,
        )
        .await
    }
    .await
    .map(|_| ("/dashboard/pos".to_owned(), "pos.flash.operator_saved"));
    redirect_outcome(&state, jar, "/dashboard/pos", result)
}

pub async fn toggle_operator_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        setup::toggle_operator(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            &id,
        )
        .await
    }
    .await
    .map(|_| ("/dashboard/pos".to_owned(), "pos.flash.operator_saved"));
    redirect_outcome(&state, jar, "/dashboard/pos", result)
}

pub async fn create_register_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    jar: CookieJar,
    Form(form): Form<RegisterForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        setup::create_register(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            &form.name,
        )
        .await
    }
    .await
    .map(|_| ("/dashboard/pos".to_owned(), "pos.flash.register_created"));
    redirect_outcome(&state, jar, "/dashboard/pos", result)
}

pub async fn toggle_register_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        setup::toggle_register(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            &id,
        )
        .await
    }
    .await
    .map(|_| ("/dashboard/pos".to_owned(), "pos.flash.register_updated"));
    redirect_outcome(&state, jar, "/dashboard/pos", result)
}
