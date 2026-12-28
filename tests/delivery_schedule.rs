//! Integration tests for scheduled orders in QR Delivery, Order Center, Connect reads,
//! and QR Kitchen release timing / ETags (ADR-026).

#[allow(dead_code)]
#[path = "delivery/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "commerce/order_fixtures.rs"]
mod order_fixtures;
#[path = "commercial/support.rs"]
mod support;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::application::delivery::orders as delivery_order_ops;
use qrcardapio::application::delivery::settings as delivery_settings;
use qrcardapio::application::delivery::storefront_api;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::kitchen::revisions::KitchenRevisions;
use qrcardapio::application::kitchen::stations::{self, StationInput};
use qrcardapio::application::kitchen::tickets;
use qrcardapio::application::publishing::PublishLocks;
use qrcardapio::domain::commerce::business_hours::{CommercialSettings, Windows};
use qrcardapio::domain::commerce::half_and_half::HalfAndHalfPricingRule;
use qrcardapio::domain::delivery::schedule::{
    DeliveryScheduleSettings, normalize_slot_utc, scheduled_acceptance_deadline, truncate_to_minute,
};
use qrcardapio::domain::delivery::storefront::StorefrontSettingsInput;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::infrastructure::database::queries::{
    business_hours, connect_commerce_reads, delivery_exports, delivery_orders, delivery_schedule,
    delivery_storefronts, kitchen_dispatch, kitchen_tickets, orders, product_half_and_half,
};
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use qrcardapio::infrastructure::security::rate_limit::AppRateLimiters;

use fixture::{
    ORIGIN, Shop, body, checkout, expect_json, get_public, grant_preview, post_json,
    preview_catalog, preview_router, submit,
};
use support::{assign_role_via_invite, config, get, harness, manager, owner};

