use chrono::Utc;
use sqlx::SqlitePool;

use super::publishing::{PublicationKind, publish_storefront};
use crate::application::entitlements::{Denial, Enforcement, authorize_with_catalog};
use crate::application::publishing::PublishLocks;
use crate::config::Config;
use crate::domain::billing::billing_now;
use crate::domain::commerce::business_hours::CommercialSettings;
use crate::domain::commerce::customer::normalize_phone;
use crate::domain::commerce::half_and_half::HalfAndHalfPricingRule;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::delivery::coupon::{Coupon, CouponInput, ValidatedCoupon};
use crate::domain::delivery::coupon_rules::CouponRules;
use crate::domain::delivery::schedule::DeliveryScheduleSettings;
use crate::domain::delivery::storefront::{
    StorefrontSettings, StorefrontSettingsInput, StorefrontStatus, ValidatedStorefrontSettings,
};
use crate::domain::delivery::zone::{DeliveryZone, DeliveryZoneInput, ValidatedDeliveryZone};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::loyalty::is_loyalty_coupon_code_format;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{
    business_hours, delivery_coupon_rules, delivery_coupons, delivery_orders, delivery_ratings,
    delivery_schedule, delivery_storefronts, delivery_zones, product_half_and_half,
};

pub struct DeliverySettingsView {
    pub storefront: StorefrontSettings,
    pub schedule_settings: DeliveryScheduleSettings,
    pub half_and_half_pricing: HalfAndHalfPricingRule,
    pub show_average: bool,
    pub low_unanswered_ratings_count: i64,
    pub commercial: CommercialSettings,
    pub zones: Vec<DeliveryZone>,
    pub coupons: Vec<(Coupon, Option<CouponRules>)>,
}

pub async fn load_settings_view(
    pool: &SqlitePool,
    est_id: &str,
) -> AppResult<DeliverySettingsView> {
    let storefront = delivery_storefronts::get_or_default(pool, est_id).await?;
    let schedule_settings = delivery_schedule::get_settings_or_default(pool, est_id).await?;
    let half_and_half_pricing = product_half_and_half::get_pricing_rule(pool, est_id).await?;
    let show_average = delivery_ratings::show_average_setting(pool, est_id).await?;
    let low_unanswered_ratings_count = delivery_ratings::count_low_unanswered(pool, est_id).await?;
    let schedule = business_hours::load(pool, est_id).await?;
    let zones = delivery_zones::list_for_establishment(pool, est_id).await?;
    let raw_coupons = delivery_coupons::list_for_establishment(pool, est_id).await?;
    let rules_map = delivery_coupon_rules::map_for_establishment(pool, est_id).await?;
    let coupons = raw_coupons
        .into_iter()
        .map(|c| {
            let rule = rules_map.get(&c.id).copied();
            (c, rule)
        })
        .collect();
    Ok(DeliverySettingsView {
        storefront,
        schedule_settings,
        half_and_half_pricing,
        show_average,
        low_unanswered_ratings_count,
        commercial: schedule.settings,
        zones,
        coupons,
    })
}

pub async fn authorize_settings_access(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
) -> AppResult<()> {
    authorize_settings(pool, catalog, enforcement, est_id, role).await
}

