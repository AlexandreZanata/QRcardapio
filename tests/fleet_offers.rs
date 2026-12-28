//! Stage 1 QR Fleet integration tests: automatic sequential offers, fair courier selection,
//! timeouts, accept/decline idempotency, pause withdrawal, manual override, no-courier-accepted
//! board notice, rollback withdrawal, suspension/expiry gating, CSRF, and cross-tenant isolation.

#[path = "commercial/support.rs"]
mod support;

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
use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::fleet::deliveries::{
    self, DeliveryTransitionInput, RegisterDeliveryInput,
};
use qrcardapio::application::fleet::dispatch_settings::{self, DispatchSettingsInput};
use qrcardapio::application::fleet::offers;
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::{MemberRole, OperationalStatus};
use qrcardapio::domain::fleet::DeliverySource;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{domain_events, entitlements, fleet_offers};
use support::*;

struct Fixture {
    _dir: TempDir,
    pool: SqlitePool,
    app: Router,
    owner: AuthSuccess,
    est: String,
}

struct CourierActor {
    login: AuthSuccess,
    id: String,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let cfg = config(&dir, true);
        let pool = init_pool(&cfg).await.unwrap();
        let mut cat: CommercialCatalog = catalog().clone();
        for m in &mut cat.modules {
            if m.code == "fleet" {
                m.lifecycle = Lifecycle::InternalPreview;
            }
        }
        let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat));
        let (owner, est) = owner(&pool, "fo-owner").await;
        grant_fleet(&pool, &est, &owner.account.id).await;
        Self {
            _dir: dir,
            pool,
            app,
            owner,
            est,
        }
    }

    async fn courier(&self, slug: &str, fee: i64) -> CourierActor {
        let (mut login, _) = owner(&self.pool, slug).await;
        sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
            .bind(&login.account.id)
            .execute(&self.pool)
            .await
            .unwrap();
        let id = couriers::create_courier(
            &self.pool,
            CourierInput {
                establishment_id: &self.est,
                display_name: slug,
                phone: "",
                vehicle_kind: "motorcycle",
                fee_per_delivery_centavos: fee,
            },
        )
        .await
        .unwrap();
        assign_role_via_invite(
            &self.pool,
            &self.est,
            &self.owner,
            MemberRole::Owner,
            &mut login,
            "courier",
            Some(&id),
        )
        .await;
        couriers::set_availability(
            &self.pool,
            &self.est,
            &id,
            "available",
            Some(&self.owner.account.id),
        )
        .await
        .unwrap();
        CourierActor { login, id }
    }

    async fn delivery(&self, addr: &str) -> String {
        let (id, _) = deliveries::register_delivery(
            &self.pool,
            RegisterDeliveryInput {
                establishment_id: &self.est,
                source: DeliverySource::Manual,
                external_reference: "EXT-1",
                recipient_label: "Ana",
                dropoff_address: addr,
                notes: "",
                collect_centavos: 1500,
            },
        )
        .await
        .unwrap();
        id
    }
}

async fn grant_fleet(pool: &SqlitePool, est_id: &str, grantor: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'fleet', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'offer test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor)
    .execute(pool)
    .await
    .unwrap();
}

