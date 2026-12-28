//! Integration tests for QR Tables printable paper order tickets (`80mm`/`58mm`),
//! "Imprimir pedidos" ETag/`304` polling, append-only `table_order_prints` ledger,
//! "2ª via" reprints, CSRF, idempotency, concurrency, cross-tenant isolation, and RBAC (ADR-029).

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use http_body_util::BodyExt;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::register_owner;
use qrcardapio::application::tables::{orders as table_orders, sessions as table_sessions_app};
use qrcardapio::domain::commerce::catalog_options::{AddonGroup, AddonOption, ProductVariation};
use qrcardapio::domain::commerce::order::{
    OrderAddonSelection, OrderHalfSelection, OrderItemSelection,
};
use qrcardapio::domain::commerce::order_payment::OfflineMethod;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::{ActorRole, MemberRole};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{
    addon_groups, addon_options, product_half_and_half, product_variations, table_tabs, tables,
};
use qrcardapio::infrastructure::security::PasswordService;
use support::*;

fn preview_catalog() -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "tables" {
            m.lifecycle = Lifecycle::InternalPreview;
        }
    }
    cat
}

async fn setup() -> (TempDir, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let cat = preview_catalog();
    let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat.clone()));
    (dir, pool, app, cat)
}

async fn grant_tables(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'tables', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'table tickets test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn table_tickets_print_flow_etag_reprint_idempotency_triggers_and_isolation() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_sess, est_id) = owner(&pool, "tickets-shop").await;
    let (other_sess, other_est) = owner(&pool, "tickets-other").await;
    grant_tables(&pool, &est_id, &owner_sess.account.id).await;
    grant_tables(&pool, &other_est, &other_sess.account.id).await;

    let mut kitchen_sess = register_owner(
        &pool,
        &PasswordService::new(),
        "cook-tickets@example.test",
        "CookPass123",
        "CookPass123",
        qrcardapio::i18n::Locale::PtBr,
    )
    .await
    .unwrap();
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut kitchen_sess,
        "kitchen_operator",
        None,
    )
    .await;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
         VALUES ('c1', ?, 'Pizzas', 0, 1, ?, ?)",
    )
    .bind(&est_id)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    for (pid, name, price) in [("p1", "Frango", 4200_i64), ("p2", "Marguerita", 3900_i64)] {
        sqlx::query(
            "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, is_available, is_visible, position, created_at, updated_at)
             VALUES (?, ?, 'c1', ?, ?, 1, 1, 0, ?, ?)",
        )
        .bind(pid)
        .bind(&est_id)
        .bind(name)
        .bind(price)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        product_half_and_half::set_enabled(&pool, &est_id, pid, true, &now)
            .await
            .unwrap();
        product_variations::save(
            &pool,
            &est_id,
            pid,
            &ProductVariation {
                id: format!("v-{pid}"),
                name: "Grande".into(),
                name_en: "Large".into(),
                name_es: String::new(),
                price_centavos: price,
                is_available: true,
                position: 0,
            },
            &now,
        )
        .await
        .unwrap();
    }
    addon_groups::save(
        &pool,
        &est_id,
        &AddonGroup {
            id: "g1".into(),
            name: "Extras".into(),
            name_en: String::new(),
            name_es: String::new(),
            min_select: 0,
            max_select: 2,
            position: 0,
        },
        &now,
    )
    .await
    .unwrap();
    addon_options::save(
        &pool,
        &est_id,
        "g1",
        &AddonOption {
            id: "o1".into(),
            name: "Cebola Roxa".into(),
            name_en: String::new(),
            name_es: String::new(),
            price_centavos: 300,
            max_quantity: 2,
            is_available: true,
            position: 0,
        },
        &now,
    )
    .await
    .unwrap();
    addon_groups::link_to_product(&pool, &est_id, "p1", "g1", 0, &now)
        .await
        .unwrap();

    table_orders::publish_table_catalog(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
    )
    .await
    .unwrap();

    let table = tables::create_table(&pool, &est_id, "Mesa 9", "Varanda", 4, 0)
        .await
        .unwrap();
    let (session, _) = table_sessions_app::open(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        &est_id,
        MemberRole::Owner,
        &owner_sess.account.id,
        &table.id,
    )
    .await
    .unwrap();
    let tab = table_tabs::create_tab(&pool, &est_id, &session.id, "Comanda Azul")
        .await
        .unwrap();

    let order = table_orders::place_order(
        &pool,
        &cat,
        qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV },
        table_orders::PlaceTableOrder {
            establishment_id: &est_id,
            session_id: &session.id,
            tab_id: &tab.id,
            actor_role: ActorRole::Member(MemberRole::Owner),
            participant_id: None,
            catalog_version: None,
            items: vec![OrderItemSelection {
                product_id: "p1".into(),
                variation_id: Some("v-p1".into()),
                quantity: 1,
                addons: vec![OrderAddonSelection {
                    option_id: "o1".into(),
                    quantity: 2,
                }],
                half: Some(OrderHalfSelection {
                    product_id: "p2".into(),
                    variation_id: Some("v-p2".into()),
                }),
            }],
            item_notes: vec!["Cortar em 8".into()],
            note: "Trazer pratos",
            idempotency_key: Some("tkt-order-1"),
            payment_method: OfflineMethod::Cash,
        },
    )
    .await
    .unwrap();

    // 1. GET /dashboard/tables/orders/{id}/ticket (80mm and 58mm) shows full details, NO prices, NO "2ª via", NEVER writes!
    for width in ["80mm", "58mm"] {
        let resp = get(
            &app,
            &owner_sess,
            &format!("/dashboard/tables/orders/{}/ticket?width={width}", order.id),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            resp.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("no-store")
        );
        let html = body_text(resp).await;
        assert!(html.contains(&format!("pos-thermal-{width}")));
        assert!(html.contains("Mesa 9"));
        assert!(html.contains("Comanda Azul"));
        assert!(html.contains("Grande"));
        assert!(html.contains("2× Cebola Roxa"));
        assert!(html.contains("½ Frango"));
        assert!(html.contains("½ Marguerita"));
        assert!(html.contains("Cortar em 8"));
        assert!(html.contains("Trazer pratos"));
        assert!(!html.contains("2ª via"));
        assert!(!html.contains("48,00"));
        assert!(!html.contains("42,00"));
        assert!(!html.contains("R$"));
    }
    let print_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM table_order_prints WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(print_rows, 0, "GET ticket must never write");

    // 2. Role without tables.order.progress is refused (403).
    assert_eq!(
        get(&app, &kitchen_sess, "/dashboard/tables/tickets")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // 3. /dashboard/tables/tickets returns unprinted order and ETag / 304.
    let list_res = get(&app, &owner_sess, "/dashboard/tables/tickets").await;
    assert_eq!(list_res.status(), StatusCode::OK);
    let etag1 = list_res.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let list_html = body_text(list_res).await;
    assert!(list_html.contains(&format!("#{}", order.order_number)));
    assert!(list_html.contains("Cortar em 8"));
    assert!(!list_html.contains("R$"));

    let not_mod = app
        .clone()
        .oneshot(
            Request::get("/dashboard/tables/tickets")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::IF_NONE_MATCH, &etag1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

    // 4. CSRF check and cross-tenant isolation on ticket read & mark-printed.
    let bad_csrf = app
        .clone()
        .oneshot(
            Request::post("/dashboard/tables/tickets/mark-printed")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf=wrong&order_entry={}:1",
                    order.id
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        get(
            &app,
            &other_sess,
            &format!("/dashboard/tables/orders/{}/ticket", order.id)
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let cross_mark = app
        .clone()
        .oneshot(
            Request::post("/dashboard/tables/tickets/mark-printed")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", other_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&order_entry={}:1",
                    other_sess.csrf_token, order.id
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross_mark.status(), StatusCode::NOT_FOUND);

    // 5. Concurrent mark-printed for copy 1 creates exactly one row!
    let mark_body = format!("_csrf={}&order_entry={}:1", owner_sess.csrf_token, order.id);
    let (r1, r2) = tokio::join!(
        app.clone().oneshot(
            Request::post("/dashboard/tables/tickets/mark-printed")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token)
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(mark_body.clone()))
                .unwrap(),
        ),
        app.clone().oneshot(
            Request::post("/dashboard/tables/tickets/mark-printed")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token)
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(mark_body))
                .unwrap(),
        ),
    );
    assert_eq!(r1.unwrap().status(), StatusCode::SEE_OTHER);
    assert_eq!(r2.unwrap().status(), StatusCode::SEE_OTHER);
    let count_after_mark: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM table_order_prints WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count_after_mark, 1);

    // 6. ETag changed and ticket now carries "2ª via" on reprint!
    let list_after = app
        .clone()
        .oneshot(
            Request::get("/dashboard/tables/tickets")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::IF_NONE_MATCH, &etag1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_after.status(), StatusCode::OK);
    let etag2 = list_after.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(etag1, etag2);
    let reprint_html = body_text(
        get(
            &app,
            &owner_sess,
            &format!("/dashboard/tables/orders/{}/ticket", order.id),
        )
        .await,
    )
    .await;
    assert!(reprint_html.contains("2ª via"));

    // 7. Append-only triggers block UPDATE and DELETE while establishment exists.
    assert!(
        sqlx::query("UPDATE table_order_prints SET copy_number = 9 WHERE establishment_id = ?")
            .bind(&est_id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM table_order_prints WHERE establishment_id = ?")
            .bind(&est_id)
            .execute(&pool)
            .await
            .is_err()
    );

    // 8. Moving the party and renaming the table both invalidate the tickets list ETag (200, not 304).
    let mesa_12 = tables::create_table(&pool, &est_id, "Mesa 12", "Varanda", 4, 1)
        .await
        .unwrap();
    let move_res = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/dashboard/tables/sessions/{}/move-table",
                session.id
            ))
            .header(
                header::COOKIE,
                format!("qr_session={}", owner_sess.raw_session_token),
            )
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "_csrf={}&target_table_id={}",
                owner_sess.csrf_token, mesa_12.id
            )))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(move_res.status(), StatusCode::SEE_OTHER);
    let after_move = app
        .clone()
        .oneshot(
            Request::get("/dashboard/tables/tickets")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::IF_NONE_MATCH, &etag2)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_move.status(), StatusCode::OK);
    let etag3 = after_move.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(etag2, etag3);
    assert!(body_text(after_move).await.contains("Mesa 12"));
    let rename_res = app
        .clone()
        .oneshot(
            Request::post(format!("/dashboard/tables/{}", mesa_12.id))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&label=Mesa 12B&area=Varanda&capacity=4&position=1&is_active=1",
                    owner_sess.csrf_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rename_res.status(), StatusCode::SEE_OTHER);
    let after_rename = app
        .clone()
        .oneshot(
            Request::get("/dashboard/tables/tickets")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::IF_NONE_MATCH, &etag3)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_rename.status(), StatusCode::OK);
    assert!(body_text(after_rename).await.contains("Mesa 12B"));

    // 9. Marking from single ticket keeps width=58mm and shows flash + copy label; bad return_to falls back.
    let mark_58 = app
        .clone()
        .oneshot(
            Request::post("/dashboard/tables/tickets/mark-printed")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&order_entry={}:2&return_to=/dashboard/tables/orders/{}/ticket?width=58mm",
                    owner_sess.csrf_token, order.id, order.id
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mark_58.status(), StatusCode::SEE_OTHER);
    let location = mark_58.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        location,
        format!("/dashboard/tables/orders/{}/ticket?width=58mm", order.id)
    );
    let flash_cookie = mark_58
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|s| s.strip_prefix("qr_flash="))
        .and_then(|s| s.split(';').next())
        .expect("qr_flash cookie missing")
        .to_owned();
    let ticket_58_html = body_text(
        app.clone()
            .oneshot(
                Request::get(&location)
                    .header(
                        header::COOKIE,
                        format!(
                            "qr_session={}; qr_flash={flash_cookie}",
                            owner_sess.raw_session_token
                        ),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(ticket_58_html.contains("tables.tickets.marked"));
    assert!(ticket_58_html.contains("tables.tickets.mark_copy_printed"));
    assert!(ticket_58_html.contains("pos-thermal-58mm"));

    let bad_ret = app
        .clone()
        .oneshot(
            Request::post("/dashboard/tables/tickets/mark-printed")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&order_entry={}:2&return_to=/dashboard/tables/tickets?width=evil",
                    owner_sess.csrf_token, order.id
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_ret.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        bad_ret.headers()[header::LOCATION].to_str().unwrap(),
        "/dashboard/tables/tickets"
    );
}
