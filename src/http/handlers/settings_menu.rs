//! Settings handlers for public menu visibility/address, custom cover photo, and shared template builder.

use axum::Form;
use axum::extract::{Multipart, State};
use axum::response::Response;
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;

use super::authorize_tenant;
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::menu_profile::{
    MenuInfoInput, load_profile, remove_cover, save_menu_info, upload_cover,
};
use crate::application::usage::load_usage;
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::commerce::customer::FEDERAL_UNITS;
use crate::domain::entitlements::Operation;
use crate::domain::menu_profile::{PublicMenuProfile, format_cep};
use crate::error::{AppError, AppResult};
use crate::http::handlers::notifications;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::responses::with_flash_redirect;
use crate::i18n::Locale;
use crate::infrastructure::assets::MAX_PRODUCT_UPLOAD_BYTES;
use crate::infrastructure::database::queries::{
    business_hours, find_media_asset_for_est, is_slug_locked,
};
use crate::rendering::dashboard::SettingsTemplate;
use crate::rendering::usage::{OcrMeterView, StorageMeterView};
use crate::rendering::{FlashMessage, PageMeta, render_html};

#[derive(Deserialize, Default)]
pub struct MenuInfoForm {
    #[serde(default)]
    pub _csrf: String,
    #[serde(default)]
    pub show_hours: Option<String>,
    #[serde(default)]
    pub show_service_modes: Option<String>,
    #[serde(default)]
    pub show_address: Option<String>,
    #[serde(default)]
    pub street: String,
    #[serde(default)]
    pub street_number: String,
    #[serde(default)]
    pub complement: String,
    #[serde(default)]
    pub neighborhood: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub uf: String,
    #[serde(default)]
    pub cep: String,
}

#[derive(Deserialize)]
pub struct CsrfForm {
    pub _csrf: String,
}

#[derive(Default)]
pub(crate) struct SettingsOverrides {
    pub name: Option<String>,
    pub slug: Option<String>,
    pub description: Option<String>,
    pub description_en: Option<String>,
    pub description_es: Option<String>,
    pub accent_color: Option<String>,
    pub google_maps_url: Option<String>,
    pub google_review_url: Option<String>,
    pub menu_info: Option<PublicMenuProfile>,
    pub error_key: Option<String>,
    pub menu_info_error_key: Option<String>,
}

pub(crate) async fn build_settings_template(
    state: &AppState,
    locale: Locale,
    tenant: &TenantContext,
    flash: Option<FlashMessage>,
    overrides: SettingsOverrides,
) -> AppResult<SettingsTemplate> {
    let est = &tenant.establishment;
    let logo_url = match &est.logo_asset_id {
        Some(id) => find_media_asset_for_est(&state.pool, &est.id, id)
            .await?
            .map(|m| format!("/dashboard/media/{}", m.filename_thumb)),
        None => None,
    };
    let stored_profile = load_profile(&state.pool, &est.id).await?;
    let cover_url = match &stored_profile.cover_asset_id {
        Some(id) => find_media_asset_for_est(&state.pool, &est.id, id)
            .await?
            .map(|m| format!("/dashboard/media/{}", m.filename_thumb)),
        None => None,
    };
    let address_errors = overrides
        .menu_info
        .as_ref()
        .map(PublicMenuProfile::address_errors)
        .unwrap_or_default();
    let profile = overrides.menu_info.unwrap_or(stored_profile);
    let schedule = business_hours::load(&state.pool, &est.id).await?;
    let has_weekly_hours = schedule.weekly.iter().any(|w| !w.intervals().is_empty());
    let has_service_modes = schedule.settings.delivery || schedule.settings.pickup;
    let slug_locked = is_slug_locked(&state.pool, &est.id).await?;
    let can_configure_domains = authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
        Operation::ConfigureCustomDomain,
        billing_now().date_naive(),
    )
    .await?
    .is_ok();
    let can_export_data = authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
        Operation::ExportData,
        billing_now().date_naive(),
    )
    .await?
    .is_ok();
    let notifications_enabled = notifications::page_available(state, tenant).await?;
    let can_view_audit = Operation::ViewAudit.permits(tenant.role);
    let usage = load_usage(&state.pool, &est.id, Utc::now()).await?;

    Ok(SettingsTemplate {
        google_enabled: state.google.is_some(),
        mcp_enabled: state.config.mcp_enabled,
        can_configure_domains,
        can_export_data,
        notifications_enabled,
        can_view_audit,
        page: PageMeta::new(locale, "settings.page_title", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "settings",
        csrf_token: tenant.auth.csrf_token.clone(),
        base_host: state.config.public_base_url.clone(),
        name_value: overrides.name.unwrap_or_else(|| est.name.clone()),
        slug_value: overrides.slug.unwrap_or_else(|| est.slug.clone()),
        slug_locked,
        description_value: overrides
            .description
            .unwrap_or_else(|| est.description.clone()),
        description_en: overrides
            .description_en
            .unwrap_or_else(|| est.description_en.clone()),
        description_es: overrides
            .description_es
            .unwrap_or_else(|| est.description_es.clone()),
        accent_color: overrides
            .accent_color
            .unwrap_or_else(|| est.accent_color.clone()),
        google_maps_url: overrides
            .google_maps_url
            .or_else(|| est.google_maps_url.clone())
            .unwrap_or_default(),
        google_review_url: overrides
            .google_review_url
            .or_else(|| est.google_review_url.clone())
            .unwrap_or_default(),
        logo_url,
        cover_url,
        show_hours: profile.show_hours,
        show_service_modes: profile.show_service_modes,
        show_address: profile.show_address,
        street: profile.street,
        street_number: profile.street_number,
        complement: profile.complement,
        neighborhood: profile.neighborhood,
        city: profile.city,
        uf: profile.uf,
        cep: format_cep(&profile.cep),
        federal_units: FEDERAL_UNITS,
        has_weekly_hours,
        has_service_modes,
        address_errors,
        menu_info_error_key: overrides.menu_info_error_key,
        storage: StorageMeterView::new(usage.storage, locale),
        ocr: OcrMeterView::new(usage.ocr_pages, usage.ocr_resets_on, locale),
        error_key: overrides.error_key,
    })
}

