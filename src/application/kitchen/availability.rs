//! Kitchen sold-out toggle: atomically updates `products.is_available`, derives
//! availability-only snapshots for published ordering channels without publishing draft
//! edits, rebuilds the static storefront from its current snapshot when published, and
//! republishes `/c/{slug}` only when clean and entitled to `menu.publish`.

use std::collections::HashSet;

use chrono::Utc;
use sqlx::SqlitePool;

use super::revisions::KitchenRevisions;
use crate::application::custom_domains::active_canonical_origin;
use crate::application::delivery::publishing::{PublicationKind, publish_storefront_locked};
use crate::application::entitlements::{Enforcement, resolve_capability_with_catalog};
use crate::application::publishing::{PublishLocks, publish_menu_if_revision_matches};
use crate::config::Config;
use crate::domain::audit::{Actor, AuditAction, AuditScope, NewAuditEntry};
use crate::domain::billing::billing_now;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::delivery::storefront::StorefrontStatus;
use crate::domain::entitlements::Capability;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::establishments::{self, PublicMenuState};
use crate::infrastructure::database::queries::kitchen_dispatch::SoldOutProductRow;
use crate::infrastructure::database::queries::{
    audit, catalog_snapshots, delivery_storefronts, kitchen_dispatch, products,
};
use crate::infrastructure::database::{begin_immediate, commerce_writes};

const ORDERING_CHANNELS: [&str; 3] = ["storefront", "table", "counter"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvailabilityOutcome {
    /// Nothing is left for the public menu: it was republished, already shows the change, or was
    /// never published.
    Updated,
    /// The public menu still shows the old availability until the owner publishes it.
    MenuPending,
}

impl AvailabilityOutcome {
    pub const fn flash_key(self) -> &'static str {
        match self {
            Self::MenuPending => "kitchen.flash.availability_menu_pending",
            Self::Updated => "kitchen.flash.availability_updated",
        }
    }

    const fn without_republish(menu: PublicMenuState) -> Self {
        if menu.is_published && menu.has_unpublished_changes {
            Self::MenuPending
        } else {
            Self::Updated
        }
    }
}

pub struct AvailabilityRequest<'a> {
    pub establishment_id: &'a str,
    pub product_id: &'a str,
    pub desired: bool,
    pub actor: Option<Actor<'a>>,
}

pub struct AvailabilityContext<'a> {
    pub pool: &'a SqlitePool,
    pub config: &'a Config,
    pub locks: &'a PublishLocks,
    pub revisions: &'a KitchenRevisions,
    pub catalog: &'a CommercialCatalog,
    pub enforcement: Enforcement,
}

/// Availability view computed from both the draft product row and every current ordering
/// channel snapshot (`storefront`, `table`, `counter`).
#[derive(Debug, Default)]
pub struct AvailabilitySets {
    pub sold_out_products: Vec<SoldOutProductRow>,
    pub badge_sold_out_ids: HashSet<String>,
    /// Products still on sale in the draft or in a channel, so "sold out" has something to do.
    pub on_sale_ids: HashSet<String>,
}

/// Loads sold-out metadata for the KDS and dispatch views:
/// - A product appears in "Esgotados agora" (and shows the badge) when unavailable in the
///   draft OR in any current ordering snapshot.
/// - The "Esgotado" button stays visible while the draft OR any current ordering snapshot
///   still marks the product available.
pub async fn load_availability_sets(
    pool: &SqlitePool,
    est_id: &str,
) -> AppResult<AvailabilitySets> {
    let brief = kitchen_dispatch::list_products_brief(pool, est_id).await?;
    let mut badge_sold_out_ids = HashSet::new();
    let mut on_sale_ids = HashSet::new();
    for product in &brief {
        if product.is_available == 0 {
            badge_sold_out_ids.insert(product.id.clone());
        } else {
            on_sale_ids.insert(product.id.clone());
        }
    }

    for channel in ORDERING_CHANNELS {
        let Some(snapshot) = catalog_snapshots::current(pool, est_id, channel).await? else {
            continue;
        };
        let content = snapshot.decode()?;
        for cat in content.categories {
            for prod in cat.products {
                if prod.is_available {
                    on_sale_ids.insert(prod.id);
                } else {
                    badge_sold_out_ids.insert(prod.id);
                }
            }
        }
    }

    let sold_out_products = brief
        .into_iter()
        .filter(|p| badge_sold_out_ids.contains(&p.id))
        .map(|p| SoldOutProductRow {
            id: p.id,
            name: p.name,
        })
        .collect();

    Ok(AvailabilitySets {
        sold_out_products,
        badge_sold_out_ids,
        on_sale_ids,
    })
}

/// Refreshes the open boards after a menu or catalog change made elsewhere. The change itself is
/// already saved, so a failure here is only logged.
pub async fn refresh_boards_or_warn(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    est_id: &str,
    source: &str,
) {
    if let Err(error) = refresh_boards(pool, revisions, est_id).await {
        tracing::warn!(%error, source, "kitchen_boards_refresh_failed");
    }
}

