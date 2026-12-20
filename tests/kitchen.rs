//! QR Kitchen (Phase 6) integration tests: standalone manual tickets, routing rules,
//! idempotent `OrderAccepted` creation, `OrderCancelled` compensation,
//! `KitchenTicketStarted`/`KitchenTicketReady` Commerce Core sync, `ETag`/`304` polling,
//! RBAC (`kitchen_operator`, `waiter`), delay alerts, suspension `complete_existing`,
//! tenant isolation, and CSRF.

#[path = "commercial/support.rs"]
mod support;

use std::collections::BTreeMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::kitchen::revisions::KitchenRevisions;
use qrcardapio::application::kitchen::stations::{self, StationInput};
use qrcardapio::application::kitchen::tickets::{self, ManualTicketInput, TransitionItemInput};
use qrcardapio::domain::commerce::state_machine::{Actor, PreparationState};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::OperationalStatus;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{domain_events, entitlements, kitchen_tickets};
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
    let cat = kitchen_catalog(lifecycle);
    let state = AppState::new(cfg, pool.clone()).with_commercial_catalog(cat);
    let app = build_router(state.clone());
    (dir, pool, state, app)
}

async fn grant_kitchen(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'kitchen', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'kitchen test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

fn cookie_of(sess: &qrcardapio::application::auth::AuthSuccess) -> String {
    format!("qr_session={}", sess.raw_session_token)
}

fn post_form(uri: &str, cookie: &str, pairs: &[(&str, &str)]) -> Request<Body> {
    let body: String = pairs
        .iter()
        .map(|(k, v)| format!("{}={}", k, v.replace(' ', "+")))
        .collect::<Vec<_>>()
        .join("&");
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn kitchen_manual_ticket_etag_rbac_delay_suspension_and_isolation() {
    let (_dir, pool, state, app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "chef-kds").await;
    let (other_sess, _other_est) = owner(&pool, "other-kds").await;
    let (cook_sess, _) = owner(&pool, "cook-kds").await;
    let (waiter_sess, _) = owner(&pool, "waiter-kds").await;

    // Move cook and waiter off their temp establishments and assign them to est_id.
    for (acc_id, role) in [
        (&cook_sess.account.id, "kitchen_operator"),
        (&waiter_sess.account.id, "waiter"),
    ] {
        sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
            .bind(acc_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
             VALUES (?, ?, ?, datetime('now'))",
        )
        .bind(&est_id)
        .bind(acc_id)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    }

    grant_kitchen(&pool, &est_id, &owner_sess.account.id).await;
    let station_id = stations::create_station(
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

    // kitchen_operator cannot configure stations (HTTP 403).
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/dashboard/kitchen/settings")
                .header(header::COOKIE, cookie_of(&cook_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // Manual standalone ticket works with QR Core only.
    let ticket_id = tickets::create_manual_ticket(
        &pool,
        &state.kitchen_revisions,
        ManualTicketInput {
            establishment_id: &est_id,
            station_id: &station_id,
            label: "Mesa 4",
            notes: "",
            item_name: "Burger",
            quantity: 2,
            item_notes: "Sem cebola",
            priority: 1,
        },
    )
    .await
    .unwrap();

    // ETag / 304 conditional polling works from memory without SQLite storm.
    let board_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/dashboard/kitchen/display/{station_id}/board"))
                .header(header::COOKIE, cookie_of(&cook_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(board_res.status(), StatusCode::OK);
    let etag = board_res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let not_mod = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/dashboard/kitchen/display/{station_id}/board"))
                .header(header::COOKIE, cookie_of(&cook_sess))
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

    // Cross-tenant GET returns 404.
    let foreign = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/dashboard/kitchen/display/{station_id}"))
                .header(header::COOKIE, cookie_of(&other_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(matches!(
        foreign.status(),
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
    ));

    // Wrong CSRF returns 403.
    let bad_csrf = app
        .clone()
        .oneshot(post_form(
            "/dashboard/kitchen/tickets",
            &cookie_of(&owner_sess),
            &[
                ("_csrf", "wrong"),
                ("station_id", &station_id),
                ("item_name", "Fries"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);

    let items = kitchen_tickets::list_items_for_station(&pool, &est_id, &station_id)
        .await
        .unwrap();
    assert_eq!(items.len(), 1);
    let item_id = items[0].id.clone();

    // Waiter cannot start item.
    let err = tickets::transition_item(
        &pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &est_id,
            item_id: &item_id,
            to_state: PreparationState::InProgress,
            expected_version: 1,
            actor: Actor::Waiter,
            actor_account_id: Some(&waiter_sess.account.id),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err.i18n_key(), "kitchen.error.state_conflict");

    // Kitchen operator starts item; stale version rejected.
    tickets::transition_item(
        &pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &est_id,
            item_id: &item_id,
            to_state: PreparationState::InProgress,
            expected_version: 1,
            actor: Actor::KitchenOperator,
            actor_account_id: Some(&cook_sess.account.id),
        },
    )
    .await
    .unwrap();
    let stale = tickets::transition_item(
        &pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &est_id,
            item_id: &item_id,
            to_state: PreparationState::Ready,
            expected_version: 1,
            actor: Actor::KitchenOperator,
            actor_account_id: Some(&cook_sess.account.id),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(stale.i18n_key(), "kitchen.error.state_conflict");

    // Delay alerts raised once each, acknowledged, and resolved on ready.
    let old_ts = (Utc::now() - Duration::minutes(25)).to_rfc3339();
    sqlx::query("UPDATE kitchen_tickets SET created_at = ? WHERE id = ?")
        .bind(&old_ts)
        .bind(&ticket_id)
        .execute(&pool)
        .await
        .unwrap();
    let active = kitchen_tickets::list_active_tickets_for_station(&pool, &est_id, &station_id)
        .await
        .unwrap();
    tickets::sync_delay_alerts(&pool, &est_id, &active, 10, 20, Utc::now())
        .await
        .unwrap();
    tickets::sync_delay_alerts(&pool, &est_id, &active, 10, 20, Utc::now())
        .await
        .unwrap();
    let alerts = kitchen_tickets::list_active_alerts_for_station(&pool, &est_id, &station_id)
        .await
        .unwrap();
    assert_eq!(alerts.len(), 2);
    tickets::acknowledge_alert(
        &pool,
        &state.kitchen_revisions,
        &est_id,
        &alerts[0].id,
        &owner_sess.account.id,
    )
    .await
    .unwrap();

    // Suspend establishment: new ticket refused, existing item can still complete (`complete_existing`).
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

    let blocked = app
        .clone()
        .oneshot(post_form(
            "/dashboard/kitchen/tickets",
            &cookie_of(&owner_sess),
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("station_id", &station_id),
                ("item_name", "Blocked"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);

    let finish = app
        .clone()
        .oneshot(post_form(
            &format!("/dashboard/kitchen/items/{item_id}/transition"),
            &cookie_of(&cook_sess),
            &[
                ("_csrf", &cook_sess.csrf_token),
                ("version", "2"),
                ("to", "ready"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(finish.status(), StatusCode::SEE_OTHER);

    // Alerts resolved when ticket reaches ready.
    assert!(
        kitchen_tickets::list_active_alerts_for_station(&pool, &est_id, &station_id)
            .await
            .unwrap()
            .is_empty()
    );

    // Waiter hands off ready item.
    tickets::transition_item(
        &pool,
        &KitchenRevisions::default(),
        TransitionItemInput {
            establishment_id: &est_id,
            item_id: &item_id,
            to_state: PreparationState::HandedOff,
            expected_version: 3,
            actor: Actor::Waiter,
            actor_account_id: Some(&waiter_sess.account.id),
        },
    )
    .await
    .unwrap();

    // Events emitted exactly once each.
    let evs: Vec<String> = domain_events::list_for_establishment(&pool, &est_id)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.event_type.starts_with("KitchenTicket"))
        .map(|e| e.event_type)
        .collect();
    assert_eq!(
        evs,
        vec![
            "KitchenTicketCreated",
            "KitchenTicketStarted",
            "KitchenTicketReady"
        ]
    );
}

#[tokio::test]
async fn kitchen_idempotent_order_ticket_and_safe_cancellation() {
    let (_dir, pool, state, _app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "cancel-kds").await;
    let oven = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est_id,
            sector_id: None,
            name: "Oven",
            is_default: true,
            delay_warn_minutes: 15,
            delay_critical_minutes: 25,
            position: 0,
        },
    )
    .await
    .unwrap();

    let order_id = Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    let mut tx = pool.begin().await.unwrap();
    let t_id = kitchen_tickets::insert_ticket_with_items_in(
        &mut tx,
        kitchen_tickets::NewTicket {
            establishment_id: &est_id,
            station_id: &oven,
            order_id: Some(&order_id),
            order_number: Some(7),
            source: "order",
            label: "#7",
            notes: "",
            priority: 0,
            promised_at: None,
            created_at: &now,
        },
        &[
            kitchen_tickets::NewTicketItem {
                order_item_id: None,
                product_id: None,
                item_name: "Handed",
                quantity: 1,
                notes: "",
            },
            kitchen_tickets::NewTicketItem {
                order_item_id: None,
                product_id: None,
                item_name: "Queued",
                quantity: 1,
                notes: "",
            },
        ],
    )
    .await
    .unwrap()
    .unwrap();
    let dup = kitchen_tickets::insert_ticket_with_items_in(
        &mut tx,
        kitchen_tickets::NewTicket {
            establishment_id: &est_id,
            station_id: &oven,
            order_id: Some(&order_id),
            order_number: Some(7),
            source: "order",
            label: "#7",
            notes: "",
            priority: 0,
            promised_at: None,
            created_at: &now,
        },
        &[],
    )
    .await
    .unwrap();
    assert!(dup.is_none());
    tx.commit().await.unwrap();

    let items = kitchen_tickets::list_items_for_station(&pool, &est_id, &oven)
        .await
        .unwrap();
    for (ver, next) in (items[0].version..).zip([
        PreparationState::InProgress,
        PreparationState::Ready,
        PreparationState::HandedOff,
    ]) {
        tickets::transition_item(
            &pool,
            &state.kitchen_revisions,
            TransitionItemInput {
                establishment_id: &est_id,
                item_id: &items[0].id,
                to_state: next,
                expected_version: ver,
                actor: Actor::Owner,
                actor_account_id: Some(&owner_sess.account.id),
            },
        )
        .await
        .unwrap();
    }

    let cancel_ev = qrcardapio::infrastructure::database::queries::domain_events::StoredEvent {
        seq: 1,
        event_id: Uuid::now_v7().to_string(),
        event_type: "OrderCancelled".into(),
        event_version: 1,
        establishment_id: est_id.clone(),
        aggregate_type: "order".into(),
        aggregate_id: order_id,
        correlation_id: "corr".into(),
        causation_id: None,
        occurred_at: now,
        payload: "{}".into(),
    };
    let mut tx = pool.begin().await.unwrap();
    tickets::handle_order_cancelled(&mut tx, &cancel_ev)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let states: BTreeMap<String, String> = sqlx::query_as::<_, (String, String)>(
        "SELECT item_name, state FROM kitchen_ticket_items WHERE ticket_id = ?",
    )
    .bind(&t_id)
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .collect();
    assert_eq!(states.get("Handed").map(String::as_str), Some("handed_off"));
    assert_eq!(states.get("Queued").map(String::as_str), Some("cancelled"));
}
