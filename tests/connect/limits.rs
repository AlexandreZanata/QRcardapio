//! Limits of `/api/v1/*`: failed authentication per address, calls per credential, and how often
//! a call may write to SQLite.

use std::time::{Duration as StdDuration, Instant};

use axum::http::{StatusCode, header};
use chrono::{Duration, Utc};

use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::infrastructure::database::begin_immediate;
use qrcardapio::infrastructure::database::queries::connect_credentials::touch_last_used;

use crate::fixtures::*;
use crate::setup;
use crate::support::owner;

const PROFILE: &str = "/api/v1/establishment";

#[tokio::test]
async fn failed_authentication_is_limited_per_address_before_the_database() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-ip").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let (_id, token) = issue_token(
        &pool,
        &cat,
        &est,
        &login.account.id,
        "ERP",
        &["catalog.read"],
    )
    .await;
    let (attacker, customer) = ("203.0.113.7", "203.0.113.8");

    for n in 0..30 {
        let guess = format!("qrc_{n:016x}_{n:064x}");
        let refused = api_get_from(&app, PROFILE, Some(&guess), attacker).await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let limited = api_get_from(&app, PROFILE, Some(&token), attacker).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = limited.headers()[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    assert_eq!(body_json(limited).await["code"], "error.rate_limited");

    // Valid calls never spend the failure budget of their address.
    for _ in 0..35 {
        let ok = api_get_from(&app, PROFILE, Some(&token), customer).await;
        assert_eq!(ok.status(), StatusCode::OK);
    }
    let guess = format!("qrc_{:016x}_{:064x}", 1, 1);
    let refused = api_get_from(&app, PROFILE, Some(&guess), customer).await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);

    // Without a database the blocked address still gets its answer, so no lookup runs.
    pool.close().await;
    let limited = api_get_from(&app, PROFILE, Some(&guess), attacker).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let looked_up = api_get_from(&app, PROFILE, Some(&guess), customer).await;
    assert_eq!(looked_up.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn a_revoked_key_in_use_leaves_the_others_of_its_address_alone() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let mut tokens = Vec::new();
    for slug in ["conn-old", "conn-other"] {
        let (login, est) = owner(&pool, slug).await;
        grant_connect(&pool, &est, &login.account.id, 30).await;
        let owner_id = &login.account.id;
        tokens.push(issue_token(&pool, &cat, &est, owner_id, "ERP", &["catalog.read"]).await);
    }
    let [(revoked_id, revoked), (_, active)] = &tokens[..] else {
        unreachable!()
    };
    sqlx::query("UPDATE connect_credentials SET revoked_at = datetime('now') WHERE id = ?")
        .bind(revoked_id)
        .execute(&pool)
        .await
        .unwrap();

    // Both are used by one integrator, so both calls come from the same address.
    let refused = call_until_limited(&app, PROFILE, revoked, StatusCode::UNAUTHORIZED).await;
    assert!(refused.headers().contains_key(header::RETRY_AFTER));
    let ok = api_get(&app, PROFILE, Some(active)).await;
    assert_eq!(ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn denied_calls_spend_the_credential_limit() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-denied").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let (_id, token) = issue_token(
        &pool,
        &cat,
        &est,
        &login.account.id,
        "ERP",
        &["catalog.read"],
    )
    .await;
    call_until_limited(&app, "/api/v1/orders", &token, StatusCode::FORBIDDEN).await;
}

#[tokio::test]
async fn a_flood_of_limited_calls_logs_one_row_a_minute() {
    let (_dir, pool, app, cat, logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-flood").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let (_id, token) = issue_token(
        &pool,
        &cat,
        &est,
        &login.account.id,
        "ERP",
        &["catalog.read"],
    )
    .await;

    let started = Instant::now();
    call_until_limited(&app, PROFILE, &token, StatusCode::OK).await;
    let mut limited = 1;
    while limited < 40 {
        let status = api_get(&app, PROFILE, Some(&token)).await.status();
        limited += usize::from(status == StatusCode::TOO_MANY_REQUESTS);
    }
    logs.flush(&pool).await.unwrap();
    let rows = |status: i64| {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM connect_request_logs WHERE status_code = ?",
        )
        .bind(status)
        .fetch_one(&pool)
    };
    assert!(
        rows(200).await.unwrap() >= 60,
        "answered calls are all kept"
    );
    let minutes = 1 + started.elapsed().as_secs() as i64 / 60;
    assert!((1..=minutes).contains(&rows(429).await.unwrap()));
}

#[tokio::test]
async fn last_use_is_written_once_a_minute_and_reads_skip_the_write_lock() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-touch").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let (id, token) = issue_token(
        &pool,
        &cat,
        &est,
        &login.account.id,
        "ERP",
        &["catalog.read"],
    )
    .await;
    let last_used = || async {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT last_used_at FROM connect_credentials WHERE id = ?",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    assert_eq!(
        api_get(&app, PROFILE, Some(&token)).await.status(),
        StatusCode::OK
    );
    let first = last_used().await.expect("the first call records its use");

    // SQLite would make a second writer wait 5 seconds.
    let writer = begin_immediate(&pool).await.unwrap();
    let started = Instant::now();
    assert_eq!(
        api_get(&app, PROFILE, Some(&token)).await.status(),
        StatusCode::OK
    );
    assert!(started.elapsed() < StdDuration::from_secs(4));
    writer.rollback().await.unwrap();
    assert_eq!(last_used().await.as_deref(), Some(first.as_str()));

    // An old value is refreshed, and only one of two racing requests writes it.
    let now = Utc::now();
    let old = (now - Duration::minutes(2)).to_rfc3339();
    sqlx::query("UPDATE connect_credentials SET last_used_at = ? WHERE id = ?")
        .bind(&old)
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let stale_before = (now - Duration::minutes(1)).to_rfc3339();
    let now = now.to_rfc3339();
    for wrote in [true, false] {
        let touched = touch_last_used(&pool, &est, &id, &now, &stale_before)
            .await
            .unwrap();
        assert_eq!(touched, wrote);
    }
    assert_eq!(last_used().await.as_deref(), Some(now.as_str()));
}
