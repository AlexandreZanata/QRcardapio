//! SQLite queries for loyalty tiers, growth settings, bonus snapshots, and birthdays.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{QueryBuilder, Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::domain::loyalty::growth::{
    BonusLabelInfo, DEFAULT_TIER_PERIOD_DAYS, PeriodLedgerSample, TierDefinition,
    compute_period_points_between,
};
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoyaltyGrowthSettings {
    pub establishment_id: String,
    pub tier_period_days: i64,
    pub birthday_bonus_points: i64,
    pub updated_at: String,
}

impl LoyaltyGrowthSettings {
    pub fn default_for(est_id: &str) -> Self {
        Self {
            establishment_id: est_id.to_owned(),
            tier_period_days: DEFAULT_TIER_PERIOD_DAYS,
            birthday_bonus_points: 0,
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct TierDbRow {
    id: String,
    name_pt: String,
    name_en: String,
    name_es: String,
    min_points: i64,
    multiplier_bps: i64,
}

impl From<TierDbRow> for TierDefinition {
    fn from(r: TierDbRow) -> Self {
        Self {
            id: r.id,
            name_pt: r.name_pt,
            name_en: r.name_en,
            name_es: r.name_es,
            min_points: r.min_points,
            multiplier_bps: r.multiplier_bps,
        }
    }
}

pub struct NewTier<'a> {
    pub establishment_id: &'a str,
    pub name_pt: &'a str,
    pub name_en: &'a str,
    pub name_es: &'a str,
    pub min_points: i64,
    pub multiplier_bps: i64,
    pub now_iso: &'a str,
}

pub struct NewBonusEntry<'a> {
    pub entry_id: &'a str,
    pub establishment_id: &'a str,
    pub wallet_id: &'a str,
    pub bonus_kind: &'a str,
    pub order_id: Option<&'a str>,
    pub base_points: i64,
    pub multiplier_bps: i64,
    pub tier_id: Option<&'a str>,
    pub tier_name_pt: &'a str,
    pub tier_name_en: &'a str,
    pub tier_name_es: &'a str,
    pub bonus_year: Option<i64>,
    pub created_at: &'a str,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OrderTierBonusRow {
    pub entry_id: String,
    pub wallet_id: String,
    pub credited_points: i64,
    pub rule_version: Option<i64>,
    pub base_points: i64,
    pub multiplier_bps: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoyaltyBirthdayRow {
    pub wallet_id: String,
    pub birth_day: i64,
    pub birth_month: i64,
    pub consent_recorded_at: String,
    pub updated_by_source: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BirthdayWithCustomerRow {
    pub wallet_id: String,
    pub customer_name: String,
    pub customer_phone: String,
    pub birth_day: i64,
    pub birth_month: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DueBirthdayCandidate {
    pub establishment_id: String,
    pub wallet_id: String,
    pub birth_day: i64,
    pub birth_month: i64,
    pub updated_at: String,
    pub bonus_points: i64,
    pub expiration_days: i64,
    pub timezone: String,
    pub rule_version: i64,
}

pub async fn get_settings_or_default<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<LoyaltyGrowthSettings> {
    let row: Option<LoyaltyGrowthSettings> = sqlx::query_as(
        "SELECT establishment_id, tier_period_days, birthday_bonus_points, updated_at
         FROM loyalty_growth_settings
         WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(executor)
    .await?;
    Ok(row.unwrap_or_else(|| LoyaltyGrowthSettings::default_for(est_id)))
}

pub async fn upsert_settings_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    tier_period_days: i64,
    birthday_bonus_points: i64,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_growth_settings (
            establishment_id, tier_period_days, birthday_bonus_points, updated_at
         ) VALUES (?, ?, ?, ?)
         ON CONFLICT (establishment_id) DO UPDATE SET
            tier_period_days = excluded.tier_period_days,
            birthday_bonus_points = excluded.birthday_bonus_points,
            updated_at = excluded.updated_at",
    )
    .bind(est_id)
    .bind(tier_period_days)
    .bind(birthday_bonus_points)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_tiers<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<Vec<TierDefinition>> {
    let rows: Vec<TierDbRow> = sqlx::query_as(
        "SELECT id, name_pt, name_en, name_es, min_points, multiplier_bps
         FROM loyalty_tiers
         WHERE establishment_id = ?
         ORDER BY min_points ASC, id ASC",
    )
    .bind(est_id)
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().map(TierDefinition::from).collect())
}

pub async fn count_tiers_in<'e>(executor: impl SqliteExecutor<'e>, est_id: &str) -> AppResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM loyalty_tiers WHERE establishment_id = ?")
            .bind(est_id)
            .fetch_one(executor)
            .await?,
    )
}

