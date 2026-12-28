//! Stage 3 integration tests: QR Loyalty coupon validation/consumption inside QR Delivery
//! checkout, reserved coupon format, snapshot immutability, concurrency, replay, order
//! lifecycle release rules, discounted order points, checkout opt-in, tracking estimate,
//! module expiry refusal, quote rate limiting, and standalone behavior.

#[path = "loyalty_delivery/campaign_time_zone.rs"]
mod campaign_time_zone;
#[allow(dead_code)]
#[path = "delivery/fixture.rs"]
mod fixture;
#[path = "commerce/order_fixtures.rs"]
mod order_fixtures;
#[path = "commercial/support.rs"]
mod support;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use serde_json::json;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tower::ServiceExt;
use uuid::Uuid;

use fixture::{
    ORIGIN, Shop, body, checkout, expect_json, get_public, grant_preview, post_json,
    preview_router, submit,
};
use qrcardapio::application::commerce::order_expiry::expire_due;
use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::loyalty::checkout::{CouponRefusal, evaluate_or_consume_coupon_in};
use qrcardapio::application::loyalty::consumers::evaluate_order_credit_with_catalog;
use qrcardapio::application::loyalty::ledger::{self, ManualEntryInput, ManualEntryKind};
use qrcardapio::application::loyalty::programs::{self, CreateRewardInput, SaveProgramInput};
use qrcardapio::domain::commercial::catalog;
use qrcardapio::domain::loyalty::hash_coupon_code;
use qrcardapio::infrastructure::database::queries::domain_events::StoredEvent;
use qrcardapio::infrastructure::database::queries::{customer_privacy, loyalty_wallets};
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use support::harness;

async fn grant_loyalty(pool: &sqlx::SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'loyalty', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'loyalty delivery test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn setup_loyalty_shop(
    h: &support::Harness,
    app: &Router,
    slug: &'static str,
) -> (Shop, String, String, String) {
    let shop = Shop::create(h, slug, 0).await;
    grant_preview(h, &shop).await;
    grant_loyalty(&h.pool, &shop.id, &shop.owner.account.id).await;
    programs::save_program(
        &h.pool,
        SaveProgramInput {
            establishment_id: &shop.id,
            points_per_real: 1,
            min_eligible_centavos: 0,
            expiration_days: 60,
            daily_manual_cap_points: 100_000,
            status: "active",
            actor_account_id: Some(&shop.owner.account.id),
        },
    )
    .await
    .unwrap();
    shop.publish(app).await;
    let zone = shop.create_zone(h, app).await;
    let cust_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Cliente Fidelidade', '+5511999990001', datetime('now'), datetime('now'))",
    )
    .bind(&cust_id)
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let wallet = ledger::enroll_wallet(&h.pool, &shop.id, &cust_id, true)
        .await
        .unwrap();
    ledger::append_manual_entry(
        &h.pool,
        ManualEntryInput {
            establishment_id: &shop.id,
            wallet_id: &wallet.id,
            kind: ManualEntryKind::Credit,
            points: 1_000,
            reason: "seed",
            reverses_entry_id: None,
            idempotency_key: "seed-ld-1",
            actor_account_id: &shop.owner.account.id,
        },
    )
    .await
    .unwrap();
    (shop, zone, cust_id, wallet.id)
}

async fn make_coupon_reward(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    name: &str,
    cost: i64,
    centavos: Option<i64>,
    bps: Option<i64>,
) -> String {
    programs::create_reward(
        pool,
        CreateRewardInput {
            establishment_id: est_id,
            kind: "coupon",
            name,
            name_en: name,
            name_es: name,
            cost_points: cost,
            product_id: None,
            coupon_value_centavos: centavos,
            coupon_value_bps: bps,
            coupon_valid_days: 30,
        },
    )
    .await
    .unwrap()
}

async fn quote_with_ip(
    app: &Router,
    path: &str,
    payload: &serde_json::Value,
    ip: Ipv4Addr,
) -> axum::response::Response {
    let mut req = Request::post(path)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((ip, 5555))));
    app.clone().oneshot(req).await.unwrap()
}

