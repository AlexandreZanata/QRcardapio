//! Monthly sales and order goals for QR Analytics. Integer math only.

use chrono::{Datelike, NaiveDate};

use super::metrics::ratio_bps;
use super::period::Period;
use crate::domain::product::MAX_PRICE_CENTAVOS;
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

    pub const fn year(self) -> i32 {
        self.year
    }

    pub const fn month(self) -> u32 {
        self.month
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
        GoalMetric::NetSales => parse_goal_money(trimmed)?,
        GoalMetric::Orders => {
            // "1.000" and "1,000" are one thousand; "12.5" is not a number of orders.
            let grouped = strip_thousands_only_separators(trimmed);
            let digits = grouped.as_deref().unwrap_or(trimmed);
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(AppError::Validation("analytics.error.invalid_goal_orders"));
            }
            let parsed: i64 = digits
                .parse()
                .map_err(|_| AppError::Validation("analytics.error.goal_too_high"))?;
            if parsed > MAX_GOAL_ORDERS {
                return Err(AppError::Validation("analytics.error.goal_too_high"));
            }
            parsed
        }
    };
    if value <= 0 {
        return Err(AppError::Validation(match metric {
            GoalMetric::NetSales => "analytics.error.invalid_goal",
            GoalMetric::Orders => "analytics.error.invalid_goal_orders",
        }));
    }
    Ok(Some(value))
}

fn parse_goal_money(raw: &str) -> AppResult<i64> {
    let cleaned = raw
        .trim()
        .trim_start_matches("R$")
        .trim_start_matches("r$")
        .trim();
    if cleaned.is_empty()
        || cleaned.starts_with('-')
        || !cleaned
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b',' || b == b'.')
    {
        return Err(AppError::Validation("analytics.error.invalid_goal"));
    }
    let normalized = strip_thousands_only_separators(cleaned);
    let source = normalized.as_deref().unwrap_or(cleaned);
    let (last_comma, last_dot) = (source.rfind(','), source.rfind('.'));
    let decimal_pos = match (last_comma, last_dot) {
        (Some(c), Some(d)) => {
            let sep = c.max(d);
            if source.len() - sep - 1 > 2 {
                return Err(AppError::Validation("analytics.error.invalid_goal"));
            }
            Some(sep)
        }
        (Some(c), None)
            if source.matches(',').count() == 1 && (1..=2).contains(&(source.len() - c - 1)) =>
        {
            Some(c)
        }
        (None, Some(d))
            if source.matches('.').count() == 1 && (1..=2).contains(&(source.len() - d - 1)) =>
        {
            Some(d)
        }
        (None, None) => None,
        _ => return Err(AppError::Validation("analytics.error.invalid_goal")),
    };
    let (int_raw, frac_raw) =
        decimal_pos.map_or((source, ""), |pos| (&source[..pos], &source[pos + 1..]));
    let int_digits: String = int_raw.chars().filter(char::is_ascii_digit).collect();
    if int_digits.is_empty() || frac_raw.len() > 2 || !frac_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(AppError::Validation("analytics.error.invalid_goal"));
    }
    let cents: i64 = match frac_raw.len() {
        0 => 0,
        1 => {
            frac_raw
                .parse::<i64>()
                .map_err(|_| AppError::Validation("analytics.error.invalid_goal"))?
                * 10
        }
        _ => frac_raw
            .parse::<i64>()
            .map_err(|_| AppError::Validation("analytics.error.invalid_goal"))?,
    };
    let whole = int_digits
        .parse::<i64>()
        .map_err(|_| AppError::Validation("analytics.error.goal_too_high"))?;
    let total = whole
        .checked_mul(100)
        .and_then(|v| v.checked_add(cents))
        .ok_or(AppError::Validation("analytics.error.goal_too_high"))?;
    if total > MAX_PRICE_CENTAVOS {
        return Err(AppError::Validation("analytics.error.goal_too_high"));
    }
    Ok(total)
}

/// Strips separators only for strict integer thousands groups (`15.000`, `1.234.567`, `15,000`).
fn strip_thousands_only_separators(s: &str) -> Option<String> {
    let sep = match (s.contains('.'), s.contains(',')) {
        (true, false) => '.',
        (false, true) => ',',
        _ => return None,
    };
    let mut parts = s.split(sep);
    let first = parts.next()?;
    if !(1..=3).contains(&first.len())
        || first.starts_with('0')
        || !first.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut out = String::from(first);
    let mut groups = 0usize;
    for group in parts {
        if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out.push_str(group);
        groups += 1;
    }
    (groups >= 1).then_some(out)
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
        assert_eq!(
            parse_goal_target(GoalMetric::NetSales, "12,500.50").unwrap(),
            Some(1_250_050)
        );
        assert_eq!(
            parse_goal_target(GoalMetric::NetSales, "15.000").unwrap(),
            Some(1_500_000)
        );
        assert_eq!(
            parse_goal_target(GoalMetric::NetSales, "R$ 15.000").unwrap(),
            Some(1_500_000)
        );
        assert_eq!(
            parse_goal_target(GoalMetric::NetSales, "15,000").unwrap(),
            Some(1_500_000)
        );
        assert_eq!(
            parse_goal_target(GoalMetric::NetSales, "999.999,99").unwrap(),
            Some(99_999_999)
        );
        for (input, expected_key) in [
            ("0", "analytics.error.invalid_goal"),
            ("-10", "analytics.error.invalid_goal"),
            ("0.000", "analytics.error.invalid_goal"),
            ("1000.000", "analytics.error.invalid_goal"),
            ("15.00.000", "analytics.error.invalid_goal"),
            ("1000000,00", "analytics.error.goal_too_high"),
            ("1.000.000", "analytics.error.goal_too_high"),
            ("1.234.567", "analytics.error.goal_too_high"),
            ("99999999999999999999999", "analytics.error.goal_too_high"),
        ] {
            let err = parse_goal_target(GoalMetric::NetSales, input).unwrap_err();
            assert_eq!(err.i18n_key(), expected_key, "input={input}");
        }
        assert_eq!(
            parse_goal_target(GoalMetric::Orders, "350").unwrap(),
            Some(350)
        );
        assert_eq!(
            parse_goal_target(GoalMetric::Orders, "0")
                .unwrap_err()
                .i18n_key(),
            "analytics.error.invalid_goal_orders"
        );
        assert_eq!(
            parse_goal_target(GoalMetric::Orders, "12.5")
                .unwrap_err()
                .i18n_key(),
            "analytics.error.invalid_goal_orders"
        );
        for thousand in ["1.000", "1,000"] {
            assert_eq!(
                parse_goal_target(GoalMetric::Orders, thousand).unwrap(),
                Some(1_000)
            );
        }
        assert_eq!(
            parse_goal_target(GoalMetric::Orders, "1.000.001")
                .unwrap_err()
                .i18n_key(),
            "analytics.error.goal_too_high"
        );
        assert_eq!(
            parse_goal_target(GoalMetric::Orders, "1000001")
                .unwrap_err()
                .i18n_key(),
            "analytics.error.goal_too_high"
        );
        assert_eq!(
            parse_goal_target(GoalMetric::Orders, "99999999999999999999999")
                .unwrap_err()
                .i18n_key(),
            "analytics.error.goal_too_high"
        );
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
