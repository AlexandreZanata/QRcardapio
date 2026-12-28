//! QR Connect Stage 6: automations (accept_up_to, webhook_above, complete_pickup_on_payment),
//! loop protection, staleness, permissions, dashboard validation, retention, and query plan.

#[path = "connect/fixtures.rs"]
mod fixtures;
#[path = "commercial/support.rs"]
mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::commerce::worker::consumers;
use qrcardapio::application::connect::automations::consumer::handle_at;
use qrcardapio::application::connect::automations::runner::{RunnerCtx, run_due};
use qrcardapio::application::connect::maintenance::clean_up;
use qrcardapio::application::connect::webhooks::{CreateWebhookInput, create_endpoint};
use qrcardapio::config::ConnectWebhookKey;
use qrcardapio::domain::commerce::order::{Fulfillment, OrderChannel};
use qrcardapio::domain::commerce::state_machine::OrderState;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle};
use qrcardapio::domain::connect::automations::{MAX_AUTOMATIONS, MAX_RUNS_PER_HOUR};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::domain_events::StoredEvent;
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;

use fixtures::*;
use support::*;

const AUTOMATIONS: &str = "/dashboard/integrations/automations";

async fn setup(with_key: bool) -> (TempDir, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, true);
    cfg.trust_proxy = true;
    if with_key {
        cfg.connect_webhook_key = Some(ConnectWebhookKey::from_bytes([7u8; 32]));
    }
    let pool = init_pool(&cfg).await.unwrap();
    let cat = connect_catalog(Lifecycle::InternalPreview);
    let state = AppState::new(cfg, pool.clone())
        .with_commercial_catalog(cat.clone())
        .with_connect_resolver(Arc::new(FixedResolver::public()));
    let app = build_router(state);
    (dir, pool, app, cat)
}

async fn grant_module(pool: &SqlitePool, est_id: &str, grantor_id: &str, offer: &str, days: i64) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-30 day'), date('now', ?), 'automation test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(offer)
    .bind(format!("{days:+} day"))
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn seed_order(
    pool: &SqlitePool,
    est_id: &str,
    channel: OrderChannel,
    fulfillment: Fulfillment,
    catalog_channel: &str,
    state: OrderState,
    total_centavos: i64,
    now: DateTime<Utc>,
) -> (String, String, i64) {
    let order_id = Uuid::now_v7().to_string();
    let public_id = Uuid::now_v7().simple().to_string();
    let order_number: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(order_number), 0) + 1 FROM orders WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let today = qrcardapio::domain::billing::billing_date(now).to_string();
    let deadline = (now + Duration::minutes(15)).to_rfc3339();
    let at = now.to_rfc3339();
    sqlx::query(
        "INSERT OR IGNORE INTO catalog_snapshots (establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current)
         VALUES (?, ?, 1, '0000000000000000000000000000000000000000000000000000000000000000', '{}', ?, 1)",
    )
    .bind(est_id)
    .bind(catalog_channel)
    .bind(&at)
    .execute(pool)
    .await
    .unwrap();
    let accepted_at = if matches!(
        state,
        OrderState::Accepted | OrderState::Ready | OrderState::Completed
    ) {
        Some(at.clone())
    } else {
        None
    };
    let ready_at = if matches!(state, OrderState::Ready | OrderState::Completed) {
        Some(at.clone())
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at, accepted_at, ready_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?, 1, ?, 0, 0, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&order_id)
    .bind(&public_id)
    .bind(est_id)
    .bind(order_number)
    .bind(&today)
    .bind(channel.as_str())
    .bind(fulfillment.as_str())
    .bind(state.as_str())
    .bind(catalog_channel)
    .bind(total_centavos)
    .bind(total_centavos)
    .bind(&at)
    .bind(&deadline)
    .bind(&at)
    .bind(accepted_at)
    .bind(ready_at)
    .execute(pool)
    .await
    .unwrap();
    (order_id, public_id, order_number)
}

async fn seed_payment(
    pool: &SqlitePool,
    est_id: &str,
    order_id: &str,
    state: &str,
    amount_centavos: i64,
    now: DateTime<Utc>,
) -> String {
    let payment_id = Uuid::now_v7().to_string();
    let public_id = Uuid::now_v7().simple().to_string();
    let at = now.to_rfc3339();
    let refunded = if state == "refunded" {
        amount_centavos
    } else {
        0
    };
    sqlx::query(
        "INSERT INTO order_payments (
            id, public_id, establishment_id, order_id, requested_method, method,
            state, version, amount_centavos, refunded_centavos, refund_due_centavos,
            created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'pix_on_delivery', 'pix_on_delivery', ?, 1, ?, ?, 0, ?, ?)",
    )
    .bind(&payment_id)
    .bind(&public_id)
    .bind(est_id)
    .bind(order_id)
    .bind(state)
    .bind(amount_centavos)
    .bind(refunded)
    .bind(&at)
    .bind(&at)
    .execute(pool)
    .await
    .unwrap();
    payment_id
}

