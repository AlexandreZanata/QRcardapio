use chrono::NaiveDate;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::domain::affiliate::{AttributionSource, ReferralStatus, is_paying_referral};
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

/// SQL predicate, over `affiliate_referrals r`, true while the referred establishment has paid
/// coverage today (same period rule as `billing::paid_coverage`). Binds: environment, today, today.
macro_rules! referral_covered {
    () => {
        "EXISTS (
            SELECT 1 FROM billing_coverage bc
            WHERE bc.environment = ? AND bc.establishment_id = r.referred_establishment_id
              AND bc.due_date <= ? AND bc.paid_through > ?
        )"
    };
}
pub(super) use referral_covered;

#[derive(Debug, Clone)]
pub struct ReferralViewRow {
    pub id: String,
    pub referred_account_id: String,
    pub referred_email: String,
    pub establishment_name: Option<String>,
    pub establishment_slug: Option<String>,
    pub status: ReferralStatus,
    pub disqualified_reason: Option<String>,
    pub attributed_at: String,
    pub first_paid_at: Option<String>,
    /// The establishment has paid coverage today in the requested environment.
    pub covered_today: bool,
    pub source: AttributionSource,
    /// Administrator who attached the account (`source = admin`), if still present.
    pub attributed_by_email: Option<String>,
}

impl ReferralViewRow {
    pub const fn is_paying(&self) -> bool {
        is_paying_referral(self.status, self.covered_today)
    }
}

#[derive(Debug, Clone, Default)]
pub struct AffiliateProgramStats {
    pub total_affiliates: i64,
    pub active_affiliates: i64,
    pub total_referrals: i64,
    pub active_referrals: i64,
    pub pending_centavos: i64,
    pub available_centavos: i64,
    pub paid_centavos: i64,
}

/// Inserts the immutable referral and its attribution audit row atomically. Returns `false`
/// (and writes nothing) when the account already has a referral.
pub async fn insert_referral(
    pool: &SqlitePool,
    id: &str,
    affiliate_id: &str,
    referred_account_id: &str,
    source: AttributionSource,
    now: &str,
) -> AppResult<bool> {
    let mut tx = pool.begin().await?;
    let inserted = insert_referral_in(
        &mut tx,
        NewReferral {
            id,
            affiliate_id,
            referred_account_id,
            referred_establishment_id: None,
            source,
            attributed_by_account_id: None,
            now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(inserted)
}

pub struct NewReferral<'a> {
    pub id: &'a str,
    pub affiliate_id: &'a str,
    pub referred_account_id: &'a str,
    pub referred_establishment_id: Option<&'a str>,
    pub source: AttributionSource,
    pub attributed_by_account_id: Option<&'a str>,
    pub now: &'a str,
}

pub(super) async fn insert_referral_in(
    tx: &mut Transaction<'_, Sqlite>,
    referral: NewReferral<'_>,
) -> AppResult<bool> {
    let res = sqlx::query(
        "INSERT INTO affiliate_referrals (
            id, affiliate_id, referred_account_id, referred_establishment_id, status,
            attributed_at, updated_at
         ) VALUES (?, ?, ?, ?, 'signed_up', ?, ?)
         ON CONFLICT(referred_account_id) DO NOTHING",
    )
    .bind(referral.id)
    .bind(referral.affiliate_id)
    .bind(referral.referred_account_id)
    .bind(referral.referred_establishment_id)
    .bind(referral.now)
    .bind(referral.now)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO affiliate_referral_attributions (
            referral_id, source, attributed_by_account_id, created_at
         ) VALUES (?, ?, ?, ?)",
    )
    .bind(referral.id)
    .bind(referral.source.as_str())
    .bind(referral.attributed_by_account_id)
    .bind(referral.now)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

