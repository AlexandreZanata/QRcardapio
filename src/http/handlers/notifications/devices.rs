//! Team notification device registration, kind switches, test sends, and revocation.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::application::notifications::audience::offered_team_kinds;
use crate::application::notifications::devices::{
    self as notify_devices, BrowserInput, TestOutcome,
};
use crate::domain::notifications::Surface;
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing_changes::{first_value, parse_form_pairs};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::responses::with_flash_redirect;
use crate::infrastructure::web_push::PushSubscription;

const PAGE_PATH: &str = "/dashboard/notifications";

#[derive(Deserialize)]
pub struct DeviceSubscriptionInput {
    #[serde(default)]
    pub _csrf: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub p256dh: String,
    #[serde(default)]
    pub auth: String,
    /// Id from the last registration of this browser, so a changed subscription keeps its row.
    #[serde(default)]
    pub device_id: Option<String>,
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| ct.split(';').next())
        .is_some_and(|ct| ct.trim().eq_ignore_ascii_case("application/json"))
}

pub(super) fn user_agent(headers: &HeaderMap) -> &str {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

pub async fn register_team(
    State(state): State<AppState>,
    tenant: TenantContext,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Json<Value>> {
    let input: DeviceSubscriptionInput = serde_json::from_slice(&body)
        .map_err(|_| AppError::Validation("commerce.invalid_push_subscription"))?;
    verify_csrf(&tenant.auth, &input._csrf)?;
    let now = Utc::now();
    let offered = offered_team_kinds(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        now,
    )
    .await?;
    if offered.is_empty() {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    if state.staff_push_public_key.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }
    let subscription = PushSubscription::parse(&input.endpoint, &input.p256dh, &input.auth)?;
    let (id, replaced_oldest) = notify_devices::register_team_device(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        BrowserInput {
            subscription: &subscription,
            known_device_id: input.device_id.as_deref(),
            user_agent: user_agent(&headers),
        },
        now,
    )
    .await?;
    Ok(Json(json!({
        "id": id,
        "replaced_oldest": replaced_oldest,
    })))
}

pub async fn update_kinds(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    let now = Utc::now();
    let offered = offered_team_kinds(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        now,
    )
    .await?;
    if offered.is_empty() {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    if state.staff_push_public_key.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }
    let selected: Vec<String> = pairs
        .into_iter()
        .filter_map(|(k, v)| (k == "kind" && !v.is_empty()).then_some(v))
        .collect();
    let updated = notify_devices::update_team_kinds(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        &id,
        &selected,
        now,
    )
    .await?;
    if !updated {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(with_flash_redirect(
        jar,
        PAGE_PATH,
        false,
        "notify.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn send_test(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    let now = Utc::now();
    let offered = offered_team_kinds(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        now,
    )
    .await?;
    if offered.is_empty() {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    if state.staff_push_public_key.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }
    let outcome = notify_devices::enqueue_test(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        &id,
        now,
    )
    .await?;
    let (is_error, flash_key) = match outcome {
        TestOutcome::Queued => (false, "notify.flash.test_queued"),
        TestOutcome::QueueFull => (true, "notify.flash.test_queue_full"),
        TestOutcome::UnknownDevice => return Err(AppError::NotFound("error.not_found")),
    };
    Ok(with_flash_redirect(
        jar,
        PAGE_PATH,
        is_error,
        flash_key,
        state.config.cookie_secure,
    ))
}

pub async fn revoke_team(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let json_req = is_json(&headers);
    let csrf = if json_req {
        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        parsed
            .get("_csrf")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    } else {
        let pairs = parse_form_pairs(&body);
        first_value(&pairs, "_csrf").unwrap_or_default()
    };
    verify_csrf(&tenant.auth, &csrf)?;
    notify_devices::revoke(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        &id,
        Some(Surface::Team),
    )
    .await?;
    if json_req {
        Ok(StatusCode::NO_CONTENT.into_response())
    } else {
        Ok(with_flash_redirect(
            jar,
            PAGE_PATH,
            false,
            "notify.flash.removed",
            state.config.cookie_secure,
        ))
    }
}
