//! QR Analytics (Phase 9): idempotent aggregation from the outbox, tenant isolation, access
//! rules, CSV imports with revert, exports and menu view counting without SQLite.

#[path = "analytics/access.rs"]
mod access;
#[path = "analytics/aggregation.rs"]
mod aggregation;
#[path = "analytics/exports.rs"]
mod exports;
#[path = "analytics/imports.rs"]
mod imports;
#[path = "analytics/menu_views.rs"]
mod menu_views;
#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, NaiveDate, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::analytics::reports::{self, Report};
use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::domain::analytics::SourceFilter;
use qrcardapio::domain::analytics::period::{Compare, Period};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;

struct Suite {
    dir: TempDir,
    pool: SqlitePool,
    app: Router,
    owner: AuthSuccess,
    est: String,
}

fn with_lifecycle(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut catalog = catalog().clone();
    for module in &mut catalog.modules {
        if module.code == "analytics" {
            module.lifecycle = lifecycle;
        }
    }
    catalog
}

/// Establishment with an operator grant for QR Analytics.
async fn suite(slug: &str, lifecycle: Lifecycle) -> Suite {
    let dir = TempDir::new().unwrap();
    let config = support::config(&dir, true);
    let pool = init_pool(&config).await.unwrap();
    let state = AppState::new(config, pool.clone());
    let app = build_router(state.with_commercial_catalog(with_lifecycle(lifecycle)));
    let (owner, est) = support::owner(&pool, slug).await;
    grant(&pool, &est, &owner).await;
    Suite {
        dir,
        pool,
        app,
        owner,
        est,
    }
}

async fn grant(pool: &SqlitePool, est: &str, by: &AuthSuccess) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind, starts_on, ends_on, reason,
            granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'analytics', 'internal_preview', date('now', '-1 day'),
                   date('now', '+30 day'), 'analytics test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est)
    .bind(&by.account.id)
    .execute(pool)
    .await
    .unwrap();
}

/// The dispatcher keeps the order of one aggregate only, so tests use the real types.
fn aggregate_type(kind: &str) -> &'static str {
    let kinds = qrcardapio::application::analytics::consumer::EVENT_TYPES;
    let kind = kinds.iter().find(|known| known.as_str() == kind).unwrap();
    kind.aggregate_type()
}

/// Appends an outbox event with a chosen instant.
async fn event(pool: &SqlitePool, est: &str, kind: &str, aggregate: &str, at: &str, data: Value) {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO domain_events (
            event_id, event_type, event_version, establishment_id, aggregate_type, aggregate_id,
            correlation_id, occurred_at, payload
         ) VALUES (?1, ?2, 1, ?3, ?7, ?4, ?1, ?5, ?6)",
    )
    .bind(id)
    .bind(kind)
    .bind(est)
    .bind(aggregate)
    .bind(at)
    .bind(data.to_string())
    .bind(aggregate_type(kind))
    .execute(pool)
    .await
    .unwrap();
}

/// Stores an order without announcing it.
async fn stored_order(pool: &SqlitePool, est: &str, id: &str, channel: &str, at: &str) {
    sqlx::query(
        "INSERT OR IGNORE INTO catalog_snapshots (
            establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current
         ) VALUES (?, 'menu', 1, ?, '{}', ?, 1)",
    )
    .bind(est)
    .bind("0".repeat(64))
    .bind(at)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO orders (
            id, establishment_id, public_id, order_number, business_date, channel, fulfillment,
            catalog_channel, catalog_version, items_subtotal_centavos, discount_centavos,
            delivery_fee_centavos, total_centavos, placed_at, acceptance_deadline_at, updated_at
         ) SELECT ?1, ?2, ?3, COUNT(*) + 1, '2026-12-10', ?4, 'pickup', 'menu', 1, 9000, 0, 0,
                  9000, ?5, ?5, ?5 FROM orders",
    )
    .bind(id)
    .bind(est)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(channel)
    .bind(at)
    .execute(pool)
    .await
    .unwrap();
}

async fn order(pool: &SqlitePool, est: &str, id: &str, channel: &str, at: &str) {
    stored_order(pool, est, id, channel, at).await;
    let data = json!({ "order_id": id, "channel": channel });
    event(pool, est, "OrderCreated", id, at, data).await;
}

async fn paid(pool: &SqlitePool, est: &str, order: &str, method: &str, amount: i64, at: &str) {
    sqlx::query(
        "INSERT INTO order_payments (
            id, public_id, establishment_id, order_id, requested_method, method, state,
            amount_centavos, created_at, updated_at
         ) VALUES ('pay-' || ?1, 'pay-' || ?1, ?2, ?1, ?3, ?3, 'confirmed', ?4, ?5, ?5)",
    )
    .bind(order)
    .bind(est)
    .bind(method)
    .bind(amount)
    .bind(at)
    .execute(pool)
    .await
    .unwrap();
    let data = json!({ "payment_id": format!("pay-{order}"), "order_id": order,
        "amount_centavos": amount, "method": method });
    event(
        pool,
        est,
        "PaymentConfirmed",
        &format!("pay-{order}"),
        at,
        data,
    )
    .await;
}

/// Runs the dispatcher until it is idle. `later` skips the backoff of failed deliveries.
async fn dispatch(pool: &SqlitePool, later: Duration) {
    let analytics = CONSUMERS
        .iter()
        .find(|consumer| consumer.name == "analytics")
        .unwrap();
    while dispatch_batch(pool, &[*analytics], Utc::now() + later)
        .await
        .unwrap()
        > 0
    {}
}

fn day(raw: &str) -> NaiveDate {
    raw.parse().unwrap()
}

/// December 2026 without comparison.
async fn december(pool: &SqlitePool, est: &str, source: SourceFilter) -> Report {
    let period = Period::new(day("2026-12-01"), day("2026-12-31")).unwrap();
    reports::load(pool, est, period, Compare::None, source)
        .await
        .unwrap()
}

async fn body(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn upload(
    app: &Router,
    login: &AuthSuccess,
    csrf: &str,
    csv: &[u8],
) -> axum::response::Response {
    let mut form = format!(
        "--cut\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\n{csrf}\r\n\
         --cut\r\nContent-Disposition: form-data; name=\"file\"; filename=\"vendas.csv\"\r\n\
         Content-Type: text/csv\r\n\r\n"
    )
    .into_bytes();
    form.extend_from_slice(csv);
    form.extend_from_slice(b"\r\n--cut--\r\n");
    app.clone()
        .oneshot(
            Request::post("/dashboard/analytics/imports")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", login.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=cut")
                .body(axum::body::Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn assert_denied(response: axum::response::Response, message: &str) {
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let html = body(response).await;
    assert!(html.contains(message), "expected {message} in the denial");
}