async fn grant_kitchen(pool: &sqlx::SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'kitchen', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'schedule kitchen test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn enable_scheduling(
    h: &support::Harness,
    app: &axum::Router,
    shop: &Shop,
    prep_minutes: i64,
    max_per_slot: Option<i64>,
) {
    let limit = max_per_slot.map_or_else(String::new, |v| v.to_string());
    let resp = submit(
        app,
        &shop.owner,
        "/dashboard/delivery/settings",
        &format!(
            "accept_cash=1&default_prep_minutes={prep_minutes}&has_schedule_fields=1&scheduling_enabled=1&min_notice_minutes=60&days_ahead=3&slot_interval_minutes=30&max_orders_per_slot={limit}"
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let saved = delivery_schedule::get_settings_or_default(&h.pool, &shop.id)
        .await
        .unwrap();
    assert!(saved.scheduling_enabled);
    assert_eq!(saved.max_orders_per_slot, max_per_slot);
}

async fn create_default_station(pool: &sqlx::SqlitePool, est_id: &str, name: &str) -> String {
    stations::create_station(
        pool,
        StationInput {
            establishment_id: est_id,
            sector_id: None,
            name,
            is_default: true,
            delay_warn_minutes: 15,
            delay_critical_minutes: 25,
            position: 0,
        },
    )
    .await
    .unwrap()
}

async fn configure_overnight_manaus(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    pause_until: Option<i64>,
) {
    let w: Windows = "18:00-02:00".parse().unwrap();
    business_hours::save_weekly(pool, est_id, &std::array::from_fn(|_| w.clone()))
        .await
        .unwrap();
    business_hours::save_settings(
        pool,
        est_id,
        &CommercialSettings {
            time_zone: "America/Manaus".into(),
            delivery: true,
            pickup: true,
            ..CommercialSettings::default()
        },
    )
    .await
    .unwrap();
    if let Some(until) = pause_until {
        business_hours::set_pause(pool, est_id, true, Some(until))
            .await
            .unwrap();
    }
}

async fn place_scheduled_order_api(
    h: &support::Harness,
    limiters: &AppRateLimiters,
    shop: &Shop,
    slot_iso: &str,
    phone: &str,
    now: DateTime<Utc>,
) -> (
    storefront_api::StorefrontOrderReceipt,
    qrcardapio::domain::commerce::order::Order,
) {
    let ver = shop.catalog_version(h).await;
    let mut q_input = shop.quote(ver, None, None);
    q_input["scheduled_for"] = json!(slot_iso);
    let parsed_quote: storefront_api::StorefrontQuoteInput =
        serde_json::from_value(q_input.clone()).unwrap();
    let priced = storefront_api::quote(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        limiters,
        shop.slug,
        parsed_quote,
        now,
    )
    .await
    .unwrap();
    let totals = json!({
        "items_subtotal_centavos": priced.items_subtotal_centavos,
        "discount_centavos": priced.discount_centavos,
        "delivery_fee_centavos": priced.delivery_fee_centavos,
        "total_centavos": priced.total_centavos,
    });
    let mut payload: storefront_api::StorefrontOrderInput =
        serde_json::from_value(checkout(&q_input, &totals, None)).unwrap();
    payload.customer.phone = phone.to_owned();
    let outcome = storefront_api::place_order(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        limiters,
        shop.slug,
        Uuid::new_v4(),
        payload,
        now,
    )
    .await
    .unwrap();
    let storefront_api::StorefrontOrderOutcome::Placed(receipt) = outcome else {
        panic!("expected placed scheduled order");
    };
    let order = delivery_orders::find_order_by_public_id(&h.pool, &shop.id, &receipt.order_id)
        .await
        .unwrap()
        .unwrap();
    (receipt, order)
}

#[tokio::test]
async fn slots_settings_permissions_csrf_and_cross_tenant_isolation() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-perms", 0).await;
    let other = Shop::create(&h, "sched-other", 0).await;
    grant_preview(&h, &shop).await;
    grant_preview(&h, &other).await;
    shop.publish(&app).await;
    other.publish(&app).await;

    let res = get_public(&app, &shop.api("slots?mode=delivery"), None).await;
    assert_eq!(
        res.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let payload = expect_json(res, StatusCode::OK).await;
    assert_eq!(payload["scheduling_enabled"], false);
    assert_eq!(payload["slots"].as_array().unwrap().len(), 0);

    // Waiter lacks delivery.settings.update: gets 403 even with invalid scheduling values.
    let (mut waiter, _) = owner(&h.pool, "waiter-sched-home").await;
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
        "/dashboard/delivery/settings",
        "has_schedule_fields=1&scheduling_enabled=1&min_notice_minutes=5&days_ahead=99&slot_interval_minutes=7",
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let bad_csrf = support::post_form(
        &app,
        &shop.owner,
        "/dashboard/delivery/settings",
        "_csrf=wrong&has_schedule_fields=1&scheduling_enabled=1".to_string(),
    )
    .await;
    assert!(
        bad_csrf.status() == StatusCode::FORBIDDEN || bad_csrf.status() == StatusCode::BAD_REQUEST
    );

    let bad_mode = get_public(&app, &shop.api("slots?mode=invalid"), None).await;
    assert_eq!(bad_mode.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Enabling scheduling on `shop` does not affect `other`.
    enable_scheduling(&h, &app, &shop, 30, Some(2)).await;
    let other_slots = expect_json(
        get_public(&app, &other.api("slots?mode=pickup"), None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(other_slots["scheduling_enabled"], false);

    let ver = other.catalog_version(&h).await;
    let mut q = other.quote(ver, None, None);
    q["scheduled_for"] = json!(
        (Utc::now() + Duration::hours(4))
            .format("%Y-%m-%dT%H:00:00Z")
            .to_string()
    );
    let refused = expect_json(
        post_json(&app, &other.api("quotes"), &q, ORIGIN, None).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(refused["code"], "delivery.slot_unavailable");
}

#[tokio::test]
async fn unpublished_storefront_slots_returns_404() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-unpub", 0).await;
    grant_preview(&h, &shop).await;
    let res = app
        .clone()
        .oneshot(
            Request::get(shop.api("slots?mode=delivery"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn closed_store_pause_midnight_and_timezone_slots() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-tz", 0).await;
    grant_preview(&h, &shop).await;
    let now: DateTime<Utc> = "2026-12-26T14:00:00Z".parse().unwrap();
    let pause_until = "2026-12-27T01:00:00Z"
        .parse::<DateTime<Utc>>()
        .unwrap()
        .timestamp();
    configure_overnight_manaus(&h.pool, &shop.id, Some(pause_until)).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, Some(1)).await;

    let slots = storefront_api::slots(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        shop.slug,
        "pickup",
        now,
    )
    .await
    .unwrap();
    assert!(slots.scheduling_enabled);
    assert_eq!(slots.time_zone, "America/Manaus");
    assert_eq!(slots.today, "2026-12-26");
    assert!(!slots.open_now);
    assert!(
        !slots
            .slots
            .iter()
            .any(|s| s.scheduled_for == "2026-12-27T00:30:00Z")
    );
    assert!(
        slots
            .slots
            .iter()
            .any(|s| s.scheduled_for == "2026-12-27T01:00:00Z"
                && s.local_date == "2026-12-26"
                && s.local_time == "21:00")
    );
    assert!(
        slots
            .slots
            .iter()
            .any(|s| s.scheduled_for == "2026-12-27T04:30:00Z" && s.local_date == "2026-12-27")
    );

    business_hours::set_pause(&h.pool, &shop.id, true, None)
        .await
        .unwrap();
    let paused = storefront_api::slots(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        shop.slug,
        "pickup",
        now,
    )
    .await
    .unwrap();
    assert!(paused.slots.is_empty());
    assert!(!paused.open_now);
    assert_eq!(paused.today, "2026-12-26");

    // Unpause during an open instant after midnight UTC (2026-12-27T02:10Z = 2026-12-26 22:10 Manaus).
    // Verify today follows local calendar date, not UTC date, and open_now is true.
    business_hours::set_pause(&h.pool, &shop.id, false, None)
        .await
        .unwrap();
    let open_instant: DateTime<Utc> = "2026-12-27T02:10:00Z".parse().unwrap();
    let open_slots = storefront_api::slots(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        shop.slug,
        "pickup",
        open_instant,
    )
    .await
    .unwrap();
    assert!(open_slots.open_now);
    assert_eq!(open_slots.today, "2026-12-26");
}

#[tokio::test]
async fn concurrent_checkout_last_slot_race_and_cancel_frees_slot() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-race", 0).await;
    grant_preview(&h, &shop).await;
    let now: DateTime<Utc> = "2026-12-26T14:00:00Z".parse().unwrap();
    configure_overnight_manaus(&h.pool, &shop.id, None).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, Some(1)).await;

    let chosen_slot = "2026-12-27T01:00:00Z";
    let ver = shop.catalog_version(&h).await;
    let mut q_input = shop.quote(ver, None, None);
    q_input["scheduled_for"] = json!(chosen_slot);
    let parsed_quote: storefront_api::StorefrontQuoteInput =
        serde_json::from_value(q_input.clone()).unwrap();
    let rate_limiters = AppRateLimiters::new();
    let priced = storefront_api::quote(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        &rate_limiters,
        shop.slug,
        parsed_quote,
        now,
    )
    .await
    .unwrap();
    assert!(!priced.open_now);
    assert!(priced.scheduling_enabled);
    assert_eq!(priced.scheduled_for.as_deref(), Some(chosen_slot));

    let totals = json!({
        "items_subtotal_centavos": priced.items_subtotal_centavos,
        "discount_centavos": priced.discount_centavos,
        "delivery_fee_centavos": priced.delivery_fee_centavos,
        "total_centavos": priced.total_centavos,
    });
    let order_json = checkout(&q_input, &totals, None);
    let barrier = Arc::new(Barrier::new(2));
    let mut tasks = JoinSet::new();
    for idx in 0..2 {
        let pool = h.pool.clone();
        let catalog = preview_catalog();
        let limiters = rate_limiters.clone();
        let slug = shop.slug;
        let payload: storefront_api::StorefrontOrderInput =
            serde_json::from_value(order_json.clone()).unwrap();
        let b = barrier.clone();
        tasks.spawn(async move {
            let mut input = payload;
            input.customer.phone = format!("+556599999000{idx}");
            b.wait().await;
            storefront_api::place_order(
                &pool,
                &catalog,
                Enforcement::NotEnforced,
                &limiters,
                slug,
                Uuid::new_v4(),
                input,
                now,
            )
            .await
        });
    }
    let mut won = None;
    let mut rejected_slot = 0;
    while let Some(res) = tasks.join_next().await {
        match res.unwrap() {
            Ok(storefront_api::StorefrontOrderOutcome::Placed(receipt)) => won = Some(receipt),
            Err(err) if err.i18n_key() == "delivery.slot_unavailable" => rejected_slot += 1,
            other => panic!("unexpected race outcome: {:?}", other.err()),
        }
    }
    let receipt = won.expect("one customer must win the slot");
    assert_eq!(rejected_slot, 1);

    let order = delivery_orders::find_order_by_public_id(&h.pool, &shop.id, &receipt.order_id)
        .await
        .unwrap()
        .unwrap();
    let expected_deadline =
        scheduled_acceptance_deadline(now, 10, chosen_slot.parse().unwrap(), 30).unwrap();
    assert_eq!(order.acceptance_deadline_at, expected_deadline);

    let after = storefront_api::slots(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        shop.slug,
        "pickup",
        now,
    )
    .await
    .unwrap();
    assert!(!after.slots.iter().any(|s| s.scheduled_for == chosen_slot));

    let (tracking, _) = storefront_api::get_tracking(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        shop.slug,
        &receipt.order_id,
    )
    .await
    .unwrap();
    assert_eq!(tracking.scheduled_for.as_deref(), Some(chosen_slot));
    assert_eq!(tracking.scheduled_local.as_deref(), Some("26/12 21:00"));
    assert!(tracking.can_cancel);

    storefront_api::cancel_order(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        shop.slug,
        &receipt.order_id,
        &receipt.cancel_token,
        now + Duration::minutes(1),
    )
    .await
    .unwrap();
    let freed = storefront_api::slots(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        shop.slug,
        "pickup",
        now,
    )
    .await
    .unwrap();
    assert!(freed.slots.iter().any(|s| s.scheduled_for == chosen_slot));
}

#[tokio::test]
async fn scheduled_order_checkout_uses_local_business_date_when_closed_or_paused() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let rate_limiters = AppRateLimiters::new();

    // Manaus (UTC-4) closed at 2026-12-27T03:10:00Z = 2026-12-26 23:10 local.
    let manaus = Shop::create(&h, "sched-bd-manaus", 0).await;
    grant_preview(&h, &manaus).await;
    configure_overnight_manaus(&h.pool, &manaus.id, None).await;
    // Closed on 2026-12-26 23:10 local by setting daytime hours only.
    let day_only: Windows = "10:00-18:00".parse().unwrap();
    business_hours::save_weekly(
        &h.pool,
        &manaus.id,
        &std::array::from_fn(|_| day_only.clone()),
    )
    .await
    .unwrap();
    manaus.publish(&app).await;
    enable_scheduling(&h, &app, &manaus, 30, None).await;
    let manaus_now: DateTime<Utc> = "2026-12-27T03:10:00Z".parse().unwrap();
    let (_, manaus_order) = place_scheduled_order_api(
        &h,
        &rate_limiters,
        &manaus,
        "2026-12-27T15:00:00Z",
        "+5592999990001",
        manaus_now,
    )
    .await;
    assert_eq!(manaus_order.business_date.to_string(), "2026-12-26");

    // São Paulo (UTC-3) paused at 2026-12-27T03:30:00Z = 2026-12-27 00:30 local (< 04:00 cutoff).
    let sp = Shop::create(&h, "sched-bd-sp", 0).await;
    grant_preview(&h, &sp).await;
    let sp_pause_until = "2026-12-27T12:00:00Z"
        .parse::<DateTime<Utc>>()
        .unwrap()
        .timestamp();
    business_hours::set_pause(&h.pool, &sp.id, true, Some(sp_pause_until))
        .await
        .unwrap();
    sp.publish(&app).await;
    enable_scheduling(&h, &app, &sp, 30, None).await;
    let sp_now: DateTime<Utc> = "2026-12-27T03:30:00Z".parse().unwrap();
    let (_, sp_order) = place_scheduled_order_api(
        &h,
        &rate_limiters,
        &sp,
        "2026-12-27T15:00:00Z",
        "+5511999990002",
        sp_now,
    )
    .await;
    assert_eq!(sp_order.business_date.to_string(), "2026-12-26");
}

#[tokio::test]
async fn idempotent_replay_order_center_csv_and_connect_read() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-center", 0).await;
    let (_other_owner, other_id) = owner(&h.pool, "sched-center-other").await;
    grant_preview(&h, &shop).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;

    let now = Utc::now();
    let aligned_ts = ((now.timestamp() + 2 * 3600 + 1799) / 1800) * 1800;
    let slot_dt = DateTime::from_timestamp(aligned_ts, 0).unwrap();
    let slot_iso = normalize_slot_utc(slot_dt);

    let ver = shop.catalog_version(&h).await;
    let mut q_input = shop.quote(ver, None, None);
    q_input["scheduled_for"] = json!(slot_iso);
    let priced = expect_json(
        post_json(&app, &shop.api("quotes"), &q_input, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    let idem_key = Uuid::new_v4();
    let order_json = checkout(&q_input, &priced, None);
    let receipt = expect_json(
        post_json(
            &app,
            &shop.api("orders"),
            &order_json,
            ORIGIN,
            Some(idem_key),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let replay = expect_json(
        post_json(
            &app,
            &shop.api("orders"),
            &order_json,
            ORIGIN,
            Some(idem_key),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(receipt, replay);

    let order = delivery_orders::find_order_by_public_id(
        &h.pool,
        &shop.id,
        receipt["order_id"].as_str().unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    let center_html = body(get(&app, &shop.owner, "/dashboard/delivery/orders").await).await;
    assert!(center_html.contains("data-delivery-scheduled-group"));
    assert!(center_html.contains(&slot_iso));

    let export_rows = delivery_exports::load(&h.pool, &shop.id, None, None)
        .await
        .unwrap();
    let csv = delivery_order_ops::render_orders_csv(&export_rows);
    let mut lines = csv.lines();
    assert!(lines.next().unwrap().ends_with(",scheduled_for"));
    assert!(lines.next().unwrap().ends_with(&format!(",\"{slot_iso}\"")));

    let api_detail = connect_commerce_reads::order_detail(&h.pool, &shop.id, &order.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        api_detail.order.scheduled_for.as_deref(),
        Some(slot_iso.as_str())
    );
    assert!(
        connect_commerce_reads::order_detail(&h.pool, &other_id, &order.id)
            .await
            .unwrap()
            .is_none()
    );
    let stored = orders::get(&h.pool, &shop.id, &order.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.promised_at, None);

    let sf = delivery_storefronts::get_or_default(&h.pool, &shop.id)
        .await
        .unwrap();
    assert!(sf.published_version >= 2);
}

#[tokio::test]
async fn order_center_keeps_open_scheduled_order_after_100_newer_orders_and_updates_etag() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-many", 0).await;
    grant_preview(&h, &shop).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;

    let now = Utc::now();
    let slot_dt = truncate_to_minute(now + Duration::hours(4));
    let slot_iso = normalize_slot_utc(slot_dt);
    let sched_id = Uuid::now_v7().to_string();
    let sched_pub = Uuid::new_v4().simple().to_string();
    let old_placed = normalize_slot_utc(now - Duration::hours(12));
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
            state, version, catalog_channel, catalog_version, items_subtotal_centavos,
            discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
            acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, 1, date('now'), 'pickup', 'pickup', 'placed', 1, 'storefront', 1,
                   1000, 0, 0, 1000, ?, ?, ?)",
    )
    .bind(&sched_id)
    .bind(&sched_pub)
    .bind(&shop.id)
    .bind(&old_placed)
    .bind(normalize_slot_utc(slot_dt - Duration::minutes(30)))
    .bind(&old_placed)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO scheduled_orders (order_id, establishment_id, scheduled_for) VALUES (?, ?, ?)",
    )
    .bind(&sched_id)
    .bind(&shop.id)
    .bind(&slot_iso)
    .execute(&h.pool)
    .await
    .unwrap();

    // Insert 105 newer immediate orders.
    for idx in 2..=106 {
        let placed = normalize_slot_utc(now - Duration::seconds(200 - idx));
        sqlx::query(
            "INSERT INTO orders (
                id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
                state, version, catalog_channel, catalog_version, items_subtotal_centavos,
                discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
                acceptance_deadline_at, updated_at
             ) VALUES (?, ?, ?, ?, date('now'), 'pickup', 'pickup', 'completed', 1, 'storefront', 1,
                       1000, 0, 0, 1000, ?, ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(Uuid::new_v4().simple().to_string())
        .bind(&shop.id)
        .bind(idx)
        .bind(&placed)
        .bind(&placed)
        .bind(&placed)
        .execute(&h.pool)
        .await
        .unwrap();
    }

    let first = get(&app, &shop.owner, "/dashboard/delivery/orders?fragment=1").await;
    let etag_before = first
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let html = body(first).await;
    assert!(
        html.contains(&sched_pub),
        "open scheduled order must remain visible past 100 newer orders"
    );

    // Updating the scheduled order changes the ETag even though it is outside the newest 100.
    sqlx::query(
        "UPDATE orders SET state = 'accepted', version = 2, updated_at = ? WHERE id = ? AND establishment_id = ?",
    )
    .bind(normalize_slot_utc(now))
    .bind(&sched_id)
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let second = get(&app, &shop.owner, "/dashboard/delivery/orders?fragment=1").await;
    let etag_after = second
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(etag_before, etag_after);

    // Move the scheduled order to `preparing` (released now, started later than the oldest of
    // the 105 immediate orders) and confirm the main list sorts by effective moment (before #106's
    // older siblings).
    let imm_old_pub = Uuid::new_v4().simple().to_string();
    let imm_old_placed = normalize_slot_utc(now - Duration::seconds(250));
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
            state, version, catalog_channel, catalog_version, items_subtotal_centavos,
            discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
            acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, 107, date('now'), 'pickup', 'pickup', 'placed', 1, 'storefront', 1,
                   1000, 0, 0, 1000, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&imm_old_pub)
    .bind(&shop.id)
    .bind(&imm_old_placed)
    .bind(&imm_old_placed)
    .bind(&imm_old_placed)
    .execute(&h.pool)
    .await
    .unwrap();
    let started_early = normalize_slot_utc(now - Duration::seconds(10));
    sqlx::query(
        "UPDATE orders SET state = 'preparing', preparing_at = ?, version = 3, updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(&started_early)
    .bind(&started_early)
    .bind(&sched_id)
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let third = body(get(&app, &shop.owner, "/dashboard/delivery/orders?fragment=1").await).await;
    assert!(!third.contains("data-delivery-scheduled-group"));
    assert!(third.contains(&sched_pub));
    // Verify the scheduled order placed 12h ago (but started 10s ago) ranks ahead of order #106
    // (placed 94s ago).
    let sched_pos = third.find(&sched_pub).unwrap();
    let order_106_pos = third.find("<strong>#106</strong>").unwrap();
    assert!(
        sched_pos < order_106_pos,
        "scheduled order started 10s ago must sort ahead of #106 placed 94s ago"
    );
}

#[tokio::test]
async fn order_center_uses_stored_ticket_release_after_prep_time_changes() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-rel-src", 0).await;
    grant_preview(&h, &shop).await;
    grant_kitchen(&h.pool, &shop.id, &shop.owner.account.id).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;
    create_default_station(&h.pool, &shop.id, "Forno").await;

    let now = Utc::now();
    let aligned_ts = ((now.timestamp() + 90 * 60 + 1799) / 1800) * 1800;
    let slot_dt = DateTime::from_timestamp(aligned_ts, 0).unwrap();
    let slot_iso = normalize_slot_utc(slot_dt);
    let (receipt, order) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &slot_iso,
        "+5511999990011",
        now,
    )
    .await;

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
        now,
    )
    .await
    .unwrap();
    dispatch_batch(&h.pool, CONSUMERS, now).await.unwrap();

    // Change default_prep_minutes from 30 to 180; the already-accepted order keeps its stored
    // ticket release (slot_dt - 30 min > now) so it MUST stay in the "Agendados" group.
    enable_scheduling(&h, &app, &shop, 180, None).await;
    let html = body(get(&app, &shop.owner, "/dashboard/delivery/orders").await).await;
    let sched_pos = html
        .find("data-delivery-scheduled-group")
        .expect("scheduled group");
    let order_pos = html.find(&receipt.order_id).expect("order rendered");
    assert!(
        order_pos > sched_pos,
        "accepted order must remain inside scheduled group using stored ticket release"
    );
    let etag_now = delivery_orders::center_etag_summary(
        &h.pool,
        &shop.id,
        None,
        None,
        &normalize_slot_utc(now),
        180,
    )
    .await
    .unwrap();
    assert!(
        etag_now.ends_with("-1\""),
        "unreleased_scheduled must be 1, got {etag_now}"
    );
}

#[tokio::test]
async fn save_settings_commits_storefront_schedule_and_pricing_atomically() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "sched-atomic", 0).await;
    grant_preview(&h, &shop).await;

    // Force a failure on half_and_half_settings write; storefront settings must roll back too.
    sqlx::query(
        "CREATE TRIGGER fail_half_settings BEFORE INSERT ON half_and_half_settings
         BEGIN SELECT RAISE(ABORT, 'boom'); END;",
    )
    .execute(&h.pool)
    .await
    .unwrap();

    let res = delivery_settings::save_settings(
        &h.pool,
        &config(&h.dir, false),
        &preview_catalog(),
        Enforcement::NotEnforced,
        &PublishLocks::default(),
        &shop.id,
        MemberRole::Owner,
        StorefrontSettingsInput {
            accept_cash: true,
            accept_card_on_delivery: true,
            accept_pix_on_delivery: false,
            pix_key_display: "",
            contact_whatsapp: "",
            pickup_instructions: "Retire no balcao novo",
            default_prep_minutes: 47,
        },
        Some(DeliveryScheduleSettings {
            scheduling_enabled: true,
            min_notice_minutes: 90,
            days_ahead: 4,
            slot_interval_minutes: 15,
            max_orders_per_slot: Some(5),
        }),
        Some(HalfAndHalfPricingRule::Average),
        None,
    )
    .await;
    assert!(res.is_err());

    let sf = delivery_storefronts::get_or_default(&h.pool, &shop.id)
        .await
        .unwrap();
    assert_ne!(sf.default_prep_minutes, 47);
    assert_ne!(sf.pickup_instructions, "Retire no balcao novo");
    let sched = delivery_schedule::get_settings_or_default(&h.pool, &shop.id)
        .await
        .unwrap();
    assert!(!sched.scheduling_enabled);
    assert_eq!(
        product_half_and_half::get_pricing_rule(&h.pool, &shop.id)
            .await
            .unwrap(),
        HalfAndHalfPricingRule::Highest
    );
}

#[tokio::test]
async fn kitchen_release_clamps_past_nominal_release_to_current_minute() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-clamp", 0).await;
    grant_preview(&h, &shop).await;
    grant_kitchen(&h.pool, &shop.id, &shop.owner.account.id).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 90, None).await;
    let station_id = create_default_station(&h.pool, &shop.id, "Forno").await;

    let now = Utc::now();
    // 60 min notice with 90 min prep => nominal release is strictly in the past!
    let aligned_ts = ((now.timestamp() + 60 * 60 + 1799) / 1800) * 1800;
    let slot_dt = DateTime::from_timestamp(aligned_ts, 0).unwrap();
    let (_, order) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &normalize_slot_utc(slot_dt),
        "+5511999990022",
        now,
    )
    .await;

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
    let accept_min = truncate_to_minute(Utc::now());
    dispatch_batch(&h.pool, CONSUMERS, Utc::now())
        .await
        .unwrap();

    let active = kitchen_tickets::list_active_tickets_for_station(&h.pool, &shop.id, &station_id)
        .await
        .unwrap();
    assert_eq!(active.len(), 1, "ticket must be visible at once");
    let release_dt: DateTime<Utc> = active[0].release_at.as_deref().unwrap().parse().unwrap();
    assert!(release_dt >= accept_min && release_dt <= Utc::now());
    tickets::sync_delay_alerts(&h.pool, &shop.id, &active, 15, 25, Utc::now())
        .await
        .unwrap();
    assert!(
        kitchen_tickets::list_active_alerts_for_station(&h.pool, &shop.id, &station_id)
            .await
            .unwrap()
            .is_empty()
    );
    let board_html = body(
        get(
            &app,
            &shop.owner,
            &format!("/dashboard/kitchen/display/{station_id}"),
        )
        .await,
    )
    .await;
    // The minute can turn between the worker batch and the page.
    assert!(board_html.contains(">0 min") || board_html.contains(">1 min"));
    assert!(!board_html.contains("kds-ticket-delay-warn"));
    assert!(!board_html.contains("kds-ticket-delay-critical"));
}

