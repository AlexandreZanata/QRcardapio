//! Persistence for modular subscription changes and exact payment→contract bindings.

use chrono::NaiveDate;
use serde_json::json;
use sqlx::{Sqlite, SqlitePool, Transaction};

use super::{commercial_contracts, domain_events};
use crate::domain::commercial::SubscriptionChangeQuote;
use crate::domain::events::{EventType, NewEvent};
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ContractChangeRow {
    pub id: String,
    pub environment: String,
    pub establishment_id: String,
    pub subscription_id: String,
    pub from_contract_id: String,
    pub to_contract_id: String,
    pub change_kind: String,
    pub effective_mode: String,
    pub effective_on: NaiveDate,
    pub old_total_centavos: i64,
    pub new_total_centavos: i64,
    pub prorated_delta_centavos: i64,
    pub status: String,
    pub provider: String,
    pub provider_ref: Option<String>,
    pub requested_by_account_id: String,
    pub created_at: String,
    pub applied_at: Option<String>,
    pub cancelled_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ActiveContractRow {
    pub contract_id: String,
    pub cycle_code: String,
    pub cycle_months: i64,
    pub total_centavos: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ActiveContractOfferRow {
    pub offer_kind: String,
    pub offer_code: String,
    pub offer_version: i64,
    pub price_centavos: i64,
}

/// Returns the contract currently governing future renewals for `establishment_id`
/// (the latest applied change's `to_contract_id`, or the initial checkout's contract).
pub async fn current_contract_for_subscription(
    pool: &SqlitePool,
    env: &str,
    establishment_id: &str,
    subscription_id: &str,
) -> AppResult<Option<ActiveContractRow>> {
    let applied: Option<ActiveContractRow> = sqlx::query_as(
        "SELECT k.id AS contract_id, k.cycle_code, k.cycle_months, k.total_centavos
         FROM commercial_contract_changes ch
         JOIN commercial_contracts k ON k.id = ch.to_contract_id
         WHERE ch.environment = ? AND ch.establishment_id = ? AND ch.subscription_id = ?
           AND ch.status = 'applied'
         ORDER BY ch.applied_at DESC, ch.created_at DESC LIMIT 1",
    )
    .bind(env)
    .bind(establishment_id)
    .bind(subscription_id)
    .fetch_optional(pool)
    .await?;
    if applied.is_some() {
        return Ok(applied);
    }
    Ok(sqlx::query_as(
        "SELECT k.id AS contract_id, k.cycle_code, k.cycle_months, k.total_centavos
         FROM commercial_contracts k
         JOIN billing_checkouts c ON c.reference = k.billing_reference
           AND c.environment = k.environment AND c.establishment_id = k.establishment_id
         WHERE k.environment = ? AND k.establishment_id = ? AND c.subscription_id = ?
         ORDER BY k.created_at DESC LIMIT 1",
    )
    .bind(env)
    .bind(establishment_id)
    .bind(subscription_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn offers_for_contract(
    pool: &SqlitePool,
    contract_id: &str,
) -> AppResult<Vec<ActiveContractOfferRow>> {
    Ok(sqlx::query_as(
        "SELECT offer_kind, offer_code, offer_version, price_centavos
         FROM commercial_contract_items WHERE contract_id = ? ORDER BY line_no ASC",
    )
    .bind(contract_id)
    .fetch_all(pool)
    .await?)
}

pub async fn pending_change(
    pool: &SqlitePool,
    env: &str,
    establishment_id: &str,
) -> AppResult<Option<ContractChangeRow>> {
    Ok(sqlx::query_as(
        "SELECT * FROM commercial_contract_changes
         WHERE environment = ? AND establishment_id = ?
           AND status IN ('scheduled', 'pending_payment')
         LIMIT 1",
    )
    .bind(env)
    .bind(establishment_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn find_change(
    pool: &SqlitePool,
    env: &str,
    establishment_id: &str,
    change_id: &str,
) -> AppResult<Option<ContractChangeRow>> {
    Ok(sqlx::query_as(
        "SELECT * FROM commercial_contract_changes
         WHERE environment = ? AND establishment_id = ? AND id = ?",
    )
    .bind(env)
    .bind(establishment_id)
    .bind(change_id)
    .fetch_optional(pool)
    .await?)
}

pub struct NewContractChange<'a> {
    pub id: &'a str,
    pub env: &'a str,
    pub establishment_id: &'a str,
    pub subscription_id: &'a str,
    pub from_contract_id: &'a str,
    pub to_contract_id: &'a str,
    pub provider: &'a str,
    pub provider_ref: Option<&'a str>,
    pub requested_by_account_id: &'a str,
    pub status: &'a str,
    pub quote: &'a SubscriptionChangeQuote,
}

/// Inserts an immutable replacement contract snapshot, records supersession lineage,
/// stores the change record, and appends `SubscriptionChanged` to the outbox atomically.
pub async fn record_change(pool: &SqlitePool, change: &NewContractChange<'_>) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let active_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM commercial_contract_changes
         WHERE environment = ? AND establishment_id = ?
           AND status IN ('scheduled', 'pending_payment'))",
    )
    .bind(change.env)
    .bind(change.establishment_id)
    .fetch_one(&mut *tx)
    .await?;
    if active_exists {
        tx.rollback().await?;
        return Ok(false);
    }

    commercial_contracts::insert_detached_contract(
        &mut tx,
        change.to_contract_id,
        change.env,
        change.establishment_id,
        &change.quote.new_quote,
    )
    .await?;
    sqlx::query(
        "INSERT INTO commercial_contract_supersessions (contract_id, supersedes_contract_id, created_at)
         VALUES (?, ?, datetime('now'))",
    )
    .bind(change.to_contract_id)
    .bind(change.from_contract_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO commercial_contract_changes (
            id, environment, establishment_id, subscription_id, from_contract_id, to_contract_id,
            change_kind, effective_mode, effective_on, old_total_centavos, new_total_centavos,
            prorated_delta_centavos, status, provider, provider_ref, requested_by_account_id,
            created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, datetime('now'))",
    )
    .bind(change.id)
    .bind(change.env)
    .bind(change.establishment_id)
    .bind(change.subscription_id)
    .bind(change.from_contract_id)
    .bind(change.to_contract_id)
    .bind(change.quote.kind.as_str())
    .bind(change.quote.mode.as_str())
    .bind(change.quote.effective_on)
    .bind(change.quote.old_total_centavos)
    .bind(change.quote.new_total_centavos)
    .bind(change.quote.prorated_delta_centavos)
    .bind(change.status)
    .bind(change.provider)
    .bind(change.provider_ref)
    .bind(change.requested_by_account_id)
    .execute(&mut *tx)
    .await?;

    let event = NewEvent::new(
        EventType::SubscriptionChanged,
        change.establishment_id,
        change.to_contract_id,
        json!({
            "contract_id": change.to_contract_id,
            "supersedes_contract_id": change.from_contract_id,
            "effective_on": change.quote.effective_on.to_string(),
            "total_centavos": change.quote.new_total_centavos,
            "cycle": change.quote.new_quote.cycle.key(),
        }),
    )
    .deduplicated(format!("SubscriptionChanged:{}", change.to_contract_id));
    domain_events::append(&mut tx, &event).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn cancel_change(
    pool: &SqlitePool,
    env: &str,
    establishment_id: &str,
    change_id: &str,
) -> AppResult<bool> {
    let result = sqlx::query(
        "UPDATE commercial_contract_changes
         SET status = 'cancelled', cancelled_at = datetime('now')
         WHERE environment = ? AND establishment_id = ? AND id = ?
           AND status = 'scheduled'",
    )
    .bind(env)
    .bind(establishment_id)
    .bind(change_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Binds a confirmed gateway payment to an immediate proration change or renewal snapshot
/// inside the same transaction as `billing_payments`.
pub async fn bind_payment_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    env: &str,
    subscription_id: &str,
    payment_id: &str,
    due_date: NaiveDate,
    confirmed_centavos: i64,
) -> AppResult<()> {
    // 1. Immediate upgrade proration invoice matched by provider_ref (invoice id) and exact delta.
    let pending: Option<(String, String, String, NaiveDate, i64, i64)> = sqlx::query_as(
        "SELECT ch.id, ch.establishment_id, ch.to_contract_id, ch.effective_on,
                ch.prorated_delta_centavos, k.cycle_months
         FROM commercial_contract_changes ch
         JOIN commercial_contracts k ON k.id = ch.to_contract_id
         WHERE ch.environment = ? AND ch.subscription_id = ?
           AND ch.status = 'pending_payment' AND ch.effective_mode = 'immediate'
           AND ch.provider_ref = ? AND ch.prorated_delta_centavos = ?",
    )
    .bind(env)
    .bind(subscription_id)
    .bind(payment_id)
    .bind(confirmed_centavos)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((change_id, est_id, to_contract_id, effective_on, delta, plan_months)) = pending {
        let ends_on: Option<NaiveDate> = sqlx::query_scalar(
            "SELECT MAX(paid_through) FROM billing_coverage
             WHERE environment = ? AND establishment_id = ? AND paid_through > ?",
        )
        .bind(env)
        .bind(&est_id)
        .bind(effective_on)
        .fetch_one(&mut **tx)
        .await?;
        let ends_on = ends_on.unwrap_or_else(|| add_months_floor(effective_on, plan_months));
        sqlx::query(
            "UPDATE commercial_contract_changes
             SET status = 'applied', applied_at = datetime('now')
             WHERE id = ? AND status = 'pending_payment'",
        )
        .bind(&change_id)
        .execute(&mut **tx)
        .await?;
        insert_binding(
            tx,
            env,
            payment_id,
            &est_id,
            subscription_id,
            &to_contract_id,
            Some(&change_id),
            delta,
            plan_months,
            effective_on,
            ends_on,
            true,
        )
        .await?;
        return Ok(());
    }

    // 2. Scheduled next-renewal change whose exact total matches the settled invoice.
    let scheduled: Option<(String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT ch.id, ch.establishment_id, ch.to_contract_id, ch.new_total_centavos, k.cycle_months
         FROM commercial_contract_changes ch
         JOIN commercial_contracts k ON k.id = ch.to_contract_id
         WHERE ch.environment = ? AND ch.subscription_id = ?
           AND ch.status = 'scheduled' AND ch.new_total_centavos = ?",
    )
    .bind(env)
    .bind(subscription_id)
    .bind(confirmed_centavos)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((change_id, est_id, to_contract_id, new_total, plan_months)) = scheduled {
        sqlx::query(
            "UPDATE commercial_contract_changes
             SET status = 'applied', applied_at = datetime('now')
             WHERE id = ? AND status = 'scheduled'",
        )
        .bind(&change_id)
        .execute(&mut **tx)
        .await?;
        let ends_on = add_months_floor(due_date, plan_months);
        insert_binding(
            tx,
            env,
            payment_id,
            &est_id,
            subscription_id,
            &to_contract_id,
            Some(&change_id),
            new_total,
            plan_months,
            due_date,
            ends_on,
            false,
        )
        .await?;
        return Ok(());
    }

    // 3. Subsequent renewals under the latest applied change contract.
    let latest: Option<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT ch.establishment_id, ch.to_contract_id, k.total_centavos, k.cycle_months
         FROM commercial_contract_changes ch
         JOIN commercial_contracts k ON k.id = ch.to_contract_id
         WHERE ch.environment = ? AND ch.subscription_id = ?
           AND ch.status = 'applied'
         ORDER BY ch.applied_at DESC, ch.created_at DESC LIMIT 1",
    )
    .bind(env)
    .bind(subscription_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((est_id, to_contract_id, total, plan_months)) = latest
        && total == confirmed_centavos
    {
        let ends_on = add_months_floor(due_date, plan_months);
        insert_binding(
            tx,
            env,
            payment_id,
            &est_id,
            subscription_id,
            &to_contract_id,
            None,
            total,
            plan_months,
            due_date,
            ends_on,
            false,
        )
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_binding(
    tx: &mut Transaction<'_, Sqlite>,
    env: &str,
    payment_id: &str,
    establishment_id: &str,
    subscription_id: &str,
    contract_id: &str,
    change_id: Option<&str>,
    expected_centavos: i64,
    plan_months: i64,
    starts_on: NaiveDate,
    ends_on: NaiveDate,
    is_proration: bool,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO billing_payment_contracts (
            environment, payment_id, establishment_id, subscription_id, contract_id, change_id,
            expected_centavos, plan_months, starts_on, ends_on, is_proration, recorded_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, datetime('now'))
         ON CONFLICT (environment, payment_id) DO NOTHING",
    )
    .bind(env)
    .bind(payment_id)
    .bind(establishment_id)
    .bind(subscription_id)
    .bind(contract_id)
    .bind(change_id)
    .bind(expected_centavos)
    .bind(plan_months)
    .bind(starts_on)
    .bind(ends_on)
    .bind(i64::from(is_proration))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Adds `months` using the same end-of-month floor convention as SQLite `date(..., '+N months', 'floor')`.
pub(crate) fn add_months_floor(date: NaiveDate, months: i64) -> NaiveDate {
    use chrono::Datelike;
    let total = i64::from(date.year()) * 12 + i64::from(date.month() - 1) + months;
    let year = i32::try_from(total.div_euclid(12)).expect("year fits");
    let month = u32::try_from(total.rem_euclid(12) + 1).expect("month fits");
    let last_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => unreachable!(),
    };
    NaiveDate::from_ymd_opt(year, month, date.day().min(last_day)).expect("valid floored date")
}

/// Effective paid coverage considering renewals settled at a new consolidated price.
pub async fn effective_paid_coverage(
    pool: &SqlitePool,
    env: &str,
    establishment_id: &str,
    today: NaiveDate,
) -> AppResult<Option<(NaiveDate, i64, i64)>> {
    let row: Option<(NaiveDate, i64, i64)> = sqlx::query_as(
        "SELECT ends_on, plan_months, expected_centavos FROM (
            SELECT paid_through AS ends_on, plan_months, price_centavos AS expected_centavos
            FROM billing_coverage
            WHERE environment = ? AND establishment_id = ? AND due_date <= ? AND paid_through > ?
            UNION ALL
            SELECT pc.ends_on, pc.plan_months, pc.expected_centavos
            FROM billing_payment_contracts pc
            CROSS JOIN billing_payments p INDEXED BY idx_billing_payments_subscription
            WHERE pc.environment = ? AND pc.establishment_id = ? AND pc.is_proration = 0
              AND pc.starts_on <= ? AND pc.ends_on > ?
              AND p.environment = pc.environment AND p.subscription_id = pc.subscription_id
              AND p.payment_id = pc.payment_id
              AND p.confirmed_centavos IS NOT NULL
              AND p.confirmed_centavos = pc.expected_centavos
         ) ORDER BY ends_on DESC LIMIT 1",
    )
    .bind(env)
    .bind(establishment_id)
    .bind(today)
    .bind(today)
    .bind(env)
    .bind(establishment_id)
    .bind(today)
    .bind(today)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}
