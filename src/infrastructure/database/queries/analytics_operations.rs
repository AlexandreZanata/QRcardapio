//! Persistence for `analytics_duration_aggregates`, `analytics_cash_sessions`, and the
//! live daily slices read by overview alerts and the 7-day forecast.

use chrono::NaiveDate;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection, SqliteExecutor, Transaction};

use crate::application::pos::session_facts::ClosedSessionFacts;
use crate::domain::analytics::Bucket;
use crate::domain::analytics::insights::DaySnapshot;
use crate::domain::analytics::operations::{CashDifferenceTotals, DurationKind, DurationSummary};
use crate::domain::analytics::period::Period;
use crate::error::AppResult;

type Tx<'a, 'c> = &'a mut Transaction<'c, Sqlite>;

pub async fn add_duration_in(
    tx: Tx<'_, '_>,
    establishment_id: &str,
    bucket: Bucket,
    kind: DurationKind,
    subject_id: &str,
    seconds: i64,
) -> AppResult<()> {
    let s = DurationSummary::from_sample(seconds);
    sqlx::query(
        "INSERT INTO analytics_duration_aggregates (
            establishment_id, local_date, hour, kind, subject_id,
            samples, total_seconds, max_seconds, b_le_15m, b_15_30m, b_30_45m, b_gt_45m
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, local_date, hour, kind, subject_id) DO UPDATE SET
            samples = samples + excluded.samples,
            total_seconds = total_seconds + excluded.total_seconds,
            max_seconds = MAX(max_seconds, excluded.max_seconds),
            b_le_15m = b_le_15m + excluded.b_le_15m,
            b_15_30m = b_15_30m + excluded.b_15_30m,
            b_30_45m = b_30_45m + excluded.b_30_45m,
            b_gt_45m = b_gt_45m + excluded.b_gt_45m",
    )
    .bind(establishment_id)
    .bind(bucket.date)
    .bind(bucket.hour)
    .bind(kind.as_str())
    .bind(subject_id)
    .bind(s.samples)
    .bind(s.total_seconds)
    .bind(s.max_seconds)
    .bind(s.b_le_15m)
    .bind(s.b_15_30m)
    .bind(s.b_30_45m)
    .bind(s.b_gt_45m)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn record_cash_session_in(
    tx: Tx<'_, '_>,
    establishment_id: &str,
    business_date: NaiveDate,
    facts: &ClosedSessionFacts,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_cash_sessions (
            establishment_id, cash_session_id, business_date, cash_register_id,
            opened_at, closed_at,
            expected_cash_centavos, counted_cash_centavos, difference_cash_centavos,
            expected_pix_centavos, counted_pix_centavos, difference_pix_centavos,
            expected_card_centavos, counted_card_centavos, difference_card_centavos,
            sales_count, gross_sales_centavos, discount_total_centavos, refunds_total_centavos
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, cash_session_id) DO NOTHING",
    )
    .bind(establishment_id)
    .bind(&facts.cash_session_id)
    .bind(business_date)
    .bind(&facts.cash_register_id)
    .bind(&facts.opened_at)
    .bind(&facts.closed_at)
    .bind(facts.expected_cash_centavos)
    .bind(facts.counted_cash_centavos)
    .bind(facts.difference_cash_centavos)
    .bind(facts.expected_pix_centavos)
    .bind(facts.counted_pix_centavos)
    .bind(facts.difference_pix_centavos)
    .bind(facts.expected_card_centavos)
    .bind(facts.counted_card_centavos)
    .bind(facts.difference_card_centavos)
    .bind(facts.sales_count)
    .bind(facts.gross_sales_centavos)
    .bind(facts.discount_total_centavos)
    .bind(facts.refunds_total_centavos)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Clears timing and cash session aggregates and rewinds the `analytics.operations` consumer.
