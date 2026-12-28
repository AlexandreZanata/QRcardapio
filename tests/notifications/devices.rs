//! Routes of the devices: registration again, test notice, forged forms, and the courier routes.

use axum::http::{StatusCode, header};
use axum::response::Response;
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sqlx::SqlitePool;

use qrcardapio::application::auth::{
    AuthSuccess, create_password_reset_token, login, redeem_password_reset,
};
use qrcardapio::application::notifications::devices::{self, TestOutcome};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::notifications::{MAX_PENDING_QUEUE_PER_EST, NotificationKind};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::begin_immediate;
use qrcardapio::infrastructure::security::PasswordService;

use crate::support::{get, post_form};
use crate::{
    Fixture, TEST_AUTH, TEST_KEY, enqueue_test_notice, html, post_json, register_browser,
    sub_endpoint,
};

pub const TEAM_URL: &str = "/dashboard/notifications/devices";
const COURIER_URL: &str = "/courier/notifications";

pub fn registration(login: &AuthSuccess, endpoint: &str, device_id: Option<&str>) -> Value {
    json!({
        "_csrf": login.csrf_token,
        "endpoint": endpoint,
        "p256dh": TEST_KEY,
        "auth": TEST_AUTH,
        "device_id": device_id,
    })
}

pub async fn register(f: &Fixture, url: &str, login: &AuthSuccess, body: Value) -> Response {
    post_json(&f.app, url, Some(&login.raw_session_token), None, body).await
}

pub async fn registered_id(response: Response) -> String {
    let body: Value = serde_json::from_str(&html(response).await).unwrap();
    body["id"].as_str().unwrap().to_owned()
}

/// Every device with its account, endpoint, registration time and kinds that are on.
async fn device_rows(pool: &SqlitePool) -> Vec<(String, String, String, i64, String)> {
    sqlx::query_as(
        "SELECT d.id, d.account_id, d.endpoint, d.registered_at,
                COALESCE((SELECT GROUP_CONCAT(kind) FROM (
                    SELECT kind FROM notification_device_kinds k
                    WHERE k.device_id = d.id ORDER BY kind)), '')
         FROM notification_devices d ORDER BY d.id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_browser_with_a_new_address_keeps_its_row_and_its_choices() {
    let f = Fixture::new("notify-again").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let waiter = f
        .add_staff("notify-again-w@example.test", "waiter", Locale::PtBr)
        .await;
    let first = f
        .register_team_device(
            &waiter.account.id,
            MemberRole::Waiter,
            &sub_endpoint("google", "old-address"),
            now - Duration::minutes(5),
        )
        .await;
    let form = format!("_csrf={}&kind=table_call", waiter.csrf_token);
    let saved = post_form(&f.app, &waiter, &format!("{TEAM_URL}/{first}/kinds"), form).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);

    // The browser made a new subscription, for another provider, and sends the id it kept.
    let new_address = sub_endpoint("mozilla", "new-address");
    let body = registration(&waiter, &new_address, Some(&first));
    let again = registered_id(register(&f, TEAM_URL, &waiter, body).await).await;
    assert_eq!(again, first);
    let rows = device_rows(&f.pool).await;
    assert_eq!(rows.len(), 1, "no second device: {rows:?}");
    assert_eq!(rows[0].2, new_address);
    assert_eq!(rows[0].3, (now - Duration::minutes(5)).timestamp());
    assert_eq!(rows[0].4, "table_call", "a kind that was off stays off");
    let provider: String = sqlx::query_scalar("SELECT provider FROM notification_devices")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(provider, "mozilla");

    // The new address already has a row of the same person: the row with the choices stays.
    let doubled = sub_endpoint("google", "doubled");
    let body = registration(&waiter, &doubled, None);
    let second = registered_id(register(&f, TEAM_URL, &waiter, body).await).await;
    assert_ne!(second, first);
    let body = registration(&waiter, &doubled, Some(&first));
    let kept = registered_id(register(&f, TEAM_URL, &waiter, body).await).await;
    assert_eq!(kept, first);
    let rows = device_rows(&f.pool).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].2.as_str(), rows[0].4.as_str()),
        (doubled.as_str(), "table_call")
    );
}

