pub mod board;
pub mod courier;
pub mod form_amounts;
pub mod offers;
pub mod payouts;
pub mod trips;
mod view_helpers;

use axum::Router;
use axum::middleware::from_fn;
use axum::routing::{get, post};

use crate::app::AppState;
use crate::http::middleware::security_headers::no_store;

pub fn router() -> Router<AppState> {
    let dashboard = Router::new()
        .route("/dashboard/fleet", get(board::board_page))
        .route(
            "/dashboard/fleet/deliveries",
            post(board::register_delivery_submit),
        )
        .route(
            "/dashboard/fleet/deliveries/{id}/transition",
            post(board::transition_delivery_submit),
        )
        .route("/dashboard/fleet/trips", post(trips::create_trip_submit))
        .route(
            "/dashboard/fleet/trips/{id}/stops",
            post(trips::dashboard_reorder_stops_submit),
        )
        .route(
            "/dashboard/fleet/couriers",
            get(board::couriers_page).post(board::create_courier_submit),
        )
        .route(
            "/dashboard/fleet/couriers/{id}/availability",
            post(board::set_courier_availability_submit),
        )
        .route(
            "/dashboard/fleet/settings",
            post(board::save_settings_submit),
        )
        .route(
            "/dashboard/fleet/payouts",
            get(payouts::payouts_page).post(board::record_payout_submit),
        )
        .route(
            "/dashboard/fleet/payouts/export",
            get(payouts::export_payouts_csv),
        )
        .route("/dashboard/fleet/locations", get(board::locations_json))
        .layer(from_fn(no_store));

    let pwa = Router::new()
        .route("/courier", get(courier::pwa_page))
        .route("/courier/availability", post(courier::availability_submit))
        .route("/courier/offers", get(offers::list_offers_json))
        .route(
            "/courier/offers/{id}/accept",
            post(offers::accept_offer_submit),
        )
        .route(
            "/courier/offers/{id}/decline",
            post(offers::decline_offer_submit),
        )
        .route(
            "/courier/trips/{id}/stops",
            post(trips::courier_reorder_stops_submit),
        )
        .route(
            "/courier/trips/{id}/pickup",
            post(trips::courier_pickup_trip_submit),
        )
        .route(
            "/courier/location/consent",
            post(courier::location_consent_submit),
        )
        .route(
            "/courier/location/customer-consent",
            post(offers::customer_location_consent_submit),
        )
        .route("/courier/location", post(courier::report_location_submit))
        .route(
            "/courier/deliveries/{id}/transition",
            post(courier::transition_submit),
        )
        .route("/courier/manifest.webmanifest", get(courier::manifest))
        .route("/courier/sw.js", get(courier::service_worker))
        .layer(from_fn(no_store));

    Router::new().merge(dashboard).merge(pwa)
}
