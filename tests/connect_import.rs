//! QR Connect Stage 6: batch catalog import (`POST /api/v1/catalog/imports`) and
//! inclusive `business_date` period filters on `/api/v1/orders` and `/api/v1/payments`.

#[path = "connect/fixtures.rs"]
mod fixtures;
#[path = "commercial/support.rs"]
mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{NaiveDate, Utc};
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::domain::commerce::business_hours::Schedule;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle};
use qrcardapio::infrastructure::database::init_pool;

use fixtures::*;
use support::*;

async fn setup() -> (TempDir, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, true);
    cfg.trust_proxy = true;
    let pool = init_pool(&cfg).await.unwrap();
    let cat = connect_catalog(Lifecycle::InternalPreview);
    let state = AppState::new(cfg, pool.clone())
        .with_commercial_catalog(cat.clone())
        .with_connect_resolver(Arc::new(FixedResolver::public()));
    let app = build_router(state);
    (dir, pool, app, cat)
}

async fn api_post_raw(
    app: &Router,
    path: &str,
    token: &str,
    key: &str,
    bytes: Vec<u8>,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .header("x-forwarded-for", "198.51.100.30")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("idempotency-key", key)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bytes))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn seed_category(pool: &SqlitePool, est_id: &str, name: &str) -> String {
    let id = Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
         VALUES (?, ?, ?, 1, 1, ?, ?)",
    )
    .bind(&id)
    .bind(est_id)
    .bind(name)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn seed_product(
    pool: &SqlitePool,
    est_id: &str,
    cat_id: &str,
    name: &str,
    price: i64,
) -> String {
    let id = Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, position, is_available, is_visible, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 1, 1, 1, ?, ?)",
    )
    .bind(&id)
    .bind(est_id)
    .bind(cat_id)
    .bind(name)
    .bind(price)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn seed_order_with_payment(
    pool: &SqlitePool,
    est_id: &str,
    business_date: &str,
    order_number: i64,
    total: i64,
) -> (String, String) {
    let oid = Uuid::now_v7().to_string();
    let pid = Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR IGNORE INTO catalog_snapshots (establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current)
         VALUES (?, 'external', 1, '0000000000000000000000000000000000000000000000000000000000000000', '{}', ?, 1)",
    )
    .bind(est_id)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, order_number, business_date,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 'external', 'pickup', 'completed', 1, 'external', 1, ?, 0, 0, ?, ?, ?, ?)",
    )
    .bind(&oid)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(est_id)
    .bind(order_number)
    .bind(business_date)
    .bind(total)
    .bind(total)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_payments (
            id, public_id, establishment_id, order_id, requested_method, method,
            state, version, amount_centavos, refunded_centavos, refund_due_centavos,
            created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'cash', 'cash', 'confirmed', 1, ?, 0, 0, ?, ?)",
    )
    .bind(&pid)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(est_id)
    .bind(&oid)
    .bind(total)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    (oid, pid)
}

