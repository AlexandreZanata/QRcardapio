pub mod courier;
pub mod devices;
pub mod page;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn;
use axum::routing::{get, post};
use chrono::Utc;

use crate::app::AppState;
use crate::application::notifications::audience::offered_team_kinds;
use crate::error::AppResult;
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::security_headers::no_store;

const NOTIFY_BODY_LIMIT: usize = 16 * 1024;

pub fn router() -> Router<AppState> {
    let team = Router::new()
        .route("/dashboard/notifications", get(page::notifications_page))
        .route(
            "/dashboard/notifications/manifest.webmanifest",
            get(page::manifest),
        )
        .route("/dashboard/notifications/sw.js", get(page::service_worker))
        .route(
            "/dashboard/notifications/devices",
            post(devices::register_team),
        )
        .route(
            "/dashboard/notifications/devices/{id}/kinds",
            post(devices::update_kinds),
        )
        .route(
            "/dashboard/notifications/devices/{id}/test",
            post(devices::send_test),
        )
        .route(
            "/dashboard/notifications/devices/{id}/revoke",
            post(devices::revoke_team),
        )
        .layer(DefaultBodyLimit::max(NOTIFY_BODY_LIMIT))
        .layer(from_fn(no_store));

    let courier = Router::new()
        .route("/courier/notifications/sw.js", get(courier::service_worker))
        .route("/courier/notifications", post(courier::register_courier))
        .route(
            "/courier/notifications/others/revoke",
            post(courier::revoke_other_devices),
        )
        .route(
            "/courier/notifications/{id}/revoke",
            post(courier::revoke_courier),
        )
        .layer(DefaultBodyLimit::max(NOTIFY_BODY_LIMIT))
        .layer(from_fn(no_store));

    Router::new().merge(team).merge(courier)
}

/// `true` when `/dashboard/notifications` opens for this person, so a page may link to it:
/// the server has a key and at least one kind is offered to the role right now.
pub(crate) async fn page_available(state: &AppState, tenant: &TenantContext) -> AppResult<bool> {
    if state.staff_push_public_key.is_none() {
        return Ok(false);
    }
    let offered = offered_team_kinds(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Utc::now(),
    )
    .await?;
    Ok(!offered.is_empty())
}

pub(crate) fn render_worker_script(paths: &[&str], home: &str) -> String {
    let paths_json = serde_json::to_string(paths).unwrap_or_else(|_| "[]".to_owned());
    let home_json = serde_json::to_string(home).unwrap_or_else(|_| "\"/\"".to_owned());
    format!(
        "const PATHS = {paths_json};\nconst HOME = {home_json};\n{}",
        include_str!("../../../../static/js/notify-worker.js")
    )
}
