//! Use cases for QR Loyalty tiers, birthday bonuses, statement labels, and the hourly birthday sweep.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use crate::application::loyalty::consumers::has_credit_entitlement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::events::{EventType, NewEvent};
use crate::domain::loyalty::growth::{
    BIRTHDAY_CHANGE_COOLDOWN_DAYS, MAX_LOYALTY_TIERS, TierStatus, birthday_grant_year,
    format_statement_reason, resolve_tier_status, upcoming_birthday_date, validate_birth_day_month,
    validate_birthday_bonus_points, validate_tier_input, validate_tier_period_days,
};
use crate::domain::loyalty::{EntryKind, local_date_for_tz};
use crate::error::{AppError, AppResult};
use crate::i18n::Locale;
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::domain_events;
use crate::infrastructure::database::queries::loyalty_growth::{
    self, BirthdayWithCustomerRow, NewBonusEntry, NewTier,
};
use crate::infrastructure::database::queries::loyalty_ledger::{
    self, LedgerEntryRow, NewLedgerEntry,
};
use crate::infrastructure::database::queries::{loyalty_card_links, loyalty_wallets};

pub async fn save_growth_settings(
    pool: &SqlitePool,
    est_id: &str,
    tier_period_days: i64,
    birthday_bonus_points: i64,
) -> AppResult<()> {
    let period = validate_tier_period_days(tier_period_days).map_err(AppError::Validation)?;
    let bonus =
        validate_birthday_bonus_points(birthday_bonus_points).map_err(AppError::Validation)?;
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    loyalty_growth::upsert_settings_in(&mut tx, est_id, period, bonus, &now).await?;
    tx.commit().await?;
    Ok(())
}

pub struct SaveTierInput<'a> {
    pub establishment_id: &'a str,
    pub tier_id: Option<&'a str>,
    pub name_pt: &'a str,
    pub name_en: &'a str,
    pub name_es: &'a str,
    pub min_points: i64,
    pub multiplier_bps: i64,
}

pub async fn save_tier(pool: &SqlitePool, input: SaveTierInput<'_>) -> AppResult<String> {
    let (name_pt, name_en, name_es) = validate_tier_input(
        input.name_pt,
        input.name_en,
        input.name_es,
        input.min_points,
        input.multiplier_bps,
    )
    .map_err(AppError::Validation)?;
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let row = NewTier {
        establishment_id: input.establishment_id,
        name_pt: &name_pt,
        name_en: &name_en,
        name_es: &name_es,
        min_points: input.min_points,
        multiplier_bps: input.multiplier_bps,
        now_iso: &now,
    };
    let id = match input.tier_id.filter(|id| !id.trim().is_empty()) {
        Some(id) => {
            if !loyalty_growth::update_tier_in(&mut tx, id, row).await? {
                return Err(AppError::NotFound("error.not_found"));
            }
            id.to_owned()
        }
        None => {
            let count = loyalty_growth::count_tiers_in(&mut *tx, input.establishment_id).await?;
            if count as usize >= MAX_LOYALTY_TIERS {
                return Err(AppError::Conflict("loyalty.error.tier_limit"));
            }
            loyalty_growth::insert_tier_in(&mut tx, row).await?
        }
    };
    tx.commit().await?;
    Ok(id)
}

pub async fn delete_tier(pool: &SqlitePool, est_id: &str, tier_id: &str) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    if !loyalty_growth::delete_tier_in(&mut tx, est_id, tier_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    tx.commit().await?;
    Ok(())
}

/// Computes the wallet's current tier from the ledger (never stored as current state).
/// Returns `None` when the establishment has no tiers configured.
pub async fn wallet_tier_status_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    wallet_id: &str,
    as_of: DateTime<Utc>,
) -> AppResult<Option<TierStatus>> {
    let tiers = loyalty_growth::list_tiers(&mut **tx, est_id).await?;
    if tiers.is_empty() {
        return Ok(None);
    }
    let settings = loyalty_growth::get_settings_or_default(&mut **tx, est_id).await?;
    let points = loyalty_growth::period_points_in(
        &mut **tx,
        est_id,
        wallet_id,
        as_of,
        settings.tier_period_days,
    )
    .await?;
    Ok(Some(resolve_tier_status(
        &tiers,
        points,
        settings.tier_period_days,
    )))
}

pub async fn wallet_tier_status(
    pool: &SqlitePool,
    est_id: &str,
    wallet_id: &str,
    as_of: DateTime<Utc>,
) -> AppResult<Option<TierStatus>> {
    let mut tx = pool.begin().await?;
    let status = wallet_tier_status_in(&mut tx, est_id, wallet_id, as_of).await?;
    tx.commit().await?;
    Ok(status)
}

