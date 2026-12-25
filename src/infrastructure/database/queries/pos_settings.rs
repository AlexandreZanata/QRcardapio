//! Persistence for per-establishment QR POS settings.

use sqlx::{SqliteExecutor, SqlitePool};

use crate::domain::pos::{
    DEFAULT_DISCOUNT_APPROVAL_THRESHOLD_BPS, DEFAULT_PRINTER_WIDTH,
    DEFAULT_WITHDRAWAL_APPROVAL_THRESHOLD_CENTAVOS,
};
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosSettings {
    pub establishment_id: String,
    pub discount_approval_threshold_bps: i64,
    pub withdrawal_approval_threshold_centavos: i64,
    pub default_printer_width: String,
    pub updated_at: String,
}

impl PosSettings {
    pub fn defaults(establishment_id: &str) -> Self {
        Self {
            establishment_id: establishment_id.to_owned(),
            discount_approval_threshold_bps: DEFAULT_DISCOUNT_APPROVAL_THRESHOLD_BPS,
            withdrawal_approval_threshold_centavos: DEFAULT_WITHDRAWAL_APPROVAL_THRESHOLD_CENTAVOS,
            default_printer_width: DEFAULT_PRINTER_WIDTH.to_owned(),
            updated_at: String::new(),
        }
    }
}

pub async fn get_or_default<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<PosSettings> {
    let row = sqlx::query_as::<_, PosSettings>(
        "SELECT establishment_id, discount_approval_threshold_bps,
                withdrawal_approval_threshold_centavos, default_printer_width, updated_at
         FROM pos_settings WHERE establishment_id = ?",
    )
    .bind(establishment_id)
    .fetch_optional(executor)
    .await?;
    Ok(row.unwrap_or_else(|| PosSettings::defaults(establishment_id)))
}

pub async fn upsert(
    pool: &SqlitePool,
    establishment_id: &str,
    discount_approval_threshold_bps: i64,
    withdrawal_approval_threshold_centavos: i64,
    default_printer_width: &str,
    updated_at: &str,
) -> AppResult<PosSettings> {
    Ok(sqlx::query_as(
        "INSERT INTO pos_settings (
            establishment_id, discount_approval_threshold_bps,
            withdrawal_approval_threshold_centavos, default_printer_width, updated_at
         ) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id) DO UPDATE SET
            discount_approval_threshold_bps = excluded.discount_approval_threshold_bps,
            withdrawal_approval_threshold_centavos = excluded.withdrawal_approval_threshold_centavos,
            default_printer_width = excluded.default_printer_width,
            updated_at = excluded.updated_at
         RETURNING establishment_id, discount_approval_threshold_bps,
                   withdrawal_approval_threshold_centavos, default_printer_width, updated_at",
    )
    .bind(establishment_id)
    .bind(discount_approval_threshold_bps)
    .bind(withdrawal_approval_threshold_centavos)
    .bind(default_printer_width)
    .bind(updated_at)
    .fetch_one(pool)
    .await?)
}
