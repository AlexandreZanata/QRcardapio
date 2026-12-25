//! When deliveries pause, stop being queued, or give up.

use axum::http::StatusCode;
use chrono::{Duration, Utc};

use qrcardapio::application::connect::maintenance::clean_up;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::domain::commercial::Lifecycle;

use crate::fixtures::{connect_catalog, end_grants, set_status};
use crate::harness::*;

#[tokio::test]
async fn suspension_and_expiry_pause_queued_deliveries_and_stop_new_ones() {
    let hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-pause").await;
    let receiver = Receiver::answering(StatusCode::OK).await;
    hub.save(&tenant, &receiver.url, &["OrderCreated"], true)
        .await
        .unwrap();
    hub.enqueue(&order_event(1, &tenant.id, "order-a")).await;

    set_status(&hub.pool, &tenant.id, &tenant.owner_id, "suspended_admin").await;
    hub.enqueue(&order_event(2, &tenant.id, "order-b")).await;
    assert_eq!(hub.deliver(Utc::now()).await, 0);

    set_status(&hub.pool, &tenant.id, &tenant.owner_id, "active").await;
    end_grants(&hub.pool, &tenant.id, -1).await;
    hub.enqueue(&order_event(3, &tenant.id, "order-c")).await;
    hub.deliver(Utc::now()).await;
    let rows = hub.deliveries().await;
    assert_eq!(rows.len(), 1, "events of a paused tenant are not queued");
    assert_eq!((rows[0].status.as_str(), rows[0].attempts), ("pending", 0));
    assert_eq!(receiver.count(), 0);

    // Access returns within the window, and the queued event is delivered.
    end_grants(&hub.pool, &tenant.id, 30).await;
    hub.make_due().await;
    assert_eq!(hub.deliver(Utc::now()).await, 1);
    assert_eq!(hub.deliveries().await[0].status, "delivered");
    assert_eq!(receiver.count(), 1);
}

#[tokio::test]
async fn a_deployment_without_billing_queues_and_sends_events() {
    let mut hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-free").await;
    let receiver = Receiver::answering(StatusCode::OK).await;
    hub.save(&tenant, &receiver.url, &["OrderCreated"], true)
        .await
        .unwrap();
    end_grants(&hub.pool, &tenant.id, -1).await;
    hub.cat = connect_catalog(Lifecycle::Available);

    // With billing, the module needs a paid contract. Without it, the module is simply available.
    hub.enqueue(&order_event(1, &tenant.id, "order-a")).await;
    assert!(hub.deliveries().await.is_empty());
    hub.enforcement = Enforcement::NotEnforced;
    hub.enqueue(&order_event(2, &tenant.id, "order-b")).await;
    assert_eq!(hub.deliver(Utc::now()).await, 1);
    assert_eq!(hub.deliveries().await[0].status, "delivered");
    assert_eq!(receiver.count(), 1);

    // An internal preview needs its grant even without billing.
    hub.cat = connect_catalog(Lifecycle::InternalPreview);
    hub.enqueue(&order_event(3, &tenant.id, "order-c")).await;
    assert_eq!(hub.deliveries().await.len(), 1);
}

#[tokio::test]
async fn a_delivery_that_never_left_is_dead_lettered_after_its_window() {
    let hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-window").await;
    let receiver = Receiver::answering(StatusCode::OK).await;
    hub.save(&tenant, &receiver.url, &["OrderCreated"], true)
        .await
        .unwrap();
    hub.enqueue(&order_event(1, &tenant.id, "order-a")).await;
    sqlx::query("UPDATE connect_webhook_endpoints SET enabled = 0")
        .execute(&hub.pool)
        .await
        .unwrap();

    clean_up(&hub.pool, Utc::now() + Duration::hours(23))
        .await
        .unwrap();
    assert_eq!(hub.deliveries().await[0].status, "pending");
    clean_up(&hub.pool, Utc::now() + Duration::hours(25))
        .await
        .unwrap();
    let delivery = &hub.deliveries().await[0];
    assert_eq!(delivery.status, "dead_letter");
    assert_eq!(
        delivery.last_error_code.as_deref(),
        Some("connect.webhook.window_expired")
    );
}
