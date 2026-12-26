//! Integration tests for unpaired kitchen screens (pairing codes, device cookie/CSRF,
//! station/dispatch authorization, last_seen throttling, station disconnect, device history)
//! and the sold-out toggle (availability-only channel snapshots, clean vs dirty menu republish).

#[path = "kitchen_devices/after_changes.rs"]
mod after_changes;
#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::delivery::publishing::{PublicationKind, publish_storefront};
use qrcardapio::application::kitchen::availability;
use qrcardapio::application::kitchen::devices;
use qrcardapio::application::kitchen::revisions::KitchenRevisions;
use qrcardapio::application::kitchen::stations::{self, StationInput};
use qrcardapio::application::kitchen::tickets::{self, TransitionItemInput};
use qrcardapio::application::publishing::publish_establishment;
use qrcardapio::domain::commerce::business_hours::CommercialSettings;
use qrcardapio::domain::commerce::state_machine::{Actor, PreparationState};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::{MemberRole, OperationalStatus};
use qrcardapio::domain::kitchen::devices::{
    DEVICE_COOKIE_NAME, MAX_DEVICES_PER_EST, derive_device_csrf, is_valid_pairing_code_format,
    normalize_pairing_code,
};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{
    business_hours, catalog_snapshots, entitlements, kitchen_tickets,
};
use support::*;

fn kitchen_catalog(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "kitchen" {
            m.lifecycle = lifecycle;
        }
    }
    cat
}

async fn setup(lifecycle: Lifecycle) -> (TempDir, SqlitePool, AppState, Router) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let cat = kitchen_catalog(lifecycle);
    let state = AppState::new(cfg, pool.clone()).with_commercial_catalog(cat);
    let app = build_router(state.clone());
    (dir, pool, state, app)
}

async fn grant_module(
    pool: &SqlitePool,
    est_id: &str,
    offer_code: &str,
    grant_kind: &str,
    starts_offset: &str,
    ends_offset: &str,
    grantor_id: &str,
) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, ?,
                   date('now', ?), date('now', ?), 'kitchen test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(offer_code)
    .bind(grant_kind)
    .bind(starts_offset)
    .bind(ends_offset)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn grant_kitchen(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    grant_module(
        pool,
        est_id,
        "kitchen",
        "internal_preview",
        "-1 day",
        "+30 day",
        grantor_id,
    )
    .await;
}

async fn attach_role(pool: &SqlitePool, est_id: &str, account_id: &str, role: &str) {
    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(account_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, ?, datetime('now'))",
    )
    .bind(est_id)
    .bind(account_id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
}

fn session_cookie(sess: &qrcardapio::application::auth::AuthSuccess) -> String {
    format!("qr_session={}", sess.raw_session_token)
}

fn device_cookie(raw_token: &str) -> String {
    format!("{DEVICE_COOKIE_NAME}={raw_token}")
}

fn encode_form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", k, v.replace(' ', "+").replace(':', "%3A")))
        .collect::<Vec<_>>()
        .join("&")
}

fn post_form_with_cookie(
    uri: &str,
    cookie: &str,
    origin: Option<&str>,
    pairs: &[(&str, &str)],
) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if !cookie.is_empty() {
        builder = builder.header(header::COOKIE, cookie);
    }
    if let Some(orig) = origin {
        builder = builder.header(header::ORIGIN, orig);
    }
    builder.body(Body::from(encode_form(pairs))).unwrap()
}

fn extract_cookie_value(res: &axum::response::Response, name: &str) -> Option<(String, String)> {
    for val in res.headers().get_all(header::SET_COOKIE) {
        let s = val.to_str().ok()?;
        let prefix = format!("{name}=");
        if let Some(rest) = s.strip_prefix(&prefix) {
            let value = rest.split(';').next()?.to_owned();
            return Some((value, s.to_owned()));
        }
    }
    None
}

