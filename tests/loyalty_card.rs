//! Stage 3 integration tests: QR Loyalty private customer card links, card page
//! headers/privacy/i18n/tracing redaction, consumer coupon exchanges, idempotency,
//! daily limits, concurrency, rate limits, and entitlement denials.

#[path = "commercial/support.rs"]
mod support;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tower::ServiceExt;
use tracing::instrument::WithSubscriber;
use tracing_subscriber::fmt::format::FmtSpan;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::loyalty::ledger::{
    self, ManualEntryInput, ManualEntryKind, RedeemActor,
};
use qrcardapio::application::loyalty::programs::{self, CreateRewardInput, SaveProgramInput};
use qrcardapio::domain::commercial::catalog;
use qrcardapio::domain::entitlements::OperationalStatus;
use qrcardapio::domain::loyalty::{CARD_TOKEN_LEN, MAX_CARD_REDEMPTIONS_PER_DAY};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{customer_privacy, loyalty_wallets};
use qrcardapio::infrastructure::security::{PasswordService, sha256_hex};
use qrcardapio::rendering::loyalty_card::format_card_date;
use support::{config, post_form};

const ORIGIN: &str = "https://menu.example.test";

async fn setup() -> (TempDir, SqlitePool, Router) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, false);
    let pool = init_pool(&cfg).await.unwrap();
    let app =
        build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(catalog().clone()));
    (dir, pool, app)
}

async fn grant_loyalty(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'loyalty', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'card test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn add_member(pool: &SqlitePool, est_id: &str, email: &str, role: &str) -> AuthSuccess {
    let sess = register_owner(
        pool,
        &PasswordService::new(),
        email,
        "TestPassword123",
        "TestPassword123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, ?, datetime('now'))",
    )
    .bind(est_id)
    .bind(&sess.account.id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    sess
}

async fn insert_customer(
    pool: &SqlitePool,
    est_id: &str,
    name: &str,
    phone: &str,
    email: &str,
) -> String {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, email, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, datetime('now'), datetime('now'))",
    )
    .bind(&id)
    .bind(est_id)
    .bind(name)
    .bind(phone)
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn activate_program(pool: &SqlitePool, est_id: &str, owner_id: &str) {
    programs::save_program(
        pool,
        SaveProgramInput {
            establishment_id: est_id,
            points_per_real: 1,
            min_eligible_centavos: 0,
            expiration_days: 30,
            daily_manual_cap_points: 100_000,
            status: "active",
            actor_account_id: Some(owner_id),
        },
    )
    .await
    .unwrap();
}

async fn body_text(resp: axum::response::Response) -> String {
    String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

fn extract_card_token(html: &str) -> String {
    let marker = "/f/";
    let start = html.find(marker).expect("card link URL in html") + marker.len();
    html[start..start + CARD_TOKEN_LEN].to_owned()
}

fn extract_issued_coupon_code(html: &str) -> String {
    let marker = "<code class=\"lcard-code-value\">";
    let start = html.find(marker).expect("issued coupon code in html") + marker.len();
    html[start..start + 8].to_owned()
}

#[allow(clippy::too_many_arguments)]
async fn post_card_redeem(
    app: &Router,
    token: &str,
    reward_id: &str,
    form_key: &str,
    confirm: bool,
    origin: Option<&str>,
    sec_fetch_site: Option<&str>,
    ip: Ipv4Addr,
) -> axum::response::Response {
    let confirm_part = if confirm { "&confirm=1" } else { "" };
    let body = format!("reward_id={reward_id}&form_key={form_key}{confirm_part}");
    let mut builder = Request::post(format!("/f/{token}/redeem"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(o) = origin {
        builder = builder.header(header::ORIGIN, o);
    }
    if let Some(sfs) = sec_fetch_site {
        builder = builder.header("sec-fetch-site", sfs);
    }
    let mut req = builder.body(Body::from(body)).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((ip, 4444))));
    app.clone().oneshot(req).await.unwrap()
}

async fn get_card(app: &Router, path: &str, ip: Ipv4Addr) -> axum::response::Response {
    let mut req = Request::get(path).body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((ip, 4444))));
    app.clone().oneshot(req).await.unwrap()
}

fn assert_private_card_headers(headers: &axum::http::HeaderMap) {
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(headers["x-robots-tag"], "noindex, nofollow");
}

