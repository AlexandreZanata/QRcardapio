//! Delivery scheduling: retry clock, order inside an aggregate, fairness between establishments
//! and single delivery under concurrent claims.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::Utc;

use qrcardapio::application::connect::dispatcher;
use qrcardapio::domain::connect::{MAX_SENDS_PER_ESTABLISHMENT, webhook_retry_backoff_ms};
use qrcardapio::infrastructure::database::queries::connect_delivery_claims::{
    claim_due_batch, has_claimable,
};

use crate::fixtures::ENFORCED;
use crate::harness::*;

#[tokio::test]
async fn each_retry_counts_from_its_own_response() {
    let hub = Hub::new("127.0.0.1").await;
    let slow = Receiver::holding(StatusCode::INTERNAL_SERVER_ERROR).await;
    let fast = Receiver::answering(StatusCode::INTERNAL_SERVER_ERROR).await;
    for (seq, slug, url) in [(1, "wh-slow", &slow.url), (2, "wh-fast", &fast.url)] {
        let tenant = hub.tenant(slug).await;
        hub.save(&tenant, url, &["OrderCreated"], true)
            .await
            .unwrap();
        hub.enqueue(&order_event(seq, &tenant.id, "order-a")).await;
    }

    // The slow receiver answers only after the result of the fast one was saved.
    let release = async {
        while hub.deliveries().await[1].attempts == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let released_ms = Utc::now().timestamp_millis();
        slow.release();
        released_ms
    };
    let (sent, released_ms) = tokio::join!(hub.deliver(Utc::now()), release);
    assert_eq!(sent, 2);
    let finished_ms = hub
        .deliveries()
        .await
        .iter()
        .map(|row| row.next_attempt_at_ms - webhook_retry_backoff_ms(row.event_seq, 1))
        .collect::<Vec<_>>();
    assert!(finished_ms[0] >= released_ms);
    assert!(finished_ms[1] <= released_ms);
}

#[tokio::test]
async fn later_events_wait_for_a_retry_of_the_same_aggregate_only() {
    let hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-order").await;
    let receiver = Receiver::answering(StatusCode::SERVICE_UNAVAILABLE).await;
    hub.save(&tenant, &receiver.url, &["OrderCreated"], true)
        .await
        .unwrap();
    hub.enqueue(&order_event(1, &tenant.id, "order-a")).await;
    assert_eq!(hub.deliver(Utc::now()).await, 1);

    hub.enqueue(&order_event(2, &tenant.id, "order-a")).await;
    hub.enqueue(&order_event(3, &tenant.id, "order-b")).await;
    assert_eq!(hub.deliver(Utc::now()).await, 1);
    let attempts = |rows: Vec<Delivery>| rows.iter().map(|row| row.attempts).collect::<Vec<_>>();
    assert_eq!(attempts(hub.deliveries().await), [1, 0, 1]);
    let now_ms = Utc::now().timestamp_millis();
    assert!(!has_claimable(&hub.pool, now_ms).await.unwrap());

    // Once the first event is delivered, the next one of its aggregate goes out.
    sqlx::query("UPDATE connect_webhook_deliveries SET status = 'delivered' WHERE event_seq = 1")
        .execute(&hub.pool)
        .await
        .unwrap();
    assert_eq!(hub.deliver(Utc::now()).await, 1);
    assert_eq!(attempts(hub.deliveries().await), [1, 1, 1]);
}

#[tokio::test]
async fn a_slow_establishment_does_not_delay_the_others() {
    let hub = Hub::new("127.0.0.1").await;
    let slow = Receiver::holding(StatusCode::OK).await;
    let fast = Receiver::answering(StatusCode::OK).await;
    let busy = hub.tenant("wh-busy").await;
    let quiet = hub.tenant("wh-quiet").await;
    hub.save(&busy, &slow.url, &["OrderCreated"], true)
        .await
        .unwrap();
    hub.save(&quiet, &fast.url, &["OrderCreated"], true)
        .await
        .unwrap();
    for seq in 1..=20 {
        hub.enqueue(&order_event(seq, &busy.id, &format!("busy-{seq}")))
            .await;
    }

    let (pool, sender, cat) = (hub.pool.clone(), hub.sender(), hub.cat.clone());
    let worker = tokio::spawn(async move { dispatcher::run(&pool, &sender, &cat, ENFORCED).await });
    // The sender gives up on the slow receiver after 10 seconds.
    let started = Instant::now();
    let waiting = || started.elapsed() < Duration::from_secs(8);
    while slow.count() == 0 && waiting() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // The slow receiver is still holding its answers when the other establishment has an event.
    for seq in 21..=23 {
        hub.enqueue(&order_event(seq, &quiet.id, &format!("quiet-{seq}")))
            .await;
    }
    while fast.count() < 3 && waiting() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fast.count(), 3);
    assert_eq!(slow.count() as i64, MAX_SENDS_PER_ESTABLISHMENT);
    worker.abort();
}

#[tokio::test]
async fn concurrent_claims_hand_out_each_delivery_once() {
    let hub = Hub::new("127.0.0.1").await;
    let receiver = Receiver::answering(StatusCode::OK).await;
    for n in 0..4 {
        let tenant = hub.tenant(&format!("wh-race-{n}")).await;
        hub.save(&tenant, &receiver.url, &["OrderCreated"], true)
            .await
            .unwrap();
        hub.enqueue(&order_event(n + 1, &tenant.id, "order-a"))
            .await;
    }
    let now_ms = Utc::now().timestamp_millis();
    let (first, second) = tokio::join!(
        claim_due_batch(&hub.pool, now_ms, "first", 30_000, 8),
        claim_due_batch(&hub.pool, now_ms, "second", 30_000, 8),
    );
    assert_eq!(first.unwrap().len() + second.unwrap().len(), 4);

    // An expired lease makes the delivery available again.
    let later_ms = now_ms + 30_000;
    let again = claim_due_batch(&hub.pool, later_ms, "third", 30_000, 8).await;
    assert_eq!(again.unwrap().len(), 4);
}
