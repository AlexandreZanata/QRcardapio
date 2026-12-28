//! JSON response branch of `POST /dashboard/pos/sales` used by the offline counter queue.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde_json::json;

use super::actor::PosContext;
use super::check_approval_rate;
use super::sale_form::SaleForm;
use super::sales::run_register_sale;
use crate::app::AppState;
use crate::application::pos::access::authorize_op;
use crate::domain::entitlements::Operation;
use crate::error::AppError;
use crate::http::responses::{dialog_error, with_flash_cookie};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::pos_sales;

pub(super) async fn register_sale_json(
    state: &AppState,
    ctx: &PosContext,
    locale: Locale,
    jar: CookieJar,
    form: &SaleForm,
) -> Response {
    let outcome = async {
        ctx.verify(form.value("_csrf"))?;
        authorize_op(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            Operation::PosSaleRegister,
        )
        .await?;
        if let Some(expected_op) = form.filled("operator_id")
            && expected_op.trim() != ctx.actor.operator_id
        {
            return Err(AppError::Conflict("pos.error.operator_changed"));
        }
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
            state,
            &ctx.tenant,
            form.value("approver_email"),
            form.value("approver_password"),
        )?;
        run_register_sale(state, ctx, locale, form).await
    }
    .await;

    match outcome {
        Ok(sale) => {
            let jar = if form.value("open_receipt") == "1" {
                let flash = if sale.low_stock_warning {
                    "pos.flash.sale_registered_low_stock"
                } else if sale.replayed {
                    "pos.flash.sale_replayed"
                } else {
                    "pos.flash.sale_registered"
                };
                with_flash_cookie(jar, false, flash, state.config.cookie_secure)
            } else {
                jar
            };
            (
                StatusCode::OK,
                jar,
                Json(json!({
                    "outcome": "registered",
                    "receipt_id": sale.receipt_id,
                    "receipt_number": sale.receipt_number,
                    "order_number": sale.order_number,
                    "total_centavos": sale.total_centavos,
                    "change_centavos": sale.total_change_centavos,
                    "low_stock": sale.low_stock_warning,
                    "replayed": sale.replayed,
                })),
            )
                .into_response()
        }
        Err(AppError::Conflict(key @ "pos.error.idempotency_mismatch")) => {
            let receipt_id = pos_sales::receipt_id_for_idempotency(
                &state.pool,
                &ctx.tenant.establishment.id,
                form.value("idempotency_key").trim(),
            )
            .await
            .ok()
            .flatten();
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "key": key,
                    "message": state.catalog.t(locale, key),
                    "receipt_id": receipt_id,
                })),
            )
                .into_response()
        }
        Err(err) => dialog_error(state.catalog, locale, &err),
    }
}
