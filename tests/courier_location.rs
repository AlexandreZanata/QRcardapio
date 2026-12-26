//! Phase 12 courier location integration tests (ADR-020).

#[path = "courier_location/lifecycle.rs"]
mod lifecycle;
#[path = "courier_location/privacy.rs"]
mod privacy;
#[path = "courier_location/script.rs"]
mod script;
#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::http::StatusCode;
use http_body_util::BodyExt;
use sqlx::SqlitePool;
use tempfile::TempDir;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::fleet::deliveries::{
    self, DeliveryTransitionInput, RegisterDeliveryInput,
};
use qrcardapio::application::fleet::locations::CourierLocationStore;
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::fleet::DeliverySource;
use qrcardapio::infrastructure::database::init_pool;
use support::*;

const PAULISTA: &str = "latitude_e6=-23561414&longitude_e6=-46655881&accuracy_m=8";

struct Fleet {
    dir: TempDir,
    pool: SqlitePool,
    store: CourierLocationStore,
    app: Router,
    owner: AuthSuccess,
    est: String,
}

struct Courier {
    login: AuthSuccess,
    id: String,
}

impl Fleet {
    async fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let cfg = config(&dir, true);
        let pool = init_pool(&cfg).await.unwrap();
        let state = AppState::new(cfg, pool.clone());
        let (login, est) = owner(&pool, "loc-owner").await;
        let fleet = Self {
            dir,
            store: state.courier_locations.clone(),
            app: build_router(state),
            pool,
            owner: login,
            est,
        };
        fleet.grant(&fleet.est, &fleet.owner).await;
        fleet
    }

    async fn grant(&self, est: &str, by: &AuthSuccess) {
        sqlx::query(
            "INSERT INTO entitlement_grants (
                id, establishment_id, offer_kind, offer_code, grant_kind,
                starts_on, ends_on, reason, granted_by_account_id, created_at
             ) VALUES (?, ?, 'module', 'fleet', 'internal_preview',
                       date('now', '-1 day'), date('now', '+30 day'), 'loc test', ?,
                       datetime('now'))",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(est)
        .bind(&by.account.id)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn courier(&self, slug: &str) -> Courier {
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
                vehicle_kind: "bicycle",
                fee_per_delivery_centavos: 700,
            },
        )
        .await
        .unwrap();
        assign_role_via_invite(
            &self.pool,
            &self.est,
            &self.owner,
            qrcardapio::domain::entitlements::MemberRole::Owner,
            &mut login,
            "courier",
            Some(&id),
        )
        .await;
        Courier { login, id }
    }

    async fn delivery(&self) -> String {
        let input = RegisterDeliveryInput {
            establishment_id: &self.est,
            source: DeliverySource::Manual,
            external_reference: "",
            recipient_label: "Bia",
            dropoff_address: "Rua Sol, 10",
            notes: "",
            collect_centavos: 0,
        };
        let (id, _) = deliveries::register_delivery(&self.pool, input)
            .await
            .unwrap();
        id
    }

    /// Moves a delivery as the owner, reading the current version first.
    async fn transition(&self, delivery: &str, to: DeliveryState, courier: Option<&str>) {
        let version: i64 = sqlx::query_scalar("SELECT version FROM fleet_deliveries WHERE id = ?")
            .bind(delivery)
            .fetch_one(&self.pool)
            .await
            .unwrap();
        deliveries::transition_delivery(
            &self.pool,
            DeliveryTransitionInput {
                establishment_id: &self.est,
                delivery_id: delivery,
                to_state: to,
                expected_version: version,
                actor: Actor::Owner,
                actor_account_id: Some(&self.owner.account.id),
                courier_id: courier,
                proof_code: None,
                proof_note: None,
                incident_reason: None,
                incident_note: None,
                idempotency_key: None,
            },
        )
        .await
        .unwrap();
    }

    async fn assigned_to(&self, courier: &Courier) -> String {
        let id = self.delivery().await;
        self.transition(&id, DeliveryState::Assigned, Some(&courier.id))
            .await;
        id
    }

    async fn consent(&self, courier: &Courier, enabled: bool) {
        let form = format!(
            "_csrf={}&enabled={}",
            courier.login.csrf_token,
            u8::from(enabled)
        );
        let saved = post_form(&self.app, &courier.login, "/courier/location/consent", form).await;
        assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    }

    async fn report(&self, courier: &Courier, position: &str) -> StatusCode {
        let form = format!("_csrf={}&{position}", courier.login.csrf_token);
        post_form(&self.app, &courier.login, "/courier/location", form)
            .await
            .status()
    }

    async fn locations(&self, viewer: &AuthSuccess) -> String {
        body_text(get(&self.app, viewer, "/dashboard/fleet/locations").await).await
    }
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}
