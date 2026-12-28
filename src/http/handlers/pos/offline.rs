//! JSON endpoints backing the offline counter queue: fresh context probe and discard record.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use serde::Deserialize;
use serde_json::json;

use super::actor::{PosContext, PosTerminal};
use crate::app::AppState;
use crate::application::pos::access::authorize_op;
use crate::application::pos::discarded_sales::{DiscardOutcome, DiscardSaleInput, discard_sale};
use crate::domain::entitlements::Operation;
use crate::error::AppError;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::dialog_error;
use crate::infrastructure::database::queries::pos_sessions;
use crate::rendering::analytics::format_date;

#[derive(Deserialize)]
pub struct DiscardSaleForm {
    #[serde(default)]
    _csrf: String,
    #[serde(default)]
    idempotency_key: String,
    #[serde(default)]
    operator_id: String,
    #[serde(default)]
    cash_session_id: String,
    #[serde(default)]
    total_centavos: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    sold_at: String,
}

/// Returns the current terminal token, establishment, operator, lock state, and open drawers.
/// Never refreshes `last_used_at`, so background probes never prevent idle locking.
pub async fn sales_context_json(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    terminal: PosTerminal,
) -> Response {
    let result = async {
        let est = &terminal.tenant.establishment;
        let role = terminal
            .active_actor()
            .map_or(terminal.tenant.role, |actor| actor.role);
        authorize_op(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &est.id,
            role,
            Operation::PosSaleRegister,
        )
        .await?;

        let token = terminal.token();
        let (locked, operator_id, operator_code) = match terminal.active_actor() {
            Some(actor) => (
                false,
                actor.operator_id.as_str(),
                actor.operator_code.as_str(),
            ),
            None => (true, "", ""),
        };
        let open_sessions: Vec<_> = pos_sessions::list_open(&state.pool, &est.id)
            .await?
            .into_iter()
            .map(|s| {
                let date = chrono::NaiveDate::parse_from_str(&s.business_date, "%Y-%m-%d")
                    .map_or_else(|_| s.business_date.clone(), |d| format_date(d, locale));
                json!({
                    "id": s.id,
                    "label": format!("{} — {} ({date})", s.register_name, s.opened_by_code),
                })
            })
            .collect();

        Ok::<_, AppError>(
            (
                StatusCode::OK,
                Json(json!({
                    "token": token,
                    "establishment_id": est.id,
                    "operator_id": operator_id,
                    "operator_code": operator_code,
                    "locked": locked,
                    "open_sessions": open_sessions,
                })),
            )
                .into_response(),
        )
    }
    .await;

    match result {
        Ok(res) => res,
        Err(err) => dialog_error(state.catalog, locale, &err),
    }
}

pub async fn discard_sale_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ctx: PosContext,
    Form(form): Form<DiscardSaleForm>,
) -> Response {
    let result = async {
        ctx.verify(&form._csrf)?;
        authorize_op(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            Operation::PosSaleRegister,
        )
        .await?;
        let total_centavos: i64 = form
            .total_centavos
            .trim()
            .parse()
            .map_err(|_| AppError::Validation("pos.error.invalid_amount"))?;
        let sold_at = Some(form.sold_at.trim()).filter(|s| !s.is_empty());
        discard_sale(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            DiscardSaleInput {
                establishment_id: &ctx.tenant.establishment.id,
                actor_account_id: &ctx.actor.account_id,
                actor_role: ctx.actor.role,
                idempotency_key: &form.idempotency_key,
                operator_id: form.operator_id.trim(),
                cash_session_id: form.cash_session_id.trim(),
                total_centavos,
                reason: &form.reason,
                sold_at,
            },
        )
        .await
    }
    .await;

    match result {
        Ok(DiscardOutcome::Discarded) => {
            (StatusCode::OK, Json(json!({ "outcome": "discarded" }))).into_response()
        }
        Ok(DiscardOutcome::AlreadyRegistered {
            receipt_id,
            receipt_number,
            order_number,
            total_centavos,
        }) => (
            StatusCode::OK,
            Json(json!({
                "outcome": "registered",
                "receipt_id": receipt_id,
                "receipt_number": receipt_number,
                "order_number": order_number,
                "total_centavos": total_centavos,
            })),
        )
            .into_response(),
        Err(err) => dialog_error(state.catalog, locale, &err),
    }
}
