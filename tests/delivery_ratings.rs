//! Integration tests for QR Delivery order ratings, moderation, storefront average, and LGPD.

#[path = "delivery_ratings/erased_customer.rs"]
mod erased_customer;
#[allow(dead_code)]
#[path = "delivery/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "commerce/order_fixtures.rs"]
mod order_fixtures;
#[path = "commercial/support.rs"]
mod support;

use std::sync::atomic::{AtomicU32, Ordering};

use axum::Router;
use axum::http::{StatusCode, header};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use fixture::{
    Shop, body, checkout, expect_json, get_public, grant_preview, post_json, preview_catalog,
    preview_router, submit,
};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::delivery::ratings as rating_app;
use qrcardapio::application::publishing::PublishLocks;
use qrcardapio::domain::commercial::CommercialCatalog;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::{
    catalog_snapshots, delivery_orders, delivery_ratings, delivery_storefronts,
};
use qrcardapio::infrastructure::security::PasswordService;
use support::{assign_role_via_invite, config, get, harness};

async fn invite_member(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    owner: &AuthSuccess,
    email: &str,
    role: &str,
) -> AuthSuccess {
    let mut invitee = register_owner(
        pool,
        &PasswordService::new(),
        email,
        "TestPassword123",
        "TestPassword123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    assign_role_via_invite(
        pool,
        est_id,
        owner,
        MemberRole::Owner,
        &mut invitee,
        role,
        None,
    )
    .await;
    invitee
}

struct CompletedOrder {
    order_id: String,
    public_id: String,
    cancel_token: String,
}

