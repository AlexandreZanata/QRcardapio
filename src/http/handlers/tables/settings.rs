use axum::Form;
use axum::extract::{Path, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::{Denial, authorize_with_catalog};
use crate::application::tables::{TABLE_CATALOG_CHANNEL, orders as table_orders};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::domain::tables::{TableSettings, validate_label};
use crate::error::{AppError, AppResult};
use crate::http::handlers::categories::CsrfOnlyForm;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::infrastructure::database::queries::{catalog_snapshots, tables as queries};
use crate::qr::{generate_inline_svg, generate_png, generate_svg};
use crate::rendering::tables::{TablePrintQrTemplate, TablesSettingsTemplate};
use crate::rendering::{PageMeta, render_html};

const SETTINGS_PATH: &str = "/dashboard/tables/settings";

async fn authorize_settings(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::TablesSettingsManage,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    Ok(())
}

pub async fn settings_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    authorize_settings(&state, &tenant).await?;
    let est = &tenant.establishment;
    let settings = queries::get_settings_or_default(&state.pool, &est.id).await?;
    let table_list = queries::list_tables(&state.pool, &est.id).await?;
    let staff = queries::list_staff(&state.pool, &est.id).await?;
    let snapshot_version = catalog_snapshots::current(&state.pool, &est.id, TABLE_CATALOG_CHANNEL)
        .await?
        .map(|s| s.version);
    let (jar, flash) = take_flash(jar);
    let tpl = TablesSettingsTemplate {
        page: PageMeta::new(locale, "tables.settings.heading", flash),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "tables",
        csrf_token: tenant.auth.csrf_token,
        settings,
        tables: table_list,
        staff,
        snapshot_version,
        public_base_url: state.config.public_base_url.clone(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

#[derive(Deserialize)]
pub struct TableSettingsForm {
    _csrf: String,
    #[serde(default)]
    accept_cash: Option<String>,
    #[serde(default)]
    accept_card_terminal: Option<String>,
    #[serde(default)]
    accept_pix: Option<String>,
    #[serde(default)]
    service_fee_bps: i64,
}

pub async fn save_settings_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<TableSettingsForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_settings(&state, &tenant).await?;
    if !(0..=2000).contains(&form.service_fee_bps) {
        return Err(AppError::Validation("error.tables_invalid_service_fee"));
    }
    queries::save_settings(
        &state.pool,
        &TableSettings {
            establishment_id: tenant.establishment.id.clone(),
            accept_cash: form.accept_cash.is_some(),
            accept_card_terminal: form.accept_card_terminal.is_some(),
            accept_pix: form.accept_pix.is_some(),
            service_fee_bps: form.service_fee_bps,
            updated_at: String::new(),
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "tables.settings.saved",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct TableForm {
    _csrf: String,
    label: String,
    #[serde(default)]
    area: String,
    #[serde(default)]
    capacity: i64,
    #[serde(default)]
    position: i64,
    #[serde(default)]
    is_active: Option<String>,
}

pub async fn create_table_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<TableForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_settings(&state, &tenant).await?;
    let label = validate_label(&form.label).map_err(AppError::Validation)?;
    let capacity = if form.capacity == 0 { 4 } else { form.capacity };
    if !(1..=60).contains(&capacity) || form.position < 0 {
        return Err(AppError::Validation("error.tables_invalid_capacity"));
    }
    let area: String = form.area.trim().chars().take(40).collect();
    queries::create_table(
        &state.pool,
        &tenant.establishment.id,
        &label,
        &area,
        capacity,
        form.position,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "tables.settings.table_created",
        state.config.cookie_secure,
    ))
}

pub async fn update_table_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(table_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<TableForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_settings(&state, &tenant).await?;
    let label = validate_label(&form.label).map_err(AppError::Validation)?;
    if !(1..=60).contains(&form.capacity) || form.position < 0 {
        return Err(AppError::Validation("error.tables_invalid_capacity"));
    }
    let area: String = form.area.trim().chars().take(40).collect();
    let updated = queries::update_table(
        &state.pool,
        &tenant.establishment.id,
        &table_id,
        &label,
        &area,
        form.capacity,
        form.position,
        form.is_active.is_some(),
    )
    .await?;
    if !updated {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "tables.settings.table_updated",
        state.config.cookie_secure,
    ))
}

pub async fn reissue_qr_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(table_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_settings(&state, &tenant).await?;
    if queries::reissue_qr_token(&state.pool, &tenant.establishment.id, &table_id)
        .await?
        .is_none()
    {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "tables.settings.qr_reissued",
        state.config.cookie_secure,
    ))
}

pub async fn publish_catalog_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    table_orders::publish_table_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "tables.settings.catalog_published",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct AssignStaffForm {
    _csrf: String,
    email: String,
    role: String,
}

pub async fn assign_staff_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<AssignStaffForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_settings(&state, &tenant).await?;
    let assigned = queries::assign_staff_role(
        &state.pool,
        &tenant.establishment.id,
        &form.email,
        &form.role,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        !assigned,
        if assigned {
            "tables.settings.staff_saved"
        } else {
            "error.tables_staff_not_found"
        },
        state.config.cookie_secure,
    ))
}

