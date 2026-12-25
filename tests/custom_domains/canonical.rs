//! The canonical URL of a live menu follows the domain that really serves it.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use serde_json::json;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::publishing::republish_all_with_domains;
use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::infrastructure::security::sha256_hex;

use super::support::*;
use super::{Domains, body_text};

const HOST: &str = "menu.canonical.example";
const CUSTOM: &str = "<link rel=\"canonical\" href=\"https://menu.canonical.example/\">";

fn platform(slug: &str) -> String {
    format!("<link rel=\"canonical\" href=\"https://menu.example.test/c/{slug}\">")
}

#[tokio::test]
async fn publishing_fails_loudly_when_the_canonical_lookup_fails() {
    let h = harness(false).await;
    let (login, est) = owner(&h.pool, "dom-err").await;
    sqlx::query("DROP TABLE custom_domains")
        .execute(&h.pool)
        .await
        .unwrap();
    let form = format!("_csrf={}", login.csrf_token);
    let res = post_form(&h.app, &login, "/dashboard/publish", form).await;
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let version: i64 =
        sqlx::query_scalar("SELECT published_version FROM establishments WHERE id = ?")
            .bind(&est)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(version, 0);
}

/// Verification happens on the owner's old server, before DNS points here.
#[tokio::test]
async fn canonical_moves_only_after_the_domain_reaches_the_platform_and_moves_back_on_removal() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("dom-move").await;
    let id = d.verified(&login, &est, HOST).await;
    d.publish(&est).await;
    qrcardapio::jobs::run_once(&d.state).await;
    assert!(d.live_html("dom-move").contains(&platform("dom-move")));

    // The first visit through the domain moves the canonical without any action of the owner.
    assert_eq!(d.visit(HOST, "/").await.status(), StatusCode::OK);
    qrcardapio::jobs::run_once(&d.state).await;
    assert!(d.live_html("dom-move").contains(CUSTOM));
    let version = || async {
        sqlx::query_scalar::<_, i64>("SELECT published_version FROM establishments WHERE id = ?")
            .bind(&est)
            .fetch_one(&d.pool)
            .await
            .unwrap()
    };
    let settled = version().await;
    qrcardapio::jobs::run_once(&d.state).await;
    assert_eq!(
        version().await,
        settled,
        "an unchanged origin must not republish"
    );

    assert_eq!(d.act(&login, &id, "remove").await, StatusCode::SEE_OTHER);
    qrcardapio::jobs::run_once(&d.state).await;
    assert!(d.live_html("dom-move").contains(&platform("dom-move")));
}

#[tokio::test]
async fn canonical_correction_never_publishes_a_pending_draft() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("dom-draft").await;
    d.verified(&login, &est, HOST).await;
    d.publish(&est).await;
    d.add_product(&est, "Rascunho Secreto").await;
    // Refresh the published flag, visit, then let the job run with the draft pending.
    qrcardapio::jobs::run_once(&d.state).await;
    assert_eq!(d.visit(HOST, "/").await.status(), StatusCode::OK);
    qrcardapio::jobs::run_once(&d.state).await;
    let html = d.live_html("dom-draft");
    assert!(!html.contains("Rascunho Secreto"));
    assert!(html.contains(&platform("dom-draft")));

    d.publish(&est).await;
    let html = d.live_html("dom-draft");
    assert!(html.contains("Rascunho Secreto") && html.contains(CUSTOM));
}

/// An entitled menu whose domain already serves traffic, published before that was known.
async fn served_but_not_republished(d: &Domains, slug: &str) -> (AuthSuccess, String) {
    let (login, est) = d.entitled_owner(slug).await;
    d.grant("menu", "module", &est, &login).await;
    d.publish(&est).await;
    d.verified(&login, &est, HOST).await;
    d.visit(HOST, "/").await;
    qrcardapio::jobs::refresh_custom_domains(&d.state).await;
    assert!(d.live_html(slug).contains(&platform(slug)));
    (login, est)
}

#[tokio::test]
async fn republish_all_keeps_the_custom_domain_canonical() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    served_but_not_republished(&d, "dom-repub").await;
    let count = republish_all_with_domains(
        &d.pool,
        &d.state.config,
        &d.state.publish_locks,
        &d.state.commercial_catalog,
        d.state.billing.enforcement(),
    )
    .await
    .unwrap();
    assert_eq!(count, 1);
    assert!(d.live_html("dom-repub").contains(CUSTOM));
}

#[tokio::test]
async fn dashboard_and_mcp_publications_use_the_custom_domain_canonical() {
    let d = Domains::with_mcp(Lifecycle::InternalPreview, true).await;
    let (login, est) = served_but_not_republished(&d, "dom-mcp").await;
    let access = "a".repeat(43);
    let expires = Utc::now().timestamp() + 3600;
    sqlx::query(
        "INSERT INTO mcp_grants (id, establishment_id, account_id, client_id, resource, scope,
            access_hash, refresh_hash, access_expires_at, refresh_expires_at, created_at)
         VALUES (?, ?, ?, 'https://claude.ai/oauth/mcp-oauth-client-metadata',
            'https://menu.example.test/mcp', 'menu.read menu.write', ?, 'unused', ?, ?,
            datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&login.account.id)
    .bind(sha256_hex(&access))
    .bind(expires)
    .bind(expires)
    .execute(&d.pool)
    .await
    .unwrap();
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "publish_menu", "arguments": {}}});
    let request = Request::post("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {access}"))
        .body(Body::from(call.to_string()))
        .unwrap();
    let response = d.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let answer = body_text(response).await;
    assert!(answer.contains("\"published\":true"), "{answer}");
    assert!(d.live_html("dom-mcp").contains(CUSTOM));

    let form = format!("_csrf={}", login.csrf_token);
    let published = post_form(&d.app, &login, "/dashboard/publish", form).await;
    assert_eq!(published.status(), StatusCode::SEE_OTHER);
    assert!(d.live_html("dom-mcp").contains(CUSTOM));
}
