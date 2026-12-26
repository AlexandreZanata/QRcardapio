//! QR Connect Stage 2: external orders, transitions, expiry, module integration, and staff page.

#[path = "connect_external_orders/api.rs"]
mod api;
#[path = "connect/fixtures.rs"]
mod fixtures;
#[path = "connect_external_orders/integrations.rs"]
mod integrations;
#[path = "connect_external_orders/staff.rs"]
mod staff;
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
use qrcardapio::config::ConnectWebhookKey;
use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::infrastructure::database::init_pool;

use fixtures::*;
use support::*;

async fn setup() -> (
    TempDir,
    SqlitePool,
    Router,
    qrcardapio::domain::commercial::CommercialCatalog,
) {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, true);
    cfg.trust_proxy = true;
    cfg.connect_webhook_key = Some(ConnectWebhookKey::from_bytes([11u8; 32]));
    let pool = init_pool(&cfg).await.unwrap();
    let cat = connect_catalog(Lifecycle::InternalPreview);
    let state = AppState::new(cfg, pool.clone())
        .with_commercial_catalog(cat.clone())
        .with_connect_resolver(Arc::new(FixedResolver::public()));
    let app = build_router(state);
    (dir, pool, app, cat)
}

async fn grant_offer(pool: &SqlitePool, est_id: &str, grantor_id: &str, offer: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-30 day'), date('now', '+30 day'), 'ext test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(offer)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_menu(pool: &SqlitePool, est_id: &str) -> (String, String, String) {
    let cat_id = Uuid::now_v7().to_string();
    let prod_id = Uuid::now_v7().to_string();
    let opt_id = Uuid::now_v7().to_string();
    let grp_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
         VALUES (?, ?, 'Pizzas', 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&cat_id)
    .bind(est_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, position, is_available, is_visible, created_at, updated_at)
         VALUES (?, ?, ?, 'Margherita', 4500, 1, 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&prod_id)
    .bind(est_id)
    .bind(&cat_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO addon_groups (id, establishment_id, name, min_select, max_select, position)
         VALUES (?, ?, 'Extras', 0, 2, 0)",
    )
    .bind(&grp_id)
    .bind(est_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO addon_options (id, establishment_id, group_id, name, price_centavos, position, max_quantity, is_available)
         VALUES (?, ?, ?, 'Borda', 800, 0, 1, 1)",
    )
    .bind(&opt_id)
    .bind(est_id)
    .bind(&grp_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO product_addon_groups (establishment_id, product_id, group_id, position)
         VALUES (?, ?, ?, 0)",
    )
    .bind(est_id)
    .bind(&prod_id)
    .bind(&grp_id)
    .execute(pool)
    .await
    .unwrap();
    (cat_id, prod_id, opt_id)
}

async fn seed_member(
    pool: &SqlitePool,
    est_id: &str,
    email: &str,
    role: &str,
) -> qrcardapio::application::auth::AuthSuccess {
    let session = qrcardapio::application::auth::register_owner(
        pool,
        &qrcardapio::infrastructure::security::PasswordService::new(),
        email,
        "TestPassword123",
        "TestPassword123",
        qrcardapio::i18n::Locale::PtBr,
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, ?, datetime('now'))",
    )
    .bind(est_id)
    .bind(&session.account.id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    session
}

async fn api_json(
    app: &Router,
    method: Method,
    path: &str,
    token: &str,
    key: &str,
    body: &Value,
) -> Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("x-forwarded-for", "198.51.100.30")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("idempotency-key", key)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}
