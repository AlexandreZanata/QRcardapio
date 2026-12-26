//! Append-only ledger operations: enrollment, manual entries, redemptions, expirations and LGPD forfeiture.

use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::events::{EventType, NewEvent};
use crate::domain::loyalty::{
    DEFAULT_DAILY_MANUAL_CAP, DEFAULT_EXPIRATION_DAYS, DEFAULT_TIMEZONE, EntryKind, ProgramStatus,
    RewardKind, allocate_fefo, coupon_discount_from_values, derive_card_coupon_code,
    generate_coupon_code, hash_coupon_code, local_date_for_tz, validate_manual_points,
    validate_reason, verify_coupon_code,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::domain_events;
use crate::infrastructure::database::queries::loyalty_card_links::{self, NewRedemptionSnapshot};
use crate::infrastructure::database::queries::loyalty_ledger::{self, NewLedgerEntry};
use crate::infrastructure::database::queries::loyalty_programs;
use crate::infrastructure::database::queries::loyalty_wallets::{
    self, LoyaltyWalletRow, NewRedemption,
};
use crate::infrastructure::security::sha256_hex;

pub async fn enroll_wallet(
    pool: &SqlitePool,
    establishment_id: &str,
    customer_id: &str,
    consent_confirmed: bool,
) -> AppResult<LoyaltyWalletRow> {
    if !consent_confirmed {
        return Err(AppError::Validation("loyalty.error.consent_required"));
    }
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let wallet =
        loyalty_wallets::enroll_wallet_in(&mut tx, establishment_id, customer_id, &now).await?;
    tx.commit().await?;
    Ok(wallet)
}

pub enum ManualEntryKind {
    Credit,
    Debit,
    Reverse,
}

pub struct ManualEntryInput<'a> {
    pub establishment_id: &'a str,
    pub wallet_id: &'a str,
    pub kind: ManualEntryKind,
    pub points: i64,
    pub reason: &'a str,
    pub reverses_entry_id: Option<&'a str>,
    pub idempotency_key: &'a str,
    pub actor_account_id: &'a str,
}

#[derive(Debug)]
pub struct EntryResult {
    pub entry_id: String,
    pub replayed: bool,
}

