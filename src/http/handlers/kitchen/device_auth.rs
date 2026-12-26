//! Public pairing page and cookie authentication helpers for standalone kitchen screens.
//! Never reads `qr_session`; uses a host-only `HttpOnly; SameSite=Strict; Path=/kitchen`
//! device cookie, device-bound CSRF, and same-origin checks on every POST.

use axum::Form;
use axum::extract::State;
use axum::http::header::{HOST, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::devices;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::kitchen::devices::{
    DEVICE_COOKIE_NAME, DEVICE_TOKEN_MAX_AGE_SECS, DeviceMode, verify_device_csrf,
};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::ClientIp;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::prefers_dialog_response;
use crate::infrastructure::database::queries::kitchen_devices::AuthenticatedDeviceRow;
use crate::rendering::kitchen_extra::KitchenPairTemplate;
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct PairForm {
    code: String,
}

pub(super) struct DeviceSession {
    pub device: AuthenticatedDeviceRow,
    pub mode: DeviceMode,
    pub raw_token: String,
}

fn build_device_cookie(raw_token: String, secure: bool) -> Cookie<'static> {
    let secure_attr = if secure { "; Secure" } else { "" };
    let header = format!(
        "{DEVICE_COOKIE_NAME}={raw_token}; Path=/kitchen; HttpOnly; SameSite=Strict; Max-Age={DEVICE_TOKEN_MAX_AGE_SECS}{secure_attr}"
    );
    Cookie::parse(header).unwrap_or_else(|_| {
        Cookie::build((DEVICE_COOKIE_NAME, raw_token))
            .path("/kitchen")
            .http_only(true)
            .same_site(SameSite::Strict)
            .secure(secure)
            .build()
    })
}

pub(super) fn build_clear_device_cookie(secure: bool) -> Cookie<'static> {
    let mut cookie = Cookie::build((DEVICE_COOKIE_NAME, ""))
        .path("/kitchen")
        .http_only(true)
        .same_site(SameSite::Strict)
        .secure(secure)
        .build();
    cookie.make_removal();
    cookie
}

fn extract_origin(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let (scheme, rest) = trimmed.split_once("://")?;
    let host_port = rest.split('/').next()?;
    if host_port.is_empty() {
        None
    } else {
        Some(format!("{scheme}://{host_port}"))
    }
}

/// Same-origin check matching the other public POST endpoints (`delivery/api.rs`).
/// `Origin: null` is intentionally rejected; `/kitchen/*` sends `Referrer-Policy: same-origin`
/// so real browsers transmit the actual origin on same-origin form POSTs.
pub(crate) fn enforce_same_origin(headers: &HeaderMap, public_base_url: &str) -> AppResult<()> {
    if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && sfs.eq_ignore_ascii_case("cross-site")
    {
        return Err(AppError::Forbidden("error.forbidden"));
    }
    if let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok()) {
        let origin_clean = origin.trim().trim_end_matches('/');
        let base_origin = extract_origin(public_base_url);
        let host = headers
            .get(HOST)
            .and_then(|v| v.to_str().ok())
            .map(str::trim);
        let matches_base = base_origin.is_some_and(|b| b.eq_ignore_ascii_case(origin_clean));
        let matches_host = host.is_some_and(|h| {
            origin_clean.eq_ignore_ascii_case(&format!("http://{h}"))
                || origin_clean.eq_ignore_ascii_case(&format!("https://{h}"))
        });
        if !matches_base && !matches_host {
            return Err(AppError::Forbidden("error.forbidden"));
        }
    }
    Ok(())
}

pub(super) async fn resolve_device(
    state: &AppState,
    jar: &CookieJar,
) -> AppResult<Option<DeviceSession>> {
    let Some(cookie) = jar.get(DEVICE_COOKIE_NAME) else {
        return Ok(None);
    };
    let raw_token = cookie.value().to_owned();
    let Some(device) = devices::authenticate_screen(&state.pool, &raw_token).await? else {
        return Ok(None);
    };
    let Some(mode) = DeviceMode::parse(&device.mode) else {
        return Ok(None);
    };
    Ok(Some(DeviceSession {
        device,
        mode,
        raw_token,
    }))
}

pub(super) fn verify_csrf(session: &DeviceSession, submitted: &str) -> AppResult<()> {
    if !verify_device_csrf(&session.raw_token, submitted) {
        return Err(AppError::Forbidden("error.invalid_csrf"));
    }
    Ok(())
}

pub(super) async fn authorize_device(
    state: &AppState,
    est_id: &str,
    op: Operation,
) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        est_id,
        MemberRole::KitchenOperator,
        op,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    Ok(())
}

pub(super) fn unauthorized_response(jar: CookieJar, secure: bool) -> Response {
    let jar = jar.add(build_clear_device_cookie(secure));
    (StatusCode::UNAUTHORIZED, jar, "unauthorized").into_response()
}

pub(super) fn device_missing_response(
    headers: &HeaderMap,
    jar: CookieJar,
    secure: bool,
) -> Response {
    if prefers_dialog_response(headers) {
        unauthorized_response(jar, secure)
    } else {
        let jar = jar.add(build_clear_device_cookie(secure));
        (jar, Redirect::to("/kitchen/pair")).into_response()
    }
}

pub async fn pair_page(RequestLocale(locale): RequestLocale) -> AppResult<Response> {
    let tpl = KitchenPairTemplate {
        page: PageMeta::new(locale, "kitchen.pair.heading", None),
        error_key: None,
    };
    render_html(&tpl, StatusCode::OK)
}

pub async fn pair_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<PairForm>,
) -> AppResult<Response> {
    enforce_same_origin(&headers, &state.config.public_base_url)?;
    if state.rate_limiters.kitchen_pair_ip.check_key(&ip).is_err() {
        return Err(AppError::RateLimited);
    }
    match devices::pair_screen(&state.pool, &form.code).await {
        Ok(paired) => {
            let cookie = build_device_cookie(paired.raw_token, state.config.cookie_secure);
            Ok((jar.add(cookie), Redirect::to("/kitchen/screen")).into_response())
        }
        Err(AppError::Validation(key)) => {
            let tpl = KitchenPairTemplate {
                page: PageMeta::new(locale, "kitchen.pair.heading", None),
                error_key: Some(key),
            };
            render_html(&tpl, StatusCode::UNPROCESSABLE_ENTITY)
        }
        Err(err) => Err(err),
    }
}
