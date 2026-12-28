use std::collections::HashMap;

use axum::Form;
use axum::extract::{Path, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;

use super::view_helpers::{build_trip_views, courier_delivery_card};
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::fleet::deliveries::{self, DeliveryTransitionInput};
use crate::application::fleet::{couriers, locations, offers};
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::{Actor, DeliveryState};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::fleet::location::CourierCoordinates;
use crate::domain::notifications::Surface;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::format_price;
use crate::infrastructure::database::queries::{
    fleet_couriers, fleet_trips, fleet_views, notification_devices, units,
};
use crate::rendering::fleet::{CourierOfferView, CourierPwaTemplate};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct AvailabilityForm {
    _csrf: String,
    status: String,
}

#[derive(Deserialize)]
pub struct CourierTransitionForm {
    _csrf: String,
    to: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    idempotency_key: String,
    #[serde(default)]
    proof_code: String,
    #[serde(default)]
    proof_note: String,
    #[serde(default)]
    incident_reason: String,
    #[serde(default)]
    incident_note: String,
}

pub(crate) async fn ensure_courier_context(
    state: &AppState,
    tenant: &TenantContext,
) -> AppResult<fleet_couriers::FleetCourierRow> {
    if tenant.role != MemberRole::Courier {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::FleetDeliveryComplete,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;
    fleet_couriers::get_courier_by_account(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
    )
    .await?
    .ok_or(AppError::Forbidden("error.permission_denied"))
}

#[derive(Deserialize)]
pub struct LocationConsentForm {
    _csrf: String,
    #[serde(default)]
    enabled: String,
}

#[derive(Deserialize)]
pub struct ReportLocationForm {
    _csrf: String,
    #[serde(default)]
    latitude_e6: String,
    #[serde(default)]
    longitude_e6: String,
    #[serde(default)]
    accuracy_m: String,
}

pub async fn pwa_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let courier = ensure_courier_context(&state, &tenant).await?;
    let rows =
        fleet_views::list_courier_deliveries(&state.pool, &tenant.establishment.id, &courier.id)
            .await?;
    let raw_trips = fleet_trips::list_active_trips_for_courier(
        &state.pool,
        &tenant.establishment.id,
        &courier.id,
    )
    .await?;
    let location_opted_in =
        locations::is_opted_in(&state.pool, &tenant.establishment.id, &courier.id).await?;
    let customer_location_opted_in = locations::is_customer_opted_in(
        &state.pool,
        &tenant.establishment.id,
        &courier.id,
        &tenant.auth.account.id,
    )
    .await?;
    let shares_location = location_opted_in
        && rows
            .iter()
            .any(|d| d.state == "picked_up" || d.state == "assigned");
    let now_unix = Utc::now().timestamp();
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
    let offer_rows = if can_accept {
        offers::list_courier_offers(&state.pool, &tenant.establishment.id, &courier.id, now_unix)
            .await?
    } else {
        Vec::new()
    };

    let proof_mode = couriers::get_proof_mode(&state.pool, &tenant.establishment.id).await?;
    let mut ids = Vec::with_capacity(rows.len());
    let mut cards_by_id = HashMap::with_capacity(rows.len());
    for d in rows {
        let card = courier_delivery_card(d, locale, proof_mode);
        ids.push(card.id.clone());
        cards_by_id.insert(card.id.clone(), card);
    }
    let trips = build_trip_views(raw_trips, &mut cards_by_id);
    let deliveries: Vec<_> = ids
        .into_iter()
        .filter_map(|id| cards_by_id.remove(&id))
        .collect();
    let (jar, flash) = take_flash(jar);
    let page = PageMeta::new(locale, "fleet.courier.heading", flash);
    let offer_i18n_json = json!({
        "empty": page.t("fleet.offers.empty"),
        "fee_label": page.t("fleet.offers.fee_label"),
        "neighborhood_label": page.t("fleet.offers.neighborhood_label"),
        "no_address": page.t("fleet.offers.no_address"),
        "expires_in": page.t("fleet.offers.expires_in"),
        "accept": page.t("fleet.offers.accept"),
        "decline": page.t("fleet.offers.decline"),
        "sound_error": page.t("fleet.offers.sound_error"),
        "new_banner": page.t("fleet.offers.new_banner"),
        "stopped": page.t("fleet.offers.stopped"),
    })
    .to_string()
    .replace("</", "<\\/");
    let notify_i18n_json = json!({
        "activate": page.t("notify.courier_activate"),
        "disable": page.t("notify.courier_disable"),
        "active": page.t("notify.courier_status.active"),
        "inactive": page.t("notify.courier_status.inactive"),
        "blocked": page.t("notify.courier_status.blocked"),
        "unsupported": page.t("notify.courier_status.unsupported"),
    })
    .to_string()
    .replace("</", "<\\/");
    let notify_public_key = state.staff_push_public_key.clone().filter(|_| can_accept);
    let (notify_device_ids, notify_known_ids) = if notify_public_key.is_some() {
        let ringing = notification_devices::list_for_account(
            &state.pool,
            &tenant.establishment.id,
            &tenant.auth.account.id,
            Some(Surface::Courier),
        )
        .await?
        .into_iter()
        .map(|device| device.id)
        .collect::<Vec<_>>()
        .join(" ");
        let known = notification_devices::known_ids_for_account(
            &state.pool,
            &tenant.establishment.id,
            &tenant.auth.account.id,
            Surface::Courier,
        )
        .await?;
        (ringing, known)
    } else {
        (String::new(), String::new())
    };
    let has_other_units =
        units::works_in_several_units(&state.pool, &tenant.auth.account.id).await?;
    let tpl = CourierPwaTemplate {
        page,
        establishment_id: tenant.establishment.id,
        establishment_name: tenant.establishment.name,
        has_other_units,
        courier_name: courier.display_name,
        availability: courier.availability,
        csrf_token: tenant.auth.csrf_token,
        offer_i18n_json,
        notify_public_key,
        notify_device_ids,
        notify_known_ids,
        account_id: tenant.auth.account.id,
        notify_i18n_json,
        location_opted_in,
        customer_location_opted_in,
        shares_location,
        offers: offer_rows
            .into_iter()
            .map(|o| CourierOfferView {
                id: o.id,
                source: o.source,
                neighborhood: o.neighborhood_label,
                fee_formatted: format_price(o.fee_per_delivery_centavos, locale),
                fee_centavos: o.fee_per_delivery_centavos,
                expires_at_unix: o.expires_at,
                seconds_left: (o.expires_at - now_unix).max(0),
            })
            .collect(),
        trips,
        deliveries,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn location_consent_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<LocationConsentForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let courier = ensure_courier_context(&state, &tenant).await?;
    let enabled = matches!(form.enabled.trim(), "1" | "true" | "on");
    locations::set_consent(
        &state.pool,
        &state.courier_locations,
        &tenant.establishment.id,
        &courier.id,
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

pub async fn report_location_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Form(form): Form<ReportLocationForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let courier = ensure_courier_context(&state, &tenant).await?;
    if state
        .rate_limiters
        .courier_location_account
        .check_key(&tenant.auth.account.id)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }
    let latitude_e6: i64 = form
        .latitude_e6
        .trim()
        .parse()
        .map_err(|_| AppError::Validation("courier_location.error.invalid_coordinates"))?;
    let longitude_e6: i64 = form
        .longitude_e6
        .trim()
        .parse()
        .map_err(|_| AppError::Validation("courier_location.error.invalid_coordinates"))?;
    let accuracy_m: i64 = if form.accuracy_m.trim().is_empty() {
        0
    } else {
        form.accuracy_m
            .trim()
            .parse()
            .map_err(|_| AppError::Validation("courier_location.error.invalid_coordinates"))?
    };
    let coords = CourierCoordinates::from_ints(latitude_e6, longitude_e6, accuracy_m)?;
    locations::record_position(
        &state.pool,
        &state.courier_locations,
        &tenant.establishment.id,
        &courier.id,
        coords,
        Utc::now().timestamp(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub async fn availability_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<AvailabilityForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let courier = ensure_courier_context(&state, &tenant).await?;
    couriers::set_availability(
        &state.pool,
        &tenant.establishment.id,
        &courier.id,
        &form.status,
        Some(&tenant.auth.account.id),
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

pub async fn transition_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CourierTransitionForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let _courier = ensure_courier_context(&state, &tenant).await?;
    let to_state: DeliveryState = form
        .to
        .parse()
        .map_err(|_| AppError::Conflict("fleet.error.state_conflict"))?;
    if to_state == DeliveryState::Assigned {
        return Err(AppError::Conflict("fleet.error.state_conflict"));
    }
    let version = form
        .version
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|&v| v >= 1)
        .ok_or(AppError::Conflict("fleet.error.state_conflict"))?;
    deliveries::transition_delivery(
        &state.pool,
        DeliveryTransitionInput {
            establishment_id: &tenant.establishment.id,
            delivery_id: &id,
            to_state,
            expected_version: version,
            actor: Actor::Courier,
            actor_account_id: Some(&tenant.auth.account.id),
            courier_id: None,
            proof_code: Some(&form.proof_code),
            proof_note: Some(&form.proof_note),
            incident_reason: Some(&form.incident_reason),
            incident_note: Some(&form.incident_note),
            idempotency_key: Some(&form.idempotency_key),
        },
    )
    .await?;
    if !matches!(to_state, DeliveryState::Assigned | DeliveryState::PickedUp) {
        state
            .courier_locations
            .remove_delivery(&tenant.establishment.id, &id);
    }
    Ok(with_flash_redirect(
        jar,
        "/courier",
        false,
        "fleet.flash.delivery_updated",
        state.config.cookie_secure,
    ))
}

pub async fn manifest(tenant: TenantContext) -> Response {
    let body = json!({
        "id": "/courier",
        "name": format!("{} — Entregador", tenant.establishment.name),
        "short_name": "Entregador",
        "start_url": "/courier",
        "scope": "/courier",
        "display": "standalone",
        "background_color": "#fff9ee",
        "theme_color": "#263be8",
        "icons": [
            { "src": "/static/icons/icon-192.png", "sizes": "192x192", "type": "image/png" },
            { "src": "/static/icons/icon-512.png", "sizes": "512x512", "type": "image/png" },
            { "src": "/static/icons/icon-maskable-512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" }
        ]
    })
    .to_string();
    let mut res = (StatusCode::OK, body).into_response();
    res.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/manifest+json; charset=utf-8"),
    );
    res
}

/// Service worker isolated per establishment: caches static shell CSS/JS/icons only, never addresses.
pub async fn service_worker(tenant: TenantContext) -> Response {
    let cache_name = format!("qr-fleet-static-{}", tenant.establishment.id);
    let script = format!(
        "const CACHE = '{cache_name}';\n\
         const SHELL = ['/static/css/tokens.css', '/static/css/fleet.css', '/static/js/fleet-courier.js', '/static/js/fleet-offers.js', '/static/icons/fleet-scenes.svg'];\n\
         self.addEventListener('install', (e) => e.waitUntil(caches.open(CACHE).then((c) => c.addAll(SHELL))));\n\
         self.addEventListener('fetch', (e) => {{\n\
           const url = new URL(e.request.url);\n\
           if (url.pathname.startsWith('/static/')) {{\n\
             e.respondWith(caches.match(e.request).then((hit) => hit || fetch(e.request)));\n\
           }}\n\
         }});\n"
    );
    let mut res = (StatusCode::OK, script).into_response();
    res.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/javascript; charset=utf-8"),
    );
    res
}