async fn body_text(res: axum::response::Response) -> String {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn seed_category_and_product(
    pool: &SqlitePool,
    est_id: &str,
    name: &str,
    price_centavos: i64,
) -> (String, String) {
    let cat_id = Uuid::now_v7().to_string();
    let prod_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
         VALUES (?, ?, 'Burgers', 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&cat_id)
    .bind(est_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO products (
            id, establishment_id, category_id, name, price_centavos,
            position, is_available, is_visible, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 1, 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&prod_id)
    .bind(est_id)
    .bind(&cat_id)
    .bind(name)
    .bind(price_centavos)
    .execute(pool)
    .await
    .unwrap();
    (cat_id, prod_id)
}

#[tokio::test]
async fn device_pairing_isolation_csrf_history_last_seen_and_disconnect() {
    let (_dir, pool, state, app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "dev-kds").await;
    let (other_sess, other_est) = owner(&pool, "dev-other").await;
    let (cook_sess, _) = owner(&pool, "dev-cook").await;
    attach_role(&pool, &est_id, &cook_sess.account.id, "kitchen_operator").await;
    grant_kitchen(&pool, &est_id, &owner_sess.account.id).await;
    grant_kitchen(&pool, &other_est, &other_sess.account.id).await;

    let grill_id = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Chapa",
            is_default: true,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 0,
        },
    )
    .await
    .unwrap();
    let bar_id = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Bar",
            is_default: false,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 1,
        },
    )
    .await
    .unwrap();

    // kitchen_operator cannot add screens.
    let denied = app
        .clone()
        .oneshot(post_form_with_cookie(
            "/dashboard/kitchen/devices",
            &session_cookie(&cook_sess),
            None,
            &[
                ("_csrf", &cook_sess.csrf_token),
                ("name", "Cook Screen"),
                ("target", &format!("station:{grill_id}")),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    // Name > 40 chars rejected.
    let long_name = "x".repeat(41);
    let bad_name = app
        .clone()
        .oneshot(post_form_with_cookie(
            "/dashboard/kitchen/devices",
            &session_cookie(&owner_sess),
            None,
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("name", &long_name),
                ("target", &format!("station:{grill_id}")),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(bad_name.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Add screen via HTTP: shows 8-char code once, stores hash only.
    let created = app
        .clone()
        .oneshot(post_form_with_cookie(
            "/dashboard/kitchen/devices",
            &session_cookie(&owner_sess),
            None,
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("name", "Tela Chapa"),
                ("target", &format!("station:{grill_id}")),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    assert_eq!(
        created.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert_eq!(
        created.headers().get("x-robots-tag").unwrap(),
        "noindex, nofollow"
    );
    let html = body_text(created).await;
    let code_start = html.find("<code class=\"kds-pairing-code\">").unwrap();
    let code_rest = &html[code_start + "<code class=\"kds-pairing-code\">".len()..];
    let formatted_code = &code_rest[..code_rest.find("</code>").unwrap()];
    let raw_code = normalize_pairing_code(formatted_code);
    assert!(is_valid_pairing_code_format(&raw_code));

    // Plaintext code is never stored in DB and disappears on GET /settings.
    let stored_hash: Option<String> = sqlx::query_scalar(
        "SELECT pairing_code_hash FROM kitchen_devices WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_ne!(stored_hash.as_deref(), Some(raw_code.as_str()));
    assert_ne!(stored_hash.as_deref(), Some(formatted_code));
    let settings_body =
        body_text(get(&app, &owner_sess, "/dashboard/kitchen/settings").await).await;
    assert!(!settings_body.contains(formatted_code));

    let device_id: String =
        sqlx::query_scalar("SELECT id FROM kitchen_devices WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Cross-tenant cannot rename, renew code, or disconnect device (exact 404, row unchanged).
    let dev_before: (String, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT name, pairing_code_hash, token_hash, revoked_at FROM kitchen_devices WHERE id = ?",
    )
    .bind(&device_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    for path in [
        format!("/dashboard/kitchen/devices/{device_id}/rename"),
        format!("/dashboard/kitchen/devices/{device_id}/new-code"),
        format!("/dashboard/kitchen/devices/{device_id}/disconnect"),
    ] {
        let res = app
            .clone()
            .oneshot(post_form_with_cookie(
                &path,
                &session_cookie(&other_sess),
                None,
                &[("_csrf", &other_sess.csrf_token), ("name", "Hijack")],
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let dev_after: (String, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT name, pairing_code_hash, token_hash, revoked_at FROM kitchen_devices WHERE id = ?",
    )
    .bind(&device_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dev_before, dev_after);

    // "New code" invalidates the previous code.
    let issued2 = devices::regenerate_code(&pool, &est_id, &device_id)
        .await
        .unwrap();
    let old_code_res = app
        .clone()
        .oneshot(post_form_with_cookie(
            "/kitchen/pair",
            "",
            Some("https://menu.example.test"),
            &[("code", formatted_code)],
        ))
        .await
        .unwrap();
    assert_eq!(old_code_res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let old_err_html = body_text(old_code_res).await;

    // Cross-origin and Origin: null POST /kitchen/pair rejected with 403.
    for bad_origin in ["https://evil.example", "null"] {
        let cross_origin = app
            .clone()
            .oneshot(post_form_with_cookie(
                "/kitchen/pair",
                "",
                Some(bad_origin),
                &[("code", &issued2.code)],
            ))
            .await
            .unwrap();
        assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN, "{bad_origin}");
    }

    // Concurrent pairing with the same valid code: exactly 1 succeeds, 1 fails with same message.
    let (r1, r2) = tokio::join!(
        app.clone().oneshot(post_form_with_cookie(
            "/kitchen/pair",
            "",
            Some("https://menu.example.test"),
            &[("code", &issued2.code)],
        )),
        app.clone().oneshot(post_form_with_cookie(
            "/kitchen/pair",
            "",
            Some("https://menu.example.test"),
            &[("code", &issued2.code)],
        )),
    );
    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    let (winner, loser) = if r1.status() == StatusCode::SEE_OTHER {
        (r1, r2)
    } else {
        (r2, r1)
    };
    assert_eq!(winner.status(), StatusCode::SEE_OTHER);
    assert_eq!(winner.headers()[header::LOCATION], "/kitchen/screen");
    assert_eq!(loser.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let loser_html = body_text(loser).await;
    let invalid_msg = "Código inválido, já usado ou expirado.";
    assert!(old_err_html.contains(invalid_msg));
    assert!(loser_html.contains(invalid_msg));

    // Verify cookie flags and hashed token at rest.
    let (raw_token, set_cookie) = extract_cookie_value(&winner, DEVICE_COOKIE_NAME).unwrap();
    assert!(raw_token.len() >= 43);
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(set_cookie.contains("Secure"));
    assert!(set_cookie.contains("Path=/kitchen"));
    assert!(set_cookie.contains("Max-Age=15552000"));
    assert!(!set_cookie.contains("Domain="));
    let stored_token_hash: String =
        sqlx::query_scalar("SELECT token_hash FROM kitchen_devices WHERE id = ?")
            .bind(&device_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(stored_token_hash, raw_token);

    // Seed tickets on BOTH grill and bar stations.
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = pool.begin().await.unwrap();
    let grill_ticket = kitchen_tickets::insert_ticket_with_items_in(
        &mut tx,
        kitchen_tickets::NewTicket {
            establishment_id: &est_id,
            station_id: &grill_id,
            order_id: None,
            order_number: None,
            source: "manual",
            label: "Mesa Chapa",
            notes: "",
            priority: 0,
            promised_at: None,
            created_at: &now_iso,
        },
        &[kitchen_tickets::NewTicketItem {
            order_item_id: None,
            product_id: None,
            item_name: "Picanha",
            quantity: 1,
            notes: "",
        }],
    )
    .await
    .unwrap()
    .unwrap();
    kitchen_tickets::insert_ticket_with_items_in(
        &mut tx,
        kitchen_tickets::NewTicket {
            establishment_id: &est_id,
            station_id: &bar_id,
            order_id: None,
            order_number: None,
            source: "manual",
            label: "Mesa Bar",
            notes: "",
            priority: 0,
            promised_at: None,
            created_at: &now_iso,
        },
        &[kitchen_tickets::NewTicketItem {
            order_item_id: None,
            product_id: None,
            item_name: "Suco Secreto Bar",
            quantity: 1,
            notes: "",
        }],
    )
    .await
    .unwrap()
    .unwrap();
    tx.commit().await.unwrap();

    let grill_item_id: String =
        sqlx::query_scalar("SELECT id FROM kitchen_ticket_items WHERE ticket_id = ?")
            .bind(&grill_ticket)
            .fetch_one(&pool)
            .await
            .unwrap();
    let bar_item_id: String = sqlx::query_scalar(
        "SELECT i.id FROM kitchen_ticket_items i JOIN kitchen_tickets t ON t.id = i.ticket_id WHERE t.station_id = ?",
    )
    .bind(&bar_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Screen shows its station only, sends Referrer-Policy: same-origin, loads panel-controls.css before kitchen.css, and has ETag / 304 polling.
    let screen = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen")
                .header(header::COOKIE, device_cookie(&raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(screen.status(), StatusCode::OK);
    assert_eq!(screen.headers()[header::REFERRER_POLICY], "same-origin");
    let screen_html = body_text(screen).await;
    assert!(screen_html.contains("Picanha"));
    assert!(!screen_html.contains("Suco Secreto Bar"));
    assert!(screen_html.contains("data-kds-offline-banner"));
    let panel_pos = screen_html
        .find("/static/css/panel-controls.css")
        .expect("screen loads panel-controls.css");
    let kitchen_pos = screen_html
        .find("/static/css/kitchen.css")
        .expect("screen loads kitchen.css");
    assert!(panel_pos < kitchen_pos);

    let board = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen/board")
                .header(header::COOKIE, device_cookie(&raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(board.status(), StatusCode::OK);
    let etag = board.headers()[header::ETAG].to_str().unwrap().to_owned();
    let not_mod = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen/board")
                .header(header::COOKIE, device_cookie(&raw_token))
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

    // last_seen_at is not updated when polled within 60 seconds, and updates after 60 seconds.
    let seen_before: String =
        sqlx::query_scalar("SELECT last_seen_at FROM kitchen_devices WHERE id = ?")
            .bind(&device_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let _ = devices::authenticate_screen(&pool, &raw_token)
        .await
        .unwrap();
    let seen_after: String =
        sqlx::query_scalar("SELECT last_seen_at FROM kitchen_devices WHERE id = ?")
            .bind(&device_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(seen_before, seen_after);
    let old_seen = (Utc::now() - Duration::seconds(65)).to_rfc3339();
    sqlx::query("UPDATE kitchen_devices SET last_seen_at = ? WHERE id = ?")
        .bind(&old_seen)
        .bind(&device_id)
        .execute(&pool)
        .await
        .unwrap();
    let _ = devices::authenticate_screen(&pool, &raw_token)
        .await
        .unwrap();
    let seen_refreshed: String =
        sqlx::query_scalar("SELECT last_seen_at FROM kitchen_devices WHERE id = ?")
            .bind(&device_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(seen_refreshed, old_seen);

    // Pair page sends no-store, noindex, Referrer-Policy: same-origin, and loads panel-controls.css before kitchen.css.
    let pair_get = app
        .clone()
        .oneshot(Request::get("/kitchen/pair").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(pair_get.status(), StatusCode::OK);
    assert_eq!(pair_get.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(pair_get.headers()["x-robots-tag"], "noindex, nofollow");
    assert_eq!(pair_get.headers()[header::REFERRER_POLICY], "same-origin");
    let pair_html = body_text(pair_get).await;
    let pair_panel_pos = pair_html
        .find("/static/css/panel-controls.css")
        .expect("pair loads panel-controls.css");
    let pair_kitchen_pos = pair_html
        .find("/static/css/kitchen.css")
        .expect("pair loads kitchen.css");
    assert!(pair_panel_pos < pair_kitchen_pos);

    // Alert acknowledgment works on the device's station and returns 404 on another station.
    let grill_alert_id = Uuid::now_v7().to_string();
    let bar_alert_id = Uuid::now_v7().to_string();
    let bar_ticket_id: String =
        sqlx::query_scalar("SELECT id FROM kitchen_tickets WHERE station_id = ? LIMIT 1")
            .bind(&bar_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    for (aid, tid) in [
        (&grill_alert_id, &grill_ticket),
        (&bar_alert_id, &bar_ticket_id),
    ] {
        sqlx::query(
            "INSERT INTO kitchen_delay_alerts (id, establishment_id, ticket_id, kind, triggered_at)
             VALUES (?, ?, ?, 'warn', datetime('now'))",
        )
        .bind(aid)
        .bind(&est_id)
        .bind(tid)
        .execute(&pool)
        .await
        .unwrap();
    }
    let dev_csrf_ack = derive_device_csrf(&raw_token);
    let own_ack = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/kitchen/screen/alerts/{grill_alert_id}/acknowledge"),
            &device_cookie(&raw_token),
            Some("https://menu.example.test"),
            &[("_csrf", &dev_csrf_ack)],
        ))
        .await
        .unwrap();
    assert_eq!(own_ack.status(), StatusCode::SEE_OTHER);
    // Cross-station ack redirects back to /kitchen/screen with error flash and leaves alert unacknowledged.
    let cross_ack = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/kitchen/screen/alerts/{bar_alert_id}/acknowledge"),
            &device_cookie(&raw_token),
            Some("https://menu.example.test"),
            &[("_csrf", &dev_csrf_ack)],
        ))
        .await
        .unwrap();
    assert_eq!(cross_ack.status(), StatusCode::SEE_OTHER);
    assert_eq!(cross_ack.headers()[header::LOCATION], "/kitchen/screen");
    let cross_ack_flash = cross_ack.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(
        cross_ack_flash.contains("err%3Aerror.not_found")
            || cross_ack_flash.contains("err:error.not_found")
    );
    let bar_ack_at: Option<String> =
        sqlx::query_scalar("SELECT acknowledged_at FROM kitchen_delay_alerts WHERE id = ?")
            .bind(&bar_alert_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(bar_ack_at.is_none());

    // Sec-Fetch-Site: cross-site is refused on device POSTs.
    let sfs_denied = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/kitchen/screen/alerts/{grill_alert_id}/acknowledge"
            ))
            .header(header::COOKIE, device_cookie(&raw_token))
            .header("sec-fetch-site", "cross-site")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(encode_form(&[("_csrf", &dev_csrf_ack)])))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sfs_denied.status(), StatusCode::FORBIDDEN);

    // Device cannot access /dashboard pages (redirects to /login).
    let dash = app
        .clone()
        .oneshot(
            Request::get("/dashboard/kitchen")
                .header(header::COOKIE, device_cookie(&raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dash.status(), StatusCode::SEE_OTHER);
    assert_eq!(dash.headers()[header::LOCATION], "/login");

    // Device CSRF refuses session CSRF, wrong CSRF, cross-origin, and Origin: null POSTs.
    let dev_csrf = derive_device_csrf(&raw_token);
    for (origin, csrf) in [
        (
            Some("https://menu.example.test"),
            owner_sess.csrf_token.as_str(),
        ),
        (Some("https://menu.example.test"), "wrong-csrf"),
        (Some("https://evil.example"), dev_csrf.as_str()),
        (Some("null"), dev_csrf.as_str()),
    ] {
        let res = app
            .clone()
            .oneshot(post_form_with_cookie(
                &format!("/kitchen/screen/items/{grill_item_id}/transition"),
                &device_cookie(&raw_token),
                origin,
                &[("_csrf", csrf), ("to", "in_progress"), ("version", "1")],
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }

    // Device cannot transition another station's item or cancel its own item: redirects back to /kitchen/screen with flash.
    let other_station = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/kitchen/screen/items/{bar_item_id}/transition"),
            &device_cookie(&raw_token),
            Some("https://menu.example.test"),
            &[
                ("_csrf", &dev_csrf),
                ("to", "in_progress"),
                ("version", "1"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(other_station.status(), StatusCode::SEE_OTHER);
    assert_eq!(other_station.headers()[header::LOCATION], "/kitchen/screen");
    let other_flash = other_station.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap();
    assert!(
        other_flash.contains("err%3Aerror.not_found")
            || other_flash.contains("err:error.not_found")
    );
    let bar_state_check: (String, i64) =
        sqlx::query_as("SELECT state, version FROM kitchen_ticket_items WHERE id = ?")
            .bind(&bar_item_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(bar_state_check, ("queued".to_owned(), 1));

    let cancel_attempt = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/kitchen/screen/items/{grill_item_id}/transition"),
            &device_cookie(&raw_token),
            Some("https://menu.example.test"),
            &[("_csrf", &dev_csrf), ("to", "cancelled"), ("version", "1")],
        ))
        .await
        .unwrap();
    assert_eq!(cancel_attempt.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        cancel_attempt.headers()[header::LOCATION],
        "/kitchen/screen"
    );
    let cancel_flash = cancel_attempt.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap();
    assert!(
        cancel_flash.contains("err%3Akitchen.error.state_conflict")
            || cancel_flash.contains("err:kitchen.error.state_conflict")
    );

    // Valid device transitions through handed_off record device attribution with NULL account id.
    for (ver, to) in [(1, "in_progress"), (2, "ready"), (3, "handed_off")] {
        let res = app
            .clone()
            .oneshot(post_form_with_cookie(
                &format!("/kitchen/screen/items/{grill_item_id}/transition"),
                &device_cookie(&raw_token),
                Some("https://menu.example.test"),
                &[
                    ("_csrf", &dev_csrf),
                    ("to", to),
                    ("version", &ver.to_string()),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }
    let null_accounts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM kitchen_ticket_transitions
         WHERE ticket_id = ? AND actor_account_id IS NULL AND actor_role = 'kitchen_operator'",
    )
    .bind(&grill_ticket)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(null_accounts, 3);
    let device_links: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM kitchen_ticket_transition_devices
         WHERE establishment_id = ? AND device_id = ? AND device_name_snapshot = 'Tela Chapa'",
    )
    .bind(&est_id)
    .bind(&device_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(device_links, 3);

    // History on /dashboard/kitchen shows the screen name.
    let board_html = body_text(get(&app, &owner_sess, "/dashboard/kitchen").await).await;
    assert!(board_html.contains("Tela Chapa"));

    // Rename screen and re-pair replaces previous token.
    let renamed = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/devices/{device_id}/rename"),
            &session_cookie(&owner_sess),
            None,
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("name", "Chapa Principal"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(renamed.status(), StatusCode::SEE_OTHER);
    let issued3 = devices::regenerate_code(&pool, &est_id, &device_id)
        .await
        .unwrap();
    let paired3 = devices::pair_screen(&pool, &issued3.code).await.unwrap();
    let old_poll = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen/board")
                .header(header::COOKIE, device_cookie(&raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_poll.status(), StatusCode::UNAUTHORIZED);

    // Disconnect takes effect on the very next request.
    let disc = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/devices/{device_id}/disconnect"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(disc.status(), StatusCode::SEE_OTHER);
    let after_disc = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen")
                .header(header::COOKIE, device_cookie(&paired3.raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_disc.status(), StatusCode::SEE_OTHER);
    assert_eq!(after_disc.headers()[header::LOCATION], "/kitchen/pair");

    let after_disc_poll = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen/board")
                .header(header::COOKIE, device_cookie(&paired3.raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_disc_poll.status(), StatusCode::UNAUTHORIZED);

    // Native form POST from a disconnected device clears cookie and redirects to /kitchen/pair.
    let after_disc_post = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/kitchen/screen/items/{grill_item_id}/transition"),
            &device_cookie(&paired3.raw_token),
            Some("https://menu.example.test"),
            &[
                ("_csrf", &derive_device_csrf(&paired3.raw_token)),
                ("to", "in_progress"),
                ("version", "1"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(after_disc_post.status(), StatusCode::SEE_OTHER);
    assert_eq!(after_disc_post.headers()[header::LOCATION], "/kitchen/pair");

    // Expired pairing code gives the exact same message.
    let issued_exp = devices::regenerate_code(&pool, &est_id, &device_id)
        .await
        .unwrap();
    let past = (Utc::now() - Duration::minutes(1)).to_rfc3339();
    sqlx::query("UPDATE kitchen_devices SET pairing_code_expires_at = ? WHERE id = ?")
        .bind(&past)
        .bind(&device_id)
        .execute(&pool)
        .await
        .unwrap();
    let exp_res = app
        .clone()
        .oneshot(post_form_with_cookie(
            "/kitchen/pair",
            "",
            Some("https://menu.example.test"),
            &[("code", &issued_exp.code)],
        ))
        .await
        .unwrap();
    assert_eq!(exp_res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body_text(exp_res).await.contains(invalid_msg));

    // Deactivating a station disconnects its screens immediately; default and ticketed stations cannot be deleted.
    let default_del = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/stations/{grill_id}/delete"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(default_del.status(), StatusCode::CONFLICT);
    let ticketed_del = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/stations/{bar_id}/delete"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(ticketed_del.status(), StatusCode::CONFLICT);
    // Deactivating a station with an open ticket is refused with 409; once closed, deactivation disconnects its screens.
    let bar_code = devices::create_screen(&pool, &est_id, "Tela Bar", &format!("station:{bar_id}"))
        .await
        .unwrap();
    let bar_paired = devices::pair_screen(&pool, &bar_code.code).await.unwrap();
    let deact_open = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/stations/{bar_id}/deactivate"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(deact_open.status(), StatusCode::CONFLICT);
    // Cancel the open bar ticket so bar can be deactivated.
    tickets::transition_item(
        &pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &est_id,
            item_id: &bar_item_id,
            to_state: PreparationState::Cancelled,
            expected_version: 1,
            actor: Actor::Owner,
            actor_account_id: Some(&owner_sess.account.id),
        },
    )
    .await
    .unwrap();
    let deact = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/stations/{bar_id}/deactivate"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(deact.status(), StatusCode::SEE_OTHER);
    let bar_poll = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen/board")
                .header(header::COOKIE, device_cookie(&bar_paired.raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bar_poll.status(), StatusCode::UNAUTHORIZED);

    // Inactive station cannot become default, receive a routing rule, or receive a manual ticket.
    let (cat_id, prod_id) = seed_category_and_product(&pool, &est_id, "Drink", 900).await;
    let inactive_default = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/stations/{bar_id}/default"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(inactive_default.status(), StatusCode::CONFLICT);
    let inactive_rule = app
        .clone()
        .oneshot(post_form_with_cookie(
            "/dashboard/kitchen/routing",
            &session_cookie(&owner_sess),
            None,
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("station_id", &bar_id),
                ("product_id", &prod_id),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(inactive_rule.status(), StatusCode::CONFLICT);
    let inactive_manual = app
        .clone()
        .oneshot(post_form_with_cookie(
            "/dashboard/kitchen/tickets",
            &session_cookie(&owner_sess),
            None,
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("station_id", &bar_id),
                ("item_name", "Suco"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(inactive_manual.status(), StatusCode::CONFLICT);
    let _ = cat_id;

    // Reactivating bar restores it so its screen can receive a new code again.
    let react = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/stations/{bar_id}/activate"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(react.status(), StatusCode::SEE_OTHER);
    let bar_dev_id: String = sqlx::query_scalar(
        "SELECT id FROM kitchen_devices WHERE establishment_id = ? AND station_id = ? LIMIT 1",
    )
    .bind(&est_id)
    .bind(&bar_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let _ = devices::regenerate_code(&pool, &est_id, &bar_dev_id)
        .await
        .unwrap();

    // Deleting a station without tickets disconnects its screens immediately.
    let cold_id = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Fria",
            is_default: false,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 2,
        },
    )
    .await
    .unwrap();
    let cold_code =
        devices::create_screen(&pool, &est_id, "Tela Fria", &format!("station:{cold_id}"))
            .await
            .unwrap();
    let cold_paired = devices::pair_screen(&pool, &cold_code.code).await.unwrap();
    let del_res = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/stations/{cold_id}/delete"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(del_res.status(), StatusCode::SEE_OTHER);
    let cold_poll = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen/board")
                .header(header::COOKIE, device_cookie(&cold_paired.raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cold_poll.status(), StatusCode::UNAUTHORIZED);

    // Enforce max 20 non-revoked devices per establishment (disconnected screens free a slot).
    let active_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM kitchen_devices WHERE establishment_id = ? AND revoked_at IS NULL",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut created_ids = Vec::new();
    for idx in active_count..MAX_DEVICES_PER_EST {
        let issued = devices::create_screen(&pool, &est_id, &format!("Screen {idx}"), "dispatch")
            .await
            .unwrap();
        created_ids.push(issued.device_id);
    }
    let over_limit = devices::create_screen(&pool, &est_id, "Screen 21", "dispatch")
        .await
        .unwrap_err();
    assert_eq!(over_limit.i18n_key(), "kitchen.error.device_limit");
    // Disconnecting one active screen frees a slot and settings displays the active count (19/20).
    devices::disconnect_screen(&pool, &est_id, &created_ids[0])
        .await
        .unwrap();
    let settings_after_disc =
        body_text(get(&app, &owner_sess, "/dashboard/kitchen/settings").await).await;
    assert!(settings_after_disc.contains("(19/20)"));
    let replacement = devices::create_screen(&pool, &est_id, "Screen Replacement", "dispatch")
        .await
        .unwrap();
    assert!(!replacement.device_id.is_empty());
    // Reviving the disconnected screen while 20 are active hits device_limit.
    let revive_blocked = devices::regenerate_code(&pool, &est_id, &created_ids[0])
        .await
        .unwrap_err();
    assert_eq!(revive_blocked.i18n_key(), "kitchen.error.device_limit");
    // Disconnecting another screen lets the first one be revived (clearing revoked_at).
    devices::disconnect_screen(&pool, &est_id, &replacement.device_id)
        .await
        .unwrap();
    devices::regenerate_code(&pool, &est_id, &created_ids[0])
        .await
        .unwrap();
    let revived_at: Option<String> =
        sqlx::query_scalar("SELECT revoked_at FROM kitchen_devices WHERE id = ?")
            .bind(&created_ids[0])
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(revived_at.is_none());

    // Ensure AppState wasn't dropped early.
    let _ = state.kitchen_revisions.dispatch_current(&est_id);
}

#[tokio::test]
async fn sold_out_updates_channels_idempotently_and_protects_dirty_menu_drafts() {
    let (_dir, pool, state, app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "sold-kds").await;
    let (other_sess, other_est) = owner(&pool, "sold-other").await;
    let (waiter_sess, _) = owner(&pool, "sold-waiter").await;
    attach_role(&pool, &est_id, &waiter_sess.account.id, "waiter").await;
    grant_kitchen(&pool, &est_id, &owner_sess.account.id).await;
    grant_module(
        &pool,
        &est_id,
        "menu",
        "courtesy",
        "-1 day",
        "+30 day",
        &owner_sess.account.id,
    )
    .await;

    let (_, prod_id) = seed_category_and_product(&pool, &est_id, "X-Bacon", 2500).await;
    let (_, other_prod) = seed_category_and_product(&pool, &other_est, "Foreign", 1000).await;
    let station_id = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Chapa",
            is_default: true,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 0,
        },
    )
    .await
    .unwrap();

    // Publish ordering channel snapshots (storefront, table, counter) and public menu.
    let now_iso = Utc::now().to_rfc3339();
    for channel in ["storefront", "table", "counter"] {
        catalog_snapshots::publish(&pool, &est_id, channel, &now_iso)
            .await
            .unwrap();
    }
    publish_establishment(&pool, &state.config, &state.publish_locks, &est_id)
        .await
        .unwrap();

    // Seed a ticket with one product item and one free-text manual item to verify UI controls.
    let mut tx = pool.begin().await.unwrap();
    kitchen_tickets::insert_ticket_with_items_in(
        &mut tx,
        kitchen_tickets::NewTicket {
            establishment_id: &est_id,
            station_id: &station_id,
            order_id: None,
            order_number: None,
            source: "manual",
            label: "Mesa 2",
            notes: "",
            priority: 0,
            promised_at: None,
            created_at: &now_iso,
        },
        &[
            kitchen_tickets::NewTicketItem {
                order_item_id: None,
                product_id: Some(&prod_id),
                item_name: "X-Bacon",
                quantity: 1,
                notes: "",
            },
            kitchen_tickets::NewTicketItem {
                order_item_id: None,
                product_id: None,
                item_name: "Recado livre",
                quantity: 1,
                notes: "",
            },
        ],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let display_before = body_text(
        get(
            &app,
            &owner_sess,
            &format!("/dashboard/kitchen/display/{station_id}"),
        )
        .await,
    )
    .await;
    assert_eq!(display_before.matches("data-soldout-confirm=").count(), 1);
    assert!(!display_before.contains("Esgotados agora"));

    // Seed an already-placed order item to verify sold-out never mutates existing orders.
    let existing_order_id = Uuid::now_v7().to_string();
    let existing_item_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, business_date, order_number,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, '2026-12-26', 1, 'delivery', 'delivery', 'accepted', 1, 'storefront', 1,
                   2500, 0, 0, 2500, ?, ?, ?)",
    )
    .bind(&existing_order_id)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(&est_id)
    .bind(&now_iso)
    .bind(&now_iso)
    .bind(&now_iso)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_items (
            id, establishment_id, order_id, position, product_id,
            name, name_en, name_es, base_price_centavos,
            unit_price_centavos, quantity, line_total_centavos
         ) VALUES (?, ?, ?, 1, ?, 'X-Bacon', '', '', 2500, 2500, 1, 2500)",
    )
    .bind(&existing_item_id)
    .bind(&est_id)
    .bind(&existing_order_id)
    .bind(&prod_id)
    .execute(&pool)
    .await
    .unwrap();

    // Waiter cannot toggle availability (403).
    let waiter_denied = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/products/{prod_id}/availability"),
            &session_cookie(&waiter_sess),
            None,
            &[("_csrf", &waiter_sess.csrf_token), ("available", "0")],
        ))
        .await
        .unwrap();
    assert_eq!(waiter_denied.status(), StatusCode::FORBIDDEN);

    // Cross-tenant product id returns 404.
    let foreign = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/products/{other_prod}/availability"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token), ("available", "0")],
        ))
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);

    // Missing CSRF returns 403.
    let bad_csrf = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/products/{prod_id}/availability"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", "bad"), ("available", "0")],
        ))
        .await
        .unwrap();
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);

    // Pair a screen and mark product sold out from the paired screen while menu is CLEAN.
    let issued = devices::create_screen(
        &pool,
        &est_id,
        "Tela Sold",
        &format!("station:{station_id}"),
    )
    .await
    .unwrap();
    let paired = devices::pair_screen(&pool, &issued.code).await.unwrap();
    let dev_csrf = derive_device_csrf(&paired.raw_token);

    let sold_out_res = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/kitchen/screen/products/{prod_id}/availability"),
            &device_cookie(&paired.raw_token),
            Some("https://menu.example.test"),
            &[("_csrf", &dev_csrf), ("available", "0")],
        ))
        .await
        .unwrap();
    assert_eq!(sold_out_res.status(), StatusCode::SEE_OTHER);

    let avail: i64 = sqlx::query_scalar("SELECT is_available FROM products WHERE id = ?")
        .bind(&prod_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(avail, 0);

    // Already-placed order item stays unchanged and "Esgotados agora" lists X-Bacon.
    let (item_name, item_price): (String, i64) =
        sqlx::query_as("SELECT name, unit_price_centavos FROM order_items WHERE id = ?")
            .bind(&existing_item_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(item_name, "X-Bacon");
    assert_eq!(item_price, 2500);
    let display_sold_out = body_text(
        get(
            &app,
            &owner_sess,
            &format!("/dashboard/kitchen/display/{station_id}"),
        )
        .await,
    )
    .await;
    assert!(display_sold_out.contains("Esgotados agora"));
    assert!(display_sold_out.contains("Disponível novamente"));

    // All three ordering channels got availability-only version 2.
    for channel in ["storefront", "table", "counter"] {
        let snap = catalog_snapshots::current(&pool, &est_id, channel)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snap.version, 2, "{channel}");
        assert!(
            !snap
                .decode()
                .unwrap()
                .product(&prod_id)
                .unwrap()
                .is_available
        );
    }

    // Menu had no unpublished changes, so it auto-republished to version 2.
    let (pub_ver, dirty): (i64, bool) = sqlx::query_as(
        "SELECT published_version, has_unpublished_changes FROM establishments WHERE id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pub_ver, 2);
    assert!(!dirty);

    // Repeating sold-out=0 succeeds and creates NO new snapshot or menu version.
    let repeat = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/kitchen/screen/products/{prod_id}/availability"),
            &device_cookie(&paired.raw_token),
            Some("https://menu.example.test"),
            &[("_csrf", &dev_csrf), ("available", "0")],
        ))
        .await
        .unwrap();
    assert_eq!(repeat.status(), StatusCode::SEE_OTHER);
    for channel in ["storefront", "table", "counter"] {
        let snap = catalog_snapshots::current(&pool, &est_id, channel)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snap.version, 2, "{channel} unchanged");
    }
    let pub_ver_after: i64 =
        sqlx::query_scalar("SELECT published_version FROM establishments WHERE id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pub_ver_after, 2);

    // Make a draft edit on the menu (change price + name without publishing).
    sqlx::query("UPDATE products SET price_centavos = 9999, name = 'DRAFT EDIT' WHERE id = ?")
        .bind(&prod_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE establishments SET has_unpublished_changes = 1 WHERE id = ?")
        .bind(&est_id)
        .execute(&pool)
        .await
        .unwrap();

    // Bring product back via dashboard: updates channels WITHOUT publishing draft edit,
    // keeps has_unpublished_changes = 1, and flashes pending notice.
    let restore = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/products/{prod_id}/availability"),
            &session_cookie(&owner_sess),
            None,
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("available", "1"),
                (
                    "return_to",
                    &format!("/dashboard/kitchen/display/{station_id}"),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(restore.status(), StatusCode::SEE_OTHER);
    let flash_cookie = restore.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(flash_cookie.contains("kitchen.flash.availability_menu_pending"));

    // Channels updated to version 3 with is_available=true, keeping original price 2500 (not 9999!).
    for channel in ["storefront", "table", "counter"] {
        let snap = catalog_snapshots::current(&pool, &est_id, channel)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snap.version, 3, "{channel}");
        let content = snap.decode().unwrap();
        let prod = content.product(&prod_id).unwrap();
        assert!(prod.is_available);
        assert_eq!(prod.price_centavos, 2500);
        assert_eq!(prod.name, "X-Bacon");
    }

    // Menu stayed at version 2 with dirty flag set.
    let (pub_ver_dirty, still_dirty): (i64, bool) = sqlx::query_as(
        "SELECT published_version, has_unpublished_changes FROM establishments WHERE id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pub_ver_dirty, 2);
    assert!(still_dirty);

    // Suspended establishment refuses sold-out and redirects back to /kitchen/screen with error flash.
    let mut tx = pool.begin().await.unwrap();
    entitlements::set_operational_status(
        &mut tx,
        &est_id,
        OperationalStatus::SuspendedAdmin.as_str(),
        "test",
        &owner_sess.account.id,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let suspended = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/kitchen/screen/products/{prod_id}/availability"),
            &device_cookie(&paired.raw_token),
            Some("https://menu.example.test"),
            &[("_csrf", &dev_csrf), ("available", "0")],
        ))
        .await
        .unwrap();
    assert_eq!(suspended.status(), StatusCode::SEE_OTHER);
    assert_eq!(suspended.headers()[header::LOCATION], "/kitchen/screen");
    let susp_flash = suspended.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(
        susp_flash.contains("err%3Aerror.establishment_suspended")
            || susp_flash.contains("err:error.establishment_suspended")
    );
    let still_avail: i64 = sqlx::query_scalar("SELECT is_available FROM products WHERE id = ?")
        .bind(&prod_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(still_avail, 1);
    let _ = other_sess;
}

#[tokio::test]
async fn sold_out_checks_menu_publish_rebuilds_storefront_and_handles_draft_drift() {
    let (_dir, pool, state, app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "sold-drift").await;
    grant_kitchen(&pool, &est_id, &owner_sess.account.id).await;
    // Menu grant EXPIRED yesterday; delivery grant ACTIVE.
    grant_module(
        &pool,
        &est_id,
        "menu",
        "courtesy",
        "-30 day",
        "-1 day",
        &owner_sess.account.id,
    )
    .await;
    grant_module(
        &pool,
        &est_id,
        "delivery",
        "internal_preview",
        "-1 day",
        "+30 day",
        &owner_sess.account.id,
    )
    .await;

    let (_, prod_id) = seed_category_and_product(&pool, &est_id, "X-Salada", 2200).await;
    let station_id = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Chapa",
            is_default: true,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 0,
        },
    )
    .await
    .unwrap();

    // Publish menu, storefront (with pickup enabled), table, and counter.
    let settings = CommercialSettings {
        pickup: true,
        time_zone: "America/Manaus".to_owned(),
        ..CommercialSettings::default()
    };
    business_hours::save_settings(&pool, &est_id, &settings)
        .await
        .unwrap();
    let now_iso = Utc::now().to_rfc3339();
    for channel in ["table", "counter"] {
        catalog_snapshots::publish(&pool, &est_id, channel, &now_iso)
            .await
            .unwrap();
    }
    publish_storefront(
        &pool,
        &state.config,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.publish_locks,
        &est_id,
        MemberRole::Owner,
        PublicationKind::Manual,
    )
    .await
    .unwrap();
    publish_establishment(&pool, &state.config, &state.publish_locks, &est_id)
        .await
        .unwrap();

    // Two tickets with the same product must use distinct item ids in data-soldout-confirm.
    let mut tx = pool.begin().await.unwrap();
    for label in ["Mesa 1", "Mesa 2"] {
        kitchen_tickets::insert_ticket_with_items_in(
            &mut tx,
            kitchen_tickets::NewTicket {
                establishment_id: &est_id,
                station_id: &station_id,
                order_id: None,
                order_number: None,
                source: "manual",
                label,
                notes: "",
                priority: 0,
                promised_at: None,
                created_at: &now_iso,
            },
            &[kitchen_tickets::NewTicketItem {
                order_item_id: None,
                product_id: Some(&prod_id),
                item_name: "X-Salada",
                quantity: 1,
                notes: "",
            }],
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let board_html = body_text(
        get(
            &app,
            &owner_sess,
            &format!("/dashboard/kitchen/display/{station_id}/board"),
        )
        .await,
    )
    .await;
    let first_marker = board_html.find("data-soldout-confirm=\"").unwrap();
    let first_id = &board_html[first_marker + "data-soldout-confirm=\"".len()..];
    let first_id = &first_id[..first_id.find('"').unwrap()];
    let second_marker = board_html[first_marker + 22..]
        .find("data-soldout-confirm=\"")
        .unwrap()
        + first_marker
        + 22;
    let second_id = &board_html[second_marker + "data-soldout-confirm=\"".len()..];
    let second_id = &second_id[..second_id.find('"').unwrap()];
    assert_ne!(first_id, second_id);

    // Switch product OFF in the dashboard WITHOUT publishing (draft=0, channels=1).
    let board_etag_before = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{station_id}/board"))
                .header(header::COOKIE, session_cookie(&owner_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let toggle_res = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/products/{prod_id}/toggle"),
            &session_cookie(&owner_sess),
            None,
            &[("_csrf", &owner_sess.csrf_token)],
        ))
        .await
        .unwrap();
    assert_eq!(toggle_res.status(), StatusCode::SEE_OTHER);

    // Dashboard toggle MUST bump kitchen revisions so the board returns 200 with a new ETag.
    let after_toggle = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{station_id}/board"))
                .header(header::COOKIE, session_cookie(&owner_sess))
                .header(header::IF_NONE_MATCH, &board_etag_before)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_toggle.status(), StatusCode::OK);
    let after_toggle_html = body_text(after_toggle).await;
    // Button MUST remain visible because ordering snapshots still sell X-Salada, AND it appears in "Esgotados agora".
    assert!(after_toggle_html.contains("data-soldout-confirm="));
    assert!(after_toggle_html.contains("Esgotados agora"));

    // Mark sold out in kitchen: updates all 3 channels, rebuilds static storefront (keeping embedded catalog_version == current snapshot),
    // and SKIPS public menu republish because menu contract expired!
    let sold_res = app
        .clone()
        .oneshot(post_form_with_cookie(
            &format!("/dashboard/kitchen/products/{prod_id}/availability"),
            &session_cookie(&owner_sess),
            None,
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("available", "0"),
                (
                    "return_to",
                    &format!("/dashboard/kitchen/display/{station_id}"),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(sold_res.status(), StatusCode::SEE_OTHER);
    assert!(
        sold_res.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("kitchen.flash.availability_menu_pending")
    );
    let pub_ver: i64 =
        sqlx::query_scalar("SELECT published_version FROM establishments WHERE id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pub_ver, 1, "expired menu must not auto-republish");

    for channel in ["storefront", "table", "counter"] {
        let snap = catalog_snapshots::current(&pool, &est_id, channel)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !snap
                .decode()
                .unwrap()
                .product(&prod_id)
                .unwrap()
                .is_available,
            "{channel} must be unavailable"
        );
    }

    // Embedded catalog_version in storefront static bundle matches the current storefront snapshot.
    let sf_snap = catalog_snapshots::current(&pool, &est_id, "storefront")
        .await
        .unwrap()
        .unwrap();
    let payload_json: String = sqlx::query_scalar(
        "SELECT payload_json FROM storefront_presentations WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let sf_payload: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
    assert_eq!(
        sf_payload["catalog_version"].as_i64(),
        Some(sf_snap.version)
    );
    let sf_dir = state.config.storefronts_dir().join("sold-drift");
    let sf_disk_json =
        std::fs::read_to_string(sf_dir.join(format!("catalog.v{}.json", sf_snap.version))).unwrap();
    let sf_disk: serde_json::Value = serde_json::from_str(&sf_disk_json).unwrap();
    assert_eq!(sf_disk["catalog_version"].as_i64(), Some(sf_snap.version));
    assert_eq!(
        sf_disk["categories"][0]["products"][0]["is_available"].as_bool(),
        Some(false)
    );
    let sf_index_html = std::fs::read_to_string(sf_dir.join("index.html")).unwrap();
    assert!(sf_index_html.contains(&format!("\"catalog_version\":{}", sf_snap.version)));

    // Now that draft AND all channels are unavailable, the sold-out button is hidden.
    let after_sold_html = body_text(
        get(
            &app,
            &owner_sess,
            &format!("/dashboard/kitchen/display/{station_id}/board"),
        )
        .await,
    )
    .await;
    assert!(!after_sold_html.contains("data-soldout-confirm="));

    // Refresh helper on an establishment with no stations is a clean no-op.
    let (_, empty_est) = owner(&pool, "no-stations").await;
    availability::refresh_boards(&pool, &state.kitchen_revisions, &empty_est)
        .await
        .unwrap();

    // Separate KitchenRevisions instances use distinct ETag boot prefixes so restarts cannot collide.
    let r_a = KitchenRevisions::new();
    let r_b = KitchenRevisions::new();
    assert_ne!(r_a.station_etag_prefix(), r_b.station_etag_prefix());
    assert_ne!(r_a.dispatch_etag_prefix(), r_b.dispatch_etag_prefix());
}

#[tokio::test]
async fn pair_endpoint_rate_limits_and_planned_lifecycle_denies_device() {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let planned_state = AppState::new(cfg, pool.clone())
        .with_commercial_catalog(kitchen_catalog(Lifecycle::Planned));
    let app = build_router(planned_state);
    let (owner_sess, est_id) = owner(&pool, "planned-dev").await;
    grant_kitchen(&pool, &est_id, &owner_sess.account.id).await;
    let issued = devices::create_screen(&pool, &est_id, "Dispatch", "dispatch")
        .await
        .unwrap();
    let paired = devices::pair_screen(&pool, &issued.code).await.unwrap();

    // Planned lifecycle denies paired device access even with grant row.
    let res = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen")
                .header(header::COOKIE, device_cookie(&paired.raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // Rate limit per IP rejects bursts after 10 attempts.
    let mut saw_429 = false;
    for _ in 0..15 {
        let r = app
            .clone()
            .oneshot(post_form_with_cookie(
                "/kitchen/pair",
                "",
                Some("https://menu.example.test"),
                &[("code", "ZZZZ-ZZZZ")],
            ))
            .await
            .unwrap();
        if r.status() == StatusCode::TOO_MANY_REQUESTS {
            saw_429 = true;
            break;
        }
    }
    assert!(saw_429);
}
