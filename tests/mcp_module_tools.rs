//! QR Connect Stage 6: MCP optional consent scopes (`orders.read`, `reports.read`),
//! read-only tools (`list_orders`, `get_order`, `get_sales_report`), rollback safety,
//! privacy, cross-tenant isolation, and parity with `/api/v1/reports/sales`.

#[allow(dead_code)]
#[path = "mcp/support.rs"]
mod support;

use std::path::PathBuf;

use axum::http::{StatusCode, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use reqwest::Url;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use tempfile::TempDir;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::analytics::local_today;
use qrcardapio::application::connect::credentials::{IssueCredentialInput, issue_credential};
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::config::{AsaasConfig, AsaasEnvironment, Config, DbSynchronous, LogFormat};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::infrastructure::database::init_pool;

use support::*;

fn preview_catalog() -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "connect" || m.code == "analytics" {
            m.lifecycle = Lifecycle::InternalPreview;
        }
    }
    cat
}

async fn setup_mcp() -> (TempDir, SqlitePool, axum::Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let cfg = Config {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        public_base_url: ORIGIN.into(),
        data_dir: dir.path().into(),
        static_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static"),
        db_max_connections: 4,
        db_synchronous: DbSynchronous::Full,
        cookie_secure: true,
        trust_proxy: false,
        log_format: LogFormat::Pretty,
        log_level: "warn".into(),
        asaas: Some(
            AsaasConfig::new(
                AsaasEnvironment::Sandbox,
                "test-api-key",
                "test-webhook-token-at-least-32-chars-long",
            )
            .unwrap(),
        ),
        payments: Default::default(),
        mcp_enabled: true,
        connect_webhook_key: None,
        custom_domain_ipv4: None,
        google: None,
    };
    let pool = init_pool(&cfg).await.unwrap();
    let cat = preview_catalog();
    let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat.clone()));
    (dir, pool, app, cat)
}

async fn grant_module(pool: &SqlitePool, est: &str, module: &str, by: &str, days: i64) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-30 day'), date('now', ?), 'mcp module test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().simple().to_string())
    .bind(est)
    .bind(module)
    .bind(format!("{days:+} day"))
    .bind(by)
    .execute(pool)
    .await
    .unwrap();
}

async fn authorize_with_boxes(
    app: &axum::Router,
    account: &qrcardapio::application::auth::AuthSuccess,
    scope: &str,
    orders_read: bool,
    reports_read: bool,
) -> (String, String) {
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER));
    let auth_url = Url::parse_with_params(
        &format!("{ORIGIN}/mcp/oauth/authorize"),
        [
            ("client_id", CHATGPT.0),
            ("redirect_uri", CHATGPT.1),
            ("response_type", "code"),
            ("state", "s1"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("resource", RESOURCE),
            ("scope", scope),
        ],
    )
    .unwrap();
    let path = format!("{}?{}", auth_url.path(), auth_url.query().unwrap());
    let resp = request(app, "GET", &path, &[], String::new()).await;
    let browser = cookie(&resp, "qr_mcp_browser");
    let location = resp.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let flow_id = location.split_once("?flow=").unwrap().1.to_owned();
    let cookies = format!("{browser}; qr_session={}", account.raw_session_token);
    let page = request(
        app,
        "GET",
        &location,
        &[("cookie", &cookies)],
        String::new(),
    )
    .await;
    assert_eq!(page.status(), StatusCode::OK);
    let consent_html = body(page).await;
    let csrf = field(&consent_html, "name=\"_csrf\" value=\"").to_owned();

    let mut form_fields = vec![
        ("flow", flow_id.as_str()),
        ("_csrf", csrf.as_str()),
        ("decision", "allow"),
    ];
    if orders_read {
        form_fields.push(("orders_read", "1"));
    }
    if reports_read {
        form_fields.push(("reports_read", "1"));
    }
    let complete = form(app, "/mcp/oauth/consent", &form_fields, &cookies).await;
    assert_eq!(complete.status(), StatusCode::OK);
    let html = body(complete).await;
    let query = field(&html, &format!("href=\"{}?", CHATGPT.1)).replace("&#38;", "&");
    let approved = Url::parse(&format!("{}?{query}", CHATGPT.1)).unwrap();
    let code = approved
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    (code, consent_html)
}

