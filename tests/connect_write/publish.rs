use axum::http::{Method, StatusCode, header};
use serde_json::json;
use uuid::Uuid;

use qrcardapio::domain::commercial::Lifecycle;

use super::fixtures::*;
use super::support::*;
use super::{api_call, api_json, grant_menu, setup};

#[tokio::test]
async fn catalog_publish_checks_menu_entitlement_publishes_full_draft_and_limits_rate() {
    let (_dir, cfg, pool, app, cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&pool, "cw-pub").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_cid, tok) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "Pub",
        &["catalog.write", "catalog.publish"],
    )
    .await;

    let c_res = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/categories",
        &tok,
        "pub-c1",
        &json!({ "name": "Pratos" }),
    )
    .await;
    let cat_id = body_json(c_res).await["id"].as_str().unwrap().to_owned();
    sqlx::query(
        "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, position, is_available, is_visible, created_at, updated_at)
         VALUES (?, ?, ?, 'Feijoada do Painel', 5900, 1, 1, 1, datetime('now'), datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_a)
    .bind(&cat_id)
    .execute(&pool)
    .await
    .unwrap();

    // Reusing an idempotency key from another route returns 422.
    let reused = api_call(
        &app,
        Method::POST,
        "/api/v1/catalog/publish",
        &tok,
        Some("pub-c1"),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(reused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body_json(reused).await["code"],
        "connect.error.idempotency_mismatch"
    );

    let no_menu = api_call(
        &app,
        Method::POST,
        "/api/v1/catalog/publish",
        &tok,
        Some("pub-1"),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(no_menu.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(no_menu).await["code"],
        "error.subscription_required"
    );

    grant_menu(&pool, &est_a, &owner_a.account.id).await;
    let pub_ok = api_call(
        &app,
        Method::POST,
        "/api/v1/catalog/publish",
        &tok,
        Some("pub-1"),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(pub_ok.status(), StatusCode::OK);
    let pub_json = body_json(pub_ok).await;
    assert_eq!(pub_json["published"], true);
    assert_eq!(pub_json["version"], 1);

    let slug: String = sqlx::query_scalar("SELECT slug FROM establishments WHERE id = ?")
        .bind(&est_a)
        .fetch_one(&pool)
        .await
        .unwrap();
    let html = std::fs::read_to_string(cfg.published_dir().join(slug).join("index.html")).unwrap();
    assert!(html.contains("Feijoada do Painel"));

    let replay = api_call(
        &app,
        Method::POST,
        "/api/v1/catalog/publish",
        &tok,
        Some("pub-1"),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(replay.headers()["idempotency-replayed"], "true");
    assert_eq!(body_json(replay).await["version"], 1);

    let (p1, p2) = tokio::join!(
        api_call(
            &app,
            Method::POST,
            "/api/v1/catalog/publish",
            &tok,
            Some("pub-conc"),
            None,
            Vec::new(),
        ),
        api_call(
            &app,
            Method::POST,
            "/api/v1/catalog/publish",
            &tok,
            Some("pub-conc"),
            None,
            Vec::new(),
        )
    );
    assert_eq!(p1.status(), StatusCode::OK);
    assert_eq!(p2.status(), StatusCode::OK);
    let r1 = p1.headers().get("idempotency-replayed").is_some();
    let r2 = p2.headers().get("idempotency-replayed").is_some();
    assert_ne!(r1, r2, "exactly one concurrent publish must replay");
    assert_eq!(body_json(p1).await["version"], 2);
    assert_eq!(body_json(p2).await["version"], 2);

    let mut hit_429 = false;
    for i in 3..=12 {
        let r = api_call(
            &app,
            Method::POST,
            "/api/v1/catalog/publish",
            &tok,
            Some(&format!("pub-{i}")),
            None,
            Vec::new(),
        )
        .await;
        if r.status() == StatusCode::TOO_MANY_REQUESTS {
            assert!(r.headers().get(header::RETRY_AFTER).is_some());
            hit_429 = true;
            break;
        }
        assert_eq!(r.status(), StatusCode::OK);
    }
    assert!(hit_429, "publish rate limit (6/min) must trigger 429");

    set_status(&pool, &est_a, &owner_a.account.id, "suspended_admin").await;
    let susp = api_json(
        &app,
        Method::POST,
        "/api/v1/catalog/categories",
        &tok,
        "susp-cat",
        &json!({ "name": "Blocked" }),
    )
    .await;
    assert_eq!(susp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(susp).await["code"],
        "error.establishment_suspended"
    );
}
