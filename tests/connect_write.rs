//! QR Connect Stage 2: write scopes, idempotency, draft catalog CRUD, and static publication.

#[path = "connect_write/catalog.rs"]
mod catalog;
#[path = "connect/fixtures.rs"]
mod fixtures;
#[path = "connect_write/publish.rs"]
mod publish;
#[path = "connect_write/scopes_and_idempotency.rs"]
mod scopes_and_idempotency;
#[path = "commercial/support.rs"]
mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, header};
use serde_json::Value;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::config::Config;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle};
use qrcardapio::infrastructure::database::init_pool;

use fixtures::*;
use support::*;

async fn setup(lifecycle: Lifecycle) -> (TempDir, Config, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, true);
    cfg.trust_proxy = true;
    let pool = init_pool(&cfg).await.unwrap();
    let cat = connect_catalog(lifecycle);
    let state = AppState::new(cfg.clone(), pool.clone())
        .with_commercial_catalog(cat.clone())
        .with_connect_resolver(Arc::new(FixedResolver::public()));
    let app = build_router(state);
    (dir, cfg, pool, app, cat)
}

async fn grant_menu(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'menu', 'courtesy',
                   date('now', '-5 day'), date('now', '+30 day'), 'menu test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn api_call(
    app: &Router,
    method: Method,
    path: &str,
    token: &str,
    key: Option<&str>,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> Response<Body> {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("x-forwarded-for", "198.51.100.20")
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(k) = key {
        req = req.header("idempotency-key", k);
    }
    if let Some(ct) = content_type {
        req = req.header(header::CONTENT_TYPE, ct);
    }
    app.clone()
        .oneshot(req.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

async fn api_json(
    app: &Router,
    method: Method,
    path: &str,
    token: &str,
    key: &str,
    body: &Value,
) -> Response<Body> {
    api_call(
        app,
        method,
        path,
        token,
        Some(key),
        Some("application/json"),
        body.to_string().into_bytes(),
    )
    .await
}
