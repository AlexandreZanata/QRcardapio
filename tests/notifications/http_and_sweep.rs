use axum::http::StatusCode;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::json;

use qrcardapio::application::commerce::notifications as legacy_notifications;
use qrcardapio::application::delivery::storefront_api::notify::attach_notify_key;
use qrcardapio::application::notifications::{feed, sweep};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::events::EventType;
use qrcardapio::domain::notifications::{MAX_ATTEMPTS, MAX_IN_FLIGHT_PER_EST, NotificationKind};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::notification_claims;

use crate::{
    Fixture, TEST_AUTH, TEST_KEY, TEST_VAPID_PUBLIC, enqueue_test_notice, new_public_id, post_json,
    register_browser, sub_endpoint,
};

#[tokio::test]
async fn device_limits_cross_unit_handover_and_reregister_keep_state() {
    let f = Fixture::new("notify-limits").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let (other_owner, est_b) = crate::support::owner(&f.pool, "notify-limits-b").await;
    f.grant_all_modules(&est_b, &other_owner.account.id).await;
    let now = Utc::now();

    // Register 6 devices -> oldest is replaced on the 6th.
    let mut ids = Vec::new();
    for i in 0..6 {
        let ep = sub_endpoint("google", &format!("dev-{i}"));
        let (id, replaced) = register_browser(
            &f.pool,
            &f.est,
            &f.owner.account.id,
            &ep,
            NotificationKind::NewOrder,
            now.timestamp() + i * 10,
        )
        .await;
        assert_eq!(replaced, i == 5);
        ids.push(id);
    }
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_devices WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(&f.est)
    .bind(&f.owner.account.id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(remaining, 5);
    let oldest_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM notification_devices WHERE id = ?)")
            .bind(&ids[0])
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert!(!oldest_exists);

    // Re-registering keeps registered_at and kinds untouched.
    let kept_id = &ids[5];
    let before_reg: i64 =
        sqlx::query_scalar("SELECT registered_at FROM notification_devices WHERE id = ?")
            .bind(kept_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    sqlx::query(
        "DELETE FROM notification_device_kinds WHERE establishment_id = ? AND device_id = ?",
    )
    .bind(&f.est)
    .bind(kept_id)
    .execute(&f.pool)
    .await
    .unwrap();
    let shared_ep = sub_endpoint("google", "dev-5");
    let (again_id, _) = register_browser(
        &f.pool,
        &f.est,
        &f.owner.account.id,
        &shared_ep,
        NotificationKind::NewOrder,
        now.timestamp() + 999,
    )
    .await;
    assert_eq!(&again_id, kept_id);
    let after_reg: i64 =
        sqlx::query_scalar("SELECT registered_at FROM notification_devices WHERE id = ?")
            .bind(kept_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(after_reg, before_reg);
    let kinds_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM notification_device_kinds WHERE device_id = ?")
            .bind(kept_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(kinds_after, 0);

    // Same browser (same endpoint + keys) signed in by another person in another unit deletes old owner's row.
    register_browser(
        &f.pool,
        &est_b,
        &other_owner.account.id,
        &shared_ep,
        NotificationKind::NewOrder,
        now.timestamp() + 1000,
    )
    .await;
    let old_gone: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM notification_devices WHERE establishment_id = ? AND endpoint = ? AND account_id = ?)")
        .bind(&f.est)
        .bind(&shared_ep)
        .bind(&f.owner.account.id)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert!(!old_gone);
}

#[tokio::test]
async fn customer_endpoint_lgpd_sweep_and_fleet_ready_vs_on_the_way() {
    let f = Fixture::new("notify-cust").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let pub_id = new_public_id();
    let oid = "ord-cust-1";
    f.seed_order_with_customer_meta(
        &f.est,
        oid,
        &pub_id,
        77,
        "delivery",
        "delivery",
        "placed",
        "secret-tok",
        now,
    )
    .await;
    let url = format!("/api/storefront/v1/notify-cust/orders/{pub_id}/notifications");

    // Wrong token -> 403; wrong origin -> 403; no key -> 404.
    let res = post_json(&f.app, &url, None, Some("https://evil.test"), json!({"cancel_token":"secret-tok","enabled":true,"endpoint":sub_endpoint("google","c1"),"p256dh":TEST_KEY,"auth":TEST_AUTH})).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = post_json(&f.app, &url, None, None, json!({"cancel_token":"wrong","enabled":true,"endpoint":sub_endpoint("google","c1"),"p256dh":TEST_KEY,"auth":TEST_AUTH})).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = post_json(&f.app_no_key, &url, None, None, json!({"cancel_token":"secret-tok","enabled":true,"endpoint":sub_endpoint("google","c1"),"p256dh":TEST_KEY,"auth":TEST_AUTH})).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Register 3 subscriptions -> oldest replaced (limit 2 per order).
    for i in 1..=3 {
        let ep = sub_endpoint("google", &format!("c{i}"));
        let res = post_json(&f.app, &url, None, None, json!({"cancel_token":"secret-tok","enabled":true,"endpoint":ep,"p256dh":TEST_KEY,"auth":TEST_AUTH,"locale":"pt-BR"})).await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    let sub_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_order_subscriptions WHERE order_id = ?",
    )
    .bind(oid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(sub_count, 2);

    // Fleet delivery (even pending!) suppresses customer_ready and customer gets customer_on_the_way on pickup.
    sqlx::query(
        "INSERT INTO fleet_deliveries (id, establishment_id, source, order_id, dropoff_address, state, assignment_no, version, created_at, updated_at)
         VALUES ('del-f1', ?, 'order', ?, 'Rua X, 1', 'pending', 1, 1, ?, ?)",
    )
    .bind(&f.est)
    .bind(oid)
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE orders SET state = 'ready' WHERE id = ?")
        .bind(oid)
        .execute(&f.pool)
        .await
        .unwrap();
    f.append_and_dispatch(
        EventType::OrderReady,
        &f.est,
        oid,
        json!({"order_id": oid}),
        now + Duration::seconds(1),
    )
    .await;
    assert!(
        f.drain_fake(Utc::now()).await.is_empty(),
        "pending fleet delivery must suppress ready push"
    );

    sqlx::query("UPDATE fleet_deliveries SET state = 'picked_up' WHERE id = 'del-f1'")
        .execute(&f.pool)
        .await
        .unwrap();
    let mut tx = f.pool.begin().await.unwrap();
    feed::enqueue_customer_on_the_way_in(&mut tx, &f.est, "del-f1", oid, 1, now.timestamp() + 2)
        .await;
    tx.commit().await.unwrap();
    let out = f.drain_fake(now + Duration::seconds(3)).await;
    assert_eq!(out.len(), 2);
    assert!(
        out.iter()
            .all(|n| n.kind == NotificationKind::CustomerOnTheWay && n.body["order"] == pub_id)
    );

    // Disable one subscription works even without key, twice, and after order ends.
    sqlx::query("UPDATE orders SET state = 'completed', completed_at = ? WHERE id = ?")
        .bind(now.to_rfc3339())
        .bind(oid)
        .execute(&f.pool)
        .await
        .unwrap();
    let res = post_json(&f.app, &url, None, None, json!({"cancel_token":"secret-tok","enabled":true,"endpoint":sub_endpoint("google","c4"),"p256dh":TEST_KEY,"auth":TEST_AUTH})).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let ep_c2 = sub_endpoint("google", "c2");
    for _ in 0..2 {
        let res = post_json(
            &f.app_no_key,
            &url,
            None,
            None,
            json!({"cancel_token":"secret-tok","enabled":false,"endpoint":ep_c2}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
    }

    // Sweep keeps remaining subscription during first 10 minutes after end, deletes after 10 minutes.
    sweep::run_once(&f.pool, now + Duration::minutes(9))
        .await
        .unwrap();
    let kept: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_order_subscriptions WHERE order_id = ?",
    )
    .bind(oid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(kept, 1);
    sweep::run_once(&f.pool, now + Duration::minutes(11))
        .await
        .unwrap();
    let gone: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_order_subscriptions WHERE order_id = ?",
    )
    .bind(oid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(gone, 0);

    // LGPD erasure trigger deletes order subscriptions even via raw SQL (old binary).
    let oid2 = "ord-cust-2";
    let pub2 = new_public_id();
    let cust2 = f
        .seed_order_with_customer_meta(
            &f.est, oid2, &pub2, 78, "pickup", "pickup", "placed", "tok2", now,
        )
        .await;
    f.register_customer_sub(
        &f.est,
        oid2,
        &sub_endpoint("google", "lgpd"),
        Locale::PtBr,
        now,
    )
    .await;
    sqlx::query("UPDATE customers SET erased_at = ?, name = NULL, phone_e164 = NULL, email = NULL WHERE establishment_id = ? AND id = ?")
        .bind(now.to_rfc3339())
        .bind(&f.est)
        .bind(&cust2)
        .execute(&f.pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_order_subscriptions WHERE order_id = ?",
    )
    .bind(oid2)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);

    // Tracking notify_key + ETag change when key appears or disappears.
    let (k_open, etag_open) =
        attach_notify_key("placed", "\"abc\"".into(), Some(TEST_VAPID_PUBLIC));
    assert_eq!(k_open.as_deref(), Some(TEST_VAPID_PUBLIC));
    assert_ne!(etag_open, "\"abc\"");
    let (k_done, etag_done) =
        attach_notify_key("completed", "\"abc\"".into(), Some(TEST_VAPID_PUBLIC));
    assert!(k_done.is_none());
    assert_eq!(etag_done, "\"abc\"");
}

#[tokio::test]
async fn pages_without_key_hide_links_and_legacy_queue_stays_isolated() {
    let f = Fixture::new("notify-ui").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let waiter = f
        .add_staff("notify-ui-waiter@example.test", "waiter", Locale::PtBr)
        .await;
    let now = Utc::now();

    // Without key -> 404 on /dashboard/notifications and no link on settings/orders.
    assert_eq!(
        crate::support::get(&f.app_no_key, &f.owner, "/dashboard/notifications")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let settings_no_key = crate::support::get(&f.app_no_key, &f.owner, "/dashboard/settings")
        .await
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    assert!(!String::from_utf8_lossy(&settings_no_key).contains("/dashboard/notifications"));

    // With key -> 200 for waiter too, and links visible.
    let page = crate::support::get(&f.app, &waiter, "/dashboard/notifications").await;
    assert_eq!(page.status(), StatusCode::OK);
    let orders_html = crate::support::get(&f.app, &waiter, "/dashboard/delivery/orders")
        .await
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    assert!(String::from_utf8_lossy(&orders_html).contains("/dashboard/notifications"));

    // Courier page hides notify button without key and shows it + fixed manifest with key.
    let (courier, _) = f.add_courier("notify-ui-cour", Locale::PtBr).await;
    let courier_no_key = crate::support::get(&f.app_no_key, &courier, "/courier")
        .await
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let courier_no_key_s = String::from_utf8_lossy(&courier_no_key);
    assert!(!courier_no_key_s.contains("data-courier-notify"));
    assert!(courier_no_key_s.contains(r#"crossorigin="use-credentials""#));
    let courier_with_key = crate::support::get(&f.app, &courier, "/courier")
        .await
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    assert!(String::from_utf8_lossy(&courier_with_key).contains("data-courier-notify"));
    let manifest_res = crate::support::get(&f.app, &courier, "/courier/manifest.webmanifest").await;
    assert_eq!(manifest_res.status(), StatusCode::OK);
    let manifest_body = manifest_res.into_body().collect().await.unwrap().to_bytes();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_body).unwrap();
    assert_eq!(manifest["id"], "/courier");
    assert_eq!(manifest["scope"], "/courier");
    assert_eq!(manifest["icons"].as_array().unwrap().len(), 3);

    // Rollback safety: rows in notification_queue never appear in legacy commerce_push_deliveries claim.
    let dev = f
        .register_team_device(
            &f.owner.account.id,
            MemberRole::Owner,
            &sub_endpoint("google", "rb"),
            now,
        )
        .await;
    assert!(enqueue_test_notice(&f.pool, &f.est, &dev, "google", "rb:1", now).await);
    let legacy_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM commerce_push_deliveries")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(legacy_count, 0);
    let _ = legacy_notifications::revoke(&f.pool, &f.est, &f.owner.account.id, "nonexistent")
        .await
        .unwrap();

    // The two queries that the sender runs all the time never scan the queue.
    let limits = [MAX_ATTEMPTS, MAX_IN_FLIGHT_PER_EST, 4];
    for (name, sql, binds) in [
        ("claim", notification_claims::CLAIM_PROVIDER_SQL, 3),
        ("has_due", notification_claims::HAS_DUE_SQL, 2),
    ] {
        let explain = sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}"));
        let mut query = sqlx::query_as::<_, (i64, i64, i64, String)>(explain)
            .bind("google")
            .bind(now.timestamp());
        for limit in &limits[..binds] {
            query = query.bind(limit);
        }
        let plan: Vec<String> = query
            .fetch_all(&f.pool)
            .await
            .unwrap()
            .into_iter()
            .map(|(_, _, _, detail)| detail)
            .collect();
        for alias in ["q", "busy"] {
            let search = format!("SEARCH {alias} USING INDEX idx_notification_queue_pending");
            assert!(
                plan.iter().any(|step| step.starts_with(&search))
                    && !plan
                        .iter()
                        .any(|step| step.contains(&format!("SCAN {alias}"))),
                "{name} must read {alias} through the index of pending rows: {plan:?}"
            );
        }
    }
}

#[test]
fn push_generate_key_cli_creates_0600_and_refuses_overwrite() {
    let dir = tempfile::TempDir::new().unwrap();
    let out_path = dir.path().join("vapid.der");
    let bin = env!("CARGO_BIN_EXE_qrcardapio");
    let first = std::process::Command::new(bin)
        .args(["push", "generate-key", "--output"])
        .arg(&out_path)
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let stdout = String::from_utf8_lossy(&first.stdout);
    assert!(stdout.contains("path="));
    assert!(stdout.contains("public_key="));
    let bytes = std::fs::read(&out_path).unwrap();
    assert!(!bytes.is_empty());
    assert!(!stdout.contains(&hex::encode(&bytes)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&out_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let second = std::process::Command::new(bin)
        .args(["push", "generate-key", "--output"])
        .arg(&out_path)
        .output()
        .unwrap();
    assert!(
        !second.status.success(),
        "must refuse to overwrite existing key"
    );
    assert_eq!(std::fs::read(&out_path).unwrap(), bytes);
}