pub async fn bind_referral_establishment(
    pool: &SqlitePool,
    referred_account_id: &str,
    establishment_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE affiliate_referrals
         SET referred_establishment_id = ?, updated_at = ?
         WHERE referred_account_id = ? AND referred_establishment_id IS NULL",
    )
    .bind(establishment_id)
    .bind(now)
    .bind(referred_account_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn disqualify_referral(
    pool: &SqlitePool,
    affiliate_id: &str,
    referral_id: &str,
    reason: &str,
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let res = sqlx::query(
        "UPDATE affiliate_referrals
         SET status = 'disqualified', disqualified_reason = ?, updated_at = ?
         WHERE id = ? AND affiliate_id = ? AND status <> 'disqualified'",
    )
    .bind(reason)
    .bind(now)
    .bind(referral_id)
    .bind(affiliate_id)
    .execute(&mut *tx)
    .await?;
    if res.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query(
        "UPDATE affiliate_commissions
         SET status = 'voided', updated_at = ?
         WHERE referral_id = ? AND affiliate_id = ?
           AND entry_kind = 'commission'
           AND status IN ('pending', 'available') AND payout_id IS NULL",
    )
    .bind(now)
    .bind(referral_id)
    .bind(affiliate_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn list_referrals_for_affiliate(
    pool: &SqlitePool,
    affiliate_id: &str,
    env: &str,
    today: NaiveDate,
    limit: i64,
) -> AppResult<Vec<ReferralViewRow>> {
    let rows = sqlx::query(concat!(
        "SELECT r.id, r.referred_account_id, acc.email AS referred_email,
                e.name AS establishment_name, e.slug AS establishment_slug,
                r.status, r.disqualified_reason, r.attributed_at, r.first_paid_at,
                COALESCE(src.source, 'link') AS source, admin_acc.email AS attributed_by_email, ",
        referral_covered!(),
        " AS covered_today
         FROM affiliate_referrals r
         INNER JOIN accounts acc ON acc.id = r.referred_account_id
         LEFT JOIN establishments e ON e.id = r.referred_establishment_id
         LEFT JOIN affiliate_referral_attributions src ON src.referral_id = r.id
         LEFT JOIN accounts admin_acc ON admin_acc.id = src.attributed_by_account_id
         WHERE r.affiliate_id = ?
         ORDER BY r.attributed_at DESC
         LIMIT ?"
    ))
    .bind(env)
    .bind(today)
    .bind(today)
    .bind(affiliate_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| {
            let status_str: String = r.get("status");
            let source_str: String = r.get("source");
            ReferralViewRow {
                id: r.get("id"),
                referred_account_id: r.get("referred_account_id"),
                referred_email: r.get("referred_email"),
                establishment_name: r.get("establishment_name"),
                establishment_slug: r.get("establishment_slug"),
                status: ReferralStatus::parse(&status_str),
                disqualified_reason: r.get("disqualified_reason"),
                attributed_at: r.get("attributed_at"),
                first_paid_at: r.get("first_paid_at"),
                covered_today: r.get("covered_today"),
                source: AttributionSource::parse(&source_str),
                attributed_by_email: r.get("attributed_by_email"),
            }
        })
        .collect())
}

pub async fn program_overview_stats(
    pool: &SqlitePool,
    env: &str,
    today: NaiveDate,
) -> AppResult<AffiliateProgramStats> {
    let today_str = today.to_string();
    let aff = sqlx::query(
        "SELECT COUNT(*) AS total,
                COALESCE(SUM(CASE WHEN status = 'active' THEN 1 ELSE 0 END), 0) AS active
         FROM affiliates",
    )
    .fetch_one(pool)
    .await?;
    // Paying = not disqualified and covered today: a refunded or lapsed subscription stops
    // counting even though `status` keeps the history (`active` once a commission accrued).
    let refs = sqlx::query(concat!(
        "SELECT COUNT(*) AS total,
                COALESCE(SUM(CASE WHEN r.status <> 'disqualified' AND ",
        referral_covered!(),
        " THEN 1 ELSE 0 END), 0) AS active
         FROM affiliate_referrals r"
    ))
    .bind(env)
    .bind(today)
    .bind(today)
    .fetch_one(pool)
    .await?;
    let led = sqlx::query(
        "SELECT COALESCE(SUM(CASE WHEN status = 'pending' AND available_on > ? THEN commission_centavos ELSE 0 END), 0) AS pending,
                COALESCE(SUM(CASE WHEN payout_id IS NULL AND (status = 'available' OR (status = 'pending' AND available_on <= ?)) THEN commission_centavos ELSE 0 END), 0) AS available,
                COALESCE(SUM(CASE WHEN status = 'paid' THEN commission_centavos ELSE 0 END), 0) AS paid
         FROM affiliate_commissions
         WHERE environment = ?",
    )
    .bind(&today_str)
    .bind(&today_str)
    .bind(env)
    .fetch_one(pool)
    .await?;

    Ok(AffiliateProgramStats {
        total_affiliates: aff.get("total"),
        active_affiliates: aff.get("active"),
        total_referrals: refs.get("total"),
        active_referrals: refs.get("active"),
        pending_centavos: led.get("pending"),
        available_centavos: led.get("available"),
        paid_centavos: led.get("paid"),
    })
}
