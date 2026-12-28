use chrono::{Duration, Utc};
use serde_json::json;
use uuid::Uuid;

use qrcardapio::application::fleet::deliveries::{
    self, DeliveryTransitionInput, RegisterDeliveryInput,
};
use qrcardapio::application::fleet::dispatch_settings::{self, DispatchSettingsInput};
use qrcardapio::application::fleet::offers;
use qrcardapio::application::fleet::trips;
use qrcardapio::application::notifications::feed;
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::events::EventType;
use qrcardapio::domain::fleet::DeliverySource;
use qrcardapio::domain::notifications::NotificationKind;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::table_tabs;

use crate::{Fixture, assert_no_pii, new_public_id, sub_endpoint};

#[tokio::test]
async fn every_team_kind_delivers_localized_without_pii_and_with_right_paths() {
    let f = Fixture::new("notify-team-kinds").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();

    let manager_en = f
        .add_staff("notify-mgr-en@example.test", "manager", Locale::En)
        .await;
    let cashier_es = f
        .add_staff("notify-cash-es@example.test", "cashier", Locale::Es)
        .await;
    let waiter_pt = f
        .add_staff("notify-wait-pt@example.test", "waiter", Locale::PtBr)
        .await;

    let ep_owner = sub_endpoint("google", "owner");
    let ep_mgr = sub_endpoint("google", "mgr");
    let ep_cashier = sub_endpoint("google", "cashier");
    let ep_waiter = sub_endpoint("google", "waiter");

    f.register_team_device(
        &f.owner.account.id,
        MemberRole::Owner,
        &ep_owner,
        now - Duration::seconds(5),
    )
    .await;
    f.register_team_device(
        &manager_en.account.id,
        MemberRole::Manager,
        &ep_mgr,
        now - Duration::seconds(5),
    )
    .await;
    f.register_team_device(
        &cashier_es.account.id,
        MemberRole::Cashier,
        &ep_cashier,
        now - Duration::seconds(5),
    )
    .await;
    f.register_team_device(
        &waiter_pt.account.id,
        MemberRole::Waiter,
        &ep_waiter,
        now - Duration::seconds(5),
    )
    .await;

    // 1. Scheduled order -> new_order with local Manaus date/time and Urgency: high.
    let order_sched = "ord-sched";
    f.seed_order_with_customer_meta(
        &f.est,
        order_sched,
        &new_public_id(),
        10,
        "delivery",
        "delivery",
        "placed",
        "tok-sched",
        now,
    )
    .await;
    sqlx::query(
        "INSERT INTO commercial_settings (
            establishment_id, time_zone, delivery, pickup, minimum_centavos, acceptance_minutes
         ) VALUES (?, 'America/Manaus', 1, 1, 0, 30)
         ON CONFLICT(establishment_id) DO UPDATE SET time_zone = 'America/Manaus'",
    )
    .bind(&f.est)
    .execute(&f.pool)
    .await
    .unwrap();
    let sched_at = now + Duration::hours(3);
    sqlx::query(
        "INSERT INTO scheduled_orders (order_id, establishment_id, scheduled_for) VALUES (?, ?, ?)",
    )
    .bind(order_sched)
    .bind(&f.est)
    .bind(sched_at.format("%Y-%m-%dT%H:%M:00Z").to_string())
    .execute(&f.pool)
    .await
    .unwrap();
    f.append_and_dispatch(
        EventType::OrderCreated,
        &f.est,
        order_sched,
        json!({"order_id": order_sched}),
        now,
    )
    .await;

    let sent = f.drain_fake(Utc::now()).await;
    let new_orders: Vec<_> = sent
        .iter()
        .filter(|n| n.kind == NotificationKind::NewOrder)
        .collect();
    assert_eq!(new_orders.len(), 4);
    for n in &new_orders {
        assert_no_pii(n);
        assert_eq!(n.urgency, "high");
        assert_eq!(n.tag, format!("order-{order_sched}"));
        assert_eq!(n.body["path"], "/dashboard/delivery/orders");
        assert!(n.ttl_seconds > 0 && n.ttl_seconds <= 1800);
    }
    let owner_msg = new_orders.iter().find(|n| n.endpoint == ep_owner).unwrap();
    assert!(
        owner_msg.body["body"]
            .as_str()
            .unwrap()
            .contains("agendado")
    );
    let mgr_msg = new_orders.iter().find(|n| n.endpoint == ep_mgr).unwrap();
    assert!(mgr_msg.body["body"].as_str().unwrap().contains("Scheduled"));
    let cashier_msg = new_orders
        .iter()
        .find(|n| n.endpoint == ep_cashier)
        .unwrap();
    assert!(
        cashier_msg.body["body"]
            .as_str()
            .unwrap()
            .contains("programado")
    );

    // 2. Payment refunded across delivery, external, table, counter -> owner/manager ONLY.
    for (idx, (ch, expected_path)) in [
        ("delivery", "/dashboard/delivery/orders"),
        ("external", "/dashboard/integrations/orders"),
        ("table", "/dashboard/tables"),
        ("counter", "/dashboard/pos"),
    ]
    .iter()
    .enumerate()
    {
        let oid = format!("ord-ref-{ch}");
        let pid = format!("pay-ref-{ch}");
        let rid = format!("ref-{ch}");
        f.seed_order(
            &f.est,
            &oid,
            &new_public_id(),
            20 + idx as i64,
            ch,
            "pickup",
            "completed",
            now,
        )
        .await;
        f.seed_payment_refund(&f.est, &oid, &pid, &rid).await;
        f.append_and_dispatch(
            EventType::PaymentRefunded,
            &f.est,
            &pid,
            json!({"payment_id": pid, "order_id": oid, "refund_id": rid, "amount_centavos": 2500}),
            now,
        )
        .await;
        let out = f.drain_fake(Utc::now()).await;
        assert_eq!(
            out.len(),
            2,
            "channel {ch} refund must notify only owner and manager"
        );
        for n in &out {
            assert_eq!(n.urgency, "normal");
            assert_eq!(n.body["path"], *expected_path);
            assert!(n.endpoint == ep_owner || n.endpoint == ep_mgr);
        }
    }

    // 3. Low ratings: 1 and 2 notify owner/manager, 3 does not; duplicate skipped; replied skipped.
    for (idx, _stars) in [(1, 1), (2, 2), (3, 3)] {
        let oid = format!("ord-rate-{idx}");
        f.seed_order(
            &f.est,
            &oid,
            &new_public_id(),
            40 + idx,
            "delivery",
            "delivery",
            "completed",
            now,
        )
        .await;
    }
    let mut tx = f.pool.begin().await.unwrap();
    for (idx, stars) in [(1, 1), (2, 2), (3, 3)] {
        let oid = format!("ord-rate-{idx}");
        sqlx::query(
            "INSERT INTO order_ratings (order_id, establishment_id, stars, comment, reply, created_at, updated_at)
             VALUES (?, ?, ?, 'Comentario secreto', '', ?, ?)",
        )
        .bind(&oid)
        .bind(&f.est)
        .bind(stars)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&mut *tx)
        .await
        .unwrap();
        if stars <= 2 {
            feed::enqueue_low_rating_in(&mut tx, &f.est, &oid, now.timestamp()).await;
            // Repeat insert for same order must be deduplicated.
            feed::enqueue_low_rating_in(&mut tx, &f.est, &oid, now.timestamp()).await;
        }
    }
    tx.commit().await.unwrap();
    // Reply to the 2-star rating before send -> must be skipped.
    sqlx::query("UPDATE order_ratings SET reply = 'Ok', replied_at = ? WHERE establishment_id = ? AND order_id = 'ord-rate-2'")
        .bind(now.to_rfc3339())
        .bind(&f.est)
        .execute(&f.pool)
        .await
        .unwrap();
    let ratings = f.drain_fake(now).await;
    assert_eq!(
        ratings.len(),
        2,
        "only unanswered 1-star rating goes to owner+manager"
    );
    for n in &ratings {
        assert_no_pii(n);
        assert_eq!(n.body["path"], "/dashboard/delivery/ratings");
        assert_eq!(n.tag, "rating-ord-rate-1");
        assert_eq!(n.urgency, "normal");
    }

    // 4. Table calls: waiter and cashier receive; 3 calls of same kind in 30s -> 1; bill after call -> 2; answered skipped.
    let table_id = Uuid::now_v7().to_string();
    let session_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO restaurant_tables (id, establishment_id, label, area, capacity, is_active, created_at, updated_at)
         VALUES (?, ?, 'Mesa 7', '', 4, 1, ?, ?)",
    )
    .bind(&table_id)
    .bind(&f.est)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO table_sessions (id, establishment_id, table_id, state, version, business_date, opened_by_account_id, opened_at, updated_at)
         VALUES (?, ?, ?, 'open', 1, ?, ?, ?, ?)",
    )
    .bind(&session_id)
    .bind(&f.est)
    .bind(&table_id)
    .bind(now.date_naive().to_string())
    .bind(&f.owner.account.id)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&f.pool)
    .await
    .unwrap();
    let mut tx = f.pool.begin().await.unwrap();
    let call1 =
        table_tabs::insert_waiter_call_in(&mut tx, &f.est, &session_id, None, None, "call", now)
            .await
            .unwrap();
    feed::enqueue_table_call_in(&mut tx, &f.est, &session_id, &call1, "call", now).await;
    let call2 = table_tabs::insert_waiter_call_in(
        &mut tx,
        &f.est,
        &session_id,
        None,
        None,
        "call",
        now + Duration::seconds(5),
    )
    .await
    .unwrap();
    feed::enqueue_table_call_in(
        &mut tx,
        &f.est,
        &session_id,
        &call2,
        "call",
        now + Duration::seconds(5),
    )
    .await;
    let call3 = table_tabs::insert_waiter_call_in(
        &mut tx,
        &f.est,
        &session_id,
        None,
        None,
        "call",
        now + Duration::seconds(10),
    )
    .await
    .unwrap();
    feed::enqueue_table_call_in(
        &mut tx,
        &f.est,
        &session_id,
        &call3,
        "call",
        now + Duration::seconds(10),
    )
    .await;
    let bill = table_tabs::insert_waiter_call_in(
        &mut tx,
        &f.est,
        &session_id,
        None,
        None,
        "bill",
        now + Duration::seconds(12),
    )
    .await
    .unwrap();
    feed::enqueue_table_call_in(
        &mut tx,
        &f.est,
        &session_id,
        &bill,
        "bill",
        now + Duration::seconds(12),
    )
    .await;
    tx.commit().await.unwrap();

    let calls = f.drain_fake(now + Duration::seconds(15)).await;
    assert_eq!(
        calls.len(),
        8,
        "2 distinct call kinds × 4 roles (owner, manager, cashier, waiter)"
    );
    assert!(
        calls
            .iter()
            .all(|n| n.urgency == "high" && n.body["path"] == "/dashboard/tables")
    );
    // The label is free text that already says "Mesa 7", so no text repeats the word.
    for (endpoint, call, bill) in [
        (
            &ep_owner,
            "Mesa 7: chamou o garçom.",
            "Mesa 7: pediu a conta.",
        ),
        (
            &ep_mgr,
            "Mesa 7: called the waiter.",
            "Mesa 7: asked for the bill.",
        ),
        (
            &ep_cashier,
            "Mesa 7: llamó al mesero.",
            "Mesa 7: pidió la cuenta.",
        ),
    ] {
        let mut bodies: Vec<_> = calls
            .iter()
            .filter(|n| &n.endpoint == endpoint)
            .map(|n| n.body["body"].as_str().unwrap())
            .collect();
        bodies.sort_unstable();
        let mut expected = [call, bill];
        expected.sort_unstable();
        assert_eq!(bodies, expected);
    }

    // Answered call before send -> skipped.
    let mut tx = f.pool.begin().await.unwrap();
    let call4 = table_tabs::insert_waiter_call_in(
        &mut tx,
        &f.est,
        &session_id,
        None,
        None,
        "help",
        now + Duration::seconds(60),
    )
    .await
    .unwrap();
    feed::enqueue_table_call_in(
        &mut tx,
        &f.est,
        &session_id,
        &call4,
        "help",
        now + Duration::seconds(60),
    )
    .await;
    tx.commit().await.unwrap();
    sqlx::query("UPDATE table_waiter_calls SET status = 'acknowledged' WHERE establishment_id = ? AND id = ?")
        .bind(&f.est)
        .bind(&call4)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f.drain_fake(now + Duration::seconds(65)).await.is_empty());
}

