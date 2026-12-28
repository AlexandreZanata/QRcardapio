//! Use cases for QR Loyalty private customer card links and self-service coupon exchanges.

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::SqlitePool;

use crate::application::entitlements::{Denial, Enforcement, authorize_with_catalog};
use crate::application::loyalty::ledger::{self, RedeemActor, RedeemResult};
use crate::domain::billing::billing_now;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{ActorRole, Operation};
use crate::domain::loyalty::growth::{BonusLabelInfo, TierStatus};
use crate::domain::loyalty::{
    DEFAULT_TIMEZONE, MAX_CARD_REDEMPTIONS_PER_DAY, ProgramStatus, RewardKind,
    coupon_discount_from_values, is_valid_card_token, local_date_for_tz,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::{
    loyalty_card_links::{self, ActiveCouponRow},
    loyalty_growth,
    loyalty_ledger::{self, LedgerEntryRow},
    loyalty_programs, loyalty_referral_lists, loyalty_referral_settings, loyalty_wallets,
};
use crate::infrastructure::security::{generate_token_32, sha256_hex};

pub struct IssuedCardLink {
    pub link_id: String,
    pub raw_token: String,
    pub created_at: String,
}

pub struct CardNextExpiry {
    pub date: String,
    pub points: i64,
}

pub struct CardRewardItem {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub cost_points: i64,
    pub missing_points: i64,
    pub coupon_value_centavos: Option<i64>,
    pub coupon_value_bps: Option<i64>,
    pub coupon_valid_days: i64,
    pub is_coupon_redeemable: bool,
}

pub struct CardReferralData {
    pub code: String,
    pub referrer_points: i64,
    pub referred_points: i64,
    pub min_order_centavos: i64,
    pub monthly_limit: i64,
    pub rewarded_count: i64,
}

pub struct CardPageData {
    pub link_id: String,
    pub establishment_name: String,
    pub establishment_slug: String,
    pub accent_color: String,
    pub time_zone: String,
    pub storefront_ordering_available: bool,
    pub balance_points: i64,
    pub next_expiry: Option<CardNextExpiry>,
    pub tier_status: Option<TierStatus>,
    pub has_birthday: bool,
    pub birthday_bonus_points: i64,
    pub referral: Option<CardReferralData>,
    pub entries: Vec<LedgerEntryRow>,
    pub entry_bonus_labels: std::collections::HashMap<String, BonusLabelInfo>,
    pub rewards: Vec<CardRewardItem>,
    pub active_coupons: Vec<ActiveCouponRow>,
    pub can_redeem: bool,
    pub program_active: bool,
    pub module_redeem_allowed: bool,
    pub daily_remaining: i64,
}

pub struct CardRedeemOutcome {
    pub result: RedeemResult,
    pub storefront_slug: Option<String>,
}

pub async fn create_card_link(
    pool: &SqlitePool,
    establishment_id: &str,
    wallet_id: &str,
    actor_account_id: &str,
) -> AppResult<IssuedCardLink> {
    let raw_token = generate_token_32()?;
    let token_hash = sha256_hex(&raw_token);
    let now = Utc::now().to_rfc3339();

    let mut tx = begin_immediate(pool).await?;
    let wallet = loyalty_wallets::get_wallet(&mut *tx, establishment_id, wallet_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if wallet.closed_at.is_some() {
        return Err(AppError::Conflict("loyalty.error.wallet_closed"));
    }
    let link_id = loyalty_card_links::replace_card_link_in(
        &mut tx,
        establishment_id,
        wallet_id,
        &token_hash,
        actor_account_id,
        &now,
    )
    .await?;
    tx.commit().await?;
    Ok(IssuedCardLink {
        link_id,
        raw_token,
        created_at: now,
    })
}

pub async fn revoke_card_link(
    pool: &SqlitePool,
    establishment_id: &str,
    wallet_id: &str,
) -> AppResult<bool> {
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let _ = loyalty_wallets::get_wallet(&mut *tx, establishment_id, wallet_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let revoked =
        loyalty_card_links::revoke_for_wallet_in(&mut tx, establishment_id, wallet_id, &now)
            .await?;
    tx.commit().await?;
    Ok(revoked > 0)
}

pub async fn resolve_card_theme(pool: &SqlitePool, raw_token: &str) -> AppResult<String> {
    if !is_valid_card_token(raw_token) {
        return Err(AppError::NotFound("loyalty_card.error.not_found"));
    }
    let token_hash = sha256_hex(raw_token);
    let target = loyalty_card_links::find_active_by_token_hash(pool, &token_hash)
        .await?
        .ok_or(AppError::NotFound("loyalty_card.error.not_found"))?;
    Ok(target.accent_color)
}

pub async fn load_card_view(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    raw_token: &str,
    now: DateTime<Utc>,
) -> AppResult<CardPageData> {
    if !is_valid_card_token(raw_token) {
        return Err(AppError::NotFound("loyalty_card.error.not_found"));
    }
    let token_hash = sha256_hex(raw_token);
    let target = loyalty_card_links::find_active_by_token_hash(pool, &token_hash)
        .await?
        .ok_or(AppError::NotFound("loyalty_card.error.not_found"))?;
    let est_id = &target.establishment_id;
    let wallet_id = &target.wallet_id;

    let program = loyalty_programs::get_program(pool, est_id).await?;
    let tz = program
        .as_ref()
        .map_or(DEFAULT_TIMEZONE, |p| p.timezone.as_str());
    let today = local_date_for_tz(now, tz);
    let today_iso = today.format("%Y-%m-%d").to_string();
    let program_active = program
        .as_ref()
        .is_some_and(|p| p.status == ProgramStatus::Active.as_str());

    let module_redeem_allowed = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        ActorRole::Consumer,
        Operation::LoyaltyRewardRedeem,
        billing_now().date_naive(),
    )
    .await?
    .is_ok();
    let storefront_ordering_available = target.storefront_published
        && authorize_with_catalog(
            pool,
            catalog,
            enforcement,
            est_id,
            ActorRole::Consumer,
            Operation::DeliveryOrderPlace,
            billing_now().date_naive(),
        )
        .await?
        .is_ok();

    let open_lots = loyalty_ledger::open_credit_lots(pool, est_id, wallet_id).await?;
    let (effective_balance, next_expiry) =
        compute_balance_and_expiry(target.balance_points, &open_lots, today);

    let used_today =
        loyalty_card_links::count_card_redemptions_on(pool, est_id, wallet_id, &today_iso).await?;
    let daily_remaining = (MAX_CARD_REDEMPTIONS_PER_DAY - used_today).max(0);
    let can_redeem = module_redeem_allowed && program_active && daily_remaining > 0;

    let entries = loyalty_ledger::list_for_wallet(pool, est_id, wallet_id, 20, 0).await?;
    let entry_ids: Vec<String> = entries.iter().map(|e| e.id.clone()).collect();
    let entry_bonus_labels =
        loyalty_growth::bonus_labels_for_entries(pool, est_id, &entry_ids).await?;
    let tier_status = super::growth::wallet_tier_status(pool, est_id, wallet_id, now).await?;
    let growth_settings = loyalty_growth::get_settings_or_default(pool, est_id).await?;
    let has_birthday = loyalty_growth::get_birthday(pool, est_id, wallet_id)
        .await?
        .is_some();
    let referral = load_card_referral(
        pool,
        catalog,
        enforcement,
        est_id,
        wallet_id,
        storefront_ordering_available,
    )
    .await;
    let rewards_raw = loyalty_programs::list_rewards(pool, est_id).await?;
    let rewards = rewards_raw
        .into_iter()
        .filter(|r| r.is_active == 1)
        .map(|r| {
            let is_coupon_redeemable = r.kind == RewardKind::Coupon.as_str()
                && coupon_discount_from_values(r.coupon_value_centavos, r.coupon_value_bps)
                    .is_some();
            CardRewardItem {
                id: r.id,
                kind: r.kind,
                name: r.name,
                name_en: r.name_en,
                name_es: r.name_es,
                cost_points: r.cost_points,
                missing_points: (r.cost_points - effective_balance).max(0),
                coupon_value_centavos: r.coupon_value_centavos,
                coupon_value_bps: r.coupon_value_bps,
                coupon_valid_days: r.coupon_valid_days,
                is_coupon_redeemable,
            }
        })
        .collect();

    let active_coupons =
        loyalty_card_links::list_active_coupons_for_wallet(pool, est_id, wallet_id, &today_iso)
            .await?;

    Ok(CardPageData {
        link_id: target.link_id,
        establishment_name: target.establishment_name,
        establishment_slug: target.establishment_slug,
        accent_color: target.accent_color,
        time_zone: tz.to_owned(),
        storefront_ordering_available,
        balance_points: effective_balance,
        next_expiry,
        tier_status,
        has_birthday,
        birthday_bonus_points: growth_settings.birthday_bonus_points,
        referral,
        entries,
        entry_bonus_labels,
        rewards,
        active_coupons,
        can_redeem,
        program_active,
        module_redeem_allowed,
        daily_remaining,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn redeem_from_card(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    raw_token: &str,
    reward_id: &str,
    form_key: &str,
    confirmed: bool,
) -> AppResult<CardRedeemOutcome> {
    if !is_valid_card_token(raw_token) {
        return Err(AppError::NotFound("loyalty_card.error.not_found"));
    }
    if !confirmed {
        return Err(AppError::Validation("loyalty_card.error.confirm_required"));
    }
    let clean_form_key = form_key.trim();
    if !(16..=100).contains(&clean_form_key.len())
        || !clean_form_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(AppError::Validation("loyalty_card.error.invalid_form_key"));
    }

    let token_hash = sha256_hex(raw_token);
    let target = loyalty_card_links::find_active_by_token_hash(pool, &token_hash)
        .await?
        .ok_or(AppError::NotFound("loyalty_card.error.not_found"))?;

    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        &target.establishment_id,
        ActorRole::Consumer,
        Operation::LoyaltyRewardRedeem,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;

    let result = ledger::redeem_reward_as(
        pool,
        &target.establishment_id,
        &target.wallet_id,
        reward_id.trim(),
        RedeemActor::ConsumerCard {
            link_id: &target.link_id,
            form_key: clean_form_key,
            daily_limit: MAX_CARD_REDEMPTIONS_PER_DAY,
        },
    )
    .await?;

    let ordering_available = target.storefront_published
        && authorize_with_catalog(
            pool,
            catalog,
            enforcement,
            &target.establishment_id,
            ActorRole::Consumer,
            Operation::DeliveryOrderPlace,
            billing_now().date_naive(),
        )
        .await?
        .is_ok();

    Ok(CardRedeemOutcome {
        result,
        storefront_slug: ordering_available.then_some(target.establishment_slug),
    })
}

async fn load_card_referral(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    wallet_id: &str,
    storefront_ordering_available: bool,
) -> Option<CardReferralData> {
    if !storefront_ordering_available {
        return None;
    }
    let settings = loyalty_referral_settings::get_settings_or_default(pool, est_id)
        .await
        .ok()?;
    if !settings.is_enabled() {
        return None;
    }
    let mut tx = pool.begin().await.ok()?;
    let active =
        super::checkout::program_active_for_checkout_in(&mut tx, catalog, enforcement, est_id)
            .await
            .ok()?;
    let _ = tx.commit().await;
    if !active {
        return None;
    }
    let code = match super::referral::ensure_code_for_card(pool, est_id, wallet_id).await {
        Ok(code) => code,
        Err(_) => {
            tracing::warn!(establishment_id = %est_id, "failed to prepare loyalty referral code");
            return None;
        }
    };
    let rewarded_count =
        loyalty_referral_lists::count_rewarded_for_referrer(pool, est_id, wallet_id)
            .await
            .unwrap_or(0);
    Some(CardReferralData {
        code,
        referrer_points: settings.referrer_points,
        referred_points: settings.referred_points,
        min_order_centavos: settings.min_order_centavos,
        monthly_limit: settings.monthly_limit,
        rewarded_count,
    })
}

fn compute_balance_and_expiry(
    cached_balance: i64,
    open_lots: &[crate::domain::loyalty::OpenCreditLot],
    today: NaiveDate,
) -> (i64, Option<CardNextExpiry>) {
    let mut overdue: i64 = 0;
    let mut next_date: Option<NaiveDate> = None;
    let mut next_points: i64 = 0;
    for lot in open_lots {
        if lot.expires_on < today {
            overdue = overdue.saturating_add(lot.remaining_points);
            continue;
        }
        match next_date {
            None => {
                next_date = Some(lot.expires_on);
                next_points = lot.remaining_points;
            }
            Some(date) if lot.expires_on == date => {
                next_points = next_points.saturating_add(lot.remaining_points);
            }
            Some(_) => break,
        }
    }
    let effective_balance = cached_balance - overdue;
    let next_expiry = next_date
        .filter(|_| effective_balance > 0 && next_points > 0)
        .map(|date| CardNextExpiry {
            date: date.format("%Y-%m-%d").to_string(),
            points: next_points.min(effective_balance),
        });
    (effective_balance, next_expiry)
}