#[tokio::test]
async fn kitchen_order_started_early_advances_release_on_both_boards() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-early", 0).await;
    let _mgr = manager(&h.pool, &shop.id, "mgr-early@example.test").await;
    grant_preview(&h, &shop).await;
    grant_kitchen(&h.pool, &shop.id, &shop.owner.account.id).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;
    let station_id = create_default_station(&h.pool, &shop.id, "Forno").await;

    let now = Utc::now();
    let aligned_ts = ((now.timestamp() + 3 * 3600 + 1799) / 1800) * 1800;
    let slot_dt = DateTime::from_timestamp(aligned_ts, 0).unwrap();
    let (_, order) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &normalize_slot_utc(slot_dt),
        "+5511999990033",
        now,
    )
    .await;

    let accepted = delivery_order_ops::transition_staff_order(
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
    assert!(
        kitchen_tickets::list_active_tickets_for_station(&h.pool, &shop.id, &station_id)
            .await
            .unwrap()
            .is_empty()
    );
    let rev_before = kitchen_dispatch::sum_station_revisions(&h.pool, &shop.id)
        .await
        .unwrap();

    // Move to preparing before release_at; worker advances release_at and bumps revision.
    delivery_order_ops::transition_staff_order(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        &shop.id,
        MemberRole::Owner,
        &shop.owner.account.id,
        &order.id,
        "preparing",
        accepted.version,
        None,
        None,
        Utc::now(),
    )
    .await
    .unwrap();
    dispatch_batch(&h.pool, CONSUMERS, Utc::now())
        .await
        .unwrap();
    let rev_after = kitchen_dispatch::sum_station_revisions(&h.pool, &shop.id)
        .await
        .unwrap();
    assert!(rev_after > rev_before);
    assert_eq!(
        kitchen_tickets::list_active_tickets_for_station(&h.pool, &shop.id, &station_id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        kitchen_dispatch::list_dispatch_tickets(&h.pool, &shop.id)
            .await
            .unwrap()
            .len(),
        1
    );
    // Replaying dispatch is idempotent and does not bump revisions again.
    dispatch_batch(&h.pool, CONSUMERS, Utc::now())
        .await
        .unwrap();
    assert_eq!(
        kitchen_dispatch::sum_station_revisions(&h.pool, &shop.id)
            .await
            .unwrap(),
        rev_after
    );
}

#[tokio::test]
async fn kitchen_station_and_dispatch_sort_by_promised_then_release_and_show_scheduled_badge() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-sort-badge", 0).await;
    grant_preview(&h, &shop).await;
    grant_kitchen(&h.pool, &shop.id, &shop.owner.account.id).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;
    let station_id = create_default_station(&h.pool, &shop.id, "Forno").await;

    let now = Utc::now();
    let soon_ts = ((now.timestamp() + 40 * 60 + 1799) / 1800) * 1800;
    let upcoming_ts = ((now.timestamp() + 3 * 3600 + 1799) / 1800) * 1800;
    let slot_soon = DateTime::from_timestamp(soon_ts, 0).unwrap();
    let slot_upcoming = DateTime::from_timestamp(upcoming_ts, 0).unwrap();
    let (_, sched_order) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &normalize_slot_utc(slot_soon),
        "+5511999990044",
        now - Duration::minutes(120),
    )
    .await;
    let (_, upcoming_order) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &normalize_slot_utc(slot_upcoming),
        "+5511999990045",
        now,
    )
    .await;
    // Insert a released scheduled ticket whose promised_at is LATER than an immediate ticket,
    // even though its release_at is EARLIER.
    let rel_earlier = normalize_slot_utc(truncate_to_minute(now - Duration::minutes(20)));
    let promised_later = normalize_slot_utc(truncate_to_minute(now + Duration::minutes(40)));
    let promised_earlier = normalize_slot_utc(truncate_to_minute(now + Duration::minutes(10)));
    let created = normalize_slot_utc(now - Duration::minutes(5));
    let sched_tid = Uuid::now_v7().to_string();
    let imm_tid = Uuid::now_v7().to_string();
    let up_tid = Uuid::now_v7().to_string();
    for (tid, num, promised) in [
        (&sched_tid, 12, &promised_later),
        (&imm_tid, 12, &promised_earlier),
        (&up_tid, 15, &promised_later),
    ] {
        let (order_id, source): (Option<&str>, &str) = if tid == &sched_tid {
            (Some(sched_order.id.as_str()), "order")
        } else if tid == &up_tid {
            (Some(upcoming_order.id.as_str()), "order")
        } else {
            (None, "manual")
        };
        sqlx::query(
            "INSERT INTO kitchen_tickets (id, establishment_id, station_id, order_id, order_number, source, label, notes, status, priority, promised_at, version, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, '', 'queued', 0, ?, 1, ?, ?)",
        )
        .bind(tid)
        .bind(&shop.id)
        .bind(&station_id)
        .bind(order_id)
        .bind(num)
        .bind(source)
        .bind(format!("#{num}"))
        .bind(promised)
        .bind(&created)
        .bind(&created)
        .execute(&h.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO kitchen_ticket_releases (ticket_id, establishment_id, release_at) VALUES (?, ?, ?)",
    )
    .bind(&sched_tid)
    .bind(&shop.id)
    .bind(&rel_earlier)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO kitchen_ticket_releases (ticket_id, establishment_id, release_at) VALUES (?, ?, ?)",
    )
    .bind(&up_tid)
    .bind(&shop.id)
    .bind(normalize_slot_utc(slot_upcoming - Duration::minutes(30)))
    .execute(&h.pool)
    .await
    .unwrap();

    let now_iso = normalize_slot_utc(now);
    let active = kitchen_tickets::list_active_tickets_for_station_at(
        &h.pool,
        &shop.id,
        &station_id,
        &now_iso,
    )
    .await
    .unwrap();
    assert_eq!(
        active[0].id, imm_tid,
        "earlier promised_at must precede earlier release_at"
    );
    assert_eq!(active[1].id, sched_tid);
    let dispatch_rows = kitchen_dispatch::list_dispatch_tickets_at(&h.pool, &shop.id, &now_iso)
        .await
        .unwrap();
    assert_eq!(dispatch_rows[0].id, imm_tid);
    assert_eq!(dispatch_rows[1].id, sched_tid);

    // Both boards and "Mais tarde" display the scheduled badge with day and time.
    let display_html = body(
        get(
            &app,
            &shop.owner,
            &format!("/dashboard/kitchen/display/{station_id}"),
        )
        .await,
    )
    .await;
    assert_eq!(display_html.matches("data-kds-scheduled-badge").count(), 2);
    let dispatch_html = body(get(&app, &shop.owner, "/dashboard/kitchen/dispatch").await).await;
    assert_eq!(dispatch_html.matches("data-kds-scheduled-badge").count(), 2);
}

