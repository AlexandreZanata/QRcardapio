//! Stage 1 QR Fleet integration tests: customer tracking state & first name toggle,
//! storefront order 4-digit proof code (no note bypass, hidden from courier, deleted on finish),
//! separate consumer location consent, next-stop-only rounding & cooldown, ETag & no-store,
//! and Permissions-Policy preserved on storefront routes.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::fleet::deliveries::{self, DeliveryTransitionInput};
use qrcardapio::application::fleet::dispatch_settings::{self, DispatchSettingsInput};
use qrcardapio::application::fleet::locations::{self, CourierLocationStore};
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::events::EventType;
use qrcardapio::domain::fleet::location::CourierCoordinates;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::domain_events::StoredEvent;
use support::*;

struct Fixture {
    _dir: TempDir,
    pool: SqlitePool,
    store: CourierLocationStore,
    app: Router,
    owner: AuthSuccess,
    est: String,
    slug: String,
    courier_login: AuthSuccess,
    courier_id: String,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let cfg = config(&dir, true);
        let pool = init_pool(&cfg).await.unwrap();
        let mut cat: CommercialCatalog = catalog().clone();
        for m in &mut cat.modules {
            if m.code == "fleet" || m.code == "delivery" {
                m.lifecycle = Lifecycle::InternalPreview;
            }
        }
        let state = AppState::new(cfg, pool.clone()).with_commercial_catalog(cat);
        let store = state.courier_locations.clone();
        let app = build_router(state);
        let (owner, est) = owner(&pool, "trk-owner").await;
        let slug: String = sqlx::query_scalar("SELECT slug FROM establishments WHERE id = ?")
            .bind(&est)
            .fetch_one(&pool)
            .await
            .unwrap();
        for module in ["fleet", "delivery"] {
            sqlx::query(
                "INSERT INTO entitlement_grants (
                    id, establishment_id, offer_kind, offer_code, grant_kind,
                    starts_on, ends_on, reason, granted_by_account_id, created_at
                 ) VALUES (?, ?, 'module', ?, 'internal_preview',
                           date('now', '-1 day'), date('now', '+30 day'), 'trk test', ?, datetime('now'))",
            )
            .bind(Uuid::now_v7().to_string())
            .bind(&est)
            .bind(module)
            .bind(&owner.account.id)
            .execute(&pool)
            .await
            .unwrap();
        }
        let (mut courier_login, _) = support::owner(&pool, "trk-courier").await;
        sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
            .bind(&courier_login.account.id)
            .execute(&pool)
            .await
            .unwrap();
        let courier_id = couriers::create_courier(
            &pool,
            CourierInput {
                establishment_id: &est,
                display_name: "Carlos Silva",
                phone: "",
                vehicle_kind: "motorcycle",
                fee_per_delivery_centavos: 800,
            },
        )
        .await
        .unwrap();
        assign_role_via_invite(
            &pool,
            &est,
            &owner,
            MemberRole::Owner,
            &mut courier_login,
            "courier",
            Some(&courier_id),
        )
        .await;
        couriers::set_availability(
            &pool,
            &est,
            &courier_id,
            "available",
            Some(&owner.account.id),
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO catalog_snapshots (
                establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current
             ) VALUES (?, 'storefront', 1, ?, '{}', ?, 1)",
        )
        .bind(&est)
        .bind("0".repeat(64))
        .bind(Utc::now().to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
        Self {
            _dir: dir,
            pool,
            store,
            app,
            owner,
            est,
            slug,
            courier_login,
            courier_id,
        }
    }

    async fn create_ready_order(&self, number: i64, state: &str) -> (String, String, String) {
        let order_id = Uuid::now_v7().to_string();
        let public_id = Uuid::now_v7().simple().to_string();
        let now_iso = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO orders (
                id, establishment_id, public_id, order_number, business_date,
                channel, catalog_channel, fulfillment, state, version, catalog_version,
                items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
                placed_at, acceptance_deadline_at, updated_at, ready_at
             ) VALUES (?, ?, ?, ?, '2026-12-27', 'delivery', 'storefront', 'delivery', ?, 1, 1,
                       2500, 0, 500, 3000, ?, ?, ?, ?)",
        )
        .bind(&order_id)
        .bind(&self.est)
        .bind(&public_id)
        .bind(number)
        .bind(state)
        .bind(&now_iso)
        .bind(&now_iso)
        .bind(&now_iso)
        .bind(&now_iso)
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO order_delivery_details (
                establishment_id, order_id, recipient_name, recipient_phone,
                street, street_number, complement, neighborhood_label, city, uf, reference
             ) VALUES (?, ?, 'Maria', '+5511999990000',
                       'Rua Flores', '123', 'Apto 4', 'Centro', 'São Paulo', 'SP', 'Perto da praça')",
        )
        .bind(&self.est)
        .bind(&order_id)
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO delivery_order_metadata (
                establishment_id, order_id, cancel_token_hash, neighborhood_label, created_at
             ) VALUES (?, ?, 'hash', 'Centro', ?)",
        )
        .bind(&self.est)
        .bind(&order_id)
        .bind(&now_iso)
        .execute(&self.pool)
        .await
        .unwrap();

        let event = StoredEvent {
            seq: number,
            event_id: Uuid::now_v7().to_string(),
            event_type: EventType::OrderReady.as_str().to_owned(),
            event_version: 1,
            establishment_id: self.est.clone(),
            aggregate_type: "order".to_owned(),
            aggregate_id: order_id.clone(),
            correlation_id: order_id.clone(),
            causation_id: None,
            occurred_at: now_iso,
            payload: json!({ "order_id": order_id }).to_string(),
        };
        let mut tx = self.pool.begin().await.unwrap();
        deliveries::handle_order_ready(&mut tx, &event)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let delivery_id: String =
            sqlx::query_scalar("SELECT id FROM fleet_deliveries WHERE order_id = ?")
                .bind(&order_id)
                .fetch_one(&self.pool)
                .await
                .unwrap();
        (order_id, public_id, delivery_id)
    }

    async fn track(
        &self,
        public_id: &str,
        if_none_match: Option<&str>,
    ) -> (StatusCode, String, Option<String>, String) {
        let mut req = Request::builder().uri(format!(
            "/api/storefront/v1/{}/orders/{public_id}",
            self.slug
        ));
        if let Some(etag) = if_none_match {
            req = req.header(header::IF_NONE_MATCH, etag);
        }
        let resp = self
            .app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let cache = resp.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .to_owned();
        let etag = resp
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let perm = resp.headers()["permissions-policy"]
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(perm, "camera=(), microphone=(), geolocation=()");
        assert_eq!(cache, "no-store");
        let body = String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        (status, body, etag, cache)
    }

    async fn move_delivery(
        &self,
        id: &str,
        to: DeliveryState,
        actor: Actor,
        courier: Option<&str>,
        proof_code: Option<&str>,
        proof_note: Option<&str>,
    ) -> Result<(), qrcardapio::error::AppError> {
        let ver: i64 = sqlx::query_scalar("SELECT version FROM fleet_deliveries WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .unwrap();
        deliveries::transition_delivery(
            &self.pool,
            DeliveryTransitionInput {
                establishment_id: &self.est,
                delivery_id: id,
                to_state: to,
                expected_version: ver,
                actor,
                actor_account_id: Some(if actor == Actor::Courier {
                    &self.courier_login.account.id
                } else {
                    &self.owner.account.id
                }),
                courier_id: courier,
                proof_code,
                proof_note,
                incident_reason: None,
                incident_note: None,
                idempotency_key: None,
            },
        )
        .await
    }
}

