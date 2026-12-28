//! System republications that keep live menus updated after platform releases (ADR-018, ADR-031).

use sqlx::SqlitePool;

use super::stored_copy::{StoredRepublishOutcome, republish_stored_locked};
use super::{PublishLocks, publish_menu, publish_menu_locked};
use crate::application::custom_domains::active_canonical_origin;
use crate::application::entitlements::Enforcement;
use crate::config::Config;
use crate::domain::commercial::{CommercialCatalog, catalog};
use crate::error::AppResult;
use crate::infrastructure::database::queries::{
    custom_domain_canonicals::list_canonical_candidates, list_published_establishment_ids,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RepublishReport {
    pub republished: usize,
    pub unchanged: usize,
    pub failed: usize,
}

impl RepublishReport {
    /// Returns `true` when at least one menu failed and no menu succeeded or stayed unchanged.
    pub const fn is_fatal(self) -> bool {
        self.failed > 0 && self.republished + self.unchanged == 0
    }
}

/// Re-renders live snapshots after a template or asset upgrade. Clean menus render from the live
/// catalog; pending-draft menus render from `menu_publication_snapshots` without exposing drafts.
pub async fn republish_all(
    pool: &SqlitePool,
    config: &Config,
    locks: &PublishLocks,
) -> AppResult<usize> {
    republish_all_with_domains(pool, config, locks, catalog(), Enforcement::NotEnforced).await
}

/// `republish_all` that keeps each establishment's custom-domain canonical URL.
pub async fn republish_all_with_domains(
    pool: &SqlitePool,
    config: &Config,
    locks: &PublishLocks,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
) -> AppResult<usize> {
    Ok(republish_report(pool, config, locks, catalog, enforcement)
        .await?
        .republished)
}

/// Re-renders every published menu, isolating failures per establishment so one broken menu never
/// aborts a release.
pub async fn republish_report(
    pool: &SqlitePool,
    config: &Config,
    locks: &PublishLocks,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
) -> AppResult<RepublishReport> {
    let ids = list_published_establishment_ids(pool).await?;
    let mut report = RepublishReport::default();
    for id in ids {
        let canonical = match active_canonical_origin(pool, catalog, enforcement, &id).await {
            Ok(origin) => origin,
            Err(error) => {
                tracing::error!(establishment_id = %id, %error, "menu canonical lookup failed");
                report.failed += 1;
                continue;
            }
        };
        let _guard = match locks
            .lock_for_publication(&config.published_tmp_dir(), &id)
            .await
        {
            Ok(guard) => guard,
            Err(error) => {
                tracing::error!(establishment_id = %id, %error, "menu publish lock failed");
                report.failed += 1;
                continue;
            }
        };
        match publish_menu_locked(pool, config, &id, true, canonical.as_deref(), None, None).await {
            Ok(Some(_)) => report.republished += 1,
            Ok(None) => match republish_stored_locked(pool, config, &id).await {
                Ok(StoredRepublishOutcome::Republished) => report.republished += 1,
                Ok(StoredRepublishOutcome::Unchanged) => report.unchanged += 1,
                Ok(StoredRepublishOutcome::Skipped) => {}
                Err(error) => {
                    tracing::error!(establishment_id = %id, %error, "stored menu republish failed");
                    report.failed += 1;
                }
            },
            Err(error) => {
                tracing::error!(establishment_id = %id, %error, "menu republish failed");
                report.failed += 1;
            }
        }
    }
    Ok(report)
}

/// Re-renders the live menus whose canonical origin changed since their last publication: the
/// custom domain started answering here, or was removed, taken over, suspended or expired.
/// A menu with a pending draft keeps its origin until the owner publishes. One failure does not
/// stop the others and is retried on the next run.
pub async fn reconcile_canonical_origins(
    pool: &SqlitePool,
    config: &Config,
    locks: &PublishLocks,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
) -> AppResult<usize> {
    let mut count = 0usize;
    for (id, published) in list_canonical_candidates(pool).await? {
        let updated = async {
            let wanted = active_canonical_origin(pool, catalog, enforcement, &id).await?;
            if wanted == published {
                return Ok(None);
            }
            publish_menu(
                pool,
                config,
                locks,
                &id,
                true,
                wanted.as_deref(),
                None,
                None,
            )
            .await
        };
        match updated.await {
            Ok(outcome) => count += usize::from(outcome.is_some()),
            Err(error) => {
                tracing::warn!(%error, establishment_id = %id, "canonical republication failed");
            }
        }
    }
    Ok(count)
}
