//! The active unit is server-side session state, and pages of another unit cannot submit.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::infrastructure::database::init_pool;

use super::support::*;
use super::{active_id, add_unit, body_text, count, switch};

#[tokio::test]
async fn switching_requires_csrf_and_membership() {
    let h = harness(true).await;
    let (mut login, first) = owner(&h.pool, "sw-one").await;
    let (_other, foreign) = owner(&h.pool, "sw-foreign").await;
    let second = add_unit(&h, &mut login, "sw-two").await;

    let forged = format!("_csrf=invalid&establishment_id={first}");
    let refused = post_form(&h.app, &login, "/dashboard/units/switch", forged).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        switch(&h, &mut login, &foreign).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(active_id(&h.pool, &mut login).await, second);

    assert_eq!(switch(&h, &mut login, &first).await, StatusCode::SEE_OTHER);
    let dashboard = body_text(get(&h.app, &login, "/dashboard").await).await;
    assert!(dashboard.contains("/c/sw-one"));
}

#[tokio::test]
async fn a_page_rendered_for_another_unit_cannot_submit() {
    let h = harness(true).await;
    let (mut login, first) = owner(&h.pool, "tab-one").await;
    get(&h.app, &login, "/dashboard").await;
    let stale = login.clone();
    let second = add_unit(&h, &mut login, "tab-two").await;

    // Tab 1 still shows the first unit.
    let form = format!("_csrf={}&name=Bebidas", stale.csrf_token);
    let refused = post_form(&h.app, &stale, "/dashboard/categories", form).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let stale = login.clone();
    assert_eq!(switch(&h, &mut login, &first).await, StatusCode::SEE_OTHER);
    let form = format!("_csrf={}&name=Bebidas", stale.csrf_token);
    let refused = post_form(&h.app, &stale, "/dashboard/categories", form).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    for est in [&first, &second] {
        assert_eq!(count(&h.pool, "categories", est).await, 0);
    }
    let form = format!("_csrf={}&name=Bebidas", login.csrf_token);
    let created = post_form(&h.app, &login, "/dashboard/categories", form).await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    assert_eq!(count(&h.pool, "categories", &first).await, 1);
}

/// `chosen` is whether the member picked the unit or simply landed on it after signing in.
#[tokio::test]
async fn losing_the_active_unit_never_runs_the_request_on_another_one() {
    for chosen in [true, false] {
        let h = harness(true).await;
        let (mut boss, first) = owner(&h.pool, "lost-one").await;
        let second = add_unit(&h, &mut boss, "lost-two").await;
        let mut mgr = manager(&h.pool, &first, "mgr-lost@example.test").await;
        sqlx::query(
            "INSERT INTO establishment_members
                (establishment_id, account_id, member_role, created_at)
             VALUES (?, ?, 'manager', datetime('now', '+1 minute'))",
        )
        .bind(&second)
        .bind(&mgr.account.id)
        .execute(&h.pool)
        .await
        .unwrap();
        let (lost, kept) = if chosen {
            assert_eq!(switch(&h, &mut mgr, &second).await, StatusCode::SEE_OTHER);
            (&second, &first)
        } else {
            get(&h.app, &mgr, "/dashboard").await;
            (&first, &second)
        };
        assert_eq!(&active_id(&h.pool, &mut mgr).await, lost);

        sqlx::query(
            "DELETE FROM establishment_members WHERE establishment_id = ? AND account_id = ?",
        )
        .bind(lost)
        .bind(&mgr.account.id)
        .execute(&h.pool)
        .await
        .unwrap();
        let form = format!("_csrf={}&name=Bebidas", mgr.csrf_token);
        let moved = post_form(&h.app, &mgr, "/dashboard/categories", form.clone()).await;
        assert_eq!(moved.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&moved), "/dashboard/units");
        // The old page stays unusable after the session moved on to the remaining unit.
        let page = get(&h.app, &mgr, "/dashboard/units").await;
        assert_eq!(page.status(), StatusCode::OK);
        let refused = post_form(&h.app, &mgr, "/dashboard/categories", form).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(count(&h.pool, "categories", kept).await, 0);
        assert_eq!(&active_id(&h.pool, &mut mgr).await, kept);
    }
}

#[tokio::test]
async fn mcp_consent_names_the_active_unit_that_will_be_granted() {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, false);
    cfg.mcp_enabled = true;
    let pool = init_pool(&cfg).await.unwrap();
    let app = build_router(AppState::new(cfg, pool.clone()));
    let (login, _first) = owner(&pool, "mcp-unit").await;
    post_form(
        &app,
        &login,
        "/dashboard/units",
        format!(
            "_csrf={}&name=Filial+Ativa&slug=filial-ativa",
            login.csrf_token
        ),
    )
    .await;

    let authorize = reqwest::Url::parse_with_params(
        "https://menu.example.test/mcp/oauth/authorize",
        [
            (
                "client_id",
                "https://claude.ai/oauth/mcp-oauth-client-metadata",
            ),
            ("redirect_uri", "https://claude.ai/api/mcp/auth_callback"),
            ("response_type", "code"),
            ("state", "opaque-state"),
            ("code_challenge", &"A".repeat(43)),
            ("code_challenge_method", "S256"),
            ("resource", "https://menu.example.test/mcp"),
            ("scope", "menu.read menu.write"),
        ],
    )
    .unwrap();
    let path = format!("{}?{}", authorize.path(), authorize.query().unwrap());
    let started = app
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(started.status(), StatusCode::SEE_OTHER);
    let browser = started.headers()[header::SET_COOKIE].to_str().unwrap();
    let cookies = format!(
        "{}; qr_session={}",
        browser.split(';').next().unwrap(),
        login.raw_session_token
    );
    let consent = app
        .clone()
        .oneshot(
            Request::get(location(&started))
                .header(header::COOKIE, cookies)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(consent.status(), StatusCode::OK);
    assert!(body_text(consent).await.contains("Filial Ativa"));
}
