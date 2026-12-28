//! A device whose address the push provider reported as gone: nothing is sent to it, it takes no
//! place from another device, and the browser finds its choices when it registers again.

use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;

use qrcardapio::application::notifications::send::deliver_pending;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::notifications::{
    GONE_RECHECK_SECONDS, MAX_DEVICES_PER_ACCOUNT, NotificationKind, Surface,
};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::notification_queue;
use qrcardapio::infrastructure::web_push::DeliveryResult;

use crate::device_routes::{TEAM_URL, register, registered_id, registration};
use crate::support::{get, post_form};
use crate::{ENFORCEMENT, Fixture, enqueue_test_notice, html, register_browser, sub_endpoint};

/// Sends what is due and lets the provider give `answer`. Returns how many notices were sent.
async fn send_with(f: &Fixture, now: DateTime<Utc>, answer: DeliveryResult) -> usize {
    deliver_pending(
        &f.pool,
        &f.cat,
        ENFORCEMENT,
        now,
        move |_| async move { answer },
    )
    .await
    .unwrap()
}

/// Sends one notice to the device and lets the provider answer, every time it is asked, that the
/// address does not exist.
async fn report_gone(f: &Fixture, device: &str, key: &str, now: DateTime<Utc>) {
    assert!(enqueue_test_notice(&f.pool, &f.est, device, "google", key, now).await);
    let mut at = now;
    assert_eq!(send_with(f, at, DeliveryResult::Gone).await, 1);
    for wait in GONE_RECHECK_SECONDS {
        assert!(endpoints(&f.pool).await.iter().all(Option::is_some));
        at += Duration::seconds(wait);
        assert_eq!(send_with(f, at, DeliveryResult::Gone).await, 1);
    }
}

