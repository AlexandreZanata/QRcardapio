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

    /// Another establishment in the same database, created later, so with a greater id.
    async fn next_establishment(&self, slug: &str) -> Self {
        let (owner, est) = owner(&self.pool, slug).await;
        grant_fleet(&self.pool, &est, &owner.account.id).await;
        Self {
            _dir: TempDir::new().unwrap(),
            pool: self.pool.clone(),
            app: self.app.clone(),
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
    let payload: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    let offer_obj = payload["offers"][0].as_object().unwrap();
    let mut keys: Vec<&str> = offer_obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "expires_at_unix",
            "fee_centavos",
            "fee_formatted",
            "id",
            "neighborhood",
            "seconds_left",
            "source"
        ]
    );
    assert_eq!(offer_obj["id"], first_offer_id);
    assert_eq!(offer_obj["neighborhood"], "");
    assert!(!json_text.contains("Rua Nova"));

    // Board shows to whom the open offer was sent with i18n args and server timestamp.
    let board_html = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(board_html.contains("Ofertada para"));
    assert!(board_html.contains("data-i18n=\"fleet.offers.offered_to\""));
    assert!(board_html.contains("data-i18n-args="));
    assert!(board_html.contains("data-board-offer-expires="));
    assert!(board_html.contains("data-server-now="));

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

    // First courier declines (idempotent repeat succeeds) and flash renders on /courier.
    let decline_res = post_form(
        &f.app,
        &first_courier.login,
        &format!("/courier/offers/{first_offer_id}/decline"),
        format!("_csrf={}", first_courier.login.csrf_token),
    )
    .await;
    assert_eq!(decline_res.status(), StatusCode::SEE_OTHER);
    let flash_cookie = decline_res
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let pwa_after_decline = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/courier")
                .header(
                    header::COOKIE,
                    format!(
                        "qr_session={}; {flash_cookie}",
                        first_courier.login.raw_session_token
                    ),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let pwa_after_text = body_text(pwa_after_decline).await;
    assert!(pwa_after_text.contains("Oferta recusada."));
    assert!(pwa_after_text.contains("stopped"));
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

    // Accept on expired offer returns 409 and links back to /courier.
    let expired_accept = post_form(
        &f.app,
        &other_courier.login,
        &format!("/courier/offers/{second_offer_id}/accept"),
        format!("_csrf={}", other_courier.login.csrf_token),
    )
    .await;
    assert_eq!(expired_accept.status(), StatusCode::CONFLICT);
    let err_html = body_text(expired_accept).await;
    assert!(err_html.contains("href=\"/courier\""), "{err_html}");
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

    // Create an open offer for del3 so suspension, grant expiry, and foreign courier accept
    // are exercised directly against POST /courier/offers/{id}/accept.
    let del3 = f.delivery("Rua C, 30").await;
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap(),
        1
    );
    let offer3 = offers::list_courier_offers(&f.pool, &f.est, &c1.id, Utc::now().timestamp())
        .await
        .unwrap()[0]
        .id
        .clone();

    // Suspension denies accept (403), leaves delivery pending (assignment_no = 0), and stops timer.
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
    let suspended_accept = post_form(
        &f.app,
        &c1.login,
        &format!("/courier/offers/{offer3}/accept"),
        format!("_csrf={}", c1.login.csrf_token),
    )
    .await;
    assert_eq!(suspended_accept.status(), StatusCode::FORBIDDEN);
    let st3: (String, i64) =
        sqlx::query_as("SELECT state, assignment_no FROM fleet_deliveries WHERE id = ?")
            .bind(&del3)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(st3, ("pending".to_owned(), 0));
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap(),
        0
    );

    // Restore operational status, then end the internal_preview grant -> accept denied (403).
    let mut tx = f.pool.begin().await.unwrap();
    entitlements::set_operational_status(
        &mut tx,
        &f.est,
        OperationalStatus::Active.as_str(),
        "restore",
        &f.owner.account.id,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query(
        "UPDATE entitlement_grants SET starts_on = date('now', '-5 day'), ends_on = date('now', '-1 day') WHERE establishment_id = ?",
    )
        .bind(&f.est)
        .execute(&f.pool)
        .await
        .unwrap();
    let expired_grant_accept = post_form(
        &f.app,
        &c1.login,
        &format!("/courier/offers/{offer3}/accept"),
        format!("_csrf={}", c1.login.csrf_token),
    )
    .await;
    assert_eq!(expired_grant_accept.status(), StatusCode::FORBIDDEN);
    let st3_after_grant: (String, i64) =
        sqlx::query_as("SELECT state, assignment_no FROM fleet_deliveries WHERE id = ?")
            .bind(&del3)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(st3_after_grant, ("pending".to_owned(), 0));
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap(),
        0
    );

    // Restore grant for foreign-courier and rollback checks.
    sqlx::query(
        "UPDATE entitlement_grants SET ends_on = date('now', '+30 day') WHERE establishment_id = ?",
    )
    .bind(&f.est)
    .execute(&f.pool)
    .await
    .unwrap();

    // Non-courier role gets 403 on /courier/offers; courier of another establishment gets 404 on accept.
    let (foreign_owner, foreign_est) = owner(&f.pool, "fo-foreign").await;
    grant_fleet(&f.pool, &foreign_est, &foreign_owner.account.id).await;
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

    let (mut foreign_courier_login, _) = owner(&f.pool, "fo-foreign-courier").await;
    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(&foreign_courier_login.account.id)
        .execute(&f.pool)
        .await
        .unwrap();
    let foreign_courier_id = couriers::create_courier(
        &f.pool,
        CourierInput {
            establishment_id: &foreign_est,
            display_name: "Foreign",
            phone: "",
            vehicle_kind: "motorcycle",
            fee_per_delivery_centavos: 900,
        },
    )
    .await
    .unwrap();
    assign_role_via_invite(
        &f.pool,
        &foreign_est,
        &foreign_owner,
        MemberRole::Owner,
        &mut foreign_courier_login,
        "courier",
        Some(&foreign_courier_id),
    )
    .await;
    let foreign_accept = post_form(
        &f.app,
        &foreign_courier_login,
        &format!("/courier/offers/{offer3}/accept"),
        format!("_csrf={}", foreign_courier_login.csrf_token),
    )
    .await;
    assert_eq!(foreign_accept.status(), StatusCode::NOT_FOUND);
    let st3_after_foreign: (String, i64) =
        sqlx::query_as("SELECT state, assignment_no FROM fleet_deliveries WHERE id = ?")
            .bind(&del3)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(st3_after_foreign, ("pending".to_owned(), 0));

    // Close offer3 so c1 can receive the rollback-safety test offer on del4.
    let mut tx = f.pool.begin().await.unwrap();
    fleet_offers::withdraw_open_offers_for_delivery_in(
        &mut tx,
        &f.est,
        &del3,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Rollback safety: if an old binary assigns a delivery out-of-band while an offer is open,
    // the timer withdraws the stale open offer cleanly.
    let del4 = f.delivery("Rua D, 40").await;
    let mut tx = f.pool.begin().await.unwrap();
    let inserted = fleet_offers::insert_offer_in(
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
    assert!(inserted);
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

#[tokio::test]
async fn completed_order_stops_offers_notices_and_withdraws_on_accept() {
    let f = Fixture::new().await;
    let c1 = f.courier("c-ord", 900).await;
    dispatch_settings::save_settings(
        &f.pool,
        &f.est,
        DispatchSettingsInput {
            auto_assign_enabled: true,
            offer_timeout_seconds: 120,
            max_active_per_courier: 3,
            customer_tracking_enabled: false,
        },
    )
    .await
    .unwrap();

    let order_id = Uuid::now_v7().to_string();
    let now_iso = Utc::now().to_rfc3339();
    let today = Utc::now().format("%Y-%m-%d").to_string();
    sqlx::query(
        "INSERT INTO catalog_snapshots (
            establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current
         ) VALUES (?, 'storefront', 1, ?, '{}', ?, 1)",
    )
    .bind(&f.est)
    .bind("0".repeat(64))
    .bind(&now_iso)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO orders (
            id, establishment_id, public_id, order_number, business_date,
            channel, catalog_channel, fulfillment, state, version, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at, ready_at
         ) VALUES (?, ?, ?, 77, ?, 'delivery', 'storefront', 'delivery', 'ready', 1, 1,
                   2000, 0, 500, 2500, ?, ?, ?, ?)",
    )
    .bind(&order_id)
    .bind(&f.est)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(&today)
    .bind(&now_iso)
    .bind(&now_iso)
    .bind(&now_iso)
    .bind(&now_iso)
    .execute(&f.pool)
    .await
    .unwrap();
    let del_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO fleet_deliveries (
            id, establishment_id, source, order_id, external_reference, recipient_label,
            dropoff_address, notes, collect_centavos, state, proof_required, version, created_at, updated_at
         ) VALUES (?, ?, 'order', ?, '', '', 'Rua Pedido, 1', '', 2500, 'pending', 0, 1, ?, ?)",
    )
    .bind(&del_id)
    .bind(&f.est)
    .bind(&order_id)
    .bind(&now_iso)
    .bind(&now_iso)
    .execute(&f.pool)
    .await
    .unwrap();

    // Offer created while order is `ready`.
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap(),
        1
    );
    let offer_id = offers::list_courier_offers(&f.pool, &f.est, &c1.id, Utc::now().timestamp())
        .await
        .unwrap()[0]
        .id
        .clone();

    // Staff manually complete the order (`ready -> completed`).
    sqlx::query("UPDATE orders SET state = 'completed' WHERE id = ?")
        .bind(&order_id)
        .execute(&f.pool)
        .await
        .unwrap();

    // Hidden from courier offer list and skipped by board notice.
    assert!(
        offers::list_courier_offers(&f.pool, &f.est, &c1.id, Utc::now().timestamp())
            .await
            .unwrap()
            .is_empty()
    );
    let board_html = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(!board_html.contains("Nenhum entregador aceitou"));
    assert!(!board_html.contains("Nenhum entregador disponível"));

    // Accept inside transaction withdraws the offer and returns 409.
    let accept_res = post_form(
        &f.app,
        &c1.login,
        &format!("/courier/offers/{offer_id}/accept"),
        format!("_csrf={}", c1.login.csrf_token),
    )
    .await;
    assert_eq!(accept_res.status(), StatusCode::CONFLICT);
    let offer_state: String =
        sqlx::query_scalar("SELECT state FROM fleet_delivery_offers WHERE id = ?")
            .bind(&offer_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(offer_state, "withdrawn");

    // Second completed order never gets offered by the timer.
    let order2 = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO orders (
            id, establishment_id, public_id, order_number, business_date,
            channel, catalog_channel, fulfillment, state, version, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at, ready_at
         ) VALUES (?, ?, ?, 78, ?, 'delivery', 'storefront', 'delivery', 'completed', 2, 1,
                   2000, 0, 500, 2500, ?, ?, ?, ?)",
    )
    .bind(&order2)
    .bind(&f.est)
    .bind(Uuid::now_v7().simple().to_string())
    .bind(&today)
    .bind(&now_iso)
    .bind(&now_iso)
    .bind(&now_iso)
    .bind(&now_iso)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fleet_deliveries (
            id, establishment_id, source, order_id, external_reference, recipient_label,
            dropoff_address, notes, collect_centavos, state, proof_required, version, created_at, updated_at
         ) VALUES (?, ?, 'order', ?, '', '', 'Rua Pedido, 2', '', 2500, 'pending', 0, 1, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&f.est)
    .bind(&order2)
    .bind(&now_iso)
    .bind(&now_iso)
    .execute(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn board_notices_cover_offline_paused_and_busy_other_offer() {
    let f = Fixture::new().await;
    let c1 = f.courier("c-n1", 800).await;
    couriers::set_availability(
        &f.pool,
        &f.est,
        &c1.id,
        "offline",
        Some(&f.owner.account.id),
    )
    .await
    .unwrap();
    dispatch_settings::save_settings(
        &f.pool,
        &f.est,
        DispatchSettingsInput {
            auto_assign_enabled: true,
            offer_timeout_seconds: 90,
            max_active_per_courier: 1,
            customer_tracking_enabled: false,
        },
    )
    .await
    .unwrap();

    // Case 1: all couriers offline -> no offer was made -> "Nenhum entregador disponível agora."
    let del_a = f.delivery("Rua N, 1").await;
    let board1 = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(
        board1.contains("Nenhum entregador disponível agora. Escolha um."),
        "{board1}"
    );

    // Case 2: only courier becomes available, gets offer, pauses (withdrawn) and resumes -> "Nenhum entregador aceitou."
    couriers::set_availability(
        &f.pool,
        &f.est,
        &c1.id,
        "available",
        Some(&f.owner.account.id),
    )
    .await
    .unwrap();
    assert_eq!(
        offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
            .await
            .unwrap(),
        1
    );
    couriers::set_availability(&f.pool, &f.est, &c1.id, "paused", Some(&f.owner.account.id))
        .await
        .unwrap();
    couriers::set_availability(
        &f.pool,
        &f.est,
        &c1.id,
        "available",
        Some(&f.owner.account.id),
    )
    .await
    .unwrap();
    let board2 = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(
        board2.contains("Nenhum entregador aceitou. Escolha um."),
        "{board2}"
    );

    // Case 3: second courier has an open offer for del_b -> board stays silent for del_a!
    let c2 = f.courier("c-n2", 800).await;
    let del_b = f.delivery("Rua N, 2").await;
    let mut tx = f.pool.begin().await.unwrap();
    fleet_offers::insert_offer_in(
        &mut tx,
        &f.est,
        &del_b,
        &c2.id,
        1,
        &Utc::now().to_rfc3339(),
        Utc::now().timestamp() + 120,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let open_b = offers::list_courier_offers(&f.pool, &f.est, &c2.id, Utc::now().timestamp())
        .await
        .unwrap();
    assert_eq!(open_b.len(), 1);
    assert_eq!(open_b[0].delivery_id, del_b);
    let board3 = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(!board3.contains("Nenhum entregador aceitou. Escolha um."));
    assert!(!board3.contains("Nenhum entregador disponível agora. Escolha um."));

    // Finding 11: if c2 reaches max_active_per_courier (1) while holding open_b, accept withdraws it (409).
    let del_manual = f.delivery("Rua M, 3").await;
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &del_manual,
            to_state: DeliveryState::Assigned,
            expected_version: 1,
            actor: Actor::Owner,
            actor_account_id: Some(&f.owner.account.id),
            courier_id: Some(&c2.id),
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    let overloaded_accept = post_form(
        &f.app,
        &c2.login,
        &format!("/courier/offers/{}/accept", open_b[0].id),
        format!("_csrf={}", c2.login.csrf_token),
    )
    .await;
    assert_eq!(overloaded_accept.status(), StatusCode::CONFLICT);
    let b_state: String =
        sqlx::query_scalar("SELECT state FROM fleet_delivery_offers WHERE id = ?")
            .bind(&open_b[0].id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(b_state, "withdrawn");
    let _ = del_a;
}

#[tokio::test]
async fn settings_validate_after_auth_and_atomically_and_timer_isolates_bad_tenant() {
    let f = Fixture::new().await;
    couriers::set_proof_mode(&f.pool, &f.est, "code")
        .await
        .unwrap();

    // Finding 16: waiter gets 403 even with non-numeric timeout/max fields.
    let (mut waiter, _) = owner(&f.pool, "fo-waiter").await;
    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(&waiter.account.id)
        .execute(&f.pool)
        .await
        .unwrap();
    assign_role_via_invite(
        &f.pool,
        &f.est,
        &f.owner,
        MemberRole::Owner,
        &mut waiter,
        "waiter",
        None,
    )
    .await;
    let waiter_res = post_form(
        &f.app,
        &waiter,
        "/dashboard/fleet/settings",
        format!(
            "_csrf={}&proof_mode=none&has_dispatch_settings=1&offer_timeout_seconds=abc&max_active_per_courier=xyz",
            waiter.csrf_token
        ),
    )
    .await;
    assert_eq!(waiter_res.status(), StatusCode::FORBIDDEN);

    // Finding 15: invalid timeout rejects WITHOUT modifying proof_mode.
    let bad_settings = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/settings",
        format!(
            "_csrf={}&proof_mode=none&has_dispatch_settings=1&offer_timeout_seconds=10&max_active_per_courier=3",
            f.owner.csrf_token
        ),
    )
    .await;
    assert_eq!(bad_settings.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let err_html = body_text(bad_settings).await;
    assert!(err_html.contains("30 e 600 segundos"), "{err_html}");
    assert_eq!(
        couriers::get_proof_mode(&f.pool, &f.est)
            .await
            .unwrap()
            .as_str(),
        "code"
    );

    // Malformed grant date in a broken establishment must NOT block offers in the next one. The
    // timer visits establishments by id, so the broken one has to be the older of the two.
    let bad_est = f.est.clone();
    let good = f.next_establishment("fo-good").await;
    assert!(bad_est < good.est, "the broken establishment comes first");
    let c1 = good.courier("c-iso", 800).await;
    dispatch_settings::save_settings(
        &good.pool,
        &good.est,
        DispatchSettingsInput {
            auto_assign_enabled: true,
            offer_timeout_seconds: 90,
            max_active_per_courier: 3,
            customer_tracking_enabled: false,
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'fleet', 'internal_preview',
                   'not-a-date', 'zzzz', 'corrupt', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&bad_est)
    .bind(&f.owner.account.id)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fleet_dispatch_settings (
            establishment_id, auto_assign_enabled, auto_assign_since,
            offer_timeout_seconds, max_active_per_courier, customer_tracking_enabled, updated_at
         ) VALUES (?, 1, ?, 90, 3, 0, ?)",
    )
    .bind(&bad_est)
    .bind((Utc::now() - Duration::minutes(1)).to_rfc3339())
    .bind(Utc::now().to_rfc3339())
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fleet_deliveries (
            id, establishment_id, source, order_id, external_reference, recipient_label,
            dropoff_address, notes, collect_centavos, state, proof_required, version, created_at, updated_at
         ) VALUES (?, ?, 'manual', NULL, '', '', 'Rua Bad, 1', '', 0, 'pending', 0, 1, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&bad_est)
    .bind(Utc::now().to_rfc3339())
    .bind(Utc::now().to_rfc3339())
    .execute(&f.pool)
    .await
    .unwrap();
    let _good_del = good.delivery("Rua Good, 1").await;
    let created = offers::run_due(&f.pool, Enforcement::NotEnforced, Utc::now())
        .await
        .unwrap();
    assert_eq!(created, 1);
    assert_eq!(
        offers::list_courier_offers(&f.pool, &good.est, &c1.id, Utc::now().timestamp())
            .await
            .unwrap()
            .len(),
        1
    );
}
