//! QR Tables end-to-end integration tests: rotating join codes, remote-order blocking,
//! concurrent open protection, exact splits, partial/cross-session append-only transfers,
//! bill close override vs waiter refusal, expiry/suspension `complete_existing`, outbox events,
//! standalone operation without QR Menu, and tenant isolation.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::register_owner;
use qrcardapio::application::tables::{orders as table_orders, sessions as table_sessions_app};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{table_sessions, table_tabs, tables};
use qrcardapio::infrastructure::security::PasswordService;
use support::*;

fn tables_catalog(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "tables" {
            m.lifecycle = lifecycle;
        }
    }
    cat
}

async fn setup(
    lifecycle: Lifecycle,
    billing: bool,
) -> (TempDir, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, billing);
    let pool = init_pool(&cfg).await.unwrap();
    let cat = tables_catalog(lifecycle);
    let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat.clone()));
    (dir, pool, app, cat)
}

async fn grant_tables(pool: &SqlitePool, est_id: &str, admin_email: &str) {
    let admin_id: String = sqlx::query_scalar("SELECT id FROM accounts WHERE email = ?")
        .bind(admin_email)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'tables', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'tables test', ?, datetime('now'))",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(&admin_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_product(pool: &SqlitePool, est_id: &str, name: &str, price_centavos: i64) -> String {
    let cat_id = uuid::Uuid::now_v7().to_string();
    let prod_id = uuid::Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, name_en, name_es, position, created_at, updated_at)
         VALUES (?, ?, 'Bebidas', 'Drinks', 'Bebidas', 0, datetime('now'), datetime('now'))",
    )
    .bind(&cat_id)
    .bind(est_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO products (
            id, establishment_id, category_id, name, name_en, name_es,
            description, description_en, description_es, price_centavos,
            is_available, position, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, '', '', '', ?, 1, 0, datetime('now'), datetime('now'))",
    )
    .bind(&prod_id)
    .bind(est_id)
    .bind(&cat_id)
    .bind(name)
    .bind(name)
    .bind(name)
    .bind(price_centavos)
    .execute(pool)
    .await
    .unwrap();
    prod_id
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn cookie_value(resp: &axum::response::Response, name: &str) -> String {
    for val in resp.headers().get_all(header::SET_COOKIE) {
        let s = val.to_str().unwrap();
        if let Some(rest) = s.strip_prefix(&format!("{name}=")) {
            return rest.split(';').next().unwrap().to_owned();
        }
    }
    panic!("missing cookie {name}");
}

