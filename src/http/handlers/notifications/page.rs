//! Team notifications page, Web App Manifest, and scoped service worker.

use std::collections::HashSet;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;

use super::render_worker_script;
use crate::app::AppState;
use crate::application::notifications::audience::offered_team_kinds;
use crate::domain::account::AccountRole;
use crate::domain::notifications::{Surface, TEAM_HOME_PATH, TEAM_PATHS};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::i18n::Catalog;
use crate::infrastructure::database::queries::{business_hours, notification_devices};
use crate::rendering::loyalty_card::format_card_timestamp;
use crate::rendering::notifications::{
    DeviceKindView, NotificationDeviceView, NotificationsPageTemplate,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct NotificationsQuery {
    #[serde(default)]
    pub replaced: Option<String>,
}

pub async fn notifications_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<NotificationsQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    let now = Utc::now();
    let offered = offered_team_kinds(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        now,
    )
    .await?;
    if offered.is_empty() {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let Some(public_key) = state.staff_push_public_key.clone() else {
        return Err(AppError::NotFound("error.not_found"));
    };

    let time_zone = business_hours::load(&state.pool, &tenant.establishment.id)
        .await?
        .settings
        .time_zone;
    let raw_devices = notification_devices::list_for_account(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        Some(Surface::Team),
    )
    .await?;
    let known_ids = notification_devices::known_ids_for_account(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        Surface::Team,
    )
    .await?;
    let raw_kinds = notification_devices::list_kinds_for_account(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
    )
    .await?;

    let mut devices = Vec::with_capacity(raw_devices.len());
    for dev in raw_devices {
        let enabled: HashSet<&str> = raw_kinds
            .iter()
            .filter(|(did, _)| did == &dev.id)
            .map(|(_, k)| k.as_str())
            .collect();
        let last_used_label = DateTime::from_timestamp(dev.last_used_at, 0)
            .map(|dt| format_card_timestamp(&dt.to_rfc3339(), &time_zone, locale))
            .unwrap_or_default();
        let kinds: Vec<DeviceKindView> = offered
            .iter()
            .map(|kind| DeviceKindView {
                code: kind.as_str(),
                label_key: kind.label_key(),
                hint_key: kind.hint_key(),
                enabled: enabled.contains(kind.as_str()),
            })
            .collect();
        let kinds_on = kinds.iter().filter(|kind| kind.enabled).count();
        devices.push(NotificationDeviceView {
            id: dev.id,
            browser_key: format!("notify.browser.{}", dev.browser),
            system_key: format!("notify.system.{}", dev.system),
            last_used_label,
            kinds_on,
            kinds_on_key: match kinds_on {
                0 => "notify.kinds_on_zero",
                1 => "notify.kinds_on_one",
                _ => "notify.kinds_on_other",
            },
            kinds_on_args: json!({ "count": kinds_on }).to_string(),
            kinds,
        });
    }

    let (jar, flash) = take_flash(jar);
    let tpl = NotificationsPageTemplate {
        page: PageMeta::new(locale, "notify.page_title", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "settings",
        csrf_token: tenant.auth.csrf_token,
        push_public_key: public_key,
        establishment_id: tenant.establishment.id,
        account_id: tenant.auth.account.id,
        replaced_oldest: query.replaced.as_deref() == Some("1"),
        known_ids,
        devices,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn manifest(
    State(state): State<AppState>,
    _tenant: TenantContext,
    RequestLocale(locale): RequestLocale,
) -> AppResult<Response> {
    if state.staff_push_public_key.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }
    let catalog = Catalog::global();
    let heading = catalog.t(locale, "notify.heading");
    let app_name = catalog.t(locale, "app.name");
    Ok((
        [(header::CONTENT_TYPE, "application/manifest+json; charset=utf-8")],
        Json(json!({
            "id": TEAM_HOME_PATH,
            "start_url": TEAM_HOME_PATH,
            "scope": "/dashboard/",
            "name": format!("{app_name} — {heading}"),
            "short_name": heading,
            "lang": locale.code(),
            "display": "standalone",
            "background_color": "#fff9ee",
            "theme_color": "#263be8",
            "icons": [
                { "src": "/static/icons/icon-192.png", "sizes": "192x192", "type": "image/png" },
                { "src": "/static/icons/icon-512.png", "sizes": "512x512", "type": "image/png" },
                { "src": "/static/icons/icon-maskable-512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" }
            ]
        })),
    )
        .into_response())
}

pub async fn service_worker(
    State(state): State<AppState>,
    _tenant: TenantContext,
) -> AppResult<Response> {
    if state.staff_push_public_key.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok((
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        render_worker_script(TEAM_PATHS, TEAM_HOME_PATH),
    )
        .into_response())
}
