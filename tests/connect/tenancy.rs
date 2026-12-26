//! Dashboard writes across tenants, CSRF, entitlement and the credential limit under concurrency.

use axum::http::StatusCode;
use chrono::{TimeZone, Utc};
use tokio::task::JoinSet;

use qrcardapio::application::connect::credentials::{IssueCredentialInput, issue_credential};
use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::domain::connect::MAX_ACTIVE_CREDENTIALS;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::error::AppError;

use crate::fixtures::*;
use crate::setup;
use crate::support::{get, manager, owner, post_form};

#[tokio::test]
async fn owners_cannot_change_integrations_of_another_establishment() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login_a, est_a) = owner(&pool, "conn-wa").await;
    let (login_b, est_b) = owner(&pool, "conn-wb").await;
    grant_connect(&pool, &est_a, &login_a.account.id, 30).await;
    grant_connect(&pool, &est_b, &login_b.account.id, 30).await;
    let (credential, _token) = issue_token(
        &pool,
        &cat,
        &est_b,
        &login_b.account.id,
        "B",
        &["catalog.read"],
    )
    .await;
    let created = post_form(
        &app,
        &login_b,
        WEBHOOKS,
        format!(
            "_csrf={}&label=B&url=https://hooks.example.test/ev&event_types=OrderCreated",
            login_b.csrf_token
        ),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let endpoint: String = sqlx::query_scalar("SELECT id FROM connect_webhook_endpoints")
        .fetch_one(&pool)
        .await
        .unwrap();
    let state = || async {
        sqlx::query_as::<_, (Option<String>, i64, i64)>(
            "SELECT c.revoked_at, e.enabled, e.secret_version
             FROM connect_credentials c, connect_webhook_endpoints e",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    let before = state().await;
    let mut paths = vec![format!("{CREDENTIALS}/{credential}/revoke")];
    for action in ["rotate", "enable", "disable", "delete"] {
        paths.push(format!("{WEBHOOKS}/{endpoint}/{action}"));
    }
    for path in &paths {
        let form = format!("_csrf={}", login_a.csrf_token);
        let foreign = post_form(&app, &login_a, path, form).await;
        assert_eq!(foreign.status(), StatusCode::NOT_FOUND, "{path}");
        let forged = post_form(&app, &login_b, path, "_csrf=wrong".into()).await;
        assert_eq!(forged.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(state().await, before, "{path}");
    }
}

#[tokio::test]
async fn only_who_manages_webhooks_sees_the_whole_url() {
    let (_dir, pool, app, _cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-url").await;
    let staff = manager(&pool, &est, "url-manager@example.test").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let created = post_form(
        &app,
        &login,
        WEBHOOKS,
        format!(
            "_csrf={}&label=ERP&url=https://hooks.example.test/private-url-token&event_types=OrderCreated",
            login.csrf_token
        ),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);

    let seen = |html: &str| html.contains("https://hooks.example.test/private-url-token");
    assert!(seen(&body_text(get(&app, &login, CREDENTIALS).await).await));
    let limited = body_text(get(&app, &staff, CREDENTIALS).await).await;
    assert!(limited.contains("https://hooks.example.test/…"));
    assert!(!limited.contains("private-url-token"));

    // After expiry the owner still needs the URL to decide what to disable.
    end_grants(&pool, &est, -1).await;
    assert!(seen(&body_text(get(&app, &login, CREDENTIALS).await).await));
}

#[tokio::test]
async fn connect_is_offered_only_to_entitled_or_former_customers() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-offer").await;
    let overview = || async { body_text(get(&app, &login, "/dashboard").await).await };
    let issue = || async {
        let form = format!("_csrf={}&label=ERP&scopes=catalog.read", login.csrf_token);
        post_form(&app, &login, CREDENTIALS, form).await.status()
    };

    assert!(!overview().await.contains(CREDENTIALS));
    assert_eq!(issue().await, StatusCode::FORBIDDEN);

    grant_connect(&pool, &est, &login.account.id, 30).await;
    assert!(overview().await.contains(CREDENTIALS));
    issue_token(
        &pool,
        &cat,
        &est,
        &login.account.id,
        "ERP",
        &["catalog.read"],
    )
    .await;

    // After expiry the owner still reaches the page to revoke, but issues nothing.
    end_grants(&pool, &est, -1).await;
    assert!(overview().await.contains(CREDENTIALS));
    assert_eq!(issue().await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn coverage_ends_at_midnight_in_the_billing_offset() {
    let (_dir, pool, _app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-night").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    sqlx::query("UPDATE entitlement_grants SET starts_on = '2026-12-01', ends_on = '2026-12-11'")
        .execute(&pool)
        .await
        .unwrap();
    // 22:30 and 00:30 in Brazil (UTC-3), both already 11 December in UTC.
    for (hour, covered) in [(1, true), (3, false)] {
        let issued = issue_credential(
            &pool,
            &cat,
            ENFORCED,
            &est,
            &login.account.id,
            MemberRole::Owner,
            IssueCredentialInput {
                form_id: None,
                label: "Night",
                scopes: &["catalog.read".to_owned()],
                expires_on: None,
            },
            Utc.with_ymd_and_hms(2026, 12, 11, hour, 30, 0).unwrap(),
        )
        .await;
        assert_eq!(issued.is_ok(), covered, "{hour}:30 UTC");
    }
}

#[tokio::test]
async fn concurrent_issues_never_exceed_the_active_limit() {
    let (_dir, pool, _app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-limit").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let mut issues = JoinSet::new();
    for _ in 0..MAX_ACTIVE_CREDENTIALS + 4 {
        let (pool, cat, est, owner_id) = (
            pool.clone(),
            cat.clone(),
            est.clone(),
            login.account.id.clone(),
        );
        issues.spawn(async move {
            issue_credential(
                &pool,
                &cat,
                ENFORCED,
                &est,
                &owner_id,
                MemberRole::Owner,
                IssueCredentialInput {
                    form_id: None,
                    label: "Racer",
                    scopes: &["catalog.read".to_owned()],
                    expires_on: None,
                },
                Utc::now(),
            )
            .await
        });
    }
    let mut issued = 0;
    while let Some(result) = issues.join_next().await {
        match result.unwrap() {
            Ok(_) => issued += 1,
            Err(AppError::Conflict(key)) => assert_eq!(key, "connect.error.credential_limit"),
            Err(error) => panic!("unexpected error: {error}"),
        }
    }
    assert_eq!(issued, MAX_ACTIVE_CREDENTIALS);
}
