//! Cash session actions: open, supply or withdrawal, count, reopen, and close.

use axum::Form;
use axum::extract::{Path, State};
use axum::response::Response;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::actor::PosContext;
use super::{check_approval_rate, redirect_outcome};
use crate::app::AppState;
use crate::application::pos::closing::{CloseSessionInput, close_session};
use crate::application::pos::movements::{RegisterMovementInput, register_movement};
use crate::application::pos::sessions::{
    OpenSessionInput, open_session, reopen_session, start_counting,
};
use crate::domain::pos::CashMovementKind;
use crate::domain::pos::amounts::{parse_amount, parse_signed_amount};
use crate::error::{AppError, AppResult};

#[derive(Deserialize)]
pub struct OpenSessionForm {
    _csrf: String,
    cash_register_id: String,
    opening_float: String,
}

#[derive(Deserialize)]
pub struct MovementForm {
    _csrf: String,
    idempotency_key: String,
    kind: String,
    amount: String,
    reason: String,
    #[serde(default)]
    approver_email: String,
    #[serde(default)]
    approver_password: String,
}

#[derive(Deserialize)]
pub struct VersionForm {
    _csrf: String,
    expected_version: i64,
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
pub struct CloseSessionForm {
    _csrf: String,
    expected_version: i64,
    counted_cash: String,
    counted_pix: String,
    counted_card: String,
    #[serde(default)]
    close_notes: String,
}

pub async fn open_session_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    jar: CookieJar,
    Form(form): Form<OpenSessionForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        let opening_float_centavos =
            parse_amount(&form.opening_float).map_err(AppError::Validation)?;
        open_session(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            OpenSessionInput {
                establishment_id: &ctx.tenant.establishment.id,
                actor_account_id: &ctx.actor.account_id,
                actor_role: ctx.actor.role,
                cash_register_id: &form.cash_register_id,
                opening_float_centavos,
            },
        )
        .await
    }
    .await
    .map(|session| {
        (
            format!("/dashboard/pos/sessions/{}", session.id),
            "pos.flash.session_opened",
        )
    });
    redirect_outcome(&state, jar, "/dashboard/pos", result)
}

pub async fn register_movement_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<MovementForm>,
) -> AppResult<Response> {
    let back = format!("/dashboard/pos/sessions/{id}");
    let result = async {
        ctx.verify(&form._csrf)?;
        if state
            .rate_limiters
            .pos_movement_est
            .check_key(&ctx.tenant.establishment.id)
            .is_err()
            || state
                .rate_limiters
                .pos_movement_account
                .check_key(&ctx.tenant.auth.account.id)
                .is_err()
        {
            return Err(AppError::RateLimited);
        }
        check_approval_rate(
            &state,
            &ctx.tenant,
            &form.approver_email,
            &form.approver_password,
        )?;
        let kind = CashMovementKind::parse(&form.kind)
            .ok_or(AppError::Validation("pos.error.invalid_movement_kind"))?;
        let amount_centavos = parse_amount(&form.amount).map_err(AppError::Validation)?;
        register_movement(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &state.passwords,
            RegisterMovementInput {
                establishment_id: &ctx.tenant.establishment.id,
                session_id: &id,
                actor_account_id: &ctx.actor.account_id,
                actor_role: ctx.actor.role,
                idempotency_key: &form.idempotency_key,
                kind,
                amount_centavos,
                reason: &form.reason,
                password_approval: ctx.actor.by_pin,
                approver_email: (!form.approver_email.trim().is_empty())
                    .then_some(form.approver_email.as_str()),
                approver_password: (!form.approver_password.is_empty())
                    .then_some(form.approver_password.as_str()),
            },
        )
        .await
    }
    .await
    .map(|_| (back.clone(), "pos.flash.movement_registered"));
    redirect_outcome(&state, jar, &back, result)
}

pub async fn start_counting_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<VersionForm>,
) -> AppResult<Response> {
    let back = format!("/dashboard/pos/sessions/{id}");
    let result = async {
        ctx.verify(&form._csrf)?;
        start_counting(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            &id,
            form.expected_version,
            &ctx.actor.account_id,
            ctx.actor.role,
        )
        .await
    }
    .await
    .map(|_| (back.clone(), "pos.flash.session_counting"));
    redirect_outcome(&state, jar, &back, result)
}

pub async fn reopen_session_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<VersionForm>,
) -> AppResult<Response> {
    let back = format!("/dashboard/pos/sessions/{id}");
    let result = async {
        ctx.verify(&form._csrf)?;
        reopen_session(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            &id,
            form.expected_version,
            &ctx.actor.account_id,
            ctx.actor.role,
            &form.reason,
        )
        .await
    }
    .await
    .map(|_| (back.clone(), "pos.flash.session_reopened"));
    redirect_outcome(&state, jar, &back, result)
}

pub async fn close_session_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CloseSessionForm>,
) -> AppResult<Response> {
    let back = format!("/dashboard/pos/sessions/{id}");
    let result = async {
        ctx.verify(&form._csrf)?;
        // A blank count is refused. It does not mean zero.
        let counted = |raw, parse: fn(&str) -> Result<i64, &'static str>| {
            parse(raw).map_err(AppError::Validation)
        };
        close_session(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            CloseSessionInput {
                establishment_id: &ctx.tenant.establishment.id,
                session_id: &id,
                expected_version: form.expected_version,
                actor_account_id: &ctx.actor.account_id,
                actor_role: ctx.actor.role,
                counted_cash_centavos: counted(&form.counted_cash, parse_amount)?,
                counted_pix_centavos: counted(&form.counted_pix, parse_signed_amount)?,
                counted_card_centavos: counted(&form.counted_card, parse_signed_amount)?,
                close_notes: &form.close_notes,
            },
        )
        .await
    }
    .await
    .map(|_| (back.clone(), "pos.flash.session_closed"));
    redirect_outcome(&state, jar, &back, result)
}
