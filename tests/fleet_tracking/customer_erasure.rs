//! LGPD erasure of a customer reaches the copy of the address and the notes kept by Fleet.

use super::*;

const MIGRATION: &str =
    include_str!("../../migrations/20261227000043_fleet_offers_trips_tracking.sql");
/// Everything typed about the erased customer, one marker per place it is stored.
const PRIVATE: [&str; 4] = [
    "Rua Flores",
    "Apto 4",
    "Entregue ao vizinho",
    "Portao errado",
];

impl Fixture {
    async fn customer(&self, name: &str, phone: &str, orders: &[&str]) -> String {
        let id = Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
             VALUES (?, ?, ?, ?, datetime('now'), datetime('now'))",
        )
        .bind(&id)
        .bind(&self.est)
        .bind(name)
        .bind(phone)
        .execute(&self.pool)
        .await
        .unwrap();
        for order in orders {
            sqlx::query(
                "INSERT INTO order_customers (establishment_id, order_id, customer_id)
                 VALUES (?, ?, ?)",
            )
            .bind(&self.est)
            .bind(order)
            .bind(&id)
            .execute(&self.pool)
            .await
            .unwrap();
        }
        id
    }

    async fn page(&self, login: &AuthSuccess, path: &str) -> String {
        let response = get(&self.app, login, path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    /// `(address, proof notes, incident notes)` stored by Fleet for a delivery.
    async fn stored(&self, delivery_id: &str) -> (String, String, String) {
        sqlx::query_as(
            "SELECT dropoff_address,
                    (SELECT COALESCE(group_concat(note, '|'), '') FROM fleet_delivery_proofs
                     WHERE delivery_id = d.id),
                    (SELECT COALESCE(group_concat(note, '|'), '') FROM fleet_delivery_incidents
                     WHERE delivery_id = d.id)
             FROM fleet_deliveries d WHERE d.id = ?",
        )
        .bind(delivery_id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// Delivered after a failed attempt, so it has an incident, a proof note and a payout entry.
    async fn deliver_after_a_failure(&self, id: &str, proof: &str, incident: &str) {
        for (to, actor, note, incident) in [
            (DeliveryState::Assigned, Actor::Owner, None, None),
            (DeliveryState::PickedUp, Actor::Courier, None, None),
            (DeliveryState::Failed, Actor::Courier, None, Some(incident)),
            (DeliveryState::Assigned, Actor::Owner, None, None),
            (DeliveryState::PickedUp, Actor::Courier, None, None),
            (DeliveryState::Delivered, Actor::Courier, Some(proof), None),
        ] {
            let version: i64 =
                sqlx::query_scalar("SELECT version FROM fleet_deliveries WHERE id = ?")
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
                    expected_version: version,
                    actor,
                    actor_account_id: Some(&self.courier_login.account.id),
                    courier_id: Some(&self.courier_id),
                    proof_code: None,
                    proof_note: note,
                    incident_reason: incident.map(|_| "other"),
                    incident_note: incident,
                    idempotency_key: None,
                },
            )
            .await
            .unwrap();
        }
    }
}

#[tokio::test]
async fn erasure_clears_the_fleet_copy_everywhere_and_only_for_that_customer() {
    let f = Fixture::new().await;
    couriers::set_proof_mode(&f.pool, &f.est, "any")
        .await
        .unwrap();
    let (done_order, done_public, done) = f.create_ready_order(81, "ready").await;
    let (open_order, open_public, open) = f.create_ready_order(82, "ready").await;
    let (kept_order, _, kept) = f.create_ready_order(83, "ready").await;
    sqlx::query("UPDATE fleet_deliveries SET dropoff_address = 'Avenida Mantida, 9' WHERE id = ?")
        .bind(&kept)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE order_delivery_details
         SET street = 'Avenida Mantida', street_number = '9', complement = '', reference = ''
         WHERE order_id = ?",
    )
    .bind(&kept_order)
    .execute(&f.pool)
    .await
    .unwrap();
    f.deliver_after_a_failure(&done, "Entregue ao vizinho", "Portao errado")
        .await;
    f.deliver_after_a_failure(&kept, "Com o porteiro", "Sem troco")
        .await;
    f.move_delivery(
        &open,
        DeliveryState::Assigned,
        Actor::Owner,
        Some(&f.courier_id),
        None,
        None,
    )
    .await
    .unwrap();
    let erased = f
        .customer("Maria", "+5511999990000", &[&done_order, &open_order])
        .await;
    f.customer("Joana", "+5511999990001", &[&kept_order]).await;

    // Before: the address and both notes are stored, and staff see the address.
    let (address, proof, incident) = f.stored(&done).await;
    assert!(address.contains("Rua Flores"), "{address}");
    assert_eq!(proof, "Entregue ao vizinho");
    assert_eq!(incident, "Portao errado");
    let kept_before = f.stored(&kept).await;
    assert!(
        f.page(&f.courier_login, "/courier")
            .await
            .contains("Rua Flores")
    );

    let response = post_form(
        &f.app,
        &f.owner,
        &format!("/dashboard/customers/{erased}/erase"),
        format!("_csrf={}&confirm=1", f.owner.csrf_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let blank = ("—".to_owned(), String::new(), String::new());
    assert_eq!(f.stored(&done).await, blank);
    assert_eq!(f.stored(&open).await, blank);
    assert_eq!(f.stored(&kept).await, kept_before, "another customer");

    // Board and history, courier page, customer page and payout CSV.
    for (login, path) in [
        (&f.owner, "/dashboard/fleet"),
        (&f.owner, "/dashboard/fleet/payouts"),
        (&f.owner, "/dashboard/fleet/payouts/export"),
        (&f.courier_login, "/courier"),
    ] {
        let page = f.page(login, path).await;
        for marker in PRIVATE {
            assert!(!page.contains(marker), "{path} still shows {marker}");
        }
    }
    assert!(
        f.page(&f.owner, "/dashboard/fleet")
            .await
            .contains("Avenida Mantida"),
        "the history still shows the address of another customer"
    );
    for public_id in [&done_public, &open_public] {
        let (status, raw, _, _) = f.track(public_id, None).await;
        assert_eq!(status, StatusCode::OK);
        for marker in PRIVATE {
            assert!(!raw.contains(marker), "{marker}: {raw}");
        }
    }

    // Customers erased before the migration: the data is still there and the trigger never fires.
    for id in [&done, &open] {
        sqlx::query("UPDATE fleet_deliveries SET dropoff_address = 'Rua Flores, 123' WHERE id = ?")
            .bind(id)
            .execute(&f.pool)
            .await
            .unwrap();
    }
    for table in ["fleet_delivery_proofs", "fleet_delivery_incidents"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET note = 'Portao errado' WHERE delivery_id = ?"
        )))
        .bind(&done)
        .execute(&f.pool)
        .await
        .unwrap();
    }
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&f.pool).await.unwrap();
        assert_eq!(f.stored(&done).await, blank);
        assert_eq!(f.stored(&open).await, blank);
        assert_eq!(f.stored(&kept).await, kept_before);
    }
}