#[tokio::test]
async fn batch_import_200_items_atomicity_validation_body_limit_and_idempotency() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_a, est_a) = owner(&pool, "imp-a").await;
    let (owner_b, est_b) = owner(&pool, "imp-b").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_connect(&pool, &est_b, &owner_b.account.id, 30).await;

    let (_, tok) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "ERP",
        &["catalog.write"],
    )
    .await;
    let cat_a = seed_category(&pool, &est_a, "Pratos").await;
    let cat_b = seed_category(&pool, &est_b, "Outro").await;
    let existing_prod = seed_product(&pool, &est_a, &cat_a, "Antigo", 1_000).await;
    sqlx::query(
        "UPDATE establishments SET published_version = 3, has_unpublished_changes = 0 WHERE id = ?",
    )
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();

    // 200 items: 1 update + 199 creates in one call; draft only.
    let mut items = vec![json!({
        "client_ref": "upd-1",
        "id": existing_prod,
        "name": "Atualizado",
        "price_centavos": 2_500
    })];
    for i in 1..200 {
        items.push(json!({
            "client_ref": format!("new-{i}"),
            "category_id": cat_a,
            "name": format!("Item {i}"),
            "price_centavos": 500 + i
        }));
    }
    let body = json!({ "items": items }).to_string().into_bytes();
    let res = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "imp-200",
        body.clone(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let data = body_json(res).await;
    assert_eq!(data["published"], false);
    assert_eq!(data["created"], 199);
    assert_eq!(data["updated"], 1);
    assert_eq!(data["items"].as_array().unwrap().len(), 200);

    let (pub_ver, unpublished): (i64, i64) = sqlx::query_as(
        "SELECT published_version, has_unpublished_changes FROM establishments WHERE id = ?",
    )
    .bind(&est_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pub_ver, 3);
    assert_eq!(unpublished, 1);

    // Same key and body replays stored 200 with Idempotency-Replayed: true.
    let replay = api_post_raw(&app, "/api/v1/catalog/imports", &tok, "imp-200", body).await;
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(replay.headers()["idempotency-replayed"], "true");

    // Same key, different body -> 422 idempotency_mismatch.
    let diff = json!({ "items": [{ "id": existing_prod, "price_centavos": 999 }] })
        .to_string()
        .into_bytes();
    let mismatch = api_post_raw(&app, "/api/v1/catalog/imports", &tok, "imp-200", diff).await;
    assert_eq!(mismatch.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body_json(mismatch).await["code"],
        "connect.error.idempotency_mismatch"
    );

    // A full body of empty items is refused like 201 items, without building them all.
    let flood = format!("{{\"items\":[{}{{}}]}}", "{},".repeat(340_000)).into_bytes();
    let refused = api_post_raw(&app, "/api/v1/catalog/imports", &tok, "imp-flood", flood).await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body_json(refused).await["code"],
        "connect.error.import_invalid_items"
    );

    // 0 and 201 items refused.
    let zero = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "imp-0",
        json!({"items": []}).to_string().into_bytes(),
    )
    .await;
    assert_eq!(zero.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let too_many: Vec<Value> = (0..201)
        .map(|i| json!({"category_id": cat_a, "name": format!("X{i}"), "price_centavos": 100}))
        .collect();
    let over = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "imp-201",
        json!({"items": too_many}).to_string().into_bytes(),
    )
    .await;
    assert_eq!(over.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // One bad item among many rolls back everything and reports exact 1-based line numbers.
    let before_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM products WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    let bad_batch = json!({
        "items": [
            {"client_ref": "ok-1", "category_id": cat_a, "name": "Bom", "price_centavos": 100},
            {"client_ref": "dup-id-1", "id": existing_prod, "price_centavos": 200},
            {"client_ref": "dup-id-2", "id": existing_prod, "price_centavos": 300},
            {"client_ref": "bad-vis", "id": existing_prod, "visible": false, "price_centavos": 300},
            {"client_ref": "foreign-cat", "category_id": cat_b, "name": "Outro", "price_centavos": 100},
            {"client_ref": "ok-1", "category_id": cat_a, "name": "DupRef", "price_centavos": 100}
        ]
    })
    .to_string()
    .into_bytes();
    let bad_res = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "imp-bad",
        bad_batch.clone(),
    )
    .await;
    assert_eq!(bad_res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bad_json = body_json(bad_res).await;
    let errs = bad_json["errors"].as_array().unwrap();
    let lines: Vec<i64> = errs.iter().map(|e| e["line"].as_i64().unwrap()).collect();
    assert_eq!(lines, vec![3, 4, 5, 6]);
    let after_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM products WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(before_count, after_count);

    // Replaying the same key returns the stored 422.
    let bad_replay =
        api_post_raw(&app, "/api/v1/catalog/imports", &tok, "imp-bad", bad_batch).await;
    assert_eq!(bad_replay.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_replay.headers()["idempotency-replayed"], "true");

    // Type error reported per line (and duplicate JSON key refused with 400).
    let type_err = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "imp-type",
        br#"{"items":[{"client_ref":"ok","category_id":"x","name":"A","price_centavos":100},{"client_ref":"bad","price_centavos":"wrong"}]}"#.to_vec(),
    )
    .await;
    assert_eq!(type_err.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body_json(type_err).await["errors"][0]["line"], 2);

    let dup_key = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "imp-dupkey",
        br#"{"items":[{"category_id":"x","name":"A","price_centavos":100,"price_centavos":200}]}"#
            .to_vec(),
    )
    .await;
    assert_eq!(dup_key.status(), StatusCode::BAD_REQUEST);

    // Body > 64 KiB and < 1 MiB accepted on /imports and rejected with 413 on /products.
    let pad = " ".repeat(70 * 1024);
    let large_import = format!(
        r#"{{"items":[{{"client_ref":"big","category_id":"{cat_a}","name":"Grande","price_centavos":990}}]{pad}}}"#
    );
    let ok_big = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "imp-big",
        large_import.into_bytes(),
    )
    .await;
    assert_eq!(ok_big.status(), StatusCode::OK);
    let large_single =
        format!(r#"{{"category_id":"{cat_a}","name":"Grande","price_centavos":990{pad}}}"#);
    let err_big = api_post_raw(
        &app,
        "/api/v1/catalog/products",
        &tok,
        "prod-big",
        large_single.into_bytes(),
    )
    .await;
    assert_eq!(err_big.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn update_only_import_passes_above_row_limit_while_create_fails() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_a, est_a) = owner(&pool, "imp-lim").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_, tok) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "ERP",
        &["catalog.write"],
    )
    .await;
    let cat_a = seed_category(&pool, &est_a, "Itens").await;
    let p1 = seed_product(&pool, &est_a, &cat_a, "P1", 100).await;

    // Seed 5,000 products quickly via raw SQL transaction.
    let mut tx = pool.begin().await.unwrap();
    let now = Utc::now().to_rfc3339();
    for i in 0..5_000 {
        sqlx::query(
            "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, position, is_available, is_visible, created_at, updated_at)
             VALUES (?, ?, ?, 'X', 100, ?, 1, 1, ?, ?)",
        )
        .bind(format!("bulk-{i}"))
        .bind(&est_a)
        .bind(&cat_a)
        .bind(i)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    // Update-only passes above 5,000 rows.
    let upd = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "lim-upd",
        json!({"items": [{"id": p1, "price_centavos": 250}]})
            .to_string()
            .into_bytes(),
    )
    .await;
    assert_eq!(upd.status(), StatusCode::OK);

    // Create fails with import_too_large.
    let cr = api_post_raw(
        &app,
        "/api/v1/catalog/imports",
        &tok,
        "lim-cr",
        json!({"items": [{"category_id": cat_a, "name": "Extra", "price_centavos": 100}]})
            .to_string()
            .into_bytes(),
    )
    .await;
    assert_eq!(cr.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body_json(cr).await["code"],
        "connect.error.import_too_large"
    );
}

