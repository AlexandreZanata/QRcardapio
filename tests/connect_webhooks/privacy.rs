//! A webhook URL may carry a token. It reaches its own receiver and the dashboard, never a log.

use axum::http::StatusCode;
use chrono::Utc;

use crate::harness::*;

#[tokio::test]
async fn webhook_urls_never_reach_the_logs() {
    let hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-url").await;
    let log_dir = tempfile::tempdir().unwrap();
    let log = log_dir.path().join("trace.log");
    // Process-wide, so it also records `log` lines of dependencies, spawned sends and every other
    // test of this binary.
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(std::fs::File::create(&log).unwrap())
        .init();

    // The host name has no DNS record. Only the validated address can make this delivery arrive.
    let ok = Receiver::answering(StatusCode::OK).await;
    let failing = Receiver::answering(StatusCode::BAD_GATEWAY).await;
    for (seq, receiver) in [(1, &ok), (2, &failing)] {
        let named = receiver.url.replace("127.0.0.1", "receiver.example.test");
        let url = format!("{named}?token=private-url-token");
        hub.save(&tenant, &url, &["OrderCreated"], true)
            .await
            .unwrap();
        hub.enqueue(&order_event(seq, &tenant.id, &format!("order-{seq}")))
            .await;
        hub.deliver(Utc::now()).await;
    }
    hub.save(
        &tenant,
        "ftp://receiver.example.test/private-url-token",
        &["OrderCreated"],
        false,
    )
    .await
    .err()
    .expect("only HTTPS is accepted");

    assert!(ok.count() >= 1);
    assert_eq!(failing.count(), 1);
    let call = ok.take();
    assert!(call.header("host").starts_with("receiver.example.test"));

    let output = std::fs::read_to_string(log).unwrap();
    for source in ["sqlx::query", "reqwest"] {
        assert!(output.contains(source), "{source} must be captured");
    }
    assert!(!output.contains("private-url-token"), "{output}");
    assert!(!output.contains("/hook"), "{output}");
}