async fn delivery_version(pool: &sqlx::SqlitePool, est_id: &str, delivery_id: &str) -> i64 {
    sqlx::query_scalar("SELECT version FROM fleet_deliveries WHERE establishment_id = ? AND id = ?")
        .bind(est_id)
        .bind(delivery_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn cancellation_rules_for_team_external_and_customer() {
    let f = Fixture::new("notify-cancel-rules").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let ep_team = sub_endpoint("google", "team-cancel");
    let ep_cust = sub_endpoint("google", "cust-cancel");
    f.register_team_device(
        &f.owner.account.id,
        MemberRole::Owner,
        &ep_team,
        now - Duration::seconds(5),
    )
    .await;

    // 1. Storefront cancelled by consumer -> team ONLY.
    let o1 = "ord-c1";
    f.seed_order(
        &f.est,
        o1,
        &new_public_id(),
        1,
        "delivery",
        "delivery",
        "cancelled",
        now,
    )
    .await;
    f.register_customer_sub(
        &f.est,
        o1,
        &ep_cust,
        Locale::PtBr,
        now - Duration::seconds(5),
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCancelled,
        &f.est,
        o1,
        json!({"order_id": o1, "cancelled_by": "consumer", "reason_code": "consumer_request"}),
        now,
    )
    .await;
    let out = f.drain_fake(Utc::now()).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, NotificationKind::OrderCancelled);
    assert_eq!(out[0].endpoint, ep_team);

    // 2. Storefront cancelled by store -> customer ONLY.
    let o2 = "ord-c2";
    f.seed_order(
        &f.est,
        o2,
        &new_public_id(),
        2,
        "delivery",
        "delivery",
        "cancelled",
        now,
    )
    .await;
    f.register_customer_sub(&f.est, o2, &ep_cust, Locale::En, now - Duration::seconds(5))
        .await;
    f.append_and_dispatch(
        EventType::OrderCancelled,
        &f.est,
        o2,
        json!({"order_id": o2, "cancelled_by": "owner", "reason_code": "too_busy"}),
        now,
    )
    .await;
    let out = f.drain_fake(Utc::now()).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, NotificationKind::CustomerCancelled);
    assert_eq!(out[0].endpoint, ep_cust);
    assert!(out[0].body["body"].as_str().unwrap().contains("cancelled"));

    // 3. External cancelled by integration with consumer_request -> team YES.
    let o3 = "ord-c3";
    f.seed_order(
        &f.est,
        o3,
        &new_public_id(),
        3,
        "external",
        "delivery",
        "cancelled",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCancelled,
        &f.est,
        o3,
        json!({"order_id": o3, "cancelled_by": "integration", "reason_code": "consumer_request"}),
        now,
    )
    .await;
    let out = f.drain_fake(Utc::now()).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, NotificationKind::OrderCancelled);
    assert_eq!(out[0].body["path"], "/dashboard/integrations/orders");

    // 4. External cancelled by integration with other reason -> nobody.
    let o4 = "ord-c4";
    f.seed_order(
        &f.est,
        o4,
        &new_public_id(),
        4,
        "external",
        "delivery",
        "cancelled",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCancelled,
        &f.est,
        o4,
        json!({"order_id": o4, "cancelled_by": "integration", "reason_code": "payment_issue"}),
        now,
    )
    .await;
    assert!(f.drain_fake(Utc::now()).await.is_empty());
}

