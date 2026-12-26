//! Use cases for QR Loyalty program rules, rewards and campaigns.

use chrono::{NaiveDate, Utc};
use sqlx::SqlitePool;

use crate::domain::loyalty::{
    CampaignKind, DEFAULT_TIMEZONE, ProgramStatus, RewardKind, validate_program_rules,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::loyalty_programs::{
    self, LoyaltyProgramRow, NewCampaign, NewReward, ProgramUpsert,
};

pub struct SaveProgramInput<'a> {
    pub establishment_id: &'a str,
    pub points_per_real: i64,
    pub min_eligible_centavos: i64,
    pub expiration_days: i64,
    pub daily_manual_cap_points: i64,
    pub status: &'a str,
    pub actor_account_id: Option<&'a str>,
}

pub async fn save_program(
    pool: &SqlitePool,
    input: SaveProgramInput<'_>,
) -> AppResult<LoyaltyProgramRow> {
    validate_program_rules(
        input.points_per_real,
        input.min_eligible_centavos,
        input.expiration_days,
        input.daily_manual_cap_points,
    )
    .map_err(AppError::Validation)?;
    let status = ProgramStatus::parse(input.status)
        .ok_or(AppError::Validation("loyalty.error.invalid_program"))?;
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let saved = loyalty_programs::upsert_program_in(
        &mut tx,
        ProgramUpsert {
            establishment_id: input.establishment_id,
            points_per_real: input.points_per_real,
            min_eligible_centavos: input.min_eligible_centavos,
            expiration_days: input.expiration_days,
            daily_manual_cap_points: input.daily_manual_cap_points,
            timezone: DEFAULT_TIMEZONE,
            status: status.as_str(),
            actor_account_id: input.actor_account_id,
            now: &now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(saved)
}

pub struct CreateRewardInput<'a> {
    pub establishment_id: &'a str,
    pub kind: &'a str,
    pub name: &'a str,
    pub name_en: &'a str,
    pub name_es: &'a str,
    pub cost_points: i64,
    pub product_id: Option<&'a str>,
    pub coupon_value_centavos: Option<i64>,
    pub coupon_value_bps: Option<i64>,
    pub coupon_valid_days: i64,
}

pub async fn create_reward(pool: &SqlitePool, input: CreateRewardInput<'_>) -> AppResult<String> {
    let kind = RewardKind::parse(input.kind)
        .ok_or(AppError::Validation("loyalty.error.invalid_reward"))?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::Validation("loyalty.error.invalid_reward"));
    }
    if !(1..=1_000_000).contains(&input.cost_points)
        || !(1..=365).contains(&input.coupon_valid_days)
    {
        return Err(AppError::Validation("loyalty.error.invalid_reward"));
    }
    if input.coupon_value_centavos.is_some() && input.coupon_value_bps.is_some() {
        return Err(AppError::Validation("loyalty.error.invalid_reward"));
    }
    if let Some(bps) = input.coupon_value_bps
        && !(0..=10_000).contains(&bps)
    {
        return Err(AppError::Validation("loyalty.error.invalid_reward"));
    }
    if let Some(val) = input.coupon_value_centavos
        && !(0..=10_000_000).contains(&val)
    {
        return Err(AppError::Validation("loyalty.error.invalid_reward"));
    }
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let id = loyalty_programs::insert_reward_in(
        &mut tx,
        NewReward {
            establishment_id: input.establishment_id,
            kind: kind.as_str(),
            name,
            name_en: input.name_en.trim(),
            name_es: input.name_es.trim(),
            cost_points: input.cost_points,
            product_id: input.product_id.filter(|s| !s.trim().is_empty()),
            coupon_value_centavos: input.coupon_value_centavos,
            coupon_value_bps: input.coupon_value_bps,
            coupon_valid_days: input.coupon_valid_days,
            now: &now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn toggle_reward(
    pool: &SqlitePool,
    establishment_id: &str,
    reward_id: &str,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    loyalty_programs::toggle_reward_in(&mut tx, establishment_id, reward_id, &now).await?;
    tx.commit().await?;
    Ok(())
}

pub struct CreateCampaignInput<'a> {
    pub establishment_id: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
    pub multiplier_bps: Option<i64>,
    pub bonus_points: Option<i64>,
    pub starts_on: &'a str,
    pub ends_on: &'a str,
    pub weekdays_mask: i64,
}

pub async fn create_campaign(
    pool: &SqlitePool,
    input: CreateCampaignInput<'_>,
) -> AppResult<String> {
    let kind = CampaignKind::parse(input.kind)
        .ok_or(AppError::Validation("loyalty.error.invalid_campaign"))?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::Validation("loyalty.error.invalid_campaign"));
    }
    let start = NaiveDate::parse_from_str(input.starts_on.trim(), "%Y-%m-%d")
        .map_err(|_| AppError::Validation("loyalty.error.invalid_campaign"))?;
    let end = NaiveDate::parse_from_str(input.ends_on.trim(), "%Y-%m-%d")
        .map_err(|_| AppError::Validation("loyalty.error.invalid_campaign"))?;
    if end < start || !(1..=127).contains(&input.weekdays_mask) {
        return Err(AppError::Validation("loyalty.error.invalid_campaign"));
    }
    let (multiplier_bps, bonus_points) = match kind {
        CampaignKind::Multiplier => {
            let bps = input
                .multiplier_bps
                .ok_or(AppError::Validation("loyalty.error.invalid_campaign"))?;
            if !(10_000..=100_000).contains(&bps) {
                return Err(AppError::Validation("loyalty.error.invalid_campaign"));
            }
            (Some(bps), None)
        }
        CampaignKind::FixedBonus => {
            let bonus = input
                .bonus_points
                .ok_or(AppError::Validation("loyalty.error.invalid_campaign"))?;
            if !(1..=10_000).contains(&bonus) {
                return Err(AppError::Validation("loyalty.error.invalid_campaign"));
            }
            (None, Some(bonus))
        }
    };
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let id = loyalty_programs::insert_campaign_in(
        &mut tx,
        NewCampaign {
            establishment_id: input.establishment_id,
            name,
            kind: kind.as_str(),
            multiplier_bps,
            bonus_points,
            starts_on: &start.format("%Y-%m-%d").to_string(),
            ends_on: &end.format("%Y-%m-%d").to_string(),
            weekdays_mask: input.weekdays_mask,
            now: &now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn toggle_campaign(
    pool: &SqlitePool,
    establishment_id: &str,
    campaign_id: &str,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    loyalty_programs::toggle_campaign_in(&mut tx, establishment_id, campaign_id, &now).await?;
    tx.commit().await?;
    Ok(())
}
