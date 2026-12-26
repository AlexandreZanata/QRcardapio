//! Owner/manager kitchen settings handlers for paired screens and station lifecycle.

use axum::Form;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::{devices, stations};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::domain::kitchen::devices::{DeviceMode, MAX_DEVICES_PER_EST};
use crate::domain::kitchen::format_local_time;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::kitchen_devices::KitchenDeviceRow;
use crate::infrastructure::database::queries::kitchen_dispatch::establishment_time_zone;
use crate::infrastructure::database::queries::{list_categories_for_est, list_products_for_est};
use crate::rendering::kitchen::{
    KitchenSettingsTemplate, KitchenStaffView, RoutingRuleView, SectorOptionView, StationCardView,
};
use crate::rendering::kitchen_extra::{KitchenDeviceView, OneTimePairingCodeView};
use crate::rendering::{FlashMessage, PageMeta, render_html};

#[derive(Deserialize)]
pub struct CsrfForm {
    pub(super) _csrf: String,
}

#[derive(Deserialize)]
pub struct CreateDeviceForm {
    _csrf: String,
    name: String,
    target: String,
}

#[derive(Deserialize)]
pub struct RenameDeviceForm {
    _csrf: String,
    name: String,
}

pub(super) async fn ensure_configure(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::KitchenStationConfigure,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    Ok(())
}

pub(crate) async fn render_settings_page(
    state: &AppState,
    locale: Locale,
    tenant: TenantContext,
    flash: Option<FlashMessage>,
    one_time_code: Option<OneTimePairingCodeView>,
    error_key: Option<&'static str>,
    status: StatusCode,
) -> AppResult<Response> {
    let est_id = &tenant.establishment.id;
    let sectors = stations::list_sectors(&state.pool, est_id).await?;
    let station_rows = stations::list_stations(&state.pool, est_id).await?;
    let rules = stations::list_routing_rules(&state.pool, est_id).await?;
    let products = list_products_for_est(&state.pool, est_id).await?;
    let categories = list_categories_for_est(&state.pool, est_id).await?;
    let staff = stations::list_staff(&state.pool, est_id).await?;
    let device_rows = devices::list_screens(&state.pool, est_id).await?;
    let tz = establishment_time_zone(&state.pool, est_id).await?;
    let now = Utc::now();
    let device_count = device_rows
        .iter()
        .filter(|row| row.revoked_at.is_none())
        .count();
    let device_views: Vec<KitchenDeviceView> = device_rows
        .into_iter()
        .map(|row| device_to_view(row, &tz, now))
        .collect();

    let base = state.config.public_base_url.trim_end_matches('/');
    let host = base.split_once("://").map_or(base, |(_, host)| host);
    let tpl = KitchenSettingsTemplate {
        pair_url: format!("{host}/kitchen/pair"),
        page: PageMeta::new(locale, "kitchen.settings.heading", flash)
            .with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "kitchen",
        csrf_token: tenant.auth.csrf_token,
        sectors: sectors
            .into_iter()
            .map(|s| SectorOptionView {
                id: s.id,
                name: s.name,
                position: s.position,
            })
            .collect(),
        stations: station_rows
            .into_iter()
            .map(|s| StationCardView {
                id: s.id,
                name: s.name,
                sector_name: s.sector_name,
                is_default: s.is_default != 0,
                is_active: s.is_active != 0,
                delay_warn_minutes: s.delay_warn_minutes,
                delay_critical_minutes: s.delay_critical_minutes,
                queued: 0,
                in_progress: 0,
                ready: 0,
            })
            .collect(),
        rules: rules
            .into_iter()
            .map(|r| {
                let (target_kind_key, target_name) = if r.product_id.is_some() {
                    ("kitchen.routing.product", r.product_name)
                } else {
                    ("kitchen.routing.category", r.category_name)
                };
                RoutingRuleView {
                    id: r.id,
                    station_name: r.station_name,
                    target_kind_key,
                    target_name,
                }
            })
            .collect(),
        products: products.into_iter().map(|p| (p.id, p.name)).collect(),
        categories: categories.into_iter().map(|c| (c.id, c.name)).collect(),
        staff: staff
            .into_iter()
            .map(|s| KitchenStaffView {
                account_id: s.account_id,
                email: s.email,
            })
            .collect(),
        devices: device_views,
        device_count,
        device_limit: MAX_DEVICES_PER_EST,
        one_time_code,
        error_key,
    };
    render_html(&tpl, status)
}

