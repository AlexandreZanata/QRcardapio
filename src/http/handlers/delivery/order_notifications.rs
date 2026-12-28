//! Customer opt-in and opt-out for single-order Web Push notifications.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;

use super::api::enforce_same_origin;
use crate::app::AppState;
use crate::domain::commerce::state_machine::OrderState;
use crate::domain::establishment::Slug;
use crate::domain::notifications::PushProvider;
use crate::error::AppError;
use crate::http::middleware::auth::ClientIp;
use crate::http::middleware::locale::RequestLocale;
use crate::i18n::{Catalog, Locale};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    delivery_orders, delivery_storefronts, notification_orders,
};
use crate::infrastructure::security::{constant_time_eq, sha256_hex};
use crate::infrastructure::web_push::PushSubscription;

#[derive(Deserialize)]
pub struct OrderNotificationBody {
    pub cancel_token: String,
    pub enabled: bool,
    pub endpoint: String,
    #[serde(default)]
    pub p256dh: String,
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub locale: String,
}

pub async fn post_order_notifications(
    State(state): State<AppState>,
    RequestLocale(req_locale): RequestLocale,
    ClientIp(ip): ClientIp,
    Path((slug, order_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if Slug::validate_existing(&slug).is_err() {
        return json_err(
            req_locale,
            &AppError::NotFound("delivery.storefront_not_found"),
        );
    }
    if let Err(err) = enforce_same_origin(&headers, &state.config.public_base_url) {
        return json_err(req_locale, &err);
    }
    if state
        .rate_limiters
        .delivery_notify_ip
        .check_key(&ip)
        .is_err()
    {
        return json_err(req_locale, &AppError::RateLimited);
    }
    let ct_ok = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| ct.split(';').next())
        .is_some_and(|ct| ct.trim().eq_ignore_ascii_case("application/json"));
    let Some(payload) = ct_ok
        .then(|| serde_json::from_slice::<OrderNotificationBody>(&body).ok())
        .flatten()
    else {
        return json_err(
            req_locale,
            &AppError::Validation("commerce.invalid_push_subscription"),
        );
    };

    if order_id.len() != 32 || !order_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return json_err(req_locale, &AppError::NotFound("error.not_found"));
    }

    match handle_order_notifications(&state, req_locale, &slug, &order_id, payload).await {
        Ok(true) => (
            StatusCode::OK,
            [(CACHE_CONTROL, "no-store")],
            Json(json!({ "enabled": true })),
        )
            .into_response(),
        Ok(false) => (StatusCode::NO_CONTENT, [(CACHE_CONTROL, "no-store")]).into_response(),
        Err(err) => json_err(req_locale, &err),
    }
}

async fn handle_order_notifications(
    state: &AppState,
    req_locale: Locale,
    slug: &str,
    public_id: &str,
    payload: OrderNotificationBody,
) -> Result<bool, AppError> {
    let est = delivery_storefronts::find_establishment_by_slug(&state.pool, slug)
        .await?
        .ok_or(AppError::NotFound("delivery.storefront_not_found"))?;
    if payload.enabled && state.staff_push_public_key.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }

    let order = delivery_orders::find_order_by_public_id(&state.pool, &est.id, public_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let meta = delivery_orders::get_metadata(&state.pool, &est.id, &order.id)
        .await?
        .ok_or(AppError::Forbidden("error.forbidden"))?;
    let candidate_hash = sha256_hex(payload.cancel_token.trim());
    if !constant_time_eq(&meta.cancel_token_hash, &candidate_hash) {
        return Err(AppError::Forbidden("error.forbidden"));
    }

    if !payload.enabled {
        let endpoint = payload.endpoint.trim();
        if !endpoint.is_empty() {
            notification_orders::revoke_order_sub(&state.pool, &est.id, &order.id, endpoint)
                .await?;
        }
        return Ok(false);
    }

    let subscription = PushSubscription::parse(&payload.endpoint, &payload.p256dh, &payload.auth)?;
    let provider = PushProvider::from_endpoint(subscription.endpoint())
        .ok_or(AppError::Validation("commerce.invalid_push_subscription"))?;
    let locale = Locale::parse(&payload.locale).unwrap_or(req_locale).code();

    let now_unix = Utc::now().timestamp();
    let (_turn, mut tx) = commerce_writes::begin(&state.pool).await?;
    let fresh = delivery_orders::find_order_by_public_id(&mut *tx, &est.id, public_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if matches!(
        fresh.state,
        OrderState::Completed | OrderState::Cancelled | OrderState::Rejected
    ) {
        return Err(AppError::Conflict("notify.error.order_closed"));
    }
    if delivery_orders::get_customer_id_for_order(&mut *tx, &est.id, &fresh.id)
        .await?
        .is_none()
    {
        return Err(AppError::Conflict("notify.error.order_closed"));
    }
    notification_orders::register_order_sub_in(
        &mut tx,
        &est.id,
        &fresh.id,
        &subscription,
        provider.as_str(),
        locale,
        now_unix,
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

fn json_err(locale: Locale, err: &AppError) -> Response {
    let code = err.i18n_key();
    let message = Catalog::global().t(locale, code);
    (
        err.status_code(),
        [(CACHE_CONTROL, "no-store")],
        Json(json!({ "code": code, "message": message })),
    )
        .into_response()
}
