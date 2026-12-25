//! Credential life cycle in the dashboard, and who may issue, use and revoke credentials.

use axum::http::{StatusCode, header};
use serde_json::Value;

use qrcardapio::domain::commercial::Lifecycle;

use crate::fixtures::*;
use crate::setup;
use crate::support::{get, manager, owner, post_form};

#[tokio::test]
async fn credentials_dashboard_issue_hash_revoke_and_member_removal() {
    let (_dir, pool, app, _cat, logs) = setup(Lifecycle::InternalPreview, true).await;
    let (owner_a, est_a) = owner(&pool, "conn-cred").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;

    // Missing CSRF fails.
    let bad_csrf = post_form(
        &app,
        &owner_a,
        "/dashboard/integrations/credentials",
        "_csrf=wrong&label=ERP&scopes=catalog.read".into(),
    )
    .await;
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);

    let issued = post_form(
        &app,
        &owner_a,
        "/dashboard/integrations/credentials",
        format!(
            "_csrf={}&label=ERP+Sync&scopes=catalog.read&scopes=orders.read",
            owner_a.csrf_token
        ),
    )
    .await;
    assert_eq!(issued.status(), StatusCode::CREATED);
    assert_eq!(issued.headers()[header::CACHE_CONTROL], "no-store");
    let html = body_text(issued).await;
    let marker = "class=\"connect-secret-value\">";
    let start = html.find(marker).expect("one-time secret banner present") + marker.len();
    let tok = html[start..start + 85].to_owned();
    assert!(tok.starts_with("qrc_"));

    // Plaintext must NOT be stored anywhere in connect_credentials.
    let stored_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connect_credentials WHERE secret_hash = ? OR prefix = ?",
    )
    .bind(&tok)
    .bind(&tok)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_count, 0);

    // Valid call succeeds and logs request once flushed.
    let ok = api_get(&app, "/api/v1/establishment", Some(&tok)).await;
    assert_eq!(ok.status(), StatusCode::OK);
    assert!(logs.flush(&pool).await.unwrap() >= 1);
    let log_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connect_request_logs WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(log_count, 1);

    let cred_id: String =
        sqlx::query_scalar("SELECT id FROM connect_credentials WHERE establishment_id = ?")
            .bind(&est_a)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Revoke works even after expiry (CN-14) and invalidates next request immediately (CN-05).
    end_grants(&pool, &est_a, -1).await;
    let expired_call = api_get(&app, "/api/v1/establishment", Some(&tok)).await;
    assert_eq!(expired_call.status(), StatusCode::FORBIDDEN);
    let expired_json: Value = serde_json::from_str(&body_text(expired_call).await).unwrap();
    assert_eq!(expired_json["code"], "error.subscription_required");

    let revoke = post_form(
        &app,
        &owner_a,
        &format!("/dashboard/integrations/credentials/{cred_id}/revoke"),
        format!("_csrf={}", owner_a.csrf_token),
    )
    .await;
    assert_eq!(revoke.status(), StatusCode::SEE_OTHER);

    let after_revoke = api_get(&app, "/api/v1/establishment", Some(&tok)).await;
    assert_eq!(after_revoke.status(), StatusCode::UNAUTHORIZED);

    // Removing the creating member auto-revokes credentials created by them.
    let (owner_b, est_b) = owner(&pool, "conn-rem").await;
    grant_connect(&pool, &est_b, &owner_b.account.id, 30).await;
    let (_cid, tok_b) = issue_token(
        &pool,
        &connect_catalog(Lifecycle::InternalPreview),
        &est_b,
        &owner_b.account.id,
        "WillRevoke",
        &["catalog.read"],
    )
    .await;
    assert_eq!(
        api_get(&app, "/api/v1/establishment", Some(&tok_b))
            .await
            .status(),
        StatusCode::OK
    );
    sqlx::query("DELETE FROM establishment_members WHERE establishment_id = ? AND account_id = ?")
        .bind(&est_b)
        .bind(&owner_b.account.id)
        .execute(&pool)
        .await
        .unwrap();
    let revoked_at: Option<String> =
        sqlx::query_scalar("SELECT revoked_at FROM connect_credentials WHERE establishment_id = ?")
            .bind(&est_b)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(revoked_at.is_some());
    assert_eq!(
        api_get(&app, "/api/v1/establishment", Some(&tok_b))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn roles_suspension_and_rate_limits() {
    let (_dir, pool, app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (owner_a, est_a) = owner(&pool, "conn-rl").await;
    let mgr_a = manager(&pool, &est_a, "mgr-conn@example.test").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;

    // Manager can read page (connect.integrations.view) but cannot mutate (CN-12).
    assert_eq!(
        get(&app, &mgr_a, "/dashboard/integrations/credentials")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        post_form(
            &app,
            &mgr_a,
            "/dashboard/integrations/credentials",
            format!("_csrf={}&label=Mgr&scopes=catalog.read", mgr_a.csrf_token)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_form(
            &app,
            &mgr_a,
            "/dashboard/integrations/webhooks",
            format!(
                "_csrf={}&label=Hook&url=https://hooks.example.test/ev&event_types=OrderCreated",
                mgr_a.csrf_token
            )
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    let (cid_1, tok_1) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "C1",
        &["catalog.read"],
    )
    .await;
    let (_cid_2, tok_2) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "C2",
        &["catalog.read"],
    )
    .await;

    // Burst above credential limit -> 429 with Retry-After; other credential unaffected (CN-10).
    let limited = call_until_limited(&app, "/api/v1/establishment", &tok_1, StatusCode::OK).await;
    assert!(limited.headers().get(header::RETRY_AFTER).is_some());
    assert_eq!(
        api_get(&app, "/api/v1/establishment", Some(&tok_2))
            .await
            .status(),
        StatusCode::OK
    );

    // Suspended establishment refuses API & issue, allows owner revocation (CN-13).
    set_status(&pool, &est_a, &owner_a.account.id, "suspended_admin").await;
    let susp_api = api_get(&app, "/api/v1/establishment", Some(&tok_2)).await;
    assert_eq!(susp_api.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        serde_json::from_str::<Value>(&body_text(susp_api).await).unwrap()["code"],
        "error.establishment_suspended"
    );
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            "/dashboard/integrations/credentials",
            format!(
                "_csrf={}&label=Blocked&scopes=catalog.read",
                owner_a.csrf_token
            )
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/credentials/{cid_1}/revoke"),
            format!("_csrf={}", owner_a.csrf_token)
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
}
