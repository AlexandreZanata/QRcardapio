//! A notice that cannot be queued never undoes the rating, the offer or the assignment.

use chrono::{Duration, Utc};

use qrcardapio::application::fleet::deliveries::{
    self, DeliveryTransitionInput, RegisterDeliveryInput,
};
use qrcardapio::application::fleet::dispatch_settings::{self, DispatchSettingsInput};
use qrcardapio::application::fleet::offers;
use qrcardapio::application::notifications::feed;
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::fleet::DeliverySource;
use qrcardapio::i18n::Locale;

use crate::{ENFORCEMENT, Fixture, new_public_id, sub_endpoint};

impl Fixture {
    /// Lets one notice into the queue and fails at the next, on every connection of the pool.
    async fn break_queue(&self) {
        sqlx::query(
            "CREATE TRIGGER fail_notify BEFORE INSERT ON notification_queue
             WHEN (SELECT COUNT(*) FROM notification_queue) > 0
             BEGIN SELECT RAISE(ABORT, 'forced notify error'); END;",
        )
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// The first notice was undone together with the one that failed.
    async fn repair_queue(&self) {
        assert_eq!(self.count("notification_queue").await, 0);
        sqlx::query("DROP TRIGGER fail_notify")
            .execute(&self.pool)
            .await
            .unwrap();
    }

    pub async fn manual_delivery(&self) -> String {
        deliveries::register_delivery(
            &self.pool,
            RegisterDeliveryInput {
                establishment_id: &self.est,
                source: DeliverySource::Manual,
                external_reference: "",
                recipient_label: "",
                dropoff_address: "Rua Um, 1",
                notes: "",
                collect_centavos: 0,
            },
        )
        .await
        .unwrap()
        .0
    }

    pub async fn offer_automatically(&self) {
        dispatch_settings::save_settings(
            &self.pool,
            &self.est,
            DispatchSettingsInput {
                auto_assign_enabled: true,
                offer_timeout_seconds: 120,
                max_active_per_courier: 5,
                customer_tracking_enabled: false,
            },
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn a_failed_notice_keeps_the_rating() {
    let f = Fixture::new("notify-keep-rating").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    for phone in ["rating-1", "rating-2"] {
        f.register_team_device(
            &f.owner.account.id,
            MemberRole::Owner,
            &sub_endpoint("google", phone),
            now - Duration::seconds(5),
        )
        .await;
    }
    f.seed_order(
        &f.est,
        "ord-keep",
        &new_public_id(),
        99,
        "delivery",
        "delivery",
        "completed",
        now,
    )
    .await;

    f.break_queue().await;
    let mut tx = f.pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO order_ratings (order_id, establishment_id, stars, comment, reply, created_at, updated_at)
         VALUES ('ord-keep', ?, 1, '', '', ?, ?)",
    )
    .bind(&f.est)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&mut *tx)
    .await
    .unwrap();
    feed::enqueue_low_rating_in(&mut tx, &f.est, "ord-keep", now.timestamp()).await;
    tx.commit().await.unwrap();
    assert_eq!(f.count("order_ratings").await, 1);

    // The same call without the forced error reaches both phones, so the error did happen above.
    f.repair_queue().await;
    let mut tx = f.pool.begin().await.unwrap();
    feed::enqueue_low_rating_in(&mut tx, &f.est, "ord-keep", now.timestamp()).await;
    tx.commit().await.unwrap();
    assert_eq!(f.count("notification_queue").await, 2);
}

#[tokio::test]
async fn a_failed_notice_keeps_the_offer_and_the_assignment() {
    let f = Fixture::new("notify-keep-fleet").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let (courier, courier_id) = f.add_courier("notify-keep-c", Locale::PtBr).await;
    for phone in ["fleet-1", "fleet-2"] {
        f.register_courier_device(
            &courier.account.id,
            &sub_endpoint("google", phone),
            now - Duration::seconds(5),
        )
        .await;
    }
    f.offer_automatically().await;
    let delivery = f.manual_delivery().await;

    f.break_queue().await;
    offers::run_due(&f.pool, ENFORCEMENT, now).await.unwrap();
    let offer: (String, i64) =
        sqlx::query_as("SELECT state, expires_at FROM fleet_delivery_offers WHERE delivery_id = ?")
            .bind(&delivery)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(offer.0, "open");
    f.repair_queue().await;
    let mut tx = f.pool.begin().await.unwrap();
    feed::enqueue_courier_offer_in(
        &mut tx,
        &f.est,
        &delivery,
        &courier_id,
        offer.1,
        now.timestamp(),
    )
    .await;
    tx.commit().await.unwrap();
    assert_eq!(f.drain_fake(now).await.len(), 2);

    sqlx::query("DELETE FROM notification_queue")
        .execute(&f.pool)
        .await
        .unwrap();
    f.break_queue().await;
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
            to_state: DeliveryState::Assigned,
            expected_version: version,
            actor: Actor::Owner,
            actor_account_id: Some(&f.owner.account.id),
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
    let assigned: (String, Option<String>, i64) = sqlx::query_as(
        "SELECT state, courier_id, assignment_no FROM fleet_deliveries WHERE id = ?",
    )
    .bind(&delivery)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        (assigned.0.as_str(), assigned.1.as_ref()),
        ("assigned", Some(&courier_id))
    );
    f.repair_queue().await;
    let mut tx = f.pool.begin().await.unwrap();
    feed::enqueue_courier_assigned_in(
        &mut tx,
        &f.est,
        &delivery,
        &courier_id,
        assigned.2,
        now.timestamp(),
    )
    .await;
    tx.commit().await.unwrap();
    assert_eq!(f.drain_fake(Utc::now()).await.len(), 2);
}
