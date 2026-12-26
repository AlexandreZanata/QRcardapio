use axum::http::{Method, StatusCode};
use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

use qrcardapio::application::commerce::worker;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;

use super::fixtures::*;
use super::support::*;
use super::{api_json, grant_offer, seed_menu, setup};

#[tokio::test]
async fn external_orders_integrate_with_kitchen_analytics_loyalty_and_skip_fleet() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_a, est_a) = owner(&pool, "ext-int").await;
    for offer in ["connect", "kitchen", "fleet", "loyalty", "analytics"] {
        grant_offer(&pool, &est_a, &owner_a.account.id, offer).await;
    }
    let (_, prod_a, _) = seed_menu(&pool, &est_a).await;
    sqlx::query(
        "INSERT INTO kitchen_stations (id, establishment_id, name, is_default, is_active, position, created_at, updated_at)
         VALUES (?, ?, 'Cozinha', 1, 1, 0, datetime('now'), datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();
    let (_ca, tok_a) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "Int",
        &["orders.write"],
    )
    .await;

    let created = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "int-1",
        &json!({
            "external_reference": "INT-1",
            "fulfillment": "delivery",
            "lines": [{ "product_id": prod_a, "quantity": 1, "note": "LINE-NOTE-SECRET" }],
            "payment": { "method": "pix_on_delivery" },
            "label": "LBL-SECRET",
            "note": "ORD-NOTE-SECRET",
            "expected_total_centavos": 4500,
        }),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let order_id = body_json(created).await["id"].as_str().unwrap().to_owned();

    assert_eq!(
        api_json(
            &app,
            Method::POST,
            &format!("/api/v1/orders/{order_id}/transitions"),
            &tok_a,
            "int-acc",
            &json!({ "to": "accepted", "expected_version": 1 }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let consumers = worker::consumers(Enforcement::NotEnforced);
    dispatch_batch(&pool, &consumers, Utc::now()).await.unwrap();

    let tickets: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM kitchen_tickets WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(&est_a)
    .bind(&order_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tickets, 1);

    assert_eq!(
        api_json(
            &app,
            Method::POST,
            &format!("/api/v1/orders/{order_id}/transitions"),
            &tok_a,
            "int-rdy",
            &json!({ "to": "ready", "expected_version": 2 }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    dispatch_batch(&pool, &consumers, Utc::now()).await.unwrap();
    let deliveries: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM fleet_deliveries WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(&est_a)
    .bind(&order_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(deliveries, 0);

    // Complete order and dispatch so loyalty consumer runs (must create no ledger entry).
    assert_eq!(
        api_json(
            &app,
            Method::POST,
            &format!("/api/v1/orders/{order_id}/transitions"),
            &tok_a,
            "int-done",
            &json!({ "to": "completed", "expected_version": 3 }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    while dispatch_batch(&pool, &consumers, Utc::now()).await.unwrap() != 0 {}

    let loyalty_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM loyalty_ledger_entries WHERE establishment_id = ?",
    )
    .bind(&est_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(loyalty_rows, 0);

    let analytics_orders: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(orders_created), 0) FROM analytics_channel_aggregates
         WHERE establishment_id = ? AND channel = 'external'",
    )
    .bind(&est_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(analytics_orders, 1);

    let wid = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO connect_webhook_endpoints (
            id, establishment_id, label, url, event_types_json, secret_version,
            enabled, consecutive_failures, created_at, updated_at
         ) VALUES (?, ?, 'ERP', 'https://hooks.example.test/ev', '[\"OrderCreated\",\"OrderAccepted\"]', 1, 1, 0, datetime('now'), datetime('now'))",
    )
    .bind(&wid)
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();
    let ev: qrcardapio::infrastructure::database::queries::domain_events::StoredEvent =
        sqlx::query_as("SELECT * FROM domain_events WHERE establishment_id = ? AND event_type = 'OrderCreated' LIMIT 1")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut tx = pool.begin().await.unwrap();
    qrcardapio::application::connect::consumers::enqueue_event_with_catalog(
        &mut tx, &ev, &cat, ENFORCED,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let envelope: String = sqlx::query_scalar(
        "SELECT envelope_json FROM connect_webhook_deliveries WHERE establishment_id = ? LIMIT 1",
    )
    .bind(&est_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    for secret in ["INT-1", "LBL-SECRET", "ORD-NOTE-SECRET", "LINE-NOTE-SECRET"] {
        assert!(!envelope.contains(secret), "webhook leaked {secret}");
    }
}