pub async fn insert_tier_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewTier<'_>,
) -> AppResult<String> {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO loyalty_tiers (
            id, establishment_id, name_pt, name_en, name_es, min_points, multiplier_bps,
            created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(input.establishment_id)
    .bind(input.name_pt)
    .bind(input.name_en)
    .bind(input.name_es)
    .bind(input.min_points)
    .bind(input.multiplier_bps)
    .bind(input.now_iso)
    .bind(input.now_iso)
    .execute(&mut **tx)
    .await
    .map_err(map_tier_err)?;
    Ok(id)
}

pub async fn update_tier_in(
    tx: &mut Transaction<'_, Sqlite>,
    tier_id: &str,
    input: NewTier<'_>,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE loyalty_tiers
         SET name_pt = ?, name_en = ?, name_es = ?, min_points = ?, multiplier_bps = ?,
             updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(input.name_pt)
    .bind(input.name_en)
    .bind(input.name_es)
    .bind(input.min_points)
    .bind(input.multiplier_bps)
    .bind(input.now_iso)
    .bind(tier_id)
    .bind(input.establishment_id)
    .execute(&mut **tx)
    .await
    .map_err(map_tier_err)?;
    Ok(res.rows_affected() == 1)
}

pub async fn delete_tier_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    tier_id: &str,
) -> AppResult<bool> {
    let res = sqlx::query("DELETE FROM loyalty_tiers WHERE establishment_id = ? AND id = ?")
        .bind(est_id)
        .bind(tier_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn insert_bonus_entry_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewBonusEntry<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_bonus_entries (
            entry_id, establishment_id, wallet_id, bonus_kind, order_id,
            base_points, multiplier_bps, tier_id, tier_name_pt, tier_name_en, tier_name_es,
            bonus_year, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.entry_id)
    .bind(input.establishment_id)
    .bind(input.wallet_id)
    .bind(input.bonus_kind)
    .bind(input.order_id)
    .bind(input.base_points)
    .bind(input.multiplier_bps)
    .bind(input.tier_id)
    .bind(input.tier_name_pt)
    .bind(input.tier_name_en)
    .bind(input.tier_name_es)
    .bind(input.bonus_year)
    .bind(input.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn find_tier_bonus_for_order<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    order_id: &str,
) -> AppResult<Option<OrderTierBonusRow>> {
    Ok(sqlx::query_as(
        "SELECT b.entry_id, b.wallet_id, e.points AS credited_points, e.rule_version,
                b.base_points, b.multiplier_bps
         FROM loyalty_bonus_entries b
         JOIN loyalty_ledger_entries e
           ON e.id = b.entry_id AND e.establishment_id = b.establishment_id
         WHERE b.establishment_id = ? AND b.order_id = ? AND b.bonus_kind = 'tier_bonus'
         LIMIT 1",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

#[derive(sqlx::FromRow)]
struct PeriodRow {
    kind: String,
    points: i64,
    occurred_at: String,
    reversed_occurred_at: Option<String>,
    reversed_kind: Option<String>,
    is_bonus: i64,
    reversed_is_bonus: i64,
}

pub async fn period_points_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    wallet_id: &str,
    as_of: DateTime<Utc>,
    period_days: i64,
) -> AppResult<i64> {
    period_points_between_in(
        executor,
        est_id,
        wallet_id,
        as_of - chrono::Duration::days(period_days),
        as_of,
    )
    .await
}

pub async fn period_points_between_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    wallet_id: &str,
    window_start: DateTime<Utc>,
    upper_bound: DateTime<Utc>,
) -> AppResult<i64> {
    let rows: Vec<PeriodRow> = sqlx::query_as(
        "SELECT e.kind, e.points, e.occurred_at,
                rev.occurred_at AS reversed_occurred_at,
                rev.kind AS reversed_kind,
                (EXISTS (
                    SELECT 1 FROM loyalty_bonus_entries b
                    WHERE b.establishment_id = e.establishment_id AND b.entry_id = e.id
                ) OR (e.kind = 'order_credit' AND e.reason = 'referral_bonus')) AS is_bonus,
                (EXISTS (
                    SELECT 1 FROM loyalty_bonus_entries br
                    WHERE br.establishment_id = e.establishment_id AND br.entry_id = e.reverses_entry_id
                ) OR (rev.kind = 'order_credit' AND rev.reason = 'referral_bonus')) AS reversed_is_bonus
         FROM loyalty_ledger_entries e
         LEFT JOIN loyalty_ledger_entries rev
           ON rev.establishment_id = e.establishment_id AND rev.id = e.reverses_entry_id
         WHERE e.establishment_id = ? AND e.wallet_id = ?
           AND e.kind IN ('manual_credit', 'order_credit', 'reversal')",
    )
    .bind(est_id)
    .bind(wallet_id)
    .fetch_all(executor)
    .await?;
    let samples: Vec<PeriodLedgerSample<'_>> = rows
        .iter()
        .map(|r| PeriodLedgerSample {
            kind: &r.kind,
            points: r.points,
            occurred_at: &r.occurred_at,
            reversed_occurred_at: r.reversed_occurred_at.as_deref(),
            reversed_kind: r.reversed_kind.as_deref(),
            is_bonus: r.is_bonus != 0,
            reversed_is_bonus: r.reversed_is_bonus != 0,
        })
        .collect();
    Ok(compute_period_points_between(
        &samples,
        window_start,
        upper_bound,
    ))
}

#[derive(sqlx::FromRow)]
struct BonusLabelDbRow {
    entry_id: String,
    bonus_kind: String,
    tier_name_pt: String,
    tier_name_en: String,
    tier_name_es: String,
    is_reversal: i64,
    is_expiration: i64,
}

/// Resolves localized bonus labels in one batched query for bonus entries, reversals and expirations.
pub async fn bonus_labels_for_entries<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    entry_ids: &[String],
) -> AppResult<HashMap<String, BonusLabelInfo>> {
    if entry_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT e.id AS entry_id,
                CASE
                    WHEN b.entry_id IS NOT NULL THEN b.bonus_kind
                    WHEN e.kind = 'order_credit' AND e.reason = 'referral_bonus' THEN 'referral_bonus'
                    WHEN br.entry_id IS NOT NULL THEN br.bonus_kind
                    WHEN rev.kind = 'order_credit' AND rev.reason = 'referral_bonus' THEN 'referral_bonus'
                    ELSE ''
                END AS bonus_kind,
                CASE
                    WHEN b.entry_id IS NOT NULL THEN b.tier_name_pt
                    WHEN br.entry_id IS NOT NULL THEN br.tier_name_pt
                    ELSE ''
                END AS tier_name_pt,
                CASE
                    WHEN b.entry_id IS NOT NULL THEN b.tier_name_en
                    WHEN br.entry_id IS NOT NULL THEN br.tier_name_en
                    ELSE ''
                END AS tier_name_en,
                CASE
                    WHEN b.entry_id IS NOT NULL THEN b.tier_name_es
                    WHEN br.entry_id IS NOT NULL THEN br.tier_name_es
                    ELSE ''
                END AS tier_name_es,
                CASE WHEN e.kind = 'reversal' AND b.entry_id IS NULL AND (br.entry_id IS NOT NULL OR (rev.kind = 'order_credit' AND rev.reason = 'referral_bonus')) THEN 1 ELSE 0 END AS is_reversal,
                CASE WHEN e.kind = 'expiration' AND b.entry_id IS NULL AND (br.entry_id IS NOT NULL OR (rev.kind = 'order_credit' AND rev.reason = 'referral_bonus')) THEN 1 ELSE 0 END AS is_expiration
         FROM loyalty_ledger_entries e
         LEFT JOIN loyalty_bonus_entries b
           ON b.establishment_id = e.establishment_id AND b.entry_id = e.id
         LEFT JOIN loyalty_bonus_entries br
           ON br.establishment_id = e.establishment_id AND br.entry_id = e.reverses_entry_id
         LEFT JOIN loyalty_ledger_entries rev
           ON rev.establishment_id = e.establishment_id AND rev.id = e.reverses_entry_id
         WHERE e.establishment_id = ",
    );
    qb.push_bind(est_id);
    qb.push(" AND (b.entry_id IS NOT NULL OR (e.kind = 'order_credit' AND e.reason = 'referral_bonus') OR (e.kind IN ('reversal', 'expiration') AND (br.entry_id IS NOT NULL OR (rev.kind = 'order_credit' AND rev.reason = 'referral_bonus')))) AND e.id IN (");
    let mut sep = qb.separated(", ");
    for id in entry_ids {
        sep.push_bind(id);
    }
    sep.push_unseparated(")");
    let rows: Vec<BonusLabelDbRow> = qb.build_query_as().fetch_all(executor).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.entry_id,
                BonusLabelInfo {
                    bonus_kind: r.bonus_kind,
                    tier_name_pt: r.tier_name_pt,
                    tier_name_en: r.tier_name_en,
                    tier_name_es: r.tier_name_es,
                    is_reversal: r.is_reversal != 0,
                    is_expiration: r.is_expiration != 0,
                },
            )
        })
        .collect())
}

