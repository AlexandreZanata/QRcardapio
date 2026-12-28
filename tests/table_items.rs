//! Integration tests for QR Tables complete items (ADR-029): variations, add-ons (min/max and
//! qty), line notes, half-and-half items, guest catalog JSON, stale table-catalog notice,
//! pricing rule route on `/dashboard/menu/addons`, staff form idempotency, CSRF, role checks,
//! and cross-tenant isolation.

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
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::register_owner;
use qrcardapio::application::tables::{orders as table_orders, sessions as table_sessions_app};
use qrcardapio::domain::commerce::catalog_options::{AddonGroup, AddonOption, ProductVariation};
use qrcardapio::domain::commerce::half_and_half::HalfAndHalfPricingRule;
use qrcardapio::domain::commerce::order::{
    OrderAddonSelection, OrderHalfSelection, OrderItemSelection,
};
use qrcardapio::domain::commerce::order_payment::OfflineMethod;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::{ActorRole, MemberRole};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{
    addon_groups, addon_options, product_half_and_half, product_variations, tables,
};
use qrcardapio::infrastructure::security::PasswordService;
use support::*;

fn preview_catalog() -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "tables" {
            m.lifecycle = Lifecycle::InternalPreview;
        }
    }
    cat
}

async fn setup() -> (TempDir, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let cat = preview_catalog();
    let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat.clone()));
    (dir, pool, app, cat)
}

async fn grant_tables(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'tables', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'table items test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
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

async fn seed_pizzas(
    pool: &SqlitePool,
    est_id: &str,
) -> (&'static str, &'static str, &'static str, &'static str) {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
         VALUES ('cat-pz', ?, 'Pizzas', 0, 1, ?, ?)",
    )
    .bind(est_id)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    for (pid, name, price) in [
        ("p-cal", "Calabresa", 4000_i64),
        ("p-por", "Portuguesa", 4501_i64),
    ] {
        sqlx::query(
            "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, is_available, is_visible, position, created_at, updated_at)
             VALUES (?, ?, 'cat-pz', ?, ?, 1, 1, 0, ?, ?)",
        )
        .bind(pid)
        .bind(est_id)
        .bind(name)
        .bind(price)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        product_half_and_half::set_enabled(pool, est_id, pid, true, &now)
            .await
            .unwrap();
    }
    product_variations::save(
        pool,
        est_id,
        "p-cal",
        &ProductVariation {
            id: "v-cal-g".into(),
            name: "Grande".into(),
            name_en: "Large".into(),
            name_es: String::new(),
            price_centavos: 4000,
            is_available: true,
            position: 0,
        },
        &now,
    )
    .await
    .unwrap();
    product_variations::save(
        pool,
        est_id,
        "p-por",
        &ProductVariation {
            id: "v-por-g".into(),
            name: "Grande".into(),
            name_en: "Large".into(),
            name_es: String::new(),
            price_centavos: 4501,
            is_available: true,
            position: 0,
        },
        &now,
    )
    .await
    .unwrap();
    addon_groups::save(
        pool,
        est_id,
        &AddonGroup {
            id: "g-borda".into(),
            name: "Borda".into(),
            name_en: "Crust".into(),
            name_es: String::new(),
            min_select: 0,
            max_select: 1,
            position: 0,
        },
        &now,
    )
    .await
    .unwrap();
    addon_options::save(
        pool,
        est_id,
        "g-borda",
        &AddonOption {
            id: "o-cat".into(),
            name: "Catupiry".into(),
            name_en: "Catupiry".into(),
            name_es: String::new(),
            price_centavos: 500,
            max_quantity: 2,
            is_available: true,
            position: 0,
        },
        &now,
    )
    .await
    .unwrap();
    addon_groups::link_to_product(pool, est_id, "p-cal", "g-borda", 0, &now)
        .await
        .unwrap();
    addon_groups::link_to_product(pool, est_id, "p-por", "g-borda", 0, &now)
        .await
        .unwrap();
    ("p-cal", "p-por", "v-cal-g", "v-por-g")
}