#[tokio::test]
async fn order_delivery_proof_code_tracking_consent_next_stop_cooldown_and_etag() {
    let f = Fixture::new().await;
    couriers::set_proof_mode(&f.pool, &f.est, "code")
        .await
        .unwrap();
    let (order1_id, pub1, del1) = f.create_ready_order(42, "ready").await;
    let (_order2_id, pub2, del2) = f.create_ready_order(43, "ready").await;

    // Code generated for storefront order, visible on board, NEVER on courier page.
    let real_code: String = sqlx::query_scalar(
        "SELECT proof_code FROM fleet_delivery_proof_codes WHERE delivery_id = ?",
    )
    .bind(&del1)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(real_code.len(), 4);

    // Tracking is off by default: courier status hidden, proof_code hidden while pending.
    let (st, raw, etag1, _) = f.track(&pub1, None).await;
    assert_eq!(st, StatusCode::OK);
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert!(body.get("courier").is_none());
    assert!(body.get("proof_code").is_none());
    assert_eq!(
        f.track(&pub1, etag1.as_deref()).await.0,
        StatusCode::NOT_MODIFIED
    );

    // Board shows order number, complement, reference, and proof code.
    let board = String::from_utf8(
        get(&f.app, &f.owner, "/dashboard/fleet")
            .await
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(board.contains("#42"));
    assert!(board.contains("Apto 4"));
    assert!(board.contains("Perto da praça"));
    assert!(board.contains(&real_code));

    // Assign del1 and del2 to courier; courier sees address/complement/reference but NEVER proof_code.
    f.move_delivery(
        &del1,
        DeliveryState::Assigned,
        Actor::Owner,
        Some(&f.courier_id),
        None,
        None,
    )
    .await
    .unwrap();
    f.move_delivery(
        &del2,
        DeliveryState::Assigned,
        Actor::Owner,
        Some(&f.courier_id),
        None,
        None,
    )
    .await
    .unwrap();
    let pwa = String::from_utf8(
        get(&f.app, &f.courier_login, "/courier")
            .await
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(pwa.contains("#42"));
    assert!(pwa.contains("Apto 4"));
    assert!(pwa.contains("Perto da praça"));
    assert!(
        !pwa.contains(&real_code),
        "courier must never see proof code"
    );

    // Once assigned, customer sees proof_code even with customer_tracking_enabled = false.
    let (_, raw, etag2, _) = f.track(&pub1, etag1.as_deref()).await;
    assert_ne!(etag1, etag2);
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["proof_code"], real_code);
    assert!(body.get("courier").is_none());

    // Turn on customer tracking -> first name only ("Carlos"), no location yet.
    dispatch_settings::save_settings(
        &f.pool,
        &f.est,
        DispatchSettingsInput {
            auto_assign_enabled: false,
            offer_timeout_seconds: 90,
            max_active_per_courier: 3,
            customer_tracking_enabled: true,
        },
    )
    .await
    .unwrap();
    let (_, raw, _, _) = f.track(&pub1, None).await;
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["courier"]["status"], "assigned");
    assert_eq!(body["courier"]["first_name"], "Carlos");
    assert!(body["courier"].get("location").is_none());

    // Base consent alone MUST NOT expose location to consumers!
    locations::set_consent(&f.pool, &f.store, &f.est, &f.courier_id, true)
        .await
        .unwrap();
    f.move_delivery(
        &del1,
        DeliveryState::PickedUp,
        Actor::Courier,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    f.move_delivery(
        &del2,
        DeliveryState::PickedUp,
        Actor::Courier,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    // Ensure del1 picked up before del2 for deterministic stop order.
    let t1 = (Utc::now() - Duration::minutes(5)).to_rfc3339();
    let t2 = (Utc::now() - Duration::minutes(4)).to_rfc3339();
    sqlx::query("UPDATE fleet_deliveries SET picked_up_at = ? WHERE id = ?")
        .bind(&t1)
        .bind(&del1)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE fleet_deliveries SET picked_up_at = ? WHERE id = ?")
        .bind(&t2)
        .bind(&del2)
        .execute(&f.pool)
        .await
        .unwrap();
    let coords = CourierCoordinates::from_ints(-23_561_414, -46_655_881, 10).unwrap();
    let now_unix = Utc::now().timestamp();
    f.store.set(&f.est, &del1, &f.courier_id, coords, now_unix);
    f.store.set(&f.est, &del2, &f.courier_id, coords, now_unix);

    let (_, raw, _, _) = f.track(&pub1, None).await;
    assert!(
        serde_json::from_str::<Value>(&raw).unwrap()["courier"]
            .get("location")
            .is_none()
    );

    // Enable separate customer consent via POST -> next stop (del1) sees rounded coords (~100 m),
    // second stop (del2) does NOT!
    let consent_resp = post_form(
        &f.app,
        &f.courier_login,
        "/courier/location/customer-consent",
        format!("_csrf={}&enabled=1", f.courier_login.csrf_token),
    )
    .await;
    assert_eq!(consent_resp.status(), StatusCode::SEE_OTHER);

    let (_, raw1, etag_with_loc, _) = f.track(&pub1, None).await;
    let body1: Value = serde_json::from_str(&raw1).unwrap();
    assert_eq!(body1["courier"]["stops_before"], 0);
    assert_eq!(body1["courier"]["location"]["latitude_e6"], -23_561_000);
    assert_eq!(body1["courier"]["location"]["longitude_e6"], -46_656_000);

    let (_, raw2, _, _) = f.track(&pub2, None).await;
    let body2: Value = serde_json::from_str(&raw2).unwrap();
    assert_eq!(body2["courier"]["stops_before"], 1);
    assert!(body2["courier"].get("location").is_none());

    // Note bypass is refused when proof_mode == code and proof_code_hash is set!
    let note_bypass = f
        .move_delivery(
            &del1,
            DeliveryState::Delivered,
            Actor::Courier,
            None,
            None,
            Some("entreguei"),
        )
        .await;
    assert!(note_bypass.is_err());

    // Completing del1 with real code succeeds, deletes plaintext proof_code row, and triggers 60s
    // cooldown before del2 sees courier position.
    f.move_delivery(
        &del1,
        DeliveryState::Delivered,
        Actor::Courier,
        None,
        Some(&real_code),
        None,
    )
    .await
    .unwrap();
    let code_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fleet_delivery_proof_codes WHERE delivery_id = ?")
            .bind(&del1)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(code_count, 0);

    // del2 is now next stop, but previous stop ended just now -> hidden during cooldown!
    let (_, raw2_cool, _, _) = f.track(&pub2, None).await;
    assert!(
        serde_json::from_str::<Value>(&raw2_cool).unwrap()["courier"]
            .get("location")
            .is_none()
    );

    // After 61 s, a fresh reading shows on del2.
    f.store
        .set(&f.est, &del2, &f.courier_id, coords, now_unix + 65);
    let (_, raw2_after, _, _) = f.track(&pub2, None).await;
    assert!(
        serde_json::from_str::<Value>(&raw2_after).unwrap()["courier"]
            .get("location")
            .is_some()
    );

    // Revoking separate consent takes effect immediately on the next request (and changes ETag).
    post_form(
        &f.app,
        &f.courier_login,
        "/courier/location/customer-consent",
        format!("_csrf={}&enabled=0", f.courier_login.csrf_token),
    )
    .await;
    let (_, raw2_revoked, etag_revoked, _) = f.track(&pub2, etag_with_loc.as_deref()).await;
    assert_ne!(etag_with_loc, etag_revoked);
    assert!(
        serde_json::from_str::<Value>(&raw2_revoked).unwrap()["courier"]
            .get("location")
            .is_none()
    );

    // Order manually completed hides courier name and position even if delivery is still picked_up.
    sqlx::query("UPDATE orders SET state = 'completed' WHERE id = ?")
        .bind(&order1_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let (_, raw_done, _, _) = f.track(&pub1, None).await;
    assert!(
        serde_json::from_str::<Value>(&raw_done)
            .unwrap()
            .get("courier")
            .is_none()
    );

    // Consent row bound to a different account_id does NOT leak position to the next courier.
    sqlx::query(
        "INSERT INTO fleet_courier_customer_location_consents (
            establishment_id, courier_id, account_id, opted_in, updated_at
         ) VALUES (?, ?, 'other-account-id', 1, ?)
         ON CONFLICT(establishment_id, courier_id) DO UPDATE SET
            account_id = excluded.account_id, opted_in = 1, updated_at = excluded.updated_at",
    )
    .bind(&f.est)
    .bind(&f.courier_id)
    .bind(Utc::now().to_rfc3339())
    .execute(&f.pool)
    .await
    .unwrap();
    let (_, raw_mismatch, _, _) = f.track(&pub2, None).await;
    assert!(
        serde_json::from_str::<Value>(&raw_mismatch).unwrap()["courier"]
            .get("location")
            .is_none()
    );

    // Legacy delivery without proof_code_hash keeps working with a note even in code mode.
    let (legacy_id, _) = qrcardapio::application::fleet::deliveries::register_delivery(
        &f.pool,
        qrcardapio::application::fleet::deliveries::RegisterDeliveryInput {
            establishment_id: &f.est,
            source: qrcardapio::domain::fleet::DeliverySource::Manual,
            external_reference: "LEGACY-1",
            recipient_label: "L",
            dropoff_address: "Rua L, 1",
            notes: "",
            collect_centavos: 0,
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE fleet_deliveries SET proof_code_hash = NULL WHERE id = ?")
        .bind(&legacy_id)
        .execute(&f.pool)
        .await
        .unwrap();
    f.move_delivery(
        &legacy_id,
        DeliveryState::Assigned,
        Actor::Owner,
        Some(&f.courier_id),
        None,
        None,
    )
    .await
    .unwrap();
    f.move_delivery(
        &legacy_id,
        DeliveryState::PickedUp,
        Actor::Courier,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    f.move_delivery(
        &legacy_id,
        DeliveryState::Delivered,
        Actor::Courier,
        None,
        None,
        Some("Deixado na portaria"),
    )
    .await
    .unwrap();
}
