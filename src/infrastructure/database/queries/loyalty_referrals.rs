//! SQLite queries for QR Loyalty referral settings, codes, invitations, and reporting.

use sqlx::{Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::domain::loyalty::referral::ReferralSettings;
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
struct SettingsRow {
    referrer_points: i64,
    referred_points: i64,
    min_order_centavos: i64,
    monthly_limit: i64,
}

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

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReferralDashboardRow {
    pub id: String,
    pub state: String,
    pub referrer_name: Option<String>,
    pub referred_name: Option<String>,
    pub referrer_points: i64,
    pub referred_points: i64,
    pub referrer_entry_id: Option<String>,
    pub referred_entry_id: Option<String>,
    pub created_at: String,
    pub closed_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CustomerReferralExportRow {
    pub role: String,
    pub state: String,
    pub points: i64,
    pub created_at: String,
    pub closed_at: Option<String>,
}

pub async fn get_settings_or_default<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<ReferralSettings> {
    let row: Option<SettingsRow> = sqlx::query_as(
        "SELECT referrer_points, referred_points, min_order_centavos, monthly_limit
         FROM loyalty_referral_settings
         WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(executor)
    .await?;
    Ok(
        row.map_or_else(ReferralSettings::default, |r| ReferralSettings {
            referrer_points: r.referrer_points,
            referred_points: r.referred_points,
            min_order_centavos: r.min_order_centavos,
            monthly_limit: r.monthly_limit,
        }),
    )
}

pub async fn upsert_settings_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    settings: ReferralSettings,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_referral_settings (
            establishment_id, referrer_points, referred_points,
            min_order_centavos, monthly_limit, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id) DO UPDATE SET
            referrer_points = excluded.referrer_points,
            referred_points = excluded.referred_points,
            min_order_centavos = excluded.min_order_centavos,
            monthly_limit = excluded.monthly_limit,
            updated_at = excluded.updated_at",
    )
    .bind(est_id)
    .bind(settings.referrer_points)
    .bind(settings.referred_points)
    .bind(settings.min_order_centavos)
    .bind(settings.monthly_limit)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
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

pub async fn has_other_completed_paid_order_in<'e>(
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
              AND o.state = 'completed'
              AND o.total_centavos > 0
              AND COALESCE((
                  SELECT SUM(p.amount_centavos) FROM order_payments p
                  WHERE p.establishment_id = o.establishment_id
                    AND p.order_id = o.id
                    AND p.state IN ('confirmed', 'partially_refunded', 'refunded')
              ), 0) >= o.total_centavos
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

pub async fn count_rewarded_for_referrer<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    referrer_wallet_id: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM loyalty_referrals
         WHERE establishment_id = ? AND referrer_wallet_id = ? AND state = 'rewarded'",
    )
    .bind(est_id)
    .bind(referrer_wallet_id)
    .fetch_one(executor)
    .await?)
}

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

pub async fn list_for_dashboard<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    limit: i64,
    offset: i64,
) -> AppResult<Vec<ReferralDashboardRow>> {
    Ok(sqlx::query_as(
        "SELECT r.id,
                r.state,
                c_ref.name AS referrer_name,
                c_new.name AS referred_name,
                r.referrer_points,
                r.referred_points,
                r.referrer_entry_id,
                r.referred_entry_id,
                r.created_at,
                r.closed_at
         FROM loyalty_referrals r
         LEFT JOIN loyalty_wallets w_ref
           ON w_ref.id = r.referrer_wallet_id AND w_ref.establishment_id = r.establishment_id
         LEFT JOIN customers c_ref
           ON c_ref.id = w_ref.customer_id AND c_ref.establishment_id = r.establishment_id
         LEFT JOIN loyalty_wallets w_new
           ON w_new.id = r.referred_wallet_id AND w_new.establishment_id = r.establishment_id
         LEFT JOIN customers c_new
           ON c_new.id = w_new.customer_id AND c_new.establishment_id = r.establishment_id
         WHERE r.establishment_id = ?
         ORDER BY r.created_at DESC, r.id DESC
         LIMIT ? OFFSET ?",
    )
    .bind(est_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(executor)
    .await?)
}

/// Returns only the customer's own role, state, points, and timestamps — never the other person.
pub async fn list_for_customer_export<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    wallet_id: &str,
) -> AppResult<Vec<CustomerReferralExportRow>> {
    Ok(sqlx::query_as(
        "SELECT CASE WHEN referrer_wallet_id = ?1 THEN 'referrer' ELSE 'referred' END AS role,
                state,
                CASE
                    WHEN referrer_wallet_id = ?1 THEN
                        CASE WHEN referrer_entry_id IS NOT NULL THEN referrer_points ELSE 0 END
                    ELSE
                        CASE WHEN referred_entry_id IS NOT NULL THEN referred_points ELSE 0 END
                END AS points,
                created_at,
                closed_at
         FROM loyalty_referrals
         WHERE establishment_id = ?2
           AND (referrer_wallet_id = ?1 OR referred_wallet_id = ?1)
         ORDER BY created_at ASC, id ASC",
    )
    .bind(wallet_id)
    .bind(est_id)
    .fetch_all(executor)
    .await?)
}
