use axum::Form;
use axum::extract::{Path, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::fleet::couriers;
use crate::application::fleet::deliveries::{self, DeliveryTransitionInput};
use crate::application::fleet::locations;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::{Actor, DeliveryState};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::fleet::location::CourierCoordinates;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::format_price;
use crate::infrastructure::database::queries::{fleet_couriers, fleet_deliveries};
use crate::rendering::fleet::{CourierPwaTemplate, DeliveryCardView};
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
    version: i64,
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

async fn ensure_courier_context(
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
    latitude_e6: i64,
    longitude_e6: i64,
    #[serde(default)]
    accuracy_m: i64,
}

pub async fn pwa_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let courier = ensure_courier_context(&state, &tenant).await?;
    let rows = fleet_deliveries::list_deliveries_for_courier(
        &state.pool,
        &tenant.establishment.id,
        &courier.id,
    )
    .await?;
    let location_opted_in =
        locations::is_opted_in(&state.pool, &tenant.establishment.id, &courier.id).await?;
    let shares_location = location_opted_in
        && rows
            .iter()
            .any(|d| d.state == "picked_up" || d.state == "assigned");
    let (jar, flash) = take_flash(jar);
    let tpl = CourierPwaTemplate {
        page: PageMeta::new(locale, "fleet.courier.heading", flash),
        establishment_id: tenant.establishment.id,
        establishment_name: tenant.establishment.name,
        courier_name: courier.display_name,
        availability: courier.availability,
        csrf_token: tenant.auth.csrf_token,
        location_opted_in,
        shares_location,
        deliveries: rows
            .into_iter()
            .map(|d| DeliveryCardView {
                id: d.id,
                source: d.source,
                external_reference: d.external_reference,
                recipient_label: d.recipient_label,
                dropoff_address: d.dropoff_address,
                notes: d.notes,
                collect_formatted: format_price(d.collect_centavos, locale),
                courier_name: d.courier_name,
                courier_fee_formatted: format_price(d.courier_fee_centavos, locale),
                state: d.state,
                proof_required: d.proof_required != 0,
                version: d.version,
                created_at: d.created_at,
                location_text: None,
            })
            .collect(),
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
    let coords =
        CourierCoordinates::from_ints(form.latitude_e6, form.longitude_e6, form.accuracy_m)?;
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
    deliveries::transition_delivery(
        &state.pool,
        DeliveryTransitionInput {
            establishment_id: &tenant.establishment.id,
            delivery_id: &id,
            to_state,
            expected_version: form.version,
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
        "name": format!("{} — Entregador", tenant.establishment.name),
        "short_name": "Entregador",
        "start_url": "/courier",
        "display": "standalone",
        "background_color": "#fff9ee",
        "theme_color": "#263be8"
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
         const SHELL = ['/static/css/tokens.css', '/static/css/fleet.css', '/static/js/fleet-courier.js', '/static/icons/fleet-scenes.svg'];\n\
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
