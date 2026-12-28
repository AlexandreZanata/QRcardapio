//! QR Analytics Stage 4: `analytics.operations` consumer, timings report, closed POS cash
//! sessions, direct owner-only CSV download, access denials, tenancy and rebuild behavior.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::http::{StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tempfile::TempDir;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::analytics::jobs;
use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;

struct Suite {
    _dir: TempDir,
    pool: SqlitePool,
    app: Router,
    owner: AuthSuccess,
    est: String,
}

fn with_lifecycle(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for module in &mut cat.modules {
        if module.code == "analytics" {
            module.lifecycle = lifecycle;
        }
    }
    cat
}

async fn setup(slug: &str, lifecycle: Lifecycle) -> Suite {
    let dir = TempDir::new().unwrap();
    let cfg = support::config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let state = AppState::new(cfg, pool.clone()).with_commercial_catalog(with_lifecycle(lifecycle));
    let app = build_router(state);
    let (owner, est) = support::owner(&pool, slug).await;
    grant(&pool, &est, "analytics", &owner.account.id).await;
    Suite {
        _dir: dir,
        pool,
        app,
        owner,
        est,
    }
}

async fn grant(pool: &SqlitePool, est: &str, offer: &str, by: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind, starts_on, ends_on, reason,
            granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview', date('now', '-1 day'),
                   date('now', '+30 day'), 'analytics ops test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est)
    .bind(offer)
    .bind(by)
    .execute(pool)
    .await
    .unwrap();
}

async fn set_timezone(pool: &SqlitePool, est: &str, tz: &str) {
    sqlx::query(
        "INSERT INTO commercial_settings (establishment_id, time_zone)
         VALUES (?, ?)
         ON CONFLICT (establishment_id) DO UPDATE SET time_zone = excluded.time_zone",
    )
    .bind(est)
    .bind(tz)
    .execute(pool)
    .await
    .unwrap();
}

