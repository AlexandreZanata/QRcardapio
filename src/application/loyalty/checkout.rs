//! Integration contract between QR Loyalty and QR Delivery checkout.

use chrono::{DateTime, Duration, Utc};
use sqlx::{Sqlite, Transaction};

use super::earning::order_earning_in;
use crate::application::entitlements::{Enforcement, resolve_capability_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::commerce::discount::Discount;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, OperationalStatus};
use crate::domain::loyalty::{
    DEFAULT_TIMEZONE, ProgramStatus, coupon_discount_from_values, hash_coupon_code,
    is_loyalty_coupon_code_format, local_date_for_tz,
};
use crate::error::AppResult;
use crate::infrastructure::database::queries::entitlements as ent_queries;
use crate::infrastructure::database::queries::{
    loyalty_card_links, loyalty_programs, loyalty_wallets,
};
use crate::infrastructure::security::constant_time_eq;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluatedLoyaltyCoupon {
    pub redemption_id: String,
    pub normalized_code: String,
    pub discount: Discount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CouponRefusal {
    ModuleUnavailable,
    NotFound,
    InvalidOrExpired,
}

/// Evaluates a QR Loyalty coupon code inside Delivery's open transaction.
///
/// When `consume_for_order` is `None`, only evaluates eligibility and returns the discount.
/// When `consume_for_order` is `Some(order_id)`, atomically marks the redemption used and
/// records `(redemption_id, order_id)` in `loyalty_coupon_order_uses` in the same transaction.
#[allow(clippy::too_many_arguments)]
pub async fn evaluate_or_consume_coupon_in(
    tx: &mut Transaction<'_, Sqlite>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    raw_code: &str,
    items_subtotal_centavos: i64,
    now: DateTime<Utc>,
    consume_for_order: Option<&str>,
) -> AppResult<Result<EvaluatedLoyaltyCoupon, CouponRefusal>> {
    if !is_loyalty_coupon_code_format(raw_code) || items_subtotal_centavos <= 0 {
        return Ok(Err(CouponRefusal::InvalidOrExpired));
    }
    let normalized_code = raw_code.trim().to_ascii_uppercase();

    if !has_capability_active_in(
        tx,
        catalog,
        enforcement,
        establishment_id,
        Capability::LoyaltyRewardManage,
    )
    .await?
    {
        return Ok(Err(CouponRefusal::ModuleUnavailable));
    }

    let program = loyalty_programs::get_program(&mut **tx, establishment_id).await?;
    let tz = program
        .as_ref()
        .map_or(DEFAULT_TIMEZONE, |p| p.timezone.as_str());
    let today = local_date_for_tz(now, tz).format("%Y-%m-%d").to_string();

    let code_hash = hash_coupon_code(establishment_id, &normalized_code);
    let Some(row) =
        loyalty_card_links::find_coupon_by_code_hash(&mut **tx, establishment_id, &code_hash)
            .await?
    else {
        return Ok(Err(CouponRefusal::NotFound));
    };
    if !constant_time_eq(&row.code_hash, &code_hash) {
        return Ok(Err(CouponRefusal::InvalidOrExpired));
    }
    if row.reward_kind != "coupon"
        || row.fulfilled_at.is_some()
        || row.voided_at.is_some()
        || row.active_order_id.is_some()
    {
        return Ok(Err(CouponRefusal::InvalidOrExpired));
    }
    let Some(expires_on) = row.code_expires_on.as_deref() else {
        return Ok(Err(CouponRefusal::InvalidOrExpired));
    };
    if today.as_str() > expires_on {
        return Ok(Err(CouponRefusal::InvalidOrExpired));
    }
    let Some(discount) =
        coupon_discount_from_values(row.coupon_value_centavos, row.coupon_value_bps)
    else {
        return Ok(Err(CouponRefusal::InvalidOrExpired));
    };
    if discount.amount(items_subtotal_centavos).is_err() {
        return Ok(Err(CouponRefusal::InvalidOrExpired));
    }

    if let Some(order_id) = consume_for_order {
        let consumed = loyalty_card_links::consume_coupon_for_order_in(
            tx,
            establishment_id,
            &row.redemption_id,
            order_id,
            &now.to_rfc3339(),
        )
        .await?;
        if !consumed {
            return Ok(Err(CouponRefusal::InvalidOrExpired));
        }
    }

    Ok(Ok(EvaluatedLoyaltyCoupon {
        redemption_id: row.redemption_id,
        normalized_code,
        discount,
    }))
}

/// Releases any loyalty coupon consumed by an order rejected, expired, or cancelled
/// before acceptance. Extends an already-passed expiration date by 3 days.
pub async fn release_coupon_for_order_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    at: DateTime<Utc>,
) -> AppResult<bool> {
    let program = loyalty_programs::get_program(&mut **tx, establishment_id).await?;
    let tz = program
        .as_ref()
        .map_or(DEFAULT_TIMEZONE, |p| p.timezone.as_str());
    let today = local_date_for_tz(at, tz);
    let today_iso = today.format("%Y-%m-%d").to_string();
    let extended_iso = (today + Duration::days(3)).format("%Y-%m-%d").to_string();
    loyalty_card_links::release_coupon_for_order_in(
        tx,
        establishment_id,
        order_id,
        &today_iso,
        &extended_iso,
        &at.to_rfc3339(),
    )
    .await
}

