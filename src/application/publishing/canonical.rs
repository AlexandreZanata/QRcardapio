//! System republications that keep live menus updated after platform releases (ADR-018, ADR-031).

use std::sync::Arc;

use sqlx::SqlitePool;
use tokio::runtime::Handle;
use tokio::task::JoinSet;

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

/// Fewer than the connections of the pool (5 by default).
const PARALLEL_MENUS: usize = 4;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RepublishReport {
    pub republished: usize,
    pub unchanged: usize,
    /// Menus with a pending draft and no usable stored copy: they stay as they are.
    pub skipped: usize,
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
/// aborts a release. The deploy agent stops the command after 60 seconds, and most of the time of
/// a menu is the wait for the disk, so a bounded number of menus runs at the same time.
pub async fn republish_report(
    pool: &SqlitePool,
    config: &Config,
    locks: &PublishLocks,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
) -> AppResult<RepublishReport> {
    let job = Arc::new(RepublishJob {
        pool: pool.clone(),
        config: config.clone(),
        locks: locks.clone(),
        catalog: catalog.clone(),
        enforcement,
    });
    let runtime = Handle::current();
    let mut ids = list_published_establishment_ids(pool).await?.into_iter();
    let mut running = JoinSet::new();
    let mut report = RepublishReport::default();
    loop {
        while running.len() < PARALLEL_MENUS
            && let Some(id) = ids.next()
        {
            let (job, runtime) = (job.clone(), runtime.clone());
            // Rendering and file writes block, so each menu has a thread of its own.
            running.spawn_blocking(move || runtime.block_on(job.republish(&id)));
        }
        let Some(outcome) = running.join_next().await else {
            return Ok(report);
        };
        match outcome {
            Ok(Some(StoredRepublishOutcome::Republished)) => report.republished += 1,
            Ok(Some(StoredRepublishOutcome::Unchanged)) => report.unchanged += 1,
            Ok(Some(StoredRepublishOutcome::Skipped)) => report.skipped += 1,
            Ok(None) => report.failed += 1,
            Err(error) => {
                tracing::error!(%error, "menu republish stopped");
                report.failed += 1;
            }
        }
    }
}

struct RepublishJob {
    pool: SqlitePool,
    config: Config,
    locks: PublishLocks,
    catalog: CommercialCatalog,
    enforcement: Enforcement,
}

impl RepublishJob {
    /// `None` when the menu failed. The error is logged here.
    async fn republish(&self, id: &str) -> Option<StoredRepublishOutcome> {
        let result = async {
            let canonical =
                active_canonical_origin(&self.pool, &self.catalog, self.enforcement, id).await?;
            let _guard = self
                .locks
                .lock_for_publication(&self.config.published_tmp_dir(), id)
                .await?;
            let published = publish_menu_locked(
                &self.pool,
                &self.config,
                id,
                true,
                canonical.as_deref(),
                None,
                None,
            )
            .await?;
            if published.is_some() {
                return Ok(StoredRepublishOutcome::Republished);
            }
            republish_stored_locked(&self.pool, &self.config, id).await
        };
        let outcome: AppResult<StoredRepublishOutcome> = result.await;
        outcome
            .inspect_err(
                |error| tracing::error!(establishment_id = %id, %error, "menu republish failed"),
            )
            .ok()
    }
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
