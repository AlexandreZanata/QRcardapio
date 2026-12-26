use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::fleet::access::staff_access;
use crate::application::fleet::couriers::{self, CourierInput};
use crate::application::fleet::deliveries::{
    self, DeliveryTransitionInput, PayoutInput, RegisterDeliveryInput,
};
use crate::application::fleet::locations;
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
use crate::infrastructure::database::queries::fleet_deliveries;
use crate::rendering::fleet::{
    BalanceRowView, CourierOptionView, DeliveryCardView, FleetBoardTemplate, FleetCouriersTemplate,
    FleetPayoutsTemplate, PayoutEntryView,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct BoardQuery {
    #[serde(default)]
    proof_code: Option<String>,
}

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
    #[serde(default)]
    collect_centavos: i64,
}

#[derive(Deserialize)]
pub struct TransitionForm {
    _csrf: String,
    to: String,
    version: i64,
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
    #[serde(default)]
    fee_per_delivery_centavos: i64,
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
}

#[derive(Deserialize)]
pub struct PayoutForm {
    _csrf: String,
    courier_id: String,
    kind: String,
    #[serde(default)]
    amount_centavos: i64,
    #[serde(default)]
    reverses_entry_id: String,
    #[serde(default)]
    note: String,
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

fn map_delivery(
    d: fleet_deliveries::FleetDeliveryRow,
    locale: crate::i18n::Locale,
    location_text: Option<String>,
) -> DeliveryCardView {
    DeliveryCardView {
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
        location_text,
    }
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
    Query(query): Query<BoardQuery>,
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
    let active_rows = fleet_deliveries::list_active_deliveries(&state.pool, est_id).await?;
    let history_rows = fleet_deliveries::list_recent_history(&state.pool, est_id, 20).await?;
    let courier_rows = couriers::list_couriers(&state.pool, est_id).await?;
    let active_locs = locations::active_locations_for_board(
        &state.pool,
        &state.courier_locations,
        est_id,
        Utc::now().timestamp(),
    )
    .await?;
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
        active_deliveries: active_rows
            .into_iter()
            .map(|d| {
                let loc = active_locs.get(&d.id).map(|l| l.display_text());
                map_delivery(d, locale, loc)
            })
            .collect(),
        history: history_rows
            .into_iter()
            .map(|d| map_delivery(d, locale, None))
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
        last_proof_code: query
            .proof_code
            .filter(|c| c.len() == 4 && c.chars().all(|ch| ch.is_ascii_digit())),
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
    let source = match form.source.as_str() {
        "external" => DeliverySource::External,
        _ => DeliverySource::Manual,
    };
    let (_id, proof_code) = deliveries::register_delivery(
        &state.pool,
        RegisterDeliveryInput {
            establishment_id: &tenant.establishment.id,
            source,
            external_reference: &form.external_reference,
            recipient_label: &form.recipient_label,
            dropoff_address: &form.dropoff_address,
            notes: &form.notes,
            collect_centavos: form.collect_centavos,
        },
    )
    .await?;
    let target = match proof_code {
        Some(code) => format!("/dashboard/fleet?proof_code={code}"),
        None => "/dashboard/fleet".to_owned(),
    };
    Ok(with_flash_redirect(
        jar,
        &target,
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
    deliveries::transition_delivery(
        &state.pool,
        DeliveryTransitionInput {
            establishment_id: &tenant.establishment.id,
            delivery_id: &id,
            to_state,
            expected_version: form.version,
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
    couriers::create_courier(
        &state.pool,
        CourierInput {
            establishment_id: &tenant.establishment.id,
            display_name: &form.display_name,
            phone: &form.phone,
            vehicle_kind: &form.vehicle_kind,
            fee_per_delivery_centavos: form.fee_per_delivery_centavos,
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
    couriers::set_proof_mode(&state.pool, &tenant.establishment.id, &form.proof_mode).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/fleet/couriers",
        false,
        "fleet.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn payouts_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let _ = manager_actor(tenant.role)?;
    let est_id = &tenant.establishment.id;
    let balances = fleet_deliveries::list_payout_balances(&state.pool, est_id).await?;
    let entries = fleet_deliveries::list_recent_payout_entries(&state.pool, est_id, 50).await?;
    let courier_rows = couriers::list_couriers(&state.pool, est_id).await?;
    let (jar, flash) = take_flash(jar);
    let tpl = FleetPayoutsTemplate {
        page: PageMeta::new(locale, "fleet.payouts.heading", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "fleet",
        csrf_token: tenant.auth.csrf_token,
        balances: balances
            .into_iter()
            .map(|b| BalanceRowView {
                courier_id: b.courier_id,
                display_name: b.display_name,
                balance_formatted: format_price(b.balance_centavos, locale),
            })
            .collect(),
        entries: entries
            .into_iter()
            .map(|e| PayoutEntryView {
                id: e.id,
                courier_name: e.courier_name,
                kind: e.kind,
                amount_formatted: format_price(e.amount_centavos, locale),
                note: e.note,
                created_at: e.created_at,
            })
            .collect(),
        couriers: courier_rows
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
    deliveries::record_payout_entry(
        &state.pool,
        PayoutInput {
            establishment_id: &tenant.establishment.id,
            courier_id: &form.courier_id,
            kind,
            amount_centavos: form.amount_centavos,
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