async fn emit_event(
    pool: &SqlitePool,
    est: &str,
    event_type: &str,
    aggregate_type: &str,
    aggregate_id: &str,
    occurred_at: &str,
    payload: Value,
) -> String {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO domain_events (
            event_id, event_type, event_version, establishment_id, aggregate_type, aggregate_id,
            correlation_id, occurred_at, payload
         ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?1, ?6, ?7)",
    )
    .bind(&id)
    .bind(event_type)
    .bind(est)
    .bind(aggregate_type)
    .bind(aggregate_id)
    .bind(occurred_at)
    .bind(payload.to_string())
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn ensure_snapshot(pool: &SqlitePool, est: &str, at: &str) {
    sqlx::query(
        "INSERT OR IGNORE INTO catalog_snapshots (
            establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current
         ) VALUES (?, 'menu', 1, ?, '{}', ?, 1)",
    )
    .bind(est)
    .bind("0".repeat(64))
    .bind(at)
    .execute(pool)
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn insert_order(
    pool: &SqlitePool,
    est: &str,
    id: &str,
    channel: &str,
    fulfillment: &str,
    accepted_at: Option<&str>,
    preparing_at: Option<&str>,
    ready_at: Option<&str>,
    completed_at: Option<&str>,
    scheduled_for: Option<&str>,
) {
    let at = accepted_at.or(ready_at).unwrap_or("2026-12-26T12:00:00Z");
    ensure_snapshot(pool, est, at).await;
    sqlx::query(
        "INSERT INTO orders (
            id, establishment_id, public_id, order_number, business_date, channel, fulfillment,
            catalog_channel, catalog_version, items_subtotal_centavos, discount_centavos,
            delivery_fee_centavos, total_centavos, placed_at, acceptance_deadline_at,
            accepted_at, preparing_at, ready_at, completed_at, updated_at
         ) SELECT ?1, ?2, ?3, COUNT(*) + 1, '2026-12-26', ?4, ?5, 'menu', 1, 5000, 0, 0,
                  5000, ?6, ?6, ?7, ?8, ?9, ?10, ?6 FROM orders",
    )
    .bind(id)
    .bind(est)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(channel)
    .bind(fulfillment)
    .bind(at)
    .bind(accepted_at)
    .bind(preparing_at)
    .bind(ready_at)
    .bind(completed_at)
    .execute(pool)
    .await
    .unwrap();
    if let Some(sf) = scheduled_for {
        sqlx::query(
            "INSERT INTO scheduled_orders (order_id, establishment_id, scheduled_for)
             VALUES (?, ?, ?)",
        )
        .bind(id)
        .bind(est)
        .bind(sf)
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn insert_station_and_ticket(
    pool: &SqlitePool,
    est: &str,
    station_id: &str,
    station_name: &str,
    ticket_id: &str,
    started_at: Option<&str>,
    ready_at: Option<&str>,
) {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR IGNORE INTO kitchen_stations (
            id, establishment_id, name, is_default, delay_warn_minutes, delay_critical_minutes,
            is_active, position, revision, created_at, updated_at
         ) VALUES (?, ?, ?, 0, 15, 30, 1, 0, 1, ?, ?)",
    )
    .bind(station_id)
    .bind(est)
    .bind(station_name)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO kitchen_tickets (
            id, establishment_id, station_id, source, status, started_at, ready_at,
            created_at, updated_at
         ) VALUES (?, ?, ?, 'manual', 'ready', ?, ?, ?, ?)",
    )
    .bind(ticket_id)
    .bind(est)
    .bind(station_id)
    .bind(started_at)
    .bind(ready_at)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_courier_and_delivery(
    pool: &SqlitePool,
    est: &str,
    courier_id: &str,
    courier_name: &str,
    delivery_id: &str,
    picked_up_at: Option<&str>,
    delivered_at: Option<&str>,
) {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR IGNORE INTO fleet_couriers (
            id, establishment_id, display_name, is_active, created_at, updated_at
         ) VALUES (?, ?, ?, 1, ?, ?)",
    )
    .bind(courier_id)
    .bind(est)
    .bind(courier_name)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fleet_deliveries (
            id, establishment_id, source, dropoff_address, courier_id, state,
            picked_up_at, delivered_at, created_at, updated_at
         ) VALUES (?, ?, 'manual', 'Rua Teste 1', ?, 'delivered', ?, ?, ?, ?)",
    )
    .bind(delivery_id)
    .bind(est)
    .bind(if courier_id.is_empty() {
        None
    } else {
        Some(courier_id)
    })
    .bind(picked_up_at)
    .bind(delivered_at)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn insert_closed_cash_session(
    pool: &SqlitePool,
    est: &str,
    account_id: &str,
    register_id: &str,
    register_name: &str,
    session_id: &str,
    business_date: &str,
    opened_at: &str,
    closed_at: &str,
    diff_cash: i64,
    diff_pix: i64,
) {
    let op_id = format!("op-{est}");
    sqlx::query(
        "INSERT OR IGNORE INTO pos_operators (
            id, establishment_id, account_id, display_code, is_active, created_at, updated_at
         ) VALUES (?, ?, ?, 'OP1', 1, ?, ?)",
    )
    .bind(&op_id)
    .bind(est)
    .bind(account_id)
    .bind(opened_at)
    .bind(closed_at)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO pos_cash_registers (
            id, establishment_id, name, is_active, created_at, updated_at
         ) VALUES (?, ?, ?, 1, ?, ?)",
    )
    .bind(register_id)
    .bind(est)
    .bind(register_name)
    .bind(opened_at)
    .bind(closed_at)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pos_cash_sessions (
            id, establishment_id, cash_register_id, opened_by_operator_id, closed_by_operator_id,
            state, version, business_date, opening_float_centavos,
            expected_cash_centavos, counted_cash_centavos, difference_cash_centavos,
            expected_pix_centavos, counted_pix_centavos, difference_pix_centavos,
            expected_card_centavos, counted_card_centavos, difference_card_centavos,
            opened_at, closed_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 'closed', 3, ?, 10000,
                   20000, ? , ?, 5000, ?, ?, 3000, 3000, 0, ?, ?, ?)",
    )
    .bind(session_id)
    .bind(est)
    .bind(register_id)
    .bind(&op_id)
    .bind(&op_id)
    .bind(business_date)
    .bind(20_000 + diff_cash)
    .bind(diff_cash)
    .bind(5_000 + diff_pix)
    .bind(diff_pix)
    .bind(opened_at)
    .bind(closed_at)
    .bind(closed_at)
    .execute(pool)
    .await
    .unwrap();
}

