//! QR Connect `analytics.read` scope and `/api/v1/reports/{sales,channels,products,times}`:
//! double authorization (Connect + Analytics), scope storage, unchecked default, query
//! validation, tenant isolation and privacy (no courier/operator/customer data).

#[path = "connect/fixtures.rs"]
mod fixtures;
#[path = "commercial/support.rs"]
mod support;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use chrono::Utc;
use serde_json::Value;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::analytics::local_today;
use qrcardapio::config::ConnectWebhookKey;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::infrastructure::database::init_pool;

use fixtures::*;
use support::*;

fn with_lifecycles(connect: Lifecycle, analytics: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for module in &mut cat.modules {
        if module.code == "connect" {
            module.lifecycle = connect;
        } else if module.code == "analytics" {
            module.lifecycle = analytics;
        }
    }
    cat
}

async fn setup(
    connect: Lifecycle,
    analytics: Lifecycle,
) -> (TempDir, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, true);
    cfg.trust_proxy = true;
    cfg.connect_webhook_key = Some(ConnectWebhookKey::from_bytes([9u8; 32]));
    let pool = init_pool(&cfg).await.unwrap();
    let cat = with_lifecycles(connect, analytics);
    let state = AppState::new(cfg, pool.clone())
        .with_commercial_catalog(cat.clone())
        .with_connect_resolver(Arc::new(FixedResolver::public()));
    let app = build_router(state);
    (dir, pool, app, cat)
}

async fn grant_module(pool: &SqlitePool, est: &str, module: &str, by: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-30 day'), date('now', '+30 day'), 'connect reports test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est)
    .bind(module)
    .bind(by)
    .execute(pool)
    .await
    .unwrap();
}

const REPORT_PATHS: [&str; 4] = [
    "/api/v1/reports/sales",
    "/api/v1/reports/channels",
    "/api/v1/reports/products",
    "/api/v1/reports/times",
];

