use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;
use uuid::Uuid;

use super::form_amounts::{optional_amount, signed_amount};
use super::view_helpers::{board_delivery_card, build_trip_views, history_delivery_card};
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::fleet::access::staff_access;
use crate::application::fleet::couriers::{self, CourierInput};
use crate::application::fleet::deliveries::{
    self, DeliveryTransitionInput, PayoutInput, RegisterDeliveryInput,
};
use crate::application::fleet::dispatch_settings::{self, DispatchSettingsInput};
use crate::application::fleet::{locations, offers};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::{Actor, DeliveryState};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::fleet::{DeliverySource, PayoutKind};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::format_price;
use crate::infrastructure::database::queries::{
    fleet_deliveries, fleet_offers, fleet_trips, fleet_views,
};
use crate::rendering::fleet::{
    CourierOptionView, DispatchSettingsView, FleetBoardTemplate, FleetCouriersTemplate,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct RegisterDeliveryForm {
    _csrf: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    external_reference: String,
    #[serde(default)]
    recipient_label: String,
    dropoff_address: String,
    #[serde(default)]
    notes: String,
    collect: Option<String>,
    /// Older name, in centavos; accepted while open pages may still send it.
    #[serde(default)]
    collect_centavos: String,
}

#[derive(Deserialize)]
pub struct TransitionForm {
    _csrf: String,
    to: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    courier_id: String,
    #[serde(default)]
    proof_code: String,
    #[serde(default)]
    proof_note: String,
    #[serde(default)]
    incident_reason: String,
    #[serde(default)]
    incident_note: String,
}

#[derive(Deserialize)]
pub struct CourierForm {
    _csrf: String,
    display_name: String,
    #[serde(default)]
    phone: String,
    #[serde(default = "default_vehicle")]
    vehicle_kind: String,
    fee_per_delivery: Option<String>,
    /// Older name, in centavos; accepted while open pages may still send it.
    #[serde(default)]
    fee_per_delivery_centavos: String,
}

fn default_vehicle() -> String {
    "motorcycle".into()
}

#[derive(Deserialize)]
pub struct AvailabilityForm {
    _csrf: String,
    status: String,
}

#[derive(Deserialize)]
pub struct SettingsForm {
    _csrf: String,
    proof_mode: String,
    #[serde(default)]
    has_dispatch_settings: String,
    #[serde(default)]
    auto_assign_enabled: String,
    #[serde(default)]
    offer_timeout_seconds: String,
    #[serde(default)]
    max_active_per_courier: String,
    #[serde(default)]
    customer_tracking_enabled: String,
}

#[derive(Deserialize)]
pub struct PayoutForm {
    _csrf: String,
    courier_id: String,
    kind: String,
    amount: Option<String>,
    /// Older name, in centavos; accepted while open pages may still send it.
    #[serde(default)]
    amount_centavos: String,
    #[serde(default)]
    reverses_entry_id: String,
    #[serde(default)]
    note: String,
}

fn form_error(state: &AppState, jar: CookieJar, back: &str, key: &'static str) -> Response {
    with_flash_redirect(jar, back, true, key, state.config.cookie_secure).into_response()
}

fn manager_actor(role: MemberRole) -> AppResult<Actor> {
    match role {
        MemberRole::Owner => Ok(Actor::Owner),
        MemberRole::Manager => Ok(Actor::Manager),
        _ => Err(AppError::Forbidden("error.permission_denied")),
    }
}

async fn ensure_op(state: &AppState, tenant: &TenantContext, op: Operation) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        op,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;
    Ok(())
}

pub async fn locations_json(
    State(state): State<AppState>,
    tenant: TenantContext,
) -> AppResult<Response> {
    let _ = manager_actor(tenant.role)?;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
    )
    .await?;
    if !access.board {
        return Err(AppError::Forbidden("error.subscription_required"));
    }
    let map = locations::active_locations_for_board(
        &state.pool,
        &state.courier_locations,
        &tenant.establishment.id,
        Utc::now().timestamp(),
    )
    .await?;
    let mut rows: Vec<_> = map.into_values().collect();
    rows.sort_by(|a, b| a.delivery_id.cmp(&b.delivery_id));
    Ok((StatusCode::OK, Json(rows)).into_response())
}

