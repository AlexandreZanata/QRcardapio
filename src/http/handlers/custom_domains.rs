//! Dashboard and internal TLS `ask` handlers for custom domains (ADR-018).

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::custom_domains as service;
use crate::application::entitlements::authorize_with_catalog;
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::custom_domain::{
    WELL_KNOWN_VERIFICATION_PATH, is_loopback_or_private_ip, parse_host_header,
    verification_txt_name, verification_txt_value,
};
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::middleware::security_headers::no_store;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::rendering::custom_domains::{CustomDomainView, DomainsTemplate};
use crate::rendering::{PageMeta, render_html};

pub fn router() -> Router<AppState> {
    let dashboard = Router::new()
        .route("/dashboard/domains", get(domains_page).post(add_submit))
        .route("/dashboard/domains/{id}/verify", post(verify_submit))
        .route("/dashboard/domains/{id}/remove", post(remove_submit))
        .layer(axum::middleware::from_fn(no_store));

    let internal = Router::new()
        .route("/internal/tls/ask", get(tls_ask))
        .layer(axum::middleware::from_fn(no_store));

    Router::new().merge(dashboard).merge(internal)
}

#[derive(Deserialize)]
pub struct AddDomainForm {
    _csrf: String,
    hostname: String,
}

#[derive(Deserialize)]
pub struct CsrfOnlyForm {
    _csrf: String,
}

#[derive(Deserialize)]
pub struct AskQuery {
    #[serde(default)]
    domain: String,
}

async fn ensure_domain_access(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::ConfigureCustomDomain,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;
    Ok(())
}

pub async fn domains_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    ensure_domain_access(&state, &tenant).await?;
    let rows = service::list_domains(&state.pool, &tenant.establishment.id).await?;
    let (jar, flash) = take_flash(jar);
    let domains = rows
        .into_iter()
        .map(|row| {
            let awaiting_traffic = row.served_at.is_none();
            let (status_key, badge_class) = match row.status.as_str() {
                "verified" if awaiting_traffic => ("domains.status.awaiting", "badge-warn"),
                "verified" => ("domains.status.active", "badge-success"),
                "revoked" => ("domains.status.revoked", "badge-danger"),
                _ => ("domains.status.pending", "badge-warn"),
            };
            CustomDomainView {
                verification_url: format!("https://{}{WELL_KNOWN_VERIFICATION_PATH}", row.hostname),
                txt_name: verification_txt_name(&row.hostname),
                txt_value: verification_txt_value(&row.verification_token),
                id: row.id,
                hostname: row.hostname,
                verification_token: row.verification_token,
                status: row.status,
                status_key,
                badge_class,
                last_check_error: row.last_check_error,
                awaiting_traffic,
            }
        })
        .collect();
    let tpl = DomainsTemplate {
        page: PageMeta::new(locale, "domains.page_title", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "domains",
        csrf_token: tenant.auth.csrf_token,
        domains,
        target_ipv4: state.config.custom_domain_ipv4.map(|ip| ip.to_string()),
        is_published: tenant.establishment.is_published,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn add_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<AddDomainForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_domain_access(&state, &tenant).await?;
    if state
        .rate_limiters
        .custom_domain_verify_est
        .check_key(&tenant.establishment.id)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }
    match service::add_domain(
        &state.pool,
        &tenant.establishment.id,
        &state.config.public_base_url,
        &form.hostname,
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/domains",
            false,
            "domains.flash.added",
            state.config.cookie_secure,
        )),
        Err(err) if err.status_code().is_client_error() => Ok(with_flash_redirect(
            jar,
            "/dashboard/domains",
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn verify_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_domain_access(&state, &tenant).await?;
    if state
        .rate_limiters
        .custom_domain_verify_est
        .check_key(&tenant.establishment.id)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }
    match service::verify_domain(
        &state.pool,
        state.domain_verifier.as_ref(),
        &state.custom_domains,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &id,
    )
    .await
    {
        Ok(()) => Ok(with_flash_redirect(
            jar,
            "/dashboard/domains",
            false,
            "domains.flash.verified",
            state.config.cookie_secure,
        )),
        Err(AppError::NotFound(_)) => Err(AppError::NotFound("error.not_found")),
        Err(err) if err.status_code().is_client_error() => Ok(with_flash_redirect(
            jar,
            "/dashboard/domains",
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn remove_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_domain_access(&state, &tenant).await?;
    service::remove_domain(
        &state.pool,
        &state.custom_domains,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/domains",
        false,
        "domains.flash.removed",
        state.config.cookie_secure,
    ))
}

/// Internal Caddy `on_demand_tls` gate. Rejects public peers and any request with forwarding headers.
pub async fn tls_ask(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<axum::extract::Extension<ConnectInfo<SocketAddr>>>,
    Query(query): Query<AskQuery>,
) -> Response {
    let deny = || (StatusCode::FORBIDDEN, "denied").into_response();
    if headers.contains_key("x-forwarded-for")
        || headers.contains_key("forwarded")
        || headers.contains_key("cf-connecting-ip")
    {
        return deny();
    }
    let Some(axum::extract::Extension(ConnectInfo(addr))) = connect_info else {
        return deny();
    };
    if !is_loopback_or_private_ip(addr.ip()) {
        return deny();
    }
    // Every ask comes from the proxy, so the peer address cannot tell callers apart. Unknown names
    // share one budget and cannot use up the budget of a verified domain.
    let bucket = parse_host_header(&query.domain)
        .filter(|host| state.custom_domains.route(host).is_some())
        .unwrap_or_default();
    if state
        .rate_limiters
        .custom_domain_ask_host
        .check_key(&bucket)
        .is_err()
    {
        return (StatusCode::TOO_MANY_REQUESTS, "rate_limited").into_response();
    }
    match service::is_tls_domain_allowed(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.config.public_base_url,
        &query.domain,
    )
    .await
    {
        Ok(true) => (StatusCode::OK, "ok").into_response(),
        Ok(false) => deny(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "error").into_response(),
    }
}