#[tokio::test]
async fn kitchen_release_etag_changes_without_db_and_upcoming_section() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-etag", 0).await;
    grant_preview(&h, &shop).await;
    grant_kitchen(&h.pool, &shop.id, &shop.owner.account.id).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;
    let station_id = create_default_station(&h.pool, &shop.id, "Forno").await;

    let now = Utc::now();
    let aligned_ts = ((now.timestamp() + 2 * 3600 + 1799) / 1800) * 1800;
    let slot_dt = DateTime::from_timestamp(aligned_ts, 0).unwrap();
    let (_, order) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &normalize_slot_utc(slot_dt),
        "+5511999990055",
        now,
    )
    .await;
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

    let expected_release = normalize_slot_utc(slot_dt - Duration::minutes(30));
    let release_dt: DateTime<Utc> = expected_release.parse().unwrap();
    let revs = KitchenRevisions::new();
    let station_rev = kitchen_dispatch::list_all_station_revisions(&h.pool)
        .await
        .unwrap()
        .into_iter()
        .find(|(_, sid, _)| sid == &station_id)
        .unwrap()
        .2;
    revs.set(&shop.id, &station_id, station_rev);
    revs.set_station_releases(
        &shop.id,
        &station_id,
        &[release_dt.timestamp()],
        now.timestamp(),
    );
    assert_ne!(
        revs.station_etag_at(&shop.id, &station_id, release_dt.timestamp() - 1)
            .unwrap(),
        revs.station_etag_at(&shop.id, &station_id, release_dt.timestamp())
            .unwrap()
    );

    let board_html = body(
        get(
            &app,
            &shop.owner,
            &format!("/dashboard/kitchen/display/{station_id}"),
        )
        .await,
    )
    .await;
    assert!(board_html.contains("data-kds-upcoming"));
    assert!(board_html.contains(&expected_release));
}

