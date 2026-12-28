use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{Duration, Utc};
use serde_json::json;
use tokio::sync::Barrier;

use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::application::notifications::devices::{self, TestOutcome};
use qrcardapio::application::notifications::send::deliver_pending;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::events::EventType;
use qrcardapio::domain::notifications::{
    GONE_RECHECK_SECONDS, MAX_PENDING_QUEUE_PER_EST, NotificationKind, PushProvider,
};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::{notification_claims, notification_queue};
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use qrcardapio::infrastructure::web_push::DeliveryResult;

use crate::sender_loop::write_soon;
use crate::{
    ENFORCEMENT, Fixture, enqueue_test_notice, new_public_id, register_browser, sub_endpoint,
};

#[tokio::test]
async fn preferences_role_removal_grant_revocation_suspension_and_tenant_isolation() {
    let f = Fixture::new("notify-access").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let (_, est_b) = crate::support::owner(&f.pool, "notify-access-b").await;
    f.grant_all_modules(&est_b, &f.owner.account.id).await;
    let now = Utc::now();

    let ep1 = sub_endpoint("google", "owner-dev1");
    let ep2 = sub_endpoint("google", "owner-dev2");
    let d1 = f
        .register_team_device(
            &f.owner.account.id,
            MemberRole::Owner,
            &ep1,
            now - Duration::seconds(5),
        )
        .await;
    let _d2 = f
        .register_team_device(
            &f.owner.account.id,
            MemberRole::Owner,
            &ep2,
            now - Duration::seconds(5),
        )
        .await;

    // Switch off new_order on device 1 -> only device 2 rings.
    devices::update_team_kinds(
        &f.pool,
        &f.cat,
        ENFORCEMENT,
        &f.est,
        &f.owner.account.id,
        MemberRole::Owner,
        &d1,
        &["payment_refunded".into()],
        now,
    )
    .await
    .unwrap();

    // Cashier cannot save payment_refunded even if requested.
    let cashier = f
        .add_staff("notify-cash-perm@example.test", "cashier", Locale::PtBr)
        .await;
    let dc = f
        .register_team_device(
            &cashier.account.id,
            MemberRole::Cashier,
            &sub_endpoint("google", "cash-dev"),
            now - Duration::seconds(5),
        )
        .await;
    devices::update_team_kinds(
        &f.pool,
        &f.cat,
        ENFORCEMENT,
        &f.est,
        &cashier.account.id,
        MemberRole::Cashier,
        &dc,
        &["payment_refunded".into(), "table_call".into()],
        now,
    )
    .await
    .unwrap();
    let saved_kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM notification_device_kinds WHERE establishment_id = ? AND device_id = ?",
    )
    .bind(&f.est)
    .bind(&dc)
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert_eq!(saved_kinds, vec!["table_call"]);

    // Order in est_b never rings est_a.
    f.seed_order(
        &est_b,
        "ord-b",
        &new_public_id(),
        1,
        "delivery",
        "delivery",
        "placed",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCreated,
        &est_b,
        "ord-b",
        json!({"order_id": "ord-b"}),
        now,
    )
    .await;
    assert!(f.drain_fake(Utc::now()).await.is_empty());

    // Order in est_a rings only d2 (d1 switched off new_order).
    f.seed_order(
        &f.est,
        "ord-a",
        &new_public_id(),
        1,
        "delivery",
        "delivery",
        "placed",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCreated,
        &f.est,
        "ord-a",
        json!({"order_id": "ord-a"}),
        now,
    )
    .await;
    let sent = f.drain_fake(Utc::now()).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].endpoint, ep2);

    // Role removed between queue and send -> skipped.
    let mgr = f
        .add_staff("notify-mgr-gone@example.test", "manager", Locale::PtBr)
        .await;
    f.register_team_device(
        &mgr.account.id,
        MemberRole::Manager,
        &sub_endpoint("google", "mgr-gone"),
        now - Duration::seconds(5),
    )
    .await;
    f.seed_order(
        &f.est,
        "ord-role",
        &new_public_id(),
        2,
        "delivery",
        "delivery",
        "placed",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCreated,
        &f.est,
        "ord-role",
        json!({"order_id": "ord-role"}),
        now,
    )
    .await;
    sqlx::query("DELETE FROM establishment_members WHERE establishment_id = ? AND account_id = ?")
        .bind(&f.est)
        .bind(&mgr.account.id)
        .execute(&f.pool)
        .await
        .unwrap();
    let sent = f.drain_fake(Utc::now()).await;
    assert!(sent.iter().all(|n| !n.endpoint.ends_with("mgr-gone")));

    // Suspended unit: counter refund and courier notice skipped, open-order notice still goes.
    let (courier, _) = f.add_courier("notify-susp-cour", Locale::PtBr).await;
    let cdev = f
        .register_courier_device(
            &courier.account.id,
            &sub_endpoint("google", "susp-cour"),
            now - Duration::seconds(5),
        )
        .await;
    f.seed_order(
        &f.est,
        "ord-pos",
        &new_public_id(),
        3,
        "counter",
        "in_venue",
        "completed",
        now,
    )
    .await;
    f.seed_payment_refund(&f.est, "ord-pos", "pay-pos", "ref-pos")
        .await;
    f.append_and_dispatch(
        EventType::PaymentRefunded,
        &f.est,
        "pay-pos",
        json!({"payment_id": "pay-pos", "order_id": "ord-pos"}),
        now,
    )
    .await;
    f.seed_order(
        &f.est,
        "ord-open",
        &new_public_id(),
        4,
        "delivery",
        "delivery",
        "placed",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCreated,
        &f.est,
        "ord-open",
        json!({"order_id": "ord-open"}),
        now,
    )
    .await;
    let mut tx = f.pool.begin().await.unwrap();
    notification_queue::enqueue_device_in(
        &mut tx,
        notification_queue::SingleEnqueue {
            establishment_id: &f.est,
            kind: NotificationKind::CourierRemoved,
            subject_key: "removed:x:1",
            subject_id: "x",
            assignment_no: Some(1),
            device_id: &cdev,
            provider: "google",
            now_unix: now.timestamp(),
            expires_at: (now + Duration::minutes(10)).timestamp(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    sqlx::query(
        "INSERT INTO establishment_operational_states (establishment_id, status, reason, changed_by_account_id, changed_at)
         VALUES (?, 'suspended_admin', 'test suspension', ?, datetime('now'))",
    )
    .bind(&f.est)
    .bind(&f.owner.account.id)
    .execute(&f.pool)
    .await
    .unwrap();

    let sent = f.drain_fake(Utc::now()).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].kind, NotificationKind::NewOrder);

    // Grant revoked between queue and send -> nothing sent.
    sqlx::query(
        "UPDATE establishment_operational_states SET status = 'active' WHERE establishment_id = ?",
    )
    .bind(&f.est)
    .execute(&f.pool)
    .await
    .unwrap();
    f.seed_order(
        &f.est,
        "ord-rev",
        &new_public_id(),
        5,
        "delivery",
        "delivery",
        "placed",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCreated,
        &f.est,
        "ord-rev",
        json!({"order_id": "ord-rev"}),
        now,
    )
    .await;
    sqlx::query(
        "DELETE FROM entitlement_grants WHERE establishment_id = ? AND offer_code = 'delivery'",
    )
    .bind(&f.est)
    .execute(&f.pool)
    .await
    .unwrap();
    assert!(f.drain_fake(Utc::now()).await.is_empty());

    // Foreign person cannot change kinds, test, or revoke another member's device.
    assert_eq!(
        devices::enqueue_test(&f.pool, &f.est, &cashier.account.id, &d1, now)
            .await
            .unwrap(),
        TestOutcome::UnknownDevice
    );
    assert!(
        !devices::update_team_kinds(
            &f.pool,
            &f.cat,
            ENFORCEMENT,
            &f.est,
            &cashier.account.id,
            MemberRole::Cashier,
            &d1,
            &["table_call".into()],
            now,
        )
        .await
        .unwrap()
    );
    assert!(
        !devices::revoke(&f.pool, &f.est, &cashier.account.id, &d1, None)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn replay_old_events_gone_retry_lease_and_queue_cap() {
    let f = Fixture::new("notify-replay-retry").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();

    // First start with old orders already in DB -> zero queue rows.
    let old = now - Duration::days(3);
    f.seed_order(
        &f.est,
        "ord-old",
        &new_public_id(),
        1,
        "delivery",
        "delivery",
        "placed",
        old,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCreated,
        &f.est,
        "ord-old",
        json!({"order_id": "ord-old"}),
        old,
    )
    .await;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notification_queue")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);

    // Register device, emit fresh event, delete checkpoint -> replay creates no second notice.
    let ep = sub_endpoint("google", "replay-dev");
    let dev_id = f
        .register_team_device(
            &f.owner.account.id,
            MemberRole::Owner,
            &ep,
            now - Duration::seconds(5),
        )
        .await;
    f.seed_order(
        &f.est,
        "ord-live",
        &new_public_id(),
        2,
        "delivery",
        "delivery",
        "placed",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCreated,
        &f.est,
        "ord-live",
        json!({"order_id": "ord-live"}),
        now,
    )
    .await;
    sqlx::query(
        "DELETE FROM event_consumer_checkpoints WHERE consumer = 'commerce.phone_notifications'",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "DELETE FROM event_consumer_receipts WHERE consumer = 'commerce.phone_notifications'",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    while dispatch_batch(&f.pool, CONSUMERS, now).await.unwrap() != 0 {}
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notification_queue")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);

    // Gone, also on the later tries, erases the address, so nothing is sent to it any more.
    let mut at = Utc::now();
    for wait in [0, GONE_RECHECK_SECONDS[0], GONE_RECHECK_SECONDS[1]] {
        at += chrono::Duration::seconds(wait);
        let gone_claimed = deliver_pending(&f.pool, &f.cat, ENFORCEMENT, at, |_| async {
            DeliveryResult::Gone
        })
        .await
        .unwrap();
        assert_eq!(gone_claimed, 1);
    }
    let address: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT endpoint, p256dh, auth_secret FROM notification_devices WHERE id = ?",
    )
    .bind(&dev_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(address, (None, None, None));

    // Retry backs off and stops at 8; lost lease cannot overwrite.
    let dev2 = f
        .register_team_device(&f.owner.account.id, MemberRole::Owner, &ep, now)
        .await;
    let mut tx = f.pool.begin().await.unwrap();
    notification_queue::enqueue_device_in(
        &mut tx,
        notification_queue::SingleEnqueue {
            establishment_id: &f.est,
            kind: NotificationKind::Test,
            subject_key: "test:retry",
            subject_id: &dev2,
            assignment_no: None,
            device_id: &dev2,
            provider: "google",
            now_unix: now.timestamp(),
            expires_at: (now + Duration::hours(2)).timestamp(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let claimed = notification_claims::claim_batch(
        &f.pool,
        &[(PushProvider::Google, 4)],
        16,
        now.timestamp(),
        "old-lease",
    )
    .await
    .unwrap();
    assert_eq!(claimed.len(), 1);
    assert!(
        notification_claims::claim_batch(
            &f.pool,
            &[(PushProvider::Google, 4)],
            16,
            now.timestamp() + 10,
            "busy"
        )
        .await
        .unwrap()
        .is_empty()
    );
    // Crash recovery after 30 s.
    let reclaimed = notification_claims::claim_batch(
        &f.pool,
        &[(PushProvider::Google, 4)],
        16,
        now.timestamp() + 31,
        "new-lease",
    )
    .await
    .unwrap();
    assert_eq!(reclaimed.len(), 1);
    // Stale lease fails to save.
    assert!(
        !notification_claims::record_result(
            &f.pool,
            &claimed[0],
            "old-lease",
            DeliveryResult::Delivered,
            None,
            now.timestamp() + 31
        )
        .await
        .unwrap()
    );
    // Retry to 8 attempts stops as exhausted.
    let mut t = now.timestamp() + 31;
    let mut lease = "new-lease".to_owned();
    let mut row = reclaimed[0].clone();
    for attempt in 2..=8 {
        assert_eq!(row.attempts, attempt);
        notification_claims::record_result(
            &f.pool,
            &row,
            &lease,
            DeliveryResult::Retry {
                after_seconds: Some(1),
            },
            None,
            t,
        )
        .await
        .unwrap();
        if attempt < 8 {
            t += 120;
            lease = format!("lease-{attempt}");
            row = notification_claims::claim_batch(
                &f.pool,
                &[(PushProvider::Google, 4)],
                16,
                t,
                &lease,
            )
            .await
            .unwrap()
            .pop()
            .unwrap();
        }
    }
    let outcome: String = sqlx::query_scalar(
        "SELECT outcome FROM notification_queue WHERE subject_key = 'test:retry'",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(outcome, "exhausted");

    // 300 pending cap drops the 301st insert without erroring.
    let mut tx = f.pool.begin().await.unwrap();
    for i in 0..MAX_PENDING_QUEUE_PER_EST {
        let ok = notification_queue::enqueue_device_in(
            &mut tx,
            notification_queue::SingleEnqueue {
                establishment_id: &f.est,
                kind: NotificationKind::Test,
                subject_key: &format!("cap:{i}"),
                subject_id: &dev2,
                assignment_no: None,
                device_id: &dev2,
                provider: "google",
                now_unix: now.timestamp(),
                expires_at: (now + Duration::minutes(30)).timestamp(),
            },
        )
        .await
        .unwrap();
        assert!(ok);
    }
    let overflow = notification_queue::enqueue_device_in(
        &mut tx,
        notification_queue::SingleEnqueue {
            establishment_id: &f.est,
            kind: NotificationKind::Test,
            subject_key: "cap:overflow",
            subject_id: &dev2,
            assignment_no: None,
            device_id: &dev2,
            provider: "google",
            now_unix: now.timestamp(),
            expires_at: (now + Duration::minutes(30)).timestamp(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(!overflow);
}

#[tokio::test]
async fn slow_providers_do_not_block_other_providers_and_writes_stay_open() {
    let f = Fixture::new("notify-providers").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();

    // Expired row alone -> has_due is false (never takes write lock).
    let dev = f
        .register_team_device(
            &f.owner.account.id,
            MemberRole::Owner,
            &sub_endpoint("google", "exp"),
            now,
        )
        .await;
    sqlx::query(
        "INSERT INTO notification_queue (id, establishment_id, kind, subject_key, subject_id, device_id, provider, created_at, available_at, expires_at)
         VALUES ('expired-1', ?, 'test', 'exp:1', ?, ?, 'google', ?, ?, ?)",
    )
    .bind(&f.est)
    .bind(&dev)
    .bind(&dev)
    .bind(now.timestamp() - 100)
    .bind(now.timestamp() - 100)
    .bind(now.timestamp() - 10)
    .execute(&f.pool)
    .await
    .unwrap();
    assert!(
        !notification_claims::has_due(&f.pool, now.timestamp(), &PushProvider::ALL)
            .await
            .unwrap()
    );

    // Separate establishment per provider so the 3-per-establishment cap never masks provider isolation.
    for provider in ["mozilla", "apple", "windows", "google"] {
        let (_, est) = crate::support::owner(&f.pool, &format!("np-{provider}")).await;
        f.grant_all_modules(&est, &f.owner.account.id).await;
        sqlx::query("INSERT OR IGNORE INTO establishment_members (establishment_id, account_id, member_role, created_at) VALUES (?, ?, 'owner', datetime('now'))")
            .bind(&est)
            .bind(&f.owner.account.id)
            .execute(&f.pool)
            .await
            .unwrap();
        let (id, _) = register_browser(
            &f.pool,
            &est,
            &f.owner.account.id,
            &sub_endpoint(provider, "slot"),
            NotificationKind::Test,
            now.timestamp(),
        )
        .await;
        let key = format!("bar:{provider}");
        assert!(enqueue_test_notice(&f.pool, &est, &id, provider, &key, now).await);
    }

    let barrier = Arc::new(Barrier::new(4));
    let written = Arc::new(AtomicUsize::new(0));
    let b = barrier.clone();
    let w = written.clone();
    let pool_for_write = f.pool.clone();
    let claimed = deliver_pending(&f.pool, &f.cat, ENFORCEMENT, now, move |_| {
        let b = b.clone();
        let w = w.clone();
        let pool_for_write = pool_for_write.clone();
        async move {
            // All four sends run at the same time, and during a send others can still write.
            b.wait().await;
            write_soon(&pool_for_write).await;
            w.fetch_add(1, Ordering::Relaxed);
            DeliveryResult::Delivered
        }
    })
    .await
    .unwrap();
    assert_eq!(claimed, 4);
    assert_eq!(written.load(Ordering::Relaxed), 4);
}