fn is_future(iso: Option<&str>, now: DateTime<Utc>) -> bool {
    iso.and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .is_some_and(|dt| dt.with_timezone(&Utc) > now)
}

fn device_to_view(row: KitchenDeviceRow, tz: &str, now: DateTime<Utc>) -> KitchenDeviceView {
    let is_dispatch = row.mode == DeviceMode::Dispatch.as_str();
    let is_revoked = row.revoked_at.is_some();
    let has_active_token = !is_revoked && is_future(row.token_expires_at.as_deref(), now);
    let has_active_code = row.pairing_code_used_at.is_none()
        && is_future(row.pairing_code_expires_at.as_deref(), now);
    let (status_key, status_badge_class) = if has_active_token {
        ("kitchen.devices.status_paired", "badge-success")
    } else if has_active_code {
        ("kitchen.devices.status_pending", "badge-warn")
    } else if is_revoked {
        ("kitchen.devices.status_disconnected", "badge-neutral")
    } else {
        ("kitchen.devices.status_expired", "badge-neutral")
    };
    let last_seen_label = row
        .last_seen_at
        .as_deref()
        .map(|raw| format_local_time(raw, tz, now));
    KitchenDeviceView {
        id: row.id,
        name: row.name,
        target_label: row.station_name,
        is_dispatch,
        status_key,
        status_badge_class,
        last_seen_at: row.last_seen_at,
        last_seen_label,
        can_new_code: true,
        // An expired screen still counts towards the limit, so it can always be released.
        can_disconnect: !is_revoked,
    }
}

pub async fn create_device_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CreateDeviceForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    let (jar, _old_flash) = take_flash(jar);
    match devices::create_screen(
        &state.pool,
        &tenant.establishment.id,
        &form.name,
        &form.target,
    )
    .await
    {
        Ok(issued) => {
            let tz = establishment_time_zone(&state.pool, &tenant.establishment.id).await?;
            let expires_label = format_local_time(&issued.expires_at, &tz, Utc::now());
            let res = render_settings_page(
                &state,
                locale,
                tenant,
                Some(FlashMessage {
                    is_error: false,
                    key: "kitchen.flash.device_created".to_owned(),
                }),
                Some(OneTimePairingCodeView {
                    device_name: issued.device_name,
                    code: issued.code,
                    expires_at: issued.expires_at,
                    expires_label,
                }),
                None,
                StatusCode::OK,
            )
            .await?;
            Ok((jar, res).into_response())
        }
        Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => {
            let res = render_settings_page(
                &state,
                locale,
                tenant,
                None,
                None,
                Some(err.i18n_key()),
                err.status_code(),
            )
            .await?;
            Ok((jar, res).into_response())
        }
        Err(err) => Err(err),
    }
}

pub async fn rename_device_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(device_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<RenameDeviceForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    devices::rename_screen(
        &state.pool,
        &tenant.establishment.id,
        &device_id,
        &form.name,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn new_code_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(device_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    let (jar, _old_flash) = take_flash(jar);
    match devices::regenerate_code(&state.pool, &tenant.establishment.id, &device_id).await {
        Ok(issued) => {
            let tz = establishment_time_zone(&state.pool, &tenant.establishment.id).await?;
            let expires_label = format_local_time(&issued.expires_at, &tz, Utc::now());
            let res = render_settings_page(
                &state,
                locale,
                tenant,
                Some(FlashMessage {
                    is_error: false,
                    key: "kitchen.flash.device_code_renewed".to_owned(),
                }),
                Some(OneTimePairingCodeView {
                    device_name: issued.device_name,
                    code: issued.code,
                    expires_at: issued.expires_at,
                    expires_label,
                }),
                None,
                StatusCode::OK,
            )
            .await?;
            Ok((jar, res).into_response())
        }
        Err(err @ AppError::Conflict(_)) => {
            let res = render_settings_page(
                &state,
                locale,
                tenant,
                None,
                None,
                Some(err.i18n_key()),
                err.status_code(),
            )
            .await?;
            Ok((jar, res).into_response())
        }
        Err(err) => Err(err),
    }
}

pub async fn disconnect_device_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(device_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    devices::disconnect_screen(&state.pool, &tenant.establishment.id, &device_id).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.device_disconnected",
        state.config.cookie_secure,
    ))
}