#[tokio::test]
async fn period_filters_indexes_cursor_isolation_and_02h_business_date() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_a, est_a) = owner(&pool, "pf-a").await;
    let (owner_b, est_b) = owner(&pool, "pf-b").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_connect(&pool, &est_b, &owner_b.account.id, 30).await;
    let (_, tok) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "BI",
        &["orders.read", "payments.read"],
    )
    .await;

    let (o1, _) = seed_order_with_payment(&pool, &est_a, "2026-11-10", 1, 1000).await;
    let (o2, _) = seed_order_with_payment(&pool, &est_a, "2026-11-15", 2, 2000).await;
    let (o3, _) = seed_order_with_payment(&pool, &est_a, "2026-11-15", 3, 3000).await;
    let (o4, _) = seed_order_with_payment(&pool, &est_a, "2026-11-20", 4, 4000).await;
    seed_order_with_payment(&pool, &est_b, "2026-11-15", 1, 9999).await;

    // Inclusive range with cursor pagination (limit=1).
    let p1 = body_json(
        api_get(
            &app,
            "/api/v1/orders?from=2026-11-10&to=2026-11-15&limit=1",
            Some(&tok),
        )
        .await,
    )
    .await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 1);
    let cursor = p1["next_cursor"].as_str().unwrap();
    let p2 = body_json(
        api_get(
            &app,
            &format!("/api/v1/orders?from=2026-11-10&to=2026-11-15&limit=10&cursor={cursor}"),
            Some(&tok),
        )
        .await,
    )
    .await;
    let mut ids: Vec<String> = vec![p1["items"][0]["id"].as_str().unwrap().to_owned()];
    ids.extend(
        p2["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["id"].as_str().unwrap().to_owned()),
    );
    ids.sort();
    let mut expected = vec![o1.clone(), o2.clone(), o3.clone()];
    expected.sort();
    assert_eq!(ids, expected);
    assert!(!ids.contains(&o4));

    // Only `to` bound on payments.
    let pays = body_json(api_get(&app, "/api/v1/payments?to=2026-11-15", Some(&tok)).await).await;
    assert_eq!(pays["items"].as_array().unwrap().len(), 3);

    // Invalid date, reversed range, and > 366 days return 422.
    for q in [
        "/api/v1/orders?from=2026-1-1",
        "/api/v1/orders?from=2026-11-20&to=2026-11-10",
        "/api/v1/orders?from=2025-01-01&to=2026-01-03",
        "/api/v1/payments?from=bad",
        "/api/v1/payments?from=2026-11-20&to=2026-11-10",
    ] {
        let res = api_get(&app, q, Some(&tok)).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{q}");
    }

    // Storefront 02:00 local time belongs to previous day's business_date.
    let mut schedule = Schedule::default();
    schedule.settings.time_zone = "America/Sao_Paulo".into();
    let two_am_sp = "2026-11-16T05:00:00Z".parse().unwrap();
    assert_eq!(
        schedule.business_date_at(two_am_sp),
        NaiveDate::from_ymd_opt(2026, 11, 15)
    );

    // Query plans must narrow by business_date via index (not only establishment_id).
    let ord_plan_rows = sqlx::query(
        "EXPLAIN QUERY PLAN
         SELECT o.id FROM orders o
         WHERE o.establishment_id = ? AND o.business_date BETWEEN ? AND ?
         ORDER BY o.id DESC LIMIT 50",
    )
    .bind(&est_a)
    .bind("2026-11-10")
    .bind("2026-11-15")
    .fetch_all(&pool)
    .await
    .unwrap();
    let ord_plan: String = ord_plan_rows
        .iter()
        .map(|r| r.get::<String, _>("detail"))
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(
        ord_plan.contains("business_date>?"),
        "orders plan: {ord_plan}"
    );

    let pay_plan_rows = sqlx::query(
        "EXPLAIN QUERY PLAN
         SELECT p.id FROM orders o
         CROSS JOIN order_payments p
           ON p.establishment_id = o.establishment_id AND p.order_id = o.id
         WHERE o.establishment_id = ? AND o.business_date BETWEEN ? AND ?
         ORDER BY p.id DESC LIMIT 50",
    )
    .bind(&est_a)
    .bind("2026-11-10")
    .bind("2026-11-15")
    .fetch_all(&pool)
    .await
    .unwrap();
    let pay_plan: String = pay_plan_rows
        .iter()
        .map(|r| r.get::<String, _>("detail"))
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(
        pay_plan.contains("business_date>?"),
        "payments plan: {pay_plan}"
    );
}