/// Queues a team notice as a table call or an order does. Returns how many devices get it.
async fn queue_for_team(f: &Fixture, kind: NotificationKind, now: DateTime<Utc>) -> u64 {
    let mut tx = f.pool.begin().await.unwrap();
    let queued = notification_queue::enqueue_for_devices_in(
        &mut tx,
        &f.est,
        Surface::Team,
        kind,
        &format!("{}:{}", kind.as_str(), now.timestamp()),
        "subject",
        None,
        None,
        None,
        now.timestamp(),
        now.timestamp() + 600,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    queued
}

async fn kinds_on(pool: &SqlitePool, device: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT kind FROM notification_device_kinds WHERE device_id = ?")
        .bind(device)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn endpoints(pool: &SqlitePool) -> Vec<Option<String>> {
    sqlx::query_scalar("SELECT endpoint FROM notification_devices ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn kinds_that_were_off_stay_off_after_the_address_was_reported_gone() {
    let f = Fixture::new("notify-gone").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let waiter = f
        .add_staff("notify-gone-w@example.test", "waiter", Locale::PtBr)
        .await;
    let device = f
        .register_team_device(
            &waiter.account.id,
            MemberRole::Waiter,
            &sub_endpoint("google", "before"),
            now - Duration::minutes(5),
        )
        .await;
    let choice = format!("_csrf={}&kind=table_call", waiter.csrf_token);
    let kinds_url = format!("{TEAM_URL}/{device}/kinds");
    let saved = post_form(&f.app, &waiter, &kinds_url, choice.clone()).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);

    // The browser permission was removed and the next notice finds a dead address.
    report_gone(&f, &device, "test:gone", now).await;
    assert_eq!(endpoints(&f.pool).await, [None], "the address is erased");

    // Nothing is queued for it, and what was already waiting is not sent.
    assert_eq!(
        queue_for_team(&f, NotificationKind::TableCall, now).await,
        0
    );
    assert!(enqueue_test_notice(&f.pool, &f.est, &device, "google", "test:waiting", now).await);
    assert!(f.drain_fake(now).await.is_empty());

    // For the person it is no device any more: not on the page, and its forms find nothing.
    let page = html(get(&f.app, &waiter, "/dashboard/notifications").await).await;
    // No card, but the page knows the row, so the browser may give a new address on its own.
    assert!(!page.contains(&format!("data-notify-device=\"{device}\"")));
    assert!(page.contains(&format!("data-known-ids=\"{device}\"")));
    let test_url = format!("{TEAM_URL}/{device}/test");
    for url in [&kinds_url, &test_url] {
        let answer = post_form(&f.app, &waiter, url, choice.clone()).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{url}");
    }

    // The person turns the notices on again: same device, same choices, new address.
    let after = sub_endpoint("google", "after");
    let body = registration(&waiter, &after, Some(&device));
    let again = registered_id(register(&f, TEAM_URL, &waiter, body).await).await;
    assert_eq!(again, device);
    assert_eq!(endpoints(&f.pool).await, [Some(after)]);
    assert_eq!(kinds_on(&f.pool, &device).await, ["table_call"]);
    let later = now + Duration::seconds(1);
    assert_eq!(
        queue_for_team(&f, NotificationKind::NewOrder, later).await,
        0
    );
    assert_eq!(
        queue_for_team(&f, NotificationKind::TableCall, later).await,
        1
    );
    let page = html(get(&f.app, &waiter, "/dashboard/notifications").await).await;
    assert!(page.contains(&device));
}

/// A push service may say for some seconds that an address it has just created is gone.
#[tokio::test]
async fn a_new_address_reported_gone_for_a_moment_is_kept_and_gets_the_notice() {
    let f = Fixture::new("notify-gone-moment").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let new = sub_endpoint("google", "new");
    let device = f
        .register_team_device(&f.owner.account.id, MemberRole::Owner, &new, now)
        .await;
    let outcome = async |key: &str| -> (i64, Option<String>) {
        sqlx::query_as("SELECT attempts, outcome FROM notification_queue WHERE subject_key = ?")
            .bind(key)
            .fetch_one(&f.pool)
            .await
            .unwrap()
    };

    assert!(enqueue_test_notice(&f.pool, &f.est, &device, "google", "test:moment", now).await);
    assert_eq!(send_with(&f, now, DeliveryResult::Gone).await, 1);
    let soon = now + Duration::seconds(GONE_RECHECK_SECONDS[0] - 1);
    assert_eq!(send_with(&f, soon, DeliveryResult::Delivered).await, 0);
    let next = now + Duration::seconds(GONE_RECHECK_SECONDS[0]);
    assert_eq!(send_with(&f, next, DeliveryResult::Delivered).await, 1);
    assert_eq!(outcome("test:moment").await, (2, Some("delivered".into())));
    assert_eq!(endpoints(&f.pool).await, [Some(new.clone())]);

    // Without time for another try the notice ends, but one answer does not erase the address.
    assert!(enqueue_test_notice(&f.pool, &f.est, &device, "google", "test:late", next).await);
    sqlx::query("UPDATE notification_queue SET expires_at = ? WHERE subject_key = 'test:late'")
        .bind(next.timestamp() + GONE_RECHECK_SECONDS[0])
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(send_with(&f, next, DeliveryResult::Gone).await, 1);
    assert_eq!(outcome("test:late").await, (1, Some("expired".into())));
    assert_eq!(endpoints(&f.pool).await, [Some(new)]);
}

#[tokio::test]
async fn a_device_without_an_address_takes_no_place_from_another_one() {
    let f = Fixture::new("notify-gone-limit").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let owner = &f.owner.account.id;
    let mut last = String::new();
    for i in 0..MAX_DEVICES_PER_ACCOUNT {
        let endpoint = sub_endpoint("google", &format!("phone-{i}"));
        let at = now.timestamp() + i as i64;
        let kind = NotificationKind::NewOrder;
        (last, _) = register_browser(&f.pool, &f.est, owner, &endpoint, kind, at).await;
    }
    // The one without an address is the last used, so only the missing address makes it go first.
    report_gone(&f, &last, "test:gone-limit", now).await;

    for (name, expected_replaced) in [("sixth", false), ("seventh", true)] {
        let (_, replaced) = register_browser(
            &f.pool,
            &f.est,
            owner,
            &sub_endpoint("google", name),
            NotificationKind::NewOrder,
            now.timestamp() + 60,
        )
        .await;
        assert_eq!(replaced, expected_replaced, "{name}");
        let left = endpoints(&f.pool).await;
        assert_eq!(left.len(), MAX_DEVICES_PER_ACCOUNT);
        assert!(left.iter().all(Option::is_some), "{left:?}");
        let first = Some(sub_endpoint("google", "phone-0"));
        assert_eq!(left.contains(&first), !expected_replaced, "{name}");
    }
}
