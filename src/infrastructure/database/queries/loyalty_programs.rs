//! Queries for QR Loyalty programs, rule versions, rewards and campaigns.

use chrono::NaiveDate;
use sqlx::{Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::domain::loyalty::{CampaignBoost, CampaignKind, weekday_bit};
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoyaltyProgramRow {
    pub id: String,
    pub establishment_id: String,
    pub rule_version: i64,
    pub points_per_real: i64,
    pub min_eligible_centavos: i64,
    pub expiration_days: i64,
    pub daily_manual_cap_points: i64,
    pub timezone: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

pub struct ProgramUpsert<'a> {
    pub establishment_id: &'a str,
    pub points_per_real: i64,
    pub min_eligible_centavos: i64,
    pub expiration_days: i64,
    pub daily_manual_cap_points: i64,
    pub timezone: &'a str,
    pub status: &'a str,
    pub actor_account_id: Option<&'a str>,
    pub now: &'a str,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoyaltyRewardRow {
    pub id: String,
    pub establishment_id: String,
    pub kind: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub cost_points: i64,
    pub product_id: Option<String>,
    pub coupon_value_centavos: Option<i64>,
    pub coupon_value_bps: Option<i64>,
    pub coupon_valid_days: i64,
    pub is_active: i64,
    pub created_at: String,
    pub updated_at: String,
}

pub struct NewReward<'a> {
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
    pub now: &'a str,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoyaltyCampaignRow {
    pub id: String,
    pub establishment_id: String,
    pub name: String,
    pub kind: String,
    pub multiplier_bps: Option<i64>,
    pub bonus_points: Option<i64>,
    pub starts_on: String,
    pub ends_on: String,
    pub weekdays_mask: i64,
    pub is_active: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl LoyaltyCampaignRow {
    pub fn as_boost(&self) -> Option<CampaignBoost> {
        Some(CampaignBoost {
            kind: CampaignKind::parse(&self.kind)?,
            multiplier_bps: self.multiplier_bps,
            bonus_points: self.bonus_points,
        })
    }
}

pub struct NewCampaign<'a> {
    pub establishment_id: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
    pub multiplier_bps: Option<i64>,
    pub bonus_points: Option<i64>,
    pub starts_on: &'a str,
    pub ends_on: &'a str,
    pub weekdays_mask: i64,
    pub now: &'a str,
}

pub async fn get_program<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Option<LoyaltyProgramRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, rule_version, points_per_real, min_eligible_centavos,
                expiration_days, daily_manual_cap_points, timezone, status, created_at, updated_at
         FROM loyalty_programs WHERE establishment_id = ?",
    )
    .bind(establishment_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn get_program_version<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    rule_version: i64,
) -> AppResult<Option<(i64, i64)>> {
    Ok(sqlx::query_as(
        "SELECT points_per_real, min_eligible_centavos
         FROM loyalty_program_versions
         WHERE establishment_id = ? AND rule_version = ?",
    )
    .bind(establishment_id)
    .bind(rule_version)
    .fetch_optional(executor)
    .await?)
}

