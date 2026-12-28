//! QR Connect (Phase 11) API and dashboard: contracts, OpenAPI, credentials, roles, lifecycle and
//! MCP preservation. Credentials, reads, limits, logs and tenant isolation live in `tests/connect/`.

#[path = "connect/credentials.rs"]
mod credentials;
#[path = "connect/fixtures.rs"]
mod fixtures;
#[path = "connect/forms.rs"]
mod forms;
#[path = "connect/limits.rs"]
mod limits;
#[path = "connect/logs.rs"]
mod logs;
#[path = "connect/reads.rs"]
mod reads;
#[path = "commercial/support.rs"]
mod support;
#[path = "connect/tenancy.rs"]
mod tenancy;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use serde_json::Value;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::connect::log_buffer::ConnectLogBuffer;
use qrcardapio::application::connect::openapi::API_ROUTES;
use qrcardapio::application::entitlements::{Enforcement, authorize_with_catalog};
use qrcardapio::config::ConnectWebhookKey;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle};
use qrcardapio::domain::connect::ConnectScope;
use qrcardapio::domain::entitlements::{MemberRole, Operation};
use qrcardapio::infrastructure::database::init_pool;

use fixtures::*;
use support::*;

async fn setup(
    lifecycle: Lifecycle,
    with_key: bool,
) -> (
    TempDir,
    SqlitePool,
    Router,
    CommercialCatalog,
    ConnectLogBuffer,
) {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, true);
    cfg.trust_proxy = true;
    if with_key {
        cfg.connect_webhook_key = Some(ConnectWebhookKey::from_bytes([7u8; 32]));
    }
    let pool = init_pool(&cfg).await.unwrap();
    let cat = connect_catalog(lifecycle);
    let state = AppState::new(cfg, pool.clone())
        .with_commercial_catalog(cat.clone())
        .with_connect_resolver(Arc::new(FixedResolver::public()));
    let logs = state.connect_logs.clone();
    let app = build_router(state);
    (dir, pool, app, cat, logs)
}

#[test]
fn scope_contract_matches_rust_enum() {
    let raw = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("contracts/connect/scopes.json"),
    )
    .unwrap();
    let doc: Value = serde_json::from_str(&raw).unwrap();
    let contract_scopes: BTreeSet<String> = doc["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .collect();
    let rust_scopes: BTreeSet<String> = ConnectScope::ALL
        .iter()
        .map(|s| s.as_str().to_owned())
        .collect();
    assert_eq!(contract_scopes, rust_scopes);
}

