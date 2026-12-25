use chrono::NaiveDate;
use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::AppResult;

/// What the current member may open from the dashboard.
#[derive(Debug, Clone, Copy, Default)]
pub struct AnalyticsAccess {
    pub report: bool,
    pub import: bool,
}

pub async fn member_access(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    today: NaiveDate,
) -> AppResult<AnalyticsAccess> {
    if catalog
        .capability_lifecycle(Capability::AnalyticsReportsAdvanced)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(AnalyticsAccess::default());
    }
    let allowed = async |operation| -> AppResult<bool> {
        Ok(authorize_with_catalog(
            pool,
            catalog,
            enforcement,
            establishment_id,
            role,
            operation,
            today,
        )
        .await?
        .is_ok())
    };
    Ok(AnalyticsAccess {
        report: allowed(Operation::AnalyticsReportAdvanced).await?,
        import: allowed(Operation::AnalyticsImportRun).await?,
    })
}
