//! Creation forms sent twice, repeated revocation and the last day of a credential.

use axum::http::{Response, StatusCode, header};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use qrcardapio::application::connect::credentials::{IssueCredentialInput, issue_credential};
use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::error::AppError;

use crate::fixtures::*;
use crate::setup;
use crate::support::{get, owner, post_form};

fn flash<T>(res: &Response<T>) -> String {
    res.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect()
}

#[tokio::test]
async fn a_credential_form_sent_twice_creates_one_key() {
    let (_dir, pool, app, _cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-twice").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let page = body_text(get(&app, &login, CREDENTIALS).await).await;
    let marker = "name=\"form_id\" value=\"";
    let start = page.find(marker).expect("the form carries its id") + marker.len();
    let form = format!(
        "_csrf={}&form_id={}&label=ERP&scopes=catalog.read",
        login.csrf_token,
        &page[start..start + 36]
    );

    let first = post_form(&app, &login, CREDENTIALS, form.clone()).await;
    assert_eq!(first.status(), StatusCode::CREATED);
    let second = post_form(&app, &login, CREDENTIALS, form).await;
    assert_eq!(second.status(), StatusCode::SEE_OTHER);
    assert!(flash(&second).contains("connect.error.credential_already_issued"));
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM connect_credentials")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);

    // Revoking twice is one revocation, and keeps its first date and author.
    let revoke = format!("{CREDENTIALS}/{}/revoke", ids[0]);
    let mut stored = Vec::new();
    for _ in 0..2 {
        let form = format!("_csrf={}", login.csrf_token);
        let res = post_form(&app, &login, &revoke, form).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        let row: (String, String) =
            sqlx::query_as("SELECT revoked_at, revoked_by FROM connect_credentials")
                .fetch_one(&pool)
                .await
                .unwrap();
        stored.push(row);
    }
    assert_eq!(stored[0], stored[1]);
}

#[tokio::test]
async fn a_credential_works_until_its_last_day_ends_in_brasilia() {
    let (_dir, pool, _app, cat, _logs) = setup(Lifecycle::InternalPreview, true).await;
    let (login, est) = owner(&pool, "conn-day").await;
    grant_connect(&pool, &est, &login.account.id, 30).await;
    let scopes = ["catalog.read".to_owned()];
    // 21:30 in Brasília, already the next day in UTC.
    let now = Utc::now()
        .date_naive()
        .and_hms_opt(0, 30, 0)
        .unwrap()
        .and_utc();
    let today = now.date_naive().pred_opt().unwrap();
    let issue = async |day: String| {
        issue_credential(
            &pool,
            &cat,
            ENFORCED,
            &est,
            &login.account.id,
            MemberRole::Owner,
            IssueCredentialInput {
                form_id: Some(Uuid::now_v7()),
                label: "ERP",
                scopes: &scopes,
                expires_on: Some(&day),
            },
            now,
        )
        .await
    };

    issue(today.to_string()).await.unwrap();
    let stored: String = sqlx::query_scalar("SELECT expires_at FROM connect_credentials")
        .fetch_one(&pool)
        .await
        .unwrap();
    let end: DateTime<Utc> = stored.parse().unwrap();
    assert_eq!(
        end.to_rfc3339(),
        format!("{}T02:59:59+00:00", now.date_naive())
    );
    let yesterday = today.pred_opt().unwrap().to_string();
    for refused in [yesterday, "+262142-12-31".to_owned()] {
        assert!(matches!(
            issue(refused).await.err(),
            Some(AppError::Validation("connect.error.invalid_expiry"))
        ));
    }
}