#[tokio::test]
async fn a_device_id_of_somebody_else_is_ignored() {
    let f = Fixture::new("notify-foreign").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now().timestamp();
    let kind = NotificationKind::NewOrder;
    let waiter = f
        .add_staff("notify-foreign-w@example.test", "waiter", Locale::PtBr)
        .await;
    let (_, other_unit) = crate::support::owner(&f.pool, "notify-foreign-b").await;
    let (of_the_owner, _) = register_browser(
        &f.pool,
        &f.est,
        &f.owner.account.id,
        &sub_endpoint("google", "owner"),
        kind,
        now,
    )
    .await;
    // The waiter is also a member of another unit and has a device there.
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'waiter', datetime('now'))",
    )
    .bind(&other_unit)
    .bind(&waiter.account.id)
    .execute(&f.pool)
    .await
    .unwrap();
    let (in_other_unit, _) = register_browser(
        &f.pool,
        &other_unit,
        &waiter.account.id,
        &sub_endpoint("google", "other-unit"),
        kind,
        now,
    )
    .await;

    let before = device_rows(&f.pool).await;
    for (i, foreign) in [of_the_owner.as_str(), &in_other_unit, "no-such-device"]
        .into_iter()
        .enumerate()
    {
        let endpoint = sub_endpoint("google", &format!("waiter-{i}"));
        let body = registration(&waiter, &endpoint, Some(foreign));
        let id = registered_id(register(&f, TEAM_URL, &waiter, body).await).await;
        assert_ne!(id, foreign);
    }
    let after = device_rows(&f.pool).await;
    assert_eq!(after.len(), before.len() + 3);
    assert!(before.iter().all(|row| after.contains(row)));
}

#[tokio::test]
async fn the_test_notice_says_when_the_queue_is_full() {
    let f = Fixture::new("notify-full").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let device = f
        .register_team_device(
            &f.owner.account.id,
            MemberRole::Owner,
            &sub_endpoint("google", "full"),
            now,
        )
        .await;
    let url = format!("{TEAM_URL}/{device}/test");
    let form = format!("_csrf={}", f.owner.csrf_token);
    let flash = |response: &Response| {
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .replace("%3A", ":")
    };

    // A place is free: the notice waits in the queue and reaches this device.
    let queued = post_form(&f.app, &f.owner, &url, form.clone()).await;
    assert!(flash(&queued).contains("ok:notify.flash.test_queued"));
    let sent = f.drain_fake(Utc::now()).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].kind, NotificationKind::Test);

    sqlx::query("DELETE FROM notification_queue")
        .execute(&f.pool)
        .await
        .unwrap();
    for i in 0..MAX_PENDING_QUEUE_PER_EST {
        // Older than the 10 seconds between two tests.
        let earlier = now - Duration::minutes(1);
        let key = format!("full:{i}");
        assert!(enqueue_test_notice(&f.pool, &f.est, &device, "google", &key, earlier).await);
    }
    let refused = post_form(&f.app, &f.owner, &url, form).await;
    assert!(flash(&refused).contains("err:notify.flash.test_queue_full"));
    assert_eq!(
        f.count("notification_queue").await,
        MAX_PENDING_QUEUE_PER_EST
    );
}

#[tokio::test]
async fn two_test_requests_at_once_queue_one_notice() {
    let f = Fixture::new("notify-twice").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let owner = &f.owner.account.id;
    let endpoint = sub_endpoint("google", "twice");
    let device = f
        .register_team_device(owner, MemberRole::Owner, &endpoint, now)
        .await;

    // Both requests start while another write is running, so both wait for it.
    let busy = begin_immediate(&f.pool).await.unwrap();
    let release = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        busy.commit().await.unwrap();
    };
    let (first, second, ()) = tokio::join!(
        devices::enqueue_test(&f.pool, &f.est, owner, &device, now),
        devices::enqueue_test(&f.pool, &f.est, owner, &device, now),
        release,
    );
    assert_eq!(first.unwrap(), TestOutcome::Queued);
    assert_eq!(second.unwrap(), TestOutcome::Queued);
    assert_eq!(f.count("notification_queue").await, 1);
}