pub async fn board_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let est_id = &tenant.establishment.id;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        est_id,
        tenant.role,
    )
    .await?;
    if !access.board {
        return Err(AppError::Forbidden("error.subscription_required"));
    }
    let now = Utc::now();
    let now_unix = now.timestamp();
    let active_rows = fleet_views::list_board_active_deliveries(&state.pool, est_id).await?;
    let history_rows = fleet_deliveries::list_recent_history(&state.pool, est_id, 20).await?;
    let courier_rows = couriers::list_couriers(&state.pool, est_id).await?;
    let active_locs = locations::active_locations_for_board(
        &state.pool,
        &state.courier_locations,
        est_id,
        now_unix,
    )
    .await?;
    let settings = dispatch_settings::get_settings(&state.pool, est_id).await?;
    let offer_stats: HashMap<String, _> =
        fleet_offers::list_delivery_offer_stats(&state.pool, est_id)
            .await?
            .into_iter()
            .map(|s| (s.delivery_id.clone(), s))
            .collect();
    let raw_trips = fleet_trips::list_active_trips_for_establishment(&state.pool, est_id).await?;

    let mut cards = Vec::with_capacity(active_rows.len());
    let mut cards_by_id = HashMap::with_capacity(active_rows.len());
    for d in active_rows {
        let loc = active_locs.get(&d.id).map(|l| l.display_text());
        let stats = offer_stats.get(&d.id);
        let open_exp = stats
            .and_then(|s| s.open_offer_expires_at)
            .filter(|&exp| d.state == "pending" && exp > now_unix);
        let open_courier =
            open_exp.and_then(|_| stats.and_then(|s| s.open_offer_courier_name.clone()));
        let open_secs = open_courier
            .as_ref()
            .and(open_exp)
            .map(|exp| (exp - now_unix).max(0));
        let open_expires_at = open_courier.as_ref().and(open_exp);
        let order_is_ready = d.source != "order" || d.order_state.as_deref() == Some("ready");
        let eligible_for_offers = settings.auto_assign_enabled != 0
            && d.state == "pending"
            && d.assignment_no == 0
            && order_is_ready
            && open_courier.is_none()
            && offers::is_delivery_eligible_for_auto_assign(
                &d.created_at,
                settings.auto_assign_since.as_deref(),
                now,
            );
        let no_courier_notice_key = if eligible_for_offers
            && offers::delivery_has_no_courier_left(
                &state.pool,
                est_id,
                &d.id,
                settings.max_active_per_courier,
            )
            .await?
        {
            if stats.is_some_and(|s| s.total_offer_count > 0) {
                Some("fleet.offers.none_accepted")
            } else {
                Some("fleet.offers.none_available")
            }
        } else {
            None
        };
        let waiting = access.assign && eligible_for_offers && no_courier_notice_key.is_none();
        let mut card = board_delivery_card(
            d,
            locale,
            loc,
            open_courier,
            open_secs,
            open_expires_at,
            no_courier_notice_key,
        );
        card.offer_waiting = waiting;
        cards.push(card.id.clone());
        cards_by_id.insert(card.id.clone(), card);
    }

    let active_trips = build_trip_views(raw_trips, &mut cards_by_id);
    let active_deliveries: Vec<_> = cards
        .into_iter()
        .filter_map(|id| cards_by_id.remove(&id))
        .collect();
    let has_pending_deliveries = active_deliveries.iter().any(|d| d.state == "pending");
    let (jar, flash) = take_flash(jar);

    let tpl = FleetBoardTemplate {
        page: PageMeta::new(locale, "fleet.board.heading", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "fleet",
        csrf_token: tenant.auth.csrf_token,
        can_register: access.register,
        can_assign: access.assign,
        can_manage_couriers: access.manage_couriers,
        active_deliveries,
        active_trips,
        has_pending_deliveries,
        new_trip_id: Uuid::now_v7().to_string(),
        server_now_unix: now_unix,
        history: history_rows
            .into_iter()
            .map(|d| history_delivery_card(d, locale))
            .collect(),
        couriers: courier_rows
            .into_iter()
            .filter(|c| c.is_active != 0)
            .map(|c| CourierOptionView {
                id: c.id,
                display_name: c.display_name,
                phone: c.phone,
                vehicle_kind: c.vehicle_kind,
                availability: c.availability,
                fee_formatted: format_price(c.fee_per_delivery_centavos, locale),
                is_active: c.is_active != 0,
                account_linked: c.account_id.is_some(),
            })
            .collect(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn register_delivery_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<RegisterDeliveryForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_op(&state, &tenant, Operation::FleetDeliveryRegister).await?;
    let collect_centavos = match optional_amount(form.collect.as_deref(), &form.collect_centavos) {
        Ok(value) => value,
        Err(key) => return Ok(form_error(&state, jar, "/dashboard/fleet", key)),
    };
    let source = match form.source.as_str() {
        "external" => DeliverySource::External,
        _ => DeliverySource::Manual,
    };
    // The confirmation code shows on the delivery card; it never goes into a URL.
    deliveries::register_delivery(
        &state.pool,
        RegisterDeliveryInput {
            establishment_id: &tenant.establishment.id,
            source,
            external_reference: &form.external_reference,
            recipient_label: &form.recipient_label,
            dropoff_address: &form.dropoff_address,
            notes: &form.notes,
            collect_centavos,
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/fleet",
        false,
        "fleet.flash.delivery_created",
        state.config.cookie_secure,
    ))
}

pub async fn transition_delivery_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<TransitionForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let actor = manager_actor(tenant.role)?;
    let to_state: DeliveryState = form
        .to
        .parse()
        .map_err(|_| AppError::Conflict("fleet.error.state_conflict"))?;
    let required_op = match to_state {
        DeliveryState::Assigned | DeliveryState::Pending => Operation::FleetDeliveryAssign,
        _ => Operation::FleetDeliveryComplete,
    };
    ensure_op(&state, &tenant, required_op).await?;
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
            actor,
            actor_account_id: Some(&tenant.auth.account.id),
            courier_id: Some(&form.courier_id),
            proof_code: Some(&form.proof_code),
            proof_note: Some(&form.proof_note),
            incident_reason: Some(&form.incident_reason),
            incident_note: Some(&form.incident_note),
            idempotency_key: None,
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
        "/dashboard/fleet",
        false,
        "fleet.flash.delivery_updated",
        state.config.cookie_secure,
    ))
}

