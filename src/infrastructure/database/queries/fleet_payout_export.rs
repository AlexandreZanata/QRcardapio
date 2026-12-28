//! Read-only SQLite queries for QR Fleet payout period filtering, per-courier totals, and CSV export.

use sqlx::SqlitePool;

use crate::domain::fleet::dispatch::MAX_PAYOUT_EXPORT_ROWS;
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PayoutPeriodTotalRow {
    pub courier_id: String,
    pub display_name: String,
    pub fees_centavos: i64,
    pub adjustments_centavos: i64,
    pub settlements_centavos: i64,
    pub reversals_centavos: i64,
    pub net_centavos: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PayoutExportRow {
    pub entry_id: String,
    pub created_at: String,
    pub courier_id: String,
    pub courier_name: String,
    pub kind: String,
    pub amount_centavos: i64,
    pub delivery_id: Option<String>,
    pub order_number: Option<i64>,
    pub external_reference: String,
    pub reverses_entry_id: Option<String>,
    pub note: String,
}

pub async fn list_period_totals(
    pool: &SqlitePool,
    establishment_id: &str,
    from_utc: Option<&str>,
    to_utc_exclusive: Option<&str>,
    courier_id: Option<&str>,
) -> AppResult<Vec<PayoutPeriodTotalRow>> {
    Ok(sqlx::query_as(
        "SELECT c.id AS courier_id,
                c.display_name,
                COALESCE(SUM(CASE WHEN p.kind = 'delivery_fee' THEN p.amount_centavos ELSE 0 END), 0) AS fees_centavos,
                COALESCE(SUM(CASE WHEN p.kind = 'adjustment' THEN p.amount_centavos ELSE 0 END), 0) AS adjustments_centavos,
                COALESCE(SUM(CASE WHEN p.kind = 'settlement' THEN p.amount_centavos ELSE 0 END), 0) AS settlements_centavos,
                COALESCE(SUM(CASE WHEN p.kind = 'reversal' THEN p.amount_centavos ELSE 0 END), 0) AS reversals_centavos,
                COALESCE(SUM(p.amount_centavos), 0) AS net_centavos
         FROM fleet_couriers c
         LEFT JOIN fleet_courier_payout_entries p
           ON p.establishment_id = c.establishment_id
          AND p.courier_id = c.id
          AND (?2 IS NULL OR strftime('%Y-%m-%dT%H:%M:%S', p.created_at) >= ?2)
          AND (?3 IS NULL OR strftime('%Y-%m-%dT%H:%M:%S', p.created_at) < ?3)
         WHERE c.establishment_id = ?1
           AND (?4 IS NULL OR c.id = ?4)
         GROUP BY c.id, c.display_name
         ORDER BY c.display_name ASC",
    )
    .bind(establishment_id)
    .bind(from_utc)
    .bind(to_utc_exclusive)
    .bind(courier_id)
    .fetch_all(pool)
    .await?)
}

pub async fn list_filtered_entries(
    pool: &SqlitePool,
    establishment_id: &str,
    from_utc: Option<&str>,
    to_utc_exclusive: Option<&str>,
    courier_id: Option<&str>,
    limit: i64,
) -> AppResult<Vec<PayoutExportRow>> {
    Ok(sqlx::query_as(
        "SELECT p.id AS entry_id,
                p.created_at,
                p.courier_id,
                c.display_name AS courier_name,
                p.kind,
                p.amount_centavos,
                p.delivery_id,
                o.order_number,
                COALESCE(d.external_reference, '') AS external_reference,
                p.reverses_entry_id,
                p.note
         FROM fleet_courier_payout_entries p
         INNER JOIN fleet_couriers c
           ON c.establishment_id = p.establishment_id AND c.id = p.courier_id
         LEFT JOIN fleet_deliveries d
           ON d.establishment_id = p.establishment_id AND d.id = p.delivery_id
         LEFT JOIN orders o
           ON o.establishment_id = d.establishment_id AND o.id = d.order_id
         WHERE p.establishment_id = ?1
           AND (?2 IS NULL OR strftime('%Y-%m-%dT%H:%M:%S', p.created_at) >= ?2)
           AND (?3 IS NULL OR strftime('%Y-%m-%dT%H:%M:%S', p.created_at) < ?3)
           AND (?4 IS NULL OR p.courier_id = ?4)
         ORDER BY p.created_at DESC, p.id DESC
         LIMIT ?5",
    )
    .bind(establishment_id)
    .bind(from_utc)
    .bind(to_utc_exclusive)
    .bind(courier_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn list_export_rows(
    pool: &SqlitePool,
    establishment_id: &str,
    from_utc: Option<&str>,
    to_utc_exclusive: Option<&str>,
    courier_id: Option<&str>,
) -> AppResult<Vec<PayoutExportRow>> {
    let rows = list_filtered_entries(
        pool,
        establishment_id,
        from_utc,
        to_utc_exclusive,
        courier_id,
        MAX_PAYOUT_EXPORT_ROWS + 1,
    )
    .await?;
    if rows.len() as i64 > MAX_PAYOUT_EXPORT_ROWS {
        return Err(AppError::Validation("fleet.error.export_limit"));
    }
    Ok(rows)
}
