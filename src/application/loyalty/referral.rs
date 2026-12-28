//! Use cases for QR Loyalty customer referral settings, code generation, and checkout attachment.

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, SqlitePool, Transaction};

use super::checkout;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::loyalty::referral::{
    generate_referral_code, normalize_referral_code, validate_referral_settings,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::loyalty_referrals::{self, NewPendingReferral};
use crate::infrastructure::database::queries::{loyalty_referral_settings, loyalty_wallets};

pub async fn save_settings(
    pool: &SqlitePool,
    est_id: &str,
    referrer_points: i64,
    referred_points: i64,
    min_order_centavos: i64,
    monthly_limit: i64,
) -> AppResult<()> {
    let settings = validate_referral_settings(
        referrer_points,
        referred_points,
        min_order_centavos,
        monthly_limit,
    )
    .map_err(AppError::Validation)?;
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    loyalty_referral_settings::upsert_settings_in(&mut tx, est_id, settings, &now).await?;
    tx.commit().await?;
    Ok(())
}

/// Returns the wallet's referral code, creating it once in a short `BEGIN IMMEDIATE` transaction
/// when absent. Safe under concurrent card GETs (`ON CONFLICT DO NOTHING` + re-read).
pub async fn ensure_code_for_card(
    pool: &SqlitePool,
    est_id: &str,
    wallet_id: &str,
) -> AppResult<String> {
    if let Some(existing) = loyalty_referrals::get_code_for_wallet(pool, est_id, wallet_id).await? {
        return Ok(existing);
    }
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    for _ in 0..5 {
        if let Some(existing) =
            loyalty_referrals::get_code_for_wallet(&mut *tx, est_id, wallet_id).await?
        {
            tx.commit().await?;
            return Ok(existing);
        }
        let candidate = generate_referral_code().map_err(|k| AppError::Internal(k.to_owned()))?;
        loyalty_referrals::insert_code_ignore_in(&mut tx, est_id, wallet_id, &candidate, &now)
            .await?;
    }
    let final_code = loyalty_referrals::get_code_for_wallet(&mut *tx, est_id, wallet_id).await?;
    tx.commit().await?;
    final_code.ok_or_else(|| AppError::Internal("referral code generation failed".into()))
}

/// Enrolls a consenting customer at Delivery checkout and silently attaches a pending referral
/// when the customer is new (no prior wallet, no prior active order), the code is valid inside
/// this establishment, referral is enabled, and it is not a self-referral.
///
/// Every refusal is silent: the order never fails and nothing leaks code validity or history.
#[allow(clippy::too_many_arguments)]
pub async fn enroll_and_attach_referral_in(
    tx: &mut Transaction<'_, Sqlite>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    customer_id: &str,
    order_id: &str,
    raw_referral_code: Option<&str>,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let had_wallet = loyalty_wallets::find_wallet_by_customer(&mut **tx, est_id, customer_id)
        .await?
        .is_some();
    checkout::enroll_at_checkout_in(tx, catalog, enforcement, est_id, customer_id, now).await?;
    if had_wallet {
        return Ok(());
    }
    let Some(raw_code) = raw_referral_code else {
        return Ok(());
    };
    let Some(code) = normalize_referral_code(raw_code) else {
        return Ok(());
    };
    let settings = loyalty_referral_settings::get_settings_or_default(&mut **tx, est_id).await?;
    if !settings.is_enabled() {
        return Ok(());
    }
    let Some(new_wallet) =
        loyalty_wallets::find_wallet_by_customer(&mut **tx, est_id, customer_id).await?
    else {
        return Ok(());
    };
    if new_wallet.closed_at.is_some() {
        return Ok(());
    }
    let Some(referrer) = loyalty_referrals::find_code_owner_in(&mut **tx, est_id, &code).await?
    else {
        return Ok(());
    };
    if referrer.closed_at.is_some()
        || referrer.wallet_id == new_wallet.id
        || referrer.customer_id == customer_id
    {
        return Ok(());
    }
    let new_phone = loyalty_referrals::customer_phone_in(&mut **tx, est_id, customer_id).await?;
    if let (Some(ref_phone), Some(cur_phone)) =
        (referrer.phone_e164.as_deref(), new_phone.as_deref())
        && !ref_phone.trim().is_empty()
        && ref_phone.trim() == cur_phone.trim()
    {
        return Ok(());
    }
    if loyalty_referrals::has_other_active_order_in(&mut **tx, est_id, customer_id, order_id)
        .await?
    {
        return Ok(());
    }
    let _ = loyalty_referrals::insert_pending_in(
        tx,
        NewPendingReferral {
            establishment_id: est_id,
            referrer_wallet_id: &referrer.wallet_id,
            referred_wallet_id: &new_wallet.id,
            attached_order_id: order_id,
            settings,
            now_iso: &now.to_rfc3339(),
        },
    )
    .await?;
    Ok(())
}