#[test]
fn delivery_openapi_contract_covers_slots_scheduling_and_half_fields() {
    let raw = std::fs::read_to_string("contracts/openapi/delivery.v1.json").unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let slots = &doc["paths"]["/api/storefront/v1/{slug}/slots"]["get"];
    assert!(
        slots.is_object(),
        "missing GET /api/storefront/v1/{{slug}}/slots"
    );
    for code in ["200", "403", "404", "422", "429"] {
        assert!(
            slots["responses"][code].is_object(),
            "missing slots response {code}"
        );
    }
    let schemas = &doc["components"]["schemas"];
    for (schema, field) in [
        ("SlotsResponse", "today"),
        ("SlotsResponse", "open_now"),
        ("LineInput", "half"),
        ("QuoteRequest", "scheduled_for"),
        ("QuoteResponse", "scheduling_enabled"),
        ("QuoteResponse", "scheduled_for"),
        ("OrderRequest", "scheduled_for"),
        ("Tracking", "scheduled_for"),
        ("Tracking", "scheduled_local"),
    ] {
        assert!(
            schemas[schema]["properties"][field].is_object(),
            "missing {schema}.properties.{field}"
        );
    }
    let slots_required = doc["components"]["schemas"]["SlotsResponse"]["required"]
        .as_array()
        .unwrap();
    for field in ["today", "open_now"] {
        assert!(
            slots_required.iter().any(|v| v == field),
            "SlotsResponse.required missing {field}"
        );
    }
}

#[tokio::test]
async fn slots_route_returns_today_and_open_now() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-open-now", 0).await;
    grant_preview(&h, &shop).await;
    configure_overnight_manaus(&h.pool, &shop.id, None).await;
    business_hours::set_pause(&h.pool, &shop.id, true, None)
        .await
        .unwrap();
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;

    let resp = get_public(
        &app,
        &format!("/api/storefront/v1/{}/slots?mode=pickup", shop.slug),
        None,
    )
    .await;
    let payload: serde_json::Value = expect_json(resp, StatusCode::OK).await;
    assert_eq!(payload["open_now"], json!(false));
    assert!(payload["today"].as_str().is_some_and(|s| s.len() == 10));
    assert_eq!(payload["scheduling_enabled"], json!(true));
}

