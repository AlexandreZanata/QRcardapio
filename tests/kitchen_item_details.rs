//! Integration tests for complete order item details on QR Kitchen station boards,
//! paired screens, and dispatch views (ADR-029): size, add-ons with qty, halves, full notes
//! (> 200 chars), table/tab labels, channel badges, localization, LGPD erasure, zero prices/PII,
//! cross-tenant isolation, and zero-SQLite `304` polling.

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
use qrcardapio::application::commerce::worker;
use qrcardapio::application::kitchen::devices;
use qrcardapio::application::kitchen::revisions;
use qrcardapio::application::kitchen::stations::{self, StationInput};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::events::{EventType, NewEvent};
use qrcardapio::domain::kitchen::devices::DEVICE_COOKIE_NAME;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{catalog_snapshots, domain_events, tables};
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use support::*;

fn preview_catalog() -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if matches!(m.code.as_str(), "kitchen" | "tables") {
            m.lifecycle = Lifecycle::InternalPreview;
        }
    }
    cat
}

async fn setup() -> (TempDir, SqlitePool, AppState, Router) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let state = AppState::new(cfg, pool.clone()).with_commercial_catalog(preview_catalog());
    let app = build_router(state.clone());
    (dir, pool, state, app)
}

async fn grant(pool: &SqlitePool, est_id: &str, grantor_id: &str, module: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'kds detail test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(module)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn body_text(res: axum::response::Response) -> String {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn station_paired_screen_and_dispatch_show_full_details_and_erase_notes() {
    let (_dir, pool, state, app) = setup().await;
    let (owner_sess, est_id) = owner(&pool, "kds-details-shop").await;
    let (other_sess, other_est) = owner(&pool, "kds-details-other").await;
    grant(&pool, &est_id, &owner_sess.account.id, "kitchen").await;
    grant(&pool, &est_id, &owner_sess.account.id, "tables").await;
    grant(&pool, &other_est, &other_sess.account.id, "kitchen").await;

    let station_id = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Forno",
            is_default: true,
            delay_warn_minutes: 15,
            delay_critical_minutes: 25,
            position: 0,
        },
    )
    .await
    .unwrap();

    // Seed category & product and publish storefront snapshot.
    let now = Utc::now().to_rfc3339();
    let cat_id = Uuid::now_v7().to_string();
    let p1 = Uuid::now_v7().to_string();
    let p2 = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
         VALUES (?, ?, 'Pizzas', 0, 1, ?, ?)",
    )
    .bind(&cat_id)
    .bind(&est_id)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    for (pid, name, name_en, name_es, price) in [
        (&p1, "Calabresa", "Pepperoni", "Calabresa ES", 4500_i64),
        (&p2, "Mussarela", "Mozzarella", "Mozzarella ES", 4200_i64),
    ] {
        sqlx::query(
            "INSERT INTO products (
                id, establishment_id, category_id, name, name_en, name_es,
                price_centavos, is_available, is_visible, position, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, 1, 1, 0, ?, ?)",
        )
        .bind(pid)
        .bind(&est_id)
        .bind(&cat_id)
        .bind(name)
        .bind(name_en)
        .bind(name_es)
        .bind(price)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    catalog_snapshots::publish(&pool, &est_id, "storefront", &now)
        .await
        .unwrap();

    // 1. Delivery order with customer, long order note (> 200 chars), variation, add-on qty 2, halves, line note.
    let customer_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Segredo Cliente', '+5511999991111', ?, ?)",
    )
    .bind(&customer_id)
    .bind(&est_id)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let del_order_id = Uuid::now_v7().to_string();
    let del_item_id = Uuid::now_v7().to_string();
    let long_order_note = format!("SEM CEBOLA {}", "obs longa para forno ".repeat(12));
    assert!(long_order_note.chars().count() > 220);
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, business_date, order_number,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at, accepted_at
         ) VALUES (?, ?, ?, '2026-12-27', 7, 'delivery', 'delivery', 'accepted', 2, 'storefront', 1,
                   5500, 0, 0, 5500, ?, ?, ?, ?)",
    )
    .bind(&del_order_id)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(&est_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_customers (establishment_id, order_id, customer_id) VALUES (?, ?, ?)",
    )
    .bind(&est_id)
    .bind(&del_order_id)
    .bind(&customer_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_items (
            id, establishment_id, order_id, position, product_id,
            name, name_en, name_es, variation_id, variation_name, variation_name_en, variation_name_es,
            base_price_centavos, unit_price_centavos, quantity, line_total_centavos
         ) VALUES (?, ?, ?, 0, ?, '½ Calabresa + ½ Mussarela', '½ Pepperoni + ½ Mozzarella', '½ Calabresa ES + ½ Mozzarella ES',
                   'v-g', 'Grande', 'Large', 'Grande ES', 4500, 5500, 1, 5500)",
    )
    .bind(&del_item_id)
    .bind(&est_id)
    .bind(&del_order_id)
    .bind(&p1)
    .execute(&pool)
    .await
    .unwrap();
    for (pos, pid, pt, en, es, price) in [
        (
            1_i64,
            &p1,
            "Calabresa",
            "Pepperoni",
            "Calabresa ES",
            4500_i64,
        ),
        (
            2_i64,
            &p2,
            "Mussarela",
            "Mozzarella",
            "Mozzarella ES",
            4200_i64,
        ),
    ] {
        sqlx::query(
            "INSERT INTO order_item_halves (
                establishment_id, order_item_id, position, product_id, name, name_en, name_es, whole_price_centavos
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&est_id)
        .bind(&del_item_id)
        .bind(pos)
        .bind(pid)
        .bind(pt)
        .bind(en)
        .bind(es)
        .bind(price)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO order_item_options (
            establishment_id, order_item_id, option_id, group_id,
            group_name, group_name_en, group_name_es,
            name, name_en, name_es, unit_price_centavos, quantity
         ) VALUES (?, ?, 'opt-borda', 'grp-borda', 'Borda', 'Crust', 'Borde',
                   'Borda Catupiry', 'Stuffed Crust', 'Borde Catupiry', 500, 2)",
    )
    .bind(&est_id)
    .bind(&del_item_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO delivery_order_metadata (
            establishment_id, order_id, cancel_token_hash, order_note, created_at
         ) VALUES (?, ?, 'hash', ?, ?)",
    )
    .bind(&est_id)
    .bind(&del_order_id)
    .bind(&long_order_note)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO delivery_order_item_notes (establishment_id, order_item_id, note)
         VALUES (?, ?, 'Bem assada sem oregano')",
    )
    .bind(&est_id)
    .bind(&del_item_id)
    .execute(&pool)
    .await
    .unwrap();

    // 2. Table order with table label, tab label, and order note.
    let table = tables::create_table(&pool, &est_id, "Mesa 5", "Salão", 4, 0)
        .await
        .unwrap();
    let table_session_id = Uuid::now_v7().to_string();
    let tab_id = Uuid::now_v7().to_string();
    let tbl_order_id = Uuid::now_v7().to_string();
    let tbl_item_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO table_sessions (id, establishment_id, table_id, state, version, business_date, opened_by_account_id, opened_at, updated_at)
         VALUES (?, ?, ?, 'open', 1, '2026-12-27', ?, ?, ?)",
    )
    .bind(&table_session_id)
    .bind(&est_id)
    .bind(&table.id)
    .bind(&owner_sess.account.id)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO table_tabs (id, establishment_id, session_id, label, is_default, created_at)
         VALUES (?, ?, ?, 'Comanda Joana', 1, ?)",
    )
    .bind(&tab_id)
    .bind(&est_id)
    .bind(&table_session_id)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, business_date, order_number,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at, accepted_at
         ) VALUES (?, ?, ?, '2026-12-27', 8, 'table', 'in_venue', 'accepted', 2, 'storefront', 1,
                   4500, 0, 0, 4500, ?, ?, ?, ?)",
    )
    .bind(&tbl_order_id)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(&est_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_items (
            id, establishment_id, order_id, position, product_id,
            name, name_en, name_es, base_price_centavos, unit_price_centavos, quantity, line_total_centavos
         ) VALUES (?, ?, ?, 0, ?, 'Calabresa', 'Pepperoni', 'Calabresa ES', 4500, 4500, 1, 4500)",
    )
    .bind(&tbl_item_id)
    .bind(&est_id)
    .bind(&tbl_order_id)
    .bind(&p1)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO table_session_orders (
            order_id, establishment_id, session_id, tab_id, note, created_at
         ) VALUES (?, ?, ?, ?, 'Servir tudo junto', ?)",
    )
    .bind(&tbl_order_id)
    .bind(&est_id)
    .bind(&table_session_id)
    .bind(&tab_id)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // Emit OrderAccepted for both and run the worker.
    let mut tx = pool.begin().await.unwrap();
    for oid in [&del_order_id, &tbl_order_id] {
        domain_events::append(
            &mut tx,
            &NewEvent::new(
                EventType::OrderAccepted,
                &est_id,
                oid,
                serde_json::json!({}),
            ),
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    dispatch_batch(&pool, worker::CONSUMERS, Utc::now())
        .await
        .unwrap();
    revisions::refresh_from_db(&pool, &state.kitchen_revisions)
        .await
        .unwrap();

    // Verify nothing was copied into kitchen_tickets/items notes or events!
    let copied_ticket_notes: Vec<String> =
        sqlx::query_scalar("SELECT notes FROM kitchen_tickets WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(copied_ticket_notes.iter().all(String::is_empty));
    let copied_item_notes: Vec<String> =
        sqlx::query_scalar("SELECT notes FROM kitchen_ticket_items WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(copied_item_notes.iter().all(String::is_empty));
    let event_payloads: Vec<String> =
        sqlx::query_scalar("SELECT payload FROM domain_events WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        event_payloads
            .iter()
            .all(|p| !p.contains("Bem assada") && !p.contains("SEM CEBOLA"))
    );

    // Pair a standalone screen for this station.
    let issued = devices::create_screen(
        &pool,
        &est_id,
        "Tablet Forno",
        &format!("station:{station_id}"),
    )
    .await
    .unwrap();
    let paired = devices::pair_screen(&pool, &issued.code).await.unwrap();

    // Check station board, paired screen, and dispatch view all render the same full details!
    let station_res = get(
        &app,
        &owner_sess,
        &format!("/dashboard/kitchen/display/{station_id}/board"),
    )
    .await;
    assert_eq!(station_res.status(), StatusCode::OK);
    let etag = station_res.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let station_html = body_text(station_res).await;

    let screen_html = body_text(
        app.clone()
            .oneshot(
                Request::get("/kitchen/screen")
                    .header(
                        header::COOKIE,
                        format!("{DEVICE_COOKIE_NAME}={}", paired.raw_token),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let dispatch_html =
        body_text(get(&app, &owner_sess, "/dashboard/kitchen/dispatch/board").await).await;

    for (label, html) in [
        ("station", &station_html),
        ("screen", &screen_html),
        ("dispatch", &dispatch_html),
    ] {
        assert!(html.contains("Grande"), "{label} missing variation");
        assert!(
            html.contains("2× Borda Catupiry"),
            "{label} missing addon qty"
        );
        assert!(html.contains("½ Calabresa"), "{label} missing half 1");
        assert!(html.contains("½ Mussarela"), "{label} missing half 2");
        assert!(
            html.contains("Bem assada sem oregano"),
            "{label} missing item note"
        );
        assert!(
            html.contains(&long_order_note),
            "{label} truncated >200 char order note"
        );
        assert!(
            html.contains("Mesa 5 · Comanda Joana"),
            "{label} missing table/tab badge"
        );
        assert!(
            html.contains("Servir tudo junto"),
            "{label} missing table order note"
        );
        assert!(
            html.contains("Delivery"),
            "{label} missing Delivery channel"
        );
        assert!(html.contains("Mesa"), "{label} missing Table channel");
        assert!(
            !html.contains("Segredo Cliente"),
            "{label} leaked customer name"
        );
        assert!(!html.contains("999991111"), "{label} leaked phone");
        assert!(!html.contains("55,00"), "{label} leaked price");
        assert!(!html.contains("45,00"), "{label} leaked price");
    }

    // Cross-tenant station board returns 404.
    assert_eq!(
        get(
            &app,
            &other_sess,
            &format!("/dashboard/kitchen/display/{station_id}/board")
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Unchanged board still answers 304 without SQLite read!
    let not_mod = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{station_id}/board"))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

    // English locale shows localized product/variation/addon names.
    let en_html = body_text(
        app.clone()
            .oneshot(
                Request::get(format!("/dashboard/kitchen/display/{station_id}/board"))
                    .header(
                        header::COOKIE,
                        format!("qr_session={}; qr_lang=en", owner_sess.raw_session_token),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(en_html.contains("Large"), "expected EN variation");
    assert!(en_html.contains("Stuffed Crust"), "expected EN addon");
    assert!(en_html.contains("Pepperoni"), "expected EN half name");

    // Moving the party and renaming the table both invalidate the station board ETag (200, not 304).
    let mesa_14 = tables::create_table(&pool, &est_id, "Mesa 14", "Varanda", 4, 1)
        .await
        .unwrap();
    let move_res = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/dashboard/tables/sessions/{table_session_id}/move-table"
            ))
            .header(
                header::COOKIE,
                format!("qr_session={}", owner_sess.raw_session_token),
            )
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "_csrf={}&target_table_id={}",
                owner_sess.csrf_token, mesa_14.id
            )))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(move_res.status(), StatusCode::SEE_OTHER);
    let after_move = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{station_id}/board"))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_move.status(), StatusCode::OK);
    let etag_after_move = after_move.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        body_text(after_move)
            .await
            .contains("Mesa 14 · Comanda Joana")
    );

    let rename_res = app
        .clone()
        .oneshot(
            Request::post(format!("/dashboard/tables/{}", mesa_14.id))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&label=Varanda+2&area=Varanda&capacity=4&position=1&is_active=1",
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
            Request::get(format!("/dashboard/kitchen/display/{station_id}/board"))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::IF_NONE_MATCH, &etag_after_move)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_rename.status(), StatusCode::OK);
    let etag_after_rename = after_rename.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        body_text(after_rename)
            .await
            .contains("Varanda 2 · Comanda Joana")
    );

    // LGPD erasure via HTTP clears notes AND bumps kitchen revisions so conditional GET gets 200 without notes.
    let erase_res = app
        .clone()
        .oneshot(
            Request::post(format!("/dashboard/customers/{customer_id}/erase"))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "_csrf={}&confirm=1",
                    owner_sess.csrf_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(erase_res.status(), StatusCode::SEE_OTHER);
    let after_erase_res = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{station_id}/board"))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_sess.raw_session_token),
                )
                .header(header::IF_NONE_MATCH, &etag_after_rename)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_erase_res.status(), StatusCode::OK);
    let after_erase = body_text(after_erase_res).await;
    assert!(!after_erase.contains("Bem assada sem oregano"));
    assert!(!after_erase.contains("SEM CEBOLA"));

    // Scheduled orders in "upcoming" lists show size, add-ons, line note, and order note on both views.
    let sched_order_id = Uuid::now_v7().to_string();
    let sched_item_id = Uuid::now_v7().to_string();
    let sched_ticket_id = Uuid::now_v7().to_string();
    let release_iso = (Utc::now() + chrono::Duration::hours(2))
        .format("%Y-%m-%dT%H:%M:00Z")
        .to_string();
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, business_date, order_number,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at, accepted_at
         ) VALUES (?, ?, ?, '2026-12-27', 99, 'delivery', 'delivery', 'accepted', 2, 'storefront', 1,
                   4500, 0, 0, 4500, ?, ?, ?, ?)",
    )
    .bind(&sched_order_id)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(&est_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO delivery_order_metadata (
            establishment_id, order_id, cancel_token_hash, order_note, created_at
         ) VALUES (?, ?, 'hash-sched', 'Tocar campainha', ?)",
    )
    .bind(&est_id)
    .bind(&sched_order_id)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_items (
            id, establishment_id, order_id, position, product_id,
            name, name_en, name_es, variation_id, variation_name, variation_name_en, variation_name_es,
            base_price_centavos, unit_price_centavos, quantity, line_total_centavos
         ) VALUES (?, ?, ?, 0, ?, 'Calabresa', 'Pepperoni', 'Calabresa ES',
                   'v-lg', 'Grande', 'Large', 'Grande', 4500, 4500, 1, 4500)",
    )
    .bind(&sched_item_id)
    .bind(&est_id)
    .bind(&sched_order_id)
    .bind(&p1)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_item_options (
            establishment_id, order_item_id, option_id, group_id,
            group_name, group_name_en, group_name_es,
            name, name_en, name_es, unit_price_centavos, quantity
         ) VALUES (?, ?, 'opt-b', 'grp-b', 'Borda', 'Crust', 'Borde',
                   'Cheddar', 'Cheddar EN', 'Cheddar ES', 500, 2)",
    )
    .bind(&est_id)
    .bind(&sched_item_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO delivery_order_item_notes (establishment_id, order_item_id, note)
         VALUES (?, ?, 'Sem cebola no futuro')",
    )
    .bind(&est_id)
    .bind(&sched_item_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO kitchen_tickets (
            id, establishment_id, station_id, order_id, order_number, source,
            label, notes, status, priority, version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, 99, 'order', '#99', '', 'queued', 0, 1, ?, ?)",
    )
    .bind(&sched_ticket_id)
    .bind(&est_id)
    .bind(&station_id)
    .bind(&sched_order_id)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO kitchen_ticket_items (
            id, establishment_id, ticket_id, order_item_id, product_id,
            item_name, quantity, notes, state, version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 'Calabresa', 1, '', 'queued', 1, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_id)
    .bind(&sched_ticket_id)
    .bind(&sched_item_id)
    .bind(&p1)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO kitchen_ticket_releases (ticket_id, establishment_id, release_at)
         VALUES (?, ?, ?)",
    )
    .bind(&sched_ticket_id)
    .bind(&est_id)
    .bind(&release_iso)
    .execute(&pool)
    .await
    .unwrap();
    revisions::refresh_from_db(&pool, &state.kitchen_revisions)
        .await
        .unwrap();

    for (label, path) in [
        (
            "station_upcoming",
            format!("/dashboard/kitchen/display/{station_id}/board"),
        ),
        (
            "dispatch_upcoming",
            "/dashboard/kitchen/dispatch/board".to_owned(),
        ),
    ] {
        let html = body_text(
            app.clone()
                .oneshot(
                    Request::get(&path)
                        .header(
                            header::COOKIE,
                            format!("qr_session={}; qr_lang=en", owner_sess.raw_session_token),
                        )
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert!(
            html.contains("data-kds-upcoming"),
            "{label} missing section"
        );
        assert!(
            html.contains("Pepperoni (Large)"),
            "{label} missing localized size"
        );
        assert!(
            html.contains("2× Cheddar EN"),
            "{label} missing localized addon qty"
        );
        // The label is tagged on its own, so it follows the language switch without a reload.
        assert!(
            html.contains(
                r#" — <strong data-i18n="kitchen.item.note_label">Note</strong>: Sem cebola no futuro"#
            ),
            "{label} missing line note with a tagged label"
        );
        assert!(
            html.contains("Tocar campainha"),
            "{label} missing order note"
        );
    }
}