#[tokio::test]
async fn an_import_leaves_one_history_row_for_new_products_and_one_per_changed_value() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner, est) = owner(&pool, "imp-history").await;
    grant_connect(&pool, &est, &owner.account.id, 30).await;
    let (_, token) = issue_token(
        &pool,
        &cat,
        &est,
        &owner.account.id,
        "ERP",
        &["catalog.write"],
    )
    .await;
    let category = seed_category(&pool, &est, "Pratos").await;
    let soup = seed_product(&pool, &est, &category, "Sopa", 1_000).await;
    let salad = seed_product(&pool, &est, &category, "Salada", 2_000).await;
    let path = "/api/v1/catalog/imports";
    let history = || async {
        sqlx::query_as::<
            _,
            (
                String,
                String,
                Option<String>,
                Option<i64>,
                Option<i64>,
                Option<i64>,
            ),
        >(
            "SELECT actor_kind, action, subject_id, old_centavos, new_centavos, quantity
             FROM establishment_audit_entries WHERE establishment_id = ?
             ORDER BY created_at_ms, id",
        )
        .bind(&est)
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let new = |name: &str| json!({ "category_id": category, "name": name, "price_centavos": 900 });

    let refused = json!({ "items": [new("Suco"), { "id": "missing", "price_centavos": 1 }] });
    let response = api_post_raw(&app, path, &token, "h-0", refused.to_string().into_bytes()).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        history().await.is_empty(),
        "a refused import changes nothing"
    );

    // The price of the salad stays, so only its availability is told. Names are not told.
    let batch = json!({ "items": [
        new("Suco"),
        { "id": soup, "price_centavos": 1_250, "name": "Sopa do dia" },
        new("Bolo"),
        { "id": salad, "price_centavos": 2_000, "available": false },
    ] })
    .to_string()
    .into_bytes();
    for _ in 0..2 {
        let response = api_post_raw(&app, path, &token, "h-1", batch.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let by = "integration".to_owned();
    let expected = vec![
        (
            by.clone(),
            "product.price".to_owned(),
            Some(soup.clone()),
            Some(1_000),
            Some(1_250),
            None,
        ),
        (
            by.clone(),
            "product.availability".to_owned(),
            Some(salad),
            None,
            None,
            None,
        ),
        (
            by.clone(),
            "product.created".to_owned(),
            None,
            None,
            None,
            Some(2),
        ),
    ];
    assert_eq!(
        history().await,
        expected,
        "the repeated request adds no row"
    );

    let single = json!({ "items": [new("Torta")] }).to_string().into_bytes();
    let response = api_post_raw(&app, path, &token, "h-2", single).await;
    assert_eq!(response.status(), StatusCode::OK);
    let torta: String = sqlx::query_scalar("SELECT id FROM products WHERE name = 'Torta'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        history().await.last().unwrap(),
        &(
            by,
            "product.created".to_owned(),
            Some(torta),
            None,
            None,
            None
        ),
        "a single new product is named"
    );
}
