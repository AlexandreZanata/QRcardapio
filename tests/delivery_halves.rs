//! Integration tests for half-and-half items across catalog snapshots, pricing rules,
//! unit copy, analytics labels, kitchen sold-out chooser, `/c/{slug}` stability, and module refusals (ADR-026).

#[allow(dead_code)]
#[path = "delivery/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "commerce/order_fixtures.rs"]
mod order_fixtures;
#[path = "commercial/support.rs"]
mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use serde_json::json;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::application::delivery::orders as delivery_order_ops;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::kitchen::stations::{self, StationInput};
use qrcardapio::application::publishing::{PublishLocks, publish_establishment};
use qrcardapio::domain::commerce::catalog_options::{AddonGroup, AddonOption, ProductVariation};
use qrcardapio::domain::commerce::catalog_snapshot::CatalogContent;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::infrastructure::database::queries::{
    addon_groups, addon_options, catalog_snapshots, delivery_orders, product_half_and_half,
    product_variations, units_copy,
};
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use qrcardapio::rendering::storefront::StorefrontCatalogJson;

use fixture::{
    ORIGIN, Shop, body, checkout, expect_json, grant_preview, post_json, preview_catalog,
    preview_router, submit,
};
use support::{assign_role_via_invite, config, get, harness, owner};

