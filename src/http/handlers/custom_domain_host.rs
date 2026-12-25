//! Host-based routing for custom domains: in-memory map and disk only (ADR-018).

use axum::extract::{Path, Request, State};
use axum::http::header::HOST;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};

use crate::app::AppState;
use crate::domain::custom_domain::parse_host_header;
use crate::http::handlers::public::{serve_published_file_from_disk, serve_published_menu};
use crate::http::middleware::locale::RequestLocale;
use crate::i18n::Locale;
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
        return serve_custom_index(state, slug, locale, req).await;
    }

    if path == expected_prefix || path == format!("{expected_prefix}/") {
        return serve_custom_index(state, slug, locale, req).await;
    }
    if let Some(rel) = path.strip_prefix(&format!("{expected_prefix}/")) {
        if rel == "index.html" {
            return serve_custom_index(state, slug, locale, req).await;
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

/// The same path as `/c/{slug}`: static snapshot, and one more view in memory for a reader.
async fn serve_custom_index(
    state: AppState,
    slug: String,
    locale: Locale,
    req: Request,
) -> Response {
    let (parts, _) = req.into_parts();
    serve_published_menu(
        State(state),
        parts.method,
        RequestLocale(locale),
        Path(slug),
        parts.headers,
    )
    .await
}
