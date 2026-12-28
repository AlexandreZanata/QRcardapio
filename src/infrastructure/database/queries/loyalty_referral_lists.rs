//! SQLite queries that show invitations: staff list, customer card and customer data file.

use sqlx::SqliteExecutor;

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReferralDashboardRow {
    pub id: String,
    pub state: String,
    pub referrer_name: Option<String>,
    pub referred_name: Option<String>,
    /// Points that each person has from this invitation: 0 when none was granted or it was reversed.
    pub referrer_points: i64,
    pub referred_points: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct ReferralTotals {
    pub pending: i64,
    pub rewarded: i64,
    pub closed: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CustomerReferralExportRow {
    pub role: String,
    pub state: String,
    pub points: i64,
    pub created_at: String,
    pub closed_at: Option<String>,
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

/// How many invitations wait, were rewarded and closed in any other way.
pub async fn totals<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<ReferralTotals> {
    Ok(sqlx::query_as(
        "SELECT COUNT(*) FILTER (WHERE state = 'pending') AS pending,
                COUNT(*) FILTER (WHERE state = 'rewarded') AS rewarded,
                COUNT(*) FILTER (WHERE state NOT IN ('pending', 'rewarded')) AS closed
         FROM loyalty_referrals
         WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_one(executor)
    .await?)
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
                CASE WHEN r.state <> 'reversed' AND r.referrer_entry_id IS NOT NULL
                     THEN r.referrer_points ELSE 0 END AS referrer_points,
                CASE WHEN r.state <> 'reversed' AND r.referred_entry_id IS NOT NULL
                     THEN r.referred_points ELSE 0 END AS referred_points,
                r.created_at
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
                    WHEN state = 'reversed' THEN 0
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
