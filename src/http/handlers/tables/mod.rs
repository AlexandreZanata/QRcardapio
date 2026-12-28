pub mod api;
mod catalog_view;
pub mod public;
pub mod sessions;
pub mod settings;
pub mod tickets;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn;
use axum::routing::{get, post};

use crate::app::AppState;
use crate::http::middleware::security_headers::no_store;

const TABLES_API_BODY_LIMIT: usize = 32 * 1024;

pub fn router() -> Router<AppState> {
    let consumer_api = Router::new()
        .route(
            "/api/tables/v1/sessions/{session_id}",
            get(api::get_session),
        )
        .route(
            "/api/tables/v1/sessions/{session_id}/orders",
            post(api::post_order),
        )
        .route(
            "/api/tables/v1/sessions/{session_id}/waiter-calls",
            post(api::post_waiter_call),
        )
        .layer(DefaultBodyLimit::max(TABLES_API_BODY_LIMIT))
        .layer(from_fn(no_store));

    let public_pages = Router::new()
        .route("/t/{table_token}", get(public::table_page))
        .route("/t/{table_token}/join", post(public::join_submit))
        .layer(from_fn(no_store));

    let dashboard = Router::new()
        .route("/dashboard/tables", get(sessions::board_page))
        .route("/dashboard/tables/tickets", get(tickets::tickets_page))
        .route(
            "/dashboard/tables/tickets/mark-printed",
            post(tickets::mark_printed_submit),
        )
        .route(
            "/dashboard/tables/orders/{order_id}/ticket",
            get(tickets::order_ticket_page),
        )
        .route(
            "/dashboard/tables/settings",
            get(settings::settings_page).post(settings::save_settings_submit),
        )
        .route(
            "/dashboard/tables/catalog/publish",
            post(settings::publish_catalog_submit),
        )
        .route("/dashboard/tables", post(settings::create_table_submit))
        .route("/dashboard/tables/{id}", post(settings::update_table_submit))
        .route(
            "/dashboard/tables/{id}/qr/reissue",
            post(settings::reissue_qr_submit),
        )
        .route("/dashboard/tables/{id}/qr.svg", get(settings::table_qr_svg))
        .route("/dashboard/tables/{id}/qr.png", get(settings::table_qr_png))
        .route("/dashboard/tables/{id}/print", get(settings::table_qr_print))
        .route(
            "/dashboard/tables/{id}/sessions",
            post(sessions::open_session_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}",
            get(sessions::session_page),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/rotate-code",
            post(sessions::rotate_code_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/move-table",
            post(sessions::move_table_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/tabs",
            post(sessions::create_tab_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/orders",
            post(sessions::place_order_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/orders/{order_id}/transition",
            post(sessions::transition_order_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/orders/{order_id}/payments/{payment_id}/confirm",
            post(sessions::confirm_payment_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/orders/{order_id}/payments/{payment_id}/refund",
            post(sessions::refund_payment_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/transfers",
            post(sessions::transfer_item_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/splits",
            post(sessions::split_bill_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/calls/{call_id}/status",
            post(sessions::update_call_status_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/request-bill",
            post(sessions::request_bill_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/reopen-bill",
            post(sessions::reopen_bill_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/close",
            post(sessions::close_bill_submit),
        )
        .route(
            "/dashboard/tables/sessions/{session_id}/void",
            post(sessions::void_session_submit),
        )
        .layer(from_fn(no_store));

    Router::new()
        .merge(dashboard)
        .merge(public_pages)
        .merge(consumer_api)
}