#[tokio::test]
async fn tables_guest_and_staff_order_complete_items_with_halves_pricing_rule_and_staleness() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_sess, est_id) = owner(&pool, "tables-items").await;
    let (other_sess, other_est) = owner(&pool, "tables-items-other").await;
    grant_tables(&pool, &est_id, &owner_sess.account.id).await;
    grant_tables(&pool, &other_est, &other_sess.account.id).await;

    let mut waiter_sess = register_owner(
        &pool,
        &PasswordService::new(),
        "waiter-items@example.test",
        "WaiterPass123",
        "WaiterPass123",
        qrcardapio::i18n::Locale::PtBr,
    )
    .await
    .unwrap();
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut waiter_sess,
        "waiter",
        None,
    )
    .await;

    let (p_cal, p_por, v_cal, v_por) = seed_pizzas(&pool, &est_id).await;

    // 1. Before publishing table menu, /dashboard/tables warns and shows publish button.
    let board_missing = body_text(get(&app, &owner_sess, "/dashboard/tables").await).await;
    assert!(board_missing.contains("data-tables-catalog-notice"));
    assert!(board_missing.contains("/dashboard/tables/catalog/publish"));

    // 2. Pricing rule can be switched to average from /dashboard/menu/addons without Delivery!
    let addons_page = body_text(get(&app, &owner_sess, "/dashboard/menu/addons").await).await;
    assert!(addons_page.contains("/dashboard/menu/addons/half-and-half-pricing"));
    let bad_role = app
        .clone()
        .oneshot(
            Request::post("/dashboard/menu/addons/half-and-half-pricing")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", waiter_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&pricing_rule=invalid",
                    waiter_sess.csrf_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_role.status(), StatusCode::FORBIDDEN);
    let set_avg = app
        .clone()
        .oneshot(
            Request::post("/dashboard/menu/addons/half-and-half-pricing")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&pricing_rule=average",
                    owner_sess.csrf_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(set_avg.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        product_half_and_half::get_pricing_rule(&pool, &est_id)
            .await
            .unwrap(),
        HalfAndHalfPricingRule::Average
    );

    // Publish table catalog snapshot (v1).
    let snap1 = table_orders::publish_table_catalog(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
    )
    .await
    .unwrap();
    let board_fresh = body_text(get(&app, &owner_sess, "/dashboard/tables").await).await;
    assert!(!board_fresh.contains("data-tables-catalog-notice"));

    // Open table and admit guest.
    let table = tables::create_table(&pool, &est_id, "Mesa 3", "Salão", 4, 0)
        .await
        .unwrap();
    let tok = table.qr_token.clone().unwrap();
    let (session, join_code) = table_sessions_app::open(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
        &owner_sess.account.id,
        &table.id,
    )
    .await
    .unwrap();
    let join_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/t/{tok}/join"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "join_code={join_code}&display_label=Gui"
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    let guest_cookie = cookie_value(&join_resp, "qr_table_session");

    // 3. Guest page includes cart panel, catalog JSON, and dialog hooks.
    let guest_html = body_text(
        app.clone()
            .oneshot(
                Request::get(format!("/t/{tok}"))
                    .header(header::COOKIE, format!("qr_table_session={guest_cookie}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(guest_html.contains("data-table-cart"));
    assert!(guest_html.contains("id=\"table-catalog-data\""));
    assert!(guest_html.contains("id=\"table-item-dialog\""));
    assert!(guest_html.contains("Calabresa"));

    // 4. Guest places a half-and-half order with variation, add-on qty 2, and note!
    // Average of 4000 and 4501 = (8501 + 1) / 2 = 4251. Addon 2 * 500 = 1000. Total = 5251.
    let payload = json!({
        "catalog_version": snap1.version,
        "note": "Sem pressa",
        "items": [{
            "product_id": p_cal,
            "variation_id": v_cal,
            "quantity": 1,
            "addons": [{ "option_id": "o-cat", "quantity": 2 }],
            "note": "Bem assada",
            "half": { "product_id": p_por, "variation_id": v_por }
        }]
    })
    .to_string();
    let res = app
        .clone()
        .oneshot(
            Request::post(format!("/api/tables/v1/sessions/{}/orders", session.id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, format!("qr_table_session={guest_cookie}"))
                .header("idempotency-key", "guest-half-1")
                .body(Body::from(payload.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let order_json: Value = serde_json::from_str(&body_text(res).await).unwrap();
    assert_eq!(order_json["total_centavos"], 5251);

    let note_saved: String = sqlx::query_scalar(
        "SELECT n.note FROM delivery_order_item_notes n
         JOIN order_items oi ON oi.establishment_id = n.establishment_id AND oi.id = n.order_item_id
         WHERE oi.establishment_id = ? AND oi.order_id = ?",
    )
    .bind(&est_id)
    .bind(order_json["order_id"].as_str().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(note_saved, "Bem assada");

    // 5. Staff form supports variation, add-on qty, half, line note, and idempotency key!
    let tab_id: String = sqlx::query_scalar(
        "SELECT id FROM table_tabs WHERE establishment_id = ? AND session_id = ?",
    )
    .bind(&est_id)
    .bind(&session.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let staff_form = format!(
        "_csrf={}&idempotency_key=staff-idem-9&catalog_version={}&tab_id={tab_id}\
         &product_id={p_cal}:{v_cal}&half_product_id={p_por}:{v_por}&quantity=1\
         &addon_qty:o-cat=1&item_note=Sem+azeitona&note=Mesa+janela",
        waiter_sess.csrf_token, snap1.version
    );
    let s1 = app
        .clone()
        .oneshot(
            Request::post(format!("/dashboard/tables/sessions/{}/orders", session.id))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", waiter_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(staff_form.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(s1.status(), StatusCode::SEE_OTHER);
    // Double submit with the same idempotency_key returns cleanly without a second order.
    let s2 = app
        .clone()
        .oneshot(
            Request::post(format!("/dashboard/tables/sessions/{}/orders", session.id))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", waiter_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(staff_form.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(s2.status(), StatusCode::SEE_OTHER);
    let order_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM orders WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(order_count, 2);

    // Cross-tenant staff order returns 404.
    let cross_form = staff_form.replace(&waiter_sess.csrf_token, &other_sess.csrf_token);
    let cross = app
        .clone()
        .oneshot(
            Request::post(format!("/dashboard/tables/sessions/{}/orders", session.id))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", other_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(cross_form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross.status(), StatusCode::NOT_FOUND);

    // 6. Changing pricing rule marks the published table catalog outdated on /dashboard/tables.
    product_half_and_half::set_pricing_rule_and_mark_dirty(
        &pool,
        &est_id,
        HalfAndHalfPricingRule::Highest,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    let board_outdated = body_text(get(&app, &owner_sess, "/dashboard/tables").await).await;
    assert!(board_outdated.contains("data-tables-catalog-notice"));

    // Republish -> stale catalog_version rejected with 409 repriced.
    let snap2 = table_orders::publish_table_catalog(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
    )
    .await
    .unwrap();
    assert!(snap2.version > snap1.version);
    let stale_res = app
        .clone()
        .oneshot(
            Request::post(format!("/api/tables/v1/sessions/{}/orders", session.id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, format!("qr_table_session={guest_cookie}"))
                .header("idempotency-key", "guest-stale-ver")
                .body(Body::from(payload))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stale_res.status(), StatusCode::CONFLICT);
    assert!(
        body_text(stale_res)
            .await
            .contains("commerce.checkout_repriced")
    );

    // 7. Reusing a staff idempotency key with a DIFFERENT product returns 409 mismatch (no success flash).
    let mismatch_form = format!(
        "_csrf={}&idempotency_key=staff-idem-9&catalog_version={}&tab_id={tab_id}\
         &product_id={p_por}:{v_por}&quantity=2&item_note=Outro+pedido&note=Mesa+janela",
        waiter_sess.csrf_token, snap2.version
    );
    let mismatch_res = app
        .clone()
        .oneshot(
            Request::post(format!("/dashboard/tables/sessions/{}/orders", session.id))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", waiter_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(mismatch_form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mismatch_res.status(), StatusCode::CONFLICT);
    assert!(
        body_text(mismatch_res)
            .await
            .contains("tables.error.idempotency_mismatch")
    );

    // 8. Pasted tab in item note is normalized to a space; control newline is still rejected.
    let tab_note_res = table_orders::place_order(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        table_orders::PlaceTableOrder {
            establishment_id: &est_id,
            session_id: &session.id,
            tab_id: &tab_id,
            actor_role: ActorRole::Member(MemberRole::Owner),
            participant_id: None,
            catalog_version: Some(snap2.version),
            items: vec![OrderItemSelection {
                product_id: p_cal.into(),
                variation_id: Some(v_cal.into()),
                quantity: 1,
                addons: vec![],
                half: None,
            }],
            item_notes: vec!["Sem\tcebola".into()],
            note: "",
            idempotency_key: Some("staff-tab-note"),
            payment_method: OfflineMethod::Cash,
        },
    )
    .await
    .unwrap();
    let saved_tab_note: String = sqlx::query_scalar(
        "SELECT n.note FROM delivery_order_item_notes n
         JOIN order_items oi ON oi.establishment_id = n.establishment_id AND oi.id = n.order_item_id
         WHERE oi.establishment_id = ? AND oi.order_id = ?",
    )
    .bind(&est_id)
    .bind(&tab_note_res.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(saved_tab_note, "Sem cebola");

    let ctrl_err = table_orders::place_order(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        table_orders::PlaceTableOrder {
            establishment_id: &est_id,
            session_id: &session.id,
            tab_id: &tab_id,
            actor_role: ActorRole::Member(MemberRole::Owner),
            participant_id: None,
            catalog_version: Some(snap2.version),
            items: vec![OrderItemSelection {
                product_id: p_cal.into(),
                variation_id: Some(v_cal.into()),
                quantity: 1,
                addons: vec![],
                half: None,
            }],
            item_notes: vec!["Sem\ncebola".into()],
            note: "",
            idempotency_key: Some("staff-ctrl-note"),
            payment_method: OfflineMethod::Cash,
        },
    )
    .await;
    assert_eq!(
        ctrl_err.unwrap_err().i18n_key(),
        "error.tables_invalid_note"
    );

    // 9. Wrong add-on count and invalid half return 422 with dedicated keys when version matches.
    let now = Utc::now().to_rfc3339();
    addon_groups::save(
        &pool,
        &est_id,
        &AddonGroup {
            id: "g-req".into(),
            name: "Borda obrigatória".into(),
            name_en: String::new(),
            name_es: String::new(),
            min_select: 1,
            max_select: 1,
            position: 1,
        },
        &now,
    )
    .await
    .unwrap();
    addon_options::save(
        &pool,
        &est_id,
        "g-req",
        &AddonOption {
            id: "o-req".into(),
            name: "Cheddar".into(),
            name_en: String::new(),
            name_es: String::new(),
            price_centavos: 400,
            max_quantity: 1,
            is_available: true,
            position: 0,
        },
        &now,
    )
    .await
    .unwrap();
    addon_groups::link_to_product(&pool, &est_id, p_cal, "g-req", 1, &now)
        .await
        .unwrap();
    let snap3 = table_orders::publish_table_catalog(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
    )
    .await
    .unwrap();
    let missing_addon = table_orders::place_order(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        table_orders::PlaceTableOrder {
            establishment_id: &est_id,
            session_id: &session.id,
            tab_id: &tab_id,
            actor_role: ActorRole::Member(MemberRole::Owner),
            participant_id: None,
            catalog_version: Some(snap3.version),
            items: vec![OrderItemSelection {
                product_id: p_cal.into(),
                variation_id: Some(v_cal.into()),
                quantity: 1,
                addons: vec![],
                half: None,
            }],
            item_notes: vec![String::new()],
            note: "",
            idempotency_key: Some("staff-missing-addon"),
            payment_method: OfflineMethod::Cash,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        missing_addon.status_code(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(missing_addon.i18n_key(), "tables.error.invalid_addons");

    let bad_half = table_orders::place_order(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        table_orders::PlaceTableOrder {
            establishment_id: &est_id,
            session_id: &session.id,
            tab_id: &tab_id,
            actor_role: ActorRole::Member(MemberRole::Owner),
            participant_id: None,
            catalog_version: Some(snap3.version),
            items: vec![OrderItemSelection {
                product_id: p_cal.into(),
                variation_id: Some(v_cal.into()),
                quantity: 1,
                addons: vec![OrderAddonSelection {
                    option_id: "o-req".into(),
                    quantity: 1,
                }],
                half: Some(OrderHalfSelection {
                    product_id: p_cal.into(),
                    variation_id: Some(v_cal.into()),
                }),
            }],
            item_notes: vec![String::new()],
            note: "",
            idempotency_key: Some("staff-bad-half"),
            payment_method: OfflineMethod::Cash,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(bad_half.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_half.i18n_key(), "tables.error.invalid_half");

    // The staff form explains each group in words and marks the required one.
    let session_page = format!("/dashboard/tables/sessions/{}", session.id);
    let staff_page = body_text(get(&app, &owner_sess, &session_page).await).await;
    assert!(staff_page.contains(
        "data-i18n=\"storefront.option_exact_one\" data-i18n-args='{\"min\":1,\"max\":1}'>\
         Escolha 1 opção.</p>"
    ));
    assert!(staff_page.contains("data-i18n=\"storefront.required_badge\">Obrigatório</span>"));
    assert!(!staff_page.contains("(1–1)"));
    // i18n.js replaces the whole text of `data-price-centavos` elements: never on a choice.
    assert!(!staff_page.contains("data-price-centavos"));
    assert!(staff_page.contains("data-unit-price="));
    let overview = body_text(get(&app, &owner_sess, "/dashboard").await).await;
    assert!(overview.contains("class=\"dashboard-modules\""));
}
