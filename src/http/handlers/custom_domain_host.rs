//! Host-based routing for custom domains: in-memory map and disk only (ADR-018).

use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, HOST};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};

use crate::app::AppState;
use crate::domain::custom_domain::parse_host_header;
use crate::domain::establishment::Slug;
use crate::http::handlers::public::serve_published_file_from_disk;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::check_etag_not_modified;
use crate::http::responses::public_html::HtmlKind;
use crate::infrastructure::storage::resolve_safe_subpath;
use crate::rendering::error_page::error_page;

/// Set by the proxy on its on-demand TLS site only (see the runbook).
const CUSTOM_SITE_HEADER: &str = "x-qr-custom-site";

/// Serves verified custom-domain requests strictly from the in-memory host map and disk (zero SQLite).
/// Platform routes (`/login`, `/dashboard`, `/admin`, `/mcp`, `/webhooks`, `/internal`) and other
/// tenants' slugs are always denied with `404` on custom domains.
pub async fn custom_domain_host_middleware(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    req: Request,
    next: Next,
) -> Response {
    let route = request_host(&req)
        .filter(|host| !is_platform_host(&state, host))
        .and_then(|host| state.custom_domains.route(&host).map(|route| (host, route)));
    let Some((host, route)) = route else {
        // The proxy's catch-all site marks its requests: a name that is not (or no longer)
        // verified must never show platform pages.
        if req.headers().contains_key(CUSTOM_SITE_HEADER) {
            return error_page(locale, StatusCode::NOT_FOUND, None);
        }
        return next.run(req).await;
    };
    let slug = route.slug;

    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return error_page(locale, StatusCode::NOT_FOUND, None);
    }

    let path = req.uri().path();
    let expected_prefix = format!("/c/{slug}");
    if !route.active {
        // Expired, suspended or unpublished: point to the permanent address, expose nothing else.
        let is_menu = path == "/"
            || path == expected_prefix
            || path.strip_prefix(&expected_prefix) == Some("/");
        return if is_menu {
            Redirect::temporary(&state.config.public_menu_url(&slug)).into_response()
        } else {
            error_page(locale, StatusCode::NOT_FOUND, None)
        };
    }
    if !route.served {
        state.custom_domains.note_served(&host);
    }
    if path.starts_with("/static/") || matches!(path, "/favicon.ico" | "/apple-touch-icon.png") {
        return next.run(req).await;
    }
    if path == "/" || path == "/index.html" {
        return serve_custom_index(&state, &slug, locale, req.headers()).await;
    }

    if path == expected_prefix || path == format!("{expected_prefix}/") {
        return serve_custom_index(&state, &slug, locale, req.headers()).await;
    }
    if let Some(rel) = path.strip_prefix(&format!("{expected_prefix}/")) {
        if rel == "index.html" {
            return serve_custom_index(&state, &slug, locale, req.headers()).await;
        }
        return serve_published_file_from_disk(
            &state.config.published_dir(),
            &slug,
            rel,
            locale,
            req.headers(),
        )
        .await;
    }

    let rel = path.trim_start_matches('/');
    if (rel.starts_with("theme-") && rel.ends_with(".css") && !rel.contains('/'))
        || rel.starts_with("media/")
        || rel.starts_with("p/")
    {
        return serve_published_file_from_disk(
            &state.config.published_dir(),
            &slug,
            rel,
            locale,
            req.headers(),
        )
        .await;
    }

    error_page(locale, StatusCode::NOT_FOUND, None)
}

fn request_host(req: &Request) -> Option<String> {
    req.headers()
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| req.uri().host())
        .and_then(parse_host_header)
}

fn is_platform_host(state: &AppState, host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1")
        || reqwest::Url::parse(&state.config.public_base_url)
            .ok()
            .and_then(|url| url.host_str().and_then(parse_host_header))
            .as_deref()
            == Some(host)
}

async fn serve_custom_index(
    state: &AppState,
    slug: &str,
    locale: crate::i18n::Locale,
    headers: &HeaderMap,
) -> Response {
    let Ok(valid) = Slug::validate_existing(slug) else {
        return error_page(locale, StatusCode::NOT_FOUND, None);
    };
    let Ok(est_dir) = resolve_safe_subpath(&state.config.published_dir(), valid.as_str()) else {
        return error_page(locale, StatusCode::NOT_FOUND, None);
    };
    let Ok(index_path) = resolve_safe_subpath(&est_dir, "index.html") else {
        return error_page(locale, StatusCode::NOT_FOUND, None);
    };
    let Ok(page) = state.public_html.read(index_path, HtmlKind::Menu).await else {
        return error_page(
            locale,
            StatusCode::NOT_FOUND,
            Some("public_menu.not_found_body"),
        );
    };
    check_etag_not_modified(headers, &page.etag).unwrap_or_else(|| {
        let mut res = (StatusCode::OK, page.body.clone()).into_response();
        let res_headers = res.headers_mut();
        res_headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        res_headers.insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=60, stale-while-revalidate=300"),
        );
        if let Ok(hv) = HeaderValue::from_str(&page.etag) {
            res_headers.insert(ETAG, hv);
        }
        res
    })
}
