//! Integration tests for the kitchen dispatch view: RBAC (waiter and courier included),
//! multi-station order aggregation, manual tickets, ordering, partial vs all-ready hand-off,
//! atomic conflict/concurrency, conditional polling across stations, device dispatch screen,
//! and Commerce Core order non-mutation.

#[path = "commercial/support.rs"]
mod support;
#[path = "kitchen_dispatch/worker_boards.rs"]
mod worker_boards;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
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
use qrcardapio::application::kitchen::tickets::{self, TransitionItemInput};
use qrcardapio::domain::commerce::business_hours::CommercialSettings;
use qrcardapio::domain::commerce::state_machine::{Actor, PreparationState};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::OperationalStatus;
use qrcardapio::domain::events::{EventType, NewEvent};
use qrcardapio::domain::kitchen::devices::{DEVICE_COOKIE_NAME, derive_device_csrf};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{
    business_hours, catalog_snapshots, domain_events, entitlements, kitchen_tickets,
};
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use support::*;

fn kitchen_catalog(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "kitchen" {
            m.lifecycle = lifecycle;
        }
    }
    cat
}

async fn setup(lifecycle: Lifecycle) -> (TempDir, SqlitePool, AppState, Router) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let state =
        AppState::new(cfg, pool.clone()).with_commercial_catalog(kitchen_catalog(lifecycle));
    let app = build_router(state.clone());
    (dir, pool, state, app)
}

async fn grant_kitchen(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'kitchen', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'dispatch test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn attach_role(pool: &SqlitePool, est_id: &str, account_id: &str, role: &str) {
    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(account_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, ?, datetime('now'))",
    )
    .bind(est_id)
    .bind(account_id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
}

fn session_cookie(sess: &qrcardapio::application::auth::AuthSuccess) -> String {
    format!("qr_session={}", sess.raw_session_token)
}

fn device_cookie(raw_token: &str) -> String {
    format!("{DEVICE_COOKIE_NAME}={raw_token}")
}

fn post_form_raw(
    uri: &str,
    cookie: &str,
    accept_json: bool,
    pairs: &[(&str, &str)],
) -> Request<Body> {
    let body = pairs
        .iter()
        .map(|(k, v)| format!("{}={}", k, v.replace(':', "%3A").replace(',', "%2C")))
        .collect::<Vec<_>>()
        .join("&");
    let mut b = Request::post(uri)
        .header(header::COOKIE, cookie)
        .header(header::ORIGIN, "https://menu.example.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if accept_json {
        b = b.header(header::ACCEPT, "application/json");
    }
    b.body(Body::from(body)).unwrap()
}

async fn body_text(res: axum::response::Response) -> String {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn seed_order(
    pool: &SqlitePool,
    est_id: &str,
    order_number: i64,
    channel: &str,
    promised_at: Option<&str>,
) -> String {
    let now = Utc::now().to_rfc3339();
    let snap = catalog_snapshots::current(pool, est_id, "storefront")
        .await
        .unwrap();
    if snap.is_none() {
        let cat_id = Uuid::now_v7().to_string();
        let prod_id = Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
             VALUES (?, ?, 'Main', 1, 1, datetime('now'), datetime('now'))",
        )
        .bind(&cat_id)
        .bind(est_id)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, position, is_available, is_visible, created_at, updated_at)
             VALUES (?, ?, ?, 'Burger', 2000, 1, 1, 1, datetime('now'), datetime('now'))",
        )
        .bind(&prod_id)
        .bind(est_id)
        .bind(&cat_id)
        .execute(pool)
        .await
        .unwrap();
        catalog_snapshots::publish(pool, est_id, "storefront", &now)
            .await
            .unwrap();
    }
    let id = Uuid::now_v7().to_string();
    let public_id = Uuid::now_v7().simple().to_string();
    sqlx::query(
        "INSERT INTO orders (
            id, public_id, establishment_id, business_date, order_number,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at, accepted_at, promised_at
         ) VALUES (?, ?, ?, '2026-12-26', ?, ?, 'delivery', 'accepted', 1, 'storefront', 1,
                   2000, 0, 0, 2000, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&public_id)
    .bind(est_id)
    .bind(order_number)
    .bind(channel)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(promised_at)
    .execute(pool)
    .await
    .unwrap();
    id
}