/// Bumps all kitchen station revisions in SQL and updates the in-memory tracker.
/// Skips silently when the establishment has no kitchen stations.
pub async fn refresh_boards(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    est_id: &str,
) -> AppResult<()> {
    if !kitchen_dispatch::has_any_station(pool, est_id).await? {
        return Ok(());
    }
    let mut tx = begin_immediate(pool).await?;
    let station_revs = kitchen_dispatch::bump_all_station_revisions_in(&mut tx, est_id).await?;
    tx.commit().await?;
    for (station_id, rev) in station_revs {
        revisions.set(est_id, &station_id, rev);
    }
    Ok(())
}

pub async fn set_product_availability(
    ctx: AvailabilityContext<'_>,
    req: AvailabilityRequest<'_>,
) -> AppResult<AvailabilityOutcome> {
    let AvailabilityContext {
        pool,
        config,
        locks,
        revisions,
        catalog,
        enforcement,
    } = ctx;
    let est_id = req.establishment_id;
    let product_id = req.product_id;
    let desired = req.desired;
    let _guard = locks
        .lock_for_publication(&config.published_tmp_dir(), est_id)
        .await?;
    let now_iso = Utc::now().to_rfc3339();

    let mut storefront_changed = false;
    let (draft, menu, storefront_version, station_revs) = {
        let (_turn, mut tx) = commerce_writes::begin(pool).await?;
        // A product deleted from the draft is still sold by the channels until they are published.
        let draft =
            products::set_product_availability_in(&mut tx, est_id, product_id, desired, &now_iso)
                .await?;
        let mut any_channel_changed = false;
        for channel in ORDERING_CHANNELS {
            let changed = catalog_snapshots::publish_product_availability_in(
                &mut tx, est_id, channel, product_id, desired, &now_iso,
            )
            .await?
            .is_some();
            any_channel_changed |= changed;
            storefront_changed |= changed && channel == "storefront";
        }
        if draft.is_none() && !any_channel_changed {
            return Err(AppError::NotFound("error.not_found"));
        }
        let storefront_version = catalog_snapshots::current_in(&mut tx, est_id, "storefront")
            .await?
            .map(|snapshot| snapshot.version);
        let menu = establishments::public_menu_state_in(&mut tx, est_id).await?;
        let station_revs = if any_channel_changed || draft.as_ref().is_some_and(|d| d.changed) {
            kitchen_dispatch::bump_all_station_revisions_in(&mut tx, est_id).await?
        } else {
            Vec::new()
        };
        if draft.as_ref().is_some_and(|d| d.changed)
            && let Some(actor) = req.actor
        {
            audit::append_in(
                &mut tx,
                AuditScope::with_actor(est_id, actor),
                NewAuditEntry::new(AuditAction::ProductAvailability)
                    .subject("product", product_id)
                    .details(serde_json::json!({ "available": desired })),
            )
            .await?;
        }
        tx.commit().await?;
        (draft, menu, storefront_version, station_revs)
    };
    for (station_id, rev) in station_revs {
        revisions.set(est_id, &station_id, rev);
    }

    maybe_rebuild_storefront(
        pool,
        config,
        catalog,
        enforcement,
        est_id,
        storefront_changed,
        storefront_version,
    )
    .await?;

    let Some(draft) = draft.filter(|d| d.changed && d.was_clean_published) else {
        return Ok(AvailabilityOutcome::without_republish(menu));
    };
    let can_publish_menu = resolve_capability_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        Capability::MenuPublish,
        billing_now().date_naive(),
    )
    .await?
    .is_allowed();
    if !can_publish_menu {
        return Ok(AvailabilityOutcome::MenuPending);
    }
    let canonical_origin = active_canonical_origin(pool, catalog, enforcement, est_id).await?;
    let republished = publish_menu_if_revision_matches(
        pool,
        config,
        est_id,
        canonical_origin.as_deref(),
        draft.post_draft_revision,
    )
    .await?;
    Ok(if republished.is_some() {
        AvailabilityOutcome::Updated
    } else {
        AvailabilityOutcome::MenuPending
    })
}

async fn maybe_rebuild_storefront(
    pool: &SqlitePool,
    config: &Config,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    storefront_changed: bool,
    current_storefront_ver: Option<i64>,
) -> AppResult<()> {
    let storefront = delivery_storefronts::get_or_default(pool, est_id).await?;
    if storefront.status != StorefrontStatus::Published {
        return Ok(());
    }
    let needs_rebuild = if storefront_changed {
        true
    } else if let Some(current_ver) = current_storefront_ver {
        let embedded_ver = delivery_storefronts::published_presentation(pool, est_id)
            .await?
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|val| {
                val.get("catalog_version")
                    .and_then(serde_json::Value::as_i64)
            });
        embedded_ver != Some(current_ver)
    } else {
        false
    };
    if !needs_rebuild {
        return Ok(());
    }
    let can_publish = resolve_capability_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        Capability::DeliveryStorefrontPublish,
        billing_now().date_naive(),
    )
    .await?
    .is_allowed();
    if !can_publish {
        return Ok(());
    }
    publish_storefront_locked(pool, config, est_id, PublicationKind::Derived).await?;
    Ok(())
}