#[allow(clippy::too_many_arguments)]
async fn seed_event(
    pool: &SqlitePool,
    est_id: &str,
    event_type: &str,
    aggregate_type: &str,
    aggregate_id: &str,
    payload: Value,
    causation_id: Option<&str>,
    occurred_at: DateTime<Utc>,
) -> StoredEvent {
    let event_id = Uuid::now_v7().to_string();
    let corr = event_id.clone();
    let at = occurred_at.to_rfc3339();
    let payload_str = payload.to_string();
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO domain_events (
            event_id, event_type, event_version, establishment_id, aggregate_type, aggregate_id,
            correlation_id, causation_id, occurred_at, payload
         ) VALUES (?, ?, 1, ?, ?, ?, ?, ?, ?, ?)
         RETURNING seq",
    )
    .bind(&event_id)
    .bind(event_type)
    .bind(est_id)
    .bind(aggregate_type)
    .bind(aggregate_id)
    .bind(&corr)
    .bind(causation_id)
    .bind(&at)
    .bind(&payload_str)
    .fetch_one(pool)
    .await
    .unwrap();
    StoredEvent {
        seq,
        event_id,
        event_type: event_type.to_owned(),
        event_version: 1,
        establishment_id: est_id.to_owned(),
        aggregate_type: aggregate_type.to_owned(),
        aggregate_id: aggregate_id.to_owned(),
        correlation_id: corr,
        causation_id: causation_id.map(ToOwned::to_owned),
        occurred_at: at,
        payload: payload_str,
    }
}

async fn queue_with_clock(pool: &SqlitePool, event: &StoredEvent, now: DateTime<Utc>) {
    let mut tx = pool.begin().await.unwrap();
    handle_at(&mut tx, event, now).await.unwrap();
    tx.commit().await.unwrap();
}

