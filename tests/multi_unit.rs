//! Phase 12 multi-unit management integration tests (ADR-019).

#[path = "multi_unit/copy.rs"]
mod copy;
#[path = "multi_unit/creation.rs"]
mod creation;
#[path = "commercial/support.rs"]
mod support;
#[path = "multi_unit/switching.rs"]
mod switching;

use axum::http::StatusCode;
use http_body_util::BodyExt;
use sqlx::SqlitePool;

use qrcardapio::application::auth::{AuthSuccess, authenticate_session};
use qrcardapio::application::units::{ActiveUnit, active_unit};
use support::*;

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// What a freshly loaded page would hold: switching units rotates the CSRF token.
async fn reload(pool: &SqlitePool, login: &mut AuthSuccess) -> String {
    let (session, _) = authenticate_session(pool, &login.raw_session_token)
        .await
        .unwrap()
        .unwrap();
    login.csrf_token = session.csrf_token;
    session.id
}

/// Id of the unit the session works on.
async fn active_id(pool: &SqlitePool, login: &mut AuthSuccess) -> String {
    let session_id = reload(pool, login).await;
    match active_unit(pool, &session_id, &login.account.id)
        .await
        .unwrap()
    {
        ActiveUnit::Member(est, _) => est.id,
        other => panic!("no active unit: {other:?}"),
    }
}

async fn switch(h: &Harness, login: &mut AuthSuccess, est: &str) -> StatusCode {
    let form = format!("_csrf={}&establishment_id={est}", login.csrf_token);
    let response = post_form(&h.app, login, "/dashboard/units/switch", form).await;
    reload(&h.pool, login).await;
    response.status()
}

/// Creates a unit, which also activates it, and returns its id.
async fn add_unit(h: &Harness, login: &mut AuthSuccess, slug: &str) -> String {
    let form = format!("_csrf={}&name=Filial+{slug}&slug={slug}", login.csrf_token);
    let created = post_form(&h.app, login, "/dashboard/units", form).await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    reload(&h.pool, login).await;
    sqlx::query_scalar("SELECT id FROM establishments WHERE slug = ?")
        .bind(slug)
        .fetch_one(&h.pool)
        .await
        .unwrap()
}

async fn count(pool: &SqlitePool, table: &str, est: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {table} WHERE establishment_id = ?");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(est)
        .fetch_one(pool)
        .await
        .unwrap()
}
