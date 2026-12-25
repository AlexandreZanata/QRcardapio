//! `/api/v1/*` reads: scopes, tenant isolation, pagination, filters and absence of consumer data.

use axum::http::StatusCode;
use sqlx::SqlitePool;
use uuid::Uuid;

use qrcardapio::domain::commercial::Lifecycle;

use crate::fixtures::*;
use crate::setup;
use crate::support::owner;

/// Seeds a completed delivery order with one item, its payment and its consumer.
async fn seed_order(pool: &SqlitePool, est: &str) -> (String, String) {
    let order = Uuid::now_v7().to_string();
    let payment = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO catalog_snapshots (establishment_id, channel, version, content_hash,
            snapshot_json, published_at, is_current)
         VALUES (?, 'storefront', 1, hex(zeroblob(32)), '{}', '2026-12-25', 1)",
    )
    .bind(est)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO orders (id, establishment_id, public_id, order_number, business_date, channel,
            fulfillment, state, catalog_channel, catalog_version, items_subtotal_centavos,
            discount_centavos, delivery_fee_centavos, total_centavos, placed_at,
            acceptance_deadline_at, updated_at)
         VALUES (?, ?, ?, 1, '2026-12-25', 'delivery', 'delivery', 'completed', 'storefront', 1,
            4500, 0, 500, 5000, '2026-12-25T10:00:00Z', '2026-12-25T10:15:00Z',
            '2026-12-25T10:20:00Z')",
    )
    .bind(&order)
    .bind(est)
    .bind(Uuid::now_v7().simple().to_string())
    .execute(pool)
    .await
    .unwrap();
    let customer = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Maria Silva', '+5511999999999', '2026-12-25', '2026-12-25')",
    )
    .bind(&customer)
    .bind(est)
    .execute(pool)
    .await
    .unwrap();
    for (statement, last) in [
        (
            "INSERT INTO order_customers (establishment_id, order_id, customer_id) VALUES (?, ?, ?)",
            customer.as_str(),
        ),
        (
            "INSERT INTO order_delivery_details (establishment_id, order_id, neighborhood_label,
                recipient_name, street) VALUES (?, ?, ?, 'Maria Silva', 'Rua Particular')",
            "Bairro Particular",
        ),
        (
            "INSERT INTO order_items (establishment_id, order_id, id, position, product_id, name,
                name_en, name_es, base_price_centavos, unit_price_centavos, quantity,
                line_total_centavos)
             VALUES (?, ?, ?, 0, 'p', 'Margherita', '', '', 4500, 4500, 1, 4500)",
            order.as_str(),
        ),
        (
            "INSERT INTO order_payments (establishment_id, order_id, id, public_id,
                requested_method, method, state, amount_centavos, created_at, updated_at)
             VALUES (?, ?, ?3, ?3, 'pix_on_delivery', 'pix_on_delivery', 'confirmed', 5000,
                '2026-12-25T10:00:00Z', '2026-12-25T10:05:00Z')",
            payment.as_str(),
        ),
    ] {
        sqlx::query(statement)
            .bind(est)
            .bind(&order)
            .bind(last)
            .execute(pool)
            .await
            .unwrap();
    }
    (order, payment)
}

#[tokio::test]
async fn catalog_pages_are_complete_and_need_their_scope() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-cat").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let category = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at,
            updated_at) VALUES (?, ?, 'Pizzas', 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&category)
    .bind(&est)
    .execute(&pool)
    .await
    .unwrap();
    for (name, price) in [("Margherita", 4500), ("Calabresa", 4900)] {
        sqlx::query(
            "INSERT INTO products (id, establishment_id, category_id, name, price_centavos,
                position, is_available, is_visible, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, 1, 1, 1, datetime('now'), datetime('now'))",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(&est)
        .bind(&category)
        .bind(name)
        .bind(price)
        .execute(&pool)
        .await
        .unwrap();
    }
    let owner_id = &login.account.id;
    let (_id, token) = issue_token(&pool, &cat, &est, owner_id, "Cat", &["catalog.read"]).await;

    let first = body_json(api_get(&app, "/api/v1/catalog?limit=1", Some(&token)).await).await;
    assert_eq!(first["products"].as_array().unwrap().len(), 1);
    assert_eq!(first["products"][0]["price_centavos"], 4500);
    let next = format!(
        "/api/v1/catalog?limit=1&cursor={}",
        first["next_cursor"].as_str().unwrap()
    );
    let second = body_json(api_get(&app, &next, Some(&token)).await).await;
    assert_eq!(second["products"][0]["name"], "Calabresa");
    assert!(second["next_cursor"].is_null());

    // A credential without the scope of the resource is refused (CN-03).
    let denied = api_get(&app, "/api/v1/orders", Some(&token)).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(denied).await["code"],
        "connect.error.scope_denied"
    );
}