pub async fn remove_staff_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(account_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_settings(&state, &tenant).await?;
    queries::remove_staff_role(&state.pool, &tenant.establishment.id, &account_id).await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "tables.settings.staff_removed",
        state.config.cookie_secure,
    ))
}

async fn table_public_url(
    state: &AppState,
    tenant: &TenantContext,
    table_id: &str,
) -> AppResult<(String, String)> {
    let table = queries::get_table(&state.pool, &tenant.establishment.id, table_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let token = table
        .qr_token
        .ok_or(AppError::NotFound("error.not_found"))?;
    let url = format!(
        "{}/t/{token}",
        state.config.public_base_url.trim_end_matches('/')
    );
    Ok((table.label, url))
}

pub async fn table_qr_svg(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(table_id): Path<String>,
) -> AppResult<Response> {
    authorize_settings(&state, &tenant).await?;
    let (label, url) = table_public_url(&state, &tenant, &table_id).await?;
    let svg = generate_svg(&url)?;
    let safe = label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>();
    let disp = format!("attachment; filename=\"mesa-{safe}.svg\"");
    Ok((
        StatusCode::OK,
        [
            (
                CONTENT_TYPE,
                HeaderValue::from_static("image/svg+xml; charset=utf-8"),
            ),
            (
                CONTENT_DISPOSITION,
                HeaderValue::from_str(&disp)
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            ),
        ],
        svg,
    )
        .into_response())
}

pub async fn table_qr_png(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(table_id): Path<String>,
) -> AppResult<Response> {
    authorize_settings(&state, &tenant).await?;
    let (label, url) = table_public_url(&state, &tenant, &table_id).await?;
    let png = generate_png(&url)?;
    let safe = label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>();
    let disp = format!("attachment; filename=\"mesa-{safe}.png\"");
    Ok((
        StatusCode::OK,
        [
            (CONTENT_TYPE, HeaderValue::from_static("image/png")),
            (
                CONTENT_DISPOSITION,
                HeaderValue::from_str(&disp)
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            ),
        ],
        png,
    )
        .into_response())
}

pub async fn table_qr_print(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(table_id): Path<String>,
) -> AppResult<Response> {
    authorize_settings(&state, &tenant).await?;
    let (table_label, public_url) = table_public_url(&state, &tenant, &table_id).await?;
    let qr_svg = generate_inline_svg(&public_url)?;
    let tpl = TablePrintQrTemplate {
        page: PageMeta::new(locale, "tables.print.title", None),
        brand_name: tenant.establishment.name,
        table_label,
        public_url,
        qr_svg,
    };
    render_html(&tpl, StatusCode::OK)
}