#[tokio::test]
async fn cancelled_scheduled_order_does_not_rank_above_newer_normal_order() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-cancel-sort", 0).await;
    grant_preview(&h, &shop).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;

    let now = Utc::now();
    let tomorrow_ts = ((now.timestamp() + 24 * 3600 + 1799) / 1800) * 1800;
    let tomorrow_dt = DateTime::from_timestamp(tomorrow_ts, 0).unwrap();
    let tomorrow_iso = normalize_slot_utc(tomorrow_dt);
    let (sched_receipt, sched_order) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &tomorrow_iso,
        "+5511999990091",
        now,
    )
    .await;
    let cancelled_at = normalize_slot_utc(now + Duration::seconds(5));
    sqlx::query(
        "UPDATE orders SET state = 'cancelled', cancelled_at = ?, updated_at = ?, version = 2
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(&cancelled_at)
    .bind(&cancelled_at)
    .bind(&sched_order.id)
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();

    // Place a normal order shortly after the scheduled order was cancelled.
    let normal_pub = Uuid::new_v4().simple().to_string();
    let normal_placed = normalize_slot_utc(now + Duration::seconds(15));
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
            state, version, catalog_channel, catalog_version, items_subtotal_centavos,
            discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
            acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, 777, date('now'), 'pickup', 'pickup', 'placed', 1, 'storefront', 1,
                   1000, 0, 0, 1000, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&normal_pub)
    .bind(&shop.id)
    .bind(&normal_placed)
    .bind(&normal_placed)
    .bind(&normal_placed)
    .execute(&h.pool)
    .await
    .unwrap();

    let html = body(get(&app, &shop.owner, "/dashboard/delivery/orders?fragment=1").await).await;
    assert!(!html.contains("data-delivery-scheduled-group"));
    let normal_pos = html.find(&normal_pub).expect("normal order present");
    let sched_pos = html
        .find(&sched_receipt.order_id)
        .expect("cancelled scheduled order present");
    assert!(
        normal_pos < sched_pos,
        "newer normal order must appear above cancelled future scheduled order"
    );
}

#[tokio::test]
async fn center_etag_and_worker_release_queries_use_expected_indexes() {
    let h = harness(false).await;
    let etag_plan_sql = format!("EXPLAIN QUERY PLAN {}", delivery_orders::CENTER_ETAG_SQL);
    let etag_rows: Vec<(i64, i64, i64, String)> =
        sqlx::query_as(sqlx::AssertSqlSafe(etag_plan_sql))
            .bind("est-plan")
            .bind(Option::<String>::None)
            .bind(Option::<String>::None)
            .bind("2026-12-26T12:00:00Z")
            .bind(30_i64)
            .fetch_all(&h.pool)
            .await
            .unwrap();
    let etag_plan: Vec<&str> = etag_rows.iter().map(|r| r.3.as_str()).collect();
    assert!(
        etag_plan
            .iter()
            .any(|d| d.contains("t USING INDEX idx_kitchen_tickets_order_station")),
        "expected kitchen_tickets lookup by idx_kitchen_tickets_order_station, got {etag_plan:?}"
    );
    assert!(
        etag_plan
            .iter()
            .any(|d| d.contains("r USING INDEX sqlite_autoindex_kitchen_ticket_releases_1")),
        "expected kitchen_ticket_releases lookup by PK, got {etag_plan:?}"
    );
    assert!(
        etag_plan
            .iter()
            .any(|d| d.contains("m USING INDEX sqlite_autoindex_delivery_order_metadata_")),
        "expected delivery_order_metadata lookup by PK, got {etag_plan:?}"
    );
    assert!(
        etag_plan
            .iter()
            .any(|d| d.contains("z USING INDEX sqlite_autoindex_delivery_zones_")),
        "expected delivery_zones lookup by unique key, got {etag_plan:?}"
    );
    assert!(
        !etag_plan
            .iter()
            .any(|d| d.contains("idx_kitchen_ticket_releases_est_at")
                || d.contains("SCAN m")
                || d.contains("SCAN z")),
        "subquery must stay bounded by indexes: {etag_plan:?}"
    );

    let worker_plan_sql = format!(
        "EXPLAIN QUERY PLAN {}",
        kitchen_dispatch::ALL_TICKET_RELEASES_SQL
    );
    let worker_rows: Vec<(i64, i64, i64, String)> =
        sqlx::query_as(sqlx::AssertSqlSafe(worker_plan_sql))
            .bind("2026-12-26T12:00:00Z")
            .fetch_all(&h.pool)
            .await
            .unwrap();
    let worker_plan: Vec<&str> = worker_rows.iter().map(|r| r.3.as_str()).collect();
    assert!(
        worker_plan
            .iter()
            .any(|d| d.contains("r USING INDEX idx_kitchen_ticket_releases_at")),
        "expected worker release query driven by idx_kitchen_ticket_releases_at, got {worker_plan:?}"
    );
    assert!(
        worker_plan
            .iter()
            .any(|d| d.contains("t USING INDEX sqlite_autoindex_kitchen_tickets_")),
        "expected worker release query joining kitchen_tickets by key, got {worker_plan:?}"
    );
    assert!(
        !worker_plan.iter().any(|d| d.contains("SCAN t")),
        "worker release query must not scan kitchen_tickets: {worker_plan:?}"
    );
}

