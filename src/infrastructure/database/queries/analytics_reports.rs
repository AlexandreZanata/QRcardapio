//! Reads of the advanced report. Only pre-aggregated rows, always scoped by establishment.

use chrono::NaiveDate;
use sqlx::sqlite::SqliteRow;
use sqlx::{FromRow, Row, SqliteConnection, SqliteExecutor};

use crate::domain::analytics::SourceFilter;
use crate::domain::analytics::metrics::Sales;
use crate::domain::analytics::period::Period;
use crate::error::AppResult;

/// Establishment, period and source shared by every report query.
#[derive(Debug, Clone, Copy)]
pub struct Scope<'a> {
    pub establishment_id: &'a str,
    pub period: Period,
    pub source: SourceFilter,
}

impl<'r> FromRow<'r, SqliteRow> for Sales {
    fn from_row(row: &'r SqliteRow) -> sqlx::Result<Self> {
        Ok(Self {
            orders_created: row.try_get("orders_created")?,
            orders_completed: row.try_get("orders_completed")?,
            orders_cancelled: row.try_get("orders_cancelled")?,
            orders_rejected: row.try_get("orders_rejected")?,
            gross_centavos: row.try_get("gross_centavos")?,
            refunded_centavos: row.try_get("refunded_centavos")?,
        })
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DailyRow {
    pub local_date: NaiveDate,
    #[sqlx(flatten)]
    pub sales: Sales,
    pub points_granted: i64,
    pub points_reversed: i64,
}

macro_rules! sales_columns {
    () => {
        "SUM(orders_created) AS orders_created, SUM(orders_completed) AS orders_completed,
         SUM(orders_cancelled) AS orders_cancelled, SUM(orders_rejected) AS orders_rejected,
         SUM(gross_centavos) AS gross_centavos, SUM(refunded_centavos) AS refunded_centavos"
    };
}

macro_rules! in_scope {
    () => {
        " WHERE establishment_id = ?1 AND local_date BETWEEN ?2 AND ?3
          AND (?4 = 'all' OR source = ?4) "
    };
}

macro_rules! bind_scope {
    ($query:expr, $scope:expr) => {
        $query
            .bind($scope.establishment_id)
            .bind($scope.period.from)
            .bind($scope.period.to)
            .bind($scope.source.as_str())
    };
}

/// Days without activity have no row.
pub async fn daily(conn: &mut SqliteConnection, scope: Scope<'_>) -> AppResult<Vec<DailyRow>> {
    let query = sqlx::query_as(concat!(
        "SELECT local_date, ",
        sales_columns!(),
        ", SUM(points_granted) AS points_granted, SUM(points_reversed) AS points_reversed
         FROM analytics_daily_aggregates",
        in_scope!(),
        "GROUP BY local_date ORDER BY local_date"
    ));
    Ok(bind_scope!(query, scope).fetch_all(conn).await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ChannelRow {
    pub channel: String,
    pub payment_method: String,
    #[sqlx(flatten)]
    pub sales: Sales,
}

pub async fn channels(conn: &mut SqliteConnection, scope: Scope<'_>) -> AppResult<Vec<ChannelRow>> {
    let query = sqlx::query_as(concat!(
        "SELECT channel, payment_method, ",
        sales_columns!(),
        " FROM analytics_channel_aggregates",
        in_scope!(),
        "GROUP BY channel, payment_method ORDER BY channel, payment_method"
    ));
    Ok(bind_scope!(query, scope).fetch_all(conn).await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WeekdayHourRow {
    /// 0 is Sunday.
    pub sunday_first_weekday: i64,
    pub hour: i64,
    pub orders_created: i64,
}

pub async fn weekday_hours(
    conn: &mut SqliteConnection,
    scope: Scope<'_>,
) -> AppResult<Vec<WeekdayHourRow>> {
    let query = sqlx::query_as(concat!(
        "SELECT CAST(strftime('%w', local_date) AS INTEGER) AS sunday_first_weekday, hour,
                SUM(orders_created) AS orders_created
         FROM analytics_hourly_aggregates",
        in_scope!(),
        "GROUP BY 1, hour HAVING SUM(orders_created) > 0"
    ));
    Ok(bind_scope!(query, scope).fetch_all(conn).await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProductRow {
    pub product_label: String,
    pub quantity: i64,
    pub gross_centavos: i64,
    /// Products sold in the whole scope, not only in this page.
    pub products: i64,
}

/// Best sellers by revenue. `MAX(local_date)` makes SQLite take the label of the newest row.
pub async fn products(
    conn: &mut SqliteConnection,
    scope: Scope<'_>,
    limit: i64,
) -> AppResult<Vec<ProductRow>> {
    let query = sqlx::query_as(concat!(
        "SELECT product_label, quantity, gross_centavos, COUNT(*) OVER () AS products
         FROM (
            SELECT product_key, product_label, MAX(local_date), SUM(quantity) AS quantity,
                   SUM(gross_centavos) AS gross_centavos
            FROM analytics_product_aggregates",
        in_scope!(),
        "   GROUP BY source, product_key
         ) ORDER BY gross_centavos DESC, quantity DESC, product_key LIMIT ?5"
    ));
    Ok(bind_scope!(query, scope)
        .bind(limit)
        .fetch_all(conn)
        .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct HourlyRow {
    pub local_date: NaiveDate,
    pub hour: i64,
    pub orders_created: i64,
    pub gross_centavos: i64,
}

pub async fn hourly(conn: &mut SqliteConnection, scope: Scope<'_>) -> AppResult<Vec<HourlyRow>> {
    let query = sqlx::query_as(concat!(
        "SELECT local_date, hour, SUM(orders_created) AS orders_created,
                SUM(gross_centavos) AS gross_centavos
         FROM analytics_hourly_aggregates",
        in_scope!(),
        "GROUP BY local_date, hour ORDER BY local_date, hour"
    ));
    Ok(bind_scope!(query, scope).fetch_all(conn).await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PublicationRow {
    pub channel: String,
    pub publication_version: i64,
    pub local_date: NaiveDate,
}

/// Newest publications of the period.
pub async fn publications(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    period: Period,
    limit: i64,
) -> AppResult<Vec<PublicationRow>> {
    Ok(sqlx::query_as(
        "SELECT channel, publication_version, local_date FROM analytics_publications
         WHERE establishment_id = ? AND local_date BETWEEN ? AND ?
         ORDER BY published_at DESC, channel, publication_version DESC LIMIT ?",
    )
    .bind(establishment_id)
    .bind(period.from)
    .bind(period.to)
    .bind(limit)
    .fetch_all(conn)
    .await?)
}

pub async fn menu_views(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    period: Period,
) -> AppResult<Vec<(NaiveDate, i64)>> {
    Ok(sqlx::query_as(
        "SELECT local_date, SUM(views) FROM analytics_menu_views
         WHERE establishment_id = ? AND local_date BETWEEN ? AND ?
         GROUP BY local_date ORDER BY local_date",
    )
    .bind(establishment_id)
    .bind(period.from)
    .bind(period.to)
    .fetch_all(conn)
    .await?)
}

/// Whether the establishment has any live or imported sales, in this order.
pub async fn sources<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<(bool, bool)> {
    Ok(sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM analytics_daily_aggregates
                        WHERE establishment_id = ?1 AND source = 'live'),
                EXISTS (SELECT 1 FROM analytics_import_jobs
                        WHERE establishment_id = ?1 AND status = 'applied')",
    )
    .bind(establishment_id)
    .fetch_one(executor)
    .await?)
}
