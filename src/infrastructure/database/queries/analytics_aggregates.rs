//! Aggregate writes of the `analytics` consumer. Every function runs in the dispatcher
//! transaction, so increments and the event receipt commit together.

use chrono::NaiveDate;
use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::domain::analytics::metrics::Sales;
use crate::domain::analytics::{Bucket, Source};
use crate::error::AppResult;

type Tx<'a, 'c> = &'a mut Transaction<'c, Sqlite>;

pub async fn time_zone<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT time_zone FROM commercial_settings WHERE establishment_id = ?")
            .bind(establishment_id)
            .fetch_optional(executor)
            .await?,
    )
}

/// Adds live sales to the daily and channel aggregates of `date`.
pub async fn add_sales_in(
    tx: Tx<'_, '_>,
    establishment_id: &str,
    date: NaiveDate,
    channel: &str,
    payment_method: &str,
    sales: &Sales,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (
            establishment_id, local_date, source, orders_created, orders_completed,
            orders_cancelled, orders_rejected, gross_centavos, refunded_centavos
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, local_date, source) DO UPDATE SET
            orders_created = orders_created + excluded.orders_created,
            orders_completed = orders_completed + excluded.orders_completed,
            orders_cancelled = orders_cancelled + excluded.orders_cancelled,
            orders_rejected = orders_rejected + excluded.orders_rejected,
            gross_centavos = gross_centavos + excluded.gross_centavos,
            refunded_centavos = refunded_centavos + excluded.refunded_centavos",
    )
    .bind(establishment_id)
    .bind(date)
    .bind(Source::Live.as_str())
    .bind(sales.orders_created)
    .bind(sales.orders_completed)
    .bind(sales.orders_cancelled)
    .bind(sales.orders_rejected)
    .bind(sales.gross_centavos)
    .bind(sales.refunded_centavos)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO analytics_channel_aggregates (
            establishment_id, local_date, channel, payment_method, source, orders_created,
            orders_completed, orders_cancelled, orders_rejected, gross_centavos, refunded_centavos
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, local_date, channel, payment_method, source) DO UPDATE SET
            orders_created = orders_created + excluded.orders_created,
            orders_completed = orders_completed + excluded.orders_completed,
            orders_cancelled = orders_cancelled + excluded.orders_cancelled,
            orders_rejected = orders_rejected + excluded.orders_rejected,
            gross_centavos = gross_centavos + excluded.gross_centavos,
            refunded_centavos = refunded_centavos + excluded.refunded_centavos",
    )
    .bind(establishment_id)
    .bind(date)
    .bind(channel)
    .bind(payment_method)
    .bind(Source::Live.as_str())
    .bind(sales.orders_created)
    .bind(sales.orders_completed)
    .bind(sales.orders_cancelled)
    .bind(sales.orders_rejected)
    .bind(sales.gross_centavos)
    .bind(sales.refunded_centavos)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn add_hourly_in(
    tx: Tx<'_, '_>,
    establishment_id: &str,
    bucket: Bucket,
    orders_created: i64,
    gross_centavos: i64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_hourly_aggregates (
            establishment_id, local_date, hour, source, orders_created, gross_centavos
         ) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, local_date, hour, source) DO UPDATE SET
            orders_created = orders_created + excluded.orders_created,
            gross_centavos = gross_centavos + excluded.gross_centavos",
    )
    .bind(establishment_id)
    .bind(bucket.date)
    .bind(bucket.hour)
    .bind(Source::Live.as_str())
    .bind(orders_created)
    .bind(gross_centavos)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The newest label wins, so a renamed product keeps one ranking row.
pub async fn add_product_in(
    tx: Tx<'_, '_>,
    establishment_id: &str,
    date: NaiveDate,
    product_key: &str,
    label: &str,
    quantity: i64,
    gross_centavos: i64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_product_aggregates (
            establishment_id, local_date, product_key, source, product_label, quantity,
            gross_centavos
         ) VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, local_date, product_key, source) DO UPDATE SET
            product_label = excluded.product_label,
            quantity = quantity + excluded.quantity,
            gross_centavos = gross_centavos + excluded.gross_centavos",
    )
    .bind(establishment_id)
    .bind(date)
    .bind(product_key)
    .bind(Source::Live.as_str())
    .bind(label)
    .bind(quantity)
    .bind(gross_centavos)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn add_points_in(
    tx: Tx<'_, '_>,
    establishment_id: &str,
    date: NaiveDate,
    granted: i64,
    reversed: i64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (
            establishment_id, local_date, source, points_granted, points_reversed
         ) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, local_date, source) DO UPDATE SET
            points_granted = points_granted + excluded.points_granted,
            points_reversed = points_reversed + excluded.points_reversed",
    )
    .bind(establishment_id)
    .bind(date)
    .bind(Source::Live.as_str())
    .bind(granted)
    .bind(reversed)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn record_publication_in(
    tx: Tx<'_, '_>,
    establishment_id: &str,
    channel: &str,
    publication_version: i64,
    local_date: NaiveDate,
    published_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_publications (
            establishment_id, channel, publication_version, local_date, published_at
         ) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, channel, publication_version) DO NOTHING",
    )
    .bind(establishment_id)
    .bind(channel)
    .bind(publication_version)
    .bind(local_date)
    .bind(published_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Forgets everything derived from events and rewinds `consumer`, so the dispatcher replays
/// the whole outbox. Imports and menu views have no event source and stay.
pub async fn reset_live_in(tx: Tx<'_, '_>, consumer: &str) -> AppResult<()> {
    for statement in [
        "DELETE FROM analytics_daily_aggregates WHERE source = 'live'",
        "DELETE FROM analytics_hourly_aggregates WHERE source = 'live'",
        "DELETE FROM analytics_channel_aggregates WHERE source = 'live'",
        "DELETE FROM analytics_product_aggregates WHERE source = 'live'",
        "DELETE FROM analytics_publications",
    ] {
        sqlx::query(statement).execute(&mut **tx).await?;
    }
    for statement in [
        "DELETE FROM event_consumer_receipts WHERE consumer = ?",
        "DELETE FROM event_consumer_failures WHERE consumer = ?",
        "DELETE FROM event_consumer_checkpoints WHERE consumer = ?",
    ] {
        sqlx::query(statement)
            .bind(consumer)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}