/// Public, phone-independent loyalty flags returned by quote and repriced responses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorefrontLoyaltyFlags {
    pub loyalty_program_active: bool,
    pub referral_active: bool,
    pub referral_min_order_centavos: Option<i64>,
}

/// Returns whether the loyalty program and referral program are active for this storefront.
/// Depends only on establishment configuration, never on the caller's phone or referral code.
pub async fn storefront_flags_in(
    tx: &mut Transaction<'_, Sqlite>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
) -> AppResult<StorefrontLoyaltyFlags> {
    let loyalty_program_active =
        program_active_for_checkout_in(tx, catalog, enforcement, establishment_id).await?;
    if !loyalty_program_active {
        return Ok(StorefrontLoyaltyFlags::default());
    }
    let settings =
        crate::infrastructure::database::queries::loyalty_referral_settings::get_settings_or_default(
            &mut **tx,
            establishment_id,
        )
        .await?;
    let referral_active = settings.is_enabled();
    let referral_min_order_centavos =
        (referral_active && settings.min_order_centavos > 0).then_some(settings.min_order_centavos);
    Ok(StorefrontLoyaltyFlags {
        loyalty_program_active,
        referral_active,
        referral_min_order_centavos,
    })
}

/// True only when the module lifecycle permits grants, the establishment is active,
/// `loyalty.points.manage` is entitled today, and the establishment's program is `active`.
pub async fn program_active_for_checkout_in(
    tx: &mut Transaction<'_, Sqlite>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
) -> AppResult<bool> {
    if !has_capability_active_in(
        tx,
        catalog,
        enforcement,
        establishment_id,
        Capability::LoyaltyPointsManage,
    )
    .await?
    {
        return Ok(false);
    }
    let Some(program) = loyalty_programs::get_program(&mut **tx, establishment_id).await? else {
        return Ok(false);
    };
    Ok(program.status == ProgramStatus::Active.as_str())
}

/// Opens a loyalty wallet with recorded consent when the customer opts in at checkout
/// and the program is active. Does nothing if the wallet already exists or loyalty is inactive.
pub async fn enroll_at_checkout_in(
    tx: &mut Transaction<'_, Sqlite>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    customer_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    if !program_active_for_checkout_in(tx, catalog, enforcement, establishment_id).await? {
        return Ok(());
    }
    let _ = loyalty_wallets::enroll_wallet_in(tx, establishment_id, customer_id, &now.to_rfc3339())
        .await?;
    Ok(())
}

/// Computes estimated points for an order without reading customer or wallet records,
/// so the tracking page never leaks whether a phone number has a wallet or its balance.
#[allow(clippy::too_many_arguments)]
pub async fn estimate_order_points_in(
    tx: &mut Transaction<'_, Sqlite>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    items_subtotal_centavos: i64,
    discount_centavos: i64,
    at: DateTime<Utc>,
    order_state: &str,
) -> AppResult<Option<i64>> {
    if matches!(order_state, "cancelled" | "rejected") {
        return Ok(None);
    }
    if !has_capability_active_in(
        tx,
        catalog,
        enforcement,
        establishment_id,
        Capability::LoyaltyPointsManage,
    )
    .await?
    {
        return Ok(None);
    }
    let Some(program) = loyalty_programs::get_program(&mut **tx, establishment_id).await? else {
        return Ok(None);
    };
    if program.status != ProgramStatus::Active.as_str() {
        return Ok(None);
    }
    let eligible = (items_subtotal_centavos - discount_centavos).max(0);
    let points = order_earning_in(tx, establishment_id, &program, eligible, at)
        .await?
        .points;
    Ok((points > 0).then_some(points))
}

async fn has_capability_active_in(
    tx: &mut Transaction<'_, Sqlite>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    capability: Capability,
) -> AppResult<bool> {
    if catalog.capability_lifecycle(capability).grants() == GrantPolicy::Never {
        return Ok(false);
    }
    let status = ent_queries::operational_status(&mut **tx, establishment_id).await?;
    if OperationalStatus::parse(&status) != Some(OperationalStatus::Active) {
        return Ok(false);
    }
    let today = billing_now().date_naive();
    let decision = resolve_capability_with_catalog(
        &mut **tx,
        catalog,
        enforcement,
        establishment_id,
        capability,
        today,
    )
    .await?;
    Ok(decision.is_allowed())
}
