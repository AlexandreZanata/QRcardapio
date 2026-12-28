//! Ends an active POS operator PIN switch when the browser navigates to another panel page.
//!
//! Leaves public routes, POS routes, stylesheets/assets, background polls, prefetches, and
//! automatic reloads of `/dashboard/fleet` untouched.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::Response;
use axum_extra::extract::CookieJar;

use crate::app::AppState;
use crate::http::middleware::auth::SESSION_COOKIE_NAME;
use crate::infrastructure::database::queries::pos_active_operators;
use crate::infrastructure::security::sha256_hex;

pub async fn pos_leave_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if should_end_switch(req.method(), req.uri().path(), req.headers())
        && let Some(raw_token) = CookieJar::from_headers(req.headers())
            .get(SESSION_COOKIE_NAME)
            .map(|c| c.value().to_owned())
    {
        let token_hash = sha256_hex(&raw_token);
        match pos_active_operators::exists_for_token_hash(&state.pool, &token_hash).await {
            Ok(true) => {
                if let Err(err) =
                    pos_active_operators::delete_for_token_hash(&state.pool, &token_hash).await
                {
                    tracing::warn!("failed to clear active POS operator on navigation: {err}");
                }
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!("failed to check active POS operator on navigation: {err}");
            }
        }
    }
    next.run(req).await
}

fn should_end_switch(method: &Method, path: &str, headers: &HeaderMap) -> bool {
    if method != Method::GET {
        return false;
    }
    let is_panel = path == "/dashboard"
        || path.starts_with("/dashboard/")
        || path == "/account"
        || path.starts_with("/account/")
        || path == "/onboarding"
        || path.starts_with("/onboarding/")
        || path == "/admin"
        || path.starts_with("/admin/");
    if !is_panel
        || path == "/dashboard/pos"
        || path.starts_with("/dashboard/pos/")
        || path == "/dashboard/theme.css"
    {
        return false;
    }
    if headers
        .get("sec-purpose")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("prefetch"))
    {
        return false;
    }
    let fetch_mode = headers.get("sec-fetch-mode").and_then(|v| v.to_str().ok());
    let is_navigation = match fetch_mode {
        Some(mode) => mode == "navigate",
        None => headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|accept| accept.contains("text/html")),
    };
    if !is_navigation {
        return false;
    }
    // `fleet-board-trips.js` reloads `/dashboard/fleet` automatically without a user click.
    if path == "/dashboard/fleet"
        && fetch_mode.is_some()
        && headers.get("sec-fetch-user").and_then(|v| v.to_str().ok()) != Some("?1")
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.insert(
                header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                header::HeaderValue::from_str(v).unwrap(),
            );
        }
        map
    }

    #[test]
    fn matches_only_real_panel_navigations_outside_pos() {
        let nav = headers(&[("sec-fetch-mode", "navigate"), ("sec-fetch-user", "?1")]);
        let auto_nav = headers(&[("sec-fetch-mode", "navigate")]);
        let html = headers(&[("accept", "text/html,application/xhtml+xml")]);

        assert!(should_end_switch(&Method::GET, "/dashboard", &nav));
        assert!(should_end_switch(&Method::GET, "/dashboard/menu", &html));
        assert!(should_end_switch(&Method::GET, "/onboarding", &nav));
        assert!(should_end_switch(&Method::GET, "/admin", &nav));
        assert!(should_end_switch(&Method::GET, "/account", &nav));
        assert!(should_end_switch(&Method::GET, "/dashboard/fleet", &nav));
        assert!(should_end_switch(&Method::GET, "/dashboard/fleet", &html));

        assert!(!should_end_switch(
            &Method::GET,
            "/dashboard/fleet",
            &auto_nav
        ));
        assert!(!should_end_switch(&Method::GET, "/dashboard/pos", &nav));
        assert!(!should_end_switch(
            &Method::GET,
            "/dashboard/pos/stock",
            &nav
        ));
        assert!(should_end_switch(&Method::GET, "/dashboard/pos2", &nav));
        assert!(!should_end_switch(
            &Method::GET,
            "/dashboard/theme.css",
            &html
        ));
        assert!(!should_end_switch(&Method::GET, "/c/my-menu", &nav));
        assert!(!should_end_switch(&Method::POST, "/dashboard", &nav));
        assert!(!should_end_switch(
            &Method::GET,
            "/dashboard/delivery/orders",
            &headers(&[("sec-fetch-mode", "cors"), ("accept", "application/json")])
        ));
        assert!(!should_end_switch(
            &Method::GET,
            "/dashboard/menu",
            &headers(&[("sec-fetch-mode", "navigate"), ("sec-purpose", "prefetch")])
        ));
    }
}
