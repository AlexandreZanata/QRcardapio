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

    // Cross-tenant trip_id collision returns 409.
    let foreign_trip_id = Uuid::now_v7().to_string();
    let foreign_courier = couriers::create_courier(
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
    let mut tx = f.pool.begin().await.unwrap();
    fleet_trips::create_trip_in(
        &mut tx,
        &foreign_trip_id,
        &foreign_est,
        &foreign_courier,
        None,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let cross_trip_replay = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&trip_id={foreign_trip_id}&courier_id={}&ordered_stop={d2}:1&ordered_stop={d1}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(cross_trip_replay.status(), StatusCode::CONFLICT);

    // Finding 10: mismatched ordered_stop/stop sets and unparseable values return 422.
    let mismatch = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&courier_id={}&stop={d1}:1&stop={d2}:1&ordered_stop={d1}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(mismatch.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bad_spec = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&courier_id={}&stop={d1}:1&stop=bad",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(bad_spec.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Create trip with exact order d2 -> d1 and server-style UUID (replay returns 303, altered content returns 409).
    let trip_uuid = Uuid::now_v7().to_string();
    let created = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&trip_id={trip_uuid}&courier_id={}&ordered_stop={d2}:1&ordered_stop={d1}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    let replay_created = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&trip_id={trip_uuid}&courier_id={}&ordered_stop={d2}:1&ordered_stop={d1}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(replay_created.status(), StatusCode::SEE_OTHER);
    let altered_replay = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&trip_id={trip_uuid}&courier_id={}&ordered_stop={d1}:1&ordered_stop={d2}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(altered_replay.status(), StatusCode::CONFLICT);
    let trips = fleet_trips::list_active_trips_for_establishment(&f.pool, &f.est)
        .await
        .unwrap();
    assert_eq!(trips.len(), 1);
    assert_eq!(trips[0].0.id, trip_uuid);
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
    // Replaying the same order with the old version succeeds idempotently (Finding 8).
    let replay_reorder = post_form(
        &f.app,
        &f.courier_login,
        &format!("/courier/trips/{}/stops", trip.id),
        format!(
            "_csrf={}&version=1&delivery_id={d1}&delivery_id={d2}",
            f.courier_login.csrf_token
        ),
    )
    .await;
    assert_eq!(replay_reorder.status(), StatusCode::SEE_OTHER);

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

    // Finding 6: pickup with a stale stop list (e.g. d3 was unassigned after page load) returns 409
    // and picks up NONE of the remaining stops.
    let stale_pickup = post_form(
        &f.app,
        &f.courier_login,
        &format!("/courier/trips/{}/pickup", trip.id),
        format!(
            "_csrf={}&idempotency_key=trip-pick-stale&stop={d2}:2&stop={d1}:2&stop={d3}:2",
            f.courier_login.csrf_token
        ),
    )
    .await;
    assert_eq!(stale_pickup.status(), StatusCode::CONFLICT);
    let d1_still_assigned: String =
        sqlx::query_scalar("SELECT state FROM fleet_deliveries WHERE id = ?")
            .bind(&d1)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(d1_still_assigned, "assigned");

    // Bulk pickup moves all remaining assigned stops at once and replays idempotently.
    for _ in 0..2 {
        let pickup = post_form(
            &f.app,
            &f.courier_login,
            &format!("/courier/trips/{}/pickup", trip.id),
            format!(
                "_csrf={}&idempotency_key=trip-pick-1&stop={d2}:2&stop={d1}:2",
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
async fn failed_trip_stop_can_be_reassigned_and_visible_reorder_skips_delivered_middle_stop() {
    let f = Fixture::new().await;
    let c2 = couriers::create_courier(
        &f.pool,
        CourierInput {
            establishment_id: &f.est,
            display_name: "Ana Reserva",
            phone: "",
            vehicle_kind: "bicycle",
            fee_per_delivery_centavos: 900,
        },
    )
    .await
    .unwrap();
    let d1 = f.delivery("STOP-1", "Rua 1, 1").await;
    let d2 = f.delivery("STOP-2", "Rua 2, 2").await;
    let d3 = f.delivery("STOP-3", "Rua 3, 3").await;
    sqlx::query("UPDATE fleet_deliveries SET notes = 'Portão azul' WHERE id = ?")
        .bind(&d1)
        .execute(&f.pool)
        .await
        .unwrap();

    let created = post_form(
        &f.app,
        &f.owner,
        "/dashboard/fleet/trips",
        format!(
            "_csrf={}&courier_id={}&ordered_stop={d1}:1&ordered_stop={d2}:1&ordered_stop={d3}:1",
            f.owner.csrf_token, f.courier_id
        ),
    )
    .await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    let (trip, _) = fleet_trips::list_active_trips_for_establishment(&f.pool, &f.est)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let pickup = post_form(
        &f.app,
        &f.courier_login,
        &format!("/courier/trips/{}/pickup", trip.id),
        format!(
            "_csrf={}&idempotency_key=pick-vis&stop={d1}:2&stop={d2}:2&stop={d3}:2",
            f.courier_login.csrf_token
        ),
    )
    .await;
    assert_eq!(pickup.status(), StatusCode::SEE_OTHER);

    // Deliver the middle stop (d2). Visible stops are now d1 and d3.
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &d2,
            to_state: DeliveryState::Delivered,
            expected_version: 3,
            actor: Actor::Courier,
            actor_account_id: Some(&f.courier_login.account.id),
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
    let board_mid = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    // Finding 1: trip stop renders manual notes and the fail action from the shared partial.
    assert!(board_mid.contains("Portão azul"), "{board_mid}");
    assert!(board_mid.contains("Registrar falha"), "{board_mid}");
    // Finding 9: move_up on d3 swaps directly with visible neighbor d1 -> [d3, d2, d1].
    let expected_hidden = format!(
        "<input type=\"hidden\" name=\"delivery_id\" value=\"{d3}\"><input type=\"hidden\" name=\"delivery_id\" value=\"{d2}\"><input type=\"hidden\" name=\"delivery_id\" value=\"{d1}\">"
    );
    assert!(board_mid.contains(&expected_hidden), "{board_mid}");

    // Fail d1 -> board renders reassign form inside the trip block, and reassigning moves d1 out of the trip.
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &d1,
            to_state: DeliveryState::Failed,
            expected_version: 3,
            actor: Actor::Courier,
            actor_account_id: Some(&f.courier_login.account.id),
            courier_id: None,
            proof_code: None,
            proof_note: None,
            incident_reason: Some("customer_absent"),
            incident_note: Some("Sem resposta"),
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    let board_failed = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(
        board_failed.contains(&format!("/dashboard/fleet/deliveries/{d1}/transition")),
        "{board_failed}"
    );
    assert!(
        board_failed.contains("value=\"assigned\""),
        "{board_failed}"
    );
    let reassigned = post_form(
        &f.app,
        &f.owner,
        &format!("/dashboard/fleet/deliveries/{d1}/transition"),
        format!(
            "_csrf={}&version=4&to=assigned&courier_id={c2}",
            f.owner.csrf_token
        ),
    )
    .await;
    assert_eq!(reassigned.status(), StatusCode::SEE_OTHER);
    let trips_after = fleet_trips::list_active_trips_for_establishment(&f.pool, &f.est)
        .await
        .unwrap();
    assert_eq!(trips_after.len(), 1);
    assert!(
        !trips_after[0].1.iter().any(|s| s.delivery_id == d1),
        "reassigned failed stop must leave the trip"
    );
    let d1_courier: String =
        sqlx::query_scalar("SELECT courier_id FROM fleet_deliveries WHERE id = ?")
            .bind(&d1)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(d1_courier, c2);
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

    // Use fixed past dates so reversals stamped with Utc::now() can never collide with exported days.
    // 2025-05-11T02:30:00Z -> 2025-05-10 22:30 local in America/Manaus (-04:00).
    // Also insert a second entry using `+00:00` offset at 2025-05-11T02:45:00+00:00.
    let entry_id = Uuid::now_v7().to_string();
    let entry_id_offset = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO fleet_courier_payout_entries (
            id, establishment_id, courier_id, kind, amount_centavos,
            delivery_id, reverses_entry_id, note, created_by_account_id, created_at
         ) VALUES (?, ?, ?, 'adjustment', 1200, NULL, NULL, '=cmd|''bad''', ?, '2025-05-11T02:30:00Z'),
                  (?, ?, ?, 'adjustment', 300, NULL, NULL, 'offset check', ?, '2025-05-11T02:45:00+00:00')",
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

    // Manager cannot export (`data.export` is owner only).
    let mgr = manager(&f.pool, &f.est, "tr-mgr@example.test").await;
    let mgr_export = get(&f.app, &mgr, "/dashboard/fleet/payouts/export").await;
    assert_eq!(mgr_export.status(), StatusCode::FORBIDDEN);

    // Owner exports Manaus local day 2025-05-10 -> includes the 2025-05-11T02:30:00Z and +00:00 entries!
    let csv_resp = get(
        &f.app,
        &f.owner,
        "/dashboard/fleet/payouts/export?from=2025-05-10&to=2025-05-10",
    )
    .await;
    assert_eq!(csv_resp.status(), StatusCode::OK);
    assert_eq!(csv_resp.headers()["cache-control"], "no-store");
    let csv = body_text(csv_resp).await;
    assert!(csv.starts_with(
        "entry_id,created_at,courier_id,courier_name,kind,amount_centavos,delivery_id,order_number,external_reference,reverses_entry_id,note\r\n"
    ));
    assert!(
        csv.lines()
            .skip(1)
            .any(|l| l.starts_with(&format!("{entry_id},"))),
        "{csv}"
    );
    assert!(
        csv.lines()
            .skip(1)
            .any(|l| l.starts_with(&format!("{entry_id_offset},"))),
        "{csv}"
    );
    assert!(csv.contains(",1200,"), "amount stays raw signed integer");
    assert!(csv.contains("\"'=cmd|'bad'\""), "formula neutralized");
    assert!(
        csv.contains("\"'=SUM(1) Marcos\""),
        "courier name neutralized"
    );

    // Wrong day (2025-05-11 in Manaus) must exclude the 2025-05-11T02:30:00Z and +00:00 entries.
    let next_day = body_text(
        get(
            &f.app,
            &f.owner,
            "/dashboard/fleet/payouts/export?from=2025-05-11&to=2025-05-11",
        )
        .await,
    )
    .await;
    assert!(
        !next_day
            .lines()
            .skip(1)
            .any(|l| l.starts_with(&format!("{entry_id},")))
    );
    assert!(
        !next_day
            .lines()
            .skip(1)
            .any(|l| l.starts_with(&format!("{entry_id_offset},")))
    );

    // Also verify the payouts page renders period totals and export button for owner.
    let payouts_html = body_text(
        get(
            &f.app,
            &f.owner,
            "/dashboard/fleet/payouts?from=2025-05-10&to=2025-05-10",
        )
        .await,
    )
    .await
    .replace("&#38;", "&")
    .replace("&amp;", "&");
    assert!(
        payouts_html.contains("/dashboard/fleet/payouts/export?from=2025-05-10&to=2025-05-10"),
        "{payouts_html}"
    );

    // Double reversal refused (409).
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
}
