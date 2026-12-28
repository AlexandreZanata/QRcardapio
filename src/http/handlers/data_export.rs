use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderValue, Request, StatusCode};
use axum::middleware::from_fn;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::authorize_tenant;
use crate::app::AppState;
use crate::application::data_export::{self, DownloadLookup, RequestExportOutcome};
use crate::domain::account::AccountRole;
use crate::domain::data_export::DataExportState;
use crate::domain::entitlements::Operation;
use crate::domain::loyalty::DEFAULT_TIMEZONE;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::middleware::security_headers::no_store;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::infrastructure::database::queries::{
    analytics_aggregates, data_export as export_queries,
};
use crate::rendering::data_export::{DataExportJobView, DataExportTemplate, format_byte_size};
use crate::rendering::loyalty_card::format_card_timestamp;
use crate::rendering::{PageMeta, render_html};

const PAGE_PATH: &str = "/dashboard/settings/data-export";

#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/dashboard/settings/data-export",
            get(export_page).post(request_submit),
        )
        .route("/dashboard/settings/data-export/{id}", get(download))
        .layer(from_fn(no_store))
}

pub async fn export_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    authorize_tenant(&state, &tenant, Operation::ExportData).await?;
    let est = &tenant.establishment;
    let now_unix = Utc::now().timestamp();
    let tz = analytics_aggregates::time_zone(&state.pool, &est.id)
        .await?
        .unwrap_or_else(|| DEFAULT_TIMEZONE.to_owned());
    let rows = export_queries::list_recent_for_est(&state.pool, &est.id, 20).await?;
    let decimal_comma = locale != crate::i18n::Locale::En;
    let mut has_active_job = false;
    let mut has_ready_or_running = false;
    let jobs = rows
        .into_iter()
        .map(|row| {
            let parsed_state =
                DataExportState::parse(&row.state).unwrap_or(DataExportState::Failed);
            let is_active = matches!(
                parsed_state,
                DataExportState::Queued | DataExportState::Running
            );
            let can_download =
                parsed_state == DataExportState::Ready && row.expires_at.unwrap_or(0) > now_unix;
            if is_active {
                has_active_job = true;
            }
            if parsed_state == DataExportState::Running || can_download {
                has_ready_or_running = true;
            }
            let effective_state = if parsed_state == DataExportState::Ready && !can_download {
                DataExportState::Expired
            } else {
                parsed_state
            };
            let req_rfc = DateTime::<Utc>::from_timestamp(row.requested_at, 0)
                .map_or_else(String::new, |dt| dt.to_rfc3339());
            let ready_until_text = if can_download {
                row.expires_at.and_then(|ts| {
                    let dt = DateTime::<Utc>::from_timestamp(ts, 0)?;
                    let formatted = format_card_timestamp(&dt.to_rfc3339(), &tz, locale);
                    Some(
                        state
                            .catalog
                            .t(locale, "data_export.ready_until")
                            .replace("{when}", &formatted),
                    )
                })
            } else {
                None
            };
            DataExportJobView {
                id: row.id,
                requested_at_display: format_card_timestamp(&req_rfc, &tz, locale),
                requested_by_display: row.requested_by_email.unwrap_or_else(|| "—".to_owned()),
                state: effective_state.as_str().to_owned(),
                state_key: effective_state.i18n_key(),
                size_display: format_byte_size(row.byte_size, decimal_comma),
                ready_until_text,
                can_download,
                is_active,
            }
        })
        .collect();

    let (jar, flash) = take_flash(jar);
    let tpl = DataExportTemplate {
        page: PageMeta::new(locale, "data_export.page_title", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "settings",
        csrf_token: tenant.auth.csrf_token,
        has_active_job,
        has_ready_or_running,
        jobs,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn request_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_tenant(&state, &tenant, Operation::ExportData).await?;

    let (is_error, flash_key) = match data_export::request_export(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        Utc::now(),
    )
    .await
    {
        Ok(RequestExportOutcome::Queued(_)) => (false, "data_export.flash.queued"),
        Ok(RequestExportOutcome::AlreadyActive(_)) => (false, "data_export.flash.already_active"),
        Err(AppError::Conflict(key)) => (true, key),
        Err(err) => return Err(err),
    };
    Ok(with_flash_redirect(
        jar,
        PAGE_PATH,
        is_error,
        flash_key,
        state.config.cookie_secure,
    ))
}

pub async fn download(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(id): Path<String>,
) -> AppResult<Response> {
    authorize_tenant(&state, &tenant, Operation::ExportData).await?;
    let (job, path) = match data_export::find_download(
        &state.pool,
        &state.config,
        &tenant.establishment.id,
        &id,
        Utc::now(),
    )
    .await?
    {
        DownloadLookup::Ready { job, path } => (job, path),
        DownloadLookup::FileMissing => {
            return Ok(with_flash_redirect(
                jar,
                PAGE_PATH,
                true,
                "data_export.error.file_missing",
                state.config.cookie_secure,
            ));
        }
    };

    let safe_id: String = job
        .id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(36)
        .collect();
    let disposition = format!("attachment; filename=\"qrcardapio-dados-{safe_id}.json\"");
    let mut response = ServeFile::new(path)
        .oneshot(Request::new(Body::empty()))
        .await
        .into_response();
    if response.status() != StatusCode::OK {
        return Ok(with_flash_redirect(
            jar,
            PAGE_PATH,
            true,
            "data_export.error.file_missing",
            state.config.cookie_secure,
        ));
    }
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition)
            .map_err(|_| AppError::Internal("invalid export filename".into()))?,
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(response)
}