#[tokio::test]
async fn forms_without_the_right_csrf_token_change_nothing() {
    let f = Fixture::new("notify-csrf").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let (courier, _) = f.add_courier("notify-csrf-courier", Locale::PtBr).await;
    let team_device = f
        .register_team_device(
            &f.owner.account.id,
            MemberRole::Owner,
            &sub_endpoint("google", "csrf-team"),
            now,
        )
        .await;
    let courier_device = f
        .register_courier_device(
            &courier.account.id,
            &sub_endpoint("google", "csrf-courier"),
            now,
        )
        .await;
    let before = device_rows(&f.pool).await;

    for token in [None, Some(""), Some("wrong-token")] {
        let mut json_body = registration(&f.owner, &sub_endpoint("google", "forged"), None);
        json_body["_csrf"] = json!(token);
        if token.is_none() {
            json_body.as_object_mut().unwrap().remove("_csrf");
        }
        let form = token.map_or_else(String::new, |token| format!("_csrf={token}&"));
        for action in ["kinds", "test", "revoke"] {
            let url = format!("{TEAM_URL}/{team_device}/{action}");
            let answer = post_form(&f.app, &f.owner, &url, format!("{form}kind=new_order")).await;
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{action} {token:?}");
        }
        let team_revoke = format!("{TEAM_URL}/{team_device}/revoke");
        let courier_revoke = format!("{COURIER_URL}/{courier_device}/revoke");
        for (login, url) in [
            (&f.owner, TEAM_URL),
            (&f.owner, team_revoke.as_str()),
            (&courier, COURIER_URL),
            (&courier, courier_revoke.as_str()),
        ] {
            let answer = register(&f, url, login, json_body.clone()).await;
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{url} {token:?}");
        }
    }
    assert_eq!(device_rows(&f.pool).await, before);
    assert_eq!(f.count("notification_queue").await, 0);
}

