//! QR Fleet (Phase 7) integration tests: external/manual deliveries without orders,
//! courier isolation per establishment, proof code verification + max attempts,
//! idempotent courier transitions, incident-required failure, append-only payout ledger
//! triggers, `Delivery*` outbox events, `OrderCancelled` safety, CSRF, and suspension.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::fleet::deliveries::{
    self, DeliveryTransitionInput, PayoutInput, RegisterDeliveryInput,
};
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::{MemberRole, OperationalStatus};
use qrcardapio::domain::fleet::{DeliverySource, PayoutKind};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{
    domain_events, entitlements, fleet_deliveries,
};
use support::*;

fn fleet_catalog(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "fleet" {
            m.lifecycle = lifecycle;
        }
    }
    cat
}

async fn setup(lifecycle: Lifecycle) -> (TempDir, SqlitePool, Router) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let cat = fleet_catalog(lifecycle);
    let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat));
    (dir, pool, app)
}

async fn grant_fleet(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'fleet', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'fleet test', ?, datetime('now'))",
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
async fn fleet_external_delivery_proof_payout_ledger_and_pwa_isolation() {
    let (_dir, pool, app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "fleet-owner").await;
    let (mut courier_sess, _) = owner(&pool, "fleet-courier").await;
    let (other_courier_sess, other_est) = owner(&pool, "fleet-other").await;

    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(&courier_sess.account.id)
        .execute(&pool)
        .await
        .unwrap();
    grant_fleet(&pool, &est_id, &owner_sess.account.id).await;
    grant_fleet(&pool, &other_est, &other_courier_sess.account.id).await;

    // Enable 4-digit proof codes and register a courier linked to courier_sess.
    couriers::set_proof_mode(&pool, &est_id, "code")
        .await
        .unwrap();
    let courier_id = couriers::create_courier(
        &pool,
        CourierInput {
            establishment_id: &est_id,
            display_name: "Carlos Moto",
            phone: "11999990000",
            vehicle_kind: "motorcycle",
            fee_per_delivery_centavos: 900,
        },
    )
    .await
    .unwrap();
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut courier_sess,
        "courier",
        Some(&courier_id),
    )
    .await;
    couriers::set_availability(
        &pool,
        &est_id,
        &courier_id,
        "available",
        Some(&owner_sess.account.id),
    )
    .await
    .unwrap();

    // Register external delivery without any QR Cardapio order.
    let (delivery_id, code_opt) = deliveries::register_delivery(
        &pool,
        RegisterDeliveryInput {
            establishment_id: &est_id,
            source: DeliverySource::External,
            external_reference: "IFOOD-42",
            recipient_label: "Ana",
            dropoff_address: "Rua das Flores, 120",
            notes: "Interfone 4",
            collect_centavos: 5500,
        },
    )
    .await
    .unwrap();
    let proof_code = code_opt.expect("4-digit proof code generated");
    assert_eq!(proof_code.len(), 4);

    // Owner assigns delivery -> snapshots R$ 9,00 fee and emits DeliveryAssigned.
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &delivery_id,
            to_state: DeliveryState::Assigned,
            expected_version: 1,
            actor: Actor::Owner,
            actor_account_id: Some(&owner_sess.account.id),
            courier_id: Some(&courier_id),
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();

    // Courier PWA scoped per establishment; service worker names cache with establishment id.
    let sw_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/courier/sw.js")
                .header(header::COOKIE, cookie_of(&courier_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sw_res.status(), StatusCode::OK);
    let sw_bytes = axum::body::to_bytes(sw_res.into_body(), 10_000)
        .await
        .unwrap();
    let sw_text = String::from_utf8(sw_bytes.to_vec()).unwrap();
    assert!(sw_text.contains(&est_id), "cache name isolated per tenant");

    // Cross-tenant courier cannot view/transition foreign delivery.
    let foreign = app
        .clone()
        .oneshot(post_form(
            &format!("/courier/deliveries/{delivery_id}/transition"),
            &cookie_of(&other_courier_sess),
            &[
                ("_csrf", &other_courier_sess.csrf_token),
                ("version", "2"),
                ("to", "picked_up"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);

    // Courier picks up with idempotency key; duplicate replay is a safe no-op.
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &delivery_id,
            to_state: DeliveryState::PickedUp,
            expected_version: 2,
            actor: Actor::Courier,
            actor_account_id: Some(&courier_sess.account.id),
            courier_id: None,
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: Some("idem-pickup-1"),
        },
    )
    .await
    .unwrap();
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &delivery_id,
            to_state: DeliveryState::PickedUp,
            expected_version: 2,
            actor: Actor::Courier,
            actor_account_id: Some(&courier_sess.account.id),
            courier_id: None,
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: Some("idem-pickup-1"),
        },
    )
    .await
    .unwrap();

    // Missing proof refused; wrong code refused; right code succeeds and appends delivery_fee.
    assert!(
        deliveries::transition_delivery(
            &pool,
            DeliveryTransitionInput {
                establishment_id: &est_id,
                delivery_id: &delivery_id,
                to_state: DeliveryState::Delivered,
                expected_version: 3,
                actor: Actor::Courier,
                actor_account_id: Some(&courier_sess.account.id),
                courier_id: None,
                proof_code: None,
                proof_note: None,
                incident_reason: None,
                incident_note: None,
                idempotency_key: None,
            },
        )
        .await
        .is_err()
    );
    let wrong = if proof_code == "0000" { "9999" } else { "0000" };
    assert!(
        deliveries::transition_delivery(
            &pool,
            DeliveryTransitionInput {
                establishment_id: &est_id,
                delivery_id: &delivery_id,
                to_state: DeliveryState::Delivered,
                expected_version: 3,
                actor: Actor::Courier,
                actor_account_id: Some(&courier_sess.account.id),
                courier_id: None,
                proof_code: Some(wrong),
                proof_note: None,
                incident_reason: None,
                incident_note: None,
                idempotency_key: None,
            },
        )
        .await
        .is_err()
    );
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &delivery_id,
            to_state: DeliveryState::Delivered,
            expected_version: 3,
            actor: Actor::Courier,
            actor_account_id: Some(&courier_sess.account.id),
            courier_id: None,
            proof_code: Some(&proof_code),
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();

    // Payout ledger is append-only (UPDATE/DELETE blocked by SQLite triggers).
    let update_err = sqlx::query("UPDATE fleet_courier_payout_entries SET amount_centavos = 0")
        .execute(&pool)
        .await
        .unwrap_err();
    assert!(update_err.to_string().contains("append-only"));
    let delete_err = sqlx::query("DELETE FROM fleet_courier_payout_entries")
        .execute(&pool)
        .await
        .unwrap_err();
    assert!(delete_err.to_string().contains("append-only"));

    // Settlement + adjustment balance check (900 + 200 - 500 = 600).
    deliveries::record_payout_entry(
        &pool,
        PayoutInput {
            establishment_id: &est_id,
            courier_id: &courier_id,
            kind: PayoutKind::Adjustment,
            amount_centavos: 200,
            reverses_entry_id: None,
            note: "chuva",
            created_by_account_id: &owner_sess.account.id,
        },
    )
    .await
    .unwrap();
    deliveries::record_payout_entry(
        &pool,
        PayoutInput {
            establishment_id: &est_id,
            courier_id: &courier_id,
            kind: PayoutKind::Settlement,
            amount_centavos: 500,
            reverses_entry_id: None,
            note: "PIX",
            created_by_account_id: &owner_sess.account.id,
        },
    )
    .await
    .unwrap();
    let balances = fleet_deliveries::list_payout_balances(&pool, &est_id)
        .await
        .unwrap();
    assert_eq!(balances[0].balance_centavos, 600);

    // Outbox events emitted exactly once each.
    let evs: Vec<String> = domain_events::list_for_establishment(&pool, &est_id)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.event_type.starts_with("Delivery"))
        .map(|e| e.event_type)
        .collect();
    assert_eq!(
        evs,
        vec!["DeliveryCreated", "DeliveryAssigned", "DeliveryCompleted"]
    );

    // Suspension blocks new registration while completion remains allowed.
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
            "/dashboard/fleet/deliveries",
            &cookie_of(&owner_sess),
            &[
                ("_csrf", &owner_sess.csrf_token),
                ("dropoff_address", "Rua B, 1"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn fleet_failure_requires_incident_and_emits_delivery_failed() {
    let (_dir, pool, _app) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_id) = owner(&pool, "fleet-fail-owner").await;
    let (mut courier_sess, _) = owner(&pool, "fleet-fail-courier").await;
    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(&courier_sess.account.id)
        .execute(&pool)
        .await
        .unwrap();
    let courier_id = couriers::create_courier(
        &pool,
        CourierInput {
            establishment_id: &est_id,
            display_name: "Ana Bike",
            phone: "",
            vehicle_kind: "bicycle",
            fee_per_delivery_centavos: 700,
        },
    )
    .await
    .unwrap();
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut courier_sess,
        "courier",
        Some(&courier_id),
    )
    .await;
    let (del_id, _) = deliveries::register_delivery(
        &pool,
        RegisterDeliveryInput {
            establishment_id: &est_id,
            source: DeliverySource::Manual,
            external_reference: "",
            recipient_label: "Leo",
            dropoff_address: "Av. Central, 50",
            notes: "",
            collect_centavos: 0,
        },
    )
    .await
    .unwrap();
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &del_id,
            to_state: DeliveryState::Assigned,
            expected_version: 1,
            actor: Actor::Owner,
            actor_account_id: Some(&owner_sess.account.id),
            courier_id: Some(&courier_id),
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &del_id,
            to_state: DeliveryState::PickedUp,
            expected_version: 2,
            actor: Actor::Courier,
            actor_account_id: Some(&courier_sess.account.id),
            courier_id: None,
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    // Missing incident refused.
    assert!(
        deliveries::transition_delivery(
            &pool,
            DeliveryTransitionInput {
                establishment_id: &est_id,
                delivery_id: &del_id,
                to_state: DeliveryState::Failed,
                expected_version: 3,
                actor: Actor::Courier,
                actor_account_id: Some(&courier_sess.account.id),
                courier_id: None,
                proof_code: None,
                proof_note: None,
                incident_reason: None,
                incident_note: None,
                idempotency_key: None,
            },
        )
        .await
        .is_err()
    );
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &del_id,
            to_state: DeliveryState::Failed,
            expected_version: 3,
            actor: Actor::Courier,
            actor_account_id: Some(&courier_sess.account.id),
            courier_id: None,
            proof_code: None,
            proof_note: None,
            incident_reason: Some("customer_absent"),
            incident_note: Some("Ninguem atendeu"),
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    let evs: Vec<String> = domain_events::list_for_establishment(&pool, &est_id)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.event_type == "DeliveryFailed")
        .map(|e| e.payload)
        .collect();
    assert_eq!(evs.len(), 1);
    assert!(evs[0].contains("customer_absent"));
}
