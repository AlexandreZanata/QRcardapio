pub mod availability;
pub mod device_auth;
pub mod device_screen;
pub mod devices;
pub mod dispatch;
pub mod display;
pub mod display_view;
pub mod station_lifecycle;
pub mod stations;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::HeaderValue;
use axum::http::header::{CACHE_CONTROL, HeaderName, REFERRER_POLICY};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use axum::routing::{get, post};

use crate::app::AppState;

const KITCHEN_BODY_LIMIT: usize = 16 * 1024;

async fn kitchen_private_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex, nofollow"),
    );
    response
}

/// Paired-screen and pairing pages send `Referrer-Policy: same-origin` so browsers
/// include the real `Origin` header (never `Origin: null`) on same-origin form POSTs.
async fn kitchen_device_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    headers.insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex, nofollow"),
    );
    response
}

pub fn router() -> Router<AppState> {
    let dashboard = Router::new()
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
            "/dashboard/kitchen/stations/{id}/deactivate",
            post(station_lifecycle::deactivate_station_submit),
        )
        .route(
            "/dashboard/kitchen/stations/{id}/activate",
            post(station_lifecycle::activate_station_submit),
        )
        .route(
            "/dashboard/kitchen/stations/{id}/delete",
            post(station_lifecycle::delete_station_submit),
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
            "/dashboard/kitchen/devices",
            post(devices::create_device_submit),
        )
        .route(
            "/dashboard/kitchen/devices/{id}/rename",
            post(devices::rename_device_submit),
        )
        .route(
            "/dashboard/kitchen/devices/{id}/new-code",
            post(devices::new_code_submit),
        )
        .route(
            "/dashboard/kitchen/devices/{id}/disconnect",
            post(devices::disconnect_device_submit),
        )
        .route("/dashboard/kitchen/dispatch", get(dispatch::dispatch_page))
        .route(
            "/dashboard/kitchen/dispatch/board",
            get(dispatch::dispatch_board_partial),
        )
        .route(
            "/dashboard/kitchen/dispatch/handoff",
            post(dispatch::handoff_submit),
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
            "/dashboard/kitchen/products/{id}/availability",
            post(availability::member_availability_submit),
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
        );

    let device_routes = Router::new()
        .route(
            "/kitchen/pair",
            get(device_auth::pair_page).post(device_auth::pair_submit),
        )
        .route("/kitchen/screen", get(device_screen::screen_page))
        .route(
            "/kitchen/screen/board",
            get(device_screen::screen_board_partial),
        )
        .route(
            "/kitchen/screen/items/{id}/transition",
            post(device_screen::screen_transition_submit),
        )
        .route(
            "/kitchen/screen/alerts/{id}/acknowledge",
            post(device_screen::screen_acknowledge_submit),
        )
        .route(
            "/kitchen/screen/products/{id}/availability",
            post(device_screen::screen_availability_submit),
        )
        .route(
            "/kitchen/screen/dispatch/handoff",
            post(device_screen::screen_handoff_submit),
        );

    Router::new()
        .merge(dashboard.layer(from_fn(kitchen_private_headers)))
        .merge(device_routes.layer(from_fn(kitchen_device_headers)))
        .layer(DefaultBodyLimit::max(KITCHEN_BODY_LIMIT))
}
