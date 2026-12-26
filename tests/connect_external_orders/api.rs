use std::path::PathBuf;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use qrcardapio::application::commerce::order_expiry;

use super::fixtures::*;
use super::support::*;
use super::{api_json, seed_menu, setup};

fn assert_matches_order_cancelled_schema(payload: &Value) {
    let raw = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("contracts/events/schemas/OrderCancelled.v1.json"),
    )
    .unwrap();
    let schema: Value = serde_json::from_str(&raw).unwrap();
    let props = schema["properties"].as_object().unwrap();
    let obj = payload.as_object().unwrap();
    for required in schema["required"].as_array().unwrap() {
        assert!(obj.contains_key(required.as_str().unwrap()));
    }
    for (key, value) in obj {
        let prop = props
            .get(key)
            .unwrap_or_else(|| panic!("unexpected payload field {key}"));
        if let Some(allowed) = prop.get("enum").and_then(Value::as_array) {
            assert!(
                allowed.contains(value),
                "OrderCancelled.{key} = {value} not in schema enum {allowed:?}"
            );
        }
    }
}

#[tokio::test]
async fn external_order_pricing_reprice_duplicate_ref_no_pii_and_idempotency() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_a, est_a) = owner(&pool, "ext-a").await;
    let (owner_b, est_b) = owner(&pool, "ext-b").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_connect(&pool, &est_b, &owner_b.account.id, 30).await;
    let (_, prod_a, opt_a) = seed_menu(&pool, &est_a).await;
    let (_, prod_b, _) = seed_menu(&pool, &est_b).await;
    let (_ca, tok_a) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "MktA",
        &["orders.read", "orders.write"],
    )
    .await;
    let (_cb, tok_b) = issue_token(
        &pool,
        &cat,
        &est_b,
        &owner_b.account.id,
        "MktB",
        &["orders.read", "orders.write"],
    )
    .await;

    let pii = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "pii-1",
        &json!({
            "external_reference": "MKT-001",
            "fulfillment": "delivery",
            "lines": [{ "product_id": prod_a, "quantity": 1 }],
            "payment": { "method": "pix_on_delivery" },
            "expected_total_centavos": 4500,
            "customer_name": "Ana",
        }),
    )
    .await;
    assert_eq!(pii.status(), StatusCode::BAD_REQUEST);

    // Nested JSON arrays must be refused with 400.
    for (key, bad_body) in [
        (
            "arr-pay",
            json!({
                "external_reference": "ARR-1",
                "fulfillment": "pickup",
                "lines": [{ "product_id": prod_a, "quantity": 1 }],
                "payment": ["pix_on_delivery"],
                "expected_total_centavos": 4500,
            }),
        ),
        (
            "arr-line",
            json!({
                "external_reference": "ARR-2",
                "fulfillment": "pickup",
                "lines": [[prod_a, null, 1, []]],
                "payment": { "method": "pix_on_delivery" },
                "expected_total_centavos": 4500,
            }),
        ),
        (
            "arr-opt",
            json!({
                "external_reference": "ARR-3",
                "fulfillment": "pickup",
                "lines": [{ "product_id": prod_a, "quantity": 1, "options": [[opt_a, 1]] }],
                "payment": { "method": "pix_on_delivery" },
                "expected_total_centavos": 4500,
            }),
        ),
        (
            "note-null",
            json!({
                "external_reference": "NOTE-NULL",
                "fulfillment": "pickup",
                "lines": [{ "product_id": prod_a, "quantity": 1, "note": null }],
                "payment": { "method": "pix_on_delivery" },
                "expected_total_centavos": 4500,
            }),
        ),
    ] {
        let res = api_json(&app, Method::POST, "/api/v1/orders", &tok_a, key, &bad_body).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{key}");
        assert_eq!(body_json(res).await["code"], "connect.error.invalid_json");
    }

    // Invalid line note (>140 chars or control character) returns 422.
    for (key, bad_note) in [("ln-long", "x".repeat(141)), ("ln-ctrl", "a\nb".to_owned())] {
        let res = api_json(
            &app,
            Method::POST,
            "/api/v1/orders",
            &tok_a,
            key,
            &json!({
                "external_reference": "BAD-LINE-NOTE",
                "fulfillment": "pickup",
                "lines": [{ "product_id": prod_a, "quantity": 1, "note": bad_note }],
                "payment": { "method": "pix_on_delivery" },
                "expected_total_centavos": 4500,
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{key}");
    }

    let repriced = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "rep-1",
        &json!({
            "external_reference": "MKT-001",
            "fulfillment": "delivery",
            "lines": [{
                "product_id": prod_a,
                "quantity": 1,
                "options": [{ "option_id": opt_a, "quantity": 1 }],
            }],
            "payment": { "method": "pix_on_delivery" },
            "expected_total_centavos": 1000,
        }),
    )
    .await;
    assert_eq!(repriced.status(), StatusCode::CONFLICT);
    let rep_json = body_json(repriced).await;
    assert_eq!(rep_json["code"], "commerce.checkout_repriced");
    assert_eq!(rep_json["total_centavos"], 5300);

    let ord_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM orders WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ord_count, 0);

    let rep_again = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "rep-1",
        &json!({
            "external_reference": "MKT-001",
            "fulfillment": "delivery",
            "lines": [{
                "product_id": prod_a,
                "quantity": 1,
                "options": [{ "option_id": opt_a, "quantity": 1 }],
            }],
            "payment": { "method": "pix_on_delivery" },
            "expected_total_centavos": 1000,
        }),
    )
    .await;
    assert_eq!(rep_again.status(), StatusCode::CONFLICT);
    assert_eq!(rep_again.headers()["idempotency-replayed"], "true");

    let valid_body = json!({
        "external_reference": "SECRET-EXT-REF-99",
        "fulfillment": "delivery",
        "lines": [{
            "product_id": prod_a,
            "quantity": 2,
            "options": [{ "option_id": opt_a, "quantity": 1 }],
            "note": "  Bem assada sem oregano  ",
        }],
        "payment": { "method": "cash", "change_for_centavos": 12000 },
        "label": "Mesa Balcao 4",
        "note": "Sem cebola",
        "expected_total_centavos": 10600,
    });
    let created = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "ok-1",
        &valid_body,
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_json = body_json(created).await;
    let order_id = created_json["id"].as_str().unwrap().to_owned();
    assert_eq!(created_json["channel"], "external");
    assert_eq!(created_json["total_centavos"], 10600);
    assert_eq!(created_json["payment"]["state"], "pending");

    let stored_line_note: String = sqlx::query_scalar(
        "SELECT n.note FROM delivery_order_item_notes n
         INNER JOIN order_items oi ON oi.establishment_id = n.establishment_id AND oi.id = n.order_item_id
         WHERE n.establishment_id = ? AND oi.order_id = ?",
    )
    .bind(&est_a)
    .bind(&order_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_line_note, "Bem assada sem oregano");

    let replay = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "ok-1",
        &valid_body,
    )
    .await;
    assert_eq!(replay.status(), StatusCode::CREATED);
    assert_eq!(replay.headers()["idempotency-replayed"], "true");
    assert_eq!(body_json(replay).await["id"], order_id);

    let dup = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "ok-2",
        &valid_body,
    )
    .await;
    assert_eq!(dup.status(), StatusCode::CONFLICT);
    let dup_json = body_json(dup).await;
    assert_eq!(
        dup_json["code"],
        "connect.error.duplicate_external_reference"
    );
    assert_eq!(dup_json["existing_order_id"], order_id);

    let ok_b = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_b,
        "b-1",
        &json!({
            "external_reference": "SECRET-EXT-REF-99",
            "fulfillment": "pickup",
            "lines": [{ "product_id": prod_b, "quantity": 1 }],
            "payment": { "method": "pix_on_delivery" },
            "expected_total_centavos": 4500,
        }),
    )
    .await;
    assert_eq!(ok_b.status(), StatusCode::CREATED);

    let event_payload: String = sqlx::query_scalar(
        "SELECT payload FROM domain_events WHERE establishment_id = ? AND event_type = 'OrderCreated'",
    )
    .bind(&est_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    for secret in [
        "SECRET-EXT-REF-99",
        "Mesa Balcao 4",
        "Sem cebola",
        "Bem assada sem oregano",
    ] {
        assert!(!event_payload.contains(secret), "event leaked {secret}");
    }

    let cross = api_json(
        &app,
        Method::POST,
        &format!("/api/v1/orders/{order_id}/transitions"),
        &tok_b,
        "x-tr-1",
        &json!({ "to": "accepted", "expected_version": 1 }),
    )
    .await;
    assert_eq!(cross.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn transitions_expiry_and_non_external_404() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_a, est_a) = owner(&pool, "ext-tr").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_, prod_a, _) = seed_menu(&pool, &est_a).await;
    let (_ca, tok_a) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "Tr",
        &["orders.write"],
    )
    .await;

    let c1 = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "tr-c1",
        &json!({
            "external_reference": "TR-1",
            "fulfillment": "pickup",
            "lines": [{ "product_id": prod_a, "quantity": 1 }],
            "payment": { "method": "card_on_delivery" },
            "expected_total_centavos": 4500,
        }),
    )
    .await;
    let o1 = body_json(c1).await["id"].as_str().unwrap().to_owned();

    sqlx::query(
        "INSERT INTO catalog_snapshots (establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current)
         VALUES (?, 'storefront', 1, hex(zeroblob(32)), '{}', datetime('now'), 1)",
    )
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();
    let deliv_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO orders (id, establishment_id, public_id, order_number, business_date, channel, fulfillment,
            state, catalog_channel, catalog_version, items_subtotal_centavos, discount_centavos,
            delivery_fee_centavos, total_centavos, placed_at, acceptance_deadline_at, updated_at)
         VALUES (?, ?, ?, 99, date('now'), 'delivery', 'delivery', 'placed', 'storefront', 1,
            4500, 0, 0, 4500, datetime('now'), datetime('now', '+15 minute'), datetime('now'))",
    )
    .bind(&deliv_id)
    .bind(&est_a)
    .bind(Uuid::now_v7().simple().to_string())
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        api_json(
            &app,
            Method::POST,
            &format!("/api/v1/orders/{deliv_id}/transitions"),
            &tok_a,
            "tr-nonext",
            &json!({ "to": "accepted", "expected_version": 1 }),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Integration actor still may not reject.
    assert_eq!(
        api_json(
            &app,
            Method::POST,
            &format!("/api/v1/orders/{o1}/transitions"),
            &tok_a,
            "tr-rej",
            &json!({ "to": "rejected", "expected_version": 1 }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Integration actor MAY cancel an external order that is still placed.
    let c_placed = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "tr-pc-create",
        &json!({
            "external_reference": "TR-PLACED-CANCEL",
            "fulfillment": "pickup",
            "lines": [{ "product_id": prod_a, "quantity": 1 }],
            "payment": { "method": "pix_on_delivery" },
            "expected_total_centavos": 4500,
        }),
    )
    .await;
    let o_placed = body_json(c_placed).await["id"].as_str().unwrap().to_owned();
    let placed_cancel = api_json(
        &app,
        Method::POST,
        &format!("/api/v1/orders/{o_placed}/transitions"),
        &tok_a,
        "tr-pc",
        &json!({ "to": "cancelled", "expected_version": 1, "reason_code": "consumer_request" }),
    )
    .await;
    assert_eq!(placed_cancel.status(), StatusCode::OK);
    assert_eq!(body_json(placed_cancel).await["state"], "cancelled");

    let placed_cancel_payload: String = sqlx::query_scalar(
        "SELECT payload FROM domain_events WHERE establishment_id = ? AND aggregate_id = ? AND event_type = 'OrderCancelled'",
    )
    .bind(&est_a)
    .bind(&o_placed)
    .fetch_one(&pool)
    .await
    .unwrap();
    let placed_cancel_json: Value = serde_json::from_str(&placed_cancel_payload).unwrap();
    assert_eq!(placed_cancel_json["cancelled_by"], "integration");
    assert_matches_order_cancelled_schema(&placed_cancel_json);

    for (k, to, ver) in [
        ("t1", "accepted", 1),
        ("t2", "preparing", 2),
        ("t3", "ready", 3),
        ("t4", "completed", 4),
    ] {
        let r = api_json(
            &app,
            Method::POST,
            &format!("/api/v1/orders/{o1}/transitions"),
            &tok_a,
            k,
            &json!({ "to": to, "expected_version": ver }),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK, "{to}");
        let j = body_json(r).await;
        assert_eq!(j["state"], to);
        assert_eq!(j["version"], ver + 1);
    }

    let c2 = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "tr-c2",
        &json!({
            "external_reference": "TR-2",
            "fulfillment": "pickup",
            "lines": [{ "product_id": prod_a, "quantity": 1 }],
            "payment": { "method": "pix_on_delivery" },
            "expected_total_centavos": 4500,
        }),
    )
    .await;
    let o2 = body_json(c2).await["id"].as_str().unwrap().to_owned();
    assert_eq!(
        api_json(
            &app,
            Method::POST,
            &format!("/api/v1/orders/{o2}/transitions"),
            &tok_a,
            "t2-acc",
            &json!({ "to": "accepted", "expected_version": 1 }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        api_json(
            &app,
            Method::POST,
            &format!("/api/v1/orders/{o2}/transitions"),
            &tok_a,
            "t2-noreason",
            &json!({ "to": "cancelled", "expected_version": 2 }),
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let cancel_ok = api_json(
        &app,
        Method::POST,
        &format!("/api/v1/orders/{o2}/transitions"),
        &tok_a,
        "t2-can",
        &json!({ "to": "cancelled", "expected_version": 2, "reason_code": "item_unavailable" }),
    )
    .await;
    assert_eq!(cancel_ok.status(), StatusCode::OK);
    assert_eq!(body_json(cancel_ok).await["state"], "cancelled");

    let accepted_cancel_payload: String = sqlx::query_scalar(
        "SELECT payload FROM domain_events WHERE establishment_id = ? AND aggregate_id = ? AND event_type = 'OrderCancelled'",
    )
    .bind(&est_a)
    .bind(&o2)
    .fetch_one(&pool)
    .await
    .unwrap();
    let accepted_cancel_json: Value = serde_json::from_str(&accepted_cancel_payload).unwrap();
    assert_eq!(accepted_cancel_json["cancelled_by"], "integration");
    assert_matches_order_cancelled_schema(&accepted_cancel_json);

    let c3 = api_json(
        &app,
        Method::POST,
        "/api/v1/orders",
        &tok_a,
        "tr-c3",
        &json!({
            "external_reference": "TR-3",
            "fulfillment": "pickup",
            "lines": [{ "product_id": prod_a, "quantity": 1 }],
            "payment": { "method": "pix_on_delivery" },
            "expected_total_centavos": 4500,
        }),
    )
    .await;
    let o3 = body_json(c3).await["id"].as_str().unwrap().to_owned();
    let rejected = order_expiry::expire_due(&pool, Utc::now() + Duration::minutes(30))
        .await
        .unwrap();
    assert_eq!(rejected, 2);
    let state_o3: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
        .bind(&o3)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state_o3, "rejected");
}