#[test]
fn compose_passes_the_optional_settings_to_the_app() {
    let compose =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("compose.yaml"))
            .unwrap();
    for name in ["CONNECT_WEBHOOK_MASTER_KEY", "CUSTOM_DOMAIN_IPV4"] {
        assert!(compose.contains(&format!(r#"{name}: "${{{name}:-}}""#)));
    }
}

#[tokio::test]
async fn development_lifecycle_blocks_dashboard_and_api() {
    let (_dir, pool, app, _cat, _logs) = setup(Lifecycle::Development, true).await;
    let (owner_a, est_a) = owner(&pool, "conn-dev-a").await;
    let overview = get(&app, &owner_a, "/dashboard").await;
    assert_eq!(overview.status(), StatusCode::OK);
    let overview_html = body_text(overview).await;
    assert!(!overview_html.contains("/dashboard/integrations/credentials"));

    let page = get(&app, &owner_a, "/dashboard/integrations/credentials").await;
    assert_eq!(page.status(), StatusCode::FORBIDDEN);

    // Issue directly under preview catalog, then call router still running in development.
    let preview_cat = connect_catalog(Lifecycle::InternalPreview);
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_id, tok) = issue_token(
        &pool,
        &preview_cat,
        &est_a,
        &owner_a.account.id,
        "ERP",
        &["catalog.read"],
    )
    .await;
    let res = api_get(&app, "/api/v1/establishment", Some(&tok)).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let json: Value = serde_json::from_str(&body_text(res).await).unwrap();
    assert_eq!(json["code"], "error.module_unavailable");
}

#[tokio::test]
async fn the_page_opens_only_for_those_who_have_or_had_the_module() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let page = "/dashboard/integrations/credentials";
    let (stranger, _est) = owner(&pool, "conn-never").await;
    assert_eq!(
        get(&app, &stranger, page).await.status(),
        StatusCode::FORBIDDEN
    );

    let (former, est) = owner(&pool, "conn-former").await;
    let by = &former.account.id;
    grant_connect(&pool, &est, by, 30).await;
    assert_eq!(get(&app, &former, page).await.status(), StatusCode::OK);
    issue_token(&pool, &cat, &est, by, "ERP", &["catalog.read"]).await;

    // Without the module, the owner still sees the credential to revoke it.
    sqlx::query(
        "UPDATE entitlement_grants SET revoked_at = datetime('now'), revoked_by_account_id = ?
         WHERE establishment_id = ?",
    )
    .bind(by)
    .bind(&est)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(get(&app, &former, page).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn openapi_matches_router_and_api_forbids_cookies_query_tokens_and_cors() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (owner_a, est_a) = owner(&pool, "conn-oas").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'analytics', 'internal_preview',
                   date('now', '-30 day'), date('now', '+30 day'), 'connect oas test', ?, datetime('now'))",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(&est_a)
    .bind(&owner_a.account.id)
    .execute(&pool)
    .await
    .unwrap();
    let (_id, tok) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "OAS",
        &[
            "catalog.read",
            "orders.read",
            "payments.read",
            "analytics.read",
        ],
    )
    .await;

    // Session cookie alone must NOT authenticate /api/v1/*.
    let cookie_only = app
        .clone()
        .oneshot(
            Request::get("/api/v1/establishment")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_a.raw_session_token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cookie_only.status(), StatusCode::UNAUTHORIZED);
    assert!(cookie_only.headers().get(header::SET_COOKIE).is_none());

    // Query string credential must NOT authenticate.
    let query_tok = api_get(&app, &format!("/api/v1/establishment?token={tok}"), None).await;
    assert_eq!(query_tok.status(), StatusCode::UNAUTHORIZED);

    let res = api_get(&app, "/api/v1/openapi.json", Some(&tok)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    assert!(res.headers().get(header::SET_COOKIE).is_none());
    assert!(res.headers().get("access-control-allow-origin").is_none());
    assert!(res.headers().get("x-request-id").is_some());
    let doc: Value = serde_json::from_str(&body_text(res).await).unwrap();
    assert_eq!(doc["openapi"], "3.1.0");

    let doc_paths: BTreeSet<(String, String)> = doc["paths"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(path, methods)| {
            methods
                .as_object()
                .unwrap()
                .keys()
                .map(move |m| (m.to_ascii_uppercase(), path.clone()))
        })
        .collect();
    let route_set: BTreeSet<(String, String)> = API_ROUTES
        .iter()
        .map(|r| (r.method.to_owned(), r.path.to_owned()))
        .collect();
    assert_eq!(doc_paths, route_set);
    let contract: Value = serde_json::from_str(
        &std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("contracts/modules/connect.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let contract_routes: BTreeSet<(String, String)> = contract["http"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|route| route["audience"] == "integration_credential")
        .map(|route| {
            let field = |name: &str| route[name].as_str().unwrap().to_owned();
            (field("method"), field("path"))
        })
        .collect();
    assert_eq!(contract_routes, route_set);
    let unlisted = api_get(&app, "/api/v1/customers", Some(&tok)).await;
    assert_eq!(unlisted.status(), StatusCode::NOT_FOUND);

    // Every documented OpenAPI route must exist on the router (never 405). Read-only tokens
    // get 200 (or 404 for missing {id}) on GET routes and 403 scope_denied on write routes.
    for (method, path) in doc_paths {
        let concrete = path.replace("{id}", "nonexistent-id");
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method.as_str())
                    .uri(&concrete)
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(
            resp.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}"
        );
        if method != "GET" {
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {path}");
            let err: Value = serde_json::from_str(&body_text(resp).await).unwrap();
            assert_eq!(err["code"], "connect.error.scope_denied", "{method} {path}");
        } else if path.contains("{id}") {
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        } else {
            assert_eq!(resp.status(), StatusCode::OK, "{method} {path}");
        }
    }

    // HEAD on read routes shares the GET route spec (200 with key, 401 without key).
    for path in ["/api/v1/catalog", "/api/v1/openapi.json"] {
        let ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(axum::http::Method::HEAD)
                    .uri(path)
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK, "HEAD {path} with token");

        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(axum::http::Method::HEAD)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            unauth.status(),
            StatusCode::UNAUTHORIZED,
            "HEAD {path} without token"
        );
    }
}

#[tokio::test]
async fn mcp_publish_menu_unaffected_without_connect() {
    let (_dir, pool, _app, cat, _logs) = setup(Lifecycle::Development, false).await;
    let (owner_a, est_a) = owner(&pool, "conn-mcp").await;
    let decision = authorize_with_catalog(
        &pool,
        &cat,
        Enforcement::NotEnforced,
        &est_a,
        MemberRole::Owner,
        Operation::PublishMenu,
        Utc::now().date_naive(),
    )
    .await
    .unwrap();
    assert!(
        decision.is_ok(),
        "CN-01: publish_menu must not depend on Connect"
    );
    let _ = owner_a;
}
