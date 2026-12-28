//! Dashboard and courier HTTP handlers for QR Fleet trips, stop reordering, and bulk pickup.

use std::collections::HashSet;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::Response;
use axum_extra::extract::CookieJar;
use chrono::Utc;

use super::courier::ensure_courier_context;
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::fleet::trips;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::Actor;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::fleet::dispatch::parse_stop_spec;
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing_changes::{first_value, parse_form_pairs};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::responses::with_flash_redirect;

fn manager_actor(role: MemberRole) -> AppResult<Actor> {
    match role {
        MemberRole::Owner => Ok(Actor::Owner),
        MemberRole::Manager => Ok(Actor::Manager),
        _ => Err(AppError::Forbidden("error.permission_denied")),
    }
}

async fn ensure_assign(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::FleetDeliveryAssign,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;
    Ok(())
}

pub async fn create_trip_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    let csrf = first_value(&pairs, "_csrf").unwrap_or_default();
    verify_csrf(&tenant.auth, &csrf)?;
    let actor = manager_actor(tenant.role)?;
    ensure_assign(&state, &tenant).await?;

    let trip_id = first_value(&pairs, "trip_id");
    let courier_id = first_value(&pairs, "courier_id").unwrap_or_default();
    let parse_specs = |key: &str| -> AppResult<Vec<(String, i64)>> {
        pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| {
                parse_stop_spec(v).ok_or(AppError::Validation("fleet.error.invalid_trip"))
            })
            .collect()
    };
    let ordered = parse_specs("ordered_stop")?;
    let stop_list = parse_specs("stop")?;
    let stops = if !ordered.is_empty() && !stop_list.is_empty() {
        let ordered_set: HashSet<&(String, i64)> = ordered.iter().collect();
        let stop_set: HashSet<&(String, i64)> = stop_list.iter().collect();
        if ordered_set.len() != ordered.len()
            || stop_set.len() != stop_list.len()
            || ordered_set != stop_set
        {
            return Err(AppError::Validation("fleet.error.invalid_trip"));
        }
        ordered
    } else if !ordered.is_empty() {
        ordered
    } else {
        stop_list
    };

    trips::create_trip(
        &state.pool,
        &tenant.establishment.id,
        trip_id.as_deref(),
        &courier_id,
        &stops,
        actor,
        &tenant.auth.account.id,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/fleet",
        false,
        "fleet.flash.trip_created",
        state.config.cookie_secure,
    ))
}

pub async fn dashboard_reorder_stops_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    let csrf = first_value(&pairs, "_csrf").unwrap_or_default();
    verify_csrf(&tenant.auth, &csrf)?;
    let _ = manager_actor(tenant.role)?;
    ensure_assign(&state, &tenant).await?;

    let version: i64 = first_value(&pairs, "version")
        .and_then(|v| v.parse().ok())
        .ok_or(AppError::Validation("fleet.error.invalid_trip"))?;
    let delivery_ids: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k == "delivery_id")
        .map(|(_, v)| v.clone())
        .collect();

    trips::reorder_trip_stops(
        &state.pool,
        &tenant.establishment.id,
        &id,
        version,
        &delivery_ids,
        None,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/fleet",
        false,
        "fleet.flash.trip_updated",
        state.config.cookie_secure,
    ))
}

pub async fn courier_reorder_stops_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    let csrf = first_value(&pairs, "_csrf").unwrap_or_default();
    verify_csrf(&tenant.auth, &csrf)?;
    let courier = ensure_courier_context(&state, &tenant).await?;

    let version: i64 = first_value(&pairs, "version")
        .and_then(|v| v.parse().ok())
        .ok_or(AppError::Validation("fleet.error.invalid_trip"))?;
    let delivery_ids: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k == "delivery_id")
        .map(|(_, v)| v.clone())
        .collect();

    trips::reorder_trip_stops(
        &state.pool,
        &tenant.establishment.id,
        &id,
        version,
        &delivery_ids,
        Some(&courier.id),
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/courier",
        false,
        "fleet.flash.trip_updated",
        state.config.cookie_secure,
    ))
}

pub async fn courier_pickup_trip_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    let csrf = first_value(&pairs, "_csrf").unwrap_or_default();
    verify_csrf(&tenant.auth, &csrf)?;
    let courier = ensure_courier_context(&state, &tenant).await?;
    let idempotency_key = first_value(&pairs, "idempotency_key").unwrap_or_default();
    let expected_stops: Vec<(String, i64)> = pairs
        .iter()
        .filter(|(k, _)| k == "stop")
        .map(|(_, v)| parse_stop_spec(v).ok_or(AppError::Validation("fleet.error.invalid_trip")))
        .collect::<AppResult<Vec<_>>>()?;

    trips::pickup_trip(
        &state.pool,
        &tenant.establishment.id,
        &id,
        &courier.id,
        &tenant.auth.account.id,
        &expected_stops,
        &idempotency_key,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/courier",
        false,
        "fleet.flash.delivery_updated",
        state.config.cookie_secure,
    ))
}