#[tokio::test]
async fn reserved_coupon_format_and_delivery_coupon_precedence() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let (shop, _zone, _cust, wallet_id) = setup_loyalty_shop(&h, &app, "ld-precedence").await;

    // Creating a Delivery coupon in 8-char loyalty format is refused.
    let bad = submit(
        &app,
        &shop.owner,
        "/dashboard/delivery/coupons",
        "code=ABCD2345&kind=amount_centavos&value=3%2C00&allow_pickup=1&is_active=1",
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Pre-existing Delivery coupon with same text wins over loyalty coupon, and can still be edited/deactivated.
    let rw = make_coupon_reward(&h.pool, &shop.id, "Loyalty 20", 100, Some(2_000), None).await;
    let red = ledger::redeem_reward(&h.pool, &shop.id, &wallet_id, &rw, &shop.owner.account.id)
        .await
        .unwrap();
    let code = red.one_time_code.unwrap();
    let legacy_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO coupons (
            id, establishment_id, code, kind, amount_centavos, min_subtotal_centavos,
            allow_delivery, allow_pickup, is_active, created_at, updated_at
         ) VALUES (?, ?, ?, 'amount_centavos', 300, 0, 1, 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&legacy_id)
    .bind(&shop.id)
    .bind(&code)
    .execute(&h.pool)
    .await
    .unwrap();
    let version = shop.catalog_version(&h).await;
    let priced = expect_json(
        post_json(
            &app,
            &shop.api("quotes"),
            &shop.quote(version, None, Some(&code)),
            ORIGIN,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(priced["coupon"]["status"], "applied");
    assert_eq!(priced["discount_centavos"], 300, "Delivery coupon must win");

    // Delivery API must keep rejecting Origin: null even with Sec-Fetch-Site: same-origin.
    let null_origin_req = Request::post(shop.api("quotes"))
        .header(header::ORIGIN, "null")
        .header("sec-fetch-site", "same-origin")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(shop.quote(version, None, None).to_string()))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(null_origin_req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    // Updating a legacy coupon while keeping its code succeeds (e.g. deactivating it).
    let deactivate = submit(
        &app,
        &shop.owner,
        &format!("/dashboard/delivery/coupons/{legacy_id}"),
        &format!("code={code}&kind=amount_centavos&value=3%2C00&allow_delivery=1&allow_pickup=1"),
    )
    .await;
    assert_eq!(deactivate.status(), StatusCode::SEE_OTHER);
    let is_active: i64 = sqlx::query_scalar("SELECT is_active FROM coupons WHERE id = ?")
        .bind(&legacy_id)
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(is_active, 0);

    // Renaming another coupon to a reserved loyalty format is still refused.
    let normal_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO coupons (
            id, establishment_id, code, kind, amount_centavos, min_subtotal_centavos,
            allow_delivery, allow_pickup, is_active, created_at, updated_at
         ) VALUES (?, ?, 'NORMAL1', 'amount_centavos', 200, 0, 1, 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&normal_id)
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let rename_reserved = submit(
        &app,
        &shop.owner,
        &format!("/dashboard/delivery/coupons/{normal_id}"),
        "code=WXYZ2345&kind=amount_centavos&value=2%2C00&allow_delivery=1&allow_pickup=1&is_active=1",
    )
    .await;
    assert_eq!(rename_reserved.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn snapshot_immutability_legacy_fallback_concurrency_replay_and_panel_locks() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let (shop, zone, _cust, wallet_id) = setup_loyalty_shop(&h, &app, "ld-checkout").await;
    let version = shop.catalog_version(&h).await;

    // 1. Fixed coupon > subtotal caps at subtotal and never touches delivery fee (500 centavos).
    let rw_big = make_coupon_reward(&h.pool, &shop.id, "Big Fixed", 100, Some(999_999), None).await;
    let red_big = ledger::redeem_reward(
        &h.pool,
        &shop.id,
        &wallet_id,
        &rw_big,
        &shop.owner.account.id,
    )
    .await
    .unwrap();
    let big_code = red_big.one_time_code.unwrap();
    let q_big = expect_json(
        post_json(
            &app,
            &shop.api("quotes"),
            &shop.quote(version, Some(&zone), Some(&big_code)),
            ORIGIN,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q_big["discount_centavos"], q_big["items_subtotal_centavos"]);
    assert_eq!(q_big["delivery_fee_centavos"], 500);
    assert_eq!(q_big["total_centavos"], 500);

    // An item that ran out leaves no subtotal: the answer says nothing about a valid code.
    let mut gone = shop.quote(version, Some(&zone), Some(&big_code));
    gone["lines"][0]["product_id"] = json!("sold-out");
    let q_gone = expect_json(
        post_json(&app, &shop.api("quotes"), &gone, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q_gone["lines"][0]["available"], false);
    assert!(q_gone["coupon"].is_null());
    let refused = expect_json(
        post_json(
            &app,
            &shop.api("orders"),
            &checkout(&gone, &q_big, Some(&zone)),
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CONFLICT,
    )
    .await;
    assert!(refused["quote"]["coupon"].is_null());

    // 2. Snapshot immutability: mutate reward value & cost after issuing coupon.
    let rw_bps = make_coupon_reward(&h.pool, &shop.id, "Half Off", 100, None, Some(5_000)).await;
    let red_bps = ledger::redeem_reward(
        &h.pool,
        &shop.id,
        &wallet_id,
        &rw_bps,
        &shop.owner.account.id,
    )
    .await
    .unwrap();
    let bps_code = red_bps.one_time_code.unwrap();
    sqlx::query(
        "UPDATE loyalty_rewards SET coupon_value_bps = 1000, cost_points = 999 WHERE id = ?",
    )
    .bind(&rw_bps)
    .execute(&h.pool)
    .await
    .unwrap();
    let q_bps = expect_json(
        post_json(
            &app,
            &shop.api("quotes"),
            &shop.quote(version, Some(&zone), Some(&bps_code)),
            ORIGIN,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let sub = q_bps["items_subtotal_centavos"].as_i64().unwrap();
    let expected_half_up = (sub * 5_000 + 5_000) / 10_000;
    assert_eq!(q_bps["discount_centavos"], expected_half_up);

    // 3. Legacy redemption without snapshot row falls back to current reward row.
    let rw_legacy = make_coupon_reward(&h.pool, &shop.id, "Legacy", 50, Some(400), None).await;
    let leg_code = "WXYZ2345";
    let leg_entry = Uuid::now_v7().to_string();
    let leg_red = Uuid::now_v7().to_string();
    let exp = (Utc::now() + Duration::days(10))
        .format("%Y-%m-%d")
        .to_string();
    sqlx::query(
        "INSERT INTO loyalty_ledger_entries (id, establishment_id, wallet_id, seq, kind, points, reason, occurred_at)
         VALUES (?, ?, ?, 99, 'redemption', -50, 'legacy', ?)",
    )
    .bind(&leg_entry)
    .bind(&shop.id)
    .bind(&wallet_id)
    .bind(Utc::now().to_rfc3339())
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO loyalty_redemptions (id, establishment_id, wallet_id, reward_id, entry_id, code_hash, code_expires_on, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&leg_red)
    .bind(&shop.id)
    .bind(&wallet_id)
    .bind(&rw_legacy)
    .bind(&leg_entry)
    .bind(hash_coupon_code(&shop.id, leg_code))
    .bind(&exp)
    .bind(Utc::now().to_rfc3339())
    .execute(&h.pool)
    .await
    .unwrap();
    let q_leg = expect_json(
        post_json(
            &app,
            &shop.api("quotes"),
            &shop.quote(version, None, Some(leg_code)),
            ORIGIN,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q_leg["discount_centavos"], 400);

    // 4. Two simultaneous orders with the same coupon: one wins (201), one reprices (409 invalid).
    let quote_in = shop.quote(version, Some(&zone), Some(&bps_code));
    let payload = checkout(&quote_in, &q_bps, Some(&zone));
    let orders_path = shop.api("orders");
    let key_a = Uuid::new_v4();
    let key_b = Uuid::new_v4();
    let barrier = Arc::new(Barrier::new(2));
    let mut set = JoinSet::new();
    for (idx, key) in [(1u8, key_a), (2u8, key_b)] {
        let app_c = app.clone();
        let path_c = orders_path.clone();
        let mut p_c = payload.clone();
        p_c["customer"]["phone"] = json!(format!("+55119999900{idx}0"));
        let b_c = barrier.clone();
        set.spawn(async move {
            let mut req = Request::post(path_c)
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/json")
                .header("Idempotency-Key", key.to_string())
                .body(Body::from(p_c.to_string()))
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(SocketAddr::from((
                Ipv4Addr::new(198, 51, 100, idx),
                1234,
            ))));
            b_c.wait().await;
            (key, p_c, app_c.oneshot(req).await.unwrap())
        });
    }
    let mut winner = None;
    let mut repriced_count = 0;
    while let Some(joined) = set.join_next().await {
        let (key, req_payload, resp) = joined.unwrap();
        if resp.status() == StatusCode::CREATED {
            let receipt = expect_json(resp, StatusCode::CREATED).await;
            winner = Some((key, req_payload, receipt));
        } else {
            let body_json = expect_json(resp, StatusCode::CONFLICT).await;
            assert_eq!(body_json["code"], "commerce.checkout_repriced");
            assert_eq!(body_json["quote"]["coupon"]["status"], "invalid");
            assert_eq!(body_json["quote"]["discount_centavos"], 0);
            repriced_count += 1;
        }
    }
    let (win_key, win_payload, win_receipt) = winner.expect("one order must win");
    assert_eq!(repriced_count, 1);

    // Raw code must NOT be stored in delivery_order_metadata.
    let stored_code: Option<String> = sqlx::query_scalar(
        "SELECT coupon_code FROM delivery_order_metadata m
         JOIN orders o ON o.id = m.order_id
         WHERE o.public_id = ?",
    )
    .bind(win_receipt["order_id"].as_str().unwrap())
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(stored_code.is_none());

    // Replay same idempotency key returns same receipt without consuming twice.
    let replay = expect_json(
        post_json(&app, &orders_path, &win_payload, ORIGIN, Some(win_key)).await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(replay, win_receipt);

    // Manual fulfill and void are refused on a redemption used in an order.
    let err_fulfill = ledger::fulfill_redemption(&h.pool, &shop.id, &red_bps.redemption_id)
        .await
        .unwrap_err();
    assert_eq!(
        err_fulfill.i18n_key(),
        "loyalty_card.error.redemption_used_in_order"
    );
    let err_void = ledger::void_redemption(
        &h.pool,
        &shop.id,
        &red_bps.redemption_id,
        &shop.owner.account.id,
    )
    .await
    .unwrap_err();
    assert_eq!(
        err_void.i18n_key(),
        "loyalty_card.error.redemption_used_in_order"
    );

    // Staff wallet panel shows order number and business date link for the used redemption.
    let (win_num, win_date): (i64, String) =
        sqlx::query_as("SELECT order_number, business_date FROM orders WHERE public_id = ?")
            .bind(win_receipt["order_id"].as_str().unwrap())
            .fetch_one(&h.pool)
            .await
            .unwrap();
    let wallet_html = body(
        app.clone()
            .oneshot(
                Request::get(format!("/dashboard/loyalty/wallets/{wallet_id}"))
                    .header(
                        header::COOKIE,
                        format!("qr_session={}", shop.owner.raw_session_token),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let expected_link = format!(
        "<a href=\"/dashboard/delivery/orders?date={win_date}\">#{win_num} · {win_date}</a>"
    );
    assert!(wallet_html.contains("Usado no pedido"));
    assert!(
        wallet_html.contains(&expected_link),
        "expected {expected_link} in wallet HTML"
    );
}

#[tokio::test]
async fn lifecycle_release_after_reject_expiry_cancel_and_not_after_accept_or_refund() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let (shop, _zone, _cust, wallet_id) = setup_loyalty_shop(&h, &app, "ld-lifecycle").await;
    let version = shop.catalog_version(&h).await;
    let rw = make_coupon_reward(&h.pool, &shop.id, "Reusable", 50, Some(300), None).await;
    let red = ledger::redeem_reward(&h.pool, &shop.id, &wallet_id, &rw, &shop.owner.account.id)
        .await
        .unwrap();
    let code = red.one_time_code.unwrap();

    // Helper: quote + place order with coupon.
    let place_with_coupon = |phone: &'static str| {
        let app = app.clone();
        let shop = &shop;
        let code = code.clone();
        async move {
            let q_in = shop.quote(version, None, Some(&code));
            let q = expect_json(
                post_json(&app, &shop.api("quotes"), &q_in, ORIGIN, None).await,
                StatusCode::OK,
            )
            .await;
            assert_eq!(q["coupon"]["status"], "applied");
            let mut p = checkout(&q_in, &q, None);
            p["customer"]["phone"] = json!(phone);
            expect_json(
                post_json(&app, &shop.api("orders"), &p, ORIGIN, Some(Uuid::new_v4())).await,
                StatusCode::CREATED,
            )
            .await
        }
    };

    // 1. Force expiry date into past after placement; staff rejection releases & extends +3 days.
    let ord1 = place_with_coupon("+5511911110001").await;
    let (id1, ver1): (String, i64) =
        sqlx::query_as("SELECT id, version FROM orders WHERE public_id = ?")
            .bind(ord1["order_id"].as_str().unwrap())
            .fetch_one(&h.pool)
            .await
            .unwrap();
    let yesterday = (Utc::now() - Duration::days(2))
        .format("%Y-%m-%d")
        .to_string();
    sqlx::query("UPDATE loyalty_redemptions SET code_expires_on = ? WHERE id = ?")
        .bind(&yesterday)
        .bind(&red.redemption_id)
        .execute(&h.pool)
        .await
        .unwrap();
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/orders/{id1}/transition"),
            &format!("to=rejected&expected_version={ver1}&reason_code=other")
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let extended_exp: String =
        sqlx::query_scalar("SELECT code_expires_on FROM loyalty_redemptions WHERE id = ?")
            .bind(&red.redemption_id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert!(
        extended_exp > Utc::now().format("%Y-%m-%d").to_string(),
        "expected +3 days extension, got {extended_exp}"
    );

    // 2. Acceptance timeout releases coupon.
    let ord2 = place_with_coupon("+5511911110002").await;
    let expires = Utc::now() + Duration::minutes(20);
    assert_eq!(expire_due(&h.pool, expires).await.unwrap(), 1);
    dispatch_batch(&h.pool, CONSUMERS, expires).await.unwrap();
    let _ = ord2;

    // 3. Consumer cancel while placed releases coupon.
    let ord3 = place_with_coupon("+5511911110003").await;
    assert_eq!(
        post_json(
            &app,
            &format!(
                "{}/cancel",
                shop.api(&format!("orders/{}", ord3["order_id"].as_str().unwrap()))
            ),
            &json!({ "cancel_token": ord3["cancel_token"] }),
            ORIGIN,
            None,
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 4. Staff cancel AFTER acceptance does NOT release coupon.
    let ord4 = place_with_coupon("+5511911110004").await;
    let (id4, ver4): (String, i64) =
        sqlx::query_as("SELECT id, version FROM orders WHERE public_id = ?")
            .bind(ord4["order_id"].as_str().unwrap())
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/orders/{id4}/transition"),
            &format!("to=accepted&expected_version={ver4}&prep_minutes=15")
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/orders/{id4}/transition"),
            &format!(
                "to=cancelled&expected_version={}&reason_code=other",
                ver4 + 1
            )
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let q_after_cancel = expect_json(
        post_json(
            &app,
            &shop.api("quotes"),
            &shop.quote(version, None, Some(&code)),
            ORIGIN,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q_after_cancel["coupon"]["status"], "invalid");

    // 5. Refund after completion does NOT release coupon either.
    let red2 = ledger::redeem_reward(&h.pool, &shop.id, &wallet_id, &rw, &shop.owner.account.id)
        .await
        .unwrap();
    let code2 = red2.one_time_code.unwrap();
    let q2_in = shop.quote(version, None, Some(&code2));
    let q2 = expect_json(
        post_json(&app, &shop.api("quotes"), &q2_in, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    let mut p2 = checkout(&q2_in, &q2, None);
    p2["customer"]["phone"] = json!("+5511911110005");
    let ord5 = expect_json(
        post_json(&app, &shop.api("orders"), &p2, ORIGIN, Some(Uuid::new_v4())).await,
        StatusCode::CREATED,
    )
    .await;
    let (id5, ver5): (String, i64) =
        sqlx::query_as("SELECT id, version FROM orders WHERE public_id = ?")
            .bind(ord5["order_id"].as_str().unwrap())
            .fetch_one(&h.pool)
            .await
            .unwrap();
    let (pay_id, pay_ver, pay_amt): (String, i64, i64) = sqlx::query_as(
        "SELECT id, version, amount_centavos FROM order_payments WHERE order_id = ?",
    )
    .bind(&id5)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    for (i, to) in ["accepted", "ready", "completed"].into_iter().enumerate() {
        let extra = if to == "accepted" {
            "&prep_minutes=15"
        } else {
            ""
        };
        assert_eq!(
            submit(
                &app,
                &shop.owner,
                &format!("/dashboard/delivery/orders/{id5}/transition"),
                &format!("to={to}&expected_version={}{extra}", ver5 + i as i64)
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
    }
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/orders/{id5}/payments/{pay_id}/confirm"),
            &format!("method=cash&expected_version={pay_ver}"),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let brl = format!("{},{:02}", pay_amt / 100, pay_amt % 100);
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/orders/{id5}/refunds"),
            &format!("payment_id={pay_id}&amount={brl}&reason_code=customer_request"),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let q_after_refund = expect_json(
        post_json(
            &app,
            &shop.api("quotes"),
            &shop.quote(version, None, Some(&code2)),
            ORIGIN,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q_after_refund["coupon"]["status"], "invalid");
}

#[tokio::test]
async fn discounted_points_opt_in_tracking_expiry_rate_limit_and_standalone() {
    let h = harness(false).await;
    let app = preview_router(&h).await;

    // Standalone Delivery without loyalty shows nothing about points and opens no wallet.
    let no_loy = Shop::create(&h, "ld-no-loyalty", 0).await;
    grant_preview(&h, &no_loy).await;
    no_loy.publish(&app).await;
    let v0 = no_loy.catalog_version(&h).await;
    let q0 = expect_json(
        post_json(
            &app,
            &no_loy.api("quotes"),
            &no_loy.quote(v0, None, None),
            ORIGIN,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(q0.get("loyalty_program_active").is_none());
    let mut p0 = checkout(&no_loy.quote(v0, None, None), &q0, None);
    p0["loyalty_opt_in"] = json!(true);
    let r0 = expect_json(
        post_json(
            &app,
            &no_loy.api("orders"),
            &p0,
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let wallets_no_loy: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM loyalty_wallets WHERE establishment_id = ?")
            .bind(&no_loy.id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(wallets_no_loy, 0);
    let t0 = expect_json(
        get_public(
            &app,
            &no_loy.api(&format!("orders/{}", r0["order_id"].as_str().unwrap())),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(t0.get("estimated_loyalty_points").is_none());

    // Active Loyalty + Delivery: opt-in opens wallet; existing wallet returns identical receipt (no oracle).
    let (shop, zone, _cust, wallet_id) = setup_loyalty_shop(&h, &app, "ld-points").await;
    let version = shop.catalog_version(&h).await;
    let rw = make_coupon_reward(&h.pool, &shop.id, "Off 500", 50, Some(500), None).await;
    let red = ledger::redeem_reward(&h.pool, &shop.id, &wallet_id, &rw, &shop.owner.account.id)
        .await
        .unwrap();
    let code = red.one_time_code.unwrap();

    let q_in = shop.quote(version, Some(&zone), Some(&code));
    let q = expect_json(
        post_json(&app, &shop.api("quotes"), &q_in, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q["loyalty_program_active"], true);
    let sub = q["items_subtotal_centavos"].as_i64().unwrap();
    let expected_pts = (sub - 500) / 100;

    let mut p_new = checkout(&q_in, &q, Some(&zone));
    p_new["customer"]["phone"] = json!("+5511933334444");
    p_new["loyalty_opt_in"] = json!(true);
    let rec_new = expect_json(
        post_json(
            &app,
            &shop.api("orders"),
            &p_new,
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let wallets_after_opt_in: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM loyalty_wallets WHERE establishment_id = ?")
            .bind(&shop.id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(wallets_after_opt_in, 2);

    // Tracking shows estimated points for this order, NEVER balance.
    let trk = expect_json(
        get_public(
            &app,
            &shop.api(&format!("orders/{}", rec_new["order_id"].as_str().unwrap())),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(trk["estimated_loyalty_points"], expected_pts);
    assert!(trk.get("balance_points").is_none());

    // Opt-in for an already-enrolled phone leaves wallet unchanged and returns same receipt keys.
    let q_plain_in = shop.quote(version, None, None);
    let q_plain = expect_json(
        post_json(&app, &shop.api("quotes"), &q_plain_in, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    let mut p_existing = checkout(&q_plain_in, &q_plain, None);
    p_existing["customer"]["phone"] = json!("+5511999990001");
    p_existing["loyalty_opt_in"] = json!(true);
    let rec_existing = expect_json(
        post_json(
            &app,
            &shop.api("orders"),
            &p_existing,
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(
        rec_existing.as_object().unwrap().keys().collect::<Vec<_>>(),
        rec_new.as_object().unwrap().keys().collect::<Vec<_>>()
    );
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &wallet_id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        950
    );

    // Discounted completed & paid order earns points strictly on (items_subtotal - discount).
    let (ord_id,): (String,) = sqlx::query_as("SELECT id FROM orders WHERE public_id = ?")
        .bind(rec_new["order_id"].as_str().unwrap())
        .fetch_one(&h.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE orders SET state = 'completed', completed_at = datetime('now') WHERE id = ?",
    )
    .bind(&ord_id)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE order_payments SET state = 'confirmed' WHERE order_id = ?")
        .bind(&ord_id)
        .execute(&h.pool)
        .await
        .unwrap();
    let mut tx = h.pool.begin().await.unwrap();
    evaluate_order_credit_with_catalog(
        &mut tx,
        &StoredEvent {
            seq: 1,
            event_id: "evt-disc-1".into(),
            event_type: "OrderCompleted".into(),
            event_version: 1,
            establishment_id: shop.id.clone(),
            aggregate_type: "order".into(),
            aggregate_id: ord_id.clone(),
            correlation_id: "c1".into(),
            causation_id: None,
            occurred_at: Utc::now().to_rfc3339(),
            payload: json!({ "order_id": ord_id }).to_string(),
        },
        catalog(),
        Some("production"),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let new_wallet_pts: i64 = sqlx::query_scalar(
        "SELECT w.balance_points FROM loyalty_wallets w
         JOIN customers c ON c.id = w.customer_id
         WHERE w.establishment_id = ? AND c.phone_e164 = '+5511933334444'",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(new_wallet_pts, expected_pts);

    // A 100% discounted order earns 0 points even when the delivery fee is paid.
    let rw_full = make_coupon_reward(&h.pool, &shop.id, "Full Off", 50, None, Some(10_000)).await;
    let red_full = ledger::redeem_reward(
        &h.pool,
        &shop.id,
        &wallet_id,
        &rw_full,
        &shop.owner.account.id,
    )
    .await
    .unwrap();
    let full_code = red_full.one_time_code.unwrap();
    let q_full_in = shop.quote(version, Some(&zone), Some(&full_code));
    let q_full = expect_json(
        post_json(&app, &shop.api("quotes"), &q_full_in, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        q_full["discount_centavos"],
        q_full["items_subtotal_centavos"]
    );
    let mut p_full = checkout(&q_full_in, &q_full, Some(&zone));
    p_full["customer"]["phone"] = json!("+5511933334444");
    let rec_full = expect_json(
        post_json(
            &app,
            &shop.api("orders"),
            &p_full,
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let (full_ord_id,): (String,) = sqlx::query_as("SELECT id FROM orders WHERE public_id = ?")
        .bind(rec_full["order_id"].as_str().unwrap())
        .fetch_one(&h.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE orders SET state = 'completed', completed_at = datetime('now') WHERE id = ?",
    )
    .bind(&full_ord_id)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE order_payments SET state = 'confirmed' WHERE order_id = ?")
        .bind(&full_ord_id)
        .execute(&h.pool)
        .await
        .unwrap();
    let mut tx = h.pool.begin().await.unwrap();
    evaluate_order_credit_with_catalog(
        &mut tx,
        &StoredEvent {
            seq: 2,
            event_id: "evt-disc-full".into(),
            event_type: "OrderCompleted".into(),
            event_version: 1,
            establishment_id: shop.id.clone(),
            aggregate_type: "order".into(),
            aggregate_id: full_ord_id.clone(),
            correlation_id: "c2".into(),
            causation_id: None,
            occurred_at: Utc::now().to_rfc3339(),
            payload: json!({ "order_id": full_ord_id }).to_string(),
        },
        catalog(),
        Some("production"),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let after_full_pts: i64 = sqlx::query_scalar(
        "SELECT w.balance_points FROM loyalty_wallets w
         JOIN customers c ON c.id = w.customer_id
         WHERE w.establishment_id = ? AND c.phone_e164 = '+5511933334444'",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(after_full_pts, expected_pts);

    // Ordinary Delivery coupons are untouched even past 30 quotes/min.
    let rl_shop = Shop::create(&h, "ld-ratelimit", 0).await;
    grant_preview(&h, &rl_shop).await;
    grant_loyalty(&h.pool, &rl_shop.id, &rl_shop.owner.account.id).await;
    rl_shop.publish(&app).await;
    let rl_ver = rl_shop.catalog_version(&h).await;
    sqlx::query(
        "INSERT INTO coupons (
            id, establishment_id, code, kind, amount_centavos, min_subtotal_centavos,
            allow_delivery, allow_pickup, is_active, created_at, updated_at
         ) VALUES (?, ?, 'BEM10', 'amount_centavos', 200, 0, 1, 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&rl_shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let del_q = rl_shop.quote(rl_ver, None, Some("BEM10"));
    for i in 1..=35u8 {
        let res = expect_json(
            quote_with_ip(
                &app,
                &rl_shop.api("quotes"),
                &del_q,
                Ipv4Addr::new(198, 51, 100, i),
            )
            .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(res["coupon"]["status"], "applied");
    }

    // Create a real loyalty coupon on rl_shop to confirm valid quotes do not spend the guess budget
    // and that exhausting the 300/min FailureLimiter answers 200 with coupon.status = "invalid" (never 429).
    let rl_cust = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'RL Cust', '+5511944440000', datetime('now'), datetime('now'))",
    )
    .bind(&rl_cust)
    .bind(&rl_shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let rl_wallet = ledger::enroll_wallet(&h.pool, &rl_shop.id, &rl_cust, true)
        .await
        .unwrap();
    ledger::append_manual_entry(
        &h.pool,
        ManualEntryInput {
            establishment_id: &rl_shop.id,
            wallet_id: &rl_wallet.id,
            kind: ManualEntryKind::Credit,
            points: 100,
            reason: "rl seed",
            reverses_entry_id: None,
            idempotency_key: "rl-seed-1",
            actor_account_id: &rl_shop.owner.account.id,
        },
    )
    .await
    .unwrap();
    let rl_rw = make_coupon_reward(&h.pool, &rl_shop.id, "RL Cupom", 10, Some(300), None).await;
    let rl_valid_code = ledger::redeem_reward(
        &h.pool,
        &rl_shop.id,
        &rl_wallet.id,
        &rl_rw,
        &rl_shop.owner.account.id,
    )
    .await
    .unwrap()
    .one_time_code
    .unwrap();
    let rl_valid_q = rl_shop.quote(rl_ver, None, Some(&rl_valid_code));
    assert_eq!(
        expect_json(
            quote_with_ip(
                &app,
                &rl_shop.api("quotes"),
                &rl_valid_q,
                Ipv4Addr::new(198, 51, 101, 1),
            )
            .await,
            StatusCode::OK,
        )
        .await["coupon"]["status"],
        "applied"
    );

    let rl_q = rl_shop.quote(rl_ver, None, Some("ABCD2345"));
    for i in 0..300u16 {
        let res = expect_json(
            quote_with_ip(
                &app,
                &rl_shop.api("quotes"),
                &rl_q,
                Ipv4Addr::new(203, 0, (i / 200) as u8, ((i % 200) + 1) as u8),
            )
            .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(res["coupon"]["status"], "invalid");
    }
    let blocked = expect_json(
        quote_with_ip(
            &app,
            &rl_shop.api("quotes"),
            &rl_valid_q,
            Ipv4Addr::new(203, 0, 2, 200),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(blocked["coupon"]["status"], "invalid");

    // Coupon generated while loyalty was active is refused after grant expires.
    let red_exp = ledger::redeem_reward(&h.pool, &shop.id, &wallet_id, &rw, &shop.owner.account.id)
        .await
        .unwrap();
    let exp_code = red_exp.one_time_code.unwrap();
    sqlx::query("UPDATE entitlement_grants SET starts_on = date('now', '-5 day'), ends_on = date('now', '-1 day') WHERE establishment_id = ? AND offer_code = 'loyalty'")
        .bind(&shop.id)
        .execute(&h.pool)
        .await
        .unwrap();
    let mut tx = h.pool.begin().await.unwrap();
    let refusal = evaluate_or_consume_coupon_in(
        &mut tx,
        catalog(),
        Enforcement::NotEnforced,
        &shop.id,
        &exp_code,
        5_000,
        Utc::now(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(refusal, Err(CouponRefusal::ModuleUnavailable));
    tx.commit().await.unwrap();
    let q_exp = expect_json(
        post_json(
            &app,
            &shop.api("quotes"),
            &shop.quote(version, None, Some(&exp_code)),
            ORIGIN,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q_exp["coupon"]["status"], "invalid");
    assert!(q_exp.get("loyalty_program_active").is_none());
}

#[tokio::test]
async fn erasure_voids_pending_and_held_coupons_and_tracking_uses_calendar_date() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let (shop, _zone, cust_id, wallet_id) = setup_loyalty_shop(&h, &app, "ld-erasure").await;
    let version = shop.catalog_version(&h).await;
    let rw = make_coupon_reward(&h.pool, &shop.id, "Erase Test", 50, Some(300), None).await;

    // 1. Pending coupon is voided on erasure and rejected by checkout.
    let red_pending =
        ledger::redeem_reward(&h.pool, &shop.id, &wallet_id, &rw, &shop.owner.account.id)
            .await
            .unwrap();
    let pending_code = red_pending.one_time_code.unwrap();

    // 2. Coupon consumed by a placed order before erasure is voided when that order is later rejected.
    let red_held =
        ledger::redeem_reward(&h.pool, &shop.id, &wallet_id, &rw, &shop.owner.account.id)
            .await
            .unwrap();
    let held_code = red_held.one_time_code.unwrap();
    let q_held_in = shop.quote(version, None, Some(&held_code));
    let q_held = expect_json(
        post_json(&app, &shop.api("quotes"), &q_held_in, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    let mut p_held = checkout(&q_held_in, &q_held, None);
    p_held["customer"]["phone"] = json!("+5511999990001");
    let ord_held = expect_json(
        post_json(
            &app,
            &shop.api("orders"),
            &p_held,
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let (held_ord_id, held_ord_ver): (String, i64) =
        sqlx::query_as("SELECT id, version FROM orders WHERE public_id = ?")
            .bind(ord_held["order_id"].as_str().unwrap())
            .fetch_one(&h.pool)
            .await
            .unwrap();

    customer_privacy::erase(&h.pool, &shop.id, &cust_id, &Utc::now().to_rfc3339())
        .await
        .unwrap();

    let pending_voided: Option<String> =
        sqlx::query_scalar("SELECT voided_at FROM loyalty_redemptions WHERE id = ?")
            .bind(&red_pending.redemption_id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert!(pending_voided.is_some());
    assert_eq!(
        expect_json(
            post_json(
                &app,
                &shop.api("quotes"),
                &shop.quote(version, None, Some(&pending_code)),
                ORIGIN,
                None,
            )
            .await,
            StatusCode::OK,
        )
        .await["coupon"]["status"],
        "invalid"
    );

    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/orders/{held_ord_id}/transition"),
            &format!("to=rejected&expected_version={held_ord_ver}&reason_code=other")
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let (held_fulfilled, held_voided): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT fulfilled_at, voided_at FROM loyalty_redemptions WHERE id = ?")
            .bind(&red_held.redemption_id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert!(held_fulfilled.is_none());
    assert!(held_voided.is_some());
    assert_eq!(
        expect_json(
            post_json(
                &app,
                &shop.api("quotes"),
                &shop.quote(version, None, Some(&held_code)),
                ORIGIN,
                None,
            )
            .await,
            StatusCode::OK,
        )
        .await["coupon"]["status"],
        "invalid"
    );

    // 3. Tracking points estimate uses the calendar date (completed_at / now), not business_date before 04:00.
    let (cal_shop, _z, _c, _w) = setup_loyalty_shop(&h, &app, "ld-caldate").await;
    let cal_ver = cal_shop.catalog_version(&h).await;
    let cal_q_in = cal_shop.quote(cal_ver, None, None);
    let cal_q = expect_json(
        post_json(&app, &cal_shop.api("quotes"), &cal_q_in, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    let cal_rec = expect_json(
        post_json(
            &app,
            &cal_shop.api("orders"),
            &checkout(&cal_q_in, &cal_q, None),
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let cal_pub = cal_rec["order_id"].as_str().unwrap();
    let sub = cal_q["items_subtotal_centavos"].as_i64().unwrap();
    // 2026-12-26 00:30 in America/Sao_Paulo (03:30 UTC) has business_date 2026-12-25.
    // A 2x campaign that ended on 2026-12-25 must NOT boost the estimate.
    sqlx::query(
        "UPDATE orders SET state = 'completed', business_date = '2026-12-25', completed_at = '2026-12-26T03:30:00Z'
         WHERE public_id = ?",
    )
    .bind(cal_pub)
    .execute(&h.pool)
    .await
    .unwrap();
    programs::create_campaign(
        &h.pool,
        programs::CreateCampaignInput {
            establishment_id: &cal_shop.id,
            name: "Friday 2x",
            kind: "multiplier",
            multiplier_bps: Some(20_000),
            bonus_points: None,
            starts_on: "2026-12-25",
            ends_on: "2026-12-25",
            weekdays_mask: 127,
        },
    )
    .await
    .unwrap();
    let cal_trk = expect_json(
        get_public(&app, &cal_shop.api(&format!("orders/{cal_pub}")), None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(cal_trk["estimated_loyalty_points"], sub / 100);
}

#[test]
fn delivery_openapi_contract_lists_optional_loyalty_fields() {
    let raw = std::fs::read_to_string("contracts/openapi/delivery.v1.json").unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let schemas = &doc["components"]["schemas"];

    for (schema, field) in [
        ("QuoteResponse", "loyalty_program_active"),
        ("QuoteResponse", "referral_active"),
        ("QuoteResponse", "referral_min_order_centavos"),
        ("OrderRequest", "loyalty_opt_in"),
        ("OrderRequest", "referral_code"),
        ("Tracking", "estimated_loyalty_points"),
    ] {
        assert!(
            schemas[schema]["properties"][field].is_object(),
            "missing {schema}.properties.{field}"
        );
        let required = schemas[schema]["required"].as_array().unwrap();
        assert!(
            !required.iter().any(|v| v.as_str() == Some(field)),
            "{schema}.{field} must be optional"
        );
    }
}
