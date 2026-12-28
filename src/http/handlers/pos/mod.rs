//! HTTP router and shared helpers for QR POS (Phase 10).

mod actor;
mod catalog_options;
pub mod counter;
mod offline;
pub mod pin;
pub mod receipts;
mod sale_form;
pub mod sales;
mod sales_json;
pub mod session_views;
pub mod sessions;
pub mod setup;
pub mod stock;

use axum::Router;
use axum::middleware::from_fn;
use axum::response::Response;
use axum::routing::{get, post};
use axum_extra::extract::CookieJar;

use crate::app::AppState;
use crate::domain::entitlements::MemberRole;
use crate::domain::pos::PrinterWidth;
use crate::domain::product::format_price_input;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::security_headers::no_store;
use crate::http::responses::with_flash_redirect;
use crate::infrastructure::database::queries::pos_sales::PosSaleRow;
use crate::rendering::pos::PosSaleRowView;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/dashboard/pos", get(counter::counter_page))
        .route("/dashboard/pos/pin", post(pin::create_pin_submit))
        .route(
            "/dashboard/pos/pin/settings",
            post(pin::save_pin_settings_submit),
        )
        .route(
            "/dashboard/pos/operator/switch",
            post(pin::switch_operator_submit),
        )
        .route("/dashboard/pos/settings", post(setup::save_settings_submit))
        .route(
            "/dashboard/pos/operators",
            post(setup::upsert_operator_submit),
        )
        .route(
            "/dashboard/pos/operators/{id}/toggle",
            post(setup::toggle_operator_submit),
        )
        .route(
            "/dashboard/pos/operators/{id}/pin/clear",
            post(pin::clear_pin_submit),
        )
        .route(
            "/dashboard/pos/registers",
            post(setup::create_register_submit),
        )
        .route(
            "/dashboard/pos/registers/{id}/toggle",
            post(setup::toggle_register_submit),
        )
        .route(
            "/dashboard/pos/sessions",
            post(sessions::open_session_submit),
        )
        .route(
            "/dashboard/pos/sessions/{id}",
            get(session_views::session_page),
        )
        .route(
            "/dashboard/pos/sessions/{id}/movements",
            post(sessions::register_movement_submit),
        )
        .route(
            "/dashboard/pos/sessions/{id}/count",
            post(sessions::start_counting_submit),
        )
        .route(
            "/dashboard/pos/sessions/{id}/reopen",
            post(sessions::reopen_session_submit),
        )
        .route(
            "/dashboard/pos/sessions/{id}/close",
            post(sessions::close_session_submit),
        )
        .route(
            "/dashboard/pos/sessions/{id}/report",
            get(session_views::report_page),
        )
        .route("/dashboard/pos/sales", post(sales::register_sale_submit))
        .route(
            "/dashboard/pos/sales/context",
            get(offline::sales_context_json),
        )
        .route(
            "/dashboard/pos/sales/discard",
            post(offline::discard_sale_submit),
        )
        .route(
            "/dashboard/pos/sales/{id}/advance",
            post(sales::advance_sale_submit),
        )
        .route(
            "/dashboard/pos/sales/{id}/cancel",
            post(sales::cancel_sale_submit),
        )
        .route(
            "/dashboard/pos/sales/{id}/refund",
            post(sales::refund_sale_submit),
        )
        .route(
            "/dashboard/pos/sales/{id}/ticket",
            get(receipts::ticket_page),
        )
        .route("/dashboard/pos/receipts/{id}", get(receipts::receipt_page))
        .route(
            "/dashboard/pos/receipts/{id}/reprint",
            post(receipts::reprint_submit),
        )
        .route(
            "/dashboard/pos/stock",
            get(stock::stock_page).post(stock::create_item_submit),
        )
        .route(
            "/dashboard/pos/stock/{id}/movements",
            post(stock::record_movement_submit),
        )
        .route("/dashboard/pos/export", get(receipts::export_json))
        .layer(from_fn(no_store))
}

pub(super) fn resolve_width(requested: Option<&str>, default_width: &str) -> String {
    requested
        .and_then(PrinterWidth::parse)
        .or_else(|| PrinterWidth::parse(default_width))
        .unwrap_or(PrinterWidth::Mm80)
        .as_str()
        .to_owned()
}

/// Post/redirect/get for `(target, flash key)`. What the operator can correct returns to
/// `back` as a message. Denials, missing records and failures keep their HTTP status.
pub(super) fn redirect_outcome(
    state: &AppState,
    jar: CookieJar,
    back: &str,
    result: AppResult<(String, &'static str)>,
) -> AppResult<Response> {
    let (target, is_error, key) = match result {
        Ok((target, key)) => (target, false, key),
        Err(AppError::Validation(key) | AppError::Conflict(key)) => (back.to_owned(), true, key),
        Err(AppError::Forbidden(key)) if key.starts_with("pos.error.") => {
            (back.to_owned(), true, key)
        }
        Err(error) => return Err(error),
    };
    Ok(with_flash_redirect(
        jar,
        &target,
        is_error,
        key,
        state.config.cookie_secure,
    ))
}

/// Limits approval attempts per signed-in member, as the login page does per address. An
/// e-mail alone counts, because an approver without a password has an answer of their own.
pub(super) fn check_approval_rate(
    state: &AppState,
    tenant: &TenantContext,
    email: &str,
    password: &str,
) -> AppResult<()> {
    if (!email.trim().is_empty() || !password.is_empty())
        && state
            .rate_limiters
            .pos_approval_account
            .check_key(&tenant.auth.account.id)
            .is_err()
    {
        return Err(AppError::RateLimited);
    }
    Ok(())
}

pub(super) fn map_sale_view(
    row: PosSaleRow,
    role: MemberRole,
    offline_sold_clock: String,
) -> PosSaleRowView {
    let remaining = (row.total_centavos - row.refunded_centavos).max(0);
    let can_advance = matches!(row.order_state.as_str(), "placed" | "accepted" | "ready");
    let is_mgr = matches!(role, MemberRole::Owner | MemberRole::Manager);
    let can_cancel =
        is_mgr && matches!(row.order_state.as_str(), "accepted" | "preparing" | "ready");
    let can_refund = is_mgr && row.order_state == "completed" && remaining > 0;
    PosSaleRowView {
        order_id: row.order_id,
        order_number: row.order_number,
        order_state_key: format!("pos.order_state.{}", row.order_state),
        order_version: row.order_version,
        operator_code: row.operator_code,
        total_centavos: row.total_centavos,
        remaining_refundable: format_price_input(remaining),
        payment_version: row.payment_version.unwrap_or_default(),
        can_advance,
        can_cancel,
        can_refund,
        sale_receipt_id: row.sale_receipt_id.unwrap_or_default(),
        sale_receipt_number: row.sale_receipt_number.unwrap_or(0),
        cancel_receipt_id: row.cancel_receipt_id.unwrap_or_default(),
        offline_sold_clock,
    }
}
