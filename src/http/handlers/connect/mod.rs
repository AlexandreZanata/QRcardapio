mod api;
mod api_imports;
mod api_order_writes;
mod api_reports;
mod api_support;
mod api_writes;
mod dashboard;
mod dashboard_automations;
mod dashboard_automations_view;
mod dashboard_orders;
mod dashboard_webhooks;

use std::collections::BTreeMap;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, REFERRER_POLICY};
use axum::http::{HeaderValue, Request};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use axum::routing::{MethodRouter, get, post};
use tower_http::sensitive_headers::SetSensitiveRequestHeadersLayer;

use crate::app::AppState;
use crate::application::connect::openapi::API_ROUTES;
use crate::http::middleware::security_headers::no_store;

pub fn dashboard_router() -> Router<AppState> {
    Router::new()
        .route(
            "/dashboard/integrations/automations",
            get(dashboard_automations::automations_page)
                .post(dashboard_automations::create_automation_submit),
        )
        .route(
            "/dashboard/integrations/automations/{id}/enable",
            post(dashboard_automations::enable_automation_submit),
        )
        .route(
            "/dashboard/integrations/automations/{id}/disable",
            post(dashboard_automations::disable_automation_submit),
        )
        .route(
            "/dashboard/integrations/automations/{id}/delete",
            post(dashboard_automations::delete_automation_submit),
        )
        .route(
            "/dashboard/integrations/credentials",
            get(dashboard::credentials_page).post(dashboard::issue_credential_submit),
        )
        .route(
            "/dashboard/integrations/credentials/{id}/revoke",
            post(dashboard::revoke_credential_submit),
        )
        .route(
            "/dashboard/integrations/orders",
            get(dashboard_orders::orders_page),
        )
        .route(
            "/dashboard/integrations/orders/{id}/transition",
            post(dashboard_orders::transition_order_submit),
        )
        .route(
            "/dashboard/integrations/orders/{id}/payments/{payment_id}/confirm",
            post(dashboard_orders::confirm_payment_submit),
        )
        .route(
            "/dashboard/integrations/orders/{id}/payments/{payment_id}/refund",
            post(dashboard_orders::refund_payment_submit),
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
    let mut by_path: BTreeMap<&'static str, MethodRouter<AppState>> = BTreeMap::new();
    for spec in API_ROUTES {
        let method_router = api::handler(spec.operation);
        if let Some(existing) = by_path.remove(spec.path) {
            by_path.insert(spec.path, existing.merge(method_router));
        } else {
            by_path.insert(spec.path, method_router);
        }
    }
    by_path
        .into_iter()
        .fold(Router::new(), |router, (path, methods)| {
            router.route(path, methods)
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