async fn dispatch_analytics(pool: &SqlitePool, later: Duration) {
    let selected: Vec<_> = CONSUMERS
        .iter()
        .copied()
        .filter(|c| c.name == "analytics" || c.name == "analytics.operations")
        .collect();
    assert_eq!(selected.len(), 2);
    while dispatch_batch(pool, &selected, Utc::now() + later)
        .await
        .unwrap()
        > 0
    {}
}

async fn body_str(res: axum::response::Response) -> String {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn consumes_timings_and_cash_sessions_with_tz_idempotency_and_rebuild() {
    let s = setup("analytics-ops-main", Lifecycle::InternalPreview).await;
    set_timezone(&s.pool, &s.est, "America/Sao_Paulo").await;
    let (other_owner, other_est) = support::owner(&s.pool, "analytics-ops-other").await;
    let _ = other_owner;

    // Midnight boundary: 2026-12-26T02:30:00Z is 2026-12-25 23:30 in America/Sao_Paulo.
    let today_utc: DateTime<Utc> = "2026-12-26T02:30:00Z".parse().unwrap();
    let start_18m = (today_utc - Duration::minutes(18)).to_rfc3339();
    let end_iso = today_utc.to_rfc3339();
    let local_day = "2026-12-25";

    // Formula-like station name to test CSV neutralization later.
    insert_station_and_ticket(
        &s.pool,
        &s.est,
        "st-grill",
        "=SUM(1)",
        "tk-1",
        Some(&start_18m),
        Some(&end_iso),
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "KitchenTicketReady",
        "kitchen_ticket",
        "tk-1",
        &end_iso,
        json!({ "ticket_id": "tk-1", "order_id": null }),
    )
    .await;

    // Discarded negative & outlier (> 12h) tickets.
    insert_station_and_ticket(
        &s.pool,
        &s.est,
        "st-grill",
        "=SUM(1)",
        "tk-neg",
        Some(&end_iso),
        Some(&start_18m),
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "KitchenTicketReady",
        "kitchen_ticket",
        "tk-neg",
        &end_iso,
        json!({ "ticket_id": "tk-neg", "order_id": null }),
    )
    .await;
    let too_old = (today_utc - Duration::hours(13)).to_rfc3339();
    insert_station_and_ticket(
        &s.pool,
        &s.est,
        "st-grill",
        "=SUM(1)",
        "tk-old",
        Some(&too_old),
        Some(&end_iso),
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "KitchenTicketReady",
        "kitchen_ticket",
        "tk-old",
        &end_iso,
        json!({ "ticket_id": "tk-old", "order_id": null }),
    )
    .await;

    // Orders:
    // 1) Normal delivery order: 65m prep (1 h 05) and 20m delivery.
    let ord_prep_start = (today_utc - Duration::minutes(85)).to_rfc3339();
    let ord_ready = (today_utc - Duration::minutes(20)).to_rfc3339();
    insert_order(
        &s.pool,
        &s.est,
        "o-deliv",
        "delivery",
        "delivery",
        Some(&ord_prep_start),
        None,
        Some(&ord_ready),
        Some(&end_iso),
        None,
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "OrderReady",
        "order",
        "o-deliv",
        &ord_ready,
        json!({ "order_id": "o-deliv", "fulfillment": "delivery" }),
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "OrderCompleted",
        "order",
        "o-deliv",
        &end_iso,
        json!({ "order_id": "o-deliv", "completed_at": end_iso }),
    )
    .await;

    // 2) Counter order without preparing_at: MUST be skipped for order_prep.
    insert_order(
        &s.pool,
        &s.est,
        "o-counter",
        "counter",
        "in_venue",
        Some(&end_iso),
        None,
        Some(&end_iso),
        Some(&end_iso),
        None,
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "OrderReady",
        "order",
        "o-counter",
        &end_iso,
        json!({ "order_id": "o-counter", "fulfillment": "in_venue" }),
    )
    .await;

    // 2b) Counter order prepared by the kitchen (preparing_at set): MUST count (12 min).
    let counter_prep_start = (today_utc - Duration::minutes(12)).to_rfc3339();
    insert_order(
        &s.pool,
        &s.est,
        "o-counter-kitchen",
        "counter",
        "in_venue",
        Some(&too_old),
        Some(&counter_prep_start),
        Some(&end_iso),
        Some(&end_iso),
        None,
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "OrderReady",
        "order",
        "o-counter-kitchen",
        &end_iso,
        json!({ "order_id": "o-counter-kitchen", "fulfillment": "in_venue" }),
    )
    .await;

    // 3) Scheduled order without preparing_at: MUST be skipped for order_prep.
    insert_order(
        &s.pool,
        &s.est,
        "o-sched",
        "delivery",
        "delivery",
        Some(&too_old),
        None,
        Some(&end_iso),
        None,
        Some("2026-12-26T02:30:00Z"),
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "OrderReady",
        "order",
        "o-sched",
        &end_iso,
        json!({ "order_id": "o-sched", "fulfillment": "delivery" }),
    )
    .await;

    // Courier trip (25m) + another tenant's delivery (must never leak).
    let pickup = (today_utc - Duration::minutes(25)).to_rfc3339();
    insert_courier_and_delivery(
        &s.pool,
        &s.est,
        "cr-ana",
        "Ana Motoboy",
        "dl-1",
        Some(&pickup),
        Some(&end_iso),
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "DeliveryCompleted",
        "delivery",
        "dl-1",
        &end_iso,
        json!({ "delivery_id": "dl-1", "order_id": null, "completed_at": end_iso }),
    )
    .await;
    insert_courier_and_delivery(
        &s.pool,
        &other_est,
        "cr-other",
        "Secret Courier",
        "dl-b",
        Some(&pickup),
        Some(&end_iso),
    )
    .await;
    emit_event(
        &s.pool,
        &other_est,
        "DeliveryCompleted",
        "delivery",
        "dl-b",
        &end_iso,
        json!({ "delivery_id": "dl-b", "order_id": null, "completed_at": end_iso }),
    )
    .await;

    // Missing ticket returns retryable failure (not guessed).
    emit_event(
        &s.pool,
        &s.est,
        "KitchenTicketReady",
        "kitchen_ticket",
        "tk-missing",
        &end_iso,
        json!({ "ticket_id": "tk-missing", "order_id": null }),
    )
    .await;

    // Closed cash session + goal + menu view + imported row to verify rebuild preserves the last three.
    insert_closed_cash_session(
        &s.pool,
        &s.est,
        &s.owner.account.id,
        "reg-1",
        "Caixa Principal",
        "cs-1",
        local_day,
        "2026-12-25T15:00:00Z",
        "2026-12-26T02:30:00Z",
        -500,
        200,
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "CashRegisterClosed",
        "cash_session",
        "cs-1",
        &end_iso,
        json!({ "cash_session_id": "cs-1", "expected_centavos": 20000, "counted_centavos": 19500 }),
    )
    .await;
    sqlx::query(
        "INSERT INTO analytics_goals (establishment_id, month, metric, target, updated_by, updated_at)
         VALUES (?, '2026-12', 'orders', 100, ?, datetime('now'))",
    )
    .bind(&s.est)
    .bind(&s.owner.account.id)
    .execute(&s.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_menu_views (establishment_id, local_date, hour, views)
         VALUES (?, ?, 12, 42)",
    )
    .bind(&s.est)
    .bind(local_day)
    .execute(&s.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (establishment_id, local_date, source, orders_created)
         VALUES (?, ?, 'import', 7)",
    )
    .bind(&s.est)
    .bind(local_day)
    .execute(&s.pool)
    .await
    .unwrap();

    dispatch_analytics(&s.pool, Duration::zero()).await;

    // Missing ticket recorded as retryable failure.
    let failures: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM event_consumer_failures WHERE consumer = 'analytics.operations'",
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(failures, 1);

    // Verify local_date bucketing used America/Sao_Paulo (2026-12-25, hour 23), counted
    // kitchen-prepared counter order (o-counter-kitchen), and skipped o-counter/scheduled/negative/outlier.
    let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT local_date, kind, hour, samples FROM analytics_duration_aggregates
         WHERE establishment_id = ? ORDER BY kind",
    )
    .bind(&s.est)
    .fetch_all(&s.pool)
    .await
    .unwrap();
    let expected_rows = vec![
        (local_day.into(), "courier_trip".into(), 23, 1),
        (local_day.into(), "order_delivery".into(), 23, 1),
        (local_day.into(), "order_prep".into(), 23, 2),
        (local_day.into(), "ticket_prep".into(), 23, 1),
    ];
    assert_eq!(rows, expected_rows);

    // Receipt idempotency: rewind only the checkpoint to 0 while keeping receipts and re-dispatch.
    // (DELETE would ON DELETE CASCADE receipts.)
    sqlx::query("UPDATE event_consumer_checkpoints SET last_seq = 0 WHERE consumer = 'analytics.operations'")
        .execute(&s.pool)
        .await
        .unwrap();
    dispatch_analytics(&s.pool, Duration::zero()).await;
    let replayed_rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT local_date, kind, hour, samples FROM analytics_duration_aggregates
         WHERE establishment_id = ? ORDER BY kind",
    )
    .bind(&s.est)
    .fetch_all(&s.pool)
    .await
    .unwrap();
    assert_eq!(replayed_rows, expected_rows);
    let replayed_cash: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM analytics_cash_sessions WHERE establishment_id = ?",
    )
    .bind(&s.est)
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(replayed_cash, 1);

    // Page renders durations in minutes/hours (order_prep avg (65m+12m)/2 = 39m, slowest 1 h 05),
    // per-kind count labels, low data badge, station & courier, cash session diff (-3,00 total), no style= and no leak.
    let page_url = "/dashboard/analytics/operations?from=2026-12-25&to=2026-12-26";
    let res = support::get(&s.app, &s.owner, page_url).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let html = body_str(res).await;
    assert!(!html.contains("style=\""), "strict CSP violated");
    assert!(html.contains("18 min"));
    assert!(html.contains("39 min"));
    assert!(html.contains("1 h 05"));
    assert!(html.contains("20 min"));
    assert!(html.contains("25 min"));
    assert!(html.contains("data-i18n=\"analytics.ops.tickets_count\">Tickets</span>"));
    assert!(html.contains("data-i18n=\"analytics.ops.orders_count\">Pedidos</span>"));
    assert!(html.contains("data-i18n=\"analytics.ops.deliveries_count\">Entregas</span>"));
    assert!(html.contains("Poucos dados"));
    assert!(html.contains("Ana Motoboy"));
    assert!(!html.contains("Secret Courier"));
    assert!(html.contains("Caixa Principal"));
    assert!(html.contains("data-i18n=\"analytics.cash.sales_"));
    // The folded table names its three rows; the totals above also say "Diferença".
    for (key, label) in [
        ("expected", "Esperado"),
        ("counted", "Contado"),
        ("difference", "Diferença"),
    ] {
        let header = format!("<th scope=\"row\" data-i18n=\"analytics.cash.{key}\">{label}</th>");
        assert_eq!(html.matches(&header).count(), 1, "{header}");
    }
    assert!(html.contains("data-analytics-datetime"));
    assert!(html.contains("datetime=\"2026-12-25T23:30\""));
    assert!(html.contains("25/12/2026 23:30"));
    assert!(html.contains("-R$ 3,00"));
    // The one ticket was ready at 23h: eight columns ending there, not the whole day.
    assert!(html.contains("<th scope=\"col\">16h</th>"));
    assert!(html.contains("<th scope=\"col\">23h</th>"));
    assert!(!html.contains("<th scope=\"col\">15h</th>"));
    // Each bar is its own share of the whole: two orders in two bands are half a track each.
    assert!(html.contains("max=\"10000\" value=\"5000\""));
    assert!(html.contains("max=\"10000\" value=\"10000\""));
    // A closed drawer is a card: the difference is signed, the full count is folded away.
    assert!(html.contains("class=\"analytics-cash-card\""));
    assert!(html.contains(
        "<span class=\"analytics-amount analytics-diff-bad\">\
         <span data-price-centavos=\"-300\">-R$ 3,00</span></span>"
    ));
    assert!(html.contains("data-i18n=\"analytics.cash.details\""));

    // Owner-only CSV download neutralizes formulas. Manager is forbidden.
    let csv_url = "/dashboard/analytics/operations.csv?from=2026-12-25&to=2026-12-26";
    let csv_res = support::get(&s.app, &s.owner, csv_url).await;
    assert_eq!(csv_res.status(), StatusCode::OK);
    assert_eq!(csv_res.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        csv_res.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("attachment;")
    );
    let csv = body_str(csv_res).await;
    assert!(csv.contains("\"'=SUM(1)\""), "formula must be neutralized");

    let manager = support::manager(&s.pool, &s.est, "ops-mgr@example.test").await;
    assert_eq!(
        support::get(&s.app, &manager, page_url).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        support::get(&s.app, &manager, csv_url).await.status(),
        StatusCode::FORBIDDEN
    );

    // Rebuild clears live aggregates, duration aggregates and cash sessions, preserves goals/views/imports.
    jobs::rebuild(&s.pool).await.unwrap();
    let count_dur: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM analytics_duration_aggregates")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    let count_cash: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM analytics_cash_sessions")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    let count_goals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM analytics_goals")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    let count_views: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM analytics_menu_views")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    let count_import: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM analytics_daily_aggregates WHERE source = 'import'",
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!((count_dur, count_cash), (0, 0));
    assert_eq!((count_goals, count_views, count_import), (1, 1, 1));

    // Replaying rebuilds identical rows.
    dispatch_analytics(&s.pool, Duration::zero()).await;
    let restored_dur: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM analytics_duration_aggregates WHERE establishment_id = ?",
    )
    .bind(&s.est)
    .fetch_one(&s.pool)
    .await
    .unwrap();
    let restored_cash: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM analytics_cash_sessions WHERE establishment_id = ?",
    )
    .bind(&s.est)
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!((restored_dur, restored_cash), (4, 1));
}