async fn authorize_settings(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
) -> AppResult<()> {
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::DeliverySettingsUpdate,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn save_settings(
    pool: &SqlitePool,
    config: &Config,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    locks: &PublishLocks,
    est_id: &str,
    role: MemberRole,
    input: StorefrontSettingsInput<'_>,
    schedule_settings: Option<DeliveryScheduleSettings>,
    half_and_half_pricing: Option<HalfAndHalfPricingRule>,
    show_average: Option<bool>,
) -> AppResult<StorefrontSettings> {
    authorize_settings(pool, catalog, enforcement, est_id, role).await?;
    let validated = ValidatedStorefrontSettings::validate(input)?;
    if let Some(sched) = &schedule_settings {
        sched.validate()?;
    }
    let now = Utc::now().to_rfc3339();
    let mut tx = crate::infrastructure::database::begin_immediate(pool).await?;
    let updated = delivery_storefronts::upsert_settings(&mut *tx, est_id, &validated, &now).await?;
    if let Some(sched) = &schedule_settings {
        delivery_schedule::upsert_settings_in(&mut tx, est_id, sched, &now).await?;
    }
    if let Some(rule) = half_and_half_pricing {
        product_half_and_half::set_pricing_rule_in(&mut tx, est_id, rule, &now).await?;
    }
    if let Some(show) = show_average {
        delivery_ratings::set_show_average_in(&mut tx, est_id, show, &now).await?;
    }
    tx.commit().await?;
    if updated.status == StorefrontStatus::Published {
        publish_storefront(
            pool,
            config,
            catalog,
            enforcement,
            locks,
            est_id,
            role,
            PublicationKind::Derived,
        )
        .await?;
    }
    Ok(updated)
}

#[allow(clippy::too_many_arguments)]
pub async fn save_zone(
    pool: &SqlitePool,
    config: &Config,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    locks: &PublishLocks,
    est_id: &str,
    role: MemberRole,
    zone_id: Option<&str>,
    input: DeliveryZoneInput<'_>,
) -> AppResult<DeliveryZone> {
    authorize_settings(pool, catalog, enforcement, est_id, role).await?;
    let validated = ValidatedDeliveryZone::validate(input)?;
    let now = Utc::now().to_rfc3339();
    let zone = match zone_id.filter(|id| !id.trim().is_empty()) {
        Some(id) => delivery_zones::update(pool, est_id, id, &validated, &now).await?,
        None => delivery_zones::create(pool, est_id, &validated, &now).await?,
    };
    republish_if_live(pool, config, catalog, enforcement, locks, est_id, role).await?;
    Ok(zone)
}

#[allow(clippy::too_many_arguments)]
pub async fn delete_zone(
    pool: &SqlitePool,
    config: &Config,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    locks: &PublishLocks,
    est_id: &str,
    role: MemberRole,
    zone_id: &str,
) -> AppResult<()> {
    authorize_settings(pool, catalog, enforcement, est_id, role).await?;
    if !delivery_zones::delete(pool, est_id, zone_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    republish_if_live(pool, config, catalog, enforcement, locks, est_id, role).await?;
    Ok(())
}

async fn republish_if_live(
    pool: &SqlitePool,
    config: &Config,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    locks: &PublishLocks,
    est_id: &str,
    role: MemberRole,
) -> AppResult<()> {
    let current = delivery_storefronts::get_or_default(pool, est_id).await?;
    delivery_storefronts::mark_unpublished_changes(pool, est_id, &Utc::now().to_rfc3339()).await?;
    if current.status == StorefrontStatus::Published {
        publish_storefront(
            pool,
            config,
            catalog,
            enforcement,
            locks,
            est_id,
            role,
            PublicationKind::Derived,
        )
        .await?;
    }
    Ok(())
}

pub async fn save_coupon(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    coupon_id: Option<&str>,
    input: CouponInput<'_>,
) -> AppResult<Coupon> {
    let rules = CouponRules {
        is_active: input.is_active,
        ..CouponRules::default()
    };
    save_coupon_with_rules(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        coupon_id,
        input,
        rules,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn save_coupon_with_rules(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    coupon_id: Option<&str>,
    mut input: CouponInput<'_>,
    mut rules: CouponRules,
) -> AppResult<Coupon> {
    authorize_settings(pool, catalog, enforcement, est_id, role).await?;
    rules.validate(input.allow_delivery)?;
    rules.is_active = input.is_active;
    if rules.free_delivery {
        // Placeholder value satisfies coupons CHECK while free_delivery keeps the item discount at 0.
        input.kind = crate::domain::delivery::coupon::CouponKind::AmountCentavos;
        input.value = 1;
        input.allow_pickup = false;
    }
    let has_restrictions = rules.has_restrictions();
    if has_restrictions {
        // Fail closed for rollback: previous binaries see coupons.is_active = 0.
        input.is_active = false;
    }
    let validated = ValidatedCoupon::validate(input)?;
    let now = Utc::now().to_rfc3339();
    let mut tx = crate::infrastructure::database::begin_immediate(pool).await?;
    let saved = match coupon_id.filter(|id| !id.trim().is_empty()) {
        Some(id) => {
            let existing = delivery_coupons::get_in(&mut *tx, est_id, id)
                .await?
                .ok_or(AppError::NotFound("error.not_found"))?;
            if validated.code != existing.code && is_loyalty_coupon_code_format(&validated.code) {
                return Err(AppError::Validation(
                    "loyalty_card.error.coupon_reserved_format",
                ));
            }
            delivery_coupons::update_in(&mut *tx, est_id, id, &validated, &now).await?
        }
        None => {
            if is_loyalty_coupon_code_format(&validated.code) {
                return Err(AppError::Validation(
                    "loyalty_card.error.coupon_reserved_format",
                ));
            }
            delivery_coupons::create_in(&mut *tx, est_id, &validated, &now).await?
        }
    };
    if has_restrictions {
        delivery_coupon_rules::upsert_in(&mut tx, est_id, &saved.id, &rules, &now).await?;
    } else {
        delivery_coupon_rules::delete_in(&mut tx, est_id, &saved.id).await?;
    }
    tx.commit().await?;
    Ok(saved)
}

pub async fn delete_coupon(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    coupon_id: &str,
) -> AppResult<()> {
    authorize_settings(pool, catalog, enforcement, est_id, role).await?;
    if !delivery_coupons::delete(pool, est_id, coupon_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn set_customer_block(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    actor_account_id: &str,
    phone: &str,
    block: bool,
    reason: &str,
) -> AppResult<()> {
    authorize_settings(pool, catalog, enforcement, est_id, role).await?;
    let normalized = normalize_phone(phone)?;
    let clean_reason = reason.trim();
    if clean_reason.chars().count() > 200 {
        return Err(AppError::Validation("delivery.invalid_reason"));
    }
    let now = Utc::now().to_rfc3339();
    delivery_orders::set_phone_blocked(
        pool,
        est_id,
        &normalized,
        block,
        clean_reason,
        actor_account_id,
        &now,
    )
    .await
}
