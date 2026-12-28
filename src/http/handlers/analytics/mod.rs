pub mod exports;
pub mod goals;
pub mod imports;
pub mod operations;
pub mod report;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn;
use axum::routing::{get, post};

use crate::app::AppState;
use crate::application::analytics::access::{AnalyticsAccess, member_access};
use crate::application::entitlements::{Denial, authorize_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::security_headers::no_store;

/// The CSV limit plus the multipart envelope.
const UPLOAD_BODY_BYTES: usize = 6 * 1024 * 1024;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/dashboard/analytics", get(report::report_page))
        .route(
            "/dashboard/analytics/operations",
            get(operations::operations_page),
        )
        .route(
            "/dashboard/analytics/operations.csv",
            get(operations::operations_csv),
        )
        .route("/dashboard/analytics/goals", post(goals::save_submit))
        .route(
            "/dashboard/analytics/imports",
            get(imports::imports_page)
                .post(imports::upload_submit)
                .layer(DefaultBodyLimit::max(UPLOAD_BODY_BYTES)),
        )
        .route(
            "/dashboard/analytics/imports/{id}",
            get(imports::import_page),
        )
        .route(
            "/dashboard/analytics/imports/{id}/apply",
            post(imports::apply_submit),
        )
        .route(
            "/dashboard/analytics/imports/{id}/revert",
            post(imports::revert_submit),
        )
        .route("/dashboard/analytics/exports", post(exports::create_submit))
        .route("/dashboard/analytics/exports/{id}", get(exports::download))
        .layer(from_fn(no_store))
}

async fn authorize(
    state: &AppState,
    tenant: &TenantContext,
    operation: Operation,
) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        operation,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    Ok(())
}

async fn access(state: &AppState, tenant: &TenantContext) -> AppResult<AnalyticsAccess> {
    member_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        billing_now().date_naive(),
    )
    .await
}

fn check_rate(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    state
        .rate_limiters
        .analytics_account
        .check_key(&tenant.auth.account.id)
        .map_err(|_| AppError::RateLimited)
}
