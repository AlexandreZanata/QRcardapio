//! System republications that keep the canonical URL of live menus correct (ADR-018).

use sqlx::SqlitePool;

use super::{PublishLocks, publish_menu};
use crate::application::custom_domains::active_canonical_origin;
use crate::application::entitlements::Enforcement;
use crate::config::Config;
use crate::domain::commercial::{CommercialCatalog, catalog};
use crate::error::AppResult;
use crate::infrastructure::database::queries::{
    custom_domain_canonicals::list_canonical_candidates, list_published_establishment_ids,
};

/// Re-renders live snapshots after a template or asset upgrade. Only establishments whose
/// draft matches the live menu are re-rendered; pending drafts are left for their owners.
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
    let ids = list_published_establishment_ids(pool).await?;
    let mut count = 0usize;
    for id in ids {
        let canonical = active_canonical_origin(pool, catalog, enforcement, &id).await?;
        if publish_menu(pool, config, locks, &id, true, canonical.as_deref(), None)
            .await?
            .is_some()
        {
            count += 1;
        }
    }
    Ok(count)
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
            publish_menu(pool, config, locks, &id, true, wanted.as_deref(), None).await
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
