//! Use cases for QR Delivery order ratings, owner moderation, and bounded storefront average refresh.

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use crate::application::delivery::access::staff_access;
use crate::application::delivery::publishing::refresh_storefront_rating_locked;
use crate::application::entitlements::{Denial, Enforcement, authorize_with_catalog};
use crate::application::publishing::PublishLocks;
use crate::config::Config;
use crate::domain::billing::billing_now;
use crate::domain::commerce::order::OrderChannel;
use crate::domain::commerce::state_machine::OrderState;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::delivery::ratings::{
    PublicRatingAverage, RatingFilter, is_within_rating_window, validate_comment, validate_reply,
    validate_stars,
};
use crate::domain::entitlements::{ActorRole, Capability, MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::delivery_ratings::{
    self, DashboardRatingRow, OrderRatingRow, RatingPeriodStats,
};
use crate::infrastructure::database::queries::{
    business_hours, delivery_orders, delivery_storefronts, fleet_dispatch,
};
use crate::infrastructure::security::{constant_time_eq, sha256_hex};

pub struct RatingSubmitOutcome {
    pub rating: OrderRatingRow,
    pub created: bool,
}

pub const RATINGS_PAGE_SIZE: i64 = 100;

pub struct DashboardRatingsData {
    pub stats_30: RatingPeriodStats,
    pub stats_90: RatingPeriodStats,
    pub avg_30: Option<PublicRatingAverage>,
    pub avg_90: Option<PublicRatingAverage>,
    pub low_unanswered_count: i64,
    pub show_average: bool,
    pub can_edit_settings: bool,
    pub time_zone: String,
    pub filter: RatingFilter,
    pub page: i64,
    pub has_prev: bool,
    pub has_next: bool,
    pub rows: Vec<DashboardRatingRow>,
}

#[allow(clippy::too_many_arguments)]
pub async fn submit_rating(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    slug: &str,
    public_id: &str,
    cancel_token: &str,
    stars: i64,
    raw_comment: &str,
    now: DateTime<Utc>,
) -> AppResult<RatingSubmitOutcome> {
    if public_id.len() != 32 || !public_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::NotFound("error.not_found"));
    }
    if catalog
        .capability_lifecycle(Capability::DeliveryOrderManage)
        .grants()
        == GrantPolicy::Never
    {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let est = delivery_storefronts::find_establishment_by_slug(pool, slug)
        .await?
        .ok_or(AppError::NotFound("delivery.storefront_not_found"))?;
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        &est.id,
        ActorRole::Consumer,
        Operation::DeliveryOrderRate,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;

    let stars = validate_stars(stars)?;
    let comment = validate_comment(raw_comment)?;

    let mut tx = begin_immediate(pool).await?;
    let order = delivery_orders::find_order_by_public_id(&mut *tx, &est.id, public_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if order.catalog_channel != "storefront"
        || !matches!(order.channel, OrderChannel::Delivery | OrderChannel::Pickup)
    {
        return Err(AppError::NotFound("error.not_found"));
    }
    let meta = delivery_orders::get_metadata(&mut *tx, &est.id, &order.id)
        .await?
        .ok_or(AppError::Forbidden("error.forbidden"))?;
    let candidate_hash = sha256_hex(cancel_token.trim());
    if !constant_time_eq(&meta.cancel_token_hash, &candidate_hash) {
        return Err(AppError::Forbidden("error.forbidden"));
    }
    if order.state != OrderState::Completed {
        return Err(AppError::Conflict("delivery.rating.unavailable"));
    }
    if delivery_orders::get_customer_id_for_order(&mut *tx, &est.id, &order.id)
        .await?
        .is_none()
    {
        return Err(AppError::Conflict("delivery.rating.unavailable"));
    }
    // The store can complete the order by hand while the courier is still on the way. A failed
    // delivery does not block the rating, or it could stay blocked until the window ends.
    if fleet_dispatch::delivery_in_progress_in(&mut tx, &est.id, &order.id).await? {
        return Err(AppError::Conflict("delivery.rating.unavailable"));
    }
    if !is_within_rating_window(order.completed_at, now) {
        return Err(AppError::Conflict("delivery.rating.window_closed"));
    }

    if let Some(existing) = delivery_ratings::get_for_order(&mut *tx, &est.id, &order.id).await? {
        if existing.stars == stars && existing.comment == comment {
            tx.commit().await?;
            return Ok(RatingSubmitOutcome {
                rating: existing,
                created: false,
            });
        }
        return Err(AppError::Conflict("delivery.rating.already_sent"));
    }

    let inserted = delivery_ratings::insert_in(
        &mut tx,
        &est.id,
        &order.id,
        stars,
        &comment,
        &now.to_rfc3339(),
    )
    .await?;
    if stars <= 2 {
        crate::application::notifications::feed::enqueue_low_rating_in(
            &mut tx,
            &est.id,
            &order.id,
            now.timestamp(),
        )
        .await;
    }
    tx.commit().await?;
    Ok(RatingSubmitOutcome {
        rating: inserted,
        created: true,
    })
}

pub async fn authorize_moderation(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
) -> AppResult<()> {
    if catalog
        .capability_lifecycle(Capability::DeliveryOrderManage)
        .grants()
        == GrantPolicy::Never
    {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::DeliveryRatingModerate,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn load_dashboard_ratings(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    filter: RatingFilter,
    page: i64,
    now: DateTime<Utc>,
) -> AppResult<DashboardRatingsData> {
    authorize_moderation(pool, catalog, enforcement, est_id, role).await?;
    let access = staff_access(pool, catalog, enforcement, est_id, role).await?;
    if !access.storefront_management {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let (stats_30, stats_90) = delivery_ratings::stats_for_windows(pool, est_id, now).await?;
    let avg_30 = PublicRatingAverage::from_totals(true, stats_30.count, stats_30.sum_stars)
        .or_else(|| {
            (stats_30.count > 0).then(|| PublicRatingAverage {
                average_tenths: crate::domain::delivery::ratings::compute_average_tenths(
                    stats_30.count,
                    stats_30.sum_stars,
                )
                .unwrap_or(0),
                count: stats_30.count,
            })
        });
    let avg_90 = PublicRatingAverage::from_totals(true, stats_90.count, stats_90.sum_stars)
        .or_else(|| {
            (stats_90.count > 0).then(|| PublicRatingAverage {
                average_tenths: crate::domain::delivery::ratings::compute_average_tenths(
                    stats_90.count,
                    stats_90.sum_stars,
                )
                .unwrap_or(0),
                count: stats_90.count,
            })
        });
    let low_unanswered_count = delivery_ratings::count_low_unanswered(pool, est_id).await?;
    let show_average = delivery_ratings::show_average_setting(pool, est_id).await?;
    let time_zone = business_hours::load(pool, est_id).await?.settings.time_zone;
    let page = page.max(1);
    let offset = (page - 1).saturating_mul(RATINGS_PAGE_SIZE);
    let mut rows =
        delivery_ratings::list_for_dashboard(pool, est_id, filter, RATINGS_PAGE_SIZE + 1, offset)
            .await?;
    let has_next = rows.len() > RATINGS_PAGE_SIZE as usize;
    rows.truncate(RATINGS_PAGE_SIZE as usize);
    Ok(DashboardRatingsData {
        stats_30,
        stats_90,
        avg_30,
        avg_90,
        low_unanswered_count,
        show_average,
        can_edit_settings: access.settings,
        time_zone,
        filter,
        page,
        has_prev: page > 1,
        has_next,
        rows,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn reply_to_rating(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    actor_account_id: &str,
    order_id: &str,
    raw_reply: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    authorize_moderation(pool, catalog, enforcement, est_id, role).await?;
    let reply = validate_reply(raw_reply)?;
    let mut tx = begin_immediate(pool).await?;
    if delivery_ratings::get_for_order(&mut *tx, est_id, order_id)
        .await?
        .is_none()
    {
        return Err(AppError::NotFound("error.not_found"));
    }
    // Erasure removes the link to the customer: nobody is left to read the answer.
    if delivery_orders::get_customer_id_for_order(&mut *tx, est_id, order_id)
        .await?
        .is_none()
    {
        return Err(AppError::Conflict("delivery.ratings.reply_not_saved"));
    }
    let updated = delivery_ratings::save_reply_in(
        &mut tx,
        est_id,
        order_id,
        &reply,
        actor_account_id,
        &now.to_rfc3339(),
    )
    .await?;
    if !updated {
        return Err(AppError::NotFound("error.not_found"));
    }
    tx.commit().await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn set_rating_hidden(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    actor_account_id: &str,
    order_id: &str,
    hidden: bool,
    now: DateTime<Utc>,
) -> AppResult<()> {
    authorize_moderation(pool, catalog, enforcement, est_id, role).await?;
    let mut tx = begin_immediate(pool).await?;
    let updated = delivery_ratings::set_hidden_in(
        &mut tx,
        est_id,
        order_id,
        hidden,
        actor_account_id,
        &now.to_rfc3339(),
    )
    .await?;
    if !updated {
        return Err(AppError::NotFound("error.not_found"));
    }
    tx.commit().await?;
    Ok(())
}

/// Bounded daily job refreshing static storefront ratings without creating new catalog versions.
pub async fn refresh_storefront_ratings_batch(
    pool: &SqlitePool,
    config: &Config,
    catalog: &CommercialCatalog,
    locks: &PublishLocks,
    limit: i64,
) -> AppResult<usize> {
    if catalog
        .capability_lifecycle(Capability::DeliveryStorefrontPublish)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(0);
    }
    let mut after: Option<String> = None;
    let mut updated = 0usize;
    let page_size = limit.clamp(1, 200);
    loop {
        let ids =
            delivery_ratings::published_ids_with_average_enabled(pool, after.as_deref(), page_size)
                .await?;
        if ids.is_empty() {
            break;
        }
        let fetched = ids.len();
        for est_id in &ids {
            match refresh_storefront_rating_locked(pool, config, locks, est_id).await {
                Ok(true) => updated += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(establishment_id = %est_id, %error, "storefront rating refresh failed");
                }
            }
        }
        after = ids.last().cloned();
        if (fetched as i64) < page_size {
            break;
        }
    }
    Ok(updated)
}
