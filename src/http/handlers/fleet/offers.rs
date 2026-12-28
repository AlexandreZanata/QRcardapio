//! Courier PWA endpoints for polling, accepting, and declining automatic offers,
//! and managing the separate consumer location sharing consent.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::courier::ensure_courier_context;
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::fleet::{locations, offers};
use crate::domain::billing::billing_now;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;
use crate::i18n::format_price;

#[derive(Deserialize)]
pub struct OfferActionForm {
    _csrf: String,
}

#[derive(Deserialize)]
pub struct CustomerLocationConsentForm {
    _csrf: String,
    #[serde(default)]
    enabled: String,
}

#[derive(Serialize)]
pub struct OfferJsonItem {
    pub id: String,
    pub source: String,
    pub neighborhood: String,
    pub fee_centavos: i64,
    pub fee_formatted: String,
    pub expires_at_unix: i64,
    pub seconds_left: i64,
}

#[derive(Serialize)]
pub struct CourierOffersResponse {
    pub server_now_unix: i64,
    pub can_accept: bool,
    pub offers: Vec<OfferJsonItem>,
}

pub async fn list_offers_json(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
) -> AppResult<Response> {
    let courier = ensure_courier_context(&state, &tenant).await?;
    let can_accept = authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::FleetOfferAccept,
        billing_now().date_naive(),
    )
    .await?
    .is_ok();
    let now_unix = Utc::now().timestamp();
    let items = if can_accept {
        offers::list_courier_offers(&state.pool, &tenant.establishment.id, &courier.id, now_unix)
            .await?
            .into_iter()
            .map(|o| OfferJsonItem {
                id: o.id,
                source: o.source,
                neighborhood: o.neighborhood_label,
                fee_centavos: o.fee_per_delivery_centavos,
                fee_formatted: format_price(o.fee_per_delivery_centavos, locale),
                expires_at_unix: o.expires_at,
                seconds_left: (o.expires_at - now_unix).max(0),
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok((
        StatusCode::OK,
        Json(CourierOffersResponse {
            server_now_unix: now_unix,
            can_accept,
            offers: items,
        }),
    )
        .into_response())
}

pub async fn accept_offer_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<OfferActionForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    if tenant.role != MemberRole::Courier {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::FleetOfferAccept,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;
    let courier = crate::infrastructure::database::queries::fleet_couriers::get_courier_by_account(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
    )
    .await?
    .ok_or(AppError::Forbidden("error.permission_denied"))?;
    offers::accept_offer(
        &state.pool,
        &tenant.establishment.id,
        &id,
        &courier,
        &tenant.auth.account.id,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/courier",
        false,
        "fleet.flash.offer_accepted",
        state.config.cookie_secure,
    ))
}

pub async fn decline_offer_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<OfferActionForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let courier = ensure_courier_context(&state, &tenant).await?;
    offers::decline_offer(
        &state.pool,
        &tenant.establishment.id,
        &id,
        &courier.id,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/courier",
        false,
        "fleet.flash.offer_declined",
        state.config.cookie_secure,
    ))
}

pub async fn customer_location_consent_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CustomerLocationConsentForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let courier = ensure_courier_context(&state, &tenant).await?;
    let enabled = matches!(form.enabled.trim(), "1" | "true" | "on");
    locations::set_customer_consent(
        &state.pool,
        &tenant.establishment.id,
        &courier.id,
        &tenant.auth.account.id,
        enabled,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/courier",
        false,
        "fleet.flash.saved",
        state.config.cookie_secure,
    ))
}
