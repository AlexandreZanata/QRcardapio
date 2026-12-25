//! When a position is accepted, for which deliveries, and when it disappears.

use axum::http::StatusCode;
use chrono::Utc;

use qrcardapio::application::fleet::locations::sweep_locations;
use qrcardapio::domain::commerce::state_machine::DeliveryState;
use qrcardapio::domain::fleet::location::{CourierCoordinates, LOCATION_TTL_SECS};

use super::support::*;
use super::{Fleet, PAULISTA, body_text};

#[tokio::test]
async fn sharing_needs_csrf_opt_in_valid_integers_and_an_assigned_delivery() {
    let f = Fleet::new().await;
    let courier = f.courier("loc-rules").await;
    let forged = "_csrf=bad&enabled=1".to_owned();
    let refused = post_form(&f.app, &courier.login, "/courier/location/consent", forged).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let forged = format!("_csrf=bad&{PAULISTA}");
    let refused = post_form(&f.app, &courier.login, "/courier/location", forged).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    f.delivery().await;
    assert_eq!(f.report(&courier, PAULISTA).await, StatusCode::FORBIDDEN);
    f.consent(&courier, true).await;
    // A pending delivery exists, but nothing is assigned to this courier.
    assert_eq!(f.report(&courier, PAULISTA).await, StatusCode::NOT_FOUND);
    f.assigned_to(&courier).await;
    for bad in [
        "latitude_e6=95000000&longitude_e6=-46633308&accuracy_m=10",
        "latitude_e6=-23.55&longitude_e6=-46.63&accuracy_m=10",
    ] {
        let status = f.report(&courier, bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert_eq!(f.locations(&f.owner).await.trim(), "[]");
    assert_eq!(f.report(&courier, PAULISTA).await, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn only_the_last_position_is_kept_until_opt_out_or_the_end_of_the_delivery() {
    let f = Fleet::new().await;
    let courier = f.courier("loc-last").await;
    let delivery = f.assigned_to(&courier).await;
    f.consent(&courier, true).await;
    let first = "latitude_e6=-23550520&longitude_e6=-46633308&accuracy_m=15";
    assert_eq!(f.report(&courier, first).await, StatusCode::NO_CONTENT);
    assert_eq!(f.report(&courier, PAULISTA).await, StatusCode::NO_CONTENT);
    let shown = f.locations(&f.owner).await;
    assert!(shown.contains("-23561414") && shown.contains("-46655881"));
    assert!(!shown.contains("-23550520"));
    let board = body_text(get(&f.app, &f.owner, "/dashboard/fleet").await).await;
    assert!(board.contains("-23.561414, -46.655881"));

    f.consent(&courier, false).await;
    assert_eq!(f.locations(&f.owner).await.trim(), "[]");

    f.consent(&courier, true).await;
    f.report(&courier, PAULISTA).await;
    for (version, to) in [(2, "picked_up"), (3, "delivered")] {
        let path = format!("/courier/deliveries/{delivery}/transition");
        let form = format!(
            "_csrf={}&version={version}&to={to}",
            courier.login.csrf_token
        );
        let moved = post_form(&f.app, &courier.login, &path, form).await;
        assert_eq!(moved.status(), StatusCode::SEE_OTHER);
    }
    // The handler already dropped the entry; nothing is left even for the sweep.
    let later = Utc::now().timestamp() + LOCATION_TTL_SECS + 1;
    assert_eq!(f.store.prune_expired(later), 0);
}

/// The previous courier's page stays open and keeps posting after a reassignment.
#[tokio::test]
async fn a_previous_courier_cannot_remove_the_position_of_the_new_one() {
    let f = Fleet::new().await;
    let previous = f.courier("loc-previous").await;
    let current = f.courier("loc-current").await;
    f.consent(&previous, true).await;
    f.consent(&current, true).await;
    let delivery = f.assigned_to(&previous).await;
    assert_eq!(f.report(&previous, PAULISTA).await, StatusCode::NO_CONTENT);

    f.transition(&delivery, DeliveryState::Pending, None).await;
    f.transition(&delivery, DeliveryState::Assigned, Some(&current.id))
        .await;
    let position = "latitude_e6=-23000001&longitude_e6=-46000001&accuracy_m=5";
    assert_eq!(f.report(&current, position).await, StatusCode::NO_CONTENT);
    // Older pages still name the delivery; the field must have no effect.
    let old_page = format!("delivery_id={delivery}&{PAULISTA}");
    assert_eq!(f.report(&previous, &old_page).await, StatusCode::NOT_FOUND);
    let shown = f.locations(&f.owner).await;
    assert!(shown.contains("-23000001"), "{shown}");
    assert!(!shown.contains("-23561414"));
}

#[tokio::test]
async fn one_position_covers_every_delivery_assigned_to_the_courier() {
    let f = Fleet::new().await;
    let courier = f.courier("loc-many").await;
    f.consent(&courier, true).await;
    let first = f.assigned_to(&courier).await;
    let second = f.assigned_to(&courier).await;
    assert_eq!(f.report(&courier, PAULISTA).await, StatusCode::NO_CONTENT);
    let shown = f.locations(&f.owner).await;
    assert!(shown.contains(&first) && shown.contains(&second));

    // Ending one delivery keeps sharing for the other.
    f.transition(&first, DeliveryState::Pending, None).await;
    let shown = f.locations(&f.owner).await;
    assert!(!shown.contains(&first) && shown.contains(&second));
    assert_eq!(f.report(&courier, PAULISTA).await, StatusCode::NO_CONTENT);
}

/// Outbox consumers end deliveries without holding the store, and nobody may open the board.
#[tokio::test]
async fn the_sweep_drops_expired_ended_and_deactivated_positions() {
    let f = Fleet::new().await;
    let courier = f.courier("loc-sweep").await;
    f.consent(&courier, true).await;
    let ended = f.assigned_to(&courier).await;
    let active = f.assigned_to(&courier).await;
    let now = Utc::now().timestamp();
    let expired = now + LOCATION_TTL_SECS + 1;
    let coords = CourierCoordinates::from_ints(-23_550_000, -46_630_000, 5).unwrap();
    f.store.set(&f.est, &active, &courier.id, coords, now);
    assert_eq!(f.store.prune_expired(expired), 1);

    f.store.set(&f.est, &ended, &courier.id, coords, now);
    f.transition(&ended, DeliveryState::Pending, None).await;
    sweep_locations(&f.pool, &f.store, now).await.unwrap();
    assert_eq!(f.store.prune_expired(expired), 0);

    f.store.set(&f.est, &active, &courier.id, coords, now);
    sweep_locations(&f.pool, &f.store, now).await.unwrap();
    assert!(f.locations(&f.owner).await.contains(&active));
    sqlx::query("UPDATE fleet_couriers SET is_active = 0 WHERE id = ?")
        .bind(&courier.id)
        .execute(&f.pool)
        .await
        .unwrap();
    sweep_locations(&f.pool, &f.store, now).await.unwrap();
    assert_eq!(f.store.prune_expired(expired), 0);
}