#[tokio::test]
async fn scope_storage_unchecked_default_and_double_authorization() {
    let (_dir, pool, app, cat) =
        setup(Lifecycle::InternalPreview, Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&pool, "cr-a").await;
    let (owner_b, est_b) = owner(&pool, "cr-b").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_module(&pool, &est_a, "analytics", &owner_a.account.id).await;
    grant_connect(&pool, &est_b, &owner_b.account.id, 30).await; // Connect ONLY (no Analytics)

    // Unchecked by default in credential creation form, with the Requires QR Analytics hint shown.
    let form_html = body_text(get(&app, &owner_a, CREDENTIALS).await).await;
    assert!(form_html.contains("value=\"analytics.read\""));
    assert!(form_html.contains("connect.scope.analytics_read_hint"));
    assert!(
        !form_html.contains("value=\"analytics.read\" checked"),
        "analytics.read must be unchecked by default"
    );

    let (cred_a, tok_a) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "BI",
        &["analytics.read"],
    )
    .await;
    let (_cred_no_scope, tok_no_scope) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "NoScope",
        &["orders.read"],
    )
    .await;
    let (_cred_b, tok_b) = issue_token(
        &pool,
        &cat,
        &est_b,
        &owner_b.account.id,
        "B",
        &["analytics.read"],
    )
    .await;

    // Stored in the third scope table only.
    let in_third: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connect_credential_analytics_scopes WHERE credential_id = ?",
    )
    .bind(&cred_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    let in_read: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connect_credential_scopes WHERE credential_id = ?",
    )
    .bind(&cred_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((in_third, in_read), (1, 0));

    // Seed data for A and B (including courier duration + station).
    let today = local_today(&pool, &est_a, Utc::now()).await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (
            establishment_id, local_date, source, orders_created, orders_completed,
            gross_centavos, refunded_centavos
         ) VALUES (?, ?, 'live', 4, 3, 15000, 1000)",
    )
    .bind(&est_a)
    .bind(today)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (
            establishment_id, local_date, source, orders_created, gross_centavos
         ) VALUES (?, ?, 'live', 99, 999900)",
    )
    .bind(&est_b)
    .bind(today)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_channel_aggregates (
            establishment_id, local_date, channel, payment_method, source,
            orders_created, gross_centavos
         ) VALUES (?, ?, 'delivery', 'pix', 'live', 4, 15000)",
    )
    .bind(&est_a)
    .bind(today)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_product_aggregates (
            establishment_id, local_date, product_key, source, product_label, quantity, gross_centavos
         ) VALUES (?, ?, 'p1', 'live', 'X-Burger', 4, 15000)",
    )
    .bind(&est_a)
    .bind(today)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO kitchen_stations (
            id, establishment_id, name, is_default, delay_warn_minutes, delay_critical_minutes,
            is_active, position, revision, created_at, updated_at
         ) VALUES ('st-a', ?, 'Grill', 1, 15, 30, 1, 0, 1, ?, ?)",
    )
    .bind(&est_a)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_duration_aggregates (
            establishment_id, local_date, hour, kind, subject_id,
            samples, total_seconds, max_seconds, b_le_15m, b_15_30m, b_30_45m, b_gt_45m
         ) VALUES
            (?, ?, 12, 'ticket_prep', 'st-a', 2, 1200, 700, 2, 0, 0, 0),
            (?, ?, 12, 'courier_trip', 'cr-secret-1', 2, 2400, 1500, 0, 2, 0, 0)",
    )
    .bind(&est_a)
    .bind(today)
    .bind(&est_a)
    .bind(today)
    .execute(&pool)
    .await
    .unwrap();

    for path in REPORT_PATHS {
        // Missing scope -> 403 scope_denied.
        let denied = api_get(&app, path, Some(&tok_no_scope)).await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            body_json(denied).await["code"],
            "connect.error.scope_denied"
        );

        // Connect only (no Analytics) -> 403 subscription_required even with invalid query params.
        let bad_q = format!("{path}?days=9999");
        let no_analytics = api_get(&app, &bad_q, Some(&tok_b)).await;
        assert_eq!(no_analytics.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            body_json(no_analytics).await["code"],
            "error.subscription_required"
        );

        // Invalid queries -> 422 when authorized.
        for bad in [
            "?days=0",
            "?days=367",
            "?from=2026-12-01",
            "?days=7&from=2026-12-01&to=2026-12-07",
        ] {
            let res = api_get(&app, &format!("{path}{bad}"), Some(&tok_a)).await;
            assert_eq!(
                res.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{path}{bad}"
            );
        }
    }

    // OpenAPI must not advertise default=30 for days alongside from/to.
    let openapi = body_json(api_get(&app, "/api/v1/openapi.json", Some(&tok_a)).await).await;
    for path in REPORT_PATHS {
        let params = openapi["paths"][path]["get"]["parameters"]
            .as_array()
            .unwrap();
        let days_param = params.iter().find(|p| p["name"] == "days").unwrap();
        assert!(
            days_param["schema"].get("default").is_none(),
            "{path} days must not declare default alongside from/to"
        );
        let days_desc = days_param["description"].as_str().unwrap_or("");
        assert!(days_desc.contains("from/to"), "{path}");
        for name in ["from", "to"] {
            let p = params.iter().find(|p| p["name"] == name).unwrap();
            let desc = p["description"].as_str().unwrap_or("");
            assert!(desc.contains("366"), "{path} {name}");
            assert!(desc.contains("without days"), "{path} {name}");
        }
    }

    // Valid responses reconcile integer totals and isolate tenants.
    let sales: Value =
        body_json(api_get(&app, "/api/v1/reports/sales?days=7", Some(&tok_a)).await).await;
    assert_eq!(sales["totals"]["gross_centavos"], 15_000);
    assert_eq!(sales["totals"]["net_centavos"], 14_000);
    assert_eq!(sales["totals"]["orders_created"], 4);

    let channels =
        body_json(api_get(&app, "/api/v1/reports/channels?days=7", Some(&tok_a)).await).await;
    assert_eq!(channels["channels"][0]["channel"], "delivery");
    assert_eq!(channels["payment_methods"][0]["method"], "pix");

    let products =
        body_json(api_get(&app, "/api/v1/reports/products?days=7", Some(&tok_a)).await).await;
    assert_eq!(products["products"][0]["product_label"], "X-Burger");

    let times_text =
        body_text(api_get(&app, "/api/v1/reports/times?days=7", Some(&tok_a)).await).await;
    assert!(
        !times_text.contains("cr-secret-1"),
        "courier id leaked in API"
    );
    assert!(
        !times_text.contains("\"couriers\""),
        "couriers list leaked in API"
    );
    assert!(
        !times_text.contains("cash_sessions"),
        "cash sessions leaked in API"
    );
    let times: Value = serde_json::from_str(&times_text).unwrap();
    assert_eq!(times["stations"][0]["station_id"], "st-a");
    assert_eq!(times["stations"][0]["station_name"], "Grill");
    assert_eq!(times["ticket_prep"]["average_seconds"], 600);
    assert_eq!(times["courier_trip"]["average_seconds"], 1_200);

    // Suspended establishment -> 403 establishment_suspended.
    set_status(&pool, &est_a, &owner_a.account.id, "suspended_admin").await;
    let susp = api_get(&app, "/api/v1/reports/sales", Some(&tok_a)).await;
    assert_eq!(susp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(susp).await["code"],
        "error.establishment_suspended"
    );

    // Analytics in Development -> 403 module_unavailable.
    let (_d2, pool2, app2, cat2) = setup(Lifecycle::InternalPreview, Lifecycle::Development).await;
    let (owner2, est2) = owner(&pool2, "cr-dev").await;
    grant_connect(&pool2, &est2, &owner2.account.id, 30).await;
    grant_module(&pool2, &est2, "analytics", &owner2.account.id).await;
    let (_id2, tok2) = issue_token(
        &pool2,
        &cat2,
        &est2,
        &owner2.account.id,
        "Dev",
        &["analytics.read"],
    )
    .await;
    let dev_res = app2
        .oneshot(
            axum::http::Request::get("/api/v1/reports/sales")
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {tok2}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dev_res.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(dev_res).await["code"], "error.module_unavailable");
}
