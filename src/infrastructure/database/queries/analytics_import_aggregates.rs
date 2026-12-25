//! Imported aggregates, always derived from the rows of applied imports.

use chrono::NaiveDate;
use sqlx::{Sqlite, Transaction};

use crate::domain::analytics::{NO_METHOD, UNKNOWN_CHANNEL};
use crate::error::AppResult;

/// Rebuilds the imported aggregates of a date range from the rows of applied imports, so
/// applying and reverting are exact inverses.
pub async fn rebuild_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> AppResult<()> {
    macro_rules! applied_rows {
        () => {
            " FROM analytics_import_jobs j JOIN analytics_import_rows r ON r.import_id = j.id
              WHERE j.establishment_id = ?1 AND j.status = 'applied'
                AND j.first_date <= ?3 AND j.last_date >= ?2
                AND r.local_date BETWEEN ?2 AND ?3 "
        };
    }
    // Product files count units, so they say nothing about the number of orders.
    macro_rules! orders {
        () => {
            "SUM(CASE WHEN j.kind = 'sales' THEN r.quantity ELSE 0 END)"
        };
    }
    for statement in [
        "DELETE FROM analytics_daily_aggregates
         WHERE establishment_id = ?1 AND source = 'import' AND local_date BETWEEN ?2 AND ?3",
        "DELETE FROM analytics_hourly_aggregates
         WHERE establishment_id = ?1 AND source = 'import' AND local_date BETWEEN ?2 AND ?3",
        "DELETE FROM analytics_channel_aggregates
         WHERE establishment_id = ?1 AND source = 'import' AND local_date BETWEEN ?2 AND ?3",
        "DELETE FROM analytics_product_aggregates
         WHERE establishment_id = ?1 AND source = 'import' AND local_date BETWEEN ?2 AND ?3",
        concat!(
            "INSERT INTO analytics_daily_aggregates (
                establishment_id, local_date, source, orders_created, orders_completed,
                gross_centavos
             ) SELECT ?1, r.local_date, 'import', ",
            orders!(),
            ", ",
            orders!(),
            ", SUM(r.total_centavos)",
            applied_rows!(),
            "GROUP BY r.local_date"
        ),
        concat!(
            "INSERT INTO analytics_hourly_aggregates (
                establishment_id, local_date, hour, source, orders_created, gross_centavos
             ) SELECT ?1, r.local_date, r.hour, 'import', ",
            orders!(),
            ", SUM(r.total_centavos)",
            applied_rows!(),
            "AND r.hour IS NOT NULL GROUP BY r.local_date, r.hour"
        ),
        concat!(
            "INSERT INTO analytics_product_aggregates (
                establishment_id, local_date, product_key, source, product_label, quantity,
                gross_centavos
             ) SELECT ?1, r.local_date, r.product_key, 'import', MIN(r.product_label),
                SUM(r.quantity), SUM(r.total_centavos)",
            applied_rows!(),
            "AND r.product_key IS NOT NULL GROUP BY r.local_date, r.product_key"
        ),
    ] {
        sqlx::query(statement)
            .bind(establishment_id)
            .bind(from)
            .bind(to)
            .execute(&mut **tx)
            .await?;
    }
    sqlx::query(concat!(
        "INSERT INTO analytics_channel_aggregates (
            establishment_id, local_date, channel, payment_method, source, orders_created,
            orders_completed, gross_centavos
         ) SELECT ?1, r.local_date, COALESCE(r.channel, ?4), ?5, 'import', ",
        orders!(),
        ", ",
        orders!(),
        ", SUM(r.total_centavos)",
        applied_rows!(),
        "GROUP BY r.local_date, COALESCE(r.channel, ?4)"
    ))
    .bind(establishment_id)
    .bind(from)
    .bind(to)
    .bind(UNKNOWN_CHANNEL)
    .bind(NO_METHOD)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