pub async fn append_manual_entry(
    pool: &SqlitePool,
    input: ManualEntryInput<'_>,
) -> AppResult<EntryResult> {
    validate_manual_points(input.points).map_err(AppError::Validation)?;
    let reason = validate_reason(input.reason).map_err(AppError::Validation)?;
    let idem_key = input.idempotency_key.trim();
    if idem_key.is_empty() || idem_key.len() > 100 {
        return Err(AppError::Validation("loyalty.error.idempotency_required"));
    }

    let now_dt = Utc::now();
    let now = now_dt.to_rfc3339();
    let mut tx = begin_immediate(pool).await?;

    if let Some(existing) =
        loyalty_ledger::find_by_idempotency(&mut *tx, input.establishment_id, idem_key).await?
    {
        return Ok(EntryResult {
            entry_id: existing.id,
            replayed: true,
        });
    }

    let program = loyalty_programs::get_program(&mut *tx, input.establishment_id).await?;
    let exp_days = program
        .as_ref()
        .map_or(DEFAULT_EXPIRATION_DAYS, |p| p.expiration_days);
    let daily_cap = program
        .as_ref()
        .map_or(DEFAULT_DAILY_MANUAL_CAP, |p| p.daily_manual_cap_points);
    let tz = program
        .as_ref()
        .map_or(DEFAULT_TIMEZONE, |p| p.timezone.as_str());
    let rule_ver = program.as_ref().map(|p| p.rule_version);

    let today = local_date_for_tz(now_dt, tz);
    if matches!(input.kind, ManualEntryKind::Credit | ManualEntryKind::Debit) {
        let day_start = (now_dt - Duration::hours(24)).to_rfc3339();
        let used = loyalty_ledger::manual_points_by_actor_since(
            &mut *tx,
            input.establishment_id,
            input.actor_account_id,
            &day_start,
        )
        .await?;
        if used + input.points > daily_cap {
            return Err(AppError::Validation("loyalty.error.daily_cap_exceeded"));
        }
    }

    // Apply due expirations deterministically before debiting.
    if matches!(input.kind, ManualEntryKind::Debit) {
        expire_wallet_lots_in(&mut tx, input.establishment_id, input.wallet_id, now_dt, tz).await?;
    }

    let wallet = loyalty_wallets::get_wallet(&mut *tx, input.establishment_id, input.wallet_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if wallet.closed_at.is_some() && !matches!(input.kind, ManualEntryKind::Reverse) {
        return Err(AppError::Conflict("loyalty.error.wallet_closed"));
    }

    let entry_id = Uuid::now_v7().to_string();
    let mut seq = wallet.next_seq;
    let delta: i64;

    match input.kind {
        ManualEntryKind::Credit => {
            delta = input.points;
            let expires_on = (today + Duration::days(exp_days))
                .format("%Y-%m-%d")
                .to_string();
            loyalty_ledger::insert_entry_in(
                &mut tx,
                NewLedgerEntry {
                    id: &entry_id,
                    establishment_id: input.establishment_id,
                    wallet_id: &wallet.id,
                    seq,
                    kind: EntryKind::ManualCredit.as_str(),
                    points: delta,
                    source_event_id: None,
                    idempotency_key: Some(idem_key),
                    source_order_id: None,
                    reverses_entry_id: None,
                    redemption_id: None,
                    campaign_id: None,
                    rule_version: rule_ver,
                    expires_on: Some(&expires_on),
                    reason: &reason,
                    created_by: Some(input.actor_account_id),
                    occurred_at: &now,
                },
            )
            .await?;
            domain_events::append(
                &mut tx,
                &NewEvent::new(
                    EventType::LoyaltyPointsGranted,
                    input.establishment_id,
                    &wallet.id,
                    json!({
                        "wallet_id": wallet.id,
                        "entry_id": entry_id,
                        "points": input.points,
                        "source_event_id": null,
                    }),
                )
                .deduplicated(format!("loyalty_credit:manual:{idem_key}")),
            )
            .await?;
        }
        ManualEntryKind::Debit => {
            if wallet.balance_points < input.points {
                return Err(AppError::Conflict("loyalty.error.insufficient_balance"));
            }
            delta = -input.points;
            loyalty_ledger::insert_entry_in(
                &mut tx,
                NewLedgerEntry {
                    id: &entry_id,
                    establishment_id: input.establishment_id,
                    wallet_id: &wallet.id,
                    seq,
                    kind: EntryKind::ManualDebit.as_str(),
                    points: delta,
                    source_event_id: None,
                    idempotency_key: Some(idem_key),
                    source_order_id: None,
                    reverses_entry_id: None,
                    redemption_id: None,
                    campaign_id: None,
                    rule_version: rule_ver,
                    expires_on: None,
                    reason: &reason,
                    created_by: Some(input.actor_account_id),
                    occurred_at: &now,
                },
            )
            .await?;
            let open_lots =
                loyalty_ledger::open_credit_lots(&mut *tx, input.establishment_id, &wallet.id)
                    .await?;
            for alloc in allocate_fefo(&open_lots, input.points) {
                loyalty_ledger::insert_allocation_in(
                    &mut tx,
                    input.establishment_id,
                    &entry_id,
                    &alloc.credit_entry_id,
                    alloc.points,
                    &now,
                )
                .await?;
            }
            domain_events::append(
                &mut tx,
                &NewEvent::new(
                    EventType::LoyaltyPointsDebited,
                    input.establishment_id,
                    &wallet.id,
                    json!({
                        "wallet_id": wallet.id,
                        "entry_id": entry_id,
                        "points": input.points,
                    }),
                )
                .deduplicated(format!("loyalty_debit:{idem_key}")),
            )
            .await?;
        }
        ManualEntryKind::Reverse => {
            let target_id = input
                .reverses_entry_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(AppError::Validation("loyalty.error.reverses_required"))?;
            let target = loyalty_ledger::get_entry(&mut *tx, input.establishment_id, target_id)
                .await?
                .ok_or(AppError::NotFound("error.not_found"))?;
            if target.wallet_id != wallet.id {
                return Err(AppError::NotFound("error.not_found"));
            }
            let (already_rev, already_exp) = loyalty_ledger::sum_reversed_and_expired_for_credit(
                &mut *tx,
                input.establishment_id,
                target_id,
            )
            .await?;
            if target.points > 0 {
                let remaining_reversible = (target.points - already_rev - already_exp).max(0);
                if input.points > remaining_reversible {
                    return Err(AppError::Conflict("loyalty.error.reversal_exceeds_entry"));
                }
                delta = -input.points;
            } else {
                let max_restore = target.points.abs();
                if input.points > max_restore {
                    return Err(AppError::Conflict("loyalty.error.reversal_exceeds_entry"));
                }
                delta = input.points;
            }
            loyalty_ledger::insert_entry_in(
                &mut tx,
                NewLedgerEntry {
                    id: &entry_id,
                    establishment_id: input.establishment_id,
                    wallet_id: &wallet.id,
                    seq,
                    kind: EntryKind::Reversal.as_str(),
                    points: delta,
                    source_event_id: None,
                    idempotency_key: Some(idem_key),
                    source_order_id: target.source_order_id.as_deref(),
                    reverses_entry_id: Some(target_id),
                    redemption_id: target.redemption_id.as_deref(),
                    campaign_id: None,
                    rule_version: target.rule_version,
                    expires_on: None,
                    reason: &reason,
                    created_by: Some(input.actor_account_id),
                    occurred_at: &now,
                },
            )
            .await?;
            domain_events::append(
                &mut tx,
                &NewEvent::new(
                    EventType::LoyaltyPointsReversed,
                    input.establishment_id,
                    &wallet.id,
                    json!({
                        "wallet_id": wallet.id,
                        "entry_id": entry_id,
                        "reverses_entry_id": target_id,
                        "points": input.points,
                    }),
                )
                .deduplicated(format!("loyalty_reversal:manual:{idem_key}")),
            )
            .await?;
        }
    }
    seq += 1;
    loyalty_wallets::update_wallet_projection_in(
        &mut tx,
        input.establishment_id,
        &wallet.id,
        delta,
        seq,
    )
    .await?;
    tx.commit().await?;
    Ok(EntryResult {
        entry_id,
        replayed: false,
    })
}

#[derive(Debug)]
pub enum RedeemActor<'a> {
    Staff {
        account_id: &'a str,
    },
    ConsumerCard {
        link_id: &'a str,
        form_key: &'a str,
        daily_limit: i64,
    },
}

