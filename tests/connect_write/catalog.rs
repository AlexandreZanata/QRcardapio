use axum::http::{Method, StatusCode};
use serde_json::json;
use uuid::Uuid;

use qrcardapio::domain::commercial::Lifecycle;

use super::fixtures::*;
use super::support::*;
use super::{api_call, api_json, setup};

#[tokio::test]
async fn catalog_crud_strict_patch_tenant_isolation_and_delete_preserves_orders() {
    let (_dir, _cfg, pool, app, cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&pool, "cw-crud-a").await;
    let (owner_b, est_b) = owner(&pool, "cw-crud-b").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    grant_connect(&pool, &est_b, &owner_b.account.id, 30).await;
    let (_ca, tok_a) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "A",
        &["catalog.read", "catalog.write"],
    )
    .await;

    let cat_b = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
         VALUES (?, ?, 'CatB', 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(&cat_b)
    .bind(&est_b)
    .execute(&pool)
    .await
    .unwrap();

    let c_res = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/categories",
        &tok_a,
        "c1",
        &json!({ "name": "Lanches", "description": "Artesanais" }),
    )
    .await;
    assert_eq!(c_res.status(), StatusCode::CREATED);
    let c_json = body_json(c_res).await;
    let cat_a = c_json["id"].as_str().unwrap().to_owned();
    assert_eq!(c_json["published"], false);

    let cp_res = api_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/catalog/categories/{cat_a}"),
        &tok_a,
        "cp1",
        &json!({ "name_en": "Burgers" }),
    )
    .await;
    assert_eq!(cp_res.status(), StatusCode::OK);
    let cp_json = body_json(cp_res).await;
    assert_eq!(cp_json["name"], "Lanches");
    assert_eq!(cp_json["name_en"], "Burgers");
    assert_eq!(cp_json["description"], "Artesanais");

    assert_eq!(
        api_json(
            &app,
            Method::PATCH,
            &format!("/api/v1/catalog/categories/{cat_b}"),
            &tok_a,
            "ct-x1",
            &json!({ "name": "Hack" }),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        api_json(
            &app,
            Method::POST,
            "/api/v1/catalog/products",
            &tok_a,
            "ct-x2",
            &json!({ "category_id": cat_b, "name": "Hack", "price_centavos": 1000 }),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    let p_res = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/products",
        &tok_a,
        "p1",
        &json!({ "category_id": cat_a, "name": "X-Burger", "price_centavos": 3200 }),
    )
    .await;
    assert_eq!(p_res.status(), StatusCode::CREATED);
    let prod_a = body_json(p_res).await["id"].as_str().unwrap().to_owned();

    assert_eq!(
        api_json(
            &app,
            Method::PATCH,
            &format!("/api/v1/catalog/products/{prod_a}"),
            &tok_a,
            "bad-unk",
            &json!({ "prce_centavos": 100 }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        api_json(
            &app,
            Method::PATCH,
            &format!("/api/v1/catalog/products/{prod_a}"),
            &tok_a,
            "bad-null",
            &json!({ "name": null }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        api_json(
            &app,
            Method::PATCH,
            &format!("/api/v1/catalog/products/{prod_a}"),
            &tok_a,
            "bad-null2",
            &json!({ "description": null }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let pp = api_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/catalog/products/{prod_a}"),
        &tok_a,
        "pp1",
        &json!({ "price_centavos": 3500, "available": false }),
    )
    .await;
    assert_eq!(pp.status(), StatusCode::OK);
    let pp_json = body_json(pp).await;
    assert_eq!(pp_json["name"], "X-Burger");
    assert_eq!(pp_json["price_centavos"], 3500);
    assert_eq!(pp_json["is_available"], false);
    assert_eq!(pp_json["published"], false);

    let var_id = Uuid::now_v7().to_string();
    let grp_id = Uuid::now_v7().to_string();
    let opt_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO product_variations (id, establishment_id, product_id, name, price_centavos, position, is_available)
         VALUES (?, ?, ?, 'Grande', 4000, 0, 1)",
    )
    .bind(&var_id)
    .bind(&est_a)
    .bind(&prod_a)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO addon_groups (id, establishment_id, name, min_select, max_select, position)
         VALUES (?, ?, 'Extras', 0, 2, 0)",
    )
    .bind(&grp_id)
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO addon_options (id, establishment_id, group_id, name, price_centavos, position, max_quantity, is_available)
         VALUES (?, ?, ?, 'Bacon', 500, 0, 2, 1)",
    )
    .bind(&opt_id)
    .bind(&est_a)
    .bind(&grp_id)
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        api_json(
            &app,
            Method::PATCH,
            &format!("/api/v1/catalog/variations/{var_id}"),
            &tok_a,
            "v-bad",
            &json!({ "name": "Nope" }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let vp = api_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/catalog/variations/{var_id}"),
        &tok_a,
        "v-ok",
        &json!({ "price_centavos": 4200, "available": false }),
    )
    .await;
    assert_eq!(vp.status(), StatusCode::OK);
    let vp_json = body_json(vp).await;
    assert_eq!(vp_json["price_centavos"], 4200);
    assert_eq!(vp_json["is_available"], false);
    assert_eq!(vp_json["published"], false);

    let op = api_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/catalog/options/{opt_id}"),
        &tok_a,
        "o-ok",
        &json!({ "available": false }),
    )
    .await;
    assert_eq!(op.status(), StatusCode::OK);
    let op_json = body_json(op).await;
    assert_eq!(op_json["price_centavos"], 500);
    assert_eq!(op_json["is_available"], false);
    assert_eq!(op_json["published"], false);

    sqlx::query(
        "INSERT INTO catalog_snapshots (establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current)
         VALUES (?, 'external', 1, hex(zeroblob(32)), '{}', datetime('now'), 1)",
    )
    .bind(&est_a)
    .execute(&pool)
    .await
    .unwrap();
    let oid = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO orders (id, establishment_id, public_id, order_number, business_date, channel, fulfillment,
            state, catalog_channel, catalog_version, items_subtotal_centavos, discount_centavos,
            delivery_fee_centavos, total_centavos, placed_at, acceptance_deadline_at, updated_at)
         VALUES (?, ?, ?, 1, date('now'), 'external', 'pickup', 'placed', 'external', 1,
            3500, 0, 0, 3500, datetime('now'), datetime('now', '+15 minute'), datetime('now'))",
    )
    .bind(&oid)
    .bind(&est_a)
    .bind(Uuid::now_v7().simple().to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_items (establishment_id, order_id, id, position, product_id, name, name_en, name_es,
            base_price_centavos, unit_price_centavos, quantity, line_total_centavos)
         VALUES (?, ?, ?, 0, ?, 'X-Burger', '', '', 3500, 3500, 1, 3500)",
    )
    .bind(&est_a)
    .bind(&oid)
    .bind(Uuid::now_v7().to_string())
    .bind(&prod_a)
    .execute(&pool)
    .await
    .unwrap();

    let del = api_call(
        &app,
        Method::DELETE,
        &format!("/api/v1/catalog/products/{prod_a}"),
        &tok_a,
        Some("del-1"),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(del.status(), StatusCode::OK);
    let del_json = body_json(del).await;
    assert_eq!(del_json["deleted"], true);
    assert_eq!(del_json["published"], false);

    let item_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_items WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(&est_a)
    .bind(&oid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(item_count, 1);

    let dirty: i64 =
        sqlx::query_scalar("SELECT has_unpublished_changes FROM establishments WHERE id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(dirty, 1);
}

#[tokio::test]
async fn multiline_descriptions_round_trip_between_read_and_write() {
    let (_dir, _cfg, pool, app, cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&pool, "cw-desc").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_ca, tok_a) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "Desc",
        &["catalog.read", "catalog.write"],
    )
    .await;

    let cat_desc = "Linha 1\r\nLinha 2\tEspecial";
    let c_res = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/categories",
        &tok_a,
        "md-c1",
        &json!({ "name": "Pratos", "description": cat_desc }),
    )
    .await;
    assert_eq!(c_res.status(), StatusCode::CREATED);
    let cat_id = body_json(c_res).await["id"].as_str().unwrap().to_owned();

    let prod_desc = "Arroz\nFeijão\nBife acebolado";
    let p_res = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/products",
        &tok_a,
        "md-p1",
        &json!({
            "category_id": cat_id,
            "name": "Executivo",
            "description": prod_desc,
            "price_centavos": 3800
        }),
    )
    .await;
    assert_eq!(p_res.status(), StatusCode::CREATED);
    let prod_id = body_json(p_res).await["id"].as_str().unwrap().to_owned();

    // Read via GET /api/v1/catalog and send the exact stored description back in PATCH.
    let read = api_get(&app, "/api/v1/catalog", Some(&tok_a)).await;
    assert_eq!(read.status(), StatusCode::OK);
    let catalog = body_json(read).await;
    let returned_prod_desc = catalog["products"][0]["description"].as_str().unwrap();
    let returned_cat_desc = catalog["categories"][0]["description"].as_str().unwrap();
    assert_eq!(returned_prod_desc, prod_desc);
    assert_eq!(returned_cat_desc, cat_desc);

    let patch_p = api_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/catalog/products/{prod_id}"),
        &tok_a,
        "md-p2",
        &json!({ "description": returned_prod_desc }),
    )
    .await;
    assert_eq!(patch_p.status(), StatusCode::OK);
    assert_eq!(body_json(patch_p).await["description"], prod_desc);

    let patch_c = api_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/catalog/categories/{cat_id}"),
        &tok_a,
        "md-c2",
        &json!({ "description": returned_cat_desc }),
    )
    .await;
    assert_eq!(patch_c.status(), StatusCode::OK);
    assert_eq!(body_json(patch_c).await["description"], cat_desc);

    // Other control characters remain rejected.
    let bad = api_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/catalog/products/{prod_id}"),
        &tok_a,
        "md-bad",
        &json!({ "description": "Bad\u{0007}control" }),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
}
