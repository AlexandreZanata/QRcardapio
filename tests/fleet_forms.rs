//! Fleet pages as people use them: amounts typed in reais (older centavos names still accepted),
//! no confirmation code in addresses, note labels that follow the proof rule, the board refresh
//! marker and the courier error page.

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
use qrcardapio::application::fleet::dispatch_settings::{self, DispatchSettingsInput};
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::commercial::{Lifecycle, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::fleet::DeliverySource;
use qrcardapio::infrastructure::database::init_pool;
use support::*;

struct Fixture {
    _dir: TempDir,
    pool: SqlitePool,
    app: Router,
    owner: AuthSuccess,
    est: String,
}

async fn fixture() -> Fixture {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "fleet" {
            m.lifecycle = Lifecycle::InternalPreview;
        }
    }
    let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat));
    let (owner, est) = owner(&pool, "ff-owner").await;
    sqlx::query(
        "INSERT INTO entitlement_grants (id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at)
         VALUES (?, ?, 'module', 'fleet', 'internal_preview', date('now', '-1 day'),
            date('now', '+30 day'), 'forms test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&owner.account.id)
    .execute(&pool)
    .await
    .unwrap();
    Fixture {
        _dir: dir,
        pool,
        app,
        owner,
        est,
    }
}

async fn text(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

impl Fixture {
    async fn send(&self, path: &str, fields: &str) -> (StatusCode, String) {
        let form = format!("_csrf={}&{fields}", self.owner.csrf_token);
        let response = post_form(&self.app, &self.owner, path, form).await;
        (response.status(), location(&response))
    }

    /// A courier with their own login.
    async fn courier(&self, name: &str, slug: &str) -> (AuthSuccess, String) {
        let input = CourierInput {
            establishment_id: &self.est,
            display_name: name,
            phone: "",
            vehicle_kind: "motorcycle",
            fee_per_delivery_centavos: 800,
        };
        let id = couriers::create_courier(&self.pool, input).await.unwrap();
        let (mut login, _) = owner(&self.pool, slug).await;
        sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
            .bind(&login.account.id)
            .execute(&self.pool)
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
        (login, id)
    }

    async fn numbers(&self, sql: &'static str) -> Vec<i64> {
        sqlx::query_scalar(sql).fetch_all(&self.pool).await.unwrap()
    }
}

#[tokio::test]
async fn amounts_are_typed_in_reais_and_the_proof_code_stays_out_of_the_address() {
    let f = fixture().await;
    couriers::set_proof_mode(&f.pool, &f.est, "code")
        .await
        .unwrap();

    let page = text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(page.contains("name=\"collect\""));
    assert!(!page.contains("centavos\""));

    let delivery = "/dashboard/fleet/deliveries";
    let (status, to) = f
        .send(delivery, "dropoff_address=Rua+A&collect=1.234%2C56")
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        to, "/dashboard/fleet",
        "no confirmation code in the address"
    );
    f.send(delivery, "dropoff_address=Rua+B&collect_centavos=1500")
        .await;
    let collected = "SELECT collect_centavos FROM fleet_deliveries ORDER BY collect_centavos";
    assert_eq!(f.numbers(collected).await, vec![1500, 123_456]);
    f.send(delivery, "dropoff_address=Rua+C&collect=abc").await;
    assert_eq!(
        f.numbers(collected).await.len(),
        2,
        "invalid amount is refused"
    );

    let courier = "/dashboard/fleet/couriers";
    f.send(courier, "display_name=Bia&fee_per_delivery=8%2C50")
        .await;
    f.send(courier, "display_name=Caio&fee_per_delivery_centavos=700")
        .await;
    f.send(courier, "display_name=Duda&fee_per_delivery=x")
        .await;
    let fees = "SELECT fee_per_delivery_centavos FROM fleet_couriers ORDER BY 1";
    assert_eq!(f.numbers(fees).await, vec![700, 850]);

    let id: String = sqlx::query_scalar("SELECT id FROM fleet_couriers WHERE display_name = 'Bia'")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    let payouts = "/dashboard/fleet/payouts";
    let adjust = format!("courier_id={id}&kind=adjustment&note=ajuste&amount=-5%2C00");
    f.send(payouts, &adjust).await;
    let pay = format!("courier_id={id}&kind=adjustment&note=extra&amount_centavos=200");
    f.send(payouts, &pay).await;
    let entries = "SELECT amount_centavos FROM fleet_courier_payout_entries ORDER BY 1";
    assert_eq!(f.numbers(entries).await, vec![-500, 200]);
}

#[tokio::test]
async fn courier_note_label_follows_the_proof_rule() {
    let f = fixture().await;
    let (login, courier_id) = f.courier("Nina", "ff-courier").await;

    // A refused courier page must not offer a button back to itself.
    let refused = get(&f.app, &f.owner, "/courier").await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(!text(refused).await.contains("href=\"/courier\""));

    let cases = [
        ("none", "fleet.placeholder.proof_note", false),
        ("code", "fleet.placeholder.proof_note", true),
        ("any", "fleet.placeholder.note_instead_of_code", true),
        ("photo", "fleet.placeholder.note_required", false),
    ];
    for (mode, label, asks_code) in cases {
        couriers::set_proof_mode(&f.pool, &f.est, mode)
            .await
            .unwrap();
        let (id, _) = deliveries::register_delivery(
            &f.pool,
            RegisterDeliveryInput {
                establishment_id: &f.est,
                source: DeliverySource::Manual,
                external_reference: mode,
                recipient_label: "Ana",
                dropoff_address: "Rua Um, 1",
                notes: "",
                collect_centavos: 0,
            },
        )
        .await
        .unwrap();
        for (version, to_state, actor) in [
            (1, DeliveryState::Assigned, Actor::Owner),
            (2, DeliveryState::PickedUp, Actor::Courier),
        ] {
            deliveries::transition_delivery(
                &f.pool,
                DeliveryTransitionInput {
                    establishment_id: &f.est,
                    delivery_id: &id,
                    to_state,
                    expected_version: version,
                    actor,
                    actor_account_id: Some(&login.account.id),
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
        }
        let page = text(get(&f.app, &login, "/courier").await).await;
        let start = page
            .find(&format!("/courier/deliveries/{id}/transition"))
            .unwrap();
        let card = &page[start..start + page[start..].find("</details>").unwrap()];
        assert!(
            card.contains(&format!("data-i18n=\"{label}\"")),
            "{mode}: {card}"
        );
        assert_eq!(card.contains("name=\"proof_code\""), asks_code, "{mode}");
        assert!(card.contains("fleet.action.not_delivered"));
        sqlx::query("UPDATE fleet_deliveries SET state = 'returned' WHERE id = ?")
            .bind(&id)
            .execute(&f.pool)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn board_asks_for_a_refresh_only_while_an_offer_can_still_appear() {
    let f = fixture().await;
    let (_, courier_id) = f.courier("Otto", "ff-otto").await;
    couriers::set_availability(&f.pool, &f.est, &courier_id, "available", None)
        .await
        .unwrap();
    let add = "dropoff_address=Rua+Z";
    f.send("/dashboard/fleet/deliveries", add).await;
    let board = text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(
        !board.contains("data-board-offer-waiting"),
        "manual distribution"
    );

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
    f.send("/dashboard/fleet/deliveries", add).await;
    let board = text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(board.contains("data-board-offer-waiting"), "{board}");
}