pub async fn menu_info_submit(
    State(state): State<AppState>,
    crate::http::middleware::locale::RequestLocale(locale): crate::http::middleware::locale::RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<MenuInfoForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_tenant(&state, &tenant, Operation::EditMenuDraft).await?;

    let show_hours = form.show_hours.is_some();
    let show_service_modes = form.show_service_modes.is_some();
    let show_address = form.show_address.is_some();
    match save_menu_info(
        &state.pool,
        tenant.audit_scope(),
        MenuInfoInput {
            show_hours,
            show_service_modes,
            show_address,
            street: &form.street,
            street_number: &form.street_number,
            complement: &form.complement,
            neighborhood: &form.neighborhood,
            city: &form.city,
            uf: &form.uf,
            cep: &form.cep,
        },
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/settings",
            false,
            "settings.menu_info_saved",
            state.config.cookie_secure,
        )),
        Err(err) => {
            let typed = PublicMenuProfile {
                show_hours,
                show_service_modes,
                show_address,
                street: form.street,
                street_number: form.street_number,
                complement: form.complement,
                neighborhood: form.neighborhood,
                city: form.city,
                uf: form.uf,
                cep: form.cep,
                cover_asset_id: None,
                updated_at: String::new(),
            };
            // A wrong address is told beside its fields, everything else above the form.
            let error_key = if typed.address_errors().is_empty() {
                err.i18n_key()
            } else {
                "settings.address_error.summary"
            };
            let tpl = build_settings_template(
                &state,
                locale,
                &tenant,
                None,
                SettingsOverrides {
                    menu_info: Some(typed),
                    menu_info_error_key: Some(error_key.to_owned()),
                    ..SettingsOverrides::default()
                },
            )
            .await?;
            render_html(&tpl, err.status_code())
        }
    }
}

pub async fn upload_cover_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    mut multipart: Multipart,
) -> AppResult<Response> {
    // Check role before parsing the multipart body.
    authorize_tenant(&state, &tenant, Operation::EditMenuDraft).await?;
    let mut csrf = String::new();
    let mut cover_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::Validation("error.invalid_image"))?
    {
        let name = field.name().unwrap_or("").to_string();
        if name == "cover" {
            let bytes = field
                .bytes()
                .await
                .map_err(|_| AppError::Validation("error.image_too_large"))?;
            if bytes.len() > MAX_PRODUCT_UPLOAD_BYTES {
                return Ok(with_flash_redirect(
                    jar,
                    "/dashboard/settings",
                    true,
                    "error.image_too_large",
                    state.config.cookie_secure,
                ));
            }
            cover_bytes = Some(bytes.to_vec());
        } else if name == "_csrf" {
            csrf = field.text().await.unwrap_or_default();
        }
    }

    verify_csrf(&tenant.auth, &csrf)?;
    if state
        .rate_limiters
        .upload_account
        .check_key(&tenant.auth.account.id)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }

    let bytes = cover_bytes.unwrap_or_default();
    match upload_cover(&state.pool, &state.assets, tenant.audit_scope(), bytes).await {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/settings",
            false,
            "settings.cover_updated",
            state.config.cookie_secure,
        )),
        Err(err) => Ok(with_flash_redirect(
            jar,
            "/dashboard/settings",
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
    }
}

pub async fn remove_cover_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_tenant(&state, &tenant, Operation::EditMenuDraft).await?;
    remove_cover(&state.pool, &state.assets, tenant.audit_scope()).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/settings",
        false,
        "settings.cover_removed",
        state.config.cookie_secure,
    ))
}
