//! Save, remove and load monthly goals with live progress for the current month and the
//! previous six months.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::SqlitePool;

use crate::domain::analytics::goals::{GoalMetric, GoalMonth, GoalProgress, PREVIOUS_GOAL_MONTHS};
use crate::error::AppResult;
use crate::infrastructure::database::queries::analytics_goals as queries;

#[derive(Debug, Clone)]
pub struct GoalCard {
    pub metric: GoalMetric,
    pub target: Option<i64>,
    pub actual: i64,
    pub progress: Option<GoalProgress>,
}

#[derive(Debug, Clone)]
pub struct PastGoalRow {
    pub month: String,
    pub metric: GoalMetric,
    pub progress: GoalProgress,
}

#[derive(Debug, Clone)]
pub struct GoalsReport {
    pub month: GoalMonth,
    pub current: [GoalCard; 2],
    pub history: Vec<PastGoalRow>,
}

pub async fn save(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    month: GoalMonth,
    net_sales_target: Option<i64>,
    orders_target: Option<i64>,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let mut tx = crate::infrastructure::database::begin_immediate(pool).await?;
    let now_str = now.to_rfc3339();
    for (metric, target) in [
        (GoalMetric::NetSales, net_sales_target),
        (GoalMetric::Orders, orders_target),
    ] {
        match target {
            Some(value) => {
                queries::upsert(
                    &mut *tx,
                    establishment_id,
                    month,
                    metric,
                    value,
                    account_id,
                    &now_str,
                )
                .await?;
            }
            None => {
                queries::delete(&mut *tx, establishment_id, month, metric).await?;
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

pub async fn load(
    pool: &SqlitePool,
    establishment_id: &str,
    today: NaiveDate,
) -> AppResult<GoalsReport> {
    let current_month = GoalMonth::from_date(today);
    let previous = current_month.previous_months(PREVIOUS_GOAL_MONTHS);
    let oldest = previous.last().copied().unwrap_or(current_month);

    let mut tx = pool.begin().await?;
    let rows = queries::list_range(&mut tx, establishment_id, oldest, current_month).await?;
    let actuals_rows = queries::live_monthly_actuals(
        &mut tx,
        establishment_id,
        oldest.first_day(),
        current_month.period().to,
    )
    .await?;

    let mut targets: HashMap<(String, GoalMetric), i64> = HashMap::new();
    for row in rows {
        if let Some(metric) = GoalMetric::parse(&row.metric) {
            targets.insert((row.month, metric), row.target);
        }
    }
    let mut actuals: HashMap<String, (i64, i64)> = HashMap::new();
    for (month, orders, net) in actuals_rows {
        actuals.insert(month, (net, orders));
    }

    let current_key = current_month.as_string();
    let (cur_net, cur_orders) = actuals.get(&current_key).copied().unwrap_or((0, 0));
    let build_card = |metric: GoalMetric, actual: i64| {
        let target = targets.get(&(current_key.clone(), metric)).copied();
        let progress = target.map(|t| GoalProgress::compute(current_month, today, t, actual));
        GoalCard {
            metric,
            target,
            actual,
            progress,
        }
    };
    let current = [
        build_card(GoalMetric::NetSales, cur_net),
        build_card(GoalMetric::Orders, cur_orders),
    ];

    let mut history = Vec::new();
    for month in previous {
        let key = month.as_string();
        let (net, orders) = actuals.get(&key).copied().unwrap_or((0, 0));
        for (metric, actual) in [(GoalMetric::NetSales, net), (GoalMetric::Orders, orders)] {
            if let Some(target) = targets.get(&(key.clone(), metric)).copied() {
                history.push(PastGoalRow {
                    month: key.clone(),
                    metric,
                    progress: GoalProgress::compute(month, today, target, actual),
                });
            }
        }
    }

    Ok(GoalsReport {
        month: current_month,
        current,
        history,
    })
}
