//! SQLite queries for fail-closed QR Delivery coupon rules and first-order eligibility.

use std::collections::HashMap;

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::domain::delivery::coupon_rules::CouponRules;
use crate::error::AppResult;

#[derive(sqlx::FromRow)]
struct CouponRulesRow {
    coupon_id: String,
    first_order_only: i64,
    weekdays_mask: i64,
    start_minute: Option<i64>,
    end_minute: Option<i64>,
    free_delivery: i64,
    is_active: i64,
}

impl From<CouponRulesRow> for CouponRules {
    fn from(row: CouponRulesRow) -> Self {
        Self {
            first_order_only: row.first_order_only != 0,
            weekdays_mask: row.weekdays_mask,
            start_minute: row.start_minute,
            end_minute: row.end_minute,
            free_delivery: row.free_delivery != 0,
            is_active: row.is_active != 0,
        }
    }
}

pub async fn get_for_coupon_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    coupon_id: &str,
) -> AppResult<Option<CouponRules>> {
    let row: Option<CouponRulesRow> = sqlx::query_as(
        "SELECT coupon_id, first_order_only, weekdays_mask, start_minute, end_minute,
                free_delivery, is_active
         FROM delivery_coupon_rules
         WHERE establishment_id = ? AND coupon_id = ?",
    )
    .bind(est_id)
    .bind(coupon_id)
    .fetch_optional(executor)
    .await?;
    Ok(row.map(CouponRules::from))
}

pub async fn map_for_establishment<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<HashMap<String, CouponRules>> {
    let rows: Vec<CouponRulesRow> = sqlx::query_as(
        "SELECT coupon_id, first_order_only, weekdays_mask, start_minute, end_minute,
                free_delivery, is_active
         FROM delivery_coupon_rules
         WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_all(executor)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.coupon_id.clone(), CouponRules::from(row)))
        .collect())
}

pub async fn upsert_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    coupon_id: &str,
    rules: &CouponRules,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO delivery_coupon_rules (
            coupon_id, establishment_id, first_order_only, weekdays_mask,
            start_minute, end_minute, free_delivery, is_active, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (coupon_id) DO UPDATE SET
            first_order_only = excluded.first_order_only,
            weekdays_mask = excluded.weekdays_mask,
            start_minute = excluded.start_minute,
            end_minute = excluded.end_minute,
            free_delivery = excluded.free_delivery,
            is_active = excluded.is_active,
            updated_at = excluded.updated_at
         WHERE delivery_coupon_rules.establishment_id = excluded.establishment_id",
    )
    .bind(coupon_id)
    .bind(est_id)
    .bind(i64::from(rules.first_order_only))
    .bind(rules.weekdays_mask)
    .bind(rules.start_minute)
    .bind(rules.end_minute)
    .bind(i64::from(rules.free_delivery))
    .bind(i64::from(rules.is_active))
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn delete_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    coupon_id: &str,
) -> AppResult<()> {
    sqlx::query("DELETE FROM delivery_coupon_rules WHERE establishment_id = ? AND coupon_id = ?")
        .bind(est_id)
        .bind(coupon_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// True when the phone number already has a storefront order that is neither rejected nor cancelled.
pub async fn has_prior_order_by_phone_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    phone_e164: &str,
) -> AppResult<bool> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1
             FROM orders o
             JOIN order_customers oc
               ON oc.establishment_id = o.establishment_id AND oc.order_id = o.id
             JOIN customers c
               ON c.establishment_id = oc.establishment_id AND c.id = oc.customer_id
             WHERE o.establishment_id = ?
               AND o.catalog_channel = 'storefront'
               AND o.channel IN ('delivery', 'pickup')
               AND c.phone_e164 = ?
               AND o.state NOT IN ('rejected', 'cancelled')
         )",
    )
    .bind(est_id)
    .bind(phone_e164)
    .fetch_one(executor)
    .await?;
    Ok(exists != 0)
}