#[tokio::test]
async fn delivery_scheduled_order_releases_before_travel_time_and_updates_center_and_etag() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-eta", 0).await;
    grant_preview(&h, &shop).await;
    grant_kitchen(&h.pool, &shop.id, &shop.owner.account.id).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;
    create_default_station(&h.pool, &shop.id, "Forno").await;

    let zone_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO delivery_zones (
            id, establishment_id, neighborhood, city, normalized_key,
            fee_centavos, eta_min_minutes, eta_max_minutes, is_active, position, created_at, updated_at
         ) VALUES (?, ?, 'Centro', 'São Paulo', 'centro|sao paulo', 500, 30, 60, 1, 0, datetime('now'), datetime('now'))",
    )
    .bind(&zone_id)
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();

    let now = Utc::now();
    let slot_dt = truncate_to_minute(now + Duration::hours(4));
    let slot_iso = normalize_slot_utc(slot_dt);
    let delivery_release_dt = slot_dt - Duration::minutes(90);
    let pickup_release_dt = slot_dt - Duration::minutes(30);

    // Place a scheduled delivery order (prep 30 + eta_max 60 = 90 min lead)
    // and a scheduled pickup order (prep 30 = 30 min lead) for the same slot.
    let del_id = Uuid::now_v7().to_string();
    let del_pub = Uuid::new_v4().simple().to_string();
    let pick_id = Uuid::now_v7().to_string();
    let pick_pub = Uuid::new_v4().simple().to_string();
    for (oid, pub_id, num, ch, z) in [
        (&del_id, &del_pub, 101, "delivery", Some(zone_id.as_str())),
        (&pick_id, &pick_pub, 102, "pickup", None),
    ] {
        let placed = normalize_slot_utc(now);
        sqlx::query(
            "INSERT INTO orders (
                id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
                state, version, catalog_channel, catalog_version, items_subtotal_centavos,
                discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
                acceptance_deadline_at, updated_at
             ) VALUES (?, ?, ?, ?, date('now'), ?, ?, 'placed', 1, 'storefront', 1,
                       1000, 0, 0, 1000, ?, ?, ?)",
        )
        .bind(oid)
        .bind(pub_id)
        .bind(&shop.id)
        .bind(num)
        .bind(ch)
        .bind(ch)
        .bind(&placed)
        .bind(normalize_slot_utc(slot_dt - Duration::minutes(30)))
        .bind(&placed)
        .execute(&h.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO scheduled_orders (order_id, establishment_id, scheduled_for) VALUES (?, ?, ?)",
        )
        .bind(oid)
        .bind(&shop.id)
        .bind(&slot_iso)
        .execute(&h.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO order_items (
                id, establishment_id, order_id, position, product_id, name, name_en, name_es,
                base_price_centavos, unit_price_centavos, quantity, line_total_centavos
             ) VALUES (?, ?, ?, 0, 'p1', 'Pizza', 'Pizza', 'Pizza', 1000, 1000, 1, 1000)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(&shop.id)
        .bind(oid)
        .execute(&h.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO delivery_order_metadata (
                establishment_id, order_id, cancel_token_hash, zone_id, neighborhood_label, created_at
             ) VALUES (?, ?, 'hash', ?, 'Centro', ?)",
        )
        .bind(&shop.id)
        .bind(oid)
        .bind(z)
        .bind(&placed)
        .execute(&h.pool)
        .await
        .unwrap();
    }

    // Before acceptance, CENTER_ETAG_SQL flips at slot - 90 min (delivery) and again at slot - 30 min (pickup).
    let before_del = delivery_orders::center_etag_summary(
        &h.pool,
        &shop.id,
        None,
        None,
        &normalize_slot_utc(delivery_release_dt - Duration::seconds(1)),
        30,
    )
    .await
    .unwrap();
    let at_del = delivery_orders::center_etag_summary(
        &h.pool,
        &shop.id,
        None,
        None,
        &normalize_slot_utc(delivery_release_dt),
        30,
    )
    .await
    .unwrap();
    let at_pick = delivery_orders::center_etag_summary(
        &h.pool,
        &shop.id,
        None,
        None,
        &normalize_slot_utc(pickup_release_dt),
        30,
    )
    .await
    .unwrap();
    assert!(before_del.ends_with("-2\""), "got {before_del}");
    assert!(at_del.ends_with("-1\""), "got {at_del}");
    assert!(at_pick.ends_with("-0\""), "got {at_pick}");
    assert_ne!(before_del, at_del);
    assert_ne!(at_del, at_pick);

    // Accepting both orders writes kitchen_ticket_releases with lead 90 min (delivery) and 30 min (pickup).
    for oid in [&del_id, &pick_id] {
        delivery_order_ops::transition_staff_order(
            &h.pool,
            &preview_catalog(),
            Enforcement::NotEnforced,
            &shop.id,
            MemberRole::Owner,
            &shop.owner.account.id,
            oid,
            "accepted",
            1,
            None,
            None,
            now,
        )
        .await
        .unwrap();
    }
    dispatch_batch(&h.pool, CONSUMERS, now).await.unwrap();
    let releases =
        delivery_schedule::map_ticket_releases_for_orders(&h.pool, &shop.id, &[del_id, pick_id])
            .await
            .unwrap();
    assert_eq!(releases.len(), 2);
    let mut vals: Vec<_> = releases.into_values().collect();
    vals.sort();
    assert_eq!(vals[0], delivery_release_dt);
    assert_eq!(vals[1], pickup_release_dt);

    // Before acceptance, the order center HTML moves a delivery order with slot = now + 60 min
    // (lead = 90 -> release = now - 30 min) into active orders while pickup (lead = 30 -> release = now + 30 min)
    // remains in "Agendados".
    let soon_slot = normalize_slot_utc(truncate_to_minute(now + Duration::minutes(60)));
    let soon_del_id = Uuid::now_v7().to_string();
    let soon_del_pub = Uuid::new_v4().simple().to_string();
    let soon_pick_id = Uuid::now_v7().to_string();
    let soon_pick_pub = Uuid::new_v4().simple().to_string();
    for (oid, pub_id, num, ch, z) in [
        (
            &soon_del_id,
            &soon_del_pub,
            103,
            "delivery",
            Some(zone_id.as_str()),
        ),
        (&soon_pick_id, &soon_pick_pub, 104, "pickup", None),
    ] {
        let placed = normalize_slot_utc(now);
        sqlx::query(
            "INSERT INTO orders (
                id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
                state, version, catalog_channel, catalog_version, items_subtotal_centavos,
                discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
                acceptance_deadline_at, updated_at
             ) VALUES (?, ?, ?, ?, date('now'), ?, ?, 'placed', 1, 'storefront', 1,
                       1000, 0, 0, 1000, ?, ?, ?)",
        )
        .bind(oid)
        .bind(pub_id)
        .bind(&shop.id)
        .bind(num)
        .bind(ch)
        .bind(ch)
        .bind(&placed)
        .bind(&soon_slot)
        .bind(&placed)
        .execute(&h.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO scheduled_orders (order_id, establishment_id, scheduled_for) VALUES (?, ?, ?)",
        )
        .bind(oid)
        .bind(&shop.id)
        .bind(&soon_slot)
        .execute(&h.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO delivery_order_metadata (
                establishment_id, order_id, cancel_token_hash, zone_id, neighborhood_label, created_at
             ) VALUES (?, ?, 'hash', ?, 'Centro', ?)",
        )
        .bind(&shop.id)
        .bind(oid)
        .bind(z)
        .bind(&placed)
        .execute(&h.pool)
        .await
        .unwrap();
    }
    let center_html = body(get(&app, &shop.owner, "/dashboard/delivery/orders").await).await;
    let active_pos = center_html
        .find("data-delivery-active-group")
        .expect("active group");
    let sched_pos = center_html
        .find("data-delivery-scheduled-group")
        .expect("scheduled group");
    let del_pos = center_html.find(&soon_del_pub).expect("delivery order");
    let pick_pos = center_html.find(&soon_pick_pub).expect("pickup order");
    assert!(
        del_pos > active_pos && del_pos < sched_pos,
        "delivery order released before travel time must appear in active group"
    );
    assert!(
        pick_pos > sched_pos,
        "pickup order must remain in scheduled group"
    );

    // Also verify storefront_api::quote + place_order sets delivery acceptance_deadline_at using lead 90 min
    // and that a deleted zone falls back to 0 extra minutes.
    let del_ver = shop.catalog_version(&h).await;
    let aligned_6h = ((now.timestamp() + 6 * 3600 + 1799) / 1800) * 1800;
    let del_zone_slot = normalize_slot_utc(DateTime::from_timestamp(aligned_6h, 0).unwrap());
    let del_quote = shop.quote(del_ver, Some(&zone_id), None);
    let mut del_q_json = del_quote;
    del_q_json["scheduled_for"] = json!(del_zone_slot);
    let parsed_q: storefront_api::StorefrontQuoteInput =
        serde_json::from_value(del_q_json.clone()).unwrap();
    let limiters = AppRateLimiters::new();
    let priced = storefront_api::quote(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        parsed_q,
        now,
    )
    .await
    .unwrap();
    let totals = json!({
        "items_subtotal_centavos": priced.items_subtotal_centavos,
        "discount_centavos": priced.discount_centavos,
        "delivery_fee_centavos": priced.delivery_fee_centavos,
        "total_centavos": priced.total_centavos,
    });
    let mut order_input: storefront_api::StorefrontOrderInput =
        serde_json::from_value(checkout(&del_q_json, &totals, Some(&zone_id))).unwrap();
    order_input.customer.phone = "+5592999990077".to_owned();
    let storefront_api::StorefrontOrderOutcome::Placed(receipt) = storefront_api::place_order(
        &h.pool,
        &preview_catalog(),
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        Uuid::new_v4(),
        order_input,
        now,
    )
    .await
    .unwrap() else {
        panic!("expected placed delivery order");
    };
    let placed_del = delivery_orders::find_order_by_public_id(&h.pool, &shop.id, &receipt.order_id)
        .await
        .unwrap()
        .unwrap();
    let slot5: DateTime<Utc> = del_zone_slot.parse().unwrap();
    assert_eq!(
        placed_del.acceptance_deadline_at,
        scheduled_acceptance_deadline(now, 10, slot5, 90).unwrap()
    );

    // Deleting the zone makes the order center fallback + ETag use 0 extra minutes.
    sqlx::query("DELETE FROM delivery_zones WHERE establishment_id = ? AND id = ?")
        .bind(&shop.id)
        .bind(&zone_id)
        .execute(&h.pool)
        .await
        .unwrap();
    let after_del_zone = delivery_orders::center_etag_summary(
        &h.pool,
        &shop.id,
        None,
        None,
        &normalize_slot_utc(slot5 - Duration::minutes(90)),
        30,
    )
    .await
    .unwrap();
    // Only the deleted-zone delivery order (slot5) remains unreleased at slot5 - 90 min (falls back to 0 extra).
    assert!(after_del_zone.ends_with("-1\""), "got {after_del_zone}");
    let after_del_zone_prep = delivery_orders::center_etag_summary(
        &h.pool,
        &shop.id,
        None,
        None,
        &normalize_slot_utc(slot5 - Duration::minutes(30)),
        30,
    )
    .await
    .unwrap();
    assert!(
        after_del_zone_prep.ends_with("-0\""),
        "got {after_del_zone_prep}"
    );
}