pub async fn couriers_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    ensure_op(&state, &tenant, Operation::FleetCourierManage).await?;
    let est_id = &tenant.establishment.id;
    let proof_mode = couriers::get_proof_mode(&state.pool, est_id).await?;
    let dispatch = dispatch_settings::get_settings(&state.pool, est_id).await?;
    let rows = couriers::list_couriers(&state.pool, est_id).await?;
    let (jar, flash) = take_flash(jar);
    let tpl = FleetCouriersTemplate {
        page: PageMeta::new(locale, "fleet.couriers.heading", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "fleet",
        csrf_token: tenant.auth.csrf_token,
        proof_mode: proof_mode.as_str().to_owned(),
        dispatch: DispatchSettingsView {
            auto_assign_enabled: dispatch.auto_assign_enabled != 0,
            offer_timeout_seconds: dispatch.offer_timeout_seconds,
            max_active_per_courier: dispatch.max_active_per_courier,
            customer_tracking_enabled: dispatch.customer_tracking_enabled != 0,
        },
        couriers: rows
            .into_iter()
            .map(|c| CourierOptionView {
                id: c.id,
                display_name: c.display_name,
                phone: c.phone,
                vehicle_kind: c.vehicle_kind,
                availability: c.availability,
                fee_formatted: format_price(c.fee_per_delivery_centavos, locale),
                is_active: c.is_active != 0,
                account_linked: c.account_id.is_some(),
            })
            .collect(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn create_courier_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CourierForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_op(&state, &tenant, Operation::FleetCourierManage).await?;
    let fee_per_delivery_centavos = match optional_amount(
        form.fee_per_delivery.as_deref(),
        &form.fee_per_delivery_centavos,
    ) {
        Ok(value) => value,
        Err(key) => return Ok(form_error(&state, jar, "/dashboard/fleet/couriers", key)),
    };
    couriers::create_courier(
        &state.pool,
        CourierInput {
            establishment_id: &tenant.establishment.id,
            display_name: &form.display_name,
            phone: &form.phone,
            vehicle_kind: &form.vehicle_kind,
            fee_per_delivery_centavos,
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/fleet/couriers",
        false,
        "fleet.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn set_courier_availability_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<AvailabilityForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_op(&state, &tenant, Operation::FleetCourierManage).await?;
    couriers::set_availability(
        &state.pool,
        &tenant.establishment.id,
        &id,
        &form.status,
        Some(&tenant.auth.account.id),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/fleet/couriers",
        false,
        "fleet.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn save_settings_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<SettingsForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_op(&state, &tenant, Operation::FleetCourierManage).await?;
    let dispatch = if form.has_dispatch_settings == "1" {
        let timeout = form
            .offer_timeout_seconds
            .trim()
            .parse::<i64>()
            .map_err(|_| AppError::Validation("fleet.error.invalid_offer_timeout"))?;
        let max_active = form
            .max_active_per_courier
            .trim()
            .parse::<i64>()
            .map_err(|_| AppError::Validation("fleet.error.invalid_max_active"))?;
        Some(DispatchSettingsInput {
            auto_assign_enabled: matches!(form.auto_assign_enabled.trim(), "1" | "true" | "on"),
            offer_timeout_seconds: timeout,
            max_active_per_courier: max_active,
            customer_tracking_enabled: matches!(
                form.customer_tracking_enabled.trim(),
                "1" | "true" | "on"
            ),
        })
    } else {
        None
    };
    dispatch_settings::save_all_settings(
        &state.pool,
        &tenant.establishment.id,
        &form.proof_mode,
        dispatch,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/fleet/couriers",
        false,
        "fleet.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn record_payout_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<PayoutForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let _ = manager_actor(tenant.role)?;
    let kind =
        PayoutKind::parse(&form.kind).ok_or(AppError::Validation("fleet.error.invalid_payout"))?;
    let typed = form.amount.as_deref().map(str::trim);
    let legacy = form.amount_centavos.trim();
    let amount_centavos = if kind == PayoutKind::Reversal && typed.unwrap_or(legacy).is_empty() {
        0
    } else if let Some(reais) = typed {
        match signed_amount(reais) {
            Ok(value) => value,
            Err(key) => return Ok(form_error(&state, jar, "/dashboard/fleet/payouts", key)),
        }
    } else {
        legacy
            .parse::<i64>()
            .map_err(|_| AppError::Validation("fleet.error.invalid_payout"))?
    };
    deliveries::record_payout_entry(
        &state.pool,
        PayoutInput {
            establishment_id: &tenant.establishment.id,
            courier_id: &form.courier_id,
            kind,
            amount_centavos,
            reverses_entry_id: Some(&form.reverses_entry_id),
            note: &form.note,
            created_by_account_id: &tenant.auth.account.id,
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/fleet/payouts",
        false,
        "fleet.flash.payout_saved",
        state.config.cookie_secure,
    ))
}
