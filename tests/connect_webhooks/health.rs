//! When an endpoint that fails is disabled, and when it is not.

use axum::http::StatusCode;
use chrono::Utc;

use qrcardapio::domain::connect::{DISABLE_AFTER_CONSECUTIVE_FAILURES, MAX_DELIVERY_ATTEMPTS};

use crate::harness::*;

#[tokio::test]
async fn repeated_500_uses_every_attempt_then_disables_the_endpoint() {
    let hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-500").await;
    let receiver = Receiver::answering(StatusCode::INTERNAL_SERVER_ERROR).await;
    hub.save(&tenant, &receiver.url, &["OrderCreated"], true)
        .await
        .unwrap();
    hub.enqueue(&order_event(1, &tenant.id, "order-a")).await;

    for attempt in 1..=MAX_DELIVERY_ATTEMPTS {
        assert!(hub.endpoint().await.enabled, "before attempt {attempt}");
        hub.make_due().await;
        assert_eq!(hub.deliver(Utc::now()).await, 1);
        assert_eq!(hub.deliveries().await[0].attempts, attempt);
    }
    let delivery = &hub.deliveries().await[0];
    assert_eq!(delivery.status, "dead_letter");
    assert_eq!(delivery.last_status_code, Some(500));
    let endpoint = hub.endpoint().await;
    assert!(!endpoint.enabled);
    assert_eq!(
        endpoint.disabled_reason.as_deref(),
        Some("repeated_failures")
    );

    // Events that occur while the endpoint is disabled are not queued.
    hub.enqueue(&order_event(2, &tenant.id, "order-b")).await;
    assert_eq!(hub.deliveries().await.len(), 1);
}

#[tokio::test]
async fn a_short_outage_with_many_events_keeps_the_endpoint_enabled() {
    let hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-outage").await;
    let receiver = Receiver::answering(StatusCode::SERVICE_UNAVAILABLE).await;
    hub.save(&tenant, &receiver.url, &["OrderCreated"], true)
        .await
        .unwrap();
    let events = DISABLE_AFTER_CONSECUTIVE_FAILURES + 1;
    for seq in 1..=events {
        hub.enqueue(&order_event(seq, &tenant.id, &format!("order-{seq}")))
            .await;
    }
    let now = Utc::now();
    while hub.deliver(now).await > 0 {}
    let endpoint = hub.endpoint().await;
    assert_eq!(endpoint.consecutive_failures, events);
    assert!(endpoint.enabled);

    // The receiver is back, and every event of the outage arrives.
    receiver.answer(StatusCode::OK);
    hub.make_due().await;
    while hub.deliver(Utc::now()).await > 0 {}
    let rows = hub.deliveries().await;
    assert!(rows.iter().all(|row| row.status == "delivered"));
    assert_eq!(hub.endpoint().await.consecutive_failures, 0);
}

#[tokio::test]
async fn one_refused_event_does_not_disable_an_endpoint_that_accepts_others() {
    let hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-poison").await;
    let receiver = Receiver::answering(StatusCode::INTERNAL_SERVER_ERROR).await;
    hub.save(&tenant, &receiver.url, &["OrderCreated"], true)
        .await
        .unwrap();
    hub.enqueue(&order_event(1, &tenant.id, "order-a")).await;
    for _ in 1..MAX_DELIVERY_ATTEMPTS {
        hub.make_due().await;
        assert_eq!(hub.deliver(Utc::now()).await, 1);
    }

    receiver.answer(StatusCode::OK);
    hub.enqueue(&order_event(2, &tenant.id, "order-b")).await;
    assert_eq!(hub.deliver(Utc::now()).await, 1);
    receiver.answer(StatusCode::INTERNAL_SERVER_ERROR);
    hub.make_due().await;
    assert_eq!(hub.deliver(Utc::now()).await, 1);

    let rows = hub.deliveries().await;
    assert_eq!(rows[0].status, "dead_letter");
    assert_eq!(rows[1].status, "delivered");
    assert!(hub.endpoint().await.enabled);
}
