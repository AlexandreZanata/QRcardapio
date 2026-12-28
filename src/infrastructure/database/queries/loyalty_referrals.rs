//! SQLite queries for QR Loyalty referral codes and the life of an invitation.

use sqlx::{Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::domain::loyalty::referral::ReferralSettings;
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReferralCodeOwner {
    pub wallet_id: String,
    pub customer_id: String,
    pub phone_e164: Option<String>,
    pub closed_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoyaltyReferralRow {
    pub id: String,
    pub establishment_id: String,
    pub referrer_wallet_id: String,
    pub referred_wallet_id: String,
    pub attached_order_id: Option<String>,
    pub state: String,
    pub referrer_points: i64,
    pub referred_points: i64,
    pub min_order_centavos: i64,
    pub settled_order_id: Option<String>,
    pub settled_month: Option<String>,
    pub referrer_entry_id: Option<String>,
    pub referred_entry_id: Option<String>,
    pub created_at: String,
    pub closed_at: Option<String>,
}

pub async fn get_code_for_wallet<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    wallet_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT code FROM loyalty_referral_codes
         WHERE establishment_id = ? AND wallet_id = ?",
    )
    .bind(est_id)
    .bind(wallet_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn insert_code_ignore_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    wallet_id: &str,
    code: &str,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_referral_codes (wallet_id, establishment_id, code, created_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT DO NOTHING",
    )
    .bind(wallet_id)
    .bind(est_id)
    .bind(code)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn find_code_owner_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    code: &str,
) -> AppResult<Option<ReferralCodeOwner>> {
    Ok(sqlx::query_as(
        "SELECT c.wallet_id,
                w.customer_id,
                cu.phone_e164,
                w.closed_at
         FROM loyalty_referral_codes c
         JOIN loyalty_wallets w
           ON w.id = c.wallet_id AND w.establishment_id = c.establishment_id
         LEFT JOIN customers cu
           ON cu.id = w.customer_id AND cu.establishment_id = w.establishment_id
         WHERE c.establishment_id = ? AND c.code = ?",
    )
    .bind(est_id)
    .bind(code)
    .fetch_optional(executor)
    .await?)
}

pub async fn customer_phone_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    customer_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT phone_e164 FROM customers
         WHERE establishment_id = ? AND id = ? AND erased_at IS NULL",
    )
    .bind(est_id)
    .bind(customer_id)
    .fetch_optional(executor)
    .await?
    .flatten())
}

pub async fn has_other_active_order_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    customer_id: &str,
    exclude_order_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM orders o
            JOIN order_customers oc
              ON oc.establishment_id = o.establishment_id AND oc.order_id = o.id
            WHERE o.establishment_id = ?
              AND oc.customer_id = ?
              AND o.id <> ?
              AND o.state NOT IN ('rejected', 'cancelled')
         )",
    )
    .bind(est_id)
    .bind(customer_id)
    .bind(exclude_order_id)
    .fetch_one(executor)
    .await?)
}

pub struct NewPendingReferral<'a> {
    pub establishment_id: &'a str,
    pub referrer_wallet_id: &'a str,
    pub referred_wallet_id: &'a str,
    pub attached_order_id: &'a str,
    pub settings: ReferralSettings,
    pub now_iso: &'a str,
}

pub async fn insert_pending_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewPendingReferral<'_>,
) -> AppResult<bool> {
    let id = Uuid::now_v7().to_string();
    let res = sqlx::query(
        "INSERT INTO loyalty_referrals (
            id, establishment_id, referrer_wallet_id, referred_wallet_id,
            attached_order_id, state, referrer_points, referred_points,
            min_order_centavos, created_at
         ) VALUES (?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?)
         ON CONFLICT (referred_wallet_id) DO NOTHING",
    )
    .bind(&id)
    .bind(input.establishment_id)
    .bind(input.referrer_wallet_id)
    .bind(input.referred_wallet_id)
    .bind(input.attached_order_id)
    .bind(input.settings.referrer_points)
    .bind(input.settings.referred_points)
    .bind(input.settings.min_order_centavos)
    .bind(input.now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn find_pending_by_referred_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    referred_wallet_id: &str,
) -> AppResult<Option<LoyaltyReferralRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, referrer_wallet_id, referred_wallet_id,
                attached_order_id, state, referrer_points, referred_points,
                min_order_centavos, settled_order_id, settled_month,
                referrer_entry_id, referred_entry_id, created_at, closed_at
         FROM loyalty_referrals
         WHERE establishment_id = ? AND referred_wallet_id = ? AND state = 'pending'",
    )
    .bind(est_id)
    .bind(referred_wallet_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn find_by_settled_order_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    settled_order_id: &str,
) -> AppResult<Option<LoyaltyReferralRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, referrer_wallet_id, referred_wallet_id,
                attached_order_id, state, referrer_points, referred_points,
                min_order_centavos, settled_order_id, settled_month,
                referrer_entry_id, referred_entry_id, created_at, closed_at
         FROM loyalty_referrals
         WHERE establishment_id = ? AND settled_order_id = ?
           AND state IN ('rewarded', 'referred_only')",
    )
    .bind(est_id)
    .bind(settled_order_id)
    .fetch_optional(executor)
    .await?)
}

/// Invitations of the month that gave points to the referrer. One that rewarded only the friend
/// does not use the limit.
pub async fn count_rewarded_in_month_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    referrer_wallet_id: &str,
    year_month: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM loyalty_referrals
         WHERE establishment_id = ?
           AND referrer_wallet_id = ?
           AND state = 'rewarded'
           AND referrer_entry_id IS NOT NULL
           AND settled_month = ?",
    )
    .bind(est_id)
    .bind(referrer_wallet_id)
    .bind(year_month)
    .fetch_one(executor)
    .await?)
}

pub struct SettleReferral<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub state: &'a str,
    pub settled_order_id: &'a str,
    pub settled_month: Option<&'a str>,
    pub referrer_entry_id: Option<&'a str>,
    pub referred_entry_id: Option<&'a str>,
    pub closed_at: &'a str,
}

pub async fn settle_pending_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: SettleReferral<'_>,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE loyalty_referrals
         SET state = ?,
             settled_order_id = ?,
             settled_month = ?,
             referrer_entry_id = ?,
             referred_entry_id = ?,
             closed_at = ?
         WHERE id = ? AND establishment_id = ? AND state = 'pending'",
    )
    .bind(input.state)
    .bind(input.settled_order_id)
    .bind(input.settled_month)
    .bind(input.referrer_entry_id)
    .bind(input.referred_entry_id)
    .bind(input.closed_at)
    .bind(input.id)
    .bind(input.establishment_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn mark_reversed_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    referral_id: &str,
    closed_at: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE loyalty_referrals
         SET state = 'reversed', closed_at = ?
         WHERE id = ? AND establishment_id = ? AND state IN ('rewarded', 'referred_only')",
    )
    .bind(closed_at)
    .bind(referral_id)
    .bind(est_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}
