pub mod display;
pub mod stations;

use axum::Router;
use axum::middleware::from_fn;
use axum::routing::{get, post};

use crate::app::AppState;
use crate::http::middleware::security_headers::no_store;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/dashboard/kitchen", get(display::board_page))
        .route("/dashboard/kitchen/settings", get(stations::settings_page))
        .route(
            "/dashboard/kitchen/sectors",
            post(stations::create_sector_submit),
        )
        .route(
            "/dashboard/kitchen/sectors/{id}/delete",
            post(stations::delete_sector_submit),
        )
        .route(
            "/dashboard/kitchen/stations",
            post(stations::create_station_submit),
        )
        .route(
            "/dashboard/kitchen/stations/{id}/default",
            post(stations::set_default_station_submit),
        )
        .route(
            "/dashboard/kitchen/routing",
            post(stations::create_routing_submit),
        )
        .route(
            "/dashboard/kitchen/routing/{id}/delete",
            post(stations::delete_routing_submit),
        )
        .route(
            "/dashboard/kitchen/staff",
            post(stations::assign_staff_submit),
        )
        .route(
            "/dashboard/kitchen/staff/{account_id}/remove",
            post(stations::remove_staff_submit),
        )
        .route(
            "/dashboard/kitchen/display/{station_id}",
            get(display::display_page),
        )
        .route(
            "/dashboard/kitchen/display/{station_id}/board",
            get(display::display_board_partial),
        )
        .route(
            "/dashboard/kitchen/tickets",
            post(display::create_ticket_submit),
        )
        .route(
            "/dashboard/kitchen/items/{id}/transition",
            post(display::transition_item_submit),
        )
        .route(
            "/dashboard/kitchen/alerts/{id}/acknowledge",
            post(display::acknowledge_alert_submit),
        )
        .layer(from_fn(no_store))
}
