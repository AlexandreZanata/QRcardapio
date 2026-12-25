//! Request logs: what a row keeps, how batches survive a deleted establishment, and retention.

use axum::http::StatusCode;
use chrono::{Duration, Utc};

use qrcardapio::application::connect::maintenance::clean_up;
use qrcardapio::domain::commercial::Lifecycle;

use crate::fixtures::*;
use crate::setup;
use crate::support::{get, owner};

#[tokio::test]
async fn rows_keep_the_route_template_and_survive_a_deleted_establishment() {
    let (_dir, pool, app, cat, logs) = setup(Lifecycle::InternalPreview, true).await;
    let mut tokens = Vec::new();
    let mut establishments = Vec::new();
    for slug in ["conn-gone", "conn-kept"] {
        let (login, est) = owner(&pool, slug).await;
        grant_connect(&pool, &est, &login.account.id, 30).await;
        let (_id, token) = issue_token(
            &pool,
            &cat,
            &est,
            &login.account.id,
            "ERP",
            &["orders.read"],
        )
        .await;
        tokens.push(token);
        establishments.push(est);
    }
    for token in &tokens {
        let missing = api_get(
            &app,
            "/api/v1/orders/private-order-id?token=private-query",
            Some(token),
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }
    sqlx::query("DELETE FROM establishments WHERE id = ?")
        .bind(&establishments[0])
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(logs.flush(&pool).await.unwrap(), 2);

    let rows: Vec<(String, String, String, i64, Option<String>, String)> = sqlx::query_as(
        "SELECT establishment_id, method, route_template, status_code, reason_code, request_id
         FROM connect_request_logs",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    let (est, method, route, status, reason, request_id) = &rows[0];
    assert_eq!(est, &establishments[1]);
    assert_eq!(
        (method.as_str(), route.as_str(), *status, reason.as_deref()),
        ("GET", "/api/v1/orders/{id}", 404, Some("error.not_found"))
    );
    assert!(!request_id.contains("private"));
}

#[tokio::test]
async fn calls_with_a_revoked_or_expired_credential_reach_the_owner() {
    let (_dir, pool, app, cat, logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-leaked").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    for (label, change) in [
        ("Leaked key", "revoked_at = '2026-01-01T00:00:00+00:00'"),
        ("Old key", "expires_at = '2026-01-01T00:00:00+00:00'"),
    ] {
        let (id, token) = issue_token(
            &pool,
            &cat,
            &est,
            &login.account.id,
            label,
            &["catalog.read"],
        )
        .await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE connect_credentials SET {change} WHERE id = ?"
        )))
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
        for _ in 0..5 {
            let refused = api_get(&app, "/api/v1/catalog", Some(&token)).await;
            assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        }
        // A wrong secret with the same prefix proves nothing about who calls.
        let wrong = format!("{}{}", &token[..token.len() - 64], "0".repeat(64));
        let refused = api_get(&app, "/api/v1/catalog", Some(&wrong)).await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    logs.flush(&pool).await.unwrap();

    // One row a minute for each credential, however often it is used.
    let rows: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT c.label, l.status_code, l.reason_code FROM connect_request_logs l
         INNER JOIN connect_credentials c ON c.id = l.credential_id ORDER BY c.label",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let row = |label: &str| (label.to_owned(), 401, "connect.error.unauthorized".into());
    assert_eq!(rows, [row("Leaked key"), row("Old key")]);
    let page = body_text(get(&app, &login, CREDENTIALS).await).await;
    assert!(page.contains("Leaked key · ") && page.contains("Old key · "));
}

#[tokio::test]
async fn cleanup_removes_every_expired_row_and_keeps_recent_ones() {
    let (_dir, pool, _app, _cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (_login, est) = owner(&pool, "conn-prune").await;
    let now = Utc::now();
    for (rows, age_days) in [(9500, 31), (3, 29)] {
        sqlx::query(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
             INSERT INTO connect_request_logs (
                 id, establishment_id, method, route_template, status_code, latency_ms,
                 request_id, created_at_ms, created_at
             ) SELECT ? || '-' || i, ?, 'GET', '/api/v1/catalog', 200, 1, 'r', ?, ? FROM n",
        )
        .bind(rows)
        .bind(age_days.to_string())
        .bind(&est)
        .bind((now - Duration::days(age_days)).timestamp_millis())
        .bind(now.to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    }
    clean_up(&pool, now).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connect_request_logs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 3);
}