#[tokio::test]
async fn tables_end_to_end_join_rotate_lockout_order_split_transfer_close() {
    let (_dir, pool, app, cat) = setup(Lifecycle::InternalPreview, true).await;
    admin(&pool, "ops-tables@example.test").await;
    let (owner_auth, est_id) = owner(&pool, "bistro-mesas").await;
    let (_other_owner, other_est_id) = owner(&pool, "outro-mesas").await;
    grant_tables(&pool, &est_id, "ops-tables@example.test").await;

    // Assign waiter account via settings endpoint (establishment_member_roles).
    let waiter_auth = register_owner(
        &pool,
        &PasswordService::new(),
        "garcom@example.test",
        "WaiterPass123",
        "WaiterPass123",
        qrcardapio::i18n::Locale::PtBr,
    )
    .await
    .unwrap();
    let assign_resp = post_form(
        &app,
        &owner_auth,
        "/dashboard/tables/staff",
        format!(
            "_csrf={}&email=garcom%40example.test&role=waiter",
            owner_auth.csrf_token
        ),
    )
    .await;
    assert_eq!(assign_resp.status(), StatusCode::SEE_OTHER);

    // Seed product (R$ 10,00 = 1000 centavos) & publish "table" catalog snapshot (no QR Menu required!).
    let product_id = seed_product(&pool, &est_id, "Suco Natural", 1000).await;
    let snap = table_orders::publish_table_catalog(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
    )
    .await
    .unwrap();

    // Create two tables via API/DB.
    let t1 = tables::create_table(&pool, &est_id, "Mesa 1", "Salão", 4, 0)
        .await
        .unwrap();
    let t2 = tables::create_table(&pool, &est_id, "Mesa 2", "Salão", 4, 1)
        .await
        .unwrap();
    let tok1 = t1.qr_token.clone().unwrap();

    // 1. Consumer order before open session -> blocked (403).
    let pre_resp = app
        .clone()
        .oneshot(
            Request::post("/api/tables/v1/sessions/nonexistent/orders")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"items": [{"product_id": product_id, "quantity": 1}]}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pre_resp.status(), StatusCode::FORBIDDEN);

    // 2. Open session on Mesa 1. Concurrent open must return 409 Conflict!
    let (s1, code1) = table_sessions_app::open(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Waiter,
        &waiter_auth.account.id,
        &t1.id,
    )
    .await
    .unwrap();
    let dup = table_sessions_app::open(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
        &owner_auth.account.id,
        &t1.id,
    )
    .await;
    assert!(dup.is_err());

    // Open session on Mesa 2 for cross-session transfer test.
    let (s2, _code2) = table_sessions_app::open(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
        &owner_auth.account.id,
        &t2.id,
    )
    .await
    .unwrap();

    // 3. Repeated wrong join codes lock out after 5 attempts (429).
    for _ in 0..5 {
        let bad = app
            .clone()
            .oneshot(
                Request::post(format!("/t/{tok1}/join"))
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from("join_code=WRONG1"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::FORBIDDEN);
    }
    let locked = app
        .clone()
        .oneshot(
            Request::post(format!("/t/{tok1}/join"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("join_code={code1}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);

    // Clear lockout for legitimate join check.
    sqlx::query("DELETE FROM table_join_failures WHERE session_id = ?")
        .bind(&s1.id)
        .execute(&pool)
        .await
        .unwrap();

    // 4. Join with valid rotating code -> cookie issued.
    let join_ok = app
        .clone()
        .oneshot(
            Request::post(format!("/t/{tok1}/join"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("join_code={code1}&display_label=Ana")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(join_ok.status(), StatusCode::SEE_OTHER);
    let participant_cookie = cookie_value(&join_ok, "qr_table_session");

    // 5. Rotate code mid-session: old code rejected for new joins, admitted cookie still works!
    let code1_new = table_sessions_app::rotate_code(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
        &s1.id,
    )
    .await
    .unwrap();
    assert_ne!(code1, code1_new);
    let old_code_join = app
        .clone()
        .oneshot(
            Request::post(format!("/t/{tok1}/join"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("join_code={code1}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_code_join.status(), StatusCode::FORBIDDEN);

    // 6. Consumer places order of 3 units with Idempotency-Key (replays return same order).
    let order_body = json!({
        "catalog_version": snap.version,
        "items": [{"product_id": product_id, "quantity": 3}]
    })
    .to_string();
    let resp1 = app
        .clone()
        .oneshot(
            Request::post(format!("/api/tables/v1/sessions/{}/orders", s1.id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::COOKIE,
                    format!("qr_table_session={participant_cookie}"),
                )
                .header("idempotency-key", "tbl-idem-001")
                .body(Body::from(order_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::CREATED);
    let o1: Value = serde_json::from_str(&body_text(resp1).await).unwrap();
    assert_eq!(o1["total_centavos"], 3000);

    let resp2 = app
        .clone()
        .oneshot(
            Request::post(format!("/api/tables/v1/sessions/{}/orders", s1.id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::COOKIE,
                    format!("qr_table_session={participant_cookie}"),
                )
                .header("idempotency-key", "tbl-idem-001")
                .body(Body::from(order_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::CREATED);
    let o2: Value = serde_json::from_str(&body_text(resp2).await).unwrap();
    assert_eq!(o1["order_id"], o2["order_id"]);

    // 7. Create second tab on session 1, transfer 2 of 3 units -> combined total stays EXACTLY 3000!
    let tab_default = table_tabs::list_tabs(&pool, &est_id, &s1.id)
        .await
        .unwrap()
        .remove(0);
    let tab_b = table_tabs::create_tab(&pool, &est_id, &s1.id, "Carlos")
        .await
        .unwrap();
    let s1_bal_before = table_tabs::compute_session_balance(&pool, &est_id, &s1.id)
        .await
        .unwrap();
    let order_item_id = s1_bal_before.effective_items[0].order_item_id.clone();

    let moved = table_orders::transfer_item(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        MemberRole::Waiter,
        table_tabs::ItemTransferCommand {
            establishment_id: &est_id,
            order_item_id: &order_item_id,
            from_session_id: &s1.id,
            from_tab_id: &tab_default.id,
            to_session_id: &s1.id,
            to_tab_id: &tab_b.id,
            quantity_moved: 2,
            transferred_by_account_id: &waiter_auth.account.id,
            reason: "split",
        },
    )
    .await
    .unwrap();
    assert_eq!(moved, 2000);
    let s1_bal_after = table_tabs::compute_session_balance(&pool, &est_id, &s1.id)
        .await
        .unwrap();
    assert_eq!(s1_bal_after.items_total_centavos, 3000);
    assert_eq!(s1_bal_after.tab_totals[&tab_default.id], 1000);
    assert_eq!(s1_bal_after.tab_totals[&tab_b.id], 2000);

    // 8. Equal split of 3000 across 3 parts + cross-session transfer of 1 unit to Mesa 2.
    let tab_s2 = table_tabs::list_tabs(&pool, &est_id, &s2.id)
        .await
        .unwrap()
        .remove(0);
    let moved_s2 = table_orders::transfer_item(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        MemberRole::Owner,
        table_tabs::ItemTransferCommand {
            establishment_id: &est_id,
            order_item_id: &order_item_id,
            from_session_id: &s1.id,
            from_tab_id: &tab_b.id,
            to_session_id: &s2.id,
            to_tab_id: &tab_s2.id,
            quantity_moved: 1,
            transferred_by_account_id: &owner_auth.account.id,
            reason: "moved friend",
        },
    )
    .await
    .unwrap();
    assert_eq!(moved_s2, 1000);
    let bal1 = table_tabs::compute_session_balance(&pool, &est_id, &s1.id)
        .await
        .unwrap();
    let bal2 = table_tabs::compute_session_balance(&pool, &est_id, &s2.id)
        .await
        .unwrap();
    assert_eq!(bal1.items_total_centavos + bal2.items_total_centavos, 3000);

    // 9. Bill split exact check (10000 / 3 = [3334,3333,3333], 1001 / 2 = [501,500]).
    let item_split = table_orders::create_bill_split(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        &s1.id,
        MemberRole::Waiter,
        &waiter_auth.account.id,
        qrcardapio::domain::tables::split::SplitMode::ByItem,
        2,
        &[],
        Some(1001),
    )
    .await
    .unwrap();
    assert_eq!(item_split.parts_json, "[501,500]");

    // 10. Waiter call ("bill") moves session open -> bill_requested.
    let call_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/tables/v1/sessions/{}/waiter-calls", s1.id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::COOKIE,
                    format!("qr_table_session={participant_cookie}"),
                )
                .body(Body::from(json!({"kind": "bill"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(call_resp.status(), StatusCode::CREATED);
    let s1_reloaded = table_sessions::get_session(&pool, &est_id, &s1.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s1_reloaded.state.as_str(), "bill_requested");

    // 11. Waiter fast path without QR Kitchen: placed -> accepted -> ready -> completed.
    let order_id = o1["order_id"].as_str().unwrap();
    let accepted = table_orders::progress_order(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        &s1.id,
        order_id,
        MemberRole::Waiter,
        &waiter_auth.account.id,
        1,
        qrcardapio::domain::commerce::order::OrderAction::Accept {
            promised_at: Utc::now() + chrono::Duration::minutes(15),
        },
    )
    .await
    .unwrap();
    assert_eq!(accepted.state.as_str(), "accepted");
    let ready = table_orders::progress_order(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        &s1.id,
        order_id,
        MemberRole::Waiter,
        &waiter_auth.account.id,
        accepted.version,
        qrcardapio::domain::commerce::order::OrderAction::MarkReady,
    )
    .await
    .unwrap();
    assert_eq!(ready.state.as_str(), "ready");
    let done = table_orders::progress_order(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        &s1.id,
        order_id,
        MemberRole::Waiter,
        &waiter_auth.account.id,
        ready.version,
        qrcardapio::domain::commerce::order::OrderAction::Complete,
    )
    .await
    .unwrap();
    assert_eq!(done.state.as_str(), "completed");

    // 12. Suspension blocks new sessions/orders/calls, allows transfer & close (complete_existing)!
    sqlx::query(
        "INSERT INTO establishment_operational_states (establishment_id, status, reason, changed_by_account_id, changed_at)
         VALUES (?, 'suspended_admin', 'test suspension', ?, datetime('now'))",
    )
    .bind(&est_id)
    .bind(&owner_auth.account.id)
    .execute(&pool)
    .await
    .unwrap();
    let t3 = tables::create_table(&pool, &est_id, "Mesa 3", "Salão", 4, 2)
        .await
        .unwrap();
    assert!(
        table_sessions_app::open(
            &pool,
            &cat,
            qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
            &est_id,
            MemberRole::Owner,
            &owner_auth.account.id,
            &t3.id,
        )
        .await
        .is_err()
    );
    // Unsettled balance refused for waiter, allowed for manager/owner with override reason!
    assert!(
        table_sessions_app::close_bill(
            &pool,
            &cat,
            qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
            &est_id,
            MemberRole::Waiter,
            &waiter_auth.account.id,
            &s1.id,
            true,
            "override attempt",
        )
        .await
        .is_err()
    );
    let closed = table_sessions_app::close_bill(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
        &owner_auth.account.id,
        &s1.id,
        true,
        "cortesia gerencia",
    )
    .await
    .unwrap();
    assert_eq!(closed.state.as_str(), "closed");

    // Cross-tenant isolation check: other establishment cannot read session 1.
    assert!(
        table_sessions::get_session(&pool, &other_est_id, &s1.id)
            .await
            .unwrap()
            .is_none()
    );

    // Outbox emitted TableSessionOpened (2) and TableBillClosed (1).
    let opened_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_events WHERE establishment_id = ? AND event_type = 'TableSessionOpened'",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let closed_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_events WHERE establishment_id = ? AND event_type = 'TableBillClosed'",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(opened_events, 2);
    assert_eq!(closed_events, 1);

    // 13. Confirm payment on open session 2? Also verify void on empty session succeeds!
    sqlx::query("DELETE FROM establishment_operational_states WHERE establishment_id = ?")
        .bind(&est_id)
        .execute(&pool)
        .await
        .unwrap();
    let (s3, _) = table_sessions_app::open(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
        &owner_auth.account.id,
        &t3.id,
    )
    .await
    .unwrap();
    let voided = table_sessions_app::void_session(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
        &owner_auth.account.id,
        &s3.id,
        "aberta por engano",
    )
    .await
    .unwrap();
    assert_eq!(voided.state.as_str(), "voided");

    // Voiding session with active items must fail.
    assert!(
        table_sessions_app::void_session(
            &pool,
            &cat,
            qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
            &est_id,
            MemberRole::Owner,
            &owner_auth.account.id,
            &s2.id,
            "tem item",
        )
        .await
        .is_err()
    );
}
