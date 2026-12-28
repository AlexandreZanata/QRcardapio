//! Stage 1 QR Fleet integration tests: trips creation (all-or-nothing, 2..=10, stale version 409),
//! reordering by manager and courier, bulk pickup idempotency, unassign dropping stop automatically,
//! accepted offer joining unstarted trip, double reversal refusal, and payout CSV export.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::http::StatusCode;
use chrono::Utc;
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
use qrcardapio::application::fleet::offers;
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::fleet::DeliverySource;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::fleet_trips;
use support::*;

struct Fixture {
    _dir: TempDir,
    pool: SqlitePool,
    app: Router,
    owner: AuthSuccess,
    est: String,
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
            if m.code == "fleet" {
                m.lifecycle = Lifecycle::InternalPreview;
            }
        }
        let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat));
        let (owner, est) = owner(&pool, "tr-owner").await;
        sqlx::query(
            "INSERT INTO entitlement_grants (
                id, establishment_id, offer_kind, offer_code, grant_kind,
                starts_on, ends_on, reason, granted_by_account_id, created_at
             ) VALUES (?, ?, 'module', 'fleet', 'internal_preview',
                       date('now', '-1 day'), date('now', '+30 day'), 'trip test', ?, datetime('now'))",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(&est)
        .bind(&owner.account.id)
        .execute(&pool)
        .await
        .unwrap();

        let (mut courier_login, _) = owner_account(&pool, "tr-courier").await;
        let courier_id = couriers::create_courier(
            &pool,
            CourierInput {
                establishment_id: &est,
                display_name: "=SUM(1) Marcos",
                phone: "",
                vehicle_kind: "motorcycle",
                fee_per_delivery_centavos: 1000,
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
        Self {
            _dir: dir,
            pool,
            app,
            owner,
            est,
            courier_login,
            courier_id,
        }
    }

    async fn delivery(&self, ref_label: &str, addr: &str) -> String {
        let (id, _) = deliveries::register_delivery(
            &self.pool,
            RegisterDeliveryInput {
                establishment_id: &self.est,
                source: DeliverySource::External,
                external_reference: ref_label,
                recipient_label: "Cliente",
                dropoff_address: addr,
                notes: "",
                collect_centavos: 0,
            },
        )
        .await
        .unwrap();
        id
    }
}

