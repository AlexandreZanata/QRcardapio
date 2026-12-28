//! What a customer receives for each state of the order, in the three languages.

use chrono::{Duration, Utc};
use serde_json::json;

use qrcardapio::application::notifications::feed;
use qrcardapio::domain::events::EventType;
use qrcardapio::domain::notifications::NotificationKind;
use qrcardapio::i18n::Locale;

use crate::{Fixture, assert_no_pii, new_public_id, sub_endpoint};

const LOCALES: [Locale; 3] = [Locale::PtBr, Locale::En, Locale::Es];

/// `{n}` stands for the order number.
struct Case {
    event: EventType,
    fulfillment: &'static str,
    state: &'static str,
    kind: NotificationKind,
    bodies: [&'static str; 3],
}

const CASES: [Case; 5] = [
    Case {
        event: EventType::OrderAccepted,
        fulfillment: "delivery",
        state: "accepted",
        kind: NotificationKind::CustomerAccepted,
        bodies: [
            "Pedido #{n} confirmado.",
            "Order #{n} confirmed.",
            "Pedido #{n} confirmado.",
        ],
    },
    Case {
        event: EventType::OrderRejected,
        fulfillment: "delivery",
        state: "rejected",
        kind: NotificationKind::CustomerRejected,
        bodies: [
            "Pedido #{n} não pôde ser aceito.",
            "Order #{n} could not be accepted.",
            "Pedido #{n} no pudo ser aceptado.",
        ],
    },
    Case {
        event: EventType::OrderCancelled,
        fulfillment: "delivery",
        state: "cancelled",
        kind: NotificationKind::CustomerCancelled,
        bodies: [
            "Pedido #{n} foi cancelado.",
            "Order #{n} was cancelled.",
            "Pedido #{n} fue cancelado.",
        ],
    },
    Case {
        event: EventType::OrderReady,
        fulfillment: "pickup",
        state: "ready",
        kind: NotificationKind::CustomerReady,
        bodies: [
            "Pedido #{n} pronto para retirada.",
            "Order #{n} is ready for pickup.",
            "Pedido #{n} listo para recoger.",
        ],
    },
    Case {
        event: EventType::OrderReady,
        fulfillment: "delivery",
        state: "ready",
        kind: NotificationKind::CustomerReady,
        bodies: [
            "Pedido #{n} pronto, segue para entrega.",
            "Order #{n} is ready, heading out for delivery.",
            "Pedido #{n} listo, sale para entrega.",
        ],
    },
];

#[tokio::test]
async fn each_state_reaches_the_customer_in_the_language_of_the_order_page() {
    let f = Fixture::new("notify-states").await;
    // Without QR Fleet: with it, a delivery order that is ready waits for the courier to leave.
    f.grant_module(&f.est, &f.owner.account.id, "delivery")
        .await;
    let now = Utc::now();
    let mut number = 100;
    for case in CASES {
        for (locale, body) in LOCALES.into_iter().zip(case.bodies) {
            number += 1;
            let order_id = format!("ord-state-{number}");
            let public_id = new_public_id();
            f.seed_order_with_customer_meta(
                &f.est,
                &order_id,
                &public_id,
                number,
                case.fulfillment,
                case.fulfillment,
                case.state,
                &format!("tok-{number}"),
                now,
            )
            .await;
            let endpoint = sub_endpoint("google", &order_id);
            f.register_customer_sub(
                &f.est,
                &order_id,
                &endpoint,
                locale,
                now - Duration::seconds(5),
            )
            .await;
            f.append_and_dispatch(
                case.event,
                &f.est,
                &order_id,
                json!({"order_id": order_id, "cancelled_by": "owner", "reason_code": "too_busy"}),
                now,
            )
            .await;

            let sent = f.drain_fake(Utc::now()).await;
            assert_eq!(sent.len(), 1, "{:?} in {}", case.kind, locale.code());
            assert_no_pii(&sent[0]);
            assert_eq!(sent[0].kind, case.kind);
            assert_eq!(sent[0].endpoint, endpoint);
            assert_eq!(
                sent[0].body["body"],
                body.replace("{n}", &number.to_string())
            );
            assert_eq!(sent[0].body["order"], public_id);
        }
    }
}

#[tokio::test]
async fn with_a_fleet_delivery_the_customer_hears_when_the_courier_leaves() {
    let f = Fixture::new("notify-leaves").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    for (i, (locale, body)) in LOCALES
        .into_iter()
        .zip([
            "Pedido #{n} saiu para entrega.",
            "Order #{n} is out for delivery.",
            "Pedido #{n} salió para entrega.",
        ])
        .enumerate()
    {
        let number = 200 + i as i64;
        let order_id = format!("ord-leaves-{i}");
        let delivery_id = format!("del-leaves-{i}");
        let public_id = new_public_id();
        f.seed_order(
            &f.est, &order_id, &public_id, number, "delivery", "delivery", "ready", now,
        )
        .await;
        sqlx::query(
            "INSERT INTO fleet_deliveries (id, establishment_id, source, order_id, dropoff_address,
                state, assignment_no, version, created_at, updated_at)
             VALUES (?, ?, 'order', ?, 'Rua X, 1', 'pending', 1, 1, ?, ?)",
        )
        .bind(&delivery_id)
        .bind(&f.est)
        .bind(&order_id)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&f.pool)
        .await
        .unwrap();
        f.register_customer_sub(
            &f.est,
            &order_id,
            &sub_endpoint("google", &order_id),
            locale,
            now - Duration::seconds(5),
        )
        .await;
        f.append_and_dispatch(
            EventType::OrderReady,
            &f.est,
            &order_id,
            json!({"order_id": order_id}),
            now,
        )
        .await;
        assert!(f.drain_fake(Utc::now()).await.is_empty());

        sqlx::query("UPDATE fleet_deliveries SET state = 'picked_up' WHERE id = ?")
            .bind(&delivery_id)
            .execute(&f.pool)
            .await
            .unwrap();
        let mut tx = f.pool.begin().await.unwrap();
        feed::enqueue_customer_on_the_way_in(
            &mut tx,
            &f.est,
            &delivery_id,
            &order_id,
            1,
            now.timestamp(),
        )
        .await;
        tx.commit().await.unwrap();
        let sent = f.drain_fake(Utc::now()).await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].kind, NotificationKind::CustomerOnTheWay);
        assert_eq!(
            sent[0].body["body"],
            body.replace("{n}", &number.to_string())
        );
        assert_eq!(sent[0].body["order"], public_id);
    }
}
