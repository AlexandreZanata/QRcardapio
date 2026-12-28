//! Counter sale actions: register, advance, cancel, and refund.

use axum::Form;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::actor::PosContext;
use super::sale_form::SaleForm;
use super::sales_json::register_sale_json;
use super::{check_approval_rate, redirect_outcome};
use crate::app::AppState;
use crate::application::pos::sale_cancellation::{CancelSaleInput, cancel_sale};
use crate::application::pos::sale_progress::advance_sale;
use crate::application::pos::sale_refunds::{RefundSaleInput, refund_sale};
use crate::application::pos::sales::{self, RegisterSaleInput, RegisterSaleResult};
use crate::domain::commerce::order::CancelReason;
use crate::domain::commerce::order_payment::RefundReason;
use crate::domain::pos::amounts::parse_amount;
use crate::domain::pos::tenders::TenderMethod;
use crate::error::{AppError, AppResult};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::prefers_dialog_response;
use crate::i18n::Locale;

const COUNTER: &str = "/dashboard/pos";

#[derive(Deserialize)]
pub struct AdvanceSaleForm {
    _csrf: String,
    expected_version: i64,
    #[serde(default)]
    return_to: String,
}

#[derive(Deserialize)]
pub struct CancelSaleForm {
    _csrf: String,
    #[serde(default)]
    cash_session_id: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    return_to: String,
}

#[derive(Deserialize)]
pub struct RefundSaleForm {
    _csrf: String,
    method: String,
    amount: String,
    expected_payment_version: i64,
    #[serde(default)]
    cash_session_id: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    return_to: String,
}

pub async fn register_sale_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ctx: PosContext,
    headers: HeaderMap,
    jar: CookieJar,
    Form(fields): Form<Vec<(String, String)>>,
) -> AppResult<Response> {
    let form = SaleForm::new(fields);
    if prefers_dialog_response(&headers) {
        return Ok(register_sale_json(&state, &ctx, locale, jar, &form).await);
    }
    let result = async {
        ctx.verify(form.value("_csrf"))?;
        let limits = &state.rate_limiters;
        if limits
            .pos_sale_est
            .check_key(&ctx.tenant.establishment.id)
            .is_err()
            || limits
                .pos_sale_account
                .check_key(&ctx.tenant.auth.account.id)
                .is_err()
        {
            return Err(AppError::RateLimited);
        }
        check_approval_rate(
            &state,
            &ctx.tenant,
            form.value("approver_email"),
            form.value("approver_password"),
        )?;
        run_register_sale(&state, &ctx, locale, &form).await
    }
    .await
    .map(|sale| {
        let flash = if sale.low_stock_warning {
            "pos.flash.sale_registered_low_stock"
        } else if sale.replayed {
            "pos.flash.sale_replayed"
        } else {
            "pos.flash.sale_registered"
        };
        (
            format!("/dashboard/pos/receipts/{}", sale.receipt_id),
            flash,
        )
    });
    redirect_outcome(&state, jar, COUNTER, result)
}

pub(super) async fn run_register_sale(
    state: &AppState,
    ctx: &PosContext,
    locale: Locale,
    form: &SaleForm,
) -> AppResult<RegisterSaleResult> {
    sales::register_sale(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.passwords,
        RegisterSaleInput {
            establishment_id: &ctx.tenant.establishment.id,
            establishment_name: &ctx.tenant.establishment.name,
            cash_session_id: form.value("cash_session_id"),
            actor_account_id: &ctx.actor.account_id,
            actor_role: ctx.actor.role,
            locale,
            idempotency_key: form.value("idempotency_key"),
            lines: form.lines()?,
            order_discount: form.order_discount()?,
            discount_reason: form.value("discount_reason"),
            approver_email: form.filled("approver_email"),
            approver_password: form.filled("approver_password"),
            tenders: form.tenders()?,
            password_approval: ctx.actor.by_pin,
            offline_sold_at: form.filled("sold_at"),
            complete_now: form.complete_now(),
        },
    )
    .await
}

pub async fn advance_sale_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(order_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<AdvanceSaleForm>,
) -> AppResult<Response> {
    let back = safe_return(&form.return_to);
    let result = async {
        ctx.verify(&form._csrf)?;
        advance_sale(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            &order_id,
            form.expected_version,
            &ctx.actor.account_id,
            ctx.actor.role,
        )
        .await
    }
    .await
    .map(|_| (back.to_owned(), "pos.flash.sale_advanced"));
    redirect_outcome(&state, jar, back, result)
}

pub async fn cancel_sale_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ctx: PosContext,
    Path(order_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CancelSaleForm>,
) -> AppResult<Response> {
    let reason = match form.reason.trim() {
        "item_unavailable" => CancelReason::ItemUnavailable,
        "payment_issue" => CancelReason::PaymentIssue,
        _ => CancelReason::Other,
    };
    let result = async {
        ctx.verify(&form._csrf)?;
        cancel_sale(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            CancelSaleInput {
                establishment_id: &ctx.tenant.establishment.id,
                order_id: &order_id,
                actor_account_id: &ctx.actor.account_id,
                actor_role: ctx.actor.role,
                locale,
                reason,
                cash_session_id: chosen_session(&form.cash_session_id),
            },
        )
        .await
    }
    .await
    .map(|receipt_id| {
        (
            format!("/dashboard/pos/receipts/{receipt_id}"),
            "pos.flash.sale_cancelled",
        )
    });
    redirect_outcome(&state, jar, safe_return(&form.return_to), result)
}

pub async fn refund_sale_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(order_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<RefundSaleForm>,
) -> AppResult<Response> {
    let back = safe_return(&form.return_to);
    let result = async {
        ctx.verify(&form._csrf)?;
        let method = TenderMethod::parse(&form.method)
            .ok_or(AppError::Validation("pos.error.tender_mismatch"))?;
        let reason = match form.reason.trim() {
            "payment_error" => RefundReason::PaymentError,
            "customer_request" => RefundReason::CustomerRequest,
            _ => RefundReason::Other,
        };
        let amount_centavos = parse_amount(&form.amount).map_err(AppError::Validation)?;
        refund_sale(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            RefundSaleInput {
                establishment_id: &ctx.tenant.establishment.id,
                order_id: &order_id,
                actor_account_id: &ctx.actor.account_id,
                actor_role: ctx.actor.role,
                method,
                amount_centavos,
                reason,
                expected_payment_version: form.expected_payment_version,
                cash_session_id: chosen_session(&form.cash_session_id),
            },
        )
        .await
    }
    .await
    .map(|_| (back.to_owned(), "pos.flash.sale_refunded"));
    redirect_outcome(&state, jar, back, result)
}

fn chosen_session(raw: &str) -> Option<&str> {
    Some(raw.trim()).filter(|id| !id.is_empty())
}

fn safe_return(raw: &str) -> &str {
    Some(raw.trim())
        .filter(|path| path.starts_with(COUNTER))
        .unwrap_or(COUNTER)
}