#[derive(Debug)]
pub struct RedeemResult {
    pub redemption_id: String,
    pub one_time_code: Option<String>,
    pub replayed: bool,
    pub reward_name: String,
    pub reward_name_en: String,
    pub reward_name_es: String,
    pub coupon_value_centavos: Option<i64>,
    pub coupon_value_bps: Option<i64>,
    pub expires_on: Option<String>,
}

pub async fn redeem_reward(
    pool: &SqlitePool,
    establishment_id: &str,
    wallet_id: &str,
    reward_id: &str,
    actor_account_id: &str,
) -> AppResult<RedeemResult> {
    redeem_reward_as(
        pool,
        establishment_id,
        wallet_id,
        reward_id,
        RedeemActor::Staff {
            account_id: actor_account_id,
        },
    )
    .await
}

pub async fn redeem_reward_as(
    pool: &SqlitePool,
    establishment_id: &str,
    wallet_id: &str,
    reward_id: &str,
    actor: RedeemActor<'_>,
) -> AppResult<RedeemResult> {
    let now_dt = Utc::now();
    let now = now_dt.to_rfc3339();
    let mut tx = begin_immediate(pool).await?;

    if let RedeemActor::ConsumerCard { link_id, .. } = &actor
        && !loyalty_card_links::is_link_active_for_wallet_in(
            &mut *tx,
            establishment_id,
            wallet_id,
            link_id,
        )
        .await?
    {
        return Err(AppError::NotFound("loyalty_card.error.not_found"));
    }

    let card_idem_key = match &actor {
        RedeemActor::Staff { .. } => None,
        RedeemActor::ConsumerCard { form_key, .. } => {
            let digest = sha256_hex(form_key);
            Some(format!("card_redeem:{wallet_id}:{}", &digest[..32]))
        }
    };
    if let Some(idem_key) = card_idem_key.as_deref()
        && let Some(existing) =
            loyalty_ledger::find_by_idempotency(&mut *tx, establishment_id, idem_key).await?
    {
        if existing.wallet_id != wallet_id {
            return Err(AppError::Conflict("loyalty_card.error.form_key_reused"));
        }
        let Some(existing_red_id) = existing.redemption_id else {
            return Err(AppError::Conflict("loyalty_card.error.form_key_reused"));
        };
        let red = loyalty_wallets::get_redemption(&mut *tx, establishment_id, &existing_red_id)
            .await?
            .ok_or(AppError::Conflict("loyalty_card.error.form_key_reused"))?;
        if red.reward_id != reward_id {
            return Err(AppError::Conflict("loyalty_card.error.form_key_reused"));
        }
        let snap = loyalty_card_links::get_redemption_snapshot(&mut *tx, establishment_id, &red.id)
            .await?;
        let one_time_code = match &actor {
            RedeemActor::ConsumerCard { form_key, .. }
                if red.fulfilled_at.is_none() && red.voided_at.is_none() =>
            {
                let candidate = derive_card_coupon_code(form_key, &red.id);
                red.code_hash
                    .as_deref()
                    .is_some_and(|h| verify_coupon_code(establishment_id, &candidate, h))
                    .then_some(candidate)
            }
            _ => None,
        };
        let (reward_name, reward_name_en, reward_name_es, coupon_value_centavos, coupon_value_bps) =
            match snap {
                Some(s) => (
                    s.reward_name,
                    s.reward_name_en,
                    s.reward_name_es,
                    s.coupon_value_centavos,
                    s.coupon_value_bps,
                ),
                None => (red.reward_name, String::new(), String::new(), None, None),
            };
        return Ok(RedeemResult {
            redemption_id: red.id,
            one_time_code,
            replayed: true,
            reward_name,
            reward_name_en,
            reward_name_es,
            coupon_value_centavos,
            coupon_value_bps,
            expires_on: red.code_expires_on,
        });
    }

    let reward = loyalty_programs::get_reward(&mut *tx, establishment_id, reward_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if reward.is_active != 1 {
        return Err(AppError::Conflict("loyalty.error.reward_inactive"));
    }

    let program = loyalty_programs::get_program(&mut *tx, establishment_id).await?;
    let tz = program
        .as_ref()
        .map_or(DEFAULT_TIMEZONE, |p| p.timezone.as_str());
    let local_today = local_date_for_tz(now_dt, tz);
    let redeemed_on = local_today.format("%Y-%m-%d").to_string();

    if let RedeemActor::ConsumerCard { daily_limit, .. } = &actor {
        if program
            .as_ref()
            .is_none_or(|p| p.status != ProgramStatus::Active.as_str())
        {
            return Err(AppError::Forbidden("loyalty_card.error.program_paused"));
        }
        if reward.kind != RewardKind::Coupon.as_str()
            || coupon_discount_from_values(reward.coupon_value_centavos, reward.coupon_value_bps)
                .is_none()
        {
            return Err(AppError::Validation("loyalty_card.error.coupon_only"));
        }
        let used_today = loyalty_card_links::count_card_redemptions_on(
            &mut *tx,
            establishment_id,
            wallet_id,
            &redeemed_on,
        )
        .await?;
        if used_today >= *daily_limit {
            return Err(AppError::Conflict("loyalty_card.error.card_daily_limit"));
        }
    }

    expire_wallet_lots_in(&mut tx, establishment_id, wallet_id, now_dt, tz).await?;

    let wallet = loyalty_wallets::get_wallet(&mut *tx, establishment_id, wallet_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if wallet.closed_at.is_some() {
        return Err(AppError::Conflict("loyalty.error.wallet_closed"));
    }
    if wallet.balance_points < reward.cost_points {
        return Err(AppError::Conflict("loyalty.error.insufficient_balance"));
    }

    let redemption_id = Uuid::now_v7().to_string();
    let entry_id = Uuid::now_v7().to_string();
    let (one_time_code, code_hash, code_expires_on) = if reward.kind == RewardKind::Coupon.as_str()
    {
        let code = match &actor {
            RedeemActor::Staff { .. } => {
                generate_coupon_code().map_err(|e| AppError::Internal(e.into()))?
            }
            RedeemActor::ConsumerCard { form_key, .. } => {
                derive_card_coupon_code(form_key, &redemption_id)
            }
        };
        let hash = hash_coupon_code(establishment_id, &code);
        let exp = (local_today + Duration::days(reward.coupon_valid_days))
            .format("%Y-%m-%d")
            .to_string();
        (Some(code), Some(hash), Some(exp))
    } else {
        (None, None, None)
    };
    let (created_by, source) = match actor {
        RedeemActor::Staff { account_id } => (Some(account_id), "staff"),
        RedeemActor::ConsumerCard { .. } => (None, "card"),
    };
    let fallback_idem = format!("redemption:{redemption_id}");
    let entry_idem = card_idem_key.as_deref().unwrap_or(&fallback_idem);

    loyalty_ledger::insert_entry_in(
        &mut tx,
        NewLedgerEntry {
            id: &entry_id,
            establishment_id,
            wallet_id: &wallet.id,
            seq: wallet.next_seq,
            kind: EntryKind::Redemption.as_str(),
            points: -reward.cost_points,
            source_event_id: None,
            idempotency_key: Some(entry_idem),
            source_order_id: None,
            reverses_entry_id: None,
            redemption_id: Some(&redemption_id),
            campaign_id: None,
            rule_version: program.as_ref().map(|p| p.rule_version),
            expires_on: None,
            reason: &reward.name,
            created_by,
            occurred_at: &now,
        },
    )
    .await?;
    let open_lots =
        loyalty_ledger::open_credit_lots(&mut *tx, establishment_id, &wallet.id).await?;
    for alloc in allocate_fefo(&open_lots, reward.cost_points) {
        loyalty_ledger::insert_allocation_in(
            &mut tx,
            establishment_id,
            &entry_id,
            &alloc.credit_entry_id,
            alloc.points,
            &now,
        )
        .await?;
    }
    loyalty_wallets::insert_redemption_in(
        &mut tx,
        NewRedemption {
            id: &redemption_id,
            establishment_id,
            wallet_id: &wallet.id,
            reward_id: &reward.id,
            entry_id: &entry_id,
            code_hash: code_hash.as_deref(),
            code_expires_on: code_expires_on.as_deref(),
            created_by,
            created_at: &now,
        },
    )
    .await?;
    loyalty_card_links::insert_redemption_snapshot_in(
        &mut tx,
        NewRedemptionSnapshot {
            redemption_id: &redemption_id,
            establishment_id,
            wallet_id: &wallet.id,
            reward_kind: &reward.kind,
            reward_name: &reward.name,
            reward_name_en: &reward.name_en,
            reward_name_es: &reward.name_es,
            cost_points: reward.cost_points,
            coupon_value_centavos: reward.coupon_value_centavos,
            coupon_value_bps: reward.coupon_value_bps,
            source,
            redeemed_on: &redeemed_on,
            created_at: &now,
        },
    )
    .await?;
    loyalty_wallets::update_wallet_projection_in(
        &mut tx,
        establishment_id,
        &wallet.id,
        -reward.cost_points,
        wallet.next_seq + 1,
    )
    .await?;
    domain_events::append(
        &mut tx,
        &NewEvent::new(
            EventType::LoyaltyPointsRedeemed,
            establishment_id,
            &wallet.id,
            json!({
                "wallet_id": wallet.id,
                "entry_id": entry_id,
                "reward_id": reward.id,
                "points": reward.cost_points,
            }),
        )
        .deduplicated(format!("loyalty_redemption:{redemption_id}")),
    )
    .await?;
    tx.commit().await?;
    Ok(RedeemResult {
        redemption_id,
        one_time_code,
        replayed: false,
        reward_name: reward.name,
        reward_name_en: reward.name_en,
        reward_name_es: reward.name_es,
        coupon_value_centavos: reward.coupon_value_centavos,
        coupon_value_bps: reward.coupon_value_bps,
        expires_on: code_expires_on,
    })
}

pub async fn fulfill_redemption(
    pool: &SqlitePool,
    establishment_id: &str,
    redemption_id: &str,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    if loyalty_card_links::is_redemption_used_in_order(&mut *tx, establishment_id, redemption_id)
        .await?
    {
        return Err(AppError::Conflict(
            "loyalty_card.error.redemption_used_in_order",
        ));
    }
    if !loyalty_wallets::mark_redemption_fulfilled_in(
        &mut tx,
        establishment_id,
        redemption_id,
        &now,
    )
    .await?
    {
        return Err(AppError::Conflict("loyalty.error.redemption_not_pending"));
    }
    tx.commit().await?;
    Ok(())
}

pub async fn void_redemption(
    pool: &SqlitePool,
    establishment_id: &str,
    redemption_id: &str,
    actor_account_id: &str,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let red = loyalty_wallets::get_redemption(&mut *tx, establishment_id, redemption_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if loyalty_card_links::is_redemption_used_in_order(&mut *tx, establishment_id, redemption_id)
        .await?
    {
        return Err(AppError::Conflict(
            "loyalty_card.error.redemption_used_in_order",
        ));
    }
    if !loyalty_wallets::mark_redemption_voided_in(&mut tx, establishment_id, redemption_id, &now)
        .await?
    {
        return Err(AppError::Conflict("loyalty.error.redemption_not_pending"));
    }
    let wallet = loyalty_wallets::get_wallet(&mut *tx, establishment_id, &red.wallet_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let entry_id = Uuid::now_v7().to_string();
    loyalty_ledger::insert_entry_in(
        &mut tx,
        NewLedgerEntry {
            id: &entry_id,
            establishment_id,
            wallet_id: &wallet.id,
            seq: wallet.next_seq,
            kind: EntryKind::Reversal.as_str(),
            points: red.cost_points,
            source_event_id: None,
            idempotency_key: Some(&format!("redemption_void:{redemption_id}")),
            source_order_id: None,
            reverses_entry_id: Some(&red.entry_id),
            redemption_id: Some(&red.id),
            campaign_id: None,
            rule_version: None,
            expires_on: None,
            reason: "redemption_void",
            created_by: Some(actor_account_id),
            occurred_at: &now,
        },
    )
    .await?;
    loyalty_wallets::update_wallet_projection_in(
        &mut tx,
        establishment_id,
        &wallet.id,
        red.cost_points,
        wallet.next_seq + 1,
    )
    .await?;
    domain_events::append(
        &mut tx,
        &NewEvent::new(
            EventType::LoyaltyPointsReversed,
            establishment_id,
            &wallet.id,
            json!({
                "wallet_id": wallet.id,
                "entry_id": entry_id,
                "reverses_entry_id": red.entry_id,
                "points": red.cost_points,
            }),
        )
        .deduplicated(format!("loyalty_reversal:void:{redemption_id}")),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Deterministically expires overdue credit lots for one wallet inside an open transaction.
pub async fn expire_wallet_lots_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    wallet_id: &str,
    now_dt: DateTime<Utc>,
    timezone: &str,
) -> AppResult<usize> {
    let today_iso = local_date_for_tz(now_dt, timezone)
        .format("%Y-%m-%d")
        .to_string();
    let candidates = loyalty_ledger::due_expired_lots(
        &mut **tx,
        &today_iso,
        Some((establishment_id, wallet_id)),
        500,
    )
    .await?;
    apply_expirations_in(tx, candidates, &now_dt.to_rfc3339()).await
}

/// Batch expiration sweep (at most 500 lots per transaction) for the background worker.
pub async fn expire_due_lots(pool: &SqlitePool, now_dt: DateTime<Utc>) -> AppResult<usize> {
    let today_iso = local_date_for_tz(now_dt, DEFAULT_TIMEZONE)
        .format("%Y-%m-%d")
        .to_string();
    let mut tx = begin_immediate(pool).await?;
    let candidates = loyalty_ledger::due_expired_lots(&mut *tx, &today_iso, None, 500).await?;
    let count = apply_expirations_in(&mut tx, candidates, &now_dt.to_rfc3339()).await?;
    tx.commit().await?;
    Ok(count)
}

async fn apply_expirations_in(
    tx: &mut Transaction<'_, Sqlite>,
    candidates: Vec<loyalty_ledger::ExpiredLotCandidate>,
    now_iso: &str,
) -> AppResult<usize> {
    let mut count = 0usize;
    for lot in candidates {
        let Some(wallet) =
            loyalty_wallets::get_wallet(&mut **tx, &lot.establishment_id, &lot.wallet_id).await?
        else {
            continue;
        };
        let entry_id = Uuid::now_v7().to_string();
        loyalty_ledger::insert_entry_in(
            tx,
            NewLedgerEntry {
                id: &entry_id,
                establishment_id: &lot.establishment_id,
                wallet_id: &lot.wallet_id,
                seq: wallet.next_seq,
                kind: EntryKind::Expiration.as_str(),
                points: -lot.remaining_points,
                source_event_id: None,
                idempotency_key: Some(&format!("expiration:{}", lot.credit_entry_id)),
                source_order_id: None,
                reverses_entry_id: Some(&lot.credit_entry_id),
                redemption_id: None,
                campaign_id: None,
                rule_version: None,
                expires_on: None,
                reason: "expiration",
                created_by: None,
                occurred_at: now_iso,
            },
        )
        .await?;
        loyalty_wallets::update_wallet_projection_in(
            tx,
            &lot.establishment_id,
            &lot.wallet_id,
            -lot.remaining_points,
            wallet.next_seq + 1,
        )
        .await?;
        domain_events::append(
            tx,
            &NewEvent::new(
                EventType::LoyaltyPointsExpired,
                &lot.establishment_id,
                &lot.wallet_id,
                json!({
                    "wallet_id": lot.wallet_id,
                    "entry_id": entry_id,
                    "points": lot.remaining_points,
                    "expired_on": lot.expires_on,
                }),
            )
            .deduplicated(format!("loyalty_expiration:{}", lot.credit_entry_id)),
        )
        .await?;
        count += 1;
    }
    Ok(count)
}