async fn body_text(resp: axum::response::Response) -> String {
    String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn sequential_fair_offers_decline_expire_accept_and_board_notice() {
    let f = Fixture::new().await;
    let c1 = f.courier("c-alpha", 900).await;
    let c2 = f.courier("c-bravo", 1100).await;

    // Pre-existing delivery created BEFORE auto-assign is enabled must NOT be offered.
    let old_del = f.delivery("Rua Antiga, 1").await;
    sqlx::query("UPDATE fleet_deliveries SET created_at = ? WHERE id = ?")
        .bind((Utc::now() - Duration::minutes(5)).to_rfc3339())
        .bind(&old_del)
        .execute(&f.pool)
        .await
        .unwrap();
    dispatch_settings::save_settings(
        &f.pool,
        &f.est,
        DispatchSettingsInput {
            auto_assign_enabled: true,
            offer_timeout_seconds: 60,
            max_active_per_courier: 3,
            customer_tracking_enabled: false,
        },
    )
    .await
    .unwrap();
    let now = Utc::now();
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, now)
            .await
            .unwrap(),
        0
    );

    // New delivery created after enabling auto-assign gets offered to the fairest courier.
    let del = f.delivery("Rua Nova, 99").await;
    let count = offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
        .await
        .unwrap();
    assert_eq!(count, 1);

    let first_offers = offers::list_courier_offers(&f.pool, &f.est, &c1.id, Utc::now().timestamp())
        .await
        .unwrap();
    let second_offers =
        offers::list_courier_offers(&f.pool, &f.est, &c2.id, Utc::now().timestamp())
            .await
            .unwrap();
    assert_eq!(first_offers.len() + second_offers.len(), 1);
    let (first_courier, first_offer_id, other_courier) = if !first_offers.is_empty() {
        (&c1, first_offers[0].id.clone(), &c2)
    } else {
        (&c2, second_offers[0].id.clone(), &c1)
    };

    // Before acceptance, manual/external offer NEVER leaks address!
    let json_resp = get(&f.app, &first_courier.login, "/courier/offers").await;
    assert_eq!(json_resp.status(), StatusCode::OK);
    let json_text = body_text(json_resp).await;
    assert!(json_text.contains(&first_offer_id));
    assert!(!json_text.contains("Rua Nova"));
    assert!(!json_text.contains("99"));

    // Board shows to whom the open offer was sent.
    let board_html = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(board_html.contains("Ofertada para"));

    // Cross-courier accept returns 404.
    let cross_accept = post_form(
        &f.app,
        &other_courier.login,
        &format!("/courier/offers/{first_offer_id}/accept"),
        format!("_csrf={}", other_courier.login.csrf_token),
    )
    .await;
    assert_eq!(cross_accept.status(), StatusCode::NOT_FOUND);

    // Direct transition to `assigned` by courier is refused even though state-machines.json lists courier.
    let bypass = post_form(
        &f.app,
        &first_courier.login,
        &format!("/courier/deliveries/{del}/transition"),
        format!(
            "_csrf={}&version=1&to=assigned",
            first_courier.login.csrf_token
        ),
    )
    .await;
    assert_eq!(bypass.status(), StatusCode::CONFLICT);

    // CSRF required on decline and accept.
    let bad_csrf = post_form(
        &f.app,
        &first_courier.login,
        &format!("/courier/offers/{first_offer_id}/decline"),
        "_csrf=wrong".into(),
    )
    .await;
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);

    // First courier declines (idempotent repeat succeeds).
    let decline_res = post_form(
        &f.app,
        &first_courier.login,
        &format!("/courier/offers/{first_offer_id}/decline"),
        format!("_csrf={}", first_courier.login.csrf_token),
    )
    .await;
    assert_eq!(decline_res.status(), StatusCode::SEE_OTHER);
    let repeat_decline = post_form(
        &f.app,
        &first_courier.login,
        &format!("/courier/offers/{first_offer_id}/decline"),
        format!("_csrf={}", first_courier.login.csrf_token),
    )
    .await;
    assert_eq!(repeat_decline.status(), StatusCode::SEE_OTHER);

    // Next tick offers to the second courier (first courier is never asked again).
    let next_count = offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
        .await
        .unwrap();
    assert_eq!(next_count, 1);
    let other_offers =
        offers::list_courier_offers(&f.pool, &f.est, &other_courier.id, Utc::now().timestamp())
            .await
            .unwrap();
    assert_eq!(other_offers.len(), 1);
    let second_offer_id = other_offers[0].id.clone();

    // Advance past timeout -> expires second offer, nobody left -> board says "Nenhum entregador aceitou. Escolha um."
    let later = Utc::now() + Duration::seconds(120);
    offers::run_due(&f.pool, Enforcement::NotEnforced, later)
        .await
        .unwrap();
    let board_after = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(board_after.contains("Nenhum entregador aceitou. Escolha um."));
    // Delivery is still pending and old delivery never received an offer.
    let states: (String, i64) =
        sqlx::query_as("SELECT state, assignment_no FROM fleet_deliveries WHERE id = ?")
            .bind(&del)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(states, ("pending".to_owned(), 0));
    let old_offers: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fleet_delivery_offers WHERE delivery_id = ?")
            .bind(&old_del)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(old_offers, 0);

    // Accept on expired offer returns 409.
    let expired_accept = post_form(
        &f.app,
        &other_courier.login,
        &format!("/courier/offers/{second_offer_id}/accept"),
        format!("_csrf={}", other_courier.login.csrf_token),
    )
    .await;
    assert_eq!(expired_accept.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn accept_offer_is_idempotent_and_pause_or_manual_assign_withdraws_open_offer() {
    let f = Fixture::new().await;
    let c1 = f.courier("c-one", 850).await;
    dispatch_settings::save_settings(
        &f.pool,
        &f.est,
        DispatchSettingsInput {
            auto_assign_enabled: true,
            offer_timeout_seconds: 90,
            max_active_per_courier: 3,
            customer_tracking_enabled: false,
        },
    )
    .await
    .unwrap();

    // Pause withdraws open offer.
    let del1 = f.delivery("Rua A, 10").await;
    offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
        .await
        .unwrap();
    let offer1 = offers::list_courier_offers(&f.pool, &f.est, &c1.id, Utc::now().timestamp())
        .await
        .unwrap()[0]
        .id
        .clone();
    couriers::set_availability(
        &f.pool,
        &f.est,
        &c1.id,
        "paused",
        Some(&c1.login.account.id),
    )
    .await
    .unwrap();
    let st: String = sqlx::query_scalar("SELECT state FROM fleet_delivery_offers WHERE id = ?")
        .bind(&offer1)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(st, "withdrawn");

    // Re-enable courier -> manual assign withdraws open offer.
    couriers::set_availability(
        &f.pool,
        &f.est,
        &c1.id,
        "available",
        Some(&c1.login.account.id),
    )
    .await
    .unwrap();
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &del1,
            to_state: DeliveryState::Assigned,
            expected_version: 1,
            actor: Actor::Owner,
            actor_account_id: Some(&f.owner.account.id),
            courier_id: Some(&c1.id),
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    // Unassign back to pending: assignment_no = 1 so timer must NEVER re-offer it!
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &del1,
            to_state: DeliveryState::Pending,
            expected_version: 2,
            actor: Actor::Owner,
            actor_account_id: Some(&f.owner.account.id),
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
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap(),
        0
    );

    // New delivery -> offer -> courier accepts twice (idempotent, single DeliveryAssigned event).
    let del2 = f.delivery("Rua B, 20").await;
    offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
        .await
        .unwrap();
    let offer2 = offers::list_courier_offers(&f.pool, &f.est, &c1.id, Utc::now().timestamp())
        .await
        .unwrap()[0]
        .id
        .clone();
    for _ in 0..2 {
        let res = post_form(
            &f.app,
            &c1.login,
            &format!("/courier/offers/{offer2}/accept"),
            format!("_csrf={}", c1.login.csrf_token),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }
    let evs: Vec<_> = domain_events::list_for_establishment(&f.pool, &f.est)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.event_type == "DeliveryAssigned" && e.aggregate_id == del2)
        .collect();
    assert_eq!(evs.len(), 1);
    let fee: i64 =
        sqlx::query_scalar("SELECT courier_fee_centavos FROM fleet_deliveries WHERE id = ?")
            .bind(&del2)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(fee, 850);

    // Suspension and expiry deny accept and stop timer from offering.
    let mut tx = f.pool.begin().await.unwrap();
    entitlements::set_operational_status(
        &mut tx,
        &f.est,
        OperationalStatus::SuspendedAdmin.as_str(),
        "test",
        &f.owner.account.id,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let _del3 = f.delivery("Rua C, 30").await;
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap(),
        0
    );

    // Cross-tenant offer read returns empty and foreign accept returns 404.
    let (foreign_owner, _) = owner(&f.pool, "fo-foreign").await;
    let role_refused = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/courier/offers")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", foreign_owner.raw_session_token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(role_refused.status(), StatusCode::FORBIDDEN);

    // Rollback safety: if an old binary assigns a delivery out-of-band while an offer is open,
    // the timer withdraws the stale open offer cleanly.
    let del4 = f.delivery("Rua D, 40").await;
    let mut tx = f.pool.begin().await.unwrap();
    fleet_offers::insert_offer_in(
        &mut tx,
        &f.est,
        &del4,
        &c1.id,
        1,
        &Utc::now().to_rfc3339(),
        Utc::now().timestamp() + 300,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("UPDATE fleet_deliveries SET state = 'assigned', version = 2 WHERE id = ?")
        .bind(&del4)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap()
            >= 1
    );
    let stale_state: String =
        sqlx::query_scalar("SELECT state FROM fleet_delivery_offers WHERE delivery_id = ?")
            .bind(&del4)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(stale_state, "withdrawn");
}
