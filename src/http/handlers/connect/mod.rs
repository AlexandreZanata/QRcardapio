mod api;
mod api_support;
mod dashboard;
mod dashboard_webhooks;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, REFERRER_POLICY};
use axum::http::{HeaderValue, Request};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use axum::routing::{get, post};
use tower_http::sensitive_headers::SetSensitiveRequestHeadersLayer;

use crate::app::AppState;
use crate::application::connect::openapi::API_ROUTES;
use crate::http::middleware::security_headers::no_store;

pub fn dashboard_router() -> Router<AppState> {
    Router::new()
        .route(
            "/dashboard/integrations/credentials",
            get(dashboard::credentials_page).post(dashboard::issue_credential_submit),
        )
        .route(
            "/dashboard/integrations/credentials/{id}/revoke",
            post(dashboard::revoke_credential_submit),
        )
        .route(
            "/dashboard/integrations/webhooks",
            post(dashboard_webhooks::create_webhook_submit),
        )
        .route(
            "/dashboard/integrations/webhooks/{id}/rotate",
            post(dashboard_webhooks::rotate_webhook_submit),
        )
        .route(
            "/dashboard/integrations/webhooks/{id}/enable",
            post(dashboard_webhooks::enable_webhook_submit),
        )
        .route(
            "/dashboard/integrations/webhooks/{id}/disable",
            post(dashboard_webhooks::disable_webhook_submit),
        )
        .route(
            "/dashboard/integrations/webhooks/{id}/delete",
            post(dashboard_webhooks::delete_webhook_submit),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(from_fn(no_store))
}

/// Mounts exactly the routes of `API_ROUTES`, the list that `openapi.json` publishes.
pub fn api_router() -> Router<AppState> {
    API_ROUTES
        .iter()
        .fold(Router::new(), |router, spec| {
            router.route(spec.path, api::handler(spec.operation))
        })
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(SetSensitiveRequestHeadersLayer::new([AUTHORIZATION]))
        .layer(from_fn(api_security_headers))
}

async fn api_security_headers(request: Request<axum::body::Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    // Never emit cookies or CORS headers on the server-to-server Connect API.
    headers.remove(axum::http::header::SET_COOKIE);
    headers.remove("access-control-allow-origin");
    headers.remove("access-control-allow-credentials");
    response
}