#[tokio::test]
async fn legacy_grants_consent_refresh_rollback_and_scope_validation() {
    let (_dir, pool, app, _cat) = setup_mcp().await;
    let (owner_a, est_a) = owner(&pool, "mcp-mod-a").await;
    let (owner_b, est_b) = owner(&pool, "mcp-mod-b").await;

    // Invalid scopes refused, including module-only scopes without menu scope.
    for bad in ["menu.read admin", "orders.read", "orders.read reports.read"] {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER));
        let url = Url::parse_with_params(
            &format!("{ORIGIN}/mcp/oauth/authorize"),
            [
                ("client_id", CHATGPT.0),
                ("redirect_uri", CHATGPT.1),
                ("response_type", "code"),
                ("code_challenge", challenge.as_str()),
                ("code_challenge_method", "S256"),
                ("resource", RESOURCE),
                ("scope", bad),
            ],
        )
        .unwrap();
        let res = request(
            &app,
            "GET",
            &format!("{}?{}", url.path(), url.query().unwrap()),
            &[],
            String::new(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(json_body(res).await["error"], "invalid_scope", "{bad}");
    }

    // Without Connect, checkboxes are hidden and forged checkboxes are ignored.
    let (code_no_conn, html_no_conn) =
        authorize_with_boxes(&app, &owner_a, "menu.read menu.write", true, true).await;
    assert!(!html_no_conn.contains("name=\"orders_read\""));
    assert!(!html_no_conn.contains("name=\"reports_read\""));
    let tok_no_conn = json_body(code_exchange(&app, CHATGPT, &code_no_conn, VERIFIER).await).await;
    assert_eq!(tok_no_conn["scope"], "menu.read menu.write");
    let tools_legacy = json_body(
        rpc(
            &app,
            tok_no_conn["access_token"].as_str().unwrap(),
            "tools/list",
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(tools_legacy["result"]["tools"].as_array().unwrap().len(), 6);

    // Without Connect, /dashboard/integrations must NOT show any reconnect-for-scopes hint.
    let conn_no_connect = body(
        request(
            &app,
            "GET",
            "/dashboard/integrations",
            &[(
                "cookie",
                &format!("qr_session={}", owner_a.raw_session_token),
            )],
            String::new(),
        )
        .await,
    )
    .await;
    assert!(!conn_no_connect.contains("mcp.reconnect_for_scopes_hint"));
    assert!(!conn_no_connect.contains("mcp.reconnect_for_orders_hint"));
    assert!(!conn_no_connect.contains("mcp.reconnect_for_reports_hint"));

    // Calling a module tool without scope returns HTTP 200 isError (never 403 challenge).
    let no_scope = rpc(
        &app,
        tok_no_conn["access_token"].as_str().unwrap(),
        "tools/call",
        json!({"name": "list_orders", "arguments": {}}),
    )
    .await;
    assert_eq!(no_scope.status(), StatusCode::OK);
    assert!(no_scope.headers().get(header::WWW_AUTHENTICATE).is_none());
    let no_scope_json = json_body(no_scope).await;
    assert_eq!(no_scope_json["result"]["isError"], true);
    assert_eq!(
        no_scope_json["result"]["structuredContent"]["code"],
        "connect.error.scope_denied"
    );

    // Grant Connect + Analytics to A; Connect ONLY to B.
    grant_module(&pool, &est_a, "connect", &owner_a.account.id, 30).await;
    // With Connect only, /dashboard/integrations asks to reconnect for orders only.
    let conn_orders_only = body(
        request(
            &app,
            "GET",
            "/dashboard/integrations",
            &[(
                "cookie",
                &format!("qr_session={}", owner_a.raw_session_token),
            )],
            String::new(),
        )
        .await,
    )
    .await;
    assert!(conn_orders_only.contains("mcp.reconnect_for_orders_hint"));
    assert!(!conn_orders_only.contains("mcp.reconnect_for_scopes_hint"));

    grant_module(&pool, &est_a, "analytics", &owner_a.account.id, 30).await;
    grant_module(&pool, &est_b, "connect", &owner_b.account.id, 30).await;

    // Unticked boxes grant menu scope only.
    let (code_unticked, html_with_both) =
        authorize_with_boxes(&app, &owner_a, "menu.read menu.write", false, false).await;
    assert!(html_with_both.contains("name=\"orders_read\""));
    assert!(html_with_both.contains("name=\"reports_read\""));
    assert!(html_with_both.contains("mcp-optional-scopes"));
    assert!(html_with_both.contains("mcp.optional_scopes_legend"));
    assert!(html_with_both.contains("checkbox-row mcp-scope-option"));
    assert!(!html_with_both.contains("field-check"));
    let tok_unticked =
        json_body(code_exchange(&app, CHATGPT, &code_unticked, VERIFIER).await).await;
    assert_eq!(tok_unticked["scope"], "menu.read menu.write");

    // Ticked boxes grant module scopes and survive refresh (full, menu.read, and omitted).
    let (code_full, _) =
        authorize_with_boxes(&app, &owner_a, "menu.read menu.write", true, true).await;
    let tok_full = json_body(code_exchange(&app, CHATGPT, &code_full, VERIFIER).await).await;
    assert_eq!(
        tok_full["scope"],
        "menu.read menu.write orders.read reports.read"
    );
    let access_full = tok_full["access_token"].as_str().unwrap();
    let list = json_body(rpc(&app, access_full, "tools/list", json!({})).await).await;
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 9);
    for expected in ["list_orders", "get_order", "get_sales_report"] {
        assert!(names.contains(&expected));
    }

    // Connections page shows edit + orders_read + reports_read lines.
    let conn_html = body(
        request(
            &app,
            "GET",
            "/dashboard/integrations",
            &[(
                "cookie",
                &format!("qr_session={}", owner_a.raw_session_token),
            )],
            String::new(),
        )
        .await,
    )
    .await;
    assert!(conn_html.contains("mcp.access_edit"));
    assert!(conn_html.contains("mcp.access_orders_read"));
    assert!(conn_html.contains("mcp.access_reports_read"));
    // The sole ChatGPT grant already holds both optional scopes, so no reconnect hint is shown.
    assert!(!conn_html.contains("mcp.reconnect_for_scopes_hint"));
    assert!(!conn_html.contains("mcp.reconnect_for_orders_hint"));
    assert!(!conn_html.contains("mcp.reconnect_for_reports_hint"));

    // Refresh with full scope, omitted scope, and menu.read keeps module scopes.
    let r1 = json_body(
        form(
            &app,
            "/mcp/oauth/token",
            &[
                ("grant_type", "refresh_token"),
                ("client_id", CHATGPT.0),
                ("refresh_token", tok_full["refresh_token"].as_str().unwrap()),
                ("resource", RESOURCE),
                ("scope", "menu.read menu.write orders.read reports.read"),
            ],
            "",
        )
        .await,
    )
    .await;
    assert_eq!(r1["scope"], "menu.read menu.write orders.read reports.read");

    let r2 = json_body(
        form(
            &app,
            "/mcp/oauth/token",
            &[
                ("grant_type", "refresh_token"),
                ("client_id", CHATGPT.0),
                ("refresh_token", r1["refresh_token"].as_str().unwrap()),
                ("resource", RESOURCE),
            ],
            "",
        )
        .await,
    )
    .await;
    assert_eq!(r2["scope"], "menu.read menu.write orders.read reports.read");

    let r3 = json_body(
        form(
            &app,
            "/mcp/oauth/token",
            &[
                ("grant_type", "refresh_token"),
                ("client_id", CHATGPT.0),
                ("refresh_token", r2["refresh_token"].as_str().unwrap()),
                ("resource", RESOURCE),
                ("scope", "menu.read"),
            ],
            "",
        )
        .await,
    )
    .await;
    assert_eq!(r3["scope"], "menu.read orders.read reports.read");

    // Simulate previous binary reconnect SQL (ON CONFLICT DO UPDATE SET id = excluded.id):
    // must succeed with foreign_keys ON and clear old module scopes via trigger.
    let old_grant_id: String =
        sqlx::query_scalar("SELECT id FROM mcp_grants WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO mcp_grants (id, establishment_id, account_id, client_id, resource, scope, access_hash, refresh_hash, access_expires_at, refresh_expires_at, created_at)
         VALUES (?, ?, ?, ?, ?, 'menu.read menu.write', 'ah-old', 'rh-old', ?, ?, '2026-12-28T00:00:00Z')
         ON CONFLICT (establishment_id, account_id, client_id) DO UPDATE SET id = excluded.id, scope = excluded.scope",
    )
    .bind(Uuid::now_v7().simple().to_string())
    .bind(&est_a)
    .bind(&owner_a.account.id)
    .bind(CHATGPT.0)
    .bind(RESOURCE)
    .bind(Utc::now().timestamp() + 3600)
    .bind(Utc::now().timestamp() + 86400)
    .execute(&pool)
    .await
    .unwrap();
    let leftovers: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM mcp_grant_module_scopes WHERE grant_id = ?")
            .bind(&old_grant_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(leftovers, 0);

    // Menu-only connection while both Connect and Analytics are active shows the combined hint.
    let conn_both_missing = body(
        request(
            &app,
            "GET",
            "/dashboard/integrations",
            &[(
                "cookie",
                &format!("qr_session={}", owner_a.raw_session_token),
            )],
            String::new(),
        )
        .await,
    )
    .await;
    assert!(conn_both_missing.contains("mcp.reconnect_for_scopes_hint"));

    // Revoking deletes module scope rows cleanly.
    let (code_rev, _) =
        authorize_with_boxes(&app, &owner_a, "menu.read menu.write", true, false).await;
    let _ = code_exchange(&app, CHATGPT, &code_rev, VERIFIER).await;
    // Connection with orders.read only while Analytics is active shows the reports-only hint.
    let conn_reports_only = body(
        request(
            &app,
            "GET",
            "/dashboard/integrations",
            &[(
                "cookie",
                &format!("qr_session={}", owner_a.raw_session_token),
            )],
            String::new(),
        )
        .await,
    )
    .await;
    assert!(conn_reports_only.contains("mcp.reconnect_for_reports_hint"));
    assert!(!conn_reports_only.contains("mcp.reconnect_for_scopes_hint"));
    let grant_id: String =
        sqlx::query_scalar("SELECT id FROM mcp_grants WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    let revoke = form(
        &app,
        "/dashboard/integrations/revoke",
        &[("connection", &grant_id), ("_csrf", &owner_a.csrf_token)],
        &format!("qr_session={}", owner_a.raw_session_token),
    )
    .await;
    assert_eq!(revoke.status(), StatusCode::SEE_OTHER);
    let rev_left: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM mcp_grant_module_scopes WHERE grant_id = ?")
            .bind(&grant_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rev_left, 0);

    // Establishment B has Connect only -> reports_read checkbox hidden and ignored if forged.
    let (code_b, html_b) = authorize_with_boxes(&app, &owner_b, "menu.read", true, true).await;
    assert!(html_b.contains("name=\"orders_read\""));
    assert!(!html_b.contains("name=\"reports_read\""));
    let tok_b = json_body(code_exchange(&app, CHATGPT, &code_b, VERIFIER).await).await;
    assert_eq!(tok_b["scope"], "menu.read orders.read");

    // Unit switched between consent page render and consent submit checks the active unit at submit.
    let other_session =
        qrcardapio::application::auth::issue_session(&pool, owner_a.account.clone())
            .await
            .unwrap();
    let other_sess_id: String = sqlx::query_scalar("SELECT id FROM sessions WHERE token_hash = ?")
        .bind(qrcardapio::infrastructure::security::sha256_hex(
            &other_session.raw_session_token,
        ))
        .fetch_one(&pool)
        .await
        .unwrap();
    let unit_no_connect = qrcardapio::application::units::add_unit(
        &pool,
        &other_sess_id,
        &owner_a.account.id,
        qrcardapio::application::establishments::CreateEstablishmentInput {
            name: "NoConnect",
            slug: "mcp-no-conn-unit",
            description: "",
            accent_color: "#D9532F",
        },
    )
    .await
    .unwrap();
    assert_ne!(unit_no_connect.id, est_a);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER));
    let auth_url = Url::parse_with_params(
        &format!("{ORIGIN}/mcp/oauth/authorize"),
        [
            ("client_id", CHATGPT.0),
            ("redirect_uri", CHATGPT.1),
            ("response_type", "code"),
            ("state", "s-sw"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("resource", RESOURCE),
            ("scope", "menu.read"),
        ],
    )
    .unwrap();
    let resp = request(
        &app,
        "GET",
        &format!("{}?{}", auth_url.path(), auth_url.query().unwrap()),
        &[],
        String::new(),
    )
    .await;
    let browser = cookie(&resp, "qr_mcp_browser");
    let location = resp.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let flow_id = location.split_once("?flow=").unwrap().1.to_owned();
    let cookies = format!("{browser}; qr_session={}", owner_a.raw_session_token);
    let page = request(
        &app,
        "GET",
        &location,
        &[("cookie", &cookies)],
        String::new(),
    )
    .await;
    let consent_html = body(page).await;
    assert!(consent_html.contains("name=\"orders_read\""));
    let csrf = field(&consent_html, "name=\"_csrf\" value=\"").to_owned();
    // Switch active unit of owner_a's session to unit_no_connect (lacks Connect and Analytics).
    let sess_id: String = sqlx::query_scalar("SELECT id FROM sessions WHERE token_hash = ?")
        .bind(qrcardapio::infrastructure::security::sha256_hex(
            &owner_a.raw_session_token,
        ))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO session_active_units (session_id, establishment_id, updated_at)
         VALUES (?, ?, datetime('now'))
         ON CONFLICT(session_id) DO UPDATE SET establishment_id = excluded.establishment_id",
    )
    .bind(&sess_id)
    .bind(&unit_no_connect.id)
    .execute(&pool)
    .await
    .unwrap();
    let complete = form(
        &app,
        "/mcp/oauth/consent",
        &[
            ("flow", flow_id.as_str()),
            ("_csrf", csrf.as_str()),
            ("decision", "allow"),
            ("orders_read", "1"),
            ("reports_read", "1"),
        ],
        &cookies,
    )
    .await;
    assert_eq!(complete.status(), StatusCode::OK);
    let html_sw = body(complete).await;
    let query_sw = field(&html_sw, &format!("href=\"{}?", CHATGPT.1)).replace("&#38;", "&");
    let code_sw = Url::parse(&format!("{}?{query_sw}", CHATGPT.1))
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let tok_sw = json_body(code_exchange(&app, CHATGPT, &code_sw, VERIFIER).await).await;
    assert_eq!(tok_sw["scope"], "menu.read");
    sqlx::query("DELETE FROM session_active_units WHERE session_id = ?")
        .bind(&sess_id)
        .execute(&pool)
        .await
        .unwrap();

    // Verify contracts/mcp/connect-tools.json matches live module tools returned by tools/list.
    let contract: serde_json::Value =
        serde_json::from_str(include_str!("../contracts/mcp/connect-tools.json")).unwrap();
    let (code_p, _) = authorize_with_boxes(&app, &owner_a, "menu.read", true, true).await;
    let tok_p = json_body(code_exchange(&app, CHATGPT, &code_p, VERIFIER).await).await;
    let listed_p = json_body(
        rpc(
            &app,
            tok_p["access_token"].as_str().unwrap(),
            "tools/list",
            json!({}),
        )
        .await,
    )
    .await;
    let list_orders_def = listed_p["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "list_orders")
        .unwrap();
    assert_eq!(
        list_orders_def["inputSchema"]["properties"]["state"]["enum"],
        json!([
            "placed",
            "accepted",
            "rejected",
            "preparing",
            "ready",
            "completed",
            "cancelled"
        ])
    );
    assert!(
        list_orders_def["inputSchema"]["properties"]["cursor"]["description"]
            .as_str()
            .unwrap()
            .contains("next_cursor")
    );
    let module_tools: Vec<&serde_json::Value> = listed_p["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| contract.get(t["name"].as_str().unwrap()).is_some())
        .collect();
    assert_eq!(module_tools.len(), contract.as_object().unwrap().len());
    for t in module_tools {
        let name = t["name"].as_str().unwrap();
        let exp = &contract[name];
        assert_eq!(t["annotations"]["readOnlyHint"], exp["read_only"], "{name}");
        assert_eq!(
            t["annotations"]["destructiveHint"], exp["destructive"],
            "{name}"
        );
        assert_eq!(
            t["securitySchemes"],
            json!([{"type": "oauth2", "scopes": [exp["scope"]]}]),
            "{name}"
        );
        assert_eq!(
            t["inputSchema"]
                .get("required")
                .cloned()
                .unwrap_or(json!([])),
            exp["required"],
            "{name}"
        );
        let props: Vec<&String> = t["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(json!(props), exp["properties"], "{name}");
    }
}

#[tokio::test]
async fn tool_privacy_cross_tenant_expiry_and_sales_report_parity() {
    let (_dir, pool, app, cat) = setup_mcp().await;
    let (owner_a, est_a) = owner(&pool, "mcp-priv-a").await;
    let (owner_b, est_b) = owner(&pool, "mcp-priv-b").await;
    grant_module(&pool, &est_a, "connect", &owner_a.account.id, 30).await;
    grant_module(&pool, &est_a, "analytics", &owner_a.account.id, 30).await;
    grant_module(&pool, &est_b, "connect", &owner_b.account.id, 30).await;

    let now = Utc::now();
    let today = local_today(&pool, &est_a, now).await.unwrap().to_string();
    let oid_a = Uuid::now_v7().to_string();
    let pub_a = "0123456789abcdef0123456789abcdef";
    for est in [&est_a, &est_b] {
        sqlx::query(
            "INSERT OR IGNORE INTO catalog_snapshots (establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current)
             VALUES (?, 'external', 1, '0000000000000000000000000000000000000000000000000000000000000000', '{}', ?, 1)",
        )
        .bind(est)
        .bind(now.to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, 1, ?, 'external', 'pickup', 'completed', 1, 'external', 1, 5000, 0, 0, 5000, ?, ?, ?)",
    )
    .bind(&oid_a)
    .bind(pub_a)
    .bind(&est_a)
    .bind(&today)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO connect_external_orders (order_id, establishment_id, external_reference, label, note, created_at)
         VALUES (?, ?, 'EXT-REF-SECRET', 'LABEL-SECRET', 'ORDER-NOTE-SECRET', ?)",
    )
    .bind(&oid_a)
    .bind(&est_a)
    .bind(now.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (establishment_id, local_date, source, orders_created, orders_completed, orders_cancelled, orders_rejected, gross_centavos, refunded_centavos)
         VALUES (?, ?, 'live', 3, 2, 1, 0, 12500, 500)",
    )
    .bind(&est_a)
    .bind(&today)
    .execute(&pool)
    .await
    .unwrap();

    let oid_b = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, 1, ?, 'external', 'pickup', 'placed', 1, 'external', 1, 900, 0, 0, 900, ?, ?, ?)",
    )
    .bind(&oid_b)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(&est_b)
    .bind(&today)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();

    let (code_a, _) = authorize_with_boxes(&app, &owner_a, "menu.read", true, true).await;
    let tok_a = json_body(code_exchange(&app, CHATGPT, &code_a, VERIFIER).await).await;
    let access_a = tok_a["access_token"].as_str().unwrap();

    // Sole connection already has both optional scopes, so no reconnect hint is shown.
    let conn_full_only = body(
        request(
            &app,
            "GET",
            "/dashboard/integrations",
            &[(
                "cookie",
                &format!("qr_session={}", owner_a.raw_session_token),
            )],
            String::new(),
        )
        .await,
    )
    .await;
    assert!(!conn_full_only.contains("mcp.reconnect_for_scopes_hint"));
    assert!(!conn_full_only.contains("mcp.reconnect_for_orders_hint"));
    assert!(!conn_full_only.contains("mcp.reconnect_for_reports_hint"));

    let listed = tool(
        &app,
        access_a,
        "list_orders",
        json!({"from": today, "to": today}),
    )
    .await;
    let listed_str = listed.to_string();
    assert!(listed_str.contains(&oid_a));
    for secret in [
        pub_a,
        "EXT-REF-SECRET",
        "LABEL-SECRET",
        "ORDER-NOTE-SECRET",
        &oid_b,
    ] {
        assert!(!listed_str.contains(secret), "leaked {secret}");
    }

    let detail = tool(&app, access_a, "get_order", json!({"id": oid_a})).await;
    let detail_str = detail.to_string();
    for secret in [pub_a, "EXT-REF-SECRET", "LABEL-SECRET", "ORDER-NOTE-SECRET"] {
        assert!(!detail_str.contains(secret), "leaked {secret}");
    }
    let cross = tool(&app, access_a, "get_order", json!({"id": oid_b})).await;
    assert_eq!(cross["isError"], true);
    assert_eq!(cross["structuredContent"]["code"], "error.not_found");

    // Report totals match /api/v1/reports/sales identically.
    let issued = issue_credential(
        &pool,
        &cat,
        Enforcement::Enforced {
            environment: "sandbox",
        },
        &est_a,
        &owner_a.account.id,
        MemberRole::Owner,
        IssueCredentialInput {
            form_id: None,
            label: "API",
            scopes: &["analytics.read".to_owned()],
            expires_on: None,
        },
        now,
    )
    .await
    .unwrap();
    let api_rep = json_body(
        request(
            &app,
            "GET",
            &format!("/api/v1/reports/sales?from={today}&to={today}"),
            &[(
                "authorization",
                &format!("Bearer {}", issued.plaintext_secret),
            )],
            String::new(),
        )
        .await,
    )
    .await;
    let mcp_rep = tool(
        &app,
        access_a,
        "get_sales_report",
        json!({"from": today, "to": today}),
    )
    .await;
    assert_eq!(mcp_rep["structuredContent"]["totals"], api_rep["totals"]);

    // Invalid period combination returns a helpful detail hint; invalid state is rejected.
    let bad_period = tool(&app, access_a, "get_sales_report", json!({"from": today})).await;
    assert_eq!(bad_period["isError"], true);
    assert!(
        bad_period["structuredContent"]["detail"]
            .as_str()
            .is_some_and(|s| s.contains("from") && s.contains("to") && s.contains("days"))
    );
    let bad_state = tool(&app, access_a, "list_orders", json!({"state": "aceito"})).await;
    assert_eq!(bad_state["isError"], true);

    // When only Analytics expires, get_sales_report returns mcp.analytics_required while list_orders still works.
    sqlx::query(
        "UPDATE entitlement_grants SET ends_on = date('now', '-1 day') WHERE establishment_id = ? AND offer_code = 'analytics'",
    )
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();
    let analytics_exp_res = rpc(
        &app,
        access_a,
        "tools/call",
        json!({"name": "get_sales_report", "arguments": {}}),
    )
    .await;
    assert_eq!(analytics_exp_res.status(), StatusCode::OK);
    assert!(
        analytics_exp_res
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .is_none()
    );
    let analytics_exp = json_body(analytics_exp_res).await;
    assert_eq!(analytics_exp["result"]["isError"], true);
    assert_eq!(
        analytics_exp["result"]["structuredContent"]["code"],
        "mcp.analytics_required"
    );
    let analytics_text = analytics_exp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(analytics_text.contains("QR Analytics"));
    assert!(!analytics_text.contains("cardápio"));

    let still_orders = tool(&app, access_a, "list_orders", json!({})).await;
    assert_ne!(still_orders["isError"], true);

    // After Connect expires, tool calls return HTTP 200 isError with mcp.connect_required and no WWW-Authenticate.
    sqlx::query(
        "UPDATE entitlement_grants SET ends_on = date('now', '-1 day') WHERE establishment_id = ? AND offer_code = 'connect'",
    )
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();
    let expired_res = rpc(
        &app,
        access_a,
        "tools/call",
        json!({"name": "list_orders", "arguments": {}}),
    )
    .await;
    assert_eq!(expired_res.status(), StatusCode::OK);
    assert!(
        expired_res
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .is_none()
    );
    let connect_exp = json_body(expired_res).await;
    assert_eq!(connect_exp["result"]["isError"], true);
    assert_eq!(
        connect_exp["result"]["structuredContent"]["code"],
        "mcp.connect_required"
    );
    let connect_text = connect_exp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(connect_text.contains("QR Connect"));
    assert!(!connect_text.contains("cardápio"));
}