async fn insert_accept_rule(
    pool: &SqlitePool,
    est_id: &str,
    owner_id: &str,
    amount: i64,
    enabled_at_ms: i64,
) -> String {
    let id = Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO connect_automations (
            id, establishment_id, recipe, trigger_event, amount_centavos,
            enabled, enabled_at_ms, created_by, created_at, updated_at
         ) VALUES (?, ?, 'accept_up_to', 'OrderCreated', ?, 1, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(est_id)
    .bind(amount)
    .bind(enabled_at_ms)
    .bind(owner_id)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    id
}

fn runner_ctx(cat: &CommercialCatalog, webhook_key_present: bool) -> RunnerCtx {
    RunnerCtx {
        catalog: Arc::new(cat.clone()),
        enforcement: ENFORCED,
        webhook_key_present,
    }
}

#[tokio::test]
async fn accept_recipe_boundaries_system_actor_causation_and_cancel_refusal() {
    let (_dir, pool, app, cat) = setup(true).await;
    let (owner_a, est_a) = owner(&pool, "auto-acc").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_module(&pool, &est_a, &owner_a.account.id, "delivery", 30).await;

    let now = Utc::now();
    let rule_id = insert_accept_rule(
        &pool,
        &est_a,
        &owner_a.account.id,
        5_000,
        now.timestamp_millis() - 10_000,
    )
    .await;

    // Exact X (5000) accepted for delivery, pickup, and external.
    let (del_id, del_pub, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Delivery,
        Fulfillment::Delivery,
        "storefront",
        OrderState::Placed,
        5_000,
        now,
    )
    .await;
    let (pick_id, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Pickup,
        Fulfillment::Pickup,
        "storefront",
        OrderState::Placed,
        5_000,
        now,
    )
    .await;
    let (ext_id, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::External,
        Fulfillment::Delivery,
        "external",
        OrderState::Placed,
        5_000,
        now,
    )
    .await;
    // X + 1 (5001) ignored — no run created.
    let (over_id, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Delivery,
        Fulfillment::Delivery,
        "storefront",
        OrderState::Placed,
        5_001,
        now,
    )
    .await;
    // Table & counter never accepted.
    let (tbl_id, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Table,
        Fulfillment::InVenue,
        "table",
        OrderState::Placed,
        1_000,
        now,
    )
    .await;
    let (cnt_id, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Counter,
        Fulfillment::Pickup,
        "counter",
        OrderState::Placed,
        1_000,
        now,
    )
    .await;

    let mut ev_del_id = String::new();
    for (oid, ch, amt) in [
        (&del_id, "delivery", 5_000),
        (&pick_id, "pickup", 5_000),
        (&ext_id, "external", 5_000),
        (&over_id, "delivery", 5_001),
        (&tbl_id, "table", 1_000),
        (&cnt_id, "counter", 1_000),
    ] {
        let ev = seed_event(
            &pool,
            &est_a,
            "OrderCreated",
            "order",
            oid,
            json!({"order_id": oid, "channel": ch, "total_centavos": amt, "item_count": 1, "catalog_version": 1}),
            None,
            now,
        )
        .await;
        if oid == &del_id {
            ev_del_id = ev.event_id.clone();
        }
        queue_with_clock(&pool, &ev, now + Duration::seconds(1)).await;
        // Duplicate event produces only one run.
        queue_with_clock(&pool, &ev, now + Duration::seconds(1)).await;
    }

    let over_runs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connect_automation_runs WHERE order_id = ?")
            .bind(&over_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(over_runs, 0);

    let run_clock = now + Duration::seconds(2);
    let processed = run_due(&pool, &runner_ctx(&cat, true), || run_clock)
        .await
        .unwrap();
    assert_eq!(processed, 5);

    for oid in [&del_id, &pick_id, &ext_id] {
        let state: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
            .bind(oid)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(state, "accepted", "{oid}");
    }
    for oid in [&over_id, &tbl_id, &cnt_id] {
        let state: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
            .bind(oid)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(state, "placed", "{oid}");
    }

    // Actor is `system` with NULL account_id, and causation_id equals trigger event_id.
    let (actor_kind, actor_acc): (String, Option<String>) = sqlx::query_as(
        "SELECT actor_kind, actor_account_id FROM order_transitions WHERE order_id = ? AND to_state = 'accepted'",
    )
    .bind(&del_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(actor_kind, "system");
    assert_eq!(actor_acc, None);

    let accepted_causation: Option<String> = sqlx::query_scalar(
        "SELECT causation_id FROM domain_events WHERE establishment_id = ? AND aggregate_id = ? AND event_type = 'OrderAccepted'",
    )
    .bind(&est_a)
    .bind(&del_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(accepted_causation.as_deref(), Some(ev_del_id.as_str()));

    // No Fleet delivery exists until OrderReady.
    let fleet_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fleet_deliveries WHERE order_id = ?")
            .bind(&del_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(fleet_count, 0);

    // Consumer cancel route is refused after auto-acceptance.
    let cancel_res = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/storefront/v1/auto-acc/orders/{del_pub}/cancel"
            ))
            .header(header::CONTENT_TYPE, "application/json")
            .header("origin", "https://menu.example.test")
            .body(Body::from(json!({"cancel_token": "any-token"}).to_string()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(cancel_res.status().is_client_error());

    // Causation loop layer: event caused by an earlier run on the same order creates no run.
    let loop_ev = seed_event(
        &pool,
        &est_a,
        "OrderCreated",
        "order",
        &del_id,
        json!({"order_id": del_id, "channel": "delivery", "total_centavos": 5_000, "item_count": 1, "catalog_version": 1}),
        Some(&ev_del_id),
        now + Duration::seconds(3),
    )
    .await;
    queue_with_clock(&pool, &loop_ev, now + Duration::seconds(4)).await;
    let total_del_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connect_automation_runs WHERE automation_id = ? AND order_id = ?",
    )
    .bind(&rule_id)
    .bind(&del_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(total_del_runs, 1);

    // Verify table/counter skipped reason.
    let tbl_reason: String =
        sqlx::query_scalar("SELECT reason_code FROM connect_automation_runs WHERE order_id = ?")
            .bind(&tbl_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(tbl_reason, "unsupported_channel");
}

#[tokio::test]
async fn scheduled_order_keeps_scheduled_promise_and_ticket_release() {
    let (_dir, pool, _app, cat) = setup(true).await;
    let (owner_a, est_a) = owner(&pool, "auto-sched").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_module(&pool, &est_a, &owner_a.account.id, "delivery", 30).await;
    grant_module(&pool, &est_a, &owner_a.account.id, "kitchen", 30).await;

    // Seed an active kitchen station.
    let station_id = Uuid::now_v7().to_string();
    let now = Utc::now();
    sqlx::query(
        "INSERT INTO kitchen_stations (id, establishment_id, name, is_active, is_default, created_at, updated_at)
         VALUES (?, ?, 'Cozinha', 1, 1, ?, ?)",
    )
    .bind(&station_id)
    .bind(&est_a)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    insert_accept_rule(
        &pool,
        &est_a,
        &owner_a.account.id,
        10_000,
        now.timestamp_millis() - 5_000,
    )
    .await;

    let (sched_oid, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Delivery,
        Fulfillment::Delivery,
        "storefront",
        OrderState::Placed,
        3_500,
        now,
    )
    .await;
    sqlx::query(
        "INSERT INTO order_items (id, establishment_id, order_id, position, product_id, name, name_en, name_es, base_price_centavos, unit_price_centavos, quantity, line_total_centavos)
         VALUES (?, ?, ?, 1, 'p1', 'Burger', 'Burger', 'Burger', 3500, 3500, 1, 3500)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_a)
    .bind(&sched_oid)
    .execute(&pool)
    .await
    .unwrap();
    let sched_for_raw = now + Duration::hours(3);
    let sched_for =
        DateTime::parse_from_rfc3339(&sched_for_raw.format("%Y-%m-%dT%H:%M:00Z").to_string())
            .unwrap()
            .to_utc();
    sqlx::query(
        "INSERT INTO scheduled_orders (order_id, establishment_id, scheduled_for) VALUES (?, ?, ?)",
    )
    .bind(&sched_oid)
    .bind(&est_a)
    .bind(sched_for.format("%Y-%m-%dT%H:%M:00Z").to_string())
    .execute(&pool)
    .await
    .unwrap();

    // Also create a normal order to verify promised_at matches acceptance_promise_in.
    let (norm_oid, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Delivery,
        Fulfillment::Delivery,
        "storefront",
        OrderState::Placed,
        3_500,
        now,
    )
    .await;

    for oid in [&sched_oid, &norm_oid] {
        let ev = seed_event(
            &pool,
            &est_a,
            "OrderCreated",
            "order",
            oid,
            json!({"order_id": oid, "channel": "delivery", "total_centavos": 3500, "item_count": 1, "catalog_version": 1}),
            None,
            now,
        )
        .await;
        queue_with_clock(&pool, &ev, now + Duration::seconds(1)).await;
    }

    let run_clock = now + Duration::seconds(2);
    let mut conn = pool.acquire().await.unwrap();
    let expected_norm = qrcardapio::application::delivery::acceptance::acceptance_promise_in(
        &mut conn, &est_a, &norm_oid, true, None, run_clock,
    )
    .await
    .unwrap();
    drop(conn);

    run_due(&pool, &runner_ctx(&cat, true), || run_clock)
        .await
        .unwrap();

    let sched_promised: DateTime<Utc> =
        sqlx::query_scalar("SELECT promised_at FROM orders WHERE id = ?")
            .bind(&sched_oid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sched_promised.timestamp(), sched_for.timestamp());

    let norm_promised: DateTime<Utc> =
        sqlx::query_scalar("SELECT promised_at FROM orders WHERE id = ?")
            .bind(&norm_oid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(norm_promised.timestamp(), expected_norm.timestamp());

    // Dispatch OrderAccepted to kitchen consumer and verify release_at is later than now.
    dispatch_batch(&pool, &consumers(ENFORCED), run_clock)
        .await
        .unwrap();
    let release_at: Option<String> = sqlx::query_scalar(
        "SELECT r.release_at FROM kitchen_ticket_releases r
         JOIN kitchen_tickets t ON t.id = r.ticket_id
         WHERE t.order_id = ? AND t.establishment_id = ?",
    )
    .bind(&sched_oid)
    .bind(&est_a)
    .fetch_optional(&pool)
    .await
    .unwrap();
    let release_dt =
        DateTime::parse_from_rfc3339(release_at.as_deref().expect("ticket release row"))
            .unwrap()
            .to_utc();
    assert!(release_dt > run_clock + Duration::hours(1));
}

#[tokio::test]
async fn webhook_complete_staleness_cap_access_and_cleanup() {
    let (_dir, pool, app, cat) = setup(true).await;
    let (owner_a, est_a) = owner(&pool, "auto-ops").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_module(&pool, &est_a, &owner_a.account.id, "delivery", 30).await;
    let key = ConnectWebhookKey::from_bytes([7u8; 32]);
    let resolver = FixedResolver::public();
    let now = Utc::now();

    let ep = create_endpoint(
        &pool,
        &cat,
        ENFORCED,
        Some(&key),
        &resolver,
        false,
        &est_a,
        &owner_a.account.id,
        MemberRole::Owner,
        CreateWebhookInput {
            form_id: None,
            label: "ERP",
            url: "https://erp.example.test/hook",
            event_types: &["CatalogPublished".to_owned()],
        },
        now,
    )
    .await
    .unwrap();

    // Form refuses endpoint already subscribed to that event.
    let page = get(&app, &owner_a, AUTOMATIONS).await;
    assert_eq!(page.status(), StatusCode::OK);
    let html = body_text(page).await;
    assert!(html.contains("connect.automations.recipe.accept_notice_cancel"));
    assert!(html.contains("connect.automations.recipe.accept_notice_kitchen"));
    assert!(html.contains("connect.automations.recipe.accept_notice_silent"));

    let ep_dup = create_endpoint(
        &pool,
        &cat,
        ENFORCED,
        Some(&key),
        &resolver,
        false,
        &est_a,
        &owner_a.account.id,
        MemberRole::Owner,
        CreateWebhookInput {
            form_id: None,
            label: "ERP-Sub",
            url: "https://erp2.example.test/hook",
            event_types: &["OrderCreated".to_owned()],
        },
        now,
    )
    .await
    .unwrap();
    let dup_sub_res = post_form(
        &app,
        &owner_a,
        AUTOMATIONS,
        format!(
            "_csrf={}&recipe=webhook_above&webhook_endpoint_id={}&trigger_event=OrderCreated&amount=50,00",
            owner_a.csrf_token, ep_dup.endpoint_id
        ),
    )
    .await;
    assert_eq!(dup_sub_res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body_text(dup_sub_res)
            .await
            .contains("connect.automations.error.endpoint_already_subscribed")
    );

    // Create webhook_above on PaymentConfirmed > 100,00.
    let wh_rule = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO connect_automations (
            id, establishment_id, recipe, trigger_event, amount_centavos, webhook_endpoint_id,
            enabled, enabled_at_ms, created_by, created_at, updated_at
         ) VALUES (?, ?, 'webhook_above', 'PaymentConfirmed', 10000, ?, 1, ?, ?, ?, ?)",
    )
    .bind(&wh_rule)
    .bind(&est_a)
    .bind(&ep.endpoint_id)
    .bind(now.timestamp_millis() - 5_000)
    .bind(&owner_a.account.id)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();

    // PaymentConfirmed uses payload order_id (not aggregate_id).
    let (oid_ok, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Delivery,
        Fulfillment::Pickup,
        "storefront",
        OrderState::Ready,
        15_000,
        now,
    )
    .await;
    let pay_ok = seed_payment(&pool, &est_a, &oid_ok, "confirmed", 15_000, now).await;
    let ev_eq = seed_event(
        &pool,
        &est_a,
        "PaymentConfirmed",
        "order_payment",
        &pay_ok,
        json!({"payment_id": pay_ok, "order_id": oid_ok, "amount_centavos": 10_000, "method": "pix_on_delivery"}),
        None,
        now,
    )
    .await;
    queue_with_clock(&pool, &ev_eq, now + Duration::seconds(1)).await;
    let eq_runs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connect_automation_runs WHERE event_id = ?")
            .bind(&ev_eq.event_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(eq_runs, 0);

    let ev_above = seed_event(
        &pool,
        &est_a,
        "PaymentConfirmed",
        "order_payment",
        &pay_ok,
        json!({"payment_id": pay_ok, "order_id": oid_ok, "amount_centavos": 15_000, "method": "pix_on_delivery"}),
        None,
        now,
    )
    .await;
    queue_with_clock(&pool, &ev_above, now + Duration::seconds(1)).await;
    run_due(&pool, &runner_ctx(&cat, true), || {
        now + Duration::seconds(2)
    })
    .await
    .unwrap();
    let del_env: String = sqlx::query_scalar("SELECT envelope_json FROM connect_webhook_deliveries WHERE endpoint_id = ? AND event_id = ?")
        .bind(&ep.endpoint_id)
        .bind(&ev_above.event_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let env_val: Value = serde_json::from_str(&del_env).unwrap();
    assert_eq!(env_val["event_id"], ev_above.event_id);
    assert_eq!(env_val["payload"]["order_id"], oid_ok);

    // Complete pickup recipe: ready pickup closes, delivery and refunded do not.
    let cmp_rule = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO connect_automations (
            id, establishment_id, recipe, trigger_event, enabled, enabled_at_ms, created_by, created_at, updated_at
         ) VALUES (?, ?, 'complete_pickup_on_payment', 'PaymentConfirmed', 1, ?, ?, ?, ?)",
    )
    .bind(&cmp_rule)
    .bind(&est_a)
    .bind(now.timestamp_millis() - 5_000)
    .bind(&owner_a.account.id)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();

    let (oid_del, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Delivery,
        Fulfillment::Delivery,
        "storefront",
        OrderState::Ready,
        4_000,
        now,
    )
    .await;
    let pay_del = seed_payment(&pool, &est_a, &oid_del, "confirmed", 4_000, now).await;
    let (oid_not_ready, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Pickup,
        Fulfillment::Pickup,
        "storefront",
        OrderState::Accepted,
        4_000,
        now,
    )
    .await;
    let pay_nr = seed_payment(&pool, &est_a, &oid_not_ready, "confirmed", 4_000, now).await;
    let (oid_ref, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::Pickup,
        Fulfillment::Pickup,
        "storefront",
        OrderState::Ready,
        4_000,
        now,
    )
    .await;
    let pay_ref = seed_payment(&pool, &est_a, &oid_ref, "refunded", 4_000, now).await;

    for (oid, pid, amt) in [
        (&oid_ok, &pay_ok, 15_000),
        (&oid_del, &pay_del, 4_000),
        (&oid_not_ready, &pay_nr, 4_000),
        (&oid_ref, &pay_ref, 4_000),
    ] {
        let ev = seed_event(
            &pool,
            &est_a,
            "PaymentConfirmed",
            "order_payment",
            pid,
            json!({"payment_id": pid, "order_id": oid, "amount_centavos": amt, "method": "pix_on_delivery"}),
            None,
            now,
        )
        .await;
        queue_with_clock(&pool, &ev, now + Duration::seconds(1)).await;
    }
    run_due(&pool, &runner_ctx(&cat, true), || {
        now + Duration::seconds(3)
    })
    .await
    .unwrap();

    let s_ok: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
        .bind(&oid_ok)
        .fetch_one(&pool)
        .await
        .unwrap();
    let s_del: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
        .bind(&oid_del)
        .fetch_one(&pool)
        .await
        .unwrap();
    let s_nr: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
        .bind(&oid_not_ready)
        .fetch_one(&pool)
        .await
        .unwrap();
    let s_ref: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
        .bind(&oid_ref)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(s_ok, "completed");
    assert_eq!(s_del, "ready");
    assert_eq!(s_nr, "accepted");
    assert_eq!(s_ref, "ready");

    // Deleting webhook endpoint works even while referenced by a rule; subsequent run skips with endpoint_missing.
    sqlx::query("DELETE FROM connect_webhook_endpoints WHERE id = ?")
        .bind(&ep.endpoint_id)
        .execute(&pool)
        .await
        .unwrap();
    let ev_miss = seed_event(
        &pool,
        &est_a,
        "PaymentConfirmed",
        "order_payment",
        &pay_ok,
        json!({"payment_id": pay_ok, "order_id": oid_ok, "amount_centavos": 12_000, "method": "pix_on_delivery"}),
        None,
        now,
    )
    .await;
    queue_with_clock(&pool, &ev_miss, now + Duration::seconds(1)).await;
    run_due(&pool, &runner_ctx(&cat, false), || {
        now + Duration::seconds(4)
    })
    .await
    .unwrap();
    let miss_reason: String = sqlx::query_scalar(
        "SELECT reason_code FROM connect_automation_runs WHERE automation_id = ? AND event_id = ?",
    )
    .bind(&wh_rule)
    .bind(&ev_miss.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(miss_reason, "key_missing");

    // Re-run with key present against deleted endpoint -> endpoint_missing.
    let ev_miss2 = seed_event(
        &pool,
        &est_a,
        "PaymentConfirmed",
        "order_payment",
        &pay_ok,
        json!({"payment_id": pay_ok, "order_id": oid_ok, "amount_centavos": 12_000, "method": "pix_on_delivery"}),
        None,
        now,
    )
    .await;
    queue_with_clock(&pool, &ev_miss2, now + Duration::seconds(1)).await;
    run_due(&pool, &runner_ctx(&cat, true), || {
        now + Duration::seconds(5)
    })
    .await
    .unwrap();
    let miss_reason2: String = sqlx::query_scalar(
        "SELECT reason_code FROM connect_automation_runs WHERE automation_id = ? AND event_id = ?",
    )
    .bind(&wh_rule)
    .bind(&ev_miss2.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(miss_reason2, "endpoint_missing");

    // Run 201 in one hour disables rule with `hourly_limit`.
    let cap_rule = insert_accept_rule(
        &pool,
        &est_a,
        &owner_a.account.id,
        9_000,
        now.timestamp_millis() - 5_000,
    )
    .await;
    for i in 0..MAX_RUNS_PER_HOUR {
        sqlx::query(
            "INSERT INTO connect_automation_runs (
                id, establishment_id, automation_id, event_id, event_seq, event_type,
                order_id, occurred_at_ms, status, attempts, next_attempt_at_ms, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, 'OrderCreated', 'ord-x', ?, 'succeeded', 1, ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(&est_a)
        .bind(&cap_rule)
        .bind(format!("ev-cap-{i}"))
        .bind(i)
        .bind(now.timestamp_millis())
        .bind(now.timestamp_millis())
        .bind(now.timestamp_millis())
        .execute(&pool)
        .await
        .unwrap();
    }
    let ev_201 = seed_event(
        &pool,
        &est_a,
        "OrderCreated",
        "order",
        "ord-201",
        json!({"order_id": "ord-201", "channel": "delivery", "total_centavos": 1000, "item_count": 1, "catalog_version": 1}),
        None,
        now,
    )
    .await;
    queue_with_clock(&pool, &ev_201, now + Duration::seconds(1)).await;
    let (enabled, disabled_reason): (i64, Option<String>) =
        sqlx::query_as("SELECT enabled, disabled_reason FROM connect_automations WHERE id = ?")
            .bind(&cap_rule)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(enabled, 0);
    assert_eq!(disabled_reason.as_deref(), Some("hourly_limit"));
    let html_cap = body_text(get(&app, &owner_a, AUTOMATIONS).await).await;
    assert!(html_cap.contains("connect.automations.disabled.hourly_limit"));

    // Prune runs older than 30 days.
    let old_ms = (now - Duration::days(31)).timestamp_millis();
    let old_run = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO connect_automation_runs (
            id, establishment_id, automation_id, event_id, event_seq, event_type,
            order_id, occurred_at_ms, status, attempts, next_attempt_at_ms, created_at_ms
         ) VALUES (?, ?, ?, 'old-ev', 1, 'OrderCreated', 'ord-old', ?, 'skipped', 1, ?, ?)",
    )
    .bind(&old_run)
    .bind(&est_a)
    .bind(&cap_rule)
    .bind(old_ms)
    .bind(old_ms)
    .bind(old_ms)
    .execute(&pool)
    .await
    .unwrap();
    clean_up(&pool, now).await.unwrap();
    let old_left: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connect_automation_runs WHERE id = ?")
            .bind(&old_run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(old_left, 0);

    // Query plan uses partial index for due_runs.
    let plan_rows = sqlx::query(
        "EXPLAIN QUERY PLAN
         SELECT id, establishment_id, automation_id, attempts
         FROM connect_automation_runs
         WHERE status = 'pending' AND next_attempt_at_ms <= ?
         ORDER BY next_attempt_at_ms ASC, id ASC
         LIMIT 16",
    )
    .bind(now.timestamp_millis())
    .fetch_all(&pool)
    .await
    .unwrap();
    let plan: String = plan_rows
        .iter()
        .map(|r| r.get::<String, _>("detail"))
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(
        plan.contains("idx_connect_automation_runs_due"),
        "plan was: {plan}"
    );
}

#[tokio::test]
async fn dashboard_validation_permissions_idempotency_limit_and_suspension() {
    let (_dir, pool, app, cat) = setup(true).await;
    let (owner_a, est_a) = owner(&pool, "auto-sec").await;
    let (owner_b, est_b) = owner(&pool, "auto-sec-b").await;
    let mgr_a = manager(&pool, &est_a, "mgr-auto@example.test").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_connect(&pool, &est_b, &owner_b.account.id, 30).await;

    // Invalid amount re-renders 422 with typed value and role="alert".
    for bad in ["0,00", "abc", "10000,01"] {
        let res = post_form(
            &app,
            &owner_a,
            AUTOMATIONS,
            format!(
                "_csrf={}&recipe=accept_up_to&amount={bad}",
                owner_a.csrf_token
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let html = body_text(res).await;
        assert!(html.contains("role=\"alert\""));
        assert!(html.contains(&format!("value=\"{bad}\"")), "{bad}");
    }

    // Manager reads page and receives 403 on write even with invalid content.
    assert_eq!(
        get(&app, &mgr_a, AUTOMATIONS).await.status(),
        StatusCode::OK
    );
    let mgr_post = post_form(
        &app,
        &mgr_a,
        AUTOMATIONS,
        format!("_csrf={}&recipe=accept_up_to&amount=abc", mgr_a.csrf_token),
    )
    .await;
    assert_eq!(mgr_post.status(), StatusCode::FORBIDDEN);

    // Same form_id submitted twice creates one rule.
    let fid = Uuid::now_v7().to_string();
    let payload = format!(
        "_csrf={}&form_id={fid}&recipe=accept_up_to&amount=50,00",
        owner_a.csrf_token
    );
    assert_eq!(
        post_form(&app, &owner_a, AUTOMATIONS, payload.clone())
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        post_form(&app, &owner_a, AUTOMATIONS, payload)
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    let cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connect_automations WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(cnt, 1);

    // Cross-tenant delete fails with 404.
    let cross_del = post_form(
        &app,
        &owner_b,
        &format!("{AUTOMATIONS}/{fid}/delete"),
        format!("_csrf={}", owner_b.csrf_token),
    )
    .await;
    assert_eq!(cross_del.status(), StatusCode::NOT_FOUND);

    // 11th automation is refused.
    for _ in 1..MAX_AUTOMATIONS {
        insert_accept_rule(
            &pool,
            &est_a,
            &owner_a.account.id,
            1_000,
            Utc::now().timestamp_millis(),
        )
        .await;
    }
    let over = post_form(
        &app,
        &owner_a,
        AUTOMATIONS,
        format!(
            "_csrf={}&recipe=accept_up_to&amount=10,00",
            owner_a.csrf_token
        ),
    )
    .await;
    assert_eq!(over.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body_text(over)
            .await
            .contains("connect.automations.error.limit")
    );

    // Pending run becomes skipped/access_denied when unit is suspended, and owner can still disable/delete after expiry.
    let now = Utc::now();
    let (oid, _, _) = seed_order(
        &pool,
        &est_a,
        OrderChannel::External,
        Fulfillment::Delivery,
        "external",
        OrderState::Placed,
        1_000,
        now,
    )
    .await;
    let ev = seed_event(
        &pool,
        &est_a,
        "OrderCreated",
        "order",
        &oid,
        json!({"order_id": oid, "channel": "external", "total_centavos": 1000, "item_count": 1, "catalog_version": 1}),
        None,
        now,
    )
    .await;
    queue_with_clock(&pool, &ev, now).await;
    set_status(&pool, &est_a, &owner_a.account.id, "suspended_security").await;
    run_due(&pool, &runner_ctx(&cat, true), || {
        now + Duration::seconds(1)
    })
    .await
    .unwrap();
    let reason: String = sqlx::query_scalar(
        "SELECT reason_code FROM connect_automation_runs WHERE order_id = ? LIMIT 1",
    )
    .bind(&oid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reason, "access_denied");

    end_grants(&pool, &est_a, -1).await;
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("{AUTOMATIONS}/{fid}/disable"),
            format!("_csrf={}", owner_a.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("{AUTOMATIONS}/{fid}/delete"),
            format!("_csrf={}", owner_a.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    // Staleness: event older than 10 min queues no run; pending run that turns > 10 min ends `stale`.
    let old_ev = seed_event(
        &pool,
        &est_b,
        "OrderCreated",
        "order",
        "ord-old",
        json!({"order_id": "ord-old", "channel": "external", "total_centavos": 1000, "item_count": 1, "catalog_version": 1}),
        None,
        now - Duration::minutes(11),
    )
    .await;
    insert_accept_rule(
        &pool,
        &est_b,
        &owner_b.account.id,
        5_000,
        now.timestamp_millis() - 3_600_000,
    )
    .await;
    queue_with_clock(&pool, &old_ev, now).await;
    let old_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connect_automation_runs WHERE event_id = ?")
            .bind(&old_ev.event_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(old_cnt, 0);

    let fresh_ev = seed_event(
        &pool,
        &est_b,
        "OrderCreated",
        "order",
        "ord-stale-run",
        json!({"order_id": "ord-stale-run", "channel": "external", "total_centavos": 1000, "item_count": 1, "catalog_version": 1}),
        None,
        now,
    )
    .await;
    queue_with_clock(&pool, &fresh_ev, now).await;
    run_due(&pool, &runner_ctx(&cat, true), || {
        now + Duration::minutes(11)
    })
    .await
    .unwrap();
    let stale_reason: String =
        sqlx::query_scalar("SELECT reason_code FROM connect_automation_runs WHERE event_id = ?")
            .bind(&fresh_ev.event_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stale_reason, "stale");

    // One failing run (simulated DB error via trigger) does not stop the next run in the batch.
    let (dir2, pool2, _app2, cat2) = setup(true).await;
    let _keep = dir2;
    let (owner_c, est_c) = owner(&pool2, "auto-iso").await;
    grant_connect(&pool2, &est_c, &owner_c.account.id, 30).await;
    let t0 = Utc::now();
    insert_accept_rule(
        &pool2,
        &est_c,
        &owner_c.account.id,
        5_000,
        t0.timestamp_millis() - 5_000,
    )
    .await;
    let (bad_oid, _, _) = seed_order(
        &pool2,
        &est_c,
        OrderChannel::External,
        Fulfillment::Delivery,
        "external",
        OrderState::Placed,
        1_111,
        t0,
    )
    .await;
    let (good_oid, _, _) = seed_order(
        &pool2,
        &est_c,
        OrderChannel::External,
        Fulfillment::Delivery,
        "external",
        OrderState::Placed,
        1_000,
        t0,
    )
    .await;
    sqlx::query(
        "CREATE TRIGGER trg_fail_one BEFORE INSERT ON order_transitions
         WHEN EXISTS (SELECT 1 FROM orders WHERE id = NEW.order_id AND total_centavos = 1111)
         BEGIN SELECT RAISE(ABORT, 'simulated failure'); END",
    )
    .execute(&pool2)
    .await
    .unwrap();
    for (oid, amt) in [(&bad_oid, 1_111), (&good_oid, 1_000)] {
        let ev = seed_event(
            &pool2,
            &est_c,
            "OrderCreated",
            "order",
            oid,
            json!({"order_id": oid, "channel": "external", "total_centavos": amt, "item_count": 1, "catalog_version": 1}),
            None,
            t0,
        )
        .await;
        queue_with_clock(&pool2, &ev, t0 + Duration::seconds(1)).await;
    }
    let processed = run_due(&pool2, &runner_ctx(&cat2, true), || {
        t0 + Duration::seconds(2)
    })
    .await
    .unwrap();
    assert_eq!(processed, 1);
    let (bad_state, good_state): (String, String) = (
        sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
            .bind(&bad_oid)
            .fetch_one(&pool2)
            .await
            .unwrap(),
        sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
            .bind(&good_oid)
            .fetch_one(&pool2)
            .await
            .unwrap(),
    );
    assert_eq!(bad_state, "placed");
    assert_eq!(good_state, "accepted");
    let (bad_status, bad_attempts): (String, i64) =
        sqlx::query_as("SELECT status, attempts FROM connect_automation_runs WHERE order_id = ?")
            .bind(&bad_oid)
            .fetch_one(&pool2)
            .await
            .unwrap();
    assert_eq!(bad_status, "pending");
    assert_eq!(bad_attempts, 1);

    // Events before enabled_at_ms queue no run, and Delivery ended / Connect ended skip cleanly.
    let (dir3, pool3, _app3, cat3) = setup(true).await;
    let _keep3 = dir3;
    let (owner_d, est_d) = owner(&pool3, "auto-ent").await;
    grant_connect(&pool3, &est_d, &owner_d.account.id, 30).await;
    grant_module(&pool3, &est_d, &owner_d.account.id, "delivery", 30).await;
    let t1 = Utc::now();
    insert_accept_rule(
        &pool3,
        &est_d,
        &owner_d.account.id,
        5_000,
        t1.timestamp_millis() + 10_000,
    )
    .await;
    let before_ev = seed_event(
        &pool3,
        &est_d,
        "OrderCreated",
        "order",
        "ord-before",
        json!({"order_id": "ord-before", "channel": "delivery", "total_centavos": 1000, "item_count": 1, "catalog_version": 1}),
        None,
        t1,
    )
    .await;
    queue_with_clock(&pool3, &before_ev, t1 + Duration::seconds(1)).await;
    let before_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connect_automation_runs WHERE event_id = ?")
            .bind(&before_ev.event_id)
            .fetch_one(&pool3)
            .await
            .unwrap();
    assert_eq!(before_cnt, 0);

    // Now Delivery ends between queue and run -> skipped with access_denied.
    sqlx::query("UPDATE connect_automations SET enabled_at_ms = ? WHERE establishment_id = ?")
        .bind(t1.timestamp_millis() - 5_000)
        .bind(&est_d)
        .execute(&pool3)
        .await
        .unwrap();
    let (del_end_oid, _, _) = seed_order(
        &pool3,
        &est_d,
        OrderChannel::Delivery,
        Fulfillment::Delivery,
        "storefront",
        OrderState::Placed,
        1_000,
        t1,
    )
    .await;
    let del_end_ev = seed_event(
        &pool3,
        &est_d,
        "OrderCreated",
        "order",
        &del_end_oid,
        json!({"order_id": del_end_oid, "channel": "delivery", "total_centavos": 1000, "item_count": 1, "catalog_version": 1}),
        None,
        t1,
    )
    .await;
    queue_with_clock(&pool3, &del_end_ev, t1 + Duration::seconds(1)).await;
    sqlx::query("UPDATE entitlement_grants SET ends_on = date('now', '-1 day') WHERE establishment_id = ? AND offer_code = 'delivery'")
        .bind(&est_d)
        .execute(&pool3)
        .await
        .unwrap();
    run_due(&pool3, &runner_ctx(&cat3, true), || {
        t1 + Duration::seconds(2)
    })
    .await
    .unwrap();
    let del_end_reason: String =
        sqlx::query_scalar("SELECT reason_code FROM connect_automation_runs WHERE event_id = ?")
            .bind(&del_end_ev.event_id)
            .fetch_one(&pool3)
            .await
            .unwrap();
    assert_eq!(del_end_reason, "access_denied");
}