async fn grant_module(pool: &sqlx::SqlitePool, est_id: &str, grantor_id: &str, module: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'halves module test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(module)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_pizza_catalog(pool: &sqlx::SqlitePool, est_id: &str) {
    let now = Utc::now().to_rfc3339();
    for (cid, name, pos) in [("cat-pizzas", "Pizzas", 0), ("cat-drinks", "Bebidas", 1)] {
        sqlx::query(
            "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
             VALUES (?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(cid)
        .bind(est_id)
        .bind(name)
        .bind(pos)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    }
    for (pid, cid, name, name_en, name_es, price) in [
        (
            "p-calabresa",
            "cat-pizzas",
            "Calabresa",
            "Pepperoni",
            "Calabresa ES",
            4000,
        ),
        (
            "p-portuguesa",
            "cat-pizzas",
            "Portuguesa",
            "Portuguese",
            "Portuguesa ES",
            4501,
        ),
        ("p-margherita", "cat-pizzas", "Margherita", "", "", 3800),
        ("p-required", "cat-pizzas", "Especial", "", "", 5000),
        ("p-plain", "cat-pizzas", "Simples", "", "", 3000),
        ("p-all-out", "cat-pizzas", "EsgotadaTam", "", "", 3500),
        ("p-drink", "cat-drinks", "Refrigerante", "", "", 800),
    ] {
        sqlx::query(
            "INSERT INTO products (id, establishment_id, category_id, name, name_en, name_es,
                price_centavos, is_available, is_visible, position, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, 1, 1, 0, ?, ?)",
        )
        .bind(pid)
        .bind(est_id)
        .bind(cid)
        .bind(name)
        .bind(name_en)
        .bind(name_es)
        .bind(price)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    }
    for (vid, pid, name, price, available) in [
        ("v-cal-m", "p-calabresa", "Média", 4000, true),
        ("v-cal-g", "p-calabresa", "Grande", 5000, true),
        ("v-por-m", "p-portuguesa", " média ", 4501, true),
        ("v-por-g", "p-portuguesa", "grande", 6001, true),
        ("v-mar-m", "p-margherita", "Média", 3800, true),
        ("v-req-g", "p-required", "Grande", 5000, true),
        ("v-out-m", "p-all-out", "Média", 3500, false),
    ] {
        product_variations::save(
            pool,
            est_id,
            pid,
            &ProductVariation {
                id: vid.into(),
                name: name.into(),
                name_en: String::new(),
                name_es: String::new(),
                price_centavos: price,
                position: 0,
                is_available: available,
            },
            &now,
        )
        .await
        .unwrap();
    }
    let grp = AddonGroup {
        id: "grp-req".into(),
        name: "Borda obrigatória".into(),
        name_en: String::new(),
        name_es: String::new(),
        min_select: 1,
        max_select: 1,
        position: 0,
    };
    addon_groups::save(pool, est_id, &grp, &now).await.unwrap();
    addon_options::save(
        pool,
        est_id,
        "grp-req",
        &AddonOption {
            id: "opt-catupiry".into(),
            name: "Catupiry".into(),
            name_en: String::new(),
            name_es: String::new(),
            price_centavos: 500,
            position: 0,
            max_quantity: 1,
            is_available: true,
        },
        &now,
    )
    .await
    .unwrap();
    addon_groups::link_to_product(pool, est_id, "p-required", "grp-req", 0, &now)
        .await
        .unwrap();
}

async fn mark_halves(
    app: &axum::Router,
    owner: &qrcardapio::application::auth::AuthSuccess,
    ids: &[&str],
) {
    for pid in ids {
        assert_eq!(
            submit(
                app,
                owner,
                &format!("/dashboard/products/{pid}/half-and-half"),
                "enabled=1",
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
    }
}

#[tokio::test]
async fn toggle_permissions_and_cross_tenant_isolation() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "halves-perm", 0).await;
    let (_other_owner, other_id) = owner(&h.pool, "halves-perm-other").await;
    grant_preview(&h, &shop).await;
    insert_pizza_catalog(&h.pool, &shop.id).await;

    let (mut waiter, _) = owner(&h.pool, "waiter-half-home").await;
    assign_role_via_invite(
        &h.pool,
        &shop.id,
        &shop.owner,
        MemberRole::Owner,
        &mut waiter,
        "waiter",
        None,
    )
    .await;
    let denied = submit(
        &app,
        &waiter,
        "/dashboard/products/p-calabresa/half-and-half",
        "enabled=bogus",
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/products/p-calabresa/half-and-half",
            "enabled=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert!(
        product_half_and_half::is_enabled(&h.pool, &shop.id, "p-calabresa")
            .await
            .unwrap()
    );
    assert!(
        !product_half_and_half::is_enabled(&h.pool, &other_id, "p-calabresa")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn unit_copy_copies_half_and_half_flag() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "halves-copy", 0).await;
    let (_other_owner, other_id) = owner(&h.pool, "halves-copy-dst").await;
    grant_preview(&h, &shop).await;
    insert_pizza_catalog(&h.pool, &shop.id).await;
    mark_halves(&app, &shop.owner, &["p-calabresa"]).await;

    sqlx::query(
        "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'owner', datetime('now'))",
    )
    .bind(&other_id)
    .bind(&shop.owner.account.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let copy_now = Utc::now();
    let copy_key = Uuid::new_v4().to_string();
    units_copy::copy_menu_between_units(
        &h.pool,
        units_copy::MenuCopy {
            source_est_id: &shop.id,
            target_est_id: &other_id,
            account_id: &shop.owner.account.id,
            idempotency_key: &copy_key,
            now: &copy_now.to_rfc3339(),
            keys_expired_before: &(copy_now - chrono::Duration::days(1)).to_rfc3339(),
        },
    )
    .await
    .unwrap();
    let copied_flags: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM product_half_and_half WHERE establishment_id = ?")
            .bind(&other_id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(copied_flags, 1);
}

#[tokio::test]
async fn legacy_snapshots_decode_and_static_menu_stays_byte_identical() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "halves-compat", 0).await;
    grant_preview(&h, &shop).await;
    insert_pizza_catalog(&h.pool, &shop.id).await;

    let legacy_content: CatalogContent = serde_json::from_value(json!({
        "schema_version": 1,
        "categories": [{
            "id": "c1", "name": "Pizzas", "name_en": "", "name_es": "",
            "description": "", "description_en": "", "description_es": "",
            "products": [{
                "id": "p1", "name": "Calabresa", "name_en": "", "name_es": "",
                "description": "", "description_en": "", "description_es": "",
                "price_centavos": 4000, "is_available": true,
                "variations": [], "addon_groups": []
            }]
        }]
    }))
    .unwrap();
    let serialized = serde_json::to_value(&legacy_content).unwrap();
    assert!(serialized.get("half_and_half_pricing").is_none());
    assert!(
        serialized["categories"][0]["products"][0]
            .get("half_and_half")
            .is_none()
    );

    let legacy_sf: StorefrontCatalogJson = serde_json::from_value(json!({
        "establishment_id": "e1", "slug": "loja", "name": "Loja",
        "description": "", "description_en": "", "description_es": "",
        "accent_color": "#263be8", "catalog_version": 1, "storefront_version": 1,
        "logo_url": null, "cover_url": null, "categories": [], "zones": [],
        "schedule": {
            "time_zone": "America/Sao_Paulo", "delivery": true, "pickup": true,
            "minimum_centavos": 0, "acceptance_minutes": 10, "paused": false,
            "weekly": ["00:00-24:00"]
        },
        "payments": {
            "accept_cash": true, "accept_card_on_delivery": false,
            "accept_pix_on_delivery": false, "pickup_instructions": ""
        }
    }))
    .unwrap();
    assert!(!legacy_sf.schedule.scheduling_enabled);
    assert!(legacy_sf.half_and_half_pricing.is_default());

    let cfg = config(&h.dir, false);
    let locks = PublishLocks::default();
    publish_establishment(&h.pool, &cfg, &locks, &shop.id)
        .await
        .unwrap();
    let menu_html = body(
        app.clone()
            .oneshot(Request::get(shop.menu()).body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert!(!menu_html.contains("half_and_half"));
    let menu_before =
        std::fs::read(cfg.published_dir().join(shop.slug).join("index.html")).unwrap();
    qrcardapio::application::publishing::republish_all(&h.pool, &cfg, &locks)
        .await
        .unwrap();
    let menu_after = std::fs::read(cfg.published_dir().join(shop.slug).join("index.html")).unwrap();
    assert_eq!(menu_before, menu_after);
}

#[tokio::test]
async fn pricing_rules_and_invalid_combinations_including_all_sold_out_variations() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "halves-rules", 0).await;
    grant_preview(&h, &shop).await;
    insert_pizza_catalog(&h.pool, &shop.id).await;
    mark_halves(
        &app,
        &shop.owner,
        &[
            "p-calabresa",
            "p-portuguesa",
            "p-required",
            "p-plain",
            "p-all-out",
            "p-drink",
        ],
    )
    .await;
    shop.publish(&app).await;

    let ver = shop.catalog_version(&h).await;
    let valid_quote = json!({
        "catalog_version": ver,
        "fulfillment": "pickup",
        "lines": [{
            "product_id": "p-calabresa", "variation_id": "v-cal-m", "quantity": 1, "options": [],
            "half": { "product_id": "p-portuguesa", "variation_id": "v-por-m" }
        }]
    });
    let priced = expect_json(
        post_json(&app, &shop.api("quotes"), &valid_quote, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(priced["total_centavos"], 4501);

    for bad_half in [
        json!({ "product_id": "p-calabresa", "variation_id": "v-cal-m" }),
        json!({ "product_id": "p-margherita", "variation_id": "v-mar-m" }),
        json!({ "product_id": "p-portuguesa", "variation_id": "v-por-g" }),
        json!({ "product_id": "p-drink", "variation_id": null }),
    ] {
        let mut req = valid_quote.clone();
        req["lines"][0]["half"] = bad_half;
        let q = expect_json(
            post_json(&app, &shop.api("quotes"), &req, ORIGIN, None).await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(
            q["lines"][0]["available"], false,
            "expected invalid half: {q}"
        );
    }

    // Required add-on group missing on first product is refused.
    let req_addon_missing = json!({
        "catalog_version": ver,
        "fulfillment": "pickup",
        "lines": [{
            "product_id": "p-calabresa", "variation_id": "v-cal-g", "quantity": 1, "options": [],
            "half": { "product_id": "p-required", "variation_id": "v-req-g" }
        }]
    });
    let missing_q = expect_json(
        post_json(&app, &shop.api("quotes"), &req_addon_missing, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(missing_q["lines"][0]["available"], false);

    // Point 15: a product whose variations are ALL sold out cannot pair with a variationless product.
    let sold_out_vars_pair = json!({
        "catalog_version": ver,
        "fulfillment": "pickup",
        "lines": [{
            "product_id": "p-plain", "variation_id": null, "quantity": 1, "options": [],
            "half": { "product_id": "p-all-out", "variation_id": null }
        }]
    });
    let bad_var_q = expect_json(
        post_json(&app, &shop.api("quotes"), &sold_out_vars_pair, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(bad_var_q["lines"][0]["available"], false);

    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/settings",
            "accept_cash=1&default_prep_minutes=20&half_and_half_pricing=average",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let ver_avg = shop.catalog_version(&h).await;
    let avg_req = json!({
        "catalog_version": ver_avg,
        "fulfillment": "pickup",
        "lines": [{
            "product_id": "p-calabresa", "variation_id": "v-cal-m", "quantity": 1, "options": [],
            "half": { "product_id": "p-portuguesa", "variation_id": "v-por-m" }
        }]
    });
    let avg_quote = expect_json(
        post_json(&app, &shop.api("quotes"), &avg_req, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(avg_quote["total_centavos"], 4251);
}

#[tokio::test]
async fn immutability_and_kitchen_half_sold_out_chooser() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "halves-kds", 0).await;
    grant_preview(&h, &shop).await;
    grant_module(&h.pool, &shop.id, &shop.owner.account.id, "kitchen").await;
    insert_pizza_catalog(&h.pool, &shop.id).await;
    mark_halves(&app, &shop.owner, &["p-calabresa", "p-portuguesa"]).await;
    shop.publish(&app).await;

    let station_id = stations::create_station(
        &h.pool,
        StationInput {
            establishment_id: &shop.id,
            sector_id: None,
            name: "Pizza",
            is_default: true,
            delay_warn_minutes: 15,
            delay_critical_minutes: 25,
            position: 0,
        },
    )
    .await
    .unwrap();

    let ver = shop.catalog_version(&h).await;
    let req = json!({
        "catalog_version": ver,
        "fulfillment": "pickup",
        "lines": [{
            "product_id": "p-calabresa", "variation_id": "v-cal-m", "quantity": 1, "options": [],
            "half": { "product_id": "p-portuguesa", "variation_id": "v-por-m" }
        }]
    });
    let priced = expect_json(
        post_json(&app, &shop.api("quotes"), &req, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    let receipt = expect_json(
        post_json(
            &app,
            &shop.api("orders"),
            &checkout(&req, &priced, None),
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let order = delivery_orders::find_order_by_public_id(
        &h.pool,
        &shop.id,
        receipt["order_id"].as_str().unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    let items = delivery_orders::list_order_items(&h.pool, &shop.id, &order.id)
        .await
        .unwrap();
    assert_eq!(items[0].product_id, "p-calabresa");
    assert_eq!(items[0].name, "½ Calabresa + ½ Portuguesa");
    assert_eq!(items[0].name_en, "½ Pepperoni + ½ Portuguese");
    assert_eq!(items[0].name_es, "½ Calabresa ES + ½ Portuguesa ES");

    let halves: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT position, product_id, whole_price_centavos FROM order_item_halves
         WHERE establishment_id = ? AND order_item_id = ? ORDER BY position",
    )
    .bind(&shop.id)
    .bind(&items[0].id)
    .fetch_all(&h.pool)
    .await
    .unwrap();
    assert_eq!(
        halves,
        vec![
            (1, "p-calabresa".into(), 4000),
            (2, "p-portuguesa".into(), 4501)
        ]
    );
    assert!(
        sqlx::query(
            "UPDATE order_item_halves SET whole_price_centavos = 1 WHERE order_item_id = ?"
        )
        .bind(&items[0].id)
        .execute(&h.pool)
        .await
        .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM order_item_halves WHERE order_item_id = ?")
            .bind(&items[0].id)
            .execute(&h.pool)
            .await
            .is_err()
    );

    delivery_order_ops::transition_staff_order(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        &shop.id,
        MemberRole::Owner,
        &shop.owner.account.id,
        &order.id,
        "accepted",
        order.version,
        None,
        None,
        Utc::now(),
    )
    .await
    .unwrap();
    dispatch_batch(&h.pool, CONSUMERS, Utc::now())
        .await
        .unwrap();
    let kds_html = body(
        get(
            &app,
            &shop.owner,
            &format!("/dashboard/kitchen/display/{station_id}"),
        )
        .await,
    )
    .await;
    assert!(kds_html.contains("½ Calabresa + ½ Portuguesa"));
    assert!(kds_html.contains("data-half-product-id=\"p-calabresa\""));
    assert!(kds_html.contains("data-half-product-id=\"p-portuguesa\""));

    let sold_out = submit(
        &app,
        &shop.owner,
        "/dashboard/kitchen/products/p-portuguesa/availability",
        "available=0&return_to=/dashboard/kitchen",
    )
    .await;
    assert_eq!(sold_out.status(), StatusCode::SEE_OTHER);
    let snap = catalog_snapshots::current(&h.pool, &shop.id, "storefront")
        .await
        .unwrap()
        .unwrap()
        .decode()
        .unwrap();
    assert!(!snap.product("p-portuguesa").unwrap().is_available);
}

#[tokio::test]
async fn analytics_keeps_first_half_label_after_whole_and_half_orders() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "halves-analytics", 0).await;
    grant_preview(&h, &shop).await;
    insert_pizza_catalog(&h.pool, &shop.id).await;
    mark_halves(&app, &shop.owner, &["p-calabresa", "p-portuguesa"]).await;
    shop.publish(&app).await;
    let ver = shop.catalog_version(&h).await;

    // 1) Whole Calabresa order (4000), then 2) Half Calabresa + Portuguesa order (4501).
    let whole_req = json!({
        "catalog_version": ver,
        "fulfillment": "pickup",
        "lines": [{ "product_id": "p-calabresa", "variation_id": "v-cal-m", "quantity": 1, "options": [] }]
    });
    let half_req = json!({
        "catalog_version": ver,
        "fulfillment": "pickup",
        "lines": [{
            "product_id": "p-calabresa", "variation_id": "v-cal-m", "quantity": 1, "options": [],
            "half": { "product_id": "p-portuguesa", "variation_id": "v-por-m" }
        }]
    });
    for req in [whole_req, half_req] {
        let priced = expect_json(
            post_json(&app, &shop.api("quotes"), &req, ORIGIN, None).await,
            StatusCode::OK,
        )
        .await;
        let receipt = expect_json(
            post_json(
                &app,
                &shop.api("orders"),
                &checkout(&req, &priced, None),
                ORIGIN,
                Some(Uuid::new_v4()),
            )
            .await,
            StatusCode::CREATED,
        )
        .await;
        let mut ord = delivery_orders::find_order_by_public_id(
            &h.pool,
            &shop.id,
            receipt["order_id"].as_str().unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
        for to in ["accepted", "ready", "completed"] {
            ord = delivery_order_ops::transition_staff_order(
                &h.pool,
                &preview_catalog(),
                Enforcement::NotEnforced,
                &shop.id,
                MemberRole::Owner,
                &shop.owner.account.id,
                &ord.id,
                to,
                ord.version,
                None,
                None,
                Utc::now(),
            )
            .await
            .unwrap();
        }
        dispatch_batch(&h.pool, CONSUMERS, Utc::now())
            .await
            .unwrap();
    }

    let (label, qty, gross): (String, i64, i64) = sqlx::query_as(
        "SELECT product_label, quantity, gross_centavos
         FROM analytics_product_aggregates
         WHERE establishment_id = ? AND product_key = 'p-calabresa' AND source = 'live'",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(label, "Calabresa");
    assert_eq!(qty, 2);
    assert_eq!(gross, 8501);
}

#[test]
fn other_channels_accept_half_field() {
    let table_item: qrcardapio::http::handlers::tables::api::ConsumerItemInput =
        serde_json::from_value(json!({
            "product_id": "p1",
            "quantity": 1,
            "half": { "product_id": "p2" }
        }))
        .unwrap();
    assert_eq!(table_item.half.unwrap().product_id, "p2");

    let ext_line: qrcardapio::application::connect::external_orders::ExternalOrderLineInput =
        serde_json::from_value(json!({
            "product_id": "p1",
            "quantity": 1,
            "half": { "product_id": "p2" }
        }))
        .unwrap();
    assert_eq!(ext_line.half.unwrap().product_id, "p2");
}

#[tokio::test]
async fn tables_staff_order_form_accepts_and_prices_half_field() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let (owner_sess, est_id) = owner(&h.pool, "halves-tables-accept").await;
    grant_module(&h.pool, &est_id, &owner_sess.account.id, "tables").await;
    insert_pizza_catalog(&h.pool, &est_id).await;
    mark_halves(&app, &owner_sess, &["p-calabresa", "p-portuguesa"]).await;
    let now = Utc::now().to_rfc3339();
    catalog_snapshots::publish(&h.pool, &est_id, "table", &now)
        .await
        .unwrap();
    let table_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO restaurant_tables (id, establishment_id, label, area, capacity, position, is_active, created_at, updated_at)
         VALUES (?, ?, 'Mesa 1', 'Salao', 4, 0, 1, ?, ?)",
    )
    .bind(&table_id)
    .bind(&est_id)
    .bind(&now)
    .bind(&now)
    .execute(&h.pool)
    .await
    .unwrap();
    let session_id = Uuid::now_v7().to_string();
    let tab_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO table_sessions (id, establishment_id, table_id, state, version, business_date, opened_by_account_id, opened_at, updated_at)
         VALUES (?, ?, ?, 'open', 1, date('now'), ?, ?, ?)",
    )
    .bind(&session_id)
    .bind(&est_id)
    .bind(&table_id)
    .bind(&owner_sess.account.id)
    .bind(&now)
    .bind(&now)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO table_tabs (id, establishment_id, session_id, label, is_default, created_at)
         VALUES (?, ?, ?, 'Principal', 1, ?)",
    )
    .bind(&tab_id)
    .bind(&est_id)
    .bind(&session_id)
    .bind(&now)
    .execute(&h.pool)
    .await
    .unwrap();

    let res = submit(
        &app,
        &owner_sess,
        &format!("/dashboard/tables/sessions/{session_id}/orders"),
        &format!(
            "tab_id={tab_id}&product_id=p-calabresa:v-cal-g&quantity=1&half_product_id=p-portuguesa:v-por-g"
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let total: i64 =
        sqlx::query_scalar("SELECT total_centavos FROM orders WHERE establishment_id = ? LIMIT 1")
            .bind(&est_id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(total, 6001);
}

#[tokio::test]
async fn pos_counter_sale_accepts_and_prices_half_field() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let (owner_sess, est_id) = owner(&h.pool, "halves-pos-accept").await;
    grant_module(&h.pool, &est_id, &owner_sess.account.id, "pos").await;
    insert_pizza_catalog(&h.pool, &est_id).await;
    mark_halves(&app, &owner_sess, &["p-calabresa", "p-portuguesa"]).await;
    let now = Utc::now().to_rfc3339();
    let op_id = Uuid::now_v7().to_string();
    let reg_id = Uuid::now_v7().to_string();
    let sess_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO pos_operators (id, establishment_id, account_id, display_code, is_active, created_at, updated_at)
         VALUES (?, ?, ?, 'OP1', 1, ?, ?)",
    )
    .bind(&op_id)
    .bind(&est_id)
    .bind(&owner_sess.account.id)
    .bind(&now)
    .bind(&now)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pos_cash_registers (id, establishment_id, name, is_active, created_at, updated_at)
         VALUES (?, ?, 'Caixa 1', 1, ?, ?)",
    )
    .bind(&reg_id)
    .bind(&est_id)
    .bind(&now)
    .bind(&now)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pos_cash_sessions (id, establishment_id, cash_register_id, opened_by_operator_id, state, version, business_date, opening_float_centavos, opened_at, updated_at)
         VALUES (?, ?, ?, ?, 'open', 1, date('now'), 0, ?, ?)",
    )
    .bind(&sess_id)
    .bind(&est_id)
    .bind(&reg_id)
    .bind(&op_id)
    .bind(&now)
    .bind(&now)
    .execute(&h.pool)
    .await
    .unwrap();
    let res = app
        .clone()
        .oneshot(
            Request::post("/dashboard/pos/sales")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&idempotency_key=pos-half-accept-1&cash_session_id={sess_id}\
                     &product_id=p-calabresa:v-cal-g&half_product_id=p-portuguesa:v-por-g\
                     &quantity=1&line_discount_kind=none&line_discount_value=0\
                     &order_discount_kind=none&order_discount_value=0\
                     &cash_amount=60,01&cash_tendered=60,01&complete_now=1",
                    owner_sess.csrf_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let total: i64 =
        sqlx::query_scalar("SELECT total_centavos FROM orders WHERE establishment_id = ? LIMIT 1")
            .bind(&est_id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(total, 6001);
}

#[tokio::test]
async fn toggling_half_and_half_marks_storefront_unpublished_changes() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "halves-unpub", 0).await;
    grant_preview(&h, &shop).await;
    insert_pizza_catalog(&h.pool, &shop.id).await;
    shop.publish(&app).await;

    sqlx::query("UPDATE storefronts SET has_unpublished_changes = 0 WHERE establishment_id = ?")
        .bind(&shop.id)
        .execute(&h.pool)
        .await
        .unwrap();

    let now = Utc::now().to_rfc3339();
    // Enabling marks both establishments and storefronts as having unpublished changes.
    product_half_and_half::set_enabled(&h.pool, &shop.id, "p-calabresa", true, &now)
        .await
        .unwrap();
    let dirty: bool = sqlx::query_scalar(
        "SELECT has_unpublished_changes FROM storefronts WHERE establishment_id = ?",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(dirty);

    // Repeating the same value (affected == 0) does not re-dirty a clean storefront.
    sqlx::query("UPDATE storefronts SET has_unpublished_changes = 0 WHERE establishment_id = ?")
        .bind(&shop.id)
        .execute(&h.pool)
        .await
        .unwrap();
    product_half_and_half::set_enabled(&h.pool, &shop.id, "p-calabresa", true, &now)
        .await
        .unwrap();
    let still_clean: bool = sqlx::query_scalar(
        "SELECT has_unpublished_changes FROM storefronts WHERE establishment_id = ?",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(!still_clean);

    // Disabling marks it unpublished again.
    product_half_and_half::set_enabled(&h.pool, &shop.id, "p-calabresa", false, &now)
        .await
        .unwrap();
    let dirty_again: bool = sqlx::query_scalar(
        "SELECT has_unpublished_changes FROM storefronts WHERE establishment_id = ?",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(dirty_again);
}
