use chrono::{DateTime, Utc};
use sqlx::{Sqlite, SqliteConnection, SqlitePool, Transaction};

use super::types::{
    StorefrontCouponResult, StorefrontQuoteInput, StorefrontQuoteLine, StorefrontQuoteResponse,
};
use super::{STOREFRONT_CHANNEL, authorize_consumer_place, parse_mode, validate_lines};
use crate::application::commerce::checkout;
use crate::application::entitlements::Enforcement;
use crate::application::loyalty::checkout::{
    self as loyalty_checkout, CouponRefusal, StorefrontLoyaltyFlags,
};
use crate::domain::commerce::business_hours::ServiceMode;
use crate::domain::commerce::checkout::{CheckoutCart, CheckoutQuote, CheckoutTarget};
use crate::domain::commerce::discount::Discount;
use crate::domain::commerce::order_payment::OfflinePaymentChoice;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::delivery::coupon::{Coupon, CouponEvaluation, validate_coupon_code};
use crate::domain::delivery::schedule::{normalize_slot_utc, validate_requested_slot};
use crate::domain::delivery::zone::DeliveryZone;
use crate::domain::loyalty::is_loyalty_coupon_code_format;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{
    business_hours, delivery_coupon_rules, delivery_coupons, delivery_schedule,
    delivery_storefronts, delivery_zones,
};
use crate::infrastructure::security::failure_limit::FailureLimiter;
use crate::infrastructure::security::rate_limit::AppRateLimiters;

pub(super) enum ResolvedCoupon {
    Delivery(Coupon),
    Loyalty(String),
}

pub async fn quote(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    rate_limiters: &AppRateLimiters,
    slug: &str,
    input: StorefrontQuoteInput,
    now: DateTime<Utc>,
) -> AppResult<StorefrontQuoteResponse> {
    if input.catalog_version < 1 {
        return Err(AppError::Validation("delivery.invalid_checkout"));
    }
    let mode = parse_mode(&input.fulfillment)?;
    let items = validate_lines(&input.lines)?;
    let (est, _) = delivery_storefronts::find_published_by_slug(pool, slug)
        .await?
        .ok_or(AppError::NotFound("delivery.storefront_not_found"))?;
    authorize_consumer_place(pool, catalog, enforcement, &est.id).await?;

    let mut tx = pool.begin().await?;
    let schedule = business_hours::load_in(&mut tx, &est.id).await?;
    let schedule_settings = delivery_schedule::get_settings_or_default(&mut *tx, &est.id).await?;
    if !schedule.settings.serves(mode) {
        return Err(AppError::Validation("delivery.mode_unavailable"));
    }
    let scheduled_for = match input.scheduled_for.as_deref() {
        Some(raw) => {
            let slot_utc = validate_requested_slot(&schedule, &schedule_settings, mode, now, raw)?;
            if let Some(limit) = schedule_settings.max_orders_per_slot {
                let taken =
                    delivery_schedule::count_active_for_slot(&mut *tx, &est.id, slot_utc).await?;
                if taken >= limit {
                    return Err(AppError::Validation("delivery.slot_unavailable"));
                }
            }
            Some(slot_utc)
        }
        None => None,
    };
    let zone = resolve_zone(&mut tx, &est.id, mode, input.zone_id.as_deref()).await?;

    let cart = CheckoutCart {
        catalog_version: input.catalog_version,
        items,
    };
    let base_target = CheckoutTarget {
        establishment_id: &est.id,
        catalog_channel: STOREFRONT_CHANNEL,
        mode,
        delivery_fee_centavos: 0,
        discount: None,
    };
    let snapshot = checkout::CheckoutSnapshot::load_in(&mut tx, base_target, &schedule).await?;
    let base_quote = snapshot.quote(base_target, &cart, now)?;
    let subtotal = base_quote.totals.map(|t| t.items_subtotal_centavos);
    let (coupon, coupon_result) = evaluate_coupon(
        &mut tx,
        catalog,
        enforcement,
        &est.id,
        mode,
        subtotal,
        input.coupon_code.as_deref(),
        now,
        &schedule.settings.time_zone,
        None,
        Some(&rate_limiters.loyalty_coupon_guess_est),
    )
    .await?;

    let discount = coupon.as_ref().map(|(_, discount, _)| *discount);
    let free_delivery = coupon.as_ref().is_some_and(|(_, _, free)| *free);
    let base_fee = zone_fee(zone.as_ref(), subtotal);
    let effective_fee = if free_delivery { 0 } else { base_fee };
    let final_quote = if discount.is_some() || effective_fee > 0 {
        let final_target = CheckoutTarget {
            establishment_id: &est.id,
            catalog_channel: STOREFRONT_CHANNEL,
            mode,
            delivery_fee_centavos: effective_fee,
            discount,
        };
        snapshot.quote(final_target, &cart, now)?
    } else {
        base_quote
    };
    let loyalty_flags =
        loyalty_checkout::storefront_flags_in(&mut tx, catalog, enforcement, &est.id).await?;

    tx.commit().await?;
    Ok(build_quote_response(
        &final_quote,
        zone.as_ref(),
        coupon_result,
        loyalty_flags,
        schedule_settings.scheduling_enabled,
        scheduled_for,
    ))
}

