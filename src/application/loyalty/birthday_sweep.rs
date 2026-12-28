//! Hourly sweep that grants the birthday bonus (ADR-028).

use std::collections::HashMap;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::json;
use sqlx::SqlitePool;
use uuid::Uuid;

use super::consumers::has_credit_entitlement;
use super::growth::local_date_for_business_tz;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::events::{EventType, NewEvent};
use crate::domain::loyalty::EntryKind;
use crate::domain::loyalty::growth::{BIRTHDAY_CHANGE_COOLDOWN_DAYS, birthday_grant_year};
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::loyalty_growth::{
    self, DueBirthdayCandidate, NewBonusEntry,
};
use crate::infrastructure::database::queries::loyalty_ledger::{self, NewLedgerEntry};
use crate::infrastructure::database::queries::{domain_events, loyalty_wallets};

const PAGE: i64 = 200;

/// Entitlement answers of one run, by establishment and local date.
type EntitlementCache = HashMap<(String, NaiveDate), bool>;

/// Bounded batches, idempotent by `birthday:{wallet_id}:{year}`. Enforces the 30-day cooldown after
/// edits, the Feb 29 -> Feb 28 mapping and an active entitlement. A wallet that fails is logged and
/// skipped, so it never keeps the bonus from the wallets and establishments after it.
pub async fn grant_due_birthdays(
    pool: &SqlitePool,
    commercial_catalog: &CommercialCatalog,
    billing_env: Option<&str>,
    now: DateTime<Utc>,
) -> AppResult<usize> {
    let mut entitlements = EntitlementCache::new();
    let mut granted = 0usize;
    let mut after: Option<(String, String)> = None;

    loop {
        let cursor = after.as_ref().map(|(e, w)| (e.as_str(), w.as_str()));
        let candidates = loyalty_growth::list_due_birthday_candidates(pool, cursor, PAGE).await?;
        let fetched = candidates.len();
        after = candidates
            .last()
            .map(|c| (c.establishment_id.clone(), c.wallet_id.clone()));

        for candidate in &candidates {
            match grant_one(
                pool,
                commercial_catalog,
                billing_env,
                candidate,
                &mut entitlements,
                now,
            )
            .await
            {
                Ok(true) => granted += 1,
                Ok(false) => (),
                Err(error) => tracing::warn!(
                    establishment_id = %candidate.establishment_id,
                    %error,
                    "QR Loyalty birthday bonus failed for one wallet"
                ),
            }
        }
        if (fetched as i64) < PAGE {
            break;
        }
    }
    Ok(granted)
}

/// The year this birthday can be granted for now, or `None` outside the catch-up window and during
/// the cooldown.
fn grantable_year(
    candidate: &DueBirthdayCandidate,
    now: DateTime<Utc>,
) -> Option<(NaiveDate, i32)> {
    let updated_at = DateTime::parse_from_rfc3339(&candidate.updated_at).ok()?;
    if now.signed_duration_since(updated_at.with_timezone(&Utc))
        < Duration::days(BIRTHDAY_CHANGE_COOLDOWN_DAYS)
    {
        return None;
    }
    let today = local_date_for_business_tz(now, &candidate.timezone);
    let year = birthday_grant_year(candidate.birth_day, candidate.birth_month, today)?;
    Some((today, year))
}

fn birthday_key(wallet_id: &str, year: i32) -> String {
    format!("birthday:{wallet_id}:{year}")
}

/// Grants one bonus in its own transaction, which rolls back when dropped on any early return.
async fn grant_one(
    pool: &SqlitePool,
    commercial_catalog: &CommercialCatalog,
    billing_env: Option<&str>,
    candidate: &DueBirthdayCandidate,
    entitlements: &mut EntitlementCache,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    let Some((_, year)) = grantable_year(candidate, now) else {
        return Ok(false);
    };
    // A wallet stays inside the window for days after its bonus: do not take the write lock for it.
    if loyalty_ledger::find_by_idempotency(
        pool,
        &candidate.establishment_id,
        &birthday_key(&candidate.wallet_id, year),
    )
    .await?
    .is_some()
    {
        return Ok(false);
    }

    let mut tx = begin_immediate(pool).await?;
    // Re-read birthday, settings, program and time zone inside the write transaction.
    let Some(fresh) = loyalty_growth::get_birthday_candidate_in(
        &mut *tx,
        &candidate.establishment_id,
        &candidate.wallet_id,
    )
    .await?
    else {
        return Ok(false);
    };
    if fresh.birth_day != candidate.birth_day || fresh.birth_month != candidate.birth_month {
        return Ok(false);
    }
    let Some((today, bonus_year)) = grantable_year(&fresh, now) else {
        return Ok(false);
    };
    let cache_key = (fresh.establishment_id.clone(), today);
    let entitled = match entitlements.get(&cache_key).copied() {
        Some(flag) => flag,
        None => {
            let flag = has_credit_entitlement(
                &mut tx,
                commercial_catalog,
                billing_env,
                &fresh.establishment_id,
                today,
            )
            .await?;
            entitlements.insert(cache_key, flag);
            flag
        }
    };
    if !entitled {
        return Ok(false);
    }
    let idem_key = birthday_key(&fresh.wallet_id, bonus_year);
    if loyalty_ledger::find_by_idempotency(&mut *tx, &fresh.establishment_id, &idem_key)
        .await?
        .is_some()
    {
        return Ok(false);
    }
    let Some(wallet) =
        loyalty_wallets::get_wallet(&mut *tx, &fresh.establishment_id, &fresh.wallet_id)
            .await?
            .filter(|wallet| wallet.closed_at.is_none())
    else {
        return Ok(false);
    };

    let now_iso = now.to_rfc3339();
    let expires_on = (today + Duration::days(fresh.expiration_days))
        .format("%Y-%m-%d")
        .to_string();
    let entry_id = Uuid::now_v7().to_string();
    loyalty_ledger::insert_entry_in(
        &mut tx,
        NewLedgerEntry {
            id: &entry_id,
            establishment_id: &fresh.establishment_id,
            wallet_id: &wallet.id,
            seq: wallet.next_seq,
            kind: EntryKind::OrderCredit.as_str(),
            points: fresh.bonus_points,
            source_event_id: None,
            idempotency_key: Some(&idem_key),
            source_order_id: None,
            reverses_entry_id: None,
            redemption_id: None,
            campaign_id: None,
            rule_version: Some(fresh.rule_version),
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
            establishment_id: &fresh.establishment_id,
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
        &fresh.establishment_id,
        &wallet.id,
        fresh.bonus_points,
        wallet.next_seq + 1,
    )
    .await?;
    domain_events::append(
        &mut tx,
        &NewEvent::new(
            EventType::LoyaltyPointsGranted,
            &fresh.establishment_id,
            &wallet.id,
            json!({
                "wallet_id": wallet.id,
                "entry_id": entry_id,
                "points": fresh.bonus_points,
                "source_event_id": null,
            }),
        )
        .deduplicated(format!("loyalty_birthday:{}:{bonus_year}", wallet.id)),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}