async fn place_and_complete(
    h: &support::Harness,
    app: &Router,
    shop: &Shop,
    zone: &str,
) -> CompletedOrder {
    let input = shop.quote(shop.catalog_version(h).await, Some(zone), None);
    let priced = expect_json(
        post_json(app, &shop.api("quotes"), &input, fixture::ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    let mut order_req = checkout(&input, &priced, Some(zone));
    order_req["customer"]["phone"] = json!(format!("+5511999{:06}", next_phone_suffix()));
    let key = Uuid::new_v4();
    let res = tower::ServiceExt::oneshot(
        app.clone(),
        axum::http::Request::builder()
            .method("POST")
            .uri(shop.api("orders"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, fixture::ORIGIN)
            .header("idempotency-key", key.to_string())
            .body(axum::body::Body::from(order_req.to_string()))
            .unwrap(),
    )
    .await
    .unwrap();
    let receipt = expect_json(res, StatusCode::CREATED).await;
    let public_id = receipt["order_id"].as_str().unwrap().to_owned();
    let cancel_token = receipt["cancel_token"].as_str().unwrap().to_owned();
    let order_id = delivery_orders::find_order_by_public_id(&h.pool, &shop.id, &public_id)
        .await
        .unwrap()
        .unwrap()
        .id;
    for (version, state) in (1..).zip(["accepted", "preparing", "ready", "completed"]) {
        assert_eq!(
            submit(
                app,
                &shop.owner,
                &format!("/dashboard/delivery/orders/{order_id}/transition"),
                &format!("to={state}&expected_version={version}&prep_minutes=15"),
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
    }
    CompletedOrder {
        order_id,
        public_id,
        cancel_token,
    }
}

fn next_phone_suffix() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(100_000);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[tokio::test]
async fn ratings_flow_idempotency_moderation_etag_and_privacy() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "delivery-ratings-a", 0).await;
    let other = Shop::create(&h, "delivery-ratings-b", 0).await;
    grant_preview(&h, &shop).await;
    grant_preview(&h, &other).await;
    let zone = shop.create_zone(&h, &app).await;
    let other_zone = other.create_zone(&h, &app).await;
    shop.publish(&app).await;
    other.publish(&app).await;

    let cashier = invite_member(
        &h.pool,
        &shop.id,
        &shop.owner,
        "cashier-ratings@example.test",
        "cashier",
    )
    .await;
    let manager = invite_member(
        &h.pool,
        &shop.id,
        &shop.owner,
        "manager-ratings@example.test",
        "manager",
    )
    .await;

    let ord = place_and_complete(&h, &app, &shop, &zone).await;
    let other_ord = place_and_complete(&h, &app, &other, &other_zone).await;
    let track_url = shop.api(&format!("orders/{}", ord.public_id));
    let rate_url = shop.api(&format!("orders/{}/rating", ord.public_id));

    // Tracking offers rating right after completion.
    let track1 = get_public(&app, &track_url, None).await;
    let etag1 = track1.headers()[header::ETAG].to_str().unwrap().to_owned();
    let tv1 = expect_json(track1, StatusCode::OK).await;
    assert_eq!(tv1["can_rate"], true);
    assert!(tv1.get("rating").is_none());

    // Wrong cancel token -> 403; invalid stars -> 422.
    assert_eq!(
        post_json(
            &app,
            &rate_url,
            &json!({ "cancel_token": "wrong", "stars": 2, "comment": "bad" }),
            fixture::ORIGIN,
            None,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_json(
            &app,
            &rate_url,
            &json!({ "cancel_token": ord.cancel_token, "stars": 6, "comment": "ok" }),
            fixture::ORIGIN,
            None,
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // Valid submit -> 201 Created.
    let payload = json!({
        "cancel_token": ord.cancel_token,
        "stars": 2,
        "comment": "Faltou guardanapo"
    });
    let created = post_json(&app, &rate_url, &payload, fixture::ORIGIN, None).await;
    let created_json = expect_json(created, StatusCode::CREATED).await;
    assert_eq!(created_json["stars"], 2);
    assert_eq!(created_json["comment"], "Faltou guardanapo");

    // Idempotent replay with same body -> 200 OK.
    let replay = post_json(&app, &rate_url, &payload, fixture::ORIGIN, None).await;
    assert_eq!(replay.status(), StatusCode::OK);

    // Different body -> 409 Conflict.
    assert_eq!(
        post_json(
            &app,
            &rate_url,
            &json!({ "cancel_token": ord.cancel_token, "stars": 5, "comment": "Mudei" }),
            fixture::ORIGIN,
            None,
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Tracking ETag changed after rating.
    let track2 = get_public(&app, &track_url, Some(&etag1)).await;
    assert_eq!(track2.status(), StatusCode::OK);
    let etag2 = track2.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_ne!(etag1, etag2);
    let tv2 = expect_json(track2, StatusCode::OK).await;
    assert!(tv2.get("can_rate").is_none());
    assert_eq!(tv2["rating"]["stars"], 2);
    assert_eq!(tv2["rating"]["comment"], "Faltou guardanapo");

    // Staff permission gates: cashier gets 403 before validation, manager/owner allowed.
    assert_eq!(
        get(&app, &cashier, "/dashboard/delivery/ratings")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        submit(
            &app,
            &cashier,
            &format!("/dashboard/delivery/ratings/{}/reply", ord.order_id),
            "reply=",
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&app, &manager, "/dashboard/delivery/ratings")
            .await
            .status(),
        StatusCode::OK
    );

    // Cross-tenant reply and hide -> 404.
    assert_eq!(
        submit(
            &app,
            &other.owner,
            &format!("/dashboard/delivery/ratings/{}/reply", ord.order_id),
            "reply=Intruso",
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        submit(
            &app,
            &other.owner,
            &format!("/dashboard/delivery/ratings/{}/hide", ord.order_id),
            "hidden=1",
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Order center links to ratings and shows low unanswered badge (1).
    let orders_html = body(get(&app, &shop.owner, "/dashboard/delivery/orders").await).await;
    assert!(orders_html.contains("/dashboard/delivery/ratings"));
    assert!(orders_html.contains("rating-alert-badge"));

    // Owner replies and then edits reply; audit log records actions without text.
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/ratings/{}/reply", ord.order_id),
            "reply=Desculpe+pelo+ocorrido",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let track3 = get_public(&app, &track_url, Some(&etag2)).await;
    assert_eq!(track3.status(), StatusCode::OK);
    let etag3 = track3.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_ne!(etag2, etag3);
    let tv3 = expect_json(track3, StatusCode::OK).await;
    assert_eq!(tv3["rating"]["reply"], "Desculpe pelo ocorrido");

    assert_eq!(
        submit(
            &app,
            &manager,
            &format!("/dashboard/delivery/ratings/{}/reply", ord.order_id),
            "reply=Enviamos+cortesia+na+proxima",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let track4 = get_public(&app, &track_url, Some(&etag3)).await;
    assert_eq!(track4.status(), StatusCode::OK);
    let tv4 = expect_json(track4, StatusCode::OK).await;
    assert_eq!(tv4["rating"]["reply"], "Enviamos cortesia na proxima");

    // Hide rating -> leaves main list, stays in the low and hidden filters marked as hidden.
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/ratings/{}/hide", ord.order_id),
            "hidden=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let all_html = body(get(&app, &shop.owner, "/dashboard/delivery/ratings").await).await;
    assert!(!all_html.contains("Faltou guardanapo"));
    assert!(all_html.contains("1 avaliação"));
    assert!(!all_html.contains("1 avaliações"));
    assert!(all_html.contains("delivery.ratings.empty"));
    // This rating is already answered, so it leaves only the "unanswered" list.
    let unanswered = body(
        get(
            &app,
            &shop.owner,
            "/dashboard/delivery/ratings?filter=unanswered",
        )
        .await,
    )
    .await;
    assert!(!unanswered.contains("Faltou guardanapo"));
    for filt in ["low", "hidden"] {
        let html = body(
            get(
                &app,
                &shop.owner,
                &format!("/dashboard/delivery/ratings?filter={filt}"),
            )
            .await,
        )
        .await;
        assert!(html.contains("Faltou guardanapo"), "missing in {filt}");
        assert!(
            html.contains("delivery.ratings.hidden_badge"),
            "missing hidden badge in {filt}"
        );
    }
    let orders_after_hide = body(get(&app, &shop.owner, "/dashboard/delivery/orders").await).await;
    assert!(!orders_after_hide.contains("rating-alert-badge"));

    let audit = delivery_ratings::audit_actions_for_order(&h.pool, &shop.id, &ord.order_id)
        .await
        .unwrap();
    assert_eq!(audit, vec!["reply", "edit_reply", "hide"]);

    // LGPD export includes rating; erasure blanks comment and reply while keeping stars.
    let customer_id = delivery_orders::get_customer_id_for_order(&h.pool, &shop.id, &ord.order_id)
        .await
        .unwrap()
        .unwrap();
    let exported = expect_json(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/customers/{customer_id}/export"),
            "",
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(exported["ratings"].as_array().unwrap().len(), 1);
    assert_eq!(exported["ratings"][0]["stars"], 2);
    assert_eq!(exported["ratings"][0]["comment"], "Faltou guardanapo");
    assert_eq!(
        exported["ratings"][0]["reply"],
        "Enviamos cortesia na proxima"
    );

    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/customers/{customer_id}/erase"),
            "confirm=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let after_erase = delivery_ratings::get_for_order(&h.pool, &shop.id, &ord.order_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_erase.stars, 2);
    assert!(after_erase.comment.is_empty());
    assert!(after_erase.reply.is_empty());

    // An unrated order whose customer was erased cannot be rated and tracking omits can_rate.
    let erased_unrated = place_and_complete(&h, &app, &shop, &zone).await;
    let erased_cid =
        delivery_orders::get_customer_id_for_order(&h.pool, &shop.id, &erased_unrated.order_id)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/customers/{erased_cid}/erase"),
            "confirm=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let erased_track = expect_json(
        get_public(
            &app,
            &shop.api(&format!("orders/{}", erased_unrated.public_id)),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(erased_track.get("can_rate").is_none());
    assert_eq!(
        post_json(
            &app,
            &shop.api(&format!("orders/{}/rating", erased_unrated.public_id)),
            &json!({ "cancel_token": erased_unrated.cancel_token, "stars": 4, "comment": "PII" }),
            fixture::ORIGIN,
            None,
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Window expired > 30 days refuses rating submission.
    let old_done = (Utc::now() - Duration::days(31)).to_rfc3339();
    sqlx::query("UPDATE orders SET completed_at = ? WHERE establishment_id = ? AND id = ?")
        .bind(&old_done)
        .bind(&other.id)
        .bind(&other_ord.order_id)
        .execute(&h.pool)
        .await
        .unwrap();
    assert_eq!(
        post_json(
            &app,
            &other.api(&format!("orders/{}/rating", other_ord.public_id)),
            &json!({ "cancel_token": other_ord.cancel_token, "stars": 5, "comment": "Tarde" }),
            fixture::ORIGIN,
            None,
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn storefront_average_requires_five_ratings_includes_hidden_and_skips_new_catalog_version() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "delivery-avg-store", 0).await;
    grant_preview(&h, &shop).await;
    let zone = shop.create_zone(&h, &app).await;
    shop.publish(&app).await;

    // Enable "Mostrar a nota na loja" via existing settings form.
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/settings",
            "accept_cash=1&default_prep_minutes=25&has_rating_fields=1&show_average=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    let cfg = config(&h.dir, false);
    let locks = PublishLocks::default();
    let cat = preview_catalog();

    // Add 4 ratings -> still below threshold of 5.
    for stars in [5, 5, 4, 4] {
        let ord = place_and_complete(&h, &app, &shop, &zone).await;
        assert_eq!(
            post_json(
                &app,
                &shop.api(&format!("orders/{}/rating", ord.public_id)),
                &json!({ "cancel_token": ord.cancel_token, "stars": stars, "comment": "Segredo" }),
                fixture::ORIGIN,
                None,
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    assert_eq!(
        rating_app::refresh_storefront_ratings_batch(&h.pool, &cfg, &cat, &locks, 50)
            .await
            .unwrap(),
        0
    );
    let before_html = body(get_public(&app, &shop.storefront(), None).await).await;
    assert!(!before_html.contains("sf-store-rating"));

    let cat_ver_before = catalog_snapshots::current(&h.pool, &shop.id, "storefront")
        .await
        .unwrap()
        .unwrap()
        .version;
    let pub_ver_before = delivery_storefronts::get_or_default(&h.pool, &shop.id)
        .await
        .unwrap()
        .published_version;
    let events_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_events WHERE establishment_id = ? AND event_type = 'CatalogPublished'",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();

    // Add a 5th rating (1 star) and hide it -> hidden ratings STILL count!
    // Sum = 5+5+4+4+1 = 19, count = 5 -> 3.8.
    let fifth = place_and_complete(&h, &app, &shop, &zone).await;
    assert_eq!(
        post_json(
            &app,
            &shop.api(&format!("orders/{}/rating", fifth.public_id)),
            &json!({ "cancel_token": fifth.cancel_token, "stars": 1, "comment": "Comentario privado" }),
            fixture::ORIGIN,
            None,
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/ratings/{}/hide", fifth.order_id),
            "hidden=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    assert_eq!(
        rating_app::refresh_storefront_ratings_batch(&h.pool, &cfg, &cat, &locks, 50)
            .await
            .unwrap(),
        1
    );
    // Second run with no changes is a no-op.
    assert_eq!(
        rating_app::refresh_storefront_ratings_batch(&h.pool, &cfg, &cat, &locks, 50)
            .await
            .unwrap(),
        0
    );

    let after_html = body(get_public(&app, &shop.storefront(), None).await).await;
    assert!(after_html.contains("sf-store-rating"));
    assert!(after_html.contains("★ 3,8 (5 avaliações)"));
    assert!(!after_html.contains("id=\"sf-store-rating\" aria-label="));
    assert!(!after_html.contains("Comentario privado"));
    assert!(!after_html.contains("Segredo"));

    // No new catalog version, no bumped published_version, no CatalogPublished event!
    let cat_ver_after = catalog_snapshots::current(&h.pool, &shop.id, "storefront")
        .await
        .unwrap()
        .unwrap()
        .version;
    let pub_ver_after = delivery_storefronts::get_or_default(&h.pool, &shop.id)
        .await
        .unwrap()
        .published_version;
    let events_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_events WHERE establishment_id = ? AND event_type = 'CatalogPublished'",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(cat_ver_after, cat_ver_before);
    assert_eq!(pub_ver_after, pub_ver_before);
    assert_eq!(events_after, events_before);

    // Planned lifecycle denies rating endpoint cleanly.
    let mut modules: Value =
        serde_json::from_str(include_str!("../contracts/commercial/modules.json")).unwrap();
    modules["modules"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|m| m["code"] == "delivery")
        .unwrap()["lifecycle"] = "planned".into();
    let planned_cat = CommercialCatalog::load(
        &modules.to_string(),
        include_str!("../contracts/commercial/bundles.json"),
        include_str!("../contracts/commercial/addons.json"),
        include_str!("../contracts/commercial/billing-cycles.json"),
    )
    .unwrap();
    let planned_res = rating_app::submit_rating(
        &h.pool,
        &planned_cat,
        qrcardapio::application::entitlements::Enforcement::NotEnforced,
        shop.slug,
        &fifth.public_id,
        &fifth.cancel_token,
        5,
        "",
        Utc::now(),
    )
    .await;
    assert!(planned_res.is_err());
}

#[tokio::test]
async fn ratings_dashboard_paginates_and_keeps_filter_and_empty_state() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "delivery-ratings-page", 0).await;
    grant_preview(&h, &shop).await;
    let base_ts = Utc::now();
    let customer = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Cliente', '+5511999990009', datetime('now'), datetime('now'))",
    )
    .bind(&customer)
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO catalog_snapshots (
            establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current
         ) VALUES (?, 'storefront', 1, ?, '{}', ?, 1)",
    )
    .bind(&shop.id)
    .bind("0".repeat(64))
    .bind(base_ts.to_rfc3339())
    .execute(&h.pool)
    .await
    .unwrap();

    for idx in 1..=102i64 {
        let oid = Uuid::now_v7().to_string();
        let ts = (base_ts - Duration::minutes(103 - idx)).to_rfc3339();
        sqlx::query(
            "INSERT INTO orders (
                id, establishment_id, public_id, business_date, order_number,
                channel, fulfillment, catalog_channel, catalog_version, state, version,
                items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
                acceptance_deadline_at, placed_at, completed_at, updated_at
             ) VALUES (?, ?, ?, date('now'), ?,
                       'delivery', 'delivery', 'storefront', 1, 'completed', 2,
                       1000, 0, 0, 1000, ?, ?, ?, ?)",
        )
        .bind(&oid)
        .bind(&shop.id)
        .bind(Uuid::new_v4().simple().to_string())
        .bind(idx)
        .bind(&ts)
        .bind(&ts)
        .bind(&ts)
        .bind(&ts)
        .execute(&h.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO order_customers (establishment_id, order_id, customer_id)
             VALUES (?, ?, ?)",
        )
        .bind(&shop.id)
        .bind(&oid)
        .bind(&customer)
        .execute(&h.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO order_ratings (order_id, establishment_id, stars, comment, reply, created_at, updated_at)
             VALUES (?, ?, 2, ?, '', ?, ?)",
        )
        .bind(&oid)
        .bind(&shop.id)
        .bind(format!("Avaliacao {idx}"))
        .bind(&ts)
        .bind(&ts)
        .execute(&h.pool)
        .await
        .unwrap();
    }

    let p1 = body(get(&app, &shop.owner, "/dashboard/delivery/ratings?filter=low").await).await;
    assert!(p1.contains("Avaliacao 102"));
    assert!(!p1.contains("Avaliacao 2<"));
    assert!(p1.contains("href=\"/dashboard/delivery/ratings?filter=low&#38;page=2\""));

    let p2 = body(
        get(
            &app,
            &shop.owner,
            "/dashboard/delivery/ratings?filter=low&page=2",
        )
        .await,
    )
    .await;
    assert!(p2.contains("Avaliacao 2"));
    assert!(p2.contains("Avaliacao 1"));
    assert!(p2.contains("href=\"/dashboard/delivery/ratings?filter=low\""));

    let empty_hidden = body(
        get(
            &app,
            &shop.owner,
            "/dashboard/delivery/ratings?filter=hidden",
        )
        .await,
    )
    .await;
    assert!(empty_hidden.contains("delivery.ratings.empty_filtered"));

    // A hidden rating without an answer stays in "low" and "unanswered", marked as hidden.
    let newest: String = sqlx::query_scalar(
        "SELECT order_id FROM order_ratings WHERE establishment_id = ? AND comment = 'Avaliacao 102'",
    )
    .bind(&shop.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/ratings/{newest}/hide"),
            "hidden=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    for filt in ["low", "unanswered", "hidden"] {
        let html = body(
            get(
                &app,
                &shop.owner,
                &format!("/dashboard/delivery/ratings?filter={filt}"),
            )
            .await,
        )
        .await;
        assert!(html.contains("Avaliacao 102"), "missing in {filt}");
        assert!(
            html.contains("delivery.ratings.hidden_badge"),
            "missing hidden badge in {filt}"
        );
    }
    // Hiding a bad rating does not silence its alert in the order center.
    let orders = body(get(&app, &shop.owner, "/dashboard/delivery/orders").await).await;
    assert!(orders.contains("rating-alert-badge\">102<"));
}
