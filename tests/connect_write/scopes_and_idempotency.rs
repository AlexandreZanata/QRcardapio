use axum::http::{Method, StatusCode, header};
use chrono::{Duration, Utc};
use serde_json::json;
use uuid::Uuid;

use qrcardapio::application::connect::maintenance;
use qrcardapio::domain::commercial::Lifecycle;

use super::fixtures::*;
use super::support::*;
use super::{api_call, api_json, setup};

#[tokio::test]
async fn read_only_credential_gets_403_scope_denied_on_every_write_route() {
    let (_dir, _cfg, pool, app, cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&pool, "cw-ro").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_id, ro_tok) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "RO",
        &["catalog.read", "orders.read", "payments.read"],
    )
    .await;

    let routes = [
        (Method::POST, "/api/v1/catalog/products"),
        (Method::PATCH, "/api/v1/catalog/products/abc"),
        (Method::DELETE, "/api/v1/catalog/products/abc"),
        (Method::POST, "/api/v1/catalog/categories"),
        (Method::PATCH, "/api/v1/catalog/categories/abc"),
        (Method::PATCH, "/api/v1/catalog/variations/abc"),
        (Method::PATCH, "/api/v1/catalog/options/abc"),
        (Method::POST, "/api/v1/catalog/publish"),
        (Method::POST, "/api/v1/orders"),
        (Method::POST, "/api/v1/orders/abc/transitions"),
    ];
    for (method, path) in routes {
        let res = api_json(&app, method.clone(), path, &ro_tok, "ro-key", &json!({})).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(
            body_json(res).await["code"],
            "connect.error.scope_denied",
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn write_scopes_stored_separately_and_form_leaves_them_unchecked() {
    let (_dir, _cfg, pool, app, _cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&pool, "cw-scopes").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;

    let html = body_text(get(&app, &owner_a, CREDENTIALS).await).await;
    for scope in ["catalog.write", "catalog.publish", "orders.write"] {
        assert!(html.contains(&format!(r#"value="{scope}""#)));
        assert!(!html.contains(&format!(r#"value="{scope}" checked"#)));
    }
    assert!(html.contains("rascunho inteiro") || html.contains("entire draft"));
    assert!(
        html.contains("cancelar qualquer pedido externo")
            || html.contains("cancel any external order"),
        "orders.write consent hint must state scope covers any external order"
    );
    assert!(
        !html.contains("excluir categorias") && !html.contains("delete draft categories"),
        "catalog.write consent hint must not claim category deletion"
    );

    let issued = post_form(
        &app,
        &owner_a,
        CREDENTIALS,
        format!(
            "_csrf={}&label=Full&scopes=catalog.read&scopes=catalog.write&scopes=catalog.publish&scopes=orders.write",
            owner_a.csrf_token
        ),
    )
    .await;
    assert_eq!(issued.status(), StatusCode::CREATED);

    let read_scopes: Vec<String> = sqlx::query_scalar(
        "SELECT scope FROM connect_credential_scopes WHERE establishment_id = ? ORDER BY scope",
    )
    .bind(&est_a)
    .fetch_all(&pool)
    .await
    .unwrap();
    let write_scopes: Vec<String> = sqlx::query_scalar(
        "SELECT scope FROM connect_credential_write_scopes WHERE establishment_id = ? ORDER BY scope",
    )
    .bind(&est_a)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(read_scopes, vec!["catalog.read"]);
    assert_eq!(
        write_scopes,
        vec!["catalog.publish", "catalog.write", "orders.write"]
    );
}

#[tokio::test]
async fn idempotency_checks_replay_mismatch_concurrency_and_maintenance_prune() {
    let (_dir, _cfg, pool, app, cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&pool, "cw-idem").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_cid, tok) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "CatW",
        &["catalog.read", "catalog.write"],
    )
    .await;

    let payload = json!({ "name": "Bebidas" });
    assert_eq!(
        api_call(
            &app,
            Method::POST,
            "/api/v1/catalog/categories",
            &tok,
            None,
            Some("application/json"),
            payload.to_string().into_bytes(),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let too_long = "a".repeat(129);
    for bad_key in ["", "has space", "café", too_long.as_str()] {
        assert_eq!(
            api_call(
                &app,
                Method::POST,
                "/api/v1/catalog/categories",
                &tok,
                Some(bad_key),
                Some("application/json"),
                payload.to_string().into_bytes(),
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST,
            "bad key {bad_key:?}"
        );
    }

    assert_eq!(
        api_call(
            &app,
            Method::POST,
            "/api/v1/catalog/categories",
            &tok,
            Some("ct-1"),
            Some("text/plain"),
            payload.to_string().into_bytes(),
        )
        .await
        .status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );

    let big = vec![b'a'; 65 * 1024];
    let too_big = api_call(
        &app,
        Method::POST,
        "/api/v1/catalog/categories",
        &tok,
        Some("big-1"),
        Some("application/json"),
        big,
    )
    .await;
    assert_eq!(too_big.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        too_big.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );

    let (r1, r2) = tokio::join!(
        api_json(
            &app,
            Method::POST,
            "/api/v1/catalog/categories",
            &tok,
            "same-key-1",
            &payload,
        ),
        api_json(
            &app,
            Method::POST,
            "/api/v1/catalog/categories",
            &tok,
            "same-key-1",
            &payload,
        )
    );
    assert_eq!(r1.status(), StatusCode::CREATED);
    assert_eq!(r2.status(), StatusCode::CREATED);
    let rep1 = r1.headers().get("idempotency-replayed").is_some();
    let rep2 = r2.headers().get("idempotency-replayed").is_some();
    assert_ne!(rep1, rep2, "exactly one concurrent call must replay");
    let j1 = body_json(r1).await;
    let j2 = body_json(r2).await;
    assert_eq!(j1["id"], j2["id"]);
    assert_eq!(j1["published"], false);

    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM categories WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1);

    let diff_body = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/categories",
        &tok,
        "same-key-1",
        &json!({ "name": "Sobremesas" }),
    )
    .await;
    assert_eq!(diff_body.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body_json(diff_body).await["code"],
        "connect.error.idempotency_mismatch"
    );
    let diff_path = api_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/catalog/categories/{}", j1["id"].as_str().unwrap()),
        &tok,
        "same-key-1",
        &payload,
    )
    .await;
    assert_eq!(diff_path.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let bad_biz = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/categories",
        &tok,
        "biz-422",
        &json!({ "name": "   " }),
    )
    .await;
    assert_eq!(bad_biz.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bad_biz_replay = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/categories",
        &tok,
        "biz-422",
        &json!({ "name": "   " }),
    )
    .await;
    assert_eq!(bad_biz_replay.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_biz_replay.headers()["idempotency-replayed"], "true");

    let miss = api_json(
        &app,
        Method::PATCH,
        "/api/v1/catalog/categories/missing",
        &tok,
        "miss-404",
        &json!({ "name": "X" }),
    )
    .await;
    assert_eq!(miss.status(), StatusCode::NOT_FOUND);
    let stored_miss: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connect_idempotency_records WHERE idempotency_key = 'miss-404'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_miss, 0);

    maintenance::clean_up(&pool, Utc::now() + Duration::days(8))
        .await
        .unwrap();
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connect_idempotency_records")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn json_arrays_and_whitespace_bodies_are_refused_with_400() {
    let (_dir, _cfg, pool, app, cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&pool, "cw-arr").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_cid, tok) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "Arr",
        &["catalog.write", "catalog.publish"],
    )
    .await;

    let cat_id = Uuid::now_v7().to_string();
    let prod_id = Uuid::now_v7().to_string();
    let var_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
         VALUES (?, ?, 'Cat', 0, 1, datetime('now'), datetime('now'))",
    )
    .bind(&cat_id)
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, position, is_available, is_visible, created_at, updated_at)
         VALUES (?, ?, ?, 'Prod', 2000, 0, 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&prod_id)
    .bind(&est_a)
    .bind(&cat_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO product_variations (id, establishment_id, product_id, name, price_centavos, position, is_available)
         VALUES (?, ?, ?, 'G', 3000, 0, 1)",
    )
    .bind(&var_id)
    .bind(&est_a)
    .bind(&prod_id)
    .execute(&pool)
    .await
    .unwrap();

    for (method, path, key, raw) in [
        (
            Method::PATCH,
            format!("/api/v1/catalog/variations/{var_id}"),
            "arr-var",
            b"[0]".to_vec(),
        ),
        (
            Method::DELETE,
            format!("/api/v1/catalog/products/{prod_id}"),
            "arr-del",
            b"[]".to_vec(),
        ),
        (
            Method::POST,
            "/api/v1/catalog/publish".to_owned(),
            "arr-pub",
            b"[]".to_vec(),
        ),
        (
            Method::DELETE,
            format!("/api/v1/catalog/products/{prod_id}"),
            "ws-del",
            b"   ".to_vec(),
        ),
    ] {
        let res = api_call(
            &app,
            method.clone(),
            &path,
            &tok,
            Some(key),
            Some("application/json"),
            raw,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{method} {path}");
        assert_eq!(body_json(res).await["code"], "connect.error.invalid_json");
    }

    let price: i64 =
        sqlx::query_scalar("SELECT price_centavos FROM product_variations WHERE id = ?")
            .bind(&var_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(price, 3000);
}
