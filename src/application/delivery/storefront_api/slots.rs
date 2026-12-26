use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use super::types::StorefrontSlotsResponse;
use super::{authorize_consumer_place, parse_mode};
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::delivery::schedule::available_slots;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{
    business_hours, delivery_schedule, delivery_storefronts,
};

pub async fn slots(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    slug: &str,
    raw_mode: &str,
    now: DateTime<Utc>,
) -> AppResult<StorefrontSlotsResponse> {
    let mode = parse_mode(raw_mode)?;
    let (est, _) = delivery_storefronts::find_published_by_slug(pool, slug)
        .await?
        .ok_or(AppError::NotFound("delivery.storefront_not_found"))?;
    authorize_consumer_place(pool, catalog, enforcement, &est.id).await?;

    let mut tx = pool.begin().await?;
    let schedule = business_hours::load_in(&mut tx, &est.id).await?;
    let settings = delivery_schedule::get_settings_or_default(&mut *tx, &est.id).await?;
    if !schedule.settings.serves(mode) {
        return Err(AppError::Validation("delivery.mode_unavailable"));
    }
    let open_now = schedule.service_at(now, mode).is_some();
    let today = schedule
        .local_date_at(now)
        .ok_or_else(|| AppError::Internal("invalid establishment time zone".into()))?
        .to_string();
    let slots = if settings.scheduling_enabled {
        let counts = delivery_schedule::active_slot_counts_from(&mut *tx, &est.id, now).await?;
        available_slots(&schedule, &settings, mode, now, &counts)
    } else {
        Vec::new()
    };
    tx.commit().await?;

    Ok(StorefrontSlotsResponse {
        time_zone: schedule.settings.time_zone,
        today,
        open_now,
        scheduling_enabled: settings.scheduling_enabled,
        slots,
    })
}