#[tokio::test]
async fn cash_section_hidden_without_sessions_and_denials_separated() {
    let s = setup("analytics-ops-empty", Lifecycle::InternalPreview).await;
    let html =
        body_str(support::get(&s.app, &s.owner, "/dashboard/analytics/operations").await).await;
    assert!(!html.contains("id=\"analytics-cash\""));
    assert!(html.contains("telas da cozinha"));
    assert!(html.contains("em preparo e prontos"));
    assert!(html.contains("prontos e concluídos"));
    assert!(html.contains("seus entregadores"));
    assert!(!html.contains("QR Cozinha"));
    assert!(!html.contains("QR Frota"));

    let bad = support::get(
        &s.app,
        &s.owner,
        "/dashboard/analytics/operations?from=2026-12-10&to=2026-12-01",
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let (stranger, _) = support::owner(&s.pool, "ops-stranger").await;
    assert_eq!(
        support::get(&s.app, &stranger, "/dashboard/analytics/operations")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let dev = setup("analytics-ops-dev", Lifecycle::Development).await;
    assert_eq!(
        support::get(&dev.app, &dev.owner, "/dashboard/analytics/operations")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn cash_difference_totals_include_sessions_beyond_display_limit() {
    let s = setup("analytics-ops-many-cash", Lifecycle::InternalPreview).await;
    let base: chrono::NaiveDate = "2026-05-01".parse().unwrap();
    // 201 sessions: only the oldest one (idx 0) carries differences.
    for i in 0..201_i64 {
        let day = base + Duration::days(i);
        let opened = format!("{day}T12:00:00Z");
        let closed = format!("{day}T20:00:00Z");
        let (diff_cash, diff_pix) = if i == 0 { (-15_000, 4_321) } else { (0, 0) };
        let session_id = format!("cs-many-{i:03}");
        insert_closed_cash_session(
            &s.pool,
            &s.est,
            &s.owner.account.id,
            "reg-many",
            "Caixa Geral",
            &session_id,
            &day.to_string(),
            &opened,
            &closed,
            diff_cash,
            diff_pix,
        )
        .await;
        sqlx::query(
            "INSERT INTO analytics_cash_sessions (
                establishment_id, cash_session_id, business_date, cash_register_id,
                opened_at, closed_at,
                expected_cash_centavos, counted_cash_centavos, difference_cash_centavos,
                expected_pix_centavos, counted_pix_centavos, difference_pix_centavos,
                expected_card_centavos, counted_card_centavos, difference_card_centavos,
                sales_count, gross_sales_centavos, discount_total_centavos, refunds_total_centavos
             ) VALUES (?, ?, ?, 'reg-many', ?, ?, 20000, ?, ?, 5000, ?, ?, 3000, 3000, 0, 1, 28000, 0, 0)",
        )
        .bind(&s.est)
        .bind(&session_id)
        .bind(day)
        .bind(&opened)
        .bind(&closed)
        .bind(20_000 + diff_cash)
        .bind(diff_cash)
        .bind(5_000 + diff_pix)
        .bind(diff_pix)
        .execute(&s.pool)
        .await
        .unwrap();
    }

    let end = base + Duration::days(200);
    let url = format!("/dashboard/analytics/operations?from={base}&to={end}");
    let html = body_str(support::get(&s.app, &s.owner, &url).await).await;
    assert!(html.contains("Mostrando os 200 caixas mais recentes"));
    assert!(!html.contains("/dashboard/pos/sessions/cs-many-000/report"));
    assert!(html.contains("-R$ 150,00"));
    // Amounts that no listed card shows: the Pix difference and the total of the oldest drawer.
    assert!(html.contains("R$ 43,21"));
    assert!(html.contains("-R$ 106,79"));
}

#[tokio::test]
async fn cash_session_uses_establishment_local_opening_date() {
    let s = setup("analytics-ops-rio-branco", Lifecycle::InternalPreview).await;
    set_timezone(&s.pool, &s.est, "America/Rio_Branco").await;

    // 2026-12-27T03:30:00Z is 2026-12-26 22:30 in America/Rio_Branco (UTC-5),
    // but 2026-12-27 00:30 in America/Sao_Paulo (UTC-3).
    insert_closed_cash_session(
        &s.pool,
        &s.est,
        &s.owner.account.id,
        "reg-rb",
        "Caixa Acre",
        "cs-rb-1",
        "2026-12-27", // São Paulo business_date stored by POS
        "2026-12-27T03:30:00Z",
        "2026-12-27T04:40:00Z",
        0,
        0,
    )
    .await;
    emit_event(
        &s.pool,
        &s.est,
        "CashRegisterClosed",
        "cash_session",
        "cs-rb-1",
        "2026-12-27T04:40:00Z",
        json!({ "cash_session_id": "cs-rb-1", "expected_centavos": 20000, "counted_centavos": 20000 }),
    )
    .await;
    dispatch_analytics(&s.pool, Duration::zero()).await;

    let stored_date: String = sqlx::query_scalar(
        "SELECT business_date FROM analytics_cash_sessions
         WHERE establishment_id = ? AND cash_session_id = 'cs-rb-1'",
    )
    .bind(&s.est)
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(stored_date, "2026-12-26");

    let on_26 = body_str(
        support::get(
            &s.app,
            &s.owner,
            "/dashboard/analytics/operations?from=2026-12-26&to=2026-12-26",
        )
        .await,
    )
    .await;
    assert!(on_26.contains("Caixa Acre"));
    assert!(on_26.contains("26/12/2026 22:30"));
    assert!(on_26.contains("datetime=\"2026-12-26T22:30\""));

    let on_27 = body_str(
        support::get(
            &s.app,
            &s.owner,
            "/dashboard/analytics/operations?from=2026-12-27&to=2026-12-27",
        )
        .await,
    )
    .await;
    assert!(!on_27.contains("id=\"analytics-cash\""));
}