#[allow(clippy::too_many_arguments)]
pub async fn save_birthday_by_staff(
    pool: &SqlitePool,
    est_id: &str,
    wallet_id: &str,
    day: i64,
    month: i64,
    consent_confirmed: bool,
    actor_account_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    if !consent_confirmed {
        return Err(AppError::Validation("loyalty.error.consent_required"));
    }
    let (d, m) = validate_birth_day_month(day, month).map_err(AppError::Validation)?;
    let mut tx = begin_immediate(pool).await?;
    let wallet = loyalty_wallets::get_wallet(&mut *tx, est_id, wallet_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if wallet.closed_at.is_some() {
        return Err(AppError::Conflict("loyalty.error.wallet_closed"));
    }
    loyalty_growth::upsert_birthday_in(
        &mut tx,
        est_id,
        wallet_id,
        d,
        m,
        "staff",
        Some(actor_account_id),
        &now.to_rfc3339(),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn delete_birthday_by_staff(
    pool: &SqlitePool,
    est_id: &str,
    wallet_id: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let _ = loyalty_wallets::get_wallet(&mut *tx, est_id, wallet_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    loyalty_growth::delete_birthday_in(&mut tx, est_id, wallet_id).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn save_birthday_by_card(
    pool: &SqlitePool,
    raw_token: &str,
    day: i64,
    month: i64,
    consent_confirmed: bool,
    now: DateTime<Utc>,
) -> AppResult<()> {
    if !crate::domain::loyalty::is_valid_card_token(raw_token) {
        return Err(AppError::NotFound("loyalty_card.error.not_found"));
    }
    if !consent_confirmed {
        return Err(AppError::Validation("loyalty.error.consent_required"));
    }
    let (d, m) = validate_birth_day_month(day, month).map_err(AppError::Validation)?;
    let token_hash = crate::infrastructure::security::sha256_hex(raw_token);
    let mut tx = begin_immediate(pool).await?;
    let target = loyalty_card_links::find_active_by_token_hash(&mut *tx, &token_hash)
        .await?
        .ok_or(AppError::NotFound("loyalty_card.error.not_found"))?;
    // The customer sets the date once (and may remove it); staff can correct it.
    if loyalty_growth::get_birthday(&mut *tx, &target.establishment_id, &target.wallet_id)
        .await?
        .is_some()
    {
        return Err(AppError::Conflict("loyalty.error.birthday_already_set"));
    }
    loyalty_growth::upsert_birthday_in(
        &mut tx,
        &target.establishment_id,
        &target.wallet_id,
        d,
        m,
        "customer",
        None,
        &now.to_rfc3339(),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn delete_birthday_by_card(pool: &SqlitePool, raw_token: &str) -> AppResult<()> {
    if !crate::domain::loyalty::is_valid_card_token(raw_token) {
        return Err(AppError::NotFound("loyalty_card.error.not_found"));
    }
    let token_hash = crate::infrastructure::security::sha256_hex(raw_token);
    let mut tx = begin_immediate(pool).await?;
    let target = loyalty_card_links::find_active_by_token_hash(&mut *tx, &token_hash)
        .await?
        .ok_or(AppError::NotFound("loyalty_card.error.not_found"))?;
    loyalty_growth::delete_birthday_in(&mut tx, &target.establishment_id, &target.wallet_id)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn upcoming_birthdays_for_board(
    pool: &SqlitePool,
    est_id: &str,
    now: DateTime<Utc>,
    time_zone: &str,
) -> AppResult<Vec<BirthdayWithCustomerRow>> {
    let today = local_date_for_tz(now, time_zone);
    let rows = loyalty_growth::list_birthdays_with_customer(pool, est_id).await?;
    let mut matched: Vec<_> = rows
        .into_iter()
        .filter_map(|row| {
            let date = upcoming_birthday_date(row.birth_day, row.birth_month, today)?;
            Some((date, row))
        })
        .collect();
    matched.sort_by_key(|(date, row)| (*date, row.wallet_id.clone()));
    Ok(matched.into_iter().map(|(_, row)| row).collect())
}

/// Replaces internal reason keys and bonus snapshots with localized human-readable labels.
pub async fn resolve_entry_labels(
    pool: &SqlitePool,
    est_id: &str,
    entries: &[LedgerEntryRow],
    locale: Locale,
) -> AppResult<Vec<String>> {
    let ids: Vec<String> = entries.iter().map(|e| e.id.clone()).collect();
    let bonus_map = loyalty_growth::bonus_labels_for_entries(pool, est_id, &ids).await?;
    Ok(entries
        .iter()
        .map(|e| format_statement_reason(locale, &e.reason, bonus_map.get(&e.id)))
        .collect())
}

/// Hourly birthday bonus sweep. Bounded batches, idempotent by `birthday:{wallet_id}:{year}`,
/// enforces 30-day cooldown after edits, Feb 29 -> Feb 28 mapping, and active entitlement check.
pub async fn grant_due_birthdays(
    pool: &SqlitePool,
    commercial_catalog: &CommercialCatalog,
    billing_env: Option<&str>,
    now: DateTime<Utc>,
) -> AppResult<usize> {
    let cooldown = Duration::days(BIRTHDAY_CHANGE_COOLDOWN_DAYS);
    let mut entitlement_cache: HashMap<String, bool> = HashMap::new();
    let mut granted = 0usize;
    let now_iso = now.to_rfc3339();
    let mut after: Option<(String, String)> = None;
    const PAGE: i64 = 200;

    loop {
        let cursor = after.as_ref().map(|(e, w)| (e.as_str(), w.as_str()));
        let candidates = loyalty_growth::list_due_birthday_candidates(pool, cursor, PAGE).await?;
        if candidates.is_empty() {
            break;
        }
        let fetched = candidates.len();
        after = candidates
            .last()
            .map(|c| (c.establishment_id.clone(), c.wallet_id.clone()));

        for cand in candidates {
            let Ok(updated_at) = DateTime::parse_from_rfc3339(&cand.updated_at) else {
                continue;
            };
            if now.signed_duration_since(updated_at.with_timezone(&Utc)) < cooldown {
                continue;
            }
            let local_today = local_date_for_tz(now, &cand.timezone);
            let Some(bonus_year) =
                birthday_grant_year(cand.birth_day, cand.birth_month, local_today)
            else {
                continue;
            };

            let mut tx = begin_immediate(pool).await?;
            let entitled = match entitlement_cache.get(&cand.establishment_id).copied() {
                Some(flag) => flag,
                None => {
                    let flag = has_credit_entitlement(
                        &mut tx,
                        commercial_catalog,
                        billing_env,
                        &cand.establishment_id,
                        local_today,
                    )
                    .await?;
                    entitlement_cache.insert(cand.establishment_id.clone(), flag);
                    flag
                }
            };
            if !entitled {
                tx.rollback().await?;
                continue;
            }
            let idem_key = format!("birthday:{}:{bonus_year}", cand.wallet_id);
            if loyalty_ledger::find_by_idempotency(&mut *tx, &cand.establishment_id, &idem_key)
                .await?
                .is_some()
            {
                tx.rollback().await?;
                continue;
            }
            let Some(wallet) =
                loyalty_wallets::get_wallet(&mut *tx, &cand.establishment_id, &cand.wallet_id)
                    .await?
            else {
                tx.rollback().await?;
                continue;
            };
            if wallet.closed_at.is_some() {
                tx.rollback().await?;
                continue;
            }
            let expires_on = (local_today + Duration::days(cand.expiration_days))
                .format("%Y-%m-%d")
                .to_string();
            let entry_id = Uuid::now_v7().to_string();
            loyalty_ledger::insert_entry_in(
                &mut tx,
                NewLedgerEntry {
                    id: &entry_id,
                    establishment_id: &cand.establishment_id,
                    wallet_id: &wallet.id,
                    seq: wallet.next_seq,
                    kind: EntryKind::OrderCredit.as_str(),
                    points: cand.bonus_points,
                    source_event_id: None,
                    idempotency_key: Some(&idem_key),
                    source_order_id: None,
                    reverses_entry_id: None,
                    redemption_id: None,
                    campaign_id: None,
                    rule_version: Some(cand.rule_version),
                    expires_on: Some(&expires_on),
                    reason: "birthday_bonus",
                    created_by: None,
                    occurred_at: &now_iso,
                },
            )
            .await?;
            loyalty_growth::insert_bonus_entry_in(
                &mut tx,
                NewBonusEntry {
                    entry_id: &entry_id,
                    establishment_id: &cand.establishment_id,
                    wallet_id: &wallet.id,
                    bonus_kind: "birthday_bonus",
                    order_id: None,
                    base_points: 0,
                    multiplier_bps: 10_000,
                    tier_id: None,
                    tier_name_pt: "",
                    tier_name_en: "",
                    tier_name_es: "",
                    bonus_year: Some(i64::from(bonus_year)),
                    created_at: &now_iso,
                },
            )
            .await?;
            loyalty_wallets::update_wallet_projection_in(
                &mut tx,
                &cand.establishment_id,
                &wallet.id,
                cand.bonus_points,
                wallet.next_seq + 1,
            )
            .await?;
            domain_events::append(
                &mut tx,
                &NewEvent::new(
                    EventType::LoyaltyPointsGranted,
                    &cand.establishment_id,
                    &wallet.id,
                    json!({
                        "wallet_id": wallet.id,
                        "entry_id": entry_id,
                        "points": cand.bonus_points,
                        "source_event_id": null,
                    }),
                )
                .deduplicated(format!("loyalty_birthday:{}:{bonus_year}", wallet.id)),
            )
            .await?;
            tx.commit().await?;
            granted += 1;
        }
        if (fetched as i64) < PAGE {
            break;
        }
    }
    Ok(granted)
}