#[tokio::test]
async fn courier_offers_trips_manual_assign_and_removals() {
    let f = Fixture::new("notify-courier-flow").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let (courier_a, cid_a) = f.add_courier("courier-a", Locale::PtBr).await;
    let ep_a = sub_endpoint("google", "courier-a");
    f.register_courier_device(&courier_a.account.id, &ep_a, now - Duration::seconds(5))
        .await;

    dispatch_settings::save_settings(
        &f.pool,
        &f.est,
        DispatchSettingsInput {
            auto_assign_enabled: true,
            offer_timeout_seconds: 120,
            max_active_per_courier: 5,
            customer_tracking_enabled: false,
        },
    )
    .await
    .unwrap();

    // Offer created -> courier receives high-urgency offer without external_reference/recipient_label.
    let (del_offer, _) = deliveries::register_delivery(
        &f.pool,
        RegisterDeliveryInput {
            establishment_id: &f.est,
            source: DeliverySource::Manual,
            external_reference: "REF-SECRET",
            recipient_label: "Destinatario",
            dropoff_address: "Rua Secreta, 10",
            notes: "",
            collect_centavos: 0,
        },
    )
    .await
    .unwrap();
    offers::run_due(&f.pool, crate::ENFORCEMENT, now)
        .await
        .unwrap();
    let out = f.drain_fake(now).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, NotificationKind::CourierOffer);
    assert_eq!(out[0].urgency, "high");
    assert_eq!(out[0].body["path"], "/courier");
    assert_no_pii(&out[0]);
    assert!(out[0].body["body"].as_str().unwrap().contains("avulsa"));

    // Offer accepted by courier -> NO courier_assigned notification.
    let offer_list = offers::list_courier_offers(&f.pool, &f.est, &cid_a, now.timestamp())
        .await
        .unwrap();
    let courier_row = qrcardapio::infrastructure::database::queries::fleet_couriers::get_courier(
        &f.pool, &f.est, &cid_a,
    )
    .await
    .unwrap()
    .unwrap();
    offers::accept_offer(
        &f.pool,
        &f.est,
        &offer_list[0].id,
        &courier_row,
        &courier_a.account.id,
        now,
    )
    .await
    .unwrap();
    assert!(f.drain_fake(Utc::now()).await.is_empty());

    // Courier unassigns himself -> NO courier_removed notification.
    let version = delivery_version(&f.pool, &f.est, &del_offer).await;
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &del_offer,
            to_state: DeliveryState::Pending,
            expected_version: version,
            actor: Actor::Courier,
            actor_account_id: Some(&courier_a.account.id),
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
    assert!(f.drain_fake(Utc::now()).await.is_empty());

    // Manual assign twice (two assignments) -> two courier_assigned notices.
    let version = delivery_version(&f.pool, &f.est, &del_offer).await;
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &del_offer,
            to_state: DeliveryState::Assigned,
            expected_version: version,
            actor: Actor::Owner,
            actor_account_id: Some(&f.owner.account.id),
            courier_id: Some(&cid_a),
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(f.drain_fake(Utc::now()).await.len(), 1);

    // Staff unassigns AND reassigns back to SAME courier before send -> NO false courier_removed!
    let version = delivery_version(&f.pool, &f.est, &del_offer).await;
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &del_offer,
            to_state: DeliveryState::Pending,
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
    let version = delivery_version(&f.pool, &f.est, &del_offer).await;
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &del_offer,
            to_state: DeliveryState::Assigned,
            expected_version: version,
            actor: Actor::Owner,
            actor_account_id: Some(&f.owner.account.id),
            courier_id: Some(&cid_a),
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    let out = f.drain_fake(Utc::now()).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, NotificationKind::CourierAssigned);

    // Staff cancels assigned delivery -> ONE courier_removed.
    let version = delivery_version(&f.pool, &f.est, &del_offer).await;
    deliveries::transition_delivery(
        &f.pool,
        DeliveryTransitionInput {
            establishment_id: &f.est,
            delivery_id: &del_offer,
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
    let out = f.drain_fake(Utc::now()).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, NotificationKind::CourierRemoved);
    assert_eq!(out[0].urgency, "normal");

    // Trip of 3 stops -> ONE courier_trip notice mentioning 3 entregas.
    let mut stops = Vec::new();
    for _ in 0..3 {
        let (did, _) = deliveries::register_delivery(
            &f.pool,
            RegisterDeliveryInput {
                establishment_id: &f.est,
                source: DeliverySource::Manual,
                external_reference: "",
                recipient_label: "",
                dropoff_address: "Rua Trip, 1",
                notes: "",
                collect_centavos: 0,
            },
        )
        .await
        .unwrap();
        stops.push((did, 1));
    }
    let trip_id = trips::create_trip(
        &f.pool,
        &f.est,
        None,
        &cid_a,
        &stops,
        Actor::Owner,
        &f.owner.account.id,
        now,
    )
    .await
    .unwrap();
    let out = f.drain_fake(now).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, NotificationKind::CourierTrip);
    assert_eq!(out[0].tag, format!("trip-{trip_id}"));
    assert!(out[0].body["body"].as_str().unwrap().contains("3"));
}
