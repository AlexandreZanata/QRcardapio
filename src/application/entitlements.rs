//! Entitlement Engine: resolves commercial capabilities and authorizes operations across the
//! five independent dimensions of ADR-008.

use chrono::NaiveDate;
use sqlx::{SqliteExecutor, SqlitePool};

use crate::domain::commercial::{CommercialCatalog, GrantPolicy, catalog};
use crate::domain::entitlements::{
    AccessSource, ActorRole, AfterExpiry, Capability, CoveragePeriod, EntitlementDecision,
    GrantKind, Operation, OperationalStatus, resolve,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::entitlements as queries;

/// Whether this deployment charges for commercial capabilities (technical feature flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enforcement {
    /// Billing configured: capabilities require a paid contract or an explicit grant.
    Enforced { environment: &'static str },
    /// No payment gateway configured (local preview, self-hosted): available modules are not
    /// commercially gated, preserving the behavior that predates the Commercial Engine.
    NotEnforced,
}

/// Why an operation was refused. Each dimension has its own user-facing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denial {
    ModuleUnavailable,
    EstablishmentSuspended(OperationalStatus),
    PermissionDenied,
    NotEntitled(EntitlementDecision),
}

impl Denial {
    pub const fn i18n_key(&self) -> &'static str {
        match self {
            Self::ModuleUnavailable => "error.module_unavailable",
            Self::EstablishmentSuspended(_) => "error.establishment_suspended",
            Self::PermissionDenied => "error.permission_denied",
            Self::NotEntitled(_) => "error.subscription_required",
        }
    }

    pub fn into_error(self) -> AppError {
        AppError::Forbidden(self.i18n_key())
    }
}

/// Result of a successful authorization. `decision` is `None` for operations that need no
/// commercial capability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorization {
    pub operation: Operation,
    pub decision: Option<EntitlementDecision>,
}

/// Every coverage period of one establishment, grouped later per capability.
pub struct EstablishmentCoverage {
    periods: Vec<(Capability, CoveragePeriod)>,
}

impl EstablishmentCoverage {
    /// Loads paid contract periods of `environment` (none when billing is not enforced) and
    /// every explicit grant of the establishment.
    pub async fn load(
        pool: &SqlitePool,
        environment: Option<&str>,
        establishment_id: &str,
    ) -> AppResult<Self> {
        Self::load_with_catalog(pool, catalog(), environment, establishment_id).await
    }

    pub async fn load_with_catalog(
        executor: impl SqliteExecutor<'_>,
        commercial_catalog: &CommercialCatalog,
        environment: Option<&str>,
        establishment_id: &str,
    ) -> AppResult<Self> {
        let rows = queries::coverage_rows(executor, environment, establishment_id).await?;
        Ok(Self::from_rows(commercial_catalog, rows))
    }

    /// Coverage to look at past days with: a revoked grant still counts until the day it was
    /// revoked. It never authorizes an operation.
    pub async fn load_history(
        pool: &SqlitePool,
        commercial_catalog: &CommercialCatalog,
        environment: Option<&str>,
        establishment_id: &str,
    ) -> AppResult<Self> {
        let mut rows = queries::coverage_rows(pool, environment, establishment_id).await?;
        rows.extend(queries::revoked_grant_rows(pool, establishment_id).await?);
        Ok(Self::from_rows(commercial_catalog, rows))
    }

    fn from_rows(commercial_catalog: &CommercialCatalog, rows: Vec<queries::CoverageRow>) -> Self {
        let mut periods = Vec::new();
        for row in rows {
            let renewing = row.renewing;
            let (starts_on, ends_on) = (row.starts_on, row.ends_on);
            match (row.source.as_str(), row.capability) {
                ("contract", Some(raw)) => {
                    let Some(capability) = Capability::parse(&raw) else {
                        tracing::warn!(capability = %raw, "contract grants an unknown capability");
                        continue;
                    };
                    let source = AccessSource::Contract {
                        contract_id: row.source_id,
                    };
                    periods.push((
                        capability,
                        CoveragePeriod {
                            source,
                            starts_on,
                            ends_on,
                            renewing,
                        },
                    ));
                }
                ("grant", _) => {
                    let Some(kind) = row.grant_kind.as_deref().and_then(GrantKind::parse) else {
                        continue;
                    };
                    for capability in commercial_catalog.offer_capabilities(&row.offer_code) {
                        let source = AccessSource::Grant {
                            grant_id: row.source_id.clone(),
                            kind,
                        };
                        periods.push((
                            capability,
                            CoveragePeriod {
                                source,
                                starts_on,
                                ends_on,
                                renewing: false,
                            },
                        ));
                    }
                }
                _ => {}
            }
        }
        Self { periods }
    }

    /// Resolves a capability, honoring the lifecycle of the module that owns it.
    pub fn decide(&self, capability: Capability, today: NaiveDate) -> EntitlementDecision {
        self.decide_with_catalog(catalog(), capability, today)
    }

    pub fn decide_with_catalog(
        &self,
        commercial_catalog: &CommercialCatalog,
        capability: Capability,
        today: NaiveDate,
    ) -> EntitlementDecision {
        let policy = commercial_catalog.capability_lifecycle(capability).grants();
        let periods: Vec<CoveragePeriod> = self
            .periods
            .iter()
            .filter(|(cap, period)| {
                *cap == capability
                    && match policy {
                        GrantPolicy::Always => true,
                        GrantPolicy::ExplicitGrantOnly => matches!(
                            period.source,
                            AccessSource::Grant {
                                kind: GrantKind::InternalPreview,
                                ..
                            }
                        ),
                        GrantPolicy::Never => false,
                    }
            })
            .map(|(_, period)| period.clone())
            .collect();
        resolve(&periods, today, commercial_catalog.payment_grace_days)
    }
}

