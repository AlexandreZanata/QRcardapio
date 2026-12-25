//! What a custom host serves: its own menu from disk, and nothing of the platform.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;

use qrcardapio::domain::commercial::Lifecycle;

use super::support::*;
use super::{BASE_URL, Domains, body_text};

const HOST: &str = "menu.cantina.example";

#[tokio::test]
async fn active_host_serves_its_menu_without_sqlite_and_hides_the_platform() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("cantina-a").await;
    let (_other, other_est) = owner(&d.pool, "cantina-b").await;
    d.add_product(&est, "Lasanha da Casa").await;
    d.publish(&est).await;
    d.publish(&other_est).await;
    d.verified(&login, &est, HOST).await;
    assert_eq!(d.hosts.lookup(HOST).as_deref(), Some("cantina-a"));

    // With SQLite closed the host must still serve the snapshot under the strict CSP.
    d.pool.close().await;
    let menu = d.visit(HOST, "/").await;
    assert_eq!(menu.status(), StatusCode::OK);
    let csp = menu.headers()["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("script-src 'self'") && csp.contains("style-src 'self'"));
    let html = body_text(menu).await;
    assert!(html.contains("Lasanha da Casa"));

    // Every asset the page names must load, and the platform link must leave the custom host.
    for asset in [
        "/favicon.ico",
        "/apple-touch-icon.png",
        "/static/css/menu.css",
    ] {
        assert!(html.contains(asset), "{asset}");
        assert_eq!(
            d.visit(HOST, asset).await.status(),
            StatusCode::OK,
            "{asset}"
        );
    }
    let platform_link = format!("<a href=\"{BASE_URL}/\" data-i18n=\"public_menu.powered_by\"");
    assert!(html.contains(&platform_link));
    let product_path = html
        .split('"')
        .find(|part| part.starts_with("/c/cantina-a/p/"))
        .unwrap();
    let product = d.visit(HOST, product_path).await;
    assert_eq!(product.status(), StatusCode::OK);
    assert!(body_text(product).await.contains(&platform_link));

    for blocked in [
        "/login",
        "/dashboard",
        "/admin",
        "/mcp",
        "/webhooks/stripe",
        "/internal/tls/ask",
        "/c/cantina-b",
    ] {
        let status = d.visit(HOST, blocked).await.status();
        assert_eq!(status, StatusCode::NOT_FOUND, "{blocked}");
    }
}

#[tokio::test]
async fn inactive_custom_host_only_redirects_to_the_platform_menu() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("dom-off").await;
    d.verified(&login, &est, HOST).await;
    // Verified but never published: the host must not fall through to the platform.
    assert!(d.hosts.lookup(HOST).is_none());

    let home = d.visit(HOST, "/").await;
    assert_eq!(home.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(location(&home), format!("{BASE_URL}/c/dom-off"));
    for blocked in ["/login", "/dashboard", "/register"] {
        let status = d.visit(HOST, blocked).await.status();
        assert_eq!(status, StatusCode::NOT_FOUND, "{blocked}");
    }
}

/// A removed domain can keep its certificate for weeks, so the proxy still accepts its visitors.
#[tokio::test]
async fn unverified_name_from_the_catch_all_site_never_shows_platform_pages() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    for path in ["/", "/login", "/c/anything"] {
        let request = Request::get(path)
            .header(header::HOST, "menu.removed.example")
            .header("x-qr-custom-site", "1")
            .body(Body::empty())
            .unwrap();
        let response = d.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    // Requests of the platform site carry no mark and keep working on any internal name.
    let platform = d.visit("app.internal.example", "/login").await;
    assert_eq!(platform.status(), StatusCode::OK);
}

#[tokio::test]
async fn visits_through_a_custom_host_count_as_menu_views() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("cantina-a").await;
    d.publish(&est).await;
    d.verified(&login, &est, HOST).await;

    for (path, agent) in [
        ("/", "Mozilla/5.0 (iPhone)"),
        ("/c/cantina-a", "Mozilla/5.0 (iPhone)"),
        ("/", "Googlebot/2.1"),
        ("/static/css/menu.css", "Mozilla/5.0 (iPhone)"),
    ] {
        let request = Request::get(path)
            .header(header::HOST, HOST)
            .header(header::USER_AGENT, agent)
            .body(Body::empty())
            .unwrap();
        let status = d.app.clone().oneshot(request).await.unwrap().status();
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    d.state.menu_views.flush(&d.pool).await.unwrap();
    let views: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(views), 0) FROM analytics_menu_views WHERE establishment_id = ?",
    )
    .bind(&est)
    .fetch_one(&d.pool)
    .await
    .unwrap();
    assert_eq!(views, 2);
}
