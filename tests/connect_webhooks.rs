//! QR Connect (Phase 11) outbound webhooks: missing master key, SSRF and DNS rebinding, idempotent
//! outbox consumption, signatures with rotation overlap and expiry. Scheduling, endpoint health,
//! repeated rotations, delivery windows and log privacy live in `tests/connect_webhooks/`.

#[path = "connect/fixtures.rs"]
mod fixtures;
#[path = "connect_webhooks/harness.rs"]
mod harness;
#[path = "connect_webhooks/health.rs"]
mod health;
#[path = "connect_webhooks/privacy.rs"]
mod privacy;
#[path = "connect_webhooks/rotation.rs"]
mod rotation;
#[path = "connect_webhooks/scheduling.rs"]
mod scheduling;
#[path = "commercial/support.rs"]
mod support;
#[path = "connect_webhooks/windows.rs"]
mod windows;

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use tempfile::TempDir;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::connect::dispatcher::deliver_pending_with_catalog;
use qrcardapio::application::connect::webhooks::rotate_secret;
use qrcardapio::config::ConnectWebhookKey;
use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::error::AppError;
use qrcardapio::infrastructure::connect::WebhookSender;
use qrcardapio::infrastructure::database::init_pool;

use fixtures::*;
use harness::*;
use support::*;

#[tokio::test]
async fn missing_master_key_disables_webhook_creation_with_clear_message() {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true); // no connect_webhook_key
    let pool = init_pool(&cfg).await.unwrap();
    let cat = connect_catalog(Lifecycle::InternalPreview);
    let app = build_router(
        AppState::new(cfg, pool.clone())
            .with_commercial_catalog(cat)
            .with_connect_resolver(Arc::new(FixedResolver::public())),
    );
    let (owner_a, est_a) = owner(&pool, "wh-nokey").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;

    let page = get(&app, &owner_a, CREDENTIALS).await;
    assert_eq!(page.status(), StatusCode::OK);
    let html = body_text(page).await;
    assert!(html.contains("CONNECT_WEBHOOK_MASTER_KEY"));

    let create = post_form(
        &app,
        &owner_a,
        WEBHOOKS,
        format!(
            "_csrf={}&label=ERP&url=https://hooks.example.test/ev&event_types=OrderCreated",
            owner_a.csrf_token
        ),
    )
    .await;
    assert_eq!(create.status(), StatusCode::SEE_OTHER);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connect_webhook_endpoints")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn ssrf_rejected_at_save_and_dns_rebinding_blocked_at_send() {
    let hub = Hub::new("93.184.216.34").await;
    let tenant = hub.tenant("wh-ssrf").await;
    for bad_url in [
        "http://hooks.example.test/ev",
        "https://127.0.0.1/ev",
        "https://169.254.169.254/latest/meta-data",
        "https://[::1]/ev",
        "https://[::ffff:127.0.0.1]/ev",
        "https://localhost/ev",
        "https://user:pass@hooks.example.test/ev",
    ] {
        let error = hub
            .save(&tenant, bad_url, &["OrderCreated"], false)
            .await
            .err()
            .expect("must reject bad URL");
        assert!(
            matches!(error, AppError::Validation(_)),
            "{bad_url}: {error:?}"
        );
    }

    // The host resolves to a public address when saved, then to the metadata service (CN-07).
    hub.save(
        &tenant,
        "https://rebind.example.test/ev",
        &["OrderCreated"],
        false,
    )
    .await
    .unwrap();
    hub.enqueue(&order_event(1, &tenant.id, "order-a")).await;
    hub.resolver.set("169.254.169.254");
    let sender = WebhookSender::new(hub.key.clone()).with_resolver(hub.resolver.clone());
    let sent = deliver_pending_with_catalog(&hub.pool, &sender, &hub.cat, ENFORCED, Utc::now())
        .await
        .unwrap();
    assert_eq!(sent, 1);
    let delivery = &hub.deliveries().await[0];
    assert_eq!(delivery.status, "dead_letter");
    assert_eq!(
        delivery.last_error_code.as_deref(),
        Some("connect.error.webhook_ssrf_blocked")
    );
}