/// Resolves one capability for an establishment under the deployment's enforcement mode.
pub async fn resolve_capability(
    pool: &SqlitePool,
    enforcement: Enforcement,
    establishment_id: &str,
    capability: Capability,
    today: NaiveDate,
) -> AppResult<EntitlementDecision> {
    resolve_capability_with_catalog(
        pool,
        catalog(),
        enforcement,
        establishment_id,
        capability,
        today,
    )
    .await
}

/// `executor` is the pool, or the transaction of an outbox consumer.
pub async fn resolve_capability_with_catalog(
    executor: impl SqliteExecutor<'_>,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    capability: Capability,
    today: NaiveDate,
) -> AppResult<EntitlementDecision> {
    let environment = match (
        commercial_catalog.capability_lifecycle(capability).grants(),
        enforcement,
    ) {
        (GrantPolicy::Never, _) => return Ok(resolve(&[], today, 0)),
        (GrantPolicy::Always, Enforcement::NotEnforced) => {
            return Ok(EntitlementDecision::not_enforced());
        }
        // Internal previews always need an explicit grant, even without billing.
        (GrantPolicy::ExplicitGrantOnly, Enforcement::NotEnforced) => None,
        (_, Enforcement::Enforced { environment }) => Some(environment),
    };
    let coverage = EstablishmentCoverage::load_with_catalog(
        executor,
        commercial_catalog,
        environment,
        establishment_id,
    )
    .await?;
    Ok(coverage.decide_with_catalog(commercial_catalog, capability, today))
}

/// Authorizes an operation using the compiled catalog.
pub async fn authorize(
    pool: &SqlitePool,
    enforcement: Enforcement,
    establishment_id: &str,
    role: impl Into<ActorRole>,
    operation: Operation,
    today: NaiveDate,
) -> AppResult<Result<Authorization, Denial>> {
    authorize_with_catalog(
        pool,
        catalog(),
        enforcement,
        establishment_id,
        role,
        operation,
        today,
    )
    .await
}

pub async fn authorize_with_catalog(
    pool: &SqlitePool,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: impl Into<ActorRole>,
    operation: Operation,
    today: NaiveDate,
) -> AppResult<Result<Authorization, Denial>> {
    authorize_inner(
        pool,
        commercial_catalog,
        enforcement,
        establishment_id,
        role.into(),
        operation,
        None,
        today,
    )
    .await
}

/// Authorizes an operation on existing work that began on `started_on`.
/// For `AfterExpiry::CompleteExisting`, access is granted if the capability is active on `today`
/// or was active on `started_on` (while the module lifecycle permits grants).
#[allow(clippy::too_many_arguments)]
pub async fn authorize_existing_with_catalog(
    pool: &SqlitePool,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: impl Into<ActorRole>,
    operation: Operation,
    started_on: NaiveDate,
    today: NaiveDate,
) -> AppResult<Result<Authorization, Denial>> {
    authorize_inner(
        pool,
        commercial_catalog,
        enforcement,
        establishment_id,
        role.into(),
        operation,
        Some(started_on),
        today,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn authorize_inner(
    pool: &SqlitePool,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: ActorRole,
    operation: Operation,
    started_on: Option<NaiveDate>,
    today: NaiveDate,
) -> AppResult<Result<Authorization, Denial>> {
    let capability = operation.capability();
    if let Some(capability) = capability
        && commercial_catalog.capability_lifecycle(capability).grants() == GrantPolicy::Never
    {
        return Ok(Err(Denial::ModuleUnavailable));
    }
    if operation.requires_active_establishment() {
        let status = queries::operational_status(pool, establishment_id).await?;
        let status = OperationalStatus::parse(&status).unwrap_or(OperationalStatus::Active);
        if status.blocks(operation) {
            return Ok(Err(Denial::EstablishmentSuspended(status)));
        }
    }
    if !operation.permits(role) {
        return Ok(Err(Denial::PermissionDenied));
    }
    let Some(capability) = capability else {
        return Ok(Ok(Authorization {
            operation,
            decision: None,
        }));
    };
    let decision = resolve_capability_with_catalog(
        pool,
        commercial_catalog,
        enforcement,
        establishment_id,
        capability,
        today,
    )
    .await?;
    if decision.is_allowed() {
        return Ok(Ok(Authorization {
            operation,
            decision: Some(decision),
        }));
    }
    if operation.after_expiry() == AfterExpiry::CompleteExisting
        && let Some(started) = started_on
    {
        let prior = resolve_capability_with_catalog(
            pool,
            commercial_catalog,
            enforcement,
            establishment_id,
            capability,
            started,
        )
        .await?;
        if prior.is_allowed() {
            return Ok(Ok(Authorization {
                operation,
                decision: Some(prior),
            }));
        }
    }
    Ok(Err(Denial::NotEntitled(decision)))
}

/// Whether the establishment currently holds `menu.publish` (display and MCP read models).
pub async fn can_publish_menu(
    pool: &SqlitePool,
    enforcement: Enforcement,
    establishment_id: &str,
) -> AppResult<bool> {
    let decision = resolve_capability(
        pool,
        enforcement,
        establishment_id,
        Capability::MenuPublish,
        crate::domain::billing::billing_now().date_naive(),
    )
    .await?;
    Ok(decision.is_allowed())
}