struct TicketSeed<'a> {
    est_id: &'a str,
    station_id: &'a str,
    order_id: Option<&'a str>,
    order_number: Option<i64>,
    label: &'a str,
    item_name: &'a str,
    promised_at: Option<&'a str>,
    created_at: &'a str,
}

async fn insert_ticket(pool: &SqlitePool, seed: TicketSeed<'_>) -> (String, String) {
    let mut tx = pool.begin().await.unwrap();
    let ticket_id = kitchen_tickets::insert_ticket_with_items_in(
        &mut tx,
        kitchen_tickets::NewTicket {
            establishment_id: seed.est_id,
            station_id: seed.station_id,
            order_id: seed.order_id,
            order_number: seed.order_number,
            source: if seed.order_id.is_some() {
                "order"
            } else {
                "manual"
            },
            label: seed.label,
            notes: "",
            priority: 0,
            promised_at: seed.promised_at,
            created_at: seed.created_at,
        },
        &[kitchen_tickets::NewTicketItem {
            order_item_id: None,
            product_id: None,
            item_name: seed.item_name,
            quantity: 1,
            notes: "",
        }],
    )
    .await
    .unwrap()
    .unwrap();
    tx.commit().await.unwrap();
    let item_id: String =
        sqlx::query_scalar("SELECT id FROM kitchen_ticket_items WHERE ticket_id = ?")
            .bind(&ticket_id)
            .fetch_one(pool)
            .await
            .unwrap();
    (ticket_id, item_id)
}