#[tokio::test]
async fn idempotent_enqueue_hmac_rotation_and_delivery_completed_null_order() {
    let hub = Hub::new("127.0.0.1").await;
    let tenant = hub.tenant("wh-sig").await;
    let receiver = Receiver::answering(StatusCode::OK).await;
    let created = hub
        .save(
            &tenant,
            &receiver.url,
            &["OrderCreated", "DeliveryCompleted"],
            true,
        )
        .await
        .unwrap();

    // The outbox may hand over the same event twice. It is delivered once (CN-08).
    let order = order_event(1, &tenant.id, "order-a");
    hub.enqueue(&order).await;
    hub.enqueue(&order).await;
    assert_eq!(hub.deliveries().await.len(), 1);
    assert_eq!(hub.deliver(Utc::now()).await, 1);

    let call = receiver.take();
    let (timestamp, signature) = call.signature();
    let expected = ConnectWebhookKey::sign_payload(&created.signing_secret, timestamp, &call.body);
    assert_eq!(signature, format!("t={timestamp},v1={expected}"));
    let envelope: Value = serde_json::from_slice(&call.body).unwrap();
    assert_eq!(envelope["event_id"], order.event_id);
    assert_eq!(envelope["payload"]["total_centavos"], 2500);

    // After a rotation both secrets sign for 24 hours, then only the new one does.
    let rotated = rotate_secret(
        &hub.pool,
        &hub.cat,
        ENFORCED,
        Some(&hub.key),
        &tenant.id,
        MemberRole::Owner,
        &created.endpoint_id,
        created.secret_version,
        Utc::now(),
    )
    .await
    .unwrap();
    assert_ne!(rotated.signing_secret, created.signing_secret);
    for (seq, hours, overlap) in [(2, 0, true), (3, 25, false)] {
        // DeliveryCompleted without an order is delivered as it was published (CN-15).
        let mut event = order_event(seq, &tenant.id, &format!("delivery-{seq}"));
        event.event_type = "DeliveryCompleted".into();
        event.aggregate_type = "delivery".into();
        event.payload = json!({"delivery_id": "d", "order_id": null}).to_string();
        hub.enqueue(&event).await;
        sqlx::query(
            "UPDATE connect_webhook_deliveries SET first_attempt_deadline_ms = 9000000000000",
        )
        .execute(&hub.pool)
        .await
        .unwrap();
        assert_eq!(hub.deliver(Utc::now() + Duration::hours(hours)).await, 1);

        let call = receiver.take();
        let (timestamp, signature) = call.signature();
        let sign = |secret: &str| ConnectWebhookKey::sign_payload(secret, timestamp, &call.body);
        let mut expected = format!("t={timestamp},v1={}", sign(&rotated.signing_secret));
        if overlap {
            expected.push_str(&format!(",v1={}", sign(&created.signing_secret)));
        }
        assert_eq!(signature, expected);
        let envelope: Value = serde_json::from_slice(&call.body).unwrap();
        assert_eq!(envelope["event_type"], "DeliveryCompleted");
        assert!(envelope["payload"]["order_id"].is_null());
    }
}

#[tokio::test]
async fn disable_and_delete_webhook_allowed_after_expiry() {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, true);
    cfg.connect_webhook_key = Some(ConnectWebhookKey::from_bytes([15u8; 32]));
    let pool = init_pool(&cfg).await.unwrap();
    let cat = connect_catalog(Lifecycle::InternalPreview);
    let app = build_router(
        AppState::new(cfg, pool.clone())
            .with_commercial_catalog(cat.clone())
            .with_connect_resolver(Arc::new(FixedResolver::public())),
    );
    let (owner_a, est_a) = owner(&pool, "wh-exp").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;

    let created = post_form(
        &app,
        &owner_a,
        WEBHOOKS,
        format!(
            "_csrf={}&label=Hook&url=https://hooks.example.test/ev&event_types=OrderCreated",
            owner_a.csrf_token
        ),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let wid: String =
        sqlx::query_scalar("SELECT id FROM connect_webhook_endpoints WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Expire Connect grant.
    end_grants(&pool, &est_a, -1).await;

    // Rotate and enable denied after expiry.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/webhooks/{wid}/rotate"),
            format!("_csrf={}", owner_a.csrf_token)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    // Disable and delete allowed after expiry.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/webhooks/{wid}/disable"),
            format!("_csrf={}", owner_a.csrf_token)
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let deleted = post_form(
        &app,
        &owner_a,
        &format!("/dashboard/integrations/webhooks/{wid}/delete"),
        format!("_csrf={}", owner_a.csrf_token),
    )
    .await;
    // The integrations page closes with the last integration, so the message shows on a page
    // that still opens.
    assert_eq!(deleted.status(), StatusCode::SEE_OTHER);
    assert_eq!(deleted.headers()["location"], "/dashboard");
}