#[tokio::test]
async fn orders_and_payments_stay_in_the_tenant_without_consumer_data() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est_a) = owner(&pool, "conn-a").await;
    let (_login_b, est_b) = owner(&pool, "conn-b").await;
    grant_connect(&pool, &est_a, &login.account.id, 30).await;
    let (order_a, payment_a) = seed_order(&pool, &est_a).await;
    let (order_b, payment_b) = seed_order(&pool, &est_b).await;
    let (_id, token) = issue_token(
        &pool,
        &cat,
        &est_a,
        &login.account.id,
        "ERP",
        &["orders.read", "payments.read"],
    )
    .await;
    let read = |path: String| {
        let (app, token) = (app.clone(), token.clone());
        async move { api_get(&app, &path, Some(&token)).await }
    };

    // Resources of another establishment do not exist for this credential (CN-02).
    for path in [
        format!("/api/v1/orders/{order_b}"),
        format!("/api/v1/payments/{payment_b}"),
    ] {
        assert_eq!(read(path).await.status(), StatusCode::NOT_FOUND);
    }
    let foreign = read(format!("/api/v1/payments?order_id={order_b}")).await;
    assert_eq!(
        body_json(foreign).await["items"].as_array().unwrap().len(),
        0
    );

    // Whoever knows this id can open the tracking page of the consumer.
    let tracking_id: String = sqlx::query_scalar("SELECT public_id FROM orders WHERE id = ?")
        .bind(&order_a)
        .fetch_one(&pool)
        .await
        .unwrap();
    for (path, pointer, expected) in [
        (
            format!("/api/v1/orders/{order_a}"),
            "/items/0/line_total_centavos",
            4500,
        ),
        (
            "/api/v1/orders?state=completed".to_owned(),
            "/items/0/total_centavos",
            5000,
        ),
        (
            format!("/api/v1/payments/{payment_a}"),
            "/amount_centavos",
            5000,
        ),
        (
            format!("/api/v1/payments?order_id={order_a}"),
            "/items/0/amount_centavos",
            5000,
        ),
    ] {
        let found = read(path.clone()).await;
        assert_eq!(found.status(), StatusCode::OK, "{path}");
        let text = body_text(found).await;
        for personal in ["Maria", "5511999999999", "Particular", "customer"] {
            assert!(!text.contains(personal), "{path} exposes {personal}");
        }
        assert!(!text.contains(&tracking_id), "{path} exposes the tracking");
        assert!(!text.contains(&order_b), "{path} exposes another tenant");
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json.pointer(pointer), Some(&expected.into()), "{path}");
    }

    // An invalid or oversized parameter is refused, never ignored.
    let long = "x".repeat(129);
    for path in [
        "/api/v1/orders?limit=999".to_owned(),
        "/api/v1/orders?limit=abc".to_owned(),
        "/api/v1/orders?state=bogus".to_owned(),
        format!("/api/v1/orders?state={long}"),
        format!("/api/v1/orders?cursor={long}"),
        format!("/api/v1/payments?order_id={long}"),
    ] {
        let refused = read(path.clone()).await;
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY, "{path}");
        assert_eq!(
            body_json(refused).await["code"],
            "connect.error.invalid_query"
        );
    }
}