#[tokio::test]
async fn order_center_renders_active_scheduled_and_finished_groups_in_order() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-groups", 0).await;
    grant_preview(&h, &shop).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;

    let now = Utc::now();
    let aligned_6h = ((now.timestamp() + 6 * 3600 + 1799) / 1800) * 1800;
    let slot_iso = normalize_slot_utc(DateTime::from_timestamp(aligned_6h, 0).unwrap());
    let (sched_receipt, _) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &slot_iso,
        "+5511999990081",
        now,
    )
    .await;

    let active_pub = Uuid::new_v4().simple().to_string();
    let finished_pub = Uuid::new_v4().simple().to_string();
    for (num, pub_id, state) in [(2, &active_pub, "placed"), (3, &finished_pub, "completed")] {
        let placed = normalize_slot_utc(now - Duration::minutes(num));
        sqlx::query(
            "INSERT INTO orders (
                id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
                state, version, catalog_channel, catalog_version, items_subtotal_centavos,
                discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
                acceptance_deadline_at, updated_at
             ) VALUES (?, ?, ?, ?, date('now'), 'pickup', 'pickup', ?, 1, 'storefront', 1,
                       1000, 0, 0, 1000, ?, ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(pub_id)
        .bind(&shop.id)
        .bind(num)
        .bind(state)
        .bind(&placed)
        .bind(&placed)
        .bind(&placed)
        .execute(&h.pool)
        .await
        .unwrap();
    }

    for path in [
        "/dashboard/delivery/orders",
        "/dashboard/delivery/orders?fragment=1",
    ] {
        let html = body(get(&app, &shop.owner, path).await).await;
        let active_pos = html
            .find("data-delivery-active-group")
            .expect("active group");
        let sched_pos = html
            .find("data-delivery-scheduled-group")
            .expect("scheduled group");
        let finished_pos = html
            .find("data-delivery-finished-group")
            .expect("finished group");
        assert!(active_pos < sched_pos && sched_pos < finished_pos);
        assert!(html.contains("delivery-active-heading"));
        assert!(html.contains("delivery-scheduled-heading"));
        assert!(html.contains("delivery-finished-heading"));
        assert!(html.find(&active_pub).unwrap() < sched_pos);
        let sched_order_pos = html.find(&sched_receipt.order_id).unwrap();
        assert!(sched_order_pos > sched_pos && sched_order_pos < finished_pos);
        assert!(html.find(&finished_pub).unwrap() > finished_pos);
    }

    // English order center renders scheduled date as DD Mon HH:MM (never DD/MM).
    let jan_slot = "2027-01-02T04:30:00Z";
    let jan_id = Uuid::now_v7().to_string();
    let jan_pub = Uuid::new_v4().simple().to_string();
    let placed = normalize_slot_utc(now);
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
            state, version, catalog_channel, catalog_version, items_subtotal_centavos,
            discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
            acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, 4, date('now'), 'pickup', 'pickup', 'placed', 1, 'storefront', 1,
                   1000, 0, 0, 1000, ?, ?, ?)",
    )
    .bind(&jan_id)
    .bind(&jan_pub)
    .bind(&shop.id)
    .bind(&placed)
    .bind(jan_slot)
    .bind(&placed)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO scheduled_orders (order_id, establishment_id, scheduled_for) VALUES (?, ?, ?)",
    )
    .bind(&jan_id)
    .bind(&shop.id)
    .bind(jan_slot)
    .execute(&h.pool)
    .await
    .unwrap();
    let en_html = body(get(&app, &shop.owner, "/dashboard/delivery/orders?lang=en").await).await;
    assert!(
        en_html.contains("02 Jan 01:30"),
        "expected English month format in {en_html}"
    );
}

#[tokio::test]
async fn order_center_hides_active_heading_when_only_active_orders_exist() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-only-active", 0).await;
    grant_preview(&h, &shop).await;
    shop.publish(&app).await;

    let placed = normalize_slot_utc(Utc::now());
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date, channel, fulfillment,
            state, version, catalog_channel, catalog_version, items_subtotal_centavos,
            discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
            acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, 1, date('now'), 'pickup', 'pickup', 'placed', 1, 'storefront', 1,
                   1000, 0, 0, 1000, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(Uuid::new_v4().simple().to_string())
    .bind(&shop.id)
    .bind(&placed)
    .bind(&placed)
    .bind(&placed)
    .execute(&h.pool)
    .await
    .unwrap();

    let html = body(get(&app, &shop.owner, "/dashboard/delivery/orders").await).await;
    assert!(html.contains("data-delivery-active-group"));
    assert!(!html.contains("delivery-active-heading"));
    assert!(!html.contains("delivery-scheduled-heading"));
    assert!(!html.contains("delivery-finished-heading"));
}

#[tokio::test]
async fn worker_release_refresh_raises_revision_when_release_passes_between_refreshes() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "sched-rev-pass", 0).await;
    grant_preview(&h, &shop).await;
    grant_kitchen(&h.pool, &shop.id, &shop.owner.account.id).await;
    shop.publish(&app).await;
    enable_scheduling(&h, &app, &shop, 30, None).await;
    let station_id = create_default_station(&h.pool, &shop.id, "Forno").await;

    let now = Utc::now();
    let aligned_ts = ((now.timestamp() + 90 * 60 + 1799) / 1800) * 1800;
    let slot_dt = DateTime::from_timestamp(aligned_ts, 0).unwrap();
    let (_, order) = place_scheduled_order_api(
        &h,
        &AppRateLimiters::new(),
        &shop,
        &normalize_slot_utc(slot_dt),
        "+5511999990092",
        now,
    )
    .await;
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
        now,
    )
    .await
    .unwrap();
    dispatch_batch(&h.pool, CONSUMERS, now).await.unwrap();

    let stored_release: String = sqlx::query_scalar(
        "SELECT r.release_at
         FROM kitchen_tickets t
         CROSS JOIN kitchen_ticket_releases r
           ON r.establishment_id = t.establishment_id AND r.ticket_id = t.id
         WHERE t.establishment_id = ? AND t.order_id = ?",
    )
    .bind(&shop.id)
    .bind(&order.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    let release_dt: DateTime<Utc> = stored_release.parse().unwrap();

    let revs = KitchenRevisions::new();
    // First refresh sees release_at strictly after before_refresh.
    let before_refresh = release_dt - Duration::minutes(30);
    qrcardapio::application::kitchen::revisions::refresh_from_db_at(&h.pool, &revs, before_refresh)
        .await
        .unwrap();
    let etag_before = revs
        .station_etag_at(&shop.id, &station_id, before_refresh.timestamp())
        .unwrap();

    // Second refresh runs after release_at passed; the SQL query omits it, yet
    // the revision watermark must advance once to release_at.
    let after_refresh = release_dt + Duration::minutes(1);
    let remaining =
        kitchen_dispatch::list_all_ticket_releases(&h.pool, &normalize_slot_utc(after_refresh))
            .await
            .unwrap();
    assert!(remaining.is_empty());
    qrcardapio::application::kitchen::revisions::refresh_from_db_at(&h.pool, &revs, after_refresh)
        .await
        .unwrap();
    let etag_after = revs
        .station_etag_at(&shop.id, &station_id, after_refresh.timestamp())
        .unwrap();
    assert_ne!(etag_before, etag_after);

    // Further refreshes keep the exact same ETag (raised once).
    let later = after_refresh + Duration::minutes(5);
    qrcardapio::application::kitchen::revisions::refresh_from_db_at(&h.pool, &revs, later)
        .await
        .unwrap();
    let etag_later = revs
        .station_etag_at(&shop.id, &station_id, later.timestamp())
        .unwrap();
    assert_eq!(etag_after, etag_later);
}
