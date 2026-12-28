//! Monthly sales and order goals for QR Analytics. Integer math only.

use chrono::{Datelike, NaiveDate};

use super::metrics::ratio_bps;
use super::period::Period;
use crate::domain::product::parse_price_centavos;
use crate::error::{AppError, AppResult};

pub const MAX_GOAL_ORDERS: i64 = 1_000_000;
pub const PREVIOUS_GOAL_MONTHS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GoalMetric {
    NetSales,
    Orders,
}

impl GoalMetric {
    pub const ALL: [Self; 2] = [Self::NetSales, Self::Orders];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NetSales => "net_sales",
            Self::Orders => "orders",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|metric| metric.as_str() == raw)
    }
}

/// Validated `YYYY-MM` calendar month in the establishment's local time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GoalMonth {
    year: i32,
    month: u32,
}

impl GoalMonth {
    pub fn from_date(date: NaiveDate) -> Self {
        Self {
            year: date.year(),
            month: date.month(),
        }
    }

    pub fn parse(raw: &str) -> AppResult<Self> {
        let trimmed = raw.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() != 7 || bytes[4] != b'-' {
            return Err(AppError::Validation("analytics.error.invalid_goal_month"));
        }
        let year: i32 = trimmed[0..4]
            .parse()
            .map_err(|_| AppError::Validation("analytics.error.invalid_goal_month"))?;
        let month: u32 = trimmed[5..7]
            .parse()
            .map_err(|_| AppError::Validation("analytics.error.invalid_goal_month"))?;
        if !(2000..=2100).contains(&year) || !(1..=12).contains(&month) {
            return Err(AppError::Validation("analytics.error.invalid_goal_month"));
        }
        Ok(Self { year, month })
    }

    pub fn as_string(self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }

    pub fn first_day(self) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, 1).unwrap_or(NaiveDate::MIN)
    }

    pub fn days_in_month(self) -> u32 {
        let (next_year, next_month) = if self.month == 12 {
            (self.year + 1, 1)
        } else {
            (self.year, self.month + 1)
        };
        NaiveDate::from_ymd_opt(next_year, next_month, 1)
            .and_then(|d| d.pred_opt())
            .map_or(30, |d| d.day())
    }

    pub fn period(self) -> Period {
        let from = self.first_day();
        let to =
            NaiveDate::from_ymd_opt(self.year, self.month, self.days_in_month()).unwrap_or(from);
        Period { from, to }
    }

    pub fn prev(self) -> Self {
        if self.month == 1 {
            Self {
                year: self.year - 1,
                month: 12,
            }
        } else {
            Self {
                year: self.year,
                month: self.month - 1,
            }
        }
    }

    /// Previous `count` complete months, newest first.
    pub fn previous_months(self, count: usize) -> Vec<Self> {
        let mut out = Vec::with_capacity(count);
        let mut cursor = self;
        for _ in 0..count {
            cursor = cursor.prev();
            out.push(cursor);
        }
        out
    }

    /// Remaining calendar days including `today` when `self` is the current month.
    pub fn remaining_days_at(self, today: NaiveDate) -> i64 {
        let current = Self::from_date(today);
        if self < current {
            0
        } else if self == current {
            i64::from(self.days_in_month().saturating_sub(today.day())) + 1
        } else {
            i64::from(self.days_in_month())
        }
    }
}