#[tokio::test]
async fn dispatch_rbac_ordering_partial_all_handoff_etag_and_concurrency() {
    let (_dir, pool, state, app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "disp-kds").await;
    let (other_sess, other_est) = owner(&pool, "disp-other").await;
    let (waiter_sess, _) = owner(&pool, "disp-waiter").await;
    let (courier_sess, _) = owner(&pool, "disp-courier").await;
    let (cashier_sess, _) = owner(&pool, "disp-cashier").await;
    attach_role(&pool, &est_id, &waiter_sess.account.id, "waiter").await;
    attach_role(&pool, &est_id, &courier_sess.account.id, "courier").await;
    attach_role(&pool, &est_id, &cashier_sess.account.id, "cashier").await;
    grant_kitchen(&pool, &est_id, &owner_sess.account.id).await;
    grant_kitchen(&pool, &other_est, &other_sess.account.id).await;

    let grill = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Chapa",
            is_default: true,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 0,
        },
    )
    .await
    .unwrap();
    let bar = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Bar",
            is_default: false,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 1,
        },
    )
    .await
    .unwrap();

    // Waiter and courier can open dispatch; cashier is forbidden.
    for sess in [&owner_sess, &waiter_sess, &courier_sess] {
        let res = get(&app, sess, "/dashboard/kitchen/dispatch").await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    assert_eq!(
        get(&app, &cashier_sess, "/dashboard/kitchen/dispatch")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let t1 = (Utc::now() - Duration::minutes(10)).to_rfc3339();
    let t2 = (Utc::now() - Duration::minutes(5)).to_rfc3339();
    let p_early = (Utc::now() + Duration::minutes(10)).to_rfc3339();
    let p_late = (Utc::now() + Duration::minutes(30)).to_rfc3339();

    let order1 = seed_order(&pool, &est_id, 101, "delivery", Some(&p_late)).await;
    let order2 = seed_order(&pool, &est_id, 102, "pickup", Some(&p_early)).await;
    let (o1_grill_t, o1_grill_i) = insert_ticket(
        &pool,
        TicketSeed {
            est_id: &est_id,
            station_id: &grill,
            order_id: Some(&order1),
            order_number: Some(101),
            label: "#101",
            item_name: "Burger 101",
            promised_at: Some(&p_late),
            created_at: &t1,
        },
    )
    .await;
    let (_o1_bar_t, o1_bar_i) = insert_ticket(
        &pool,
        TicketSeed {
            est_id: &est_id,
            station_id: &bar,
            order_id: Some(&order1),
            order_number: Some(101),
            label: "#101",
            item_name: "Refri 101",
            promised_at: Some(&p_late),
            created_at: &t1,
        },
    )
    .await;
    let (_o2_grill_t, o2_grill_i) = insert_ticket(
        &pool,
        TicketSeed {
            est_id: &est_id,
            station_id: &grill,
            order_id: Some(&order2),
            order_number: Some(102),
            label: "#102",
            item_name: "Wrap 102",
            promised_at: Some(&p_early),
            created_at: &t2,
        },
    )
    .await;
    let (_manual_t, _manual_i) = insert_ticket(
        &pool,
        TicketSeed {
            est_id: &est_id,
            station_id: &grill,
            order_id: None,
            order_number: None,
            label: "Mesa 9 Manual",
            item_name: "Batata",
            promised_at: None,
            created_at: &t1,
        },
    )
    .await;

    // Make only order1's grill item ready (bar item still queued).
    for (v, to) in [
        (1, PreparationState::InProgress),
        (2, PreparationState::Ready),
    ] {
        tickets::transition_item(
            &pool,
            &state.kitchen_revisions,
            TransitionItemInput {
                establishment_id: &est_id,
                item_id: &o1_grill_i,
                to_state: to,
                expected_version: v,
                actor: Actor::Owner,
                actor_account_id: Some(&owner_sess.account.id),
            },
        )
        .await
        .unwrap();
    }

    // Dispatch board conditional polling works with ETag / 304.
    let board1 = get(&app, &waiter_sess, "/dashboard/kitchen/dispatch/board").await;
    assert_eq!(board1.status(), StatusCode::OK);
    let etag1 = board1.headers()[header::ETAG].to_str().unwrap().to_owned();
    let html1 = body_text(board1).await;
    assert!(html1.contains("#101"));
    assert!(html1.contains("#102"));
    assert!(html1.contains("Mesa 9 Manual"));
    assert!(html1.contains("Delivery"));
    assert!(html1.contains("Retirada"));
    // "Entregar tudo" must NOT appear when no order has all items ready!
    assert!(!html1.contains("Entregar tudo"));
    // Partial station hand-off button IS offered for order1's ready grill station.
    assert!(html1.contains("Entregar praça"));
    // Never leaks prices!
    assert!(!html1.contains("20,00"));

    let not_mod = app
        .clone()
        .oneshot(
            Request::get("/dashboard/kitchen/dispatch/board")
                .header(header::COOKIE, session_cookie(&waiter_sess))
                .header(header::IF_NONE_MATCH, &etag1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

    // A transition on the BAR station invalidates the dispatch ETag!
    tickets::transition_item(
        &pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &est_id,
            item_id: &o1_bar_i,
            to_state: PreparationState::InProgress,
            expected_version: 1,
            actor: Actor::Owner,
            actor_account_id: Some(&owner_sess.account.id),
        },
    )
    .await
    .unwrap();
    let board2 = app
        .clone()
        .oneshot(
            Request::get("/dashboard/kitchen/dispatch/board")
                .header(header::COOKIE, session_cookie(&waiter_sess))
                .header(header::IF_NONE_MATCH, &etag1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(board2.status(), StatusCode::OK);
    let etag2 = board2.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_ne!(etag1, etag2);

    // Ready the bar item of order1 -> order1 is NOW all-ready and must sort FIRST (even though promised later than order2!).
    tickets::transition_item(
        &pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &est_id,
            item_id: &o1_bar_i,
            to_state: PreparationState::Ready,
            expected_version: 2,
            actor: Actor::Owner,
            actor_account_id: Some(&owner_sess.account.id),
        },
    )
    .await
    .unwrap();
    let html_ready =
        body_text(get(&app, &courier_sess, "/dashboard/kitchen/dispatch/board").await).await;
    assert!(html_ready.contains("Entregar tudo"));
    let pos_101 = html_ready.find("#101").unwrap();
    let pos_102 = html_ready.find("#102").unwrap();
    assert!(pos_101 < pos_102, "all-ready #101 must appear before #102");

    // Cross-tenant hand-off returns exact 404 and leaves states & versions unchanged.
    let before_cross: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT id, state, version FROM kitchen_ticket_items WHERE establishment_id = ? ORDER BY id",
    )
    .bind(&est_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    let cross = app
        .clone()
        .oneshot(post_form_raw(
            "/dashboard/kitchen/dispatch/handoff",
            &session_cookie(&other_sess),
            true,
            &[
                ("_csrf", &other_sess.csrf_token),
                ("scope", "order"),
                ("target_id", &order1),
                ("items", &format!("{o1_grill_i}:3,{o1_bar_i}:3")),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(cross.status(), StatusCode::NOT_FOUND);
    let after_cross: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT id, state, version FROM kitchen_ticket_items WHERE establishment_id = ? ORDER BY id",
    )
    .bind(&est_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(before_cross, after_cross);

    // Stale version on one item causes 409 and hands off NOTHING (no partial update!).
    let stale = app
        .clone()
        .oneshot(post_form_raw(
            "/dashboard/kitchen/dispatch/handoff",
            &session_cookie(&courier_sess),
            true,
            &[
                ("_csrf", &courier_sess.csrf_token),
                ("scope", "order"),
                ("target_id", &order1),
                ("items", &format!("{o1_grill_i}:3,{o1_bar_i}:99")),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let grill_state: String =
        sqlx::query_scalar("SELECT state FROM kitchen_ticket_items WHERE id = ?")
            .bind(&o1_grill_i)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(grill_state, "ready");

    // Suspend establishment: dispatch hand-off keeps working (`complete_existing`).
    let mut tx = pool.begin().await.unwrap();
    entitlements::set_operational_status(
        &mut tx,
        &est_id,
        OperationalStatus::SuspendedAdmin.as_str(),
        "test",
        &owner_sess.account.id,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Concurrent "Entregar tudo" by waiter and courier: exactly 1 succeeds, 1 gets 409.
    let items_payload = format!("{o1_grill_i}:3,{o1_bar_i}:3");
    let (h1, h2) = tokio::join!(
        app.clone().oneshot(post_form_raw(
            "/dashboard/kitchen/dispatch/handoff",
            &session_cookie(&waiter_sess),
            true,
            &[
                ("_csrf", &waiter_sess.csrf_token),
                ("scope", "order"),
                ("target_id", &order1),
                ("items", &items_payload),
            ],
        )),
        app.clone().oneshot(post_form_raw(
            "/dashboard/kitchen/dispatch/handoff",
            &session_cookie(&courier_sess),
            true,
            &[
                ("_csrf", &courier_sess.csrf_token),
                ("scope", "order"),
                ("target_id", &order1),
                ("items", &items_payload),
            ],
        )),
    );
    let s1 = h1.unwrap().status();
    let s2 = h2.unwrap().status();
    assert!(
        (s1 == StatusCode::OK && s2 == StatusCode::CONFLICT)
            || (s1 == StatusCode::CONFLICT && s2 == StatusCode::OK),
        "expected one 200 and one 409, got {s1} and {s2}"
    );

    // Hand-off must NOT touch Commerce Core order state!
    let order_state: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
        .bind(&order1)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(order_state, "accepted");

    // Partial station hand-off via a dispatch-paired device works and records device name.
    for (v, to) in [
        (1, PreparationState::InProgress),
        (2, PreparationState::Ready),
    ] {
        tickets::transition_item(
            &pool,
            &state.kitchen_revisions,
            TransitionItemInput {
                establishment_id: &est_id,
                item_id: &o2_grill_i,
                to_state: to,
                expected_version: v,
                actor: Actor::Owner,
                actor_account_id: Some(&owner_sess.account.id),
            },
        )
        .await
        .unwrap();
    }
    let issued = devices::create_screen(&pool, &est_id, "TV Expedição", "dispatch")
        .await
        .unwrap();
    let paired = devices::pair_screen(&pool, &issued.code).await.unwrap();
    let dev_csrf = derive_device_csrf(&paired.raw_token);
    let dev_screen = app
        .clone()
        .oneshot(
            Request::get("/kitchen/screen")
                .header(header::COOKIE, device_cookie(&paired.raw_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dev_screen.status(), StatusCode::OK);
    let dev_html = body_text(dev_screen).await;
    assert!(dev_html.contains("#102"));
    assert!(dev_html.contains("TV Expedição"));

    let o2_ticket_id: String =
        sqlx::query_scalar("SELECT ticket_id FROM kitchen_ticket_items WHERE id = ?")
            .bind(&o2_grill_i)
            .fetch_one(&pool)
            .await
            .unwrap();
    let dev_handoff = app
        .clone()
        .oneshot(post_form_raw(
            "/kitchen/screen/dispatch/handoff",
            &device_cookie(&paired.raw_token),
            true,
            &[
                ("_csrf", &dev_csrf),
                ("scope", "station"),
                ("target_id", &o2_ticket_id),
                ("items", &format!("{o2_grill_i}:3")),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(dev_handoff.status(), StatusCode::OK);

    let dev_attr: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM kitchen_ticket_transition_devices
         WHERE establishment_id = ? AND device_name_snapshot = 'TV Expedição'",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dev_attr, 1);

    let _ = o1_grill_t;
}

#[tokio::test]
async fn outbox_worker_refresh_alert_ack_revision_inactive_routing_and_local_time() {
    let (_dir, pool, state, app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "disp-fixes").await;
    grant_kitchen(&pool, &est_id, &owner_sess.account.id).await;

    // Configure America/Manaus (UTC-4) for promised time formatting.
    let settings = CommercialSettings {
        time_zone: "America/Manaus".to_owned(),
        ..CommercialSettings::default()
    };
    business_hours::save_settings(&pool, &est_id, &settings)
        .await
        .unwrap();

    let grill = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Chapa",
            is_default: true,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 0,
        },
    )
    .await
    .unwrap();
    let bar = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Bar",
            is_default: false,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 1,
        },
    )
    .await
    .unwrap();

    let order_seed = seed_order(
        &pool,
        &est_id,
        200,
        "delivery",
        Some("2026-12-26T22:30:00Z"),
    )
    .await;
    let prod_id: String =
        sqlx::query_scalar("SELECT id FROM products WHERE establishment_id = ? LIMIT 1")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Add a routing rule pointing to Bar, then deactivate Bar (it has no open tickets).
    stations::upsert_routing_rule(&pool, &est_id, &bar, Some(&prod_id), None)
        .await
        .unwrap();
    devices::deactivate_station(&pool, &state.kitchen_revisions, &est_id, &bar)
        .await
        .unwrap();

    // Poll station display & dispatch BEFORE OrderAccepted runs.
    let station_etag_0 = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{grill}/board"))
                .header(header::COOKIE, session_cookie(&owner_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let dispatch_etag_0 = app
        .clone()
        .oneshot(
            Request::get("/dashboard/kitchen/dispatch/board")
                .header(header::COOKIE, session_cookie(&owner_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();

    // Insert order_item and emit OrderAccepted; deactivated Bar's rule MUST be ignored so ticket routes to default Grill!
    let oi_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO order_items (
            id, establishment_id, order_id, position, product_id,
            name, name_en, name_es, base_price_centavos,
            unit_price_centavos, quantity, line_total_centavos
         ) VALUES (?, ?, ?, 1, ?, 'Suco', '', '', 2000, 2000, 1, 2000)",
    )
    .bind(&oi_id)
    .bind(&est_id)
    .bind(&order_seed)
    .bind(&prod_id)
    .execute(&pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    domain_events::append(
        &mut tx,
        &NewEvent::new(
            EventType::OrderAccepted,
            &est_id,
            &order_seed,
            serde_json::json!({}),
        ),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let processed = dispatch_batch(&pool, worker::CONSUMERS, Utc::now())
        .await
        .unwrap();
    assert!(processed > 0);
    revisions::refresh_from_db(&pool, &state.kitchen_revisions)
        .await
        .unwrap();

    let ticket_station: String =
        sqlx::query_scalar("SELECT station_id FROM kitchen_tickets WHERE order_id = ?")
            .bind(&order_seed)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        ticket_station, grill,
        "deactivated station rule must fall back to default"
    );

    // Both station and dispatch boards MUST now return 200 with a new ETag!
    let station_res_1 = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{grill}/board"))
                .header(header::COOKIE, session_cookie(&owner_sess))
                .header(header::IF_NONE_MATCH, &station_etag_0)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(station_res_1.status(), StatusCode::OK);
    let station_etag_1 = station_res_1.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(station_etag_0, station_etag_1);

    let dispatch_res_1 = app
        .clone()
        .oneshot(
            Request::get("/dashboard/kitchen/dispatch/board")
                .header(header::COOKIE, session_cookie(&owner_sess))
                .header(header::IF_NONE_MATCH, &dispatch_etag_0)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dispatch_res_1.status(), StatusCode::OK);
    let dispatch_etag_1 = dispatch_res_1.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(dispatch_etag_0, dispatch_etag_1);
    let dispatch_html_1 = body_text(dispatch_res_1).await;
    // Promised time 2026-12-26T22:30:00Z renders in America/Manaus (18:30), NOT UTC!
    assert!(dispatch_html_1.contains("datetime=\"2026-12-26T22:30:00Z\""));
    assert!(dispatch_html_1.contains("18:30"));
    assert!(!dispatch_html_1.contains("22:30 UTC"));

    // Alert ack persists SQL revision, so a subsequent transition is NEVER swallowed by memory!
    let ticket_id: String = sqlx::query_scalar("SELECT id FROM kitchen_tickets WHERE order_id = ?")
        .bind(&order_seed)
        .fetch_one(&pool)
        .await
        .unwrap();
    let item_id: String =
        sqlx::query_scalar("SELECT id FROM kitchen_ticket_items WHERE ticket_id = ?")
            .bind(&ticket_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let alert_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO kitchen_delay_alerts (id, establishment_id, ticket_id, kind, triggered_at)
         VALUES (?, ?, ?, 'warn', datetime('now'))",
    )
    .bind(&alert_id)
    .bind(&est_id)
    .bind(&ticket_id)
    .execute(&pool)
    .await
    .unwrap();
    tickets::acknowledge_alert(
        &pool,
        &state.kitchen_revisions,
        &est_id,
        &alert_id,
        &owner_sess.account.id,
    )
    .await
    .unwrap();
    let station_etag_ack = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{grill}/board"))
                .header(header::COOKIE, session_cookie(&owner_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let dispatch_etag_ack = app
        .clone()
        .oneshot(
            Request::get("/dashboard/kitchen/dispatch/board")
                .header(header::COOKIE, session_cookie(&owner_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    tickets::transition_item(
        &pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &est_id,
            item_id: &item_id,
            to_state: PreparationState::InProgress,
            expected_version: 1,
            actor: Actor::Owner,
            actor_account_id: Some(&owner_sess.account.id),
        },
    )
    .await
    .unwrap();
    let station_after_tx = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{grill}/board"))
                .header(header::COOKIE, session_cookie(&owner_sess))
                .header(header::IF_NONE_MATCH, &station_etag_ack)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(station_after_tx.status(), StatusCode::OK);
    let dispatch_after_tx = app
        .clone()
        .oneshot(
            Request::get("/dashboard/kitchen/dispatch/board")
                .header(header::COOKIE, session_cookie(&owner_sess))
                .header(header::IF_NONE_MATCH, &dispatch_etag_ack)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dispatch_after_tx.status(), StatusCode::OK);

    // OrderCancelled through outbox worker + refresh also invalidates both boards.
    let station_etag_pre_cancel = station_after_tx.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let dispatch_etag_pre_cancel = dispatch_after_tx.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let mut tx = pool.begin().await.unwrap();
    domain_events::append(
        &mut tx,
        &NewEvent::new(
            EventType::OrderCancelled,
            &est_id,
            &order_seed,
            serde_json::json!({}),
        ),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    dispatch_batch(&pool, worker::CONSUMERS, Utc::now())
        .await
        .unwrap();
    revisions::refresh_from_db(&pool, &state.kitchen_revisions)
        .await
        .unwrap();
    let st_cancelled = app
        .clone()
        .oneshot(
            Request::get(format!("/dashboard/kitchen/display/{grill}/board"))
                .header(header::COOKIE, session_cookie(&owner_sess))
                .header(header::IF_NONE_MATCH, &station_etag_pre_cancel)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_cancelled.status(), StatusCode::OK);
    let disp_cancelled = app
        .clone()
        .oneshot(
            Request::get("/dashboard/kitchen/dispatch/board")
                .header(header::COOKIE, session_cookie(&owner_sess))
                .header(header::IF_NONE_MATCH, &dispatch_etag_pre_cancel)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disp_cancelled.status(), StatusCode::OK);
    assert!(!body_text(disp_cancelled).await.contains("#200"));
}
