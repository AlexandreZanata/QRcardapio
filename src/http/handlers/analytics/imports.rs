use axum::Form;
use axum::extract::{Multipart, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;

use super::{access, authorize, check_rate};
use crate::app::AppState;
use crate::application::analytics::imports::{self, Reverted, UploadError};
use crate::application::analytics::local_today;
use crate::domain::account::AccountRole;
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::analytics_imports;
use crate::rendering::analytics::{ImportDetailTemplate, ImportProblem, ImportsTemplate};
use crate::rendering::{FlashMessage, PageMeta, render_html};

const IMPORTS_PATH: &str = "/dashboard/analytics/imports";
const LISTED_IMPORTS: i64 = 50;
const SAMPLE_ROWS: i64 = 20;

#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
}

pub async fn imports_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    authorize(&state, &tenant, Operation::AnalyticsImportRun).await?;
    let (jar, flash) = take_flash(jar);
    let page = render_imports(&state, &tenant, locale, flash, None).await?;
    Ok((jar, page).into_response())
}

pub async fn upload_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    multipart: Multipart,
) -> AppResult<Response> {
    // The token travels in the body, so access and rate are checked before buffering it.
    authorize(&state, &tenant, Operation::AnalyticsImportRun).await?;
    check_rate(&state, &tenant)?;
    let (csrf, file) = match read_upload(multipart).await {
        Ok(parts) => parts,
        // An unreadable body has no token to verify. This only shows the page again.
        Err(key) => return problem(&state, &tenant, locale, key, None).await,
    };
    verify_csrf(&tenant.auth, &csrf)?;
    if file.is_empty() {
        return problem(&state, &tenant, locale, "analytics.error.csv_empty", None).await;
    }
    let now = Utc::now();
    let est_id = &tenant.establishment.id;
    let today = local_today(&state.pool, est_id, now).await?;
    match imports::upload(
        &state.pool,
        est_id,
        &tenant.auth.account.id,
        file,
        today,
        now,
    )
    .await
    {
        Ok(id) => Ok(Redirect::to(&format!("{IMPORTS_PATH}/{id}")).into_response()),
        Err(UploadError::File(error)) => {
            problem(&state, &tenant, locale, error.key, error.line).await
        }
        Err(UploadError::App(AppError::Conflict(key))) => {
            problem(&state, &tenant, locale, key, None).await
        }
        Err(UploadError::App(error)) => Err(error),
    }
}

/// CSRF token and file content, or the key of the problem.
async fn read_upload(mut multipart: Multipart) -> Result<(String, Vec<u8>), &'static str> {
    const UNREADABLE: &str = "analytics.error.file_too_large";
    let mut csrf = String::new();
    let mut file = Vec::new();
    while let Some(field) = multipart.next_field().await.map_err(|_| UNREADABLE)? {
        match field.name() {
            Some("_csrf") => csrf = field.text().await.map_err(|_| UNREADABLE)?,
            Some("file") => file = field.bytes().await.map_err(|_| UNREADABLE)?.to_vec(),
            _ => {}
        }
    }
    Ok((csrf, file))
}

pub async fn import_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
) -> AppResult<Response> {
    authorize(&state, &tenant, Operation::AnalyticsImportRun).await?;
    let est = &tenant.establishment;
    let job = imports::existing(&state.pool, &est.id, &id).await?;
    let rows = analytics_imports::sample_rows(&state.pool, &est.id, &job.id, SAMPLE_ROWS).await?;
    let (jar, flash) = take_flash(jar);
    let tpl = ImportDetailTemplate {
        page: PageMeta::new(locale, "analytics.import.detail_heading", flash)
            .with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "analytics",
        csrf_token: tenant.auth.csrf_token.clone(),
        job,
        rows,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn apply_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize(&state, &tenant, Operation::AnalyticsImportRun).await?;
    let outcome = imports::apply(&state.pool, &tenant.establishment.id, &id, Utc::now())
        .await
        .map(|()| "analytics.flash.import_applied");
    finish(&state, jar, outcome, &format!("{IMPORTS_PATH}/{id}"))
}

pub async fn revert_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize(&state, &tenant, Operation::AnalyticsImportRun).await?;
    let outcome = imports::revert(&state.pool, &tenant.establishment.id, &id, Utc::now())
        .await
        .map(|reverted| match reverted {
            Reverted::Applied => "analytics.flash.import_reverted",
            Reverted::Discarded => "analytics.flash.import_discarded",
        });
    finish(&state, jar, outcome, IMPORTS_PATH)
}

fn finish(
    state: &AppState,
    jar: CookieJar,
    outcome: AppResult<&'static str>,
    to: &str,
) -> AppResult<Response> {
    let (is_error, key) = match outcome {
        Ok(key) => (false, key),
        Err(AppError::Conflict(key)) => (true, key),
        Err(error) => return Err(error),
    };
    Ok(with_flash_redirect(
        jar,
        to,
        is_error,
        key,
        state.config.cookie_secure,
    ))
}

async fn problem(
    state: &AppState,
    tenant: &TenantContext,
    locale: Locale,
    key: &'static str,
    line: Option<usize>,
) -> AppResult<Response> {
    let problem = Some(ImportProblem { key, line });
    render_imports(state, tenant, locale, None, problem).await
}

async fn render_imports(
    state: &AppState,
    tenant: &TenantContext,
    locale: Locale,
    flash: Option<FlashMessage>,
    problem: Option<ImportProblem>,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let status = if problem.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    let tpl = ImportsTemplate {
        page: PageMeta::new(locale, "analytics.import.heading", flash)
            .with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "analytics",
        csrf_token: tenant.auth.csrf_token.clone(),
        can_report: access(state, tenant).await?.report,
        problem,
        imports: analytics_imports::list(&state.pool, &est.id, LISTED_IMPORTS).await?,
    };
    render_html(&tpl, status)
}