pub async fn upsert_program_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: ProgramUpsert<'_>,
) -> AppResult<LoyaltyProgramRow> {
    let existing = get_program(&mut **tx, input.establishment_id).await?;
    let (id, rule_version, created_at) = match existing {
        Some(prev) => {
            let next_ver = prev.rule_version + 1;
            sqlx::query(
                "UPDATE loyalty_programs
                 SET rule_version = ?, points_per_real = ?, min_eligible_centavos = ?,
                     expiration_days = ?, daily_manual_cap_points = ?, timezone = ?,
                     status = ?, updated_at = ?
                 WHERE id = ? AND establishment_id = ?",
            )
            .bind(next_ver)
            .bind(input.points_per_real)
            .bind(input.min_eligible_centavos)
            .bind(input.expiration_days)
            .bind(input.daily_manual_cap_points)
            .bind(input.timezone)
            .bind(input.status)
            .bind(input.now)
            .bind(&prev.id)
            .bind(input.establishment_id)
            .execute(&mut **tx)
            .await?;
            (prev.id, next_ver, prev.created_at)
        }
        None => {
            let new_id = Uuid::now_v7().to_string();
            sqlx::query(
                "INSERT INTO loyalty_programs (
                    id, establishment_id, rule_version, points_per_real, min_eligible_centavos,
                    expiration_days, daily_manual_cap_points, timezone, status, created_at, updated_at
                 ) VALUES (?, ?, 1, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&new_id)
            .bind(input.establishment_id)
            .bind(input.points_per_real)
            .bind(input.min_eligible_centavos)
            .bind(input.expiration_days)
            .bind(input.daily_manual_cap_points)
            .bind(input.timezone)
            .bind(input.status)
            .bind(input.now)
            .bind(input.now)
            .execute(&mut **tx)
            .await?;
            (new_id, 1, input.now.to_owned())
        }
    };

    sqlx::query(
        "INSERT INTO loyalty_program_versions (
            id, establishment_id, program_id, rule_version, points_per_real,
            min_eligible_centavos, expiration_days, daily_manual_cap_points,
            status, created_by, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(input.establishment_id)
    .bind(&id)
    .bind(rule_version)
    .bind(input.points_per_real)
    .bind(input.min_eligible_centavos)
    .bind(input.expiration_days)
    .bind(input.daily_manual_cap_points)
    .bind(input.status)
    .bind(input.actor_account_id)
    .bind(input.now)
    .execute(&mut **tx)
    .await?;

    Ok(LoyaltyProgramRow {
        id,
        establishment_id: input.establishment_id.to_owned(),
        rule_version,
        points_per_real: input.points_per_real,
        min_eligible_centavos: input.min_eligible_centavos,
        expiration_days: input.expiration_days,
        daily_manual_cap_points: input.daily_manual_cap_points,
        timezone: input.timezone.to_owned(),
        status: input.status.to_owned(),
        created_at,
        updated_at: input.now.to_owned(),
    })
}

pub async fn list_rewards<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<LoyaltyRewardRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, kind, name, name_en, name_es, cost_points, product_id,
                coupon_value_centavos, coupon_value_bps, coupon_valid_days, is_active, created_at, updated_at
         FROM loyalty_rewards WHERE establishment_id = ?
         ORDER BY is_active DESC, cost_points ASC, id",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn get_reward<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    reward_id: &str,
) -> AppResult<Option<LoyaltyRewardRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, kind, name, name_en, name_es, cost_points, product_id,
                coupon_value_centavos, coupon_value_bps, coupon_valid_days, is_active, created_at, updated_at
         FROM loyalty_rewards WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(reward_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn insert_reward_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewReward<'_>,
) -> AppResult<String> {
    if let Some(pid) = input.product_id {
        let owns: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM products WHERE id = ? AND establishment_id = ?")
                .bind(pid)
                .bind(input.establishment_id)
                .fetch_optional(&mut **tx)
                .await?;
        if owns.is_none() {
            return Err(AppError::NotFound("error.not_found"));
        }
    }
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO loyalty_rewards (
            id, establishment_id, kind, name, name_en, name_es, cost_points, product_id,
            coupon_value_centavos, coupon_value_bps, coupon_valid_days, is_active, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(&id)
    .bind(input.establishment_id)
    .bind(input.kind)
    .bind(input.name)
    .bind(input.name_en)
    .bind(input.name_es)
    .bind(input.cost_points)
    .bind(input.product_id)
    .bind(input.coupon_value_centavos)
    .bind(input.coupon_value_bps)
    .bind(input.coupon_valid_days)
    .bind(input.now)
    .bind(input.now)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

pub async fn toggle_reward_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    reward_id: &str,
    now: &str,
) -> AppResult<()> {
    let res = sqlx::query(
        "UPDATE loyalty_rewards SET is_active = 1 - is_active, updated_at = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(reward_id)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() != 1 {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

pub async fn list_campaigns<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<LoyaltyCampaignRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, name, kind, multiplier_bps, bonus_points,
                starts_on, ends_on, weekdays_mask, is_active, created_at, updated_at
         FROM loyalty_campaigns WHERE establishment_id = ?
         ORDER BY is_active DESC, starts_on DESC, id",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn active_campaign_on<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    date: NaiveDate,
) -> AppResult<Option<LoyaltyCampaignRow>> {
    let iso = date.format("%Y-%m-%d").to_string();
    let bit = weekday_bit(date);
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, name, kind, multiplier_bps, bonus_points,
                starts_on, ends_on, weekdays_mask, is_active, created_at, updated_at
         FROM loyalty_campaigns
         WHERE establishment_id = ? AND is_active = 1
           AND starts_on <= ? AND ends_on >= ?
           AND (weekdays_mask & ?) <> 0
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(establishment_id)
    .bind(&iso)
    .bind(&iso)
    .bind(bit)
    .fetch_optional(executor)
    .await?)
}

pub async fn get_campaign<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    campaign_id: &str,
) -> AppResult<Option<LoyaltyCampaignRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, name, kind, multiplier_bps, bonus_points,
                starts_on, ends_on, weekdays_mask, is_active, created_at, updated_at
         FROM loyalty_campaigns WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(campaign_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn insert_campaign_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewCampaign<'_>,
) -> AppResult<String> {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO loyalty_campaigns (
            id, establishment_id, name, kind, multiplier_bps, bonus_points,
            starts_on, ends_on, weekdays_mask, is_active, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(&id)
    .bind(input.establishment_id)
    .bind(input.name)
    .bind(input.kind)
    .bind(input.multiplier_bps)
    .bind(input.bonus_points)
    .bind(input.starts_on)
    .bind(input.ends_on)
    .bind(input.weekdays_mask)
    .bind(input.now)
    .bind(input.now)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

pub async fn toggle_campaign_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    campaign_id: &str,
    now: &str,
) -> AppResult<()> {
    let res = sqlx::query(
        "UPDATE loyalty_campaigns SET is_active = 1 - is_active, updated_at = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(campaign_id)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() != 1 {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}
