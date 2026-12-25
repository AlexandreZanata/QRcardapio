use axum::Form;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::report::{parse_period, parse_source};
use super::{authorize, check_rate};
use crate::app::AppState;
use crate::application::analytics::exports::{self, ExportKind, ExportRequest};
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;

#[derive(Deserialize)]
pub struct ExportForm {
    _csrf: String,
    kind: String,
    from: String,
    to: String,
    source: String,
}

pub async fn create_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<ExportForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize(&state, &tenant, Operation::AnalyticsReportAdvanced).await?;
    check_rate(&state, &tenant)?;
    let request = ExportRequest {
        establishment_id: &tenant.establishment.id,
        account_id: &tenant.auth.account.id,
        kind: ExportKind::parse(&form.kind)
            .ok_or(AppError::Validation("analytics.error.invalid_export"))?,
        period: parse_period(&form.from, &form.to)?,
        source: parse_source(&form.source)?,
        locale,
    };
    let back = format!(
        "/dashboard/analytics?from={}&to={}&source={}#analytics-exports",
        request.period.from,
        request.period.to,
        request.source.as_str()
    );
    let (is_error, key) =
        match exports::create(&state.pool, &state.config, &request, Utc::now()).await {
            Ok(_) => (false, "analytics.flash.export_ready"),
            Err(AppError::Conflict(key)) => (true, key),
            Err(error) => return Err(error),
        };
    Ok(with_flash_redirect(
        jar,
        &back,
        is_error,
        key,
        state.config.cookie_secure,
    ))
}

pub async fn download(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
) -> AppResult<Response> {
    authorize(&state, &tenant, Operation::AnalyticsReportAdvanced).await?;
    let (job, path) = exports::find(
        &state.pool,
        &state.config,
        &tenant.establishment.id,
        &id,
        Utc::now(),
    )
    .await?;
    let filename = format!(
        "attachment; filename=\"qr-analytics-{}-{}-{}.csv\"",
        job.kind, job.period_from, job.period_to
    );
    // Streamed in chunks: a product export can have tens of megabytes.
    let mut response = ServeFile::new(path)
        .oneshot(Request::new(Body::empty()))
        .await
        .into_response();
    if response.status() != StatusCode::OK {
        return Err(AppError::NotFound("analytics.error.export_missing"));
    }
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&filename)
            .map_err(|_| AppError::Internal("invalid export file name".into()))?,
    );
    Ok(response)
}