/// Parses a goal target from a form field. Blank removes the goal (`Ok(None)`).
pub fn parse_goal_target(metric: GoalMetric, raw: &str) -> AppResult<Option<i64>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value = match metric {
        GoalMetric::NetSales => parse_price_centavos(trimmed)
            .map_err(|_| AppError::Validation("analytics.error.invalid_goal"))?,
        GoalMetric::Orders => {
            if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(AppError::Validation("analytics.error.invalid_goal"));
            }
            let parsed: i64 = trimmed
                .parse()
                .map_err(|_| AppError::Validation("analytics.error.invalid_goal"))?;
            if parsed > MAX_GOAL_ORDERS {
                return Err(AppError::Validation("analytics.error.invalid_goal"));
            }
            parsed
        }
    };
    if value <= 0 {
        return Err(AppError::Validation("analytics.error.invalid_goal"));
    }
    Ok(Some(value))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalProgress {
    pub target: i64,
    pub actual: i64,
    pub remaining: i64,
    /// Unclamped share of target in basis points (can be > 10_000 or negative).
    pub percent_bps: i64,
    /// Clamped to `0..=target` for `<progress>`.
    pub bar_value: i64,
    pub remaining_days: i64,
    /// Ceiling per remaining day when `remaining > 0 && remaining_days > 0`.
    pub needed_per_day: Option<i64>,
    pub met: bool,
}

impl GoalProgress {
    pub fn compute(month: GoalMonth, today: NaiveDate, target: i64, actual: i64) -> Self {
        let safe_target = target.max(1);
        let remaining = safe_target.saturating_sub(actual).max(0);
        let remaining_days = month.remaining_days_at(today);
        let needed_per_day = if remaining > 0 && remaining_days > 0 {
            let num = i128::from(remaining) + i128::from(remaining_days) - 1;
            i64::try_from(num / i128::from(remaining_days)).ok()
        } else {
            None
        };
        Self {
            target: safe_target,
            actual,
            remaining,
            percent_bps: ratio_bps(actual, safe_target).unwrap_or(0),
            bar_value: actual.clamp(0, safe_target),
            remaining_days,
            needed_per_day,
            met: actual >= safe_target,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    #[test]
    fn parses_targets_and_clears_on_blank() {
        assert_eq!(
            parse_goal_target(GoalMetric::NetSales, "   ").unwrap(),
            None
        );
        assert_eq!(
            parse_goal_target(GoalMetric::NetSales, "12.500,50").unwrap(),
            Some(1_250_050)
        );
        assert!(parse_goal_target(GoalMetric::NetSales, "0").is_err());
        assert!(parse_goal_target(GoalMetric::NetSales, "-10").is_err());
        assert_eq!(
            parse_goal_target(GoalMetric::Orders, "350").unwrap(),
            Some(350)
        );
        assert!(parse_goal_target(GoalMetric::Orders, "0").is_err());
        assert!(parse_goal_target(GoalMetric::Orders, "12.5").is_err());
        assert!(parse_goal_target(GoalMetric::Orders, "1000001").is_err());
    }

    #[test]
    fn computes_progress_and_leap_year_remaining_days() {
        let feb24 = GoalMonth::parse("2024-02").unwrap();
        assert_eq!(feb24.days_in_month(), 29);
        assert_eq!(feb24.remaining_days_at(d("2024-02-28")), 2);
        let feb26 = GoalMonth::parse("2026-02").unwrap();
        assert_eq!(feb26.days_in_month(), 28);
        assert_eq!(feb26.remaining_days_at(d("2026-03-01")), 0);
        assert_eq!(
            feb26
                .previous_months(2)
                .iter()
                .map(|m| m.as_string())
                .collect::<Vec<_>>(),
            vec!["2026-01", "2025-12"]
        );

        let p = GoalProgress::compute(feb26, d("2026-02-26"), 100, 99);
        assert_eq!(
            (p.remaining, p.remaining_days, p.needed_per_day, p.met),
            (1, 3, Some(1), false)
        );
        let over = GoalProgress::compute(feb26, d("2026-02-26"), 100, 140);
        assert_eq!(
            (
                over.bar_value,
                over.percent_bps,
                over.needed_per_day,
                over.met
            ),
            (100, 14_000, None, true)
        );
        let neg = GoalProgress::compute(feb26, d("2026-02-26"), 100, -25);
        assert_eq!(
            (neg.bar_value, neg.percent_bps, neg.remaining),
            (0, -2_500, 125)
        );
    }
}