async fn owner_account(pool: &SqlitePool, slug: &str) -> (AuthSuccess, String) {
    let (login, est) = owner(pool, slug).await;
    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(&login.account.id)
        .execute(pool)
        .await
        .unwrap();
    (login, est)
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
async fn trip_creation_is_all_or_nothing_supports_reorder_bulk_pickup_and_auto_join() {
    let f = Fixture::new().await;
    let d1 = f.delivery("EXT-1", "Rua Um, 1").await;
    let d2 = f.delivery("EXT-2", "Rua Dois, 2").await;
    let d3 = f.delivery("EXT-3", "Rua Três, 3").await;

    // Single stop rejected (422).
    let too_few = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&courier_id={}&stop={d1}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(too_few.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // One stale version rolls back the entire trip (409).
    let stale = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&courier_id={}&stop={d1}:1&stop={d2}:99",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let d1_state: String = sqlx::query_scalar("SELECT state FROM fleet_deliveries WHERE id = ?")
        .bind(&d1)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(d1_state, "pending");

    // Cross-tenant delivery id rejected (404) and rolls back.
    let (foreign, foreign_est) = owner(&f.pool, "tr-foreign").await;
    let (foreign_del, _) = deliveries::register_delivery(
        &f.pool,
        RegisterDeliveryInput {
            establishment_id: &foreign_est,
            source: DeliverySource::Manual,
            external_reference: "",
            recipient_label: "",
            dropoff_address: "Rua X, 1",
            notes: "",
            collect_centavos: 0,
        },
    )
    .await
    .unwrap();
    let cross = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&courier_id={}&stop={d1}:1&stop={foreign_del}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(cross.status(), StatusCode::NOT_FOUND);
    let _ = foreign;

    // Create trip with exact order d2 -> d1.
    let created = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&courier_id={}&ordered_stop={d2}:1&ordered_stop={d1}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    let trips = fleet_trips::list_active_trips_for_establishment(&f.pool, &f.est)
        .await
        .unwrap();
    assert_eq!(trips.len(), 1);
    let (trip, stops) = &trips[0];
    assert_eq!(
        stops
            .iter()
            .map(|s| s.delivery_id.as_str())
            .collect::<Vec<_>>(),
        vec![d2.as_str(), d1.as_str()]
    );

    // Courier page shows the trip and "Abrir no mapa" link (no proof_code!).
    let pwa_html = body_text(get(&f.app, &f.courier_login, "/courier").await)
        .await
        .replace("&#38;", "&")
        .replace("&amp;", "&");
    assert!(
        pwa_html.contains("https://www.google.com/maps/search/?api=1&query="),
        "{pwa_html}"
    );
    assert!(pwa_html.contains("Saí com todos"));
    assert!(pwa_html.contains("Próxima parada"));

    // Courier reorders stops to d1 -> d2 (stale version returns 409).
    let bad_ver = post_form(
        &f.app,
        &f.courier_login,
        &format!("/courier/trips/{}/stops", trip.id),
        format!(
            "_csrf={}&version=9&delivery_id={d1}&delivery_id={d2}",
            f.courier_login.csrf_token
        ),
    )
    .await;
    assert_eq!(bad_ver.status(), StatusCode::CONFLICT);
    let reordered = post_form(
        &f.app,
        &f.courier_login,
        &format!("/courier/trips/{}/stops", trip.id),
        format!(
            "_csrf={}&version=1&delivery_id={d1}&delivery_id={d2}",
            f.courier_login.csrf_token
        ),
    )
    .await;
    assert_eq!(reordered.status(), StatusCode::SEE_OTHER);

    // Enable auto-assign, offer d3, accept -> d3 automatically joins unstarted trip as stop 3!
    dispatch_settings::save_settings(
        &f.pool,
        &f.est,
        DispatchSettingsInput {
            auto_assign_enabled: true,
            offer_timeout_seconds: 90,
            max_active_per_courier: 5,
            customer_tracking_enabled: false,
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE fleet_deliveries SET created_at = ? WHERE id = ?")
        .bind((Utc::now() + chrono::Duration::seconds(1)).to_rfc3339())
        .bind(&d3)
        .execute(&f.pool)
        .await
        .unwrap();
    offers::run_due(
        &f.pool,
        qrcardapio::application::entitlements::Enforcement::NotEnforced,
        Utc::now() + chrono::Duration::seconds(2),
    )
    .await
    .unwrap();
    let offer_id = offers::list_courier_offers(
        &f.pool,
        &f.est,
        &f.courier_id,
        (Utc::now() + chrono::Duration::seconds(2)).timestamp(),
    )
    .await
    .unwrap()[0]
        .id
        .clone();
    let accepted = post_form(
        &f.app,
        &f.courier_login,
        &format!("/courier/offers/{offer_id}/accept"),
        format!("_csrf={}", f.courier_login.csrf_token),
    )
    .await;
    assert_eq!(accepted.status(), StatusCode::SEE_OTHER);
    let updated_trips = fleet_trips::list_active_trips_for_establishment(&f.pool, &f.est)
        .await
        .unwrap();
    assert_eq!(updated_trips[0].1.len(), 3);
    assert_eq!(updated_trips[0].1[2].delivery_id, d3);

    // Unassigning d3 drops it from the trip automatically.
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &d3,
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
    let after_unassign = fleet_trips::list_active_trips_for_establishment(&f.pool, &f.est)
        .await
        .unwrap();
    assert_eq!(after_unassign[0].1.len(), 2);

    // Manager can also reorder stops on the dashboard.
    let mgr_reorder = post_form(
        &f.app,
        &f.owner,
        &format!("/dashboard/fleet/trips/{}/stops", trip.id),
        format!(
            "_csrf={}&version={}&delivery_id={d2}&delivery_id={d1}",
            f.owner.csrf_token, after_unassign[0].0.version
        ),
    )
    .await;
    assert_eq!(mgr_reorder.status(), StatusCode::SEE_OTHER);
    let after_mgr_reorder = fleet_trips::list_active_trips_for_establishment(&f.pool, &f.est)
        .await
        .unwrap();
    assert_eq!(
        after_mgr_reorder[0]
            .1
            .iter()
            .map(|s| s.delivery_id.as_str())
            .collect::<Vec<_>>(),
        vec![d2.as_str(), d1.as_str()]
    );

    // Bulk pickup moves all remaining assigned stops at once and replays idempotently.
    for _ in 0..2 {
        let pickup = post_form(
            &f.app,
            &f.courier_login,
            &format!("/courier/trips/{}/pickup", trip.id),
            format!(
                "_csrf={}&idempotency_key=trip-pick-1",
                f.courier_login.csrf_token
            ),
        )
        .await;
        assert_eq!(pickup.status(), StatusCode::SEE_OTHER);
    }
    for did in [&d1, &d2] {
        let st: String = sqlx::query_scalar("SELECT state FROM fleet_deliveries WHERE id = ?")
            .bind(did)
            .fetch_one(&f.pool)
            .await
            .unwrap();
        assert_eq!(st, "picked_up");
    }
}

#[tokio::test]
async fn double_reversal_refused_and_payout_csv_export_respects_role_timezone_and_formula_guard() {
    let f = Fixture::new().await;
    // Set establishment timezone to America/Manaus (-04:00).
    sqlx::query(
        "INSERT INTO commercial_settings (establishment_id, time_zone, delivery, pickup, minimum_centavos, acceptance_minutes)
         VALUES (?, 'America/Manaus', 1, 1, 0, 10)
         ON CONFLICT(establishment_id) DO UPDATE SET time_zone = excluded.time_zone",
    )
    .bind(&f.est)
    .execute(&f.pool)
    .await
    .unwrap();

    // Place entry at 2026-12-28T02:30:00Z -> 2026-12-27 22:30 local in America/Manaus!
    // Also insert a second entry using `+00:00` offset at 2026-12-28T02:45:00+00:00.
    let entry_id = Uuid::now_v7().to_string();
    let entry_id_offset = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO fleet_courier_payout_entries (
            id, establishment_id, courier_id, kind, amount_centavos,
            delivery_id, reverses_entry_id, note, created_by_account_id, created_at
         ) VALUES (?, ?, ?, 'adjustment', 1200, NULL, NULL, '=cmd|''bad''', ?, '2026-12-28T02:30:00Z'),
                  (?, ?, ?, 'adjustment', 300, NULL, NULL, 'offset check', ?, '2026-12-28T02:45:00+00:00')",
    )
    .bind(&entry_id)
    .bind(&f.est)
    .bind(&f.courier_id)
    .bind(&f.owner.account.id)
    .bind(&entry_id_offset)
    .bind(&f.est)
    .bind(&f.courier_id)
    .bind(&f.owner.account.id)
    .execute(&f.pool)
    .await
    .unwrap();

    let first_rev = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/payouts",
        format!(
            "_csrf={}&courier_id={}&kind=reversal&reverses_entry_id={entry_id}",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(first_rev.status(), StatusCode::SEE_OTHER);
    let second_rev = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/payouts",
        format!(
            "_csrf={}&courier_id={}&kind=reversal&reverses_entry_id={entry_id}",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(second_rev.status(), StatusCode::CONFLICT);

    // Manager cannot export (`data.export` is owner only).
    let mgr = manager(&f.pool, &f.est, "tr-mgr@example.test").await;
    let mgr_export = get(&f.app, &mgr, "/dashboard/fleet/payouts/export").await;
    assert_eq!(mgr_export.status(), StatusCode::FORBIDDEN);

    // Owner exports Manaus local day 2026-12-27 -> includes the 2026-12-28T02:30:00Z entry!
    let csv_resp = get(
        &f.app,
        &f.owner,
        "/dashboard/fleet/payouts/export?from=2026-12-27&to=2026-12-27",
    )
    .await;
    assert_eq!(csv_resp.status(), StatusCode::OK);
    assert_eq!(csv_resp.headers()["cache-control"], "no-store");
    let csv = body_text(csv_resp).await;
    assert!(csv.starts_with(
        "entry_id,created_at,courier_id,courier_name,kind,amount_centavos,delivery_id,order_number,external_reference,reverses_entry_id,note\r\n"
    ));
    assert!(csv.contains(&entry_id), "{csv}");
    assert!(csv.contains(&entry_id_offset), "{csv}");
    assert!(csv.contains(",1200,"), "amount stays raw signed integer");
    assert!(csv.contains("\"'=cmd|'bad'\""), "formula neutralized");
    assert!(
        csv.contains("\"'=SUM(1) Marcos\""),
        "courier name neutralized"
    );

    // Wrong day (2026-12-28 in Manaus) must exclude the 2026-12-28T02:30:00Z and +00:00 entries.
    let next_day = body_text(
        get(
            &f.app,
            &f.owner,
            "/dashboard/fleet/payouts/export?from=2026-12-28&to=2026-12-28",
        )
        .await,
    )
    .await;
    assert!(!next_day.contains(&entry_id));
    assert!(!next_day.contains(&entry_id_offset));

    // Also verify the payouts page renders period totals and export button for owner.
    let payouts_html = body_text(
        get(
            &f.app,
            &f.owner,
            "/dashboard/fleet/payouts?from=2026-12-27&to=2026-12-27",
        )
        .await,
    )
    .await
    .replace("&#38;", "&")
    .replace("&amp;", "&");
    assert!(
        payouts_html.contains("/dashboard/fleet/payouts/export?from=2026-12-27&to=2026-12-27"),
        "{payouts_html}"
    );
}