#[tokio::test]
async fn card_link_lifecycle_rbac_csrf_isolation_closure_and_erasure() {
    let (_dir, pool, app) = setup().await;
    let (owner_a, est_a) = support::owner(&pool, "card-est-a").await;
    let (owner_b, est_b) = support::owner(&pool, "card-est-b").await;
    grant_loyalty(&pool, &est_a, &owner_a.account.id).await;
    grant_loyalty(&pool, &est_b, &owner_b.account.id).await;
    let cashier = add_member(&pool, &est_a, "card-cashier@example.test", "cashier").await;
    let waiter = add_member(&pool, &est_a, "card-waiter@example.test", "waiter").await;

    let cust1 = insert_customer(
        &pool,
        &est_a,
        "Alice Secreta",
        "+5511999991111",
        "alice@secret.test",
    )
    .await;
    let w1 = ledger::enroll_wallet(&pool, &est_a, &cust1, true)
        .await
        .unwrap();
    let cust2 = insert_customer(
        &pool,
        &est_a,
        "Bob Secreto",
        "+5511999992222",
        "bob@secret.test",
    )
    .await;
    let w2 = ledger::enroll_wallet(&pool, &est_a, &cust2, true)
        .await
        .unwrap();

    let create_path = format!("/dashboard/loyalty/wallets/{}/card-link", w1.id);
    let revoke_path = format!("/dashboard/loyalty/wallets/{}/card-link/revoke", w1.id);

    // Invalid CSRF, waiter role, and cross-tenant owner are refused.
    assert_eq!(
        post_form(&app, &owner_a, &create_path, "_csrf=bad".to_string())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_form(
            &app,
            &waiter,
            &create_path,
            format!("_csrf={}", waiter.csrf_token)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_form(
            &app,
            &owner_b,
            &create_path,
            format!("_csrf={}", owner_b.csrf_token)
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_form(
            &app,
            &owner_b,
            &revoke_path,
            format!("_csrf={}", owner_b.csrf_token)
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Owner creates private link: 200 with QR SVG and SHA-256 hash stored only.
    let resp = post_form(
        &app,
        &owner_a,
        &create_path,
        format!("_csrf={}", owner_a.csrf_token),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_private_card_headers(resp.headers());
    let html = body_text(resp).await;
    assert!(html.contains("<svg"), "expected inline QR SVG");
    assert!(
        html.contains("<code id=\"loyalty-issued-card-url\">"),
        "copy target must be <code> for app.js copy handler"
    );
    assert!(html.contains("data-copied-key=\"loyalty_card.copied\""));
    assert!(!html.contains("<input id=\"loyalty-issued-card-url\""));
    assert!(!html.contains("data-copied-label="));
    let token_1 = extract_card_token(&html);
    let stored_hash: String = sqlx::query_scalar(
        "SELECT token_hash FROM loyalty_card_links WHERE wallet_id = ? AND revoked_at IS NULL",
    )
    .bind(&w1.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_hash, sha256_hex(&token_1));
    assert_ne!(stored_hash, token_1);
    assert_eq!(
        get_card(&app, &format!("/f/{token_1}"), Ipv4Addr::new(10, 0, 0, 1))
            .await
            .status(),
        StatusCode::OK
    );

    // Cashier rotates link: previous link becomes 404, only one active row exists.
    let resp2 = post_form(
        &app,
        &cashier,
        &create_path,
        format!("_csrf={}", cashier.csrf_token),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let token_2 = extract_card_token(&body_text(resp2).await);
    assert_ne!(token_1, token_2);
    assert_eq!(
        get_card(&app, &format!("/f/{token_1}"), Ipv4Addr::new(10, 0, 0, 1))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get_card(&app, &format!("/f/{token_2}"), Ipv4Addr::new(10, 0, 0, 1))
            .await
            .status(),
        StatusCode::OK
    );
    let active_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM loyalty_card_links WHERE wallet_id = ? AND revoked_at IS NULL",
    )
    .bind(&w1.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active_count, 1);

    // Cashier revokes link: returns 404 afterwards.
    let rev = post_form(
        &app,
        &cashier,
        &revoke_path,
        format!("_csrf={}", cashier.csrf_token),
    )
    .await;
    assert_eq!(rev.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        get_card(&app, &format!("/f/{token_2}"), Ipv4Addr::new(10, 0, 0, 1))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    // Closing the wallet revokes its active card link.
    let resp3 = post_form(
        &app,
        &owner_a,
        &create_path,
        format!("_csrf={}", owner_a.csrf_token),
    )
    .await;
    let token_3 = extract_card_token(&body_text(resp3).await);
    let mut tx = pool.begin().await.unwrap();
    loyalty_wallets::close_wallet_in(&mut tx, &est_a, &w1.id, &Utc::now().to_rfc3339())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        get_card(&app, &format!("/f/{token_3}"), Ipv4Addr::new(10, 0, 0, 1))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    // LGPD customer erasure revokes active card link and forfeits balance.
    let create_w2 = format!("/dashboard/loyalty/wallets/{}/card-link", w2.id);
    let resp4 = post_form(
        &app,
        &owner_a,
        &create_w2,
        format!("_csrf={}", owner_a.csrf_token),
    )
    .await;
    let token_4 = extract_card_token(&body_text(resp4).await);
    customer_privacy::erase(&pool, &est_a, &cust2, &Utc::now().to_rfc3339())
        .await
        .unwrap();
    assert_eq!(
        get_card(&app, &format!("/f/{token_4}"), Ipv4Addr::new(10, 0, 0, 1))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn card_page_content_expiry_privacy_i18n_and_tracing_redaction() {
    let (dir, pool, app) = setup().await;
    let (owner, est) = support::owner(&pool, "card-view-shop").await;
    grant_loyalty(&pool, &est, &owner.account.id).await;
    activate_program(&pool, &est, &owner.account.id).await;

    let cust = insert_customer(
        &pool,
        &est,
        "Nome Privado Unico",
        "+5511988887777",
        "privado@example.test",
    )
    .await;
    let wallet = ledger::enroll_wallet(&pool, &est, &cust, true)
        .await
        .unwrap();

    // Insert 23 manual credits so we verify only last 20 show up.
    for i in 1..=23 {
        ledger::append_manual_entry(
            &pool,
            ManualEntryInput {
                establishment_id: &est,
                wallet_id: &wallet.id,
                kind: ManualEntryKind::Credit,
                points: 10,
                reason: &format!("Bonus {i}"),
                reverses_entry_id: None,
                idempotency_key: &format!("seed-{i}"),
                actor_account_id: &owner.account.id,
            },
        )
        .await
        .unwrap();
    }
    // Insert one overdue credit lot (already past today), one lot expiring in 5 days,
    // and use a late-evening UTC timestamp (2026-12-27T01:30:00Z = 26/12/2026 22:30 in Sao Paulo).
    let overdue_date = (Utc::now() - Duration::days(3))
        .format("%Y-%m-%d")
        .to_string();
    let soon_date = (Utc::now() + Duration::days(5))
        .format("%Y-%m-%d")
        .to_string();
    sqlx::query(
        "INSERT INTO loyalty_ledger_entries (
            id, establishment_id, wallet_id, seq, kind, points, expires_on, reason, occurred_at
         ) VALUES (?, ?, ?, 24, 'manual_credit', 50, ?, 'old', '2026-12-27T01:30:00Z'),
                  (?, ?, ?, 25, 'manual_credit', 20, ?, 'soon', '2026-12-27T01:30:00Z')",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&wallet.id)
    .bind(&overdue_date)
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&wallet.id)
    .bind(&soon_date)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE loyalty_wallets SET balance_points = 300, next_seq = 26 WHERE id = ?")
        .bind(&wallet.id)
        .execute(&pool)
        .await
        .unwrap();

    // Active rewards: redeemable coupon (50 pts), expensive coupon (500 pts), product (15 pts).
    let coupon_ok = programs::create_reward(
        &pool,
        CreateRewardInput {
            establishment_id: &est,
            kind: "coupon",
            name: "Cupom Dez",
            name_en: "Ten Off",
            name_es: "Diez Menos",
            cost_points: 50,
            product_id: None,
            coupon_value_centavos: Some(1_000),
            coupon_value_bps: None,
            coupon_valid_days: 30,
        },
    )
    .await
    .unwrap();
    programs::create_reward(
        &pool,
        CreateRewardInput {
            establishment_id: &est,
            kind: "coupon",
            name: "Cupom Grande",
            name_en: "Big Coupon",
            name_es: "Cupón Grande",
            cost_points: 500,
            product_id: None,
            coupon_value_bps: Some(2_000),
            coupon_value_centavos: None,
            coupon_valid_days: 30,
        },
    )
    .await
    .unwrap();
    programs::create_reward(
        &pool,
        CreateRewardInput {
            establishment_id: &est,
            kind: "product",
            name: "Cafe Expresso",
            name_en: "Espresso",
            name_es: "Café Expreso",
            cost_points: 15,
            product_id: None,
            coupon_value_centavos: None,
            coupon_value_bps: None,
            coupon_valid_days: 30,
        },
    )
    .await
    .unwrap();
    // Create one active valid coupon redemption (50 pts). Effective balance = 300 - 50(overdue) - 50(redeemed) = 200.
    ledger::redeem_reward(&pool, &est, &wallet.id, &coupon_ok, &owner.account.id)
        .await
        .unwrap();

    let created = post_form(
        &app,
        &owner,
        &format!("/dashboard/loyalty/wallets/{}/card-link", wallet.id),
        format!("_csrf={}", owner.csrf_token),
    )
    .await;
    let token = extract_card_token(&body_text(created).await);

    // With a single subscriber alive, tracing asks only the thread that first reaches a span whether
    // anyone listens, and a parallel test would answer "no" for all. A second one avoids that.
    let _second_subscriber = tracing::Dispatch::new(tracing_subscriber::registry());
    let log_path = dir.path().join("card-trace.log");
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .with_span_events(FmtSpan::NEW)
        .with_writer(std::fs::File::create(&log_path).unwrap())
        .finish();

    let (pt_html, en_html, es_html, theme_res, missing_res) = async {
        let pt = get_card(
            &app,
            &format!("/f/{token}?lang=pt-BR"),
            Ipv4Addr::new(10, 0, 1, 1),
        )
        .await;
        assert_eq!(pt.status(), StatusCode::OK);
        assert_private_card_headers(pt.headers());
        let csp = pt.headers()["content-security-policy"].to_str().unwrap();
        assert!(csp.contains("script-src 'self'"));
        assert!(csp.contains("style-src 'self'"));

        let en = get_card(
            &app,
            &format!("/f/{token}?lang=en"),
            Ipv4Addr::new(10, 0, 1, 1),
        )
        .await;
        let es = get_card(
            &app,
            &format!("/f/{token}?lang=es"),
            Ipv4Addr::new(10, 0, 1, 1),
        )
        .await;
        let theme = get_card(
            &app,
            &format!("/f/{token}/theme.css"),
            Ipv4Addr::new(10, 0, 1, 1),
        )
        .await;
        let missing = get_card(
            &app,
            "/f/unknown-secret-card-token-value-1234567890",
            Ipv4Addr::new(10, 0, 1, 1),
        )
        .await;
        let unmatched = get_card(
            &app,
            "/f/unmatched-token-secret/extra",
            Ipv4Addr::new(10, 0, 1, 1),
        )
        .await;
        assert_eq!(unmatched.status(), StatusCode::NOT_FOUND);
        (
            body_text(pt).await,
            body_text(en).await,
            body_text(es).await,
            theme,
            missing,
        )
    }
    .with_subscriber(subscriber)
    .await;

    assert!(
        !pt_html.contains("style=\""),
        "strict CSP forbids inline styles"
    );
    assert!(
        pt_html.contains("200 pts"),
        "overdue lot excluded from visible balance: {pt_html}"
    );
    let soon_pt = format_card_date(&soon_date, Locale::PtBr);
    let soon_en = format_card_date(&soon_date, Locale::En);
    assert!(
        pt_html.contains(&soon_pt),
        "expected localized next expiry date {soon_pt}"
    );
    assert!(
        en_html.contains(&soon_en),
        "expected localized EN expiry date {soon_en}"
    );
    assert!(
        pt_html.contains("26/12/2026 22:30") && !pt_html.contains("01:30 UTC"),
        "card history must convert UTC timestamp into program time zone"
    );
    assert!(es_html.contains("26/12/2026 22:30"));
    assert!(en_html.contains("26 Dec 2026, 22:30"));
    assert!(pt_html.contains(&format!("/f/{token}?lang=pt-BR")));
    assert!(pt_html.contains(&format!("/f/{token}?lang=en")));
    assert!(pt_html.contains(&format!("/f/{token}?lang=es")));
    assert!(pt_html.contains(&format!("action=\"/f/{token}/redeem?lang=pt-BR\"")));
    assert!(pt_html.contains("20 pts"), "expected next expiry amount");
    assert!(
        pt_html.contains("300 pts"),
        "missing points for 500pt reward should be 300 pts"
    );
    assert!(pt_html.contains("Peça no balcão"));
    assert!(en_html.contains("Ask at the counter"));
    assert!(es_html.contains("Pídelo en el mostrador"));
    assert!(pt_html.contains("Cupom Dez"));
    assert!(
        pt_html.contains("#26") && !pt_html.contains("#5 "),
        "should display only last 20 entries"
    );
    for pii in [
        "Nome Privado Unico",
        "+5511988887777",
        "privado@example.test",
    ] {
        assert!(!pt_html.contains(pii), "PII leaked on card page: {pii}");
    }

    assert_eq!(theme_res.status(), StatusCode::OK);
    assert_private_card_headers(theme_res.headers());
    let theme_css = body_text(theme_res).await;
    assert!(theme_css.contains("--brand-accent"));

    assert_eq!(missing_res.status(), StatusCode::NOT_FOUND);
    assert_private_card_headers(missing_res.headers());

    let log_output = std::fs::read_to_string(log_path).unwrap();
    assert!(log_output.contains("/f/{token}"), "{log_output}");
    assert!(log_output.contains("<unmatched>"), "{log_output}");
    for secret in [
        token.as_str(),
        "unknown-secret-card-token-value-1234567890",
        "unmatched-token-secret",
    ] {
        assert!(
            !log_output.contains(secret),
            "token leaked to logs: {secret}"
        );
    }
}

#[tokio::test]
async fn card_redeem_rules_idempotency_origin_daily_limit_concurrency_and_denials() {
    let (_dir, pool, app) = setup().await;
    let (owner, est) = support::owner(&pool, "card-redeem-shop").await;
    grant_loyalty(&pool, &est, &owner.account.id).await;
    activate_program(&pool, &est, &owner.account.id).await;

    let cust = insert_customer(&pool, &est, "Cliente", "+5511977776666", "").await;
    let wallet = ledger::enroll_wallet(&pool, &est, &cust, true)
        .await
        .unwrap();
    ledger::append_manual_entry(
        &pool,
        ManualEntryInput {
            establishment_id: &est,
            wallet_id: &wallet.id,
            kind: ManualEntryKind::Credit,
            points: 100,
            reason: "initial",
            reverses_entry_id: None,
            idempotency_key: "init-1",
            actor_account_id: &owner.account.id,
        },
    )
    .await
    .unwrap();

    let coupon_rw = programs::create_reward(
        &pool,
        CreateRewardInput {
            establishment_id: &est,
            kind: "coupon",
            name: "Desconto",
            name_en: "Discount",
            name_es: "Descuento",
            cost_points: 10,
            product_id: None,
            coupon_value_centavos: Some(500),
            coupon_value_bps: None,
            coupon_valid_days: 15,
        },
    )
    .await
    .unwrap();
    let product_rw = programs::create_reward(
        &pool,
        CreateRewardInput {
            establishment_id: &est,
            kind: "product",
            name: "Suco",
            name_en: "Juice",
            name_es: "Jugo",
            cost_points: 10,
            product_id: None,
            coupon_value_centavos: None,
            coupon_value_bps: None,
            coupon_valid_days: 15,
        },
    )
    .await
    .unwrap();

    let created = post_form(
        &app,
        &owner,
        &format!("/dashboard/loyalty/wallets/{}/card-link", wallet.id),
        format!("_csrf={}", owner.csrf_token),
    )
    .await;
    let token = extract_card_token(&body_text(created).await);

    // Missing confirmation, foreign Origin, Origin: null without same-origin/absent Sec-Fetch-Site,
    // uppercase Origin: NULL, cross-site Sec-Fetch-Site, and product reward refused.
    assert_eq!(
        post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            false,
            Some(ORIGIN),
            None,
            Ipv4Addr::new(10, 1, 0, 1)
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some("https://evil.example"),
            None,
            Ipv4Addr::new(10, 1, 0, 2)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    for bad_sfs in [Some("cross-site"), Some("same-site"), Some("none")] {
        assert_eq!(
            post_card_redeem(
                &app,
                &token,
                &coupon_rw,
                &Uuid::new_v4().to_string(),
                true,
                Some("null"),
                bad_sfs,
                Ipv4Addr::new(10, 1, 0, 7)
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some("NULL"),
            Some("same-origin"),
            Ipv4Addr::new(10, 1, 0, 8)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some(ORIGIN),
            Some("cross-site"),
            Ipv4Addr::new(10, 1, 0, 3)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_card_redeem(
            &app,
            &token,
            &product_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some(ORIGIN),
            None,
            Ipv4Addr::new(10, 1, 0, 4)
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // First exchange uses Origin: null + Sec-Fetch-Site: same-origin (real browser no-referrer behavior).
    // Result hides language picker and replay returns the exact same derived code & snapshot without debiting again.
    let key1 = Uuid::new_v4().to_string();
    let ok = post_card_redeem(
        &app,
        &token,
        &coupon_rw,
        &key1,
        true,
        Some("null"),
        Some("same-origin"),
        Ipv4Addr::new(10, 1, 0, 5),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    let ok_html = body_text(ok).await;
    let code = extract_issued_coupon_code(&ok_html);
    assert_eq!(code.len(), 8);
    assert!(
        !ok_html.contains("class=\"lang-picker\""),
        "language picker must be hidden when issued coupon code is displayed"
    );
    assert!(
        !ok_html.contains("#cupom="),
        "unpublished storefront should not render store link"
    );

    // Mutate reward after exchange to confirm replay still uses snapshot value.
    sqlx::query("UPDATE loyalty_rewards SET coupon_value_centavos = 9900 WHERE id = ?")
        .bind(&coupon_rw)
        .execute(&pool)
        .await
        .unwrap();

    // Replay with Origin: null and absent Sec-Fetch-Site (older browsers) succeeds and re-shows derived code.
    let replay = post_card_redeem(
        &app,
        &token,
        &coupon_rw,
        &key1,
        true,
        Some("null"),
        None,
        Ipv4Addr::new(10, 1, 0, 5),
    )
    .await;
    assert_eq!(replay.status(), StatusCode::OK);
    let replay_html = body_text(replay).await;
    assert_eq!(extract_issued_coupon_code(&replay_html), code);
    assert!(replay_html.contains("5,00"));
    assert!(replay_html.contains("Nenhum ponto novo foi descontado"));

    // Spanish POST result keeps ?lang=es even with Accept-Language: pt-BR, and GET /redeem redirects cleanly.
    let es_req = {
        let mut r = Request::post(format!("/f/{token}/redeem?lang=es"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ACCEPT_LANGUAGE, "pt-BR")
            .header(header::ORIGIN, "null")
            .header("sec-fetch-site", "same-origin")
            .body(Body::from(format!(
                "reward_id={coupon_rw}&form_key={key1}&confirm=1"
            )))
            .unwrap();
        r.extensions_mut().insert(ConnectInfo(SocketAddr::from((
            Ipv4Addr::new(10, 1, 0, 9),
            4444,
        ))));
        r
    };
    let es_res = app.clone().oneshot(es_req).await.unwrap();
    assert_eq!(es_res.status(), StatusCode::OK);
    let es_post_html = body_text(es_res).await;
    assert!(es_post_html.contains("No se descontaron puntos adicionales"));
    assert!(!es_post_html.contains("class=\"lang-picker\""));

    let redir_en = get_card(
        &app,
        &format!("/f/{token}/redeem?lang=en"),
        Ipv4Addr::new(10, 1, 0, 10),
    )
    .await;
    assert_eq!(redir_en.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        redir_en.headers()[header::LOCATION],
        format!("/f/{token}?lang=en")
    );
    let redir_bad = get_card(
        &app,
        &format!("/f/{token}/redeem?lang=../../evil"),
        Ipv4Addr::new(10, 1, 0, 10),
    )
    .await;
    assert_eq!(redir_bad.status(), StatusCode::SEE_OTHER);
    assert_eq!(redir_bad.headers()[header::LOCATION], format!("/f/{token}"));
    let not_a_token = get_card(&app, "/f/x%0Ay/redeem", Ipv4Addr::new(10, 1, 0, 10)).await;
    assert_eq!(not_a_token.status(), StatusCode::NOT_FOUND);

    // Reusing key1 for another reward returns 409.
    assert_eq!(
        post_card_redeem(
            &app,
            &token,
            &product_rw,
            &key1,
            true,
            Some(ORIGIN),
            None,
            Ipv4Addr::new(10, 1, 0, 6)
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 4 more succeed (reaching 5/day); 6th hits daily limit (409).
    for i in 2..=5 {
        let r = post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some(ORIGIN),
            None,
            Ipv4Addr::new(10, 1, 1, i),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
    }
    let sixth = post_card_redeem(
        &app,
        &token,
        &coupon_rw,
        &Uuid::new_v4().to_string(),
        true,
        Some(ORIGIN),
        None,
        Ipv4Addr::new(10, 1, 1, 6),
    )
    .await;
    assert_eq!(sixth.status(), StatusCode::CONFLICT);
    assert_eq!(
        loyalty_wallets::get_wallet(&pool, &est, &wallet.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        50
    );

    // Concurrent exchanges on a second wallet with balance for only 1 reward: 1 succeeds, 1 conflicts.
    let cust2 = insert_customer(&pool, &est, "Cliente2", "+5511966665555", "").await;
    let w2 = ledger::enroll_wallet(&pool, &est, &cust2, true)
        .await
        .unwrap();
    ledger::append_manual_entry(
        &pool,
        ManualEntryInput {
            establishment_id: &est,
            wallet_id: &w2.id,
            kind: ManualEntryKind::Credit,
            points: 10,
            reason: "exact",
            reverses_entry_id: None,
            idempotency_key: "exact-1",
            actor_account_id: &owner.account.id,
        },
    )
    .await
    .unwrap();
    let created2 = post_form(
        &app,
        &owner,
        &format!("/dashboard/loyalty/wallets/{}/card-link", w2.id),
        format!("_csrf={}", owner.csrf_token),
    )
    .await;
    let token2 = extract_card_token(&body_text(created2).await);
    let barrier = Arc::new(Barrier::new(2));
    let mut set = JoinSet::new();
    for idx in 0..2u8 {
        let app_c = app.clone();
        let t_c = token2.clone();
        let rw_c = coupon_rw.clone();
        let b_c = barrier.clone();
        set.spawn(async move {
            b_c.wait().await;
            post_card_redeem(
                &app_c,
                &t_c,
                &rw_c,
                &Uuid::new_v4().to_string(),
                true,
                Some(ORIGIN),
                None,
                Ipv4Addr::new(10, 2, 0, idx + 1),
            )
            .await
            .status()
        });
    }
    let mut statuses = Vec::new();
    while let Some(res) = set.join_next().await {
        statuses.push(res.unwrap());
    }
    statuses.sort();
    assert_eq!(statuses, vec![StatusCode::OK, StatusCode::CONFLICT]);
    assert_eq!(
        loyalty_wallets::get_wallet(&pool, &est, &w2.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        0
    );

    // Suspended establishment: GET stays 200 read-only, POST redeem returns 403.
    sqlx::query(
        "INSERT INTO establishment_operational_states (establishment_id, status, reason, changed_by_account_id, changed_at)
         VALUES (?, ?, 'test suspension', ?, datetime('now'))",
    )
    .bind(&est)
    .bind(OperationalStatus::SuspendedAdmin.as_str())
    .bind(&owner.account.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        get_card(&app, &format!("/f/{token}"), Ipv4Addr::new(10, 3, 0, 1))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some(ORIGIN),
            None,
            Ipv4Addr::new(10, 3, 0, 2)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("DELETE FROM establishment_operational_states WHERE establishment_id = ?")
        .bind(&est)
        .execute(&pool)
        .await
        .unwrap();

    // Expired grant: GET stays 200 read-only, POST redeem returns 403.
    sqlx::query("UPDATE entitlement_grants SET starts_on = date('now', '-5 day'), ends_on = date('now', '-1 day') WHERE establishment_id = ?")
        .bind(&est)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        get_card(&app, &format!("/f/{token}"), Ipv4Addr::new(10, 3, 1, 1))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some(ORIGIN),
            None,
            Ipv4Addr::new(10, 3, 1, 2)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // Restore active grant, fulfill the first redemption, and confirm replaying key1 no longer returns the code.
    sqlx::query("UPDATE entitlement_grants SET starts_on = date('now', '-1 day'), ends_on = date('now', '+30 day') WHERE establishment_id = ?")
        .bind(&est)
        .execute(&pool)
        .await
        .unwrap();
    let red1_id: String = sqlx::query_scalar(
        "SELECT id FROM loyalty_redemptions WHERE establishment_id = ? AND wallet_id = ? ORDER BY created_at ASC LIMIT 1",
    )
    .bind(&est)
    .bind(&wallet.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    ledger::fulfill_redemption(&pool, &est, &red1_id)
        .await
        .unwrap();
    let replay_used = post_card_redeem(
        &app,
        &token,
        &coupon_rw,
        &key1,
        true,
        Some("null"),
        Some("same-origin"),
        Ipv4Addr::new(10, 1, 0, 11),
    )
    .await;
    assert_eq!(replay_used.status(), StatusCode::OK);
    assert!(!body_text(replay_used).await.contains(&code));

    // Rate limits per IP: GET 60/min, POST redeem 10/min. A place comes back every 1 s and 6 s, so
    // a slow machine gets as many more as the time that the requests took.
    let get_ip = Ipv4Addr::new(10, 4, 0, 1);
    let started = Instant::now();
    let mut opened = 0;
    loop {
        let status = get_card(&app, &format!("/f/{token}"), get_ip)
            .await
            .status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
        assert_eq!(status, StatusCode::OK);
        opened += 1;
        assert!(
            opened <= 60 + started.elapsed().as_secs().min(60),
            "{opened}"
        );
    }
    assert!(opened >= 60, "{opened}");

    let post_ip = Ipv4Addr::new(10, 4, 0, 2);
    let started = Instant::now();
    let mut asked = 0;
    loop {
        let res = post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some(ORIGIN),
            None,
            post_ip,
        )
        .await;
        if res.status() == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
        asked += 1;
        assert!(
            asked <= 10 + (started.elapsed().as_secs() / 6).min(10),
            "{asked}"
        );
    }
    assert!(asked >= 10, "{asked}");
}

#[tokio::test]
async fn revoked_link_race_post_expiry_revoke_and_delivery_gate_on_store_button() {
    let (_dir, pool, app) = setup().await;
    let (owner, est) = support::owner(&pool, "card-gates-shop").await;
    grant_loyalty(&pool, &est, &owner.account.id).await;
    activate_program(&pool, &est, &owner.account.id).await;
    let waiter = add_member(&pool, &est, "card-gates-waiter@example.test", "waiter").await;

    let cust = insert_customer(&pool, &est, "Cliente Gate", "+5511955554444", "").await;
    let wallet = ledger::enroll_wallet(&pool, &est, &cust, true)
        .await
        .unwrap();
    ledger::append_manual_entry(
        &pool,
        ManualEntryInput {
            establishment_id: &est,
            wallet_id: &wallet.id,
            kind: ManualEntryKind::Credit,
            points: 50,
            reason: "seed",
            reverses_entry_id: None,
            idempotency_key: "gate-seed",
            actor_account_id: &owner.account.id,
        },
    )
    .await
    .unwrap();
    let coupon_rw = programs::create_reward(
        &pool,
        CreateRewardInput {
            establishment_id: &est,
            kind: "coupon",
            name: "Desconto Gate",
            name_en: "Gate Discount",
            name_es: "Descuento Gate",
            cost_points: 10,
            product_id: None,
            coupon_value_centavos: Some(500),
            coupon_value_bps: None,
            coupon_valid_days: 15,
        },
    )
    .await
    .unwrap();

    // Published storefront WITHOUT Delivery grant must NOT expose store or #cupom= button on card.
    sqlx::query(
        "INSERT INTO storefronts (establishment_id, status, updated_at)
         VALUES (?, 'published', datetime('now'))",
    )
    .bind(&est)
    .execute(&pool)
    .await
    .unwrap();

    let create_path = format!("/dashboard/loyalty/wallets/{}/card-link", wallet.id);
    let revoke_path = format!("/dashboard/loyalty/wallets/{}/card-link/revoke", wallet.id);
    let created = post_form(
        &app,
        &owner,
        &create_path,
        format!("_csrf={}", owner.csrf_token),
    )
    .await;
    let token = extract_card_token(&body_text(created).await);
    let card_no_delivery =
        body_text(get_card(&app, &format!("/f/{token}"), Ipv4Addr::new(10, 5, 0, 1)).await).await;
    assert!(!card_no_delivery.contains("/s/card-gates-shop/"));
    let redeem_no_delivery = body_text(
        post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some("null"),
            Some("same-origin"),
            Ipv4Addr::new(10, 5, 0, 1),
        )
        .await,
    )
    .await;
    assert!(!redeem_no_delivery.contains("#cupom="));

    // With an active Delivery grant, both links appear.
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'delivery', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'gate test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&owner.account.id)
    .execute(&pool)
    .await
    .unwrap();
    let card_with_delivery =
        body_text(get_card(&app, &format!("/f/{token}"), Ipv4Addr::new(10, 5, 0, 2)).await).await;
    assert!(card_with_delivery.contains("/s/card-gates-shop/"));
    let redeem_with_delivery = body_text(
        post_card_redeem(
            &app,
            &token,
            &coupon_rw,
            &Uuid::new_v4().to_string(),
            true,
            Some("null"),
            Some("same-origin"),
            Ipv4Addr::new(10, 5, 0, 2),
        )
        .await,
    )
    .await;
    assert!(redeem_with_delivery.contains("#cupom="));

    // Revoking link while write lock wins before redeem_reward_as rejects with NotFound and spends 0 points.
    let link_id: String = sqlx::query_scalar(
        "SELECT id FROM loyalty_card_links WHERE wallet_id = ? AND revoked_at IS NULL",
    )
    .bind(&wallet.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let bal_before = loyalty_wallets::get_wallet(&pool, &est, &wallet.id)
        .await
        .unwrap()
        .unwrap()
        .balance_points;
    let red_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM loyalty_redemptions WHERE wallet_id = ?")
            .bind(&wallet.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("UPDATE loyalty_card_links SET revoked_at = datetime('now') WHERE id = ?")
        .bind(&link_id)
        .execute(&pool)
        .await
        .unwrap();
    let race_err = ledger::redeem_reward_as(
        &pool,
        &est,
        &wallet.id,
        &coupon_rw,
        RedeemActor::ConsumerCard {
            link_id: &link_id,
            form_key: "revoked-race-form-key-1234",
            daily_limit: MAX_CARD_REDEMPTIONS_PER_DAY,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(race_err.i18n_key(), "loyalty_card.error.not_found");
    assert_eq!(
        loyalty_wallets::get_wallet(&pool, &est, &wallet.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        bal_before
    );
    let red_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM loyalty_redemptions WHERE wallet_id = ?")
            .bind(&wallet.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(red_after, red_before);

    // Owner can still see revoke button and revoke an active link while suspended and while expired;
    // create/replace form stays hidden in both states, and waiter stays forbidden.
    let tok_susp = extract_card_token(
        &body_text(
            post_form(
                &app,
                &owner,
                &create_path,
                format!("_csrf={}", owner.csrf_token),
            )
            .await,
        )
        .await,
    );
    sqlx::query(
        "INSERT INTO establishment_operational_states (establishment_id, status, reason, changed_by_account_id, changed_at)
         VALUES (?, ?, 'test suspension', ?, datetime('now'))",
    )
    .bind(&est)
    .bind(OperationalStatus::SuspendedAdmin.as_str())
    .bind(&owner.account.id)
    .execute(&pool)
    .await
    .unwrap();
    let wallet_susp_html = body_text(
        app.clone()
            .oneshot(
                Request::get(format!("/dashboard/loyalty/wallets/{}", wallet.id))
                    .header(
                        header::COOKIE,
                        format!("qr_session={}", owner.raw_session_token),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(wallet_susp_html.contains(&revoke_path));
    assert!(!wallet_susp_html.contains(&format!("action=\"{create_path}\"")));
    assert_eq!(
        post_form(
            &app,
            &waiter,
            &revoke_path,
            format!("_csrf={}", waiter.csrf_token),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_form(
            &app,
            &owner,
            &revoke_path,
            format!("_csrf={}", owner.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        get_card(&app, &format!("/f/{tok_susp}"), Ipv4Addr::new(10, 5, 0, 3))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("DELETE FROM establishment_operational_states WHERE establishment_id = ?")
        .bind(&est)
        .execute(&pool)
        .await
        .unwrap();

    let tok_exp = extract_card_token(
        &body_text(
            post_form(
                &app,
                &owner,
                &create_path,
                format!("_csrf={}", owner.csrf_token),
            )
            .await,
        )
        .await,
    );
    sqlx::query("UPDATE entitlement_grants SET starts_on = date('now', '-5 day'), ends_on = date('now', '-1 day') WHERE establishment_id = ? AND offer_code = 'loyalty'")
        .bind(&est)
        .execute(&pool)
        .await
        .unwrap();
    let wallet_exp_html = body_text(
        app.clone()
            .oneshot(
                Request::get(format!("/dashboard/loyalty/wallets/{}", wallet.id))
                    .header(
                        header::COOKIE,
                        format!("qr_session={}", owner.raw_session_token),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(wallet_exp_html.contains(&revoke_path));
    assert!(!wallet_exp_html.contains(&format!("action=\"{create_path}\"")));
    assert_eq!(
        post_form(
            &app,
            &owner,
            &revoke_path,
            format!("_csrf={}", owner.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        get_card(&app, &format!("/f/{tok_exp}"), Ipv4Addr::new(10, 5, 0, 4))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}
