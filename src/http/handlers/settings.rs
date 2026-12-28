use axum::Form;
use axum::extract::{Multipart, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::authorize_tenant;
use super::settings_menu::{SettingsOverrides, build_settings_template};
use crate::app::AppState;
use crate::application::establishments::{
    UpdateEstablishmentInput, remove_logo, update_profile, upload_logo,
};
use crate::domain::audit::Actor;
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::infrastructure::assets::MAX_LOGO_UPLOAD_BYTES;
use crate::rendering::render_html;

#[derive(Deserialize)]
pub struct SettingsForm {
    pub _csrf: String,
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub description_en: String,
    #[serde(default)]
    pub description_es: String,
    pub accent_color: String,
    pub google_maps_url: Option<String>,
    pub google_review_url: Option<String>,
}

#[derive(Deserialize)]
pub struct CsrfForm {
    pub _csrf: String,
}

pub async fn settings_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    authorize_tenant(&state, &tenant, Operation::EditMenuDraft).await?;
    let (jar, flash) = take_flash(jar);
    let tpl = build_settings_template(&state, locale, &tenant, flash, SettingsOverrides::default())
        .await?;
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn settings_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<SettingsForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_tenant(&state, &tenant, Operation::EditMenuDraft).await?;

    match update_profile(
        &state.pool,
        &state.publish_locks,
        &tenant.establishment,
        UpdateEstablishmentInput {
            name: &form.name,
            slug: &form.slug,
            description: &form.description,
            description_en: &form.description_en,
            description_es: &form.description_es,
            accent_color: &form.accent_color,
            google_maps_url: form.google_maps_url.as_deref(),
            google_review_url: form.google_review_url.as_deref(),
        },
        Some(Actor::member(&tenant.auth.account.id)),
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/settings",
            false,
            "flash.settings_saved",
            state.config.cookie_secure,
        )),
        Err(AppError::Validation("error.slug_locked")) => Ok(with_flash_redirect(
            jar,
            "/dashboard/settings",
            true,
            "error.slug_locked",
            state.config.cookie_secure,
        )),
        Err(err) => {
            let tpl = build_settings_template(
                &state,
                locale,
                &tenant,
                None,
                SettingsOverrides {
                    name: Some(form.name),
                    slug: Some(form.slug),
                    description: Some(form.description),
                    description_en: Some(form.description_en),
                    description_es: Some(form.description_es),
                    accent_color: Some(form.accent_color),
                    google_maps_url: form.google_maps_url,
                    google_review_url: form.google_review_url,
                    error_key: Some(err.i18n_key().to_string()),
                    ..SettingsOverrides::default()
                },
            )
            .await?;
            render_html(&tpl, err.status_code())
        }
    }
}

pub async fn upload_logo_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    mut multipart: Multipart,
) -> AppResult<Response> {
    // Check role before parsing the multipart body.
    authorize_tenant(&state, &tenant, Operation::EditMenuDraft).await?;
    let mut csrf = String::new();
    let mut logo_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::Validation("error.invalid_image"))?
    {
        let name = field.name().unwrap_or("").to_string();
        if name == "logo" {
            let bytes = field
                .bytes()
                .await
                .map_err(|_| AppError::Validation("error.image_too_large"))?;
            if bytes.len() > MAX_LOGO_UPLOAD_BYTES {
                return Ok(with_flash_redirect(
                    jar,
                    "/dashboard/settings",
                    true,
                    "error.image_too_large",
                    state.config.cookie_secure,
                ));
            }
            logo_bytes = Some(bytes.to_vec());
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

    let bytes = logo_bytes.unwrap_or_default();
    match upload_logo(
        &state.pool,
        &state.assets,
        &tenant.establishment,
        bytes,
        Some(Actor::member(&tenant.auth.account.id)),
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/settings",
            false,
            "flash.logo_updated",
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

pub async fn remove_logo_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_tenant(&state, &tenant, Operation::EditMenuDraft).await?;
    remove_logo(
        &state.pool,
        &state.assets,
        &tenant.establishment,
        Some(Actor::member(&tenant.auth.account.id)),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/settings",
        false,
        "flash.logo_removed",
        state.config.cookie_secure,
    ))
}
