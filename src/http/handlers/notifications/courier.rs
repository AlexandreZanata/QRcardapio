//! Courier Web Push service worker, registration, and revocation routes.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde_json::{Value, json};

use super::devices::{DeviceSubscriptionInput, user_agent};
use super::render_worker_script;
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::notifications::devices::{self as notify_devices, BrowserInput};
use crate::domain::billing::billing_date;
use crate::domain::entitlements::Operation;
use crate::domain::notifications::{COURIER_HOME_PATH, COURIER_PATHS, Surface};
use crate::error::{AppError, AppResult};
use crate::http::handlers::fleet::courier::ensure_courier_context;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::infrastructure::web_push::PushSubscription;

pub async fn service_worker(
    State(state): State<AppState>,
    tenant: TenantContext,
) -> AppResult<Response> {
    let _courier = ensure_courier_context(&state, &tenant).await?;
    if state.staff_push_public_key.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok((
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        render_worker_script(COURIER_PATHS, COURIER_HOME_PATH),
    )
        .into_response())
}

pub async fn register_courier(
    State(state): State<AppState>,
    tenant: TenantContext,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Json<Value>> {
    let _courier = ensure_courier_context(&state, &tenant).await?;
    let input: DeviceSubscriptionInput = serde_json::from_slice(&body)
        .map_err(|_| AppError::Validation("commerce.invalid_push_subscription"))?;
    verify_csrf(&tenant.auth, &input._csrf)?;
    let now = Utc::now();
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::FleetOfferAccept,
        billing_date(now),
    )
    .await?
    .map_err(|d| d.into_error())?;
    if state.staff_push_public_key.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }
    let subscription = PushSubscription::parse(&input.endpoint, &input.p256dh, &input.auth)?;
    let (id, replaced_oldest) = notify_devices::register_courier_device(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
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

pub async fn revoke_courier(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    body: Bytes,
) -> AppResult<StatusCode> {
    let _courier = ensure_courier_context(&state, &tenant).await?;
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let csrf = parsed.get("_csrf").and_then(Value::as_str).unwrap_or("");
    verify_csrf(&tenant.auth, csrf)?;
    notify_devices::revoke(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        &id,
        Some(Surface::Courier),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Stops the notices on phones that the courier no longer has. The body names the phone to keep.
pub async fn revoke_other_devices(
    State(state): State<AppState>,
    tenant: TenantContext,
    body: Bytes,
) -> AppResult<StatusCode> {
    let _courier = ensure_courier_context(&state, &tenant).await?;
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let csrf = parsed.get("_csrf").and_then(Value::as_str).unwrap_or("");
    verify_csrf(&tenant.auth, csrf)?;
    notify_devices::revoke_other_courier_devices(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        parsed.get("device_id").and_then(Value::as_str),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