#[tokio::test]
async fn a_courier_registers_registers_again_and_stops() {
    let f = Fixture::new("notify-cour-http").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let (courier, _) = f.add_courier("notify-cour-http-c", Locale::PtBr).await;
    let first_address = sub_endpoint("google", "courier-first");

    let id = registered_id(
        register(
            &f,
            COURIER_URL,
            &courier,
            registration(&courier, &first_address, None),
        )
        .await,
    )
    .await;
    let rows = device_rows(&f.pool).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].1.as_str(), rows[0].2.as_str()),
        (courier.account.id.as_str(), first_address.as_str())
    );
    assert_eq!(
        rows[0].4,
        "courier_assigned,courier_offer,courier_removed,courier_trip"
    );

    let new_address = sub_endpoint("google", "courier-second");
    for (address, known) in [(&first_address, None), (&new_address, Some(id.as_str()))] {
        let body = registration(&courier, address, known);
        let again = registered_id(register(&f, COURIER_URL, &courier, body).await).await;
        assert_eq!(again, id);
        let rows = device_rows(&f.pool).await;
        assert_eq!((rows.len(), &rows[0].2), (1, address));
    }

    // The team routes do not reach the device of a courier, and nobody else can stop it.
    let foreign = format!("{TEAM_URL}/{id}/revoke");
    let body = json!({"_csrf": f.owner.csrf_token});
    assert_eq!(
        register(&f, &foreign, &f.owner, body).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(f.count("notification_devices").await, 1);

    let url = format!("{COURIER_URL}/{id}/revoke");
    for _ in 0..2 {
        let body = json!({"_csrf": courier.csrf_token});
        assert_eq!(
            register(&f, &url, &courier, body).await.status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(f.count("notification_devices").await, 0);
    }
    assert_eq!(
        get(&f.app, &courier, "/courier").await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_courier_stops_the_phones_that_are_no_longer_in_hand() {
    let f = Fixture::new("notify-cour-others").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let (courier, _) = f.add_courier("notify-others-c", Locale::PtBr).await;
    let (colleague, _) = f.add_courier("notify-others-d", Locale::PtBr).await;
    let now = Utc::now();
    let mut phones = Vec::new();
    for (login, name) in [
        (&courier, "lost"),
        (&courier, "sold"),
        (&courier, "in-hand"),
        (&colleague, "colleague"),
    ] {
        let address = sub_endpoint("google", name);
        phones.push(
            f.register_courier_device(&login.account.id, &address, now)
                .await,
        );
    }
    let page = html(get(&f.app, &courier, "/courier").await).await;
    assert!(phones[..3].iter().all(|id| page.contains(id.as_str())));
    assert!(!page.contains(&phones[3]));

    let url = format!("{COURIER_URL}/others/revoke");
    let forged = json!({"_csrf": "forged", "device_id": phones[2]});
    assert_eq!(
        register(&f, &url, &courier, forged).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(f.count("notification_devices").await, 4);

    let ids = |rows: Vec<(String, String, String, i64, String)>| {
        rows.into_iter().map(|row| row.0).collect::<Vec<_>>()
    };
    let body = json!({"_csrf": courier.csrf_token, "device_id": phones[2]});
    assert_eq!(
        register(&f, &url, &courier, body).await.status(),
        StatusCode::NO_CONTENT
    );
    let mut kept = vec![phones[2].clone(), phones[3].clone()];
    kept.sort();
    assert_eq!(ids(device_rows(&f.pool).await), kept);

    // A new phone that never turned the notices on stops all of them.
    let body = json!({"_csrf": courier.csrf_token, "device_id": null});
    assert_eq!(
        register(&f, &url, &courier, body).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(ids(device_rows(&f.pool).await), vec![phones[3].clone()]);
}

#[tokio::test]
async fn a_new_password_stops_every_device_of_the_account_and_keeps_its_choices() {
    let f = Fixture::new("notify-reset").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let manager = f
        .add_staff("notify-reset-m@example.test", "cashier", Locale::PtBr)
        .await;
    let now = Utc::now();
    let own = sub_endpoint("google", "reset-own");
    let device = f
        .register_team_device(&f.owner.account.id, MemberRole::Owner, &own, now)
        .await;
    let other = sub_endpoint("google", "reset-other");
    f.register_team_device(&manager.account.id, MemberRole::Cashier, &other, now)
        .await;
    sqlx::query(
        "INSERT INTO commerce_push_subscriptions
         VALUES ('older', ?, ?, 'https://fcm.googleapis.com/fcm/send/older', 'key', 'auth', 1)",
    )
    .bind(&f.est)
    .bind(&f.owner.account.id)
    .execute(&f.pool)
    .await
    .unwrap();
    let kinds = f.count("notification_device_kinds").await;

    let token = create_password_reset_token(&f.pool, &f.owner.account.email)
        .await
        .unwrap();
    let passwords = PasswordService::new();
    let notices_stopped =
        redeem_password_reset(&f.pool, &passwords, &token, "NovaSenha456", "NovaSenha456")
            .await
            .unwrap();
    assert!(notices_stopped);
    let addresses: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT account_id, endpoint FROM notification_devices ORDER BY endpoint")
            .fetch_all(&f.pool)
            .await
            .unwrap();
    assert_eq!(
        addresses,
        [
            (f.owner.account.id.clone(), None),
            (manager.account.id.clone(), Some(other))
        ]
    );
    assert_eq!(f.count("commerce_push_subscriptions").await, 0);
    assert_eq!(f.count("notification_device_kinds").await, kinds);

    // The browser of the person gets its row and its choices back after the new sign-in.
    let login = login(&f.pool, &passwords, &f.owner.account.email, "NovaSenha456")
        .await
        .unwrap();
    let page = html(get(&f.app, &login, "/dashboard/notifications").await).await;
    assert!(page.contains(&format!("data-known-ids=\"{device}\"")));
    assert!(!page.contains("data-notify-device=\""));
    let body = registration(&login, &own, Some(&device));
    let again = registered_id(register(&f, TEAM_URL, &login, body).await).await;
    assert_eq!(again, device);
    assert_eq!(f.count("notification_device_kinds").await, kinds);
}