pub async fn get_birthday<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    wallet_id: &str,
) -> AppResult<Option<LoyaltyBirthdayRow>> {
    Ok(sqlx::query_as(
        "SELECT wallet_id, birth_day, birth_month, consent_recorded_at, updated_by_source, updated_at
         FROM loyalty_birthdays
         WHERE establishment_id = ? AND wallet_id = ?",
    )
    .bind(est_id)
    .bind(wallet_id)
    .fetch_optional(executor)
    .await?)
}

#[allow(clippy::too_many_arguments)]
pub async fn upsert_birthday_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    wallet_id: &str,
    day: i64,
    month: i64,
    source: &str,
    actor_account_id: Option<&str>,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_birthdays (
            wallet_id, establishment_id, birth_day, birth_month,
            consent_recorded_at, updated_by_source, updated_by_account_id, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (wallet_id) DO UPDATE SET
            birth_day = excluded.birth_day,
            birth_month = excluded.birth_month,
            consent_recorded_at = excluded.consent_recorded_at,
            updated_by_source = excluded.updated_by_source,
            updated_by_account_id = excluded.updated_by_account_id,
            updated_at = CASE
                WHEN loyalty_birthdays.birth_day = excluded.birth_day
                 AND loyalty_birthdays.birth_month = excluded.birth_month
                THEN loyalty_birthdays.updated_at
                ELSE excluded.updated_at
            END
         WHERE loyalty_birthdays.establishment_id = excluded.establishment_id",
    )
    .bind(wallet_id)
    .bind(est_id)
    .bind(day)
    .bind(month)
    .bind(now_iso)
    .bind(source)
    .bind(actor_account_id)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn delete_birthday_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    wallet_id: &str,
) -> AppResult<bool> {
    let res =
        sqlx::query("DELETE FROM loyalty_birthdays WHERE establishment_id = ? AND wallet_id = ?")
            .bind(est_id)
            .bind(wallet_id)
            .execute(&mut **tx)
            .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn list_birthdays_with_customer<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<Vec<BirthdayWithCustomerRow>> {
    Ok(sqlx::query_as(
        "SELECT b.wallet_id,
                COALESCE(c.name, '') AS customer_name,
                COALESCE(c.phone_e164, '') AS customer_phone,
                b.birth_day, b.birth_month
         FROM loyalty_birthdays b
         JOIN loyalty_wallets w
           ON w.id = b.wallet_id AND w.establishment_id = b.establishment_id
         LEFT JOIN customers c
           ON c.id = w.customer_id AND c.establishment_id = w.establishment_id
         WHERE b.establishment_id = ? AND w.closed_at IS NULL
         ORDER BY b.birth_month ASC, b.birth_day ASC, b.wallet_id ASC",
    )
    .bind(est_id)
    .fetch_all(executor)
    .await?)
}

pub async fn list_due_birthday_candidates<'e>(
    executor: impl SqliteExecutor<'e>,
    after: Option<(&str, &str)>,
    limit: i64,
) -> AppResult<Vec<DueBirthdayCandidate>> {
    let (after_est, after_wal) = match after {
        Some((e, w)) => (Some(e), Some(w)),
        None => (None, None),
    };
    Ok(sqlx::query_as(
        "SELECT b.establishment_id, b.wallet_id, b.birth_day, b.birth_month, b.updated_at,
                g.birthday_bonus_points AS bonus_points,
                p.expiration_days, COALESCE(cs.time_zone, p.timezone) AS timezone, p.rule_version
         FROM loyalty_birthdays b
         JOIN loyalty_wallets w
           ON w.id = b.wallet_id AND w.establishment_id = b.establishment_id
         JOIN loyalty_programs p
           ON p.establishment_id = b.establishment_id
         JOIN loyalty_growth_settings g
           ON g.establishment_id = b.establishment_id
         LEFT JOIN commercial_settings cs
           ON cs.establishment_id = b.establishment_id
         WHERE w.closed_at IS NULL
           AND p.status = 'active'
           AND g.birthday_bonus_points > 0
           AND (? IS NULL OR b.establishment_id > ? OR (b.establishment_id = ? AND b.wallet_id > ?))
         ORDER BY b.establishment_id ASC, b.wallet_id ASC
         LIMIT ?",
    )
    .bind(after_est)
    .bind(after_est)
    .bind(after_est)
    .bind(after_wal)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn get_birthday_candidate_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    wallet_id: &str,
) -> AppResult<Option<DueBirthdayCandidate>> {
    Ok(sqlx::query_as(
        "SELECT b.establishment_id, b.wallet_id, b.birth_day, b.birth_month, b.updated_at,
                g.birthday_bonus_points AS bonus_points,
                p.expiration_days, COALESCE(cs.time_zone, p.timezone) AS timezone, p.rule_version
         FROM loyalty_birthdays b
         JOIN loyalty_wallets w
           ON w.id = b.wallet_id AND w.establishment_id = b.establishment_id
         JOIN loyalty_programs p
           ON p.establishment_id = b.establishment_id
         JOIN loyalty_growth_settings g
           ON g.establishment_id = b.establishment_id
         LEFT JOIN commercial_settings cs
           ON cs.establishment_id = b.establishment_id
         WHERE b.establishment_id = ?
           AND b.wallet_id = ?
           AND w.closed_at IS NULL
           AND p.status = 'active'
           AND g.birthday_bonus_points > 0",
    )
    .bind(est_id)
    .bind(wallet_id)
    .fetch_optional(executor)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportLedgerWithBonusRow {
    pub wallet_id: String,
    pub customer_id: String,
    pub balance_points: i64,
    pub kind: String,
    pub points: i64,
    pub reason: String,
    pub occurred_at: String,
    pub bonus_kind: Option<String>,
    pub tier_name_pt: Option<String>,
    pub tier_name_en: Option<String>,
    pub tier_name_es: Option<String>,
    pub is_reversal: i64,
    pub is_expiration: i64,
}

pub async fn export_rows_with_bonus<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<ExportLedgerWithBonusRow>> {
    Ok(sqlx::query_as(
        "SELECT w.id AS wallet_id, w.customer_id, w.balance_points,
                e.kind, e.points, e.reason, e.occurred_at,
                CASE
                    WHEN b.entry_id IS NOT NULL THEN b.bonus_kind
                    WHEN e.kind = 'order_credit' AND e.reason = 'referral_bonus' THEN 'referral_bonus'
                    WHEN e.kind IN ('reversal', 'expiration') AND br.entry_id IS NOT NULL THEN br.bonus_kind
                    WHEN e.kind IN ('reversal', 'expiration') AND rev.kind = 'order_credit' AND rev.reason = 'referral_bonus' THEN 'referral_bonus'
                    ELSE NULL
                END AS bonus_kind,
                CASE
                    WHEN b.entry_id IS NOT NULL THEN b.tier_name_pt
                    WHEN br.entry_id IS NOT NULL AND e.kind IN ('reversal', 'expiration') THEN br.tier_name_pt
                    ELSE NULL
                END AS tier_name_pt,
                CASE
                    WHEN b.entry_id IS NOT NULL THEN b.tier_name_en
                    WHEN br.entry_id IS NOT NULL AND e.kind IN ('reversal', 'expiration') THEN br.tier_name_en
                    ELSE NULL
                END AS tier_name_en,
                CASE
                    WHEN b.entry_id IS NOT NULL THEN b.tier_name_es
                    WHEN br.entry_id IS NOT NULL AND e.kind IN ('reversal', 'expiration') THEN br.tier_name_es
                    ELSE NULL
                END AS tier_name_es,
                CASE WHEN e.kind = 'reversal' AND b.entry_id IS NULL AND (br.entry_id IS NOT NULL OR (rev.kind = 'order_credit' AND rev.reason = 'referral_bonus')) THEN 1 ELSE 0 END AS is_reversal,
                CASE WHEN e.kind = 'expiration' AND b.entry_id IS NULL AND (br.entry_id IS NOT NULL OR (rev.kind = 'order_credit' AND rev.reason = 'referral_bonus')) THEN 1 ELSE 0 END AS is_expiration
         FROM loyalty_wallets w
         JOIN loyalty_ledger_entries e
           ON e.establishment_id = w.establishment_id AND e.wallet_id = w.id
         LEFT JOIN loyalty_bonus_entries b
           ON b.establishment_id = e.establishment_id AND b.entry_id = e.id
         LEFT JOIN loyalty_bonus_entries br
           ON br.establishment_id = e.establishment_id AND br.entry_id = e.reverses_entry_id
         LEFT JOIN loyalty_ledger_entries rev
           ON rev.establishment_id = e.establishment_id AND rev.id = e.reverses_entry_id
         WHERE w.establishment_id = ?
         ORDER BY w.id, e.seq ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

fn map_tier_err(err: sqlx::Error) -> AppError {
    if crate::application::auth::is_unique_violation(&AppError::from(err)) {
        return AppError::Conflict("loyalty.error.tier_duplicate_points");
    }
    AppError::Internal("loyalty tier write failed".into())
}
