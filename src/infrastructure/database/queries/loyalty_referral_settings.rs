//! SQLite queries for the referral rules of an establishment.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::domain::loyalty::referral::ReferralSettings;
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
struct SettingsRow {
    referrer_points: i64,
    referred_points: i64,
    min_order_centavos: i64,
    monthly_limit: i64,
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
