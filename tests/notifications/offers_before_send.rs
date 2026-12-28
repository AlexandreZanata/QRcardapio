//! An offer that ended while its notice waited in the queue rings on no phone.

use chrono::{DateTime, Duration, Utc};

use qrcardapio::application::fleet::deliveries::{self, DeliveryTransitionInput};
use qrcardapio::application::fleet::offers;
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::notifications::NotificationKind;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::fleet_couriers;

use crate::{ENFORCEMENT, Fixture, sub_endpoint};

/// Offers one new delivery to the courier. Returns the delivery and the offer.
async fn offer(f: &Fixture, courier_id: &str, now: DateTime<Utc>) -> (String, String) {
    let delivery = f.manual_delivery().await;
    offers::run_due(&f.pool, ENFORCEMENT, now).await.unwrap();
    let mut open = offers::list_courier_offers(&f.pool, &f.est, courier_id, now.timestamp())
        .await
        .unwrap();
    assert_eq!(open.len(), 1);
    (delivery, open.remove(0).id)
}

async fn assert_queued_then_skipped(f: &Fixture, state: &str, delivery: &str, at: DateTime<Utc>) {
    let saved: String =
        sqlx::query_scalar("SELECT state FROM fleet_delivery_offers WHERE delivery_id = ?")
            .bind(delivery)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(saved, state);
    let waiting: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_queue
         WHERE subject_id = ? AND kind = 'courier_offer' AND finished_at IS NULL",
    )
    .bind(delivery)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(waiting, 1, "the notice of the {state} offer was waiting");
    let sent = f.drain_fake(at).await;
    assert!(
        sent.iter()
            .all(|n| n.kind != NotificationKind::CourierOffer),
        "{state}: {sent:?}"
    );
}

#[tokio::test]
async fn answered_withdrawn_and_expired_offers_are_not_sent() {
    let f = Fixture::new("notify-ended").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let (courier, courier_id) = f.add_courier("notify-ended-c", Locale::PtBr).await;
    f.register_courier_device(
        &courier.account.id,
        &sub_endpoint("google", "ended"),
        now - Duration::seconds(5),
    )
    .await;
    f.offer_automatically().await;
    let row = fleet_couriers::get_courier(&f.pool, &f.est, &courier_id)
        .await
        .unwrap()
        .unwrap();

    // Control: the offer that is still open is sent.
    let (_, still_open) = offer(&f, &courier_id, now).await;
    let sent = f.drain_fake(now).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].kind, NotificationKind::CourierOffer);
    offers::decline_offer(&f.pool, &f.est, &still_open, &courier_id, now)
        .await
        .unwrap();

    let (delivery, id) = offer(&f, &courier_id, now).await;
    offers::decline_offer(&f.pool, &f.est, &id, &courier_id, now)
        .await
        .unwrap();
    assert_queued_then_skipped(&f, "declined", &delivery, now).await;

    let (delivery, id) = offer(&f, &courier_id, now).await;
    offers::accept_offer(&f.pool, &f.est, &id, &row, &courier.account.id, now)
        .await
        .unwrap();
    assert_queued_then_skipped(&f, "accepted", &delivery, now).await;

    // The store cancels the delivery: the offer is withdrawn.
    let (delivery, _) = offer(&f, &courier_id, now).await;
    let version: i64 = sqlx::query_scalar("SELECT version FROM fleet_deliveries WHERE id = ?")
        .bind(&delivery)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &delivery,
            to_state: DeliveryState::Cancelled,
            expected_version: version,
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
    offers::run_due(&f.pool, ENFORCEMENT, now).await.unwrap();
    assert_queued_then_skipped(&f, "withdrawn", &delivery, now).await;

    let (delivery, _) = offer(&f, &courier_id, now).await;
    let late = now + Duration::seconds(121);
    offers::run_due(&f.pool, ENFORCEMENT, late).await.unwrap();
    assert_queued_then_skipped(&f, "expired", &delivery, late).await;
    // Even if the clock of the queue were behind, the state of the offer decides.
    assert_queued_then_skipped(&f, "expired", &delivery, now).await;
}
