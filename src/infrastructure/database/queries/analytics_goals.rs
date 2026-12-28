//! Persistence for monthly goals (`analytics_goals`) and live monthly actuals.

use chrono::NaiveDate;
use sqlx::{SqliteConnection, SqliteExecutor};

use crate::domain::analytics::goals::{GoalMetric, GoalMonth};
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GoalRow {
    pub month: String,
    pub metric: String,
    pub target: i64,
}

pub async fn upsert<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    month: GoalMonth,
    metric: GoalMetric,
    target: i64,
    account_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_goals (
            establishment_id, month, metric, target, updated_by, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (establishment_id, month, metric) DO UPDATE SET
            target = excluded.target,
            updated_by = excluded.updated_by,
            updated_at = excluded.updated_at",
    )
    .bind(establishment_id)
    .bind(month.as_string())
    .bind(metric.as_str())
    .bind(target)
    .bind(account_id)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn delete<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    month: GoalMonth,
    metric: GoalMetric,
) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM analytics_goals
         WHERE establishment_id = ? AND month = ? AND metric = ?",
    )
    .bind(establishment_id)
    .bind(month.as_string())
    .bind(metric.as_str())
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn list_range(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    from_month: GoalMonth,
    to_month: GoalMonth,
) -> AppResult<Vec<GoalRow>> {
    Ok(sqlx::query_as(
        "SELECT month, metric, target
         FROM analytics_goals
         WHERE establishment_id = ? AND month BETWEEN ? AND ?
         ORDER BY month DESC, metric ASC",
    )
    .bind(establishment_id)
    .bind(from_month.as_string())
    .bind(to_month.as_string())
    .fetch_all(conn)
    .await?)
}

pub async fn live_monthly_actuals(
    conn: &mut SqliteConnection,
    establishment_id: &str,
    from_date: NaiveDate,
    to_date: NaiveDate,
) -> AppResult<Vec<(String, i64, i64)>> {
    Ok(sqlx::query_as(
        "SELECT substr(local_date, 1, 7) AS month,
                COALESCE(SUM(orders_created), 0) AS orders_created,
                COALESCE(SUM(gross_centavos - refunded_centavos), 0) AS net_centavos
         FROM analytics_daily_aggregates
         WHERE establishment_id = ? AND source = 'live'
           AND local_date BETWEEN ? AND ?
         GROUP BY 1",
    )
    .bind(establishment_id)
    .bind(from_date)
    .bind(to_date)
    .fetch_all(conn)
    .await?)
}