/// Goals, imports and menu views are never touched.
pub async fn reset_operations_in(tx: Tx<'_, '_>, consumer: &str) -> AppResult<()> {
    for statement in [
        "DELETE FROM analytics_duration_aggregates",
        "DELETE FROM analytics_cash_sessions",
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

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DurationKindRow {
    pub kind: String,
    pub samples: i64,
    pub total_seconds: i64,
    pub max_seconds: i64,
    pub b_le_15m: i64,
    pub b_15_30m: i64,
    pub b_30_45m: i64,
    pub b_gt_45m: i64,
}

impl DurationKindRow {
    pub fn summary(&self) -> DurationSummary {
        DurationSummary {
            samples: self.samples,
            total_seconds: self.total_seconds,
            max_seconds: self.max_seconds,
            b_le_15m: self.b_le_15m,
            b_15_30m: self.b_15_30m,
            b_30_45m: self.b_30_45m,
            b_gt_45m: self.b_gt_45m,
        }
    }
}

pub async fn durations_by_kind(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    period: Period,
) -> AppResult<Vec<DurationKindRow>> {
    Ok(sqlx::query_as(
        "SELECT kind,
                SUM(samples) AS samples,
                SUM(total_seconds) AS total_seconds,
                MAX(max_seconds) AS max_seconds,
                SUM(b_le_15m) AS b_le_15m,
                SUM(b_15_30m) AS b_15_30m,
                SUM(b_30_45m) AS b_30_45m,
                SUM(b_gt_45m) AS b_gt_45m
         FROM analytics_duration_aggregates
         WHERE establishment_id = ? AND local_date BETWEEN ? AND ?
         GROUP BY kind",
    )
    .bind(establishment_id)
    .bind(period.from)
    .bind(period.to)
    .fetch_all(conn)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DurationSubjectRow {
    pub subject_id: String,
    pub samples: i64,
    pub total_seconds: i64,
    pub max_seconds: i64,
    pub b_le_15m: i64,
    pub b_15_30m: i64,
    pub b_30_45m: i64,
    pub b_gt_45m: i64,
}

impl DurationSubjectRow {
    pub fn summary(&self) -> DurationSummary {
        DurationSummary {
            samples: self.samples,
            total_seconds: self.total_seconds,
            max_seconds: self.max_seconds,
            b_le_15m: self.b_le_15m,
            b_15_30m: self.b_15_30m,
            b_30_45m: self.b_30_45m,
            b_gt_45m: self.b_gt_45m,
        }
    }
}

pub async fn durations_by_subject(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    period: Period,
    kind: DurationKind,
) -> AppResult<Vec<DurationSubjectRow>> {
    Ok(sqlx::query_as(
        "SELECT subject_id,
                SUM(samples) AS samples,
                SUM(total_seconds) AS total_seconds,
                MAX(max_seconds) AS max_seconds,
                SUM(b_le_15m) AS b_le_15m,
                SUM(b_15_30m) AS b_15_30m,
                SUM(b_30_45m) AS b_30_45m,
                SUM(b_gt_45m) AS b_gt_45m
         FROM analytics_duration_aggregates
         WHERE establishment_id = ? AND local_date BETWEEN ? AND ?
           AND kind = ? AND subject_id <> ''
         GROUP BY subject_id",
    )
    .bind(establishment_id)
    .bind(period.from)
    .bind(period.to)
    .bind(kind.as_str())
    .fetch_all(conn)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DurationWeekdayHourRow {
    /// 0 is Sunday.
    pub sunday_first_weekday: i64,
    pub hour: i64,
    pub samples: i64,
    pub total_seconds: i64,
}

pub async fn duration_weekday_hours(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    period: Period,
    kind: DurationKind,
) -> AppResult<Vec<DurationWeekdayHourRow>> {
    Ok(sqlx::query_as(
        "SELECT CAST(strftime('%w', local_date) AS INTEGER) AS sunday_first_weekday,
                hour,
                SUM(samples) AS samples,
                SUM(total_seconds) AS total_seconds
         FROM analytics_duration_aggregates
         WHERE establishment_id = ? AND local_date BETWEEN ? AND ? AND kind = ?
         GROUP BY 1, hour HAVING SUM(samples) > 0",
    )
    .bind(establishment_id)
    .bind(period.from)
    .bind(period.to)
    .bind(kind.as_str())
    .fetch_all(conn)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CashSessionRow {
    pub cash_session_id: String,
    pub business_date: String,
    pub cash_register_id: String,
    pub opened_at: String,
    pub closed_at: String,
    pub expected_cash_centavos: i64,
    pub counted_cash_centavos: i64,
    pub difference_cash_centavos: i64,
    pub expected_pix_centavos: i64,
    pub counted_pix_centavos: i64,
    pub difference_pix_centavos: i64,
    pub expected_card_centavos: i64,
    pub counted_card_centavos: i64,
    pub difference_card_centavos: i64,
    pub sales_count: i64,
    pub gross_sales_centavos: i64,
    pub discount_total_centavos: i64,
    pub refunds_total_centavos: i64,
}

pub async fn cash_sessions(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    period: Period,
    limit: i64,
) -> AppResult<Vec<CashSessionRow>> {
    Ok(sqlx::query_as(
        "SELECT cash_session_id, business_date, cash_register_id, opened_at, closed_at,
                expected_cash_centavos, counted_cash_centavos, difference_cash_centavos,
                expected_pix_centavos, counted_pix_centavos, difference_pix_centavos,
                expected_card_centavos, counted_card_centavos, difference_card_centavos,
                sales_count, gross_sales_centavos, discount_total_centavos, refunds_total_centavos
         FROM analytics_cash_sessions
         WHERE establishment_id = ? AND business_date BETWEEN ? AND ?
         ORDER BY business_date DESC, cash_session_id DESC
         LIMIT ?",
    )
    .bind(establishment_id)
    .bind(period.from)
    .bind(period.to)
    .bind(limit)
    .fetch_all(conn)
    .await?)
}

pub async fn cash_difference_totals(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    period: Period,
) -> AppResult<CashDifferenceTotals> {
    let (cash_centavos, pix_centavos, card_centavos): (i64, i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(difference_cash_centavos), 0),
                COALESCE(SUM(difference_pix_centavos), 0),
                COALESCE(SUM(difference_card_centavos), 0)
         FROM analytics_cash_sessions
         WHERE establishment_id = ? AND business_date BETWEEN ? AND ?",
    )
    .bind(establishment_id)
    .bind(period.from)
    .bind(period.to)
    .fetch_one(conn)
    .await?;
    Ok(CashDifferenceTotals {
        cash_centavos,
        pix_centavos,
        card_centavos,
    })
}

pub async fn station_prep_for_date<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    date: NaiveDate,
) -> AppResult<Vec<(String, i64, i64)>> {
    Ok(sqlx::query_as(
        "SELECT subject_id, SUM(samples) AS samples, SUM(total_seconds) AS total_seconds
         FROM analytics_duration_aggregates
         WHERE establishment_id = ? AND local_date = ?
           AND kind = 'ticket_prep' AND subject_id <> ''
         GROUP BY subject_id",
    )
    .bind(establishment_id)
    .bind(date)
    .fetch_all(executor)
    .await?)
}

pub async fn first_live_date<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Option<NaiveDate>> {
    Ok(sqlx::query_scalar(
        "SELECT MIN(local_date) FROM analytics_daily_aggregates
         WHERE establishment_id = ? AND source = 'live'",
    )
    .bind(establishment_id)
    .fetch_one(executor)
    .await?)
}

pub async fn live_daily_for_dates<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    dates: &[NaiveDate],
) -> AppResult<Vec<(NaiveDate, DaySnapshot)>> {
    if dates.is_empty() {
        return Ok(Vec::new());
    }
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT local_date, orders_created, orders_rejected,
                gross_centavos - refunded_centavos AS net_centavos
         FROM analytics_daily_aggregates
         WHERE establishment_id = ",
    );
    qb.push_bind(establishment_id);
    qb.push(" AND source = 'live' AND local_date IN (");
    let mut sep = qb.separated(", ");
    for date in dates {
        sep.push_bind(*date);
    }
    sep.push_unseparated(")");
    let rows: Vec<(NaiveDate, i64, i64, i64)> = qb.build_query_as().fetch_all(executor).await?;
    Ok(rows
        .into_iter()
        .map(|(d, orders_created, orders_rejected, net_centavos)| {
            (
                d,
                DaySnapshot {
                    orders_created,
                    orders_rejected,
                    net_centavos,
                },
            )
        })
        .collect())
}
