//! Fixtures shared by the QR Connect API and webhook suites.
#![allow(dead_code)]

use std::net::IpAddr;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use chrono::Utc;
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::SqlitePool;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::application::connect::credentials::{IssueCredentialInput, issue_credential};
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::infrastructure::connect::HostResolver;
use qrcardapio::infrastructure::connect::ssrf::ResolveFuture;

use crate::support::ENV;

pub const ENFORCED: Enforcement = Enforcement::Enforced { environment: ENV };
pub const CREDENTIALS: &str = "/dashboard/integrations/credentials";
pub const WEBHOOKS: &str = "/dashboard/integrations/webhooks";

/// Answers every DNS lookup with one address.
pub struct FixedResolver(pub IpAddr);

impl FixedResolver {
    pub fn public() -> Self {
        Self("93.184.216.34".parse().unwrap())
    }
}

impl HostResolver for FixedResolver {
    fn resolve<'a>(&'a self, _host: &'a str, _port: u16) -> ResolveFuture<'a> {
        let addr = self.0;
        Box::pin(async move { Ok(vec![addr]) })
    }
}

pub fn connect_catalog(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for module in &mut cat.modules {
        if module.code == "connect" {
            module.lifecycle = lifecycle;
        }
    }
    cat
}

/// Grants an internal preview of Connect that ends `days` from today.
pub async fn grant_connect(pool: &SqlitePool, est_id: &str, grantor_id: &str, days: i64) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'connect', 'internal_preview',
                   date('now', '-30 day'), date('now', ?), 'connect test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(format!("{days:+} day"))
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

/// Moves the end of every grant of the establishment to `days` from today.
pub async fn end_grants(pool: &SqlitePool, est_id: &str, days: i64) {
    sqlx::query(
        "UPDATE entitlement_grants SET ends_on = date('now', ?) WHERE establishment_id = ?",
    )
    .bind(format!("{days:+} day"))
    .bind(est_id)
    .execute(pool)
    .await
    .unwrap();
}

pub async fn set_status(pool: &SqlitePool, est_id: &str, actor_id: &str, status: &str) {
    sqlx::query(
        "INSERT INTO establishment_operational_states
            (establishment_id, status, reason, changed_by_account_id, changed_at)
         VALUES (?, ?, 'test', ?, datetime('now'))
         ON CONFLICT(establishment_id) DO UPDATE SET status = excluded.status",
    )
    .bind(est_id)
    .bind(status)
    .bind(actor_id)
    .execute(pool)
    .await
    .unwrap();
}

pub async fn body_text(res: Response) -> String {
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

pub async fn body_json(res: Response) -> Value {
    serde_json::from_str(&body_text(res).await).unwrap()
}

pub async fn api_get(app: &Router, path: &str, bearer: Option<&str>) -> Response {
    api_get_from(app, path, bearer, "198.51.100.10").await
}

/// Calls the API as a client behind the proxy. The address counts only with `trust_proxy`.
pub async fn api_get_from(app: &Router, path: &str, bearer: Option<&str>, ip: &str) -> Response {
    let mut req = Request::get(path).header("x-forwarded-for", ip);
    if let Some(token) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    app.clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

/// Spends the 60 calls of a credential, each answered `expected`, and returns the refusal. The
/// limit regains one call per second, so a slow machine needs a few more calls.
pub async fn call_until_limited(
    app: &Router,
    path: &str,
    token: &str,
    expected: StatusCode,
) -> Response {
    for call in 0..120 {
        let res = api_get(app, path, Some(token)).await;
        if call >= 60 && res.status() == StatusCode::TOO_MANY_REQUESTS {
            return res;
        }
        assert_eq!(res.status(), expected, "call {call}");
    }
    panic!("the credential limit was never reached");
}

/// Issues a credential as the owner. Returns its id and plaintext secret.
pub async fn issue_token(
    pool: &SqlitePool,
    cat: &CommercialCatalog,
    est_id: &str,
    owner_id: &str,
    label: &str,
    scopes: &[&str],
) -> (String, String) {
    let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
    let issued = issue_credential(
        pool,
        cat,
        ENFORCED,
        est_id,
        owner_id,
        MemberRole::Owner,
        IssueCredentialInput {
            form_id: None,
            label,
            scopes: &scopes,
            expires_on: None,
        },
        Utc::now(),
    )
    .await
    .unwrap();
    (issued.id, issued.plaintext_secret)
}
