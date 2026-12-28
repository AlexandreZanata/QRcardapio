//! Republication of every live Delivery storefront after a platform release (ADR-031).

use std::time::Instant;

use chrono::Utc;
use sqlx::SqlitePool;

use super::files::PreparedFiles;
use super::{PublicationKind, decode_payload};
use crate::application::publishing::{PublishLocks, RepublishReport};
use crate::config::Config;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::Capability;
use crate::error::AppResult;
use crate::infrastructure::database::queries::delivery_storefronts;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorefrontRepublishReport {
    pub republished: usize,
    pub skipped: usize,
    pub failed: usize,
}

impl StorefrontRepublishReport {
    pub const fn is_fatal(self) -> bool {
        self.failed > 0 && self.republished == 0
    }
}

/// Whether `republish-all` ends with an error, which rolls the release back. It does when every
/// menu it tried failed, or when every store it tried failed and no menu is live. A store that is
/// broken alone never undoes a deploy whose menus work or were left alone on purpose (`skipped`),
/// and a store that works never hides that every menu failed.
pub const fn republish_failed(
    menus: RepublishReport,
    storefronts: StorefrontRepublishReport,
) -> bool {
    menus.is_fatal()
        || (storefronts.is_fatal() && menus.republished + menus.unchanged + menus.skipped == 0)
}

pub async fn republish_all(
    pool: &SqlitePool,
    config: &Config,
    catalog: &CommercialCatalog,
    locks: &PublishLocks,
) -> AppResult<usize> {
    Ok(republish_report(pool, config, catalog, locks)
        .await?
        .republished)
}

/// Rebuilds every published Delivery storefront from its committed payload, isolating errors per
/// establishment so one broken storefront never aborts a deploy.
pub async fn republish_report(
    pool: &SqlitePool,
    config: &Config,
    catalog: &CommercialCatalog,
    locks: &PublishLocks,
) -> AppResult<StorefrontRepublishReport> {
    if catalog
        .capability_lifecycle(Capability::DeliveryStorefrontPublish)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(StorefrontRepublishReport::default());
    }
    let mut report = StorefrontRepublishReport::default();
    for est_id in delivery_storefronts::published_ids(pool).await? {
        let started = Instant::now();
        let outcome: AppResult<bool> = async {
            let _guard = locks
                .lock_for_publication(&config.published_tmp_dir(), &est_id)
                .await?;
            let Some(json) = delivery_storefronts::published_presentation(pool, &est_id).await?
            else {
                tracing::warn!(establishment_id = %est_id, "public storefront has no committed recovery payload");
                return Ok(false);
            };
            let payload = decode_payload(&json)?;
            PreparedFiles::prepare(config, &payload, &json)?.install()?;
            Ok(true)
        }
        .await;
        match outcome {
            Ok(true) => report.republished += 1,
            Ok(false) => report.skipped += 1,
            Err(error) => {
                tracing::error!(establishment_id = %est_id, %error, "storefront republish failed");
                report.failed += 1;
                record_republish_failure(pool, &est_id, &error.to_string(), started).await;
            }
        }
    }
    Ok(report)
}

/// Leaves the failure in `storefront_publications`: the deploy agent throws the output away when
/// the command succeeds.
async fn record_republish_failure(
    pool: &SqlitePool,
    est_id: &str,
    message: &str,
    started: Instant,
) {
    let recorded: AppResult<()> = async {
        let storefront = delivery_storefronts::get_or_default(pool, est_id).await?;
        delivery_storefronts::record_publication_failure(
            pool,
            est_id,
            storefront.published_version + 1,
            PublicationKind::Derived.as_str(),
            message,
            i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            &Utc::now().to_rfc3339(),
        )
        .await
    }
    .await;
    if let Err(error) = recorded {
        tracing::error!(establishment_id = %est_id, %error, "storefront failure not recorded");
    }
}
