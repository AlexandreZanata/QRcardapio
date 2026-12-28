//! The store completes an order by hand while its delivery is still open (ADR-027).

use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use qrcardapio::infrastructure::security::sha256_hex;

use super::*;

const CONSUMER: &str = "fleet.deliveries.order_completed";
const ORIGIN: &str = "https://menu.example.test";

impl Fixture {
    /// The "Entregue" button of the order center.
    async fn complete_by_hand(&self, order_id: &str) {
        let response = post_form(
            &self.app,
            &self.owner,
            &format!("/dashboard/delivery/orders/{order_id}/transition"),
            format!(
                "_csrf={}&to=completed&expected_version=1",
                self.owner.csrf_token
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let state: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
            .bind(order_id)
            .fetch_one(&self.pool)
            .await
            .unwrap();
        assert_eq!(state, "completed");
    }

    async fn dispatch_all(&self) {
        while dispatch_batch(&self.pool, CONSUMERS, Utc::now())
            .await
            .unwrap()
            > 0
        {}
    }

    /// `(state, version)` of a delivery.
    async fn delivery(&self, id: &str) -> (String, i64) {
        sqlx::query_as("SELECT state, version FROM fleet_deliveries WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn tracking_json(&self, public_id: &str) -> Value {
        let (status, raw, _, _) = self.track(public_id, None).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str(&raw).unwrap()
    }

    async fn rate(&self, public_id: &str) -> StatusCode {
        self.app
            .clone()
            .oneshot(
                Request::post(format!(
                    "/api/storefront/v1/{}/orders/{public_id}/rating",
                    self.slug
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, ORIGIN)
                .body(Body::from(
                    json!({ "cancel_token": "token", "stars": 5, "comment": "" }).to_string(),
                ))
                .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    async fn proof_codes(&self, delivery_id: &str) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM fleet_delivery_proof_codes WHERE delivery_id = ?")
            .bind(delivery_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn assign(&self, id: &str) {
        self.move_delivery(
            id,
            DeliveryState::Assigned,
            Actor::Owner,
            Some(&self.courier_id),
            None,
            None,
        )
        .await
        .unwrap();
    }

    async fn pick_up(&self, id: &str) {
        self.move_delivery(
            id,
            DeliveryState::PickedUp,
            Actor::Courier,
            Some(&self.courier_id),
            None,
            None,
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn the_customer_keeps_the_code_and_rates_only_after_the_delivery_ends() {
    let f = Fixture::new().await;
    couriers::set_proof_mode(&f.pool, &f.est, "code")
        .await
        .unwrap();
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
    let (order, public_id, delivery) = f.create_ready_order(51, "ready").await;
    let customer = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Maria', '+5511999990000', datetime('now'), datetime('now'))",
    )
    .bind(&customer)
    .bind(&f.est)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_customers (establishment_id, order_id, customer_id) VALUES (?, ?, ?)",
    )
    .bind(&f.est)
    .bind(&order)
    .bind(&customer)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE delivery_order_metadata SET cancel_token_hash = ? WHERE order_id = ?")
        .bind(sha256_hex("token"))
        .bind(&order)
        .execute(&f.pool)
        .await
        .unwrap();
    f.assign(&delivery).await;
    f.pick_up(&delivery).await;
    let code = f.tracking_json(&public_id).await["proof_code"]
        .as_str()
        .unwrap()
        .to_owned();

    f.complete_by_hand(&order).await;
    f.dispatch_all().await;

    // The courier still has the food and must ask for the code.
    assert_eq!(f.delivery(&delivery).await.0, "picked_up");
    let (_, raw, open_etag, _) = f.track(&public_id, None).await;
    let open: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(open["state"], "completed");
    assert_eq!(open["proof_code"], code.as_str());
    assert_eq!(open["delivery_in_progress"], true);
    assert!(open.get("courier").is_none(), "only while ready: {open}");
    assert!(open.get("can_rate").is_none(), "{open}");
    assert_eq!(f.rate(&public_id).await, StatusCode::CONFLICT);

    f.move_delivery(
        &delivery,
        DeliveryState::Delivered,
        Actor::Courier,
        Some(&f.courier_id),
        Some(&code),
        None,
    )
    .await
    .unwrap();
    let (status, raw, _, _) = f.track(&public_id, open_etag.as_deref()).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the end of the delivery changes the ETag"
    );
    let done: Value = serde_json::from_str(&raw).unwrap();
    assert!(done.get("proof_code").is_none(), "{done}");
    assert!(done.get("delivery_in_progress").is_none(), "{done}");
    assert_eq!(done["can_rate"], true);
    assert_eq!(f.rate(&public_id).await, StatusCode::CREATED);
}

#[tokio::test]
async fn completion_cancels_only_a_waiting_delivery_and_replay_changes_nothing() {
    let f = Fixture::new().await;
    couriers::set_proof_mode(&f.pool, &f.est, "code")
        .await
        .unwrap();
    let (waiting_order, _, waiting) = f.create_ready_order(61, "ready").await;
    let (queued_order, _, back_in_queue) = f.create_ready_order(62, "ready").await;
    let (assigned_order, _, assigned) = f.create_ready_order(63, "ready").await;
    let (requeued_order, _, requeued) = f.create_ready_order(64, "ready").await;
    let (failed_order, _, failed) = f.create_ready_order(65, "ready").await;
    let (_, _, untouched) = f.create_ready_order(66, "ready").await;

    let offered_at = Utc::now();
    sqlx::query(
        "INSERT INTO fleet_delivery_offers (
            id, establishment_id, delivery_id, courier_id, state,
            delivery_version, offered_at, expires_at
         ) VALUES (?, ?, ?, ?, 'open', 1, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&f.est)
    .bind(&waiting)
    .bind(&f.courier_id)
    .bind(offered_at.to_rfc3339())
    .bind((offered_at + Duration::minutes(5)).timestamp())
    .execute(&f.pool)
    .await
    .unwrap();
    for id in [&back_in_queue, &assigned, &requeued, &failed] {
        f.assign(id).await;
    }
    // Declined a minute before the order was completed: nobody has it any more.
    f.move_delivery(
        &back_in_queue,
        DeliveryState::Pending,
        Actor::Owner,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE fleet_deliveries SET updated_at = ? WHERE id = ?")
        .bind((Utc::now() - Duration::minutes(1)).to_rfc3339())
        .bind(&back_in_queue)
        .execute(&f.pool)
        .await
        .unwrap();
    f.pick_up(&failed).await;
    sqlx::query("UPDATE fleet_deliveries SET state = 'failed' WHERE id = ?")
        .bind(&failed)
        .execute(&f.pool)
        .await
        .unwrap();

    for order in [
        &waiting_order,
        &queued_order,
        &assigned_order,
        &requeued_order,
        &failed_order,
    ] {
        f.complete_by_hand(order).await;
    }
    // The store takes this one from the courier a minute after the completion, before the event is
    // handled: the delivery is wanted again.
    f.move_delivery(
        &requeued,
        DeliveryState::Pending,
        Actor::Owner,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE fleet_deliveries SET updated_at = ? WHERE id = ?")
        .bind((Utc::now() + Duration::minutes(1)).to_rfc3339())
        .bind(&requeued)
        .execute(&f.pool)
        .await
        .unwrap();
    f.dispatch_all().await;

    let all = [
        (&waiting, "cancelled"),
        (&back_in_queue, "cancelled"),
        (&assigned, "assigned"),
        (&requeued, "pending"),
        (&failed, "failed"),
        (&untouched, "pending"),
    ];
    for (id, state) in all {
        assert_eq!(f.delivery(id).await.0, state);
        assert_eq!(
            f.proof_codes(id).await,
            i64::from(state != "cancelled"),
            "{state}"
        );
    }
    let offer: String =
        sqlx::query_scalar("SELECT state FROM fleet_delivery_offers WHERE delivery_id = ?")
            .bind(&waiting)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(offer, "withdrawn");
    let author: String = sqlx::query_scalar(
        "SELECT actor_role FROM fleet_delivery_transitions
         WHERE delivery_id = ? AND to_state = 'cancelled'",
    )
    .bind(&waiting)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(author, "system");

    // A database that ran without this consumer has no checkpoint for it: every old event returns.
    let mut before = Vec::new();
    for (id, _) in all {
        before.push(f.delivery(id).await);
    }
    let events = "SELECT COUNT(*) FROM domain_events";
    let events_before: i64 = sqlx::query_scalar(events).fetch_one(&f.pool).await.unwrap();
    let deleted = sqlx::query("DELETE FROM event_consumer_checkpoints WHERE consumer = ?")
        .bind(CONSUMER)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(deleted.rows_affected(), 1);
    f.dispatch_all().await;
    let replayed: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM event_consumer_receipts WHERE consumer = ?")
            .bind(CONSUMER)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(replayed, 5);
    let mut after = Vec::new();
    for (id, _) in all {
        after.push(f.delivery(id).await);
    }
    assert_eq!(before, after);
    let events_after: i64 = sqlx::query_scalar(events).fetch_one(&f.pool).await.unwrap();
    assert_eq!(events_before, events_after);

    // `OrderReady` handled late: the order is complete, so no delivery comes back.
    let ready = StoredEvent {
        seq: 999,
        event_id: Uuid::now_v7().to_string(),
        event_type: EventType::OrderReady.as_str().to_owned(),
        event_version: 1,
        establishment_id: f.est.clone(),
        aggregate_type: "order".to_owned(),
        aggregate_id: waiting_order.clone(),
        correlation_id: waiting_order.clone(),
        causation_id: None,
        occurred_at: Utc::now().to_rfc3339(),
        payload: json!({ "order_id": waiting_order }).to_string(),
    };
    let mut tx = f.pool.begin().await.unwrap();
    deliveries::handle_order_ready(&mut tx, &ready)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let deliveries_of_order: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fleet_deliveries WHERE order_id = ?")
            .bind(&waiting_order)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(deliveries_of_order, 1);
}

#[tokio::test]
async fn a_failed_delivery_does_not_block_the_rating() {
    let f = Fixture::new().await;
    let (order, _, delivery) = f.create_ready_order(71, "ready").await;
    f.assign(&delivery).await;
    let mut tx = f.pool.begin().await.unwrap();
    assert!(
        fleet_dispatch::delivery_in_progress_in(&mut tx, &f.est, &order)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE fleet_deliveries SET state = 'failed' WHERE id = ?")
        .bind(&delivery)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        !fleet_dispatch::delivery_in_progress_in(&mut tx, &f.est, &order)
            .await
            .unwrap()
    );
    assert!(
        !fleet_dispatch::delivery_in_progress_in(&mut tx, "other-establishment", &order)
            .await
            .unwrap()
    );
}