pub(super) async fn resolve_zone(
    connection: &mut SqliteConnection,
    est_id: &str,
    mode: ServiceMode,
    zone_id: Option<&str>,
) -> AppResult<Option<DeliveryZone>> {
    match mode {
        ServiceMode::Pickup => Ok(None),
        ServiceMode::Delivery => {
            let Some(id) = zone_id.map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(AppError::Validation("delivery.zone_not_served"));
            };
            let zone = delivery_zones::get_in(connection, est_id, id)
                .await?
                .filter(|z| z.is_active)
                .ok_or(AppError::Validation("delivery.zone_not_served"))?;
            Ok(Some(zone))
        }
    }
}

pub(super) fn zone_fee(zone: Option<&DeliveryZone>, subtotal: Option<i64>) -> i64 {
    zone.map_or(0, |zone| {
        subtotal.map_or(zone.fee_centavos, |subtotal| {
            zone.effective_fee_centavos(subtotal)
        })
    })
}

fn minimum_order(quote: &CheckoutQuote, zone: Option<&DeliveryZone>) -> i64 {
    zone.map_or(quote.minimum_order_centavos, |zone| {
        zone.effective_min_order_centavos(quote.minimum_order_centavos)
    })
}

/// The remaining conditions of the checkout core that do not depend on the phone. The core checks
/// them again when it writes the order; here they must answer before any phone rule does.
pub(super) fn ensure_placeable(
    quote: &CheckoutQuote,
    zone: Option<&DeliveryZone>,
    payment: OfflinePaymentChoice,
) -> AppResult<()> {
    let Some(totals) = quote.totals else {
        return Ok(());
    };
    if totals.items_subtotal_centavos < minimum_order(quote, zone) {
        return Err(AppError::Validation("delivery.below_minimum"));
    }
    if !payment.accepts_change(totals.total_centavos) {
        return Err(AppError::Validation("commerce.invalid_cash_change"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn evaluate_coupon(
    tx: &mut Transaction<'_, Sqlite>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    mode: ServiceMode,
    subtotal: Option<i64>,
    raw_code: Option<&str>,
    now: DateTime<Utc>,
    time_zone: &str,
    phone_e164: Option<&str>,
    guess_limiter: Option<&FailureLimiter<String>>,
) -> AppResult<(
    Option<(ResolvedCoupon, Discount, bool)>,
    Option<StorefrontCouponResult>,
)> {
    let Some(raw) = raw_code.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((None, None));
    };
    // An item ran out: there is nothing to discount yet, and that says nothing about the code.
    let Some(sub) = subtotal else {
        return Ok((None, None));
    };
    let rejected = (None, Some(StorefrontCouponResult::invalid()));
    let Ok(code) = validate_coupon_code(raw) else {
        return Ok(rejected);
    };
    // A Delivery coupon with the same text always wins over a loyalty code.
    if let Some(coupon) = delivery_coupons::get_by_code_in(&mut **tx, est_id, &code).await? {
        let rules = delivery_coupon_rules::get_for_coupon_in(&mut **tx, est_id, &coupon.id).await?;
        let redemptions = match (phone_e164, coupon.max_per_customer) {
            (Some(phone), Some(_)) => {
                delivery_coupons::count_customer_redemptions_in(
                    &mut **tx, est_id, &coupon.id, phone,
                )
                .await?
            }
            _ => 0,
        };
        let has_prior_order = match (phone_e164, rules.as_ref().map(|r| r.first_order_only)) {
            (Some(phone), Some(true)) => {
                delivery_coupon_rules::has_prior_order_by_phone_in(&mut **tx, est_id, phone).await?
            }
            _ => false,
        };
        let first_order_only = rules.as_ref().is_some_and(|r| r.first_order_only);
        return match coupon.evaluate_with_rules(
            mode,
            sub,
            now,
            time_zone,
            redemptions,
            rules.as_ref(),
            has_prior_order,
        ) {
            CouponEvaluation::Applied(discount) => Ok((
                Some((ResolvedCoupon::Delivery(coupon), discount, false)),
                Some(StorefrontCouponResult {
                    first_order_only,
                    ..StorefrontCouponResult::applied()
                }),
            )),
            CouponEvaluation::AppliedFreeDelivery => Ok((
                Some((
                    ResolvedCoupon::Delivery(coupon),
                    Discount::FixedCentavos(0),
                    true,
                )),
                Some(StorefrontCouponResult {
                    free_delivery: true,
                    first_order_only,
                    ..StorefrontCouponResult::applied()
                }),
            )),
            CouponEvaluation::RejectedSchedule(cond) => {
                Ok((None, Some(StorefrontCouponResult::schedule_invalid(cond))))
            }
            CouponEvaluation::Rejected => Ok(rejected),
        };
    }
    if !is_loyalty_coupon_code_format(&code) {
        return Ok(rejected);
    }
    if guess_limiter.is_some_and(|limiter| limiter.retry_after(est_id).is_some()) {
        return Ok(rejected);
    }
    match loyalty_checkout::evaluate_or_consume_coupon_in(
        tx,
        catalog,
        enforcement,
        est_id,
        &code,
        sub,
        now,
        None,
    )
    .await?
    {
        Ok(eval) => Ok((
            Some((
                ResolvedCoupon::Loyalty(eval.normalized_code),
                eval.discount,
                false,
            )),
            Some(StorefrontCouponResult::applied()),
        )),
        Err(CouponRefusal::NotFound) => {
            if let Some(limiter) = guess_limiter {
                limiter.record_failure(est_id.to_owned());
            }
            Ok(rejected)
        }
        Err(CouponRefusal::ModuleUnavailable | CouponRefusal::InvalidOrExpired) => Ok(rejected),
    }
}

pub(super) fn build_quote_response(
    quote: &CheckoutQuote,
    zone: Option<&DeliveryZone>,
    coupon: Option<StorefrontCouponResult>,
    loyalty: StorefrontLoyaltyFlags,
    scheduling_enabled: bool,
    scheduled_for: Option<DateTime<Utc>>,
) -> StorefrontQuoteResponse {
    let min_order = minimum_order(quote, zone);
    let mut issues = Vec::new();
    if let Some(issue) = quote.issue {
        issues.push(issue.i18n_key().to_owned());
    }
    if quote
        .totals
        .is_some_and(|t| t.items_subtotal_centavos < min_order)
    {
        issues.push("delivery.below_minimum".to_owned());
    }
    StorefrontQuoteResponse {
        catalog_version: quote.catalog_version,
        lines: quote
            .lines
            .iter()
            .map(|line| match line {
                Some(p) => StorefrontQuoteLine {
                    unit_price_centavos: Some(p.unit_price_centavos),
                    line_total_centavos: Some(p.line_total_centavos),
                    available: true,
                },
                None => StorefrontQuoteLine {
                    unit_price_centavos: None,
                    line_total_centavos: None,
                    available: false,
                },
            })
            .collect(),
        items_subtotal_centavos: quote.totals.map(|t| t.items_subtotal_centavos),
        discount_centavos: quote.totals.map(|t| t.discount_centavos),
        delivery_fee_centavos: quote.totals.map(|t| t.delivery_fee_centavos),
        total_centavos: quote.totals.map(|t| t.total_centavos),
        minimum_order_centavos: min_order,
        coupon,
        open_now: quote.open_now,
        eta_minutes: zone.map(|z| [z.eta_min_minutes, z.eta_max_minutes]),
        issues,
        loyalty_program_active: loyalty.loyalty_program_active,
        referral_active: loyalty.referral_active,
        referral_min_order_centavos: loyalty.referral_min_order_centavos,
        scheduling_enabled,
        scheduled_for: scheduled_for.map(normalize_slot_utc),
    }
}
