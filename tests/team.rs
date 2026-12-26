//! Stage 1 (team page and invitations by link, ADR-022) integration tests.

#[path = "commercial/support.rs"]
mod support;

#[path = "team/auth_and_integrations.rs"]
mod auth_and_integrations;
#[path = "team/gate_fixture.rs"]
mod gate_fixture;
#[path = "team/invitations.rs"]
mod invitations;
#[path = "team/permissions.rs"]
mod permissions;
#[path = "team/role_gates.rs"]
mod role_gates;
#[path = "team/route_matrix.rs"]
mod route_matrix;
#[path = "team/second_pass.rs"]
mod second_pass;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::security::PasswordService;

pub(crate) fn preview_catalog() -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if matches!(m.code.as_str(), "tables" | "kitchen" | "fleet" | "pos") {
            m.lifecycle = Lifecycle::InternalPreview;
        }
    }
    cat
}

pub(crate) async fn setup(billing: bool) -> (TempDir, SqlitePool, Router) {
    let dir = TempDir::new().unwrap();
    let cfg = support::config(&dir, billing);
    let pool = init_pool(&cfg).await.unwrap();
    let app =
        build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(preview_catalog()));
    (dir, pool, app)
}

pub(crate) async fn standalone_user(pool: &SqlitePool, email: &str) -> AuthSuccess {
    register_owner(
        pool,
        &PasswordService::new(),
        email,
        "TestPassword123",
        "TestPassword123",
        Locale::PtBr,
    )
    .await
    .unwrap()
}

pub(crate) async fn grant_module(pool: &SqlitePool, est_id: &str, grantor_id: &str, code: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'team test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(code)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

pub(crate) async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

pub(crate) fn extract_invite_token(html: &str) -> String {
    let marker = "/invite/";
    let start = html
        .find(marker)
        .unwrap_or_else(|| panic!("missing invite link in HTML"))
        + marker.len();
    html[start..start + 43].to_owned()
}

pub(crate) async fn post_invite(
    app: &Router,
    login: &AuthSuccess,
    role: &str,
    label: &str,
    courier_id: &str,
) -> axum::response::Response {
    support::post_form(
        app,
        login,
        "/dashboard/team/invitations",
        format!(
            "_csrf={}&role={role}&label={label}&courier_id={courier_id}",
            login.csrf_token
        ),
    )
    .await
}

pub(crate) async fn get_public(app: &Router, path: &str) -> axum::response::Response {
    app.clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

pub(crate) async fn get_with_cookie(
    app: &Router,
    path: &str,
    cookie: &str,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::get(path)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

pub(crate) fn assert_no_store_no_referrer_noindex(resp: &axum::response::Response) {
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(resp.headers()[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(resp.headers()["x-robots-tag"], "noindex, nofollow");
}

pub(crate) fn member_row_count(owner_rows: i64, staff_rows: i64) -> i64 {
    owner_rows + staff_rows
}

pub(crate) async fn count_membership_rows(pool: &SqlitePool, est_id: &str, acc_id: &str) -> i64 {
    let a: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_members WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(est_id)
    .bind(acc_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let b: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_member_roles WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(est_id)
    .bind(acc_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        member_row_count(a, b) <= 1,
        "account {acc_id} has {a} establishment_members and {b} establishment_member_roles rows"
    );
    member_row_count(a, b)
}

pub(crate) fn cookie_of(sess: &AuthSuccess) -> String {
    format!("qr_session={}", sess.raw_session_token)
}

pub(crate) fn csrf_from_html(html: &str) -> String {
    let needle = "name=\"_csrf\" value=\"";
    let start = html.find(needle).expect("missing _csrf") + needle.len();
    let end = html[start..].find('"').unwrap();
    html[start..start + end].to_owned()
}

pub(crate) fn assert_not_found_or_method_not_allowed(status: StatusCode) {
    assert!(
        matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ),
        "unexpected status {status}"
    );
}
