//! Chart geometry in integer view box units (10 units per CSS pixel).

use std::collections::HashMap;
use std::fmt::Write;

use chrono::{Duration, NaiveDate};

use crate::domain::analytics::period::Period;

pub const WIDTH: i64 = 7_200;
pub const HEIGHT: i64 = 2_400;
pub const PLOT_LEFT: i64 = 1_100;
pub const PLOT_RIGHT: i64 = 7_150;
const PLOT_TOP: i64 = 120;
pub const PLOT_BOTTOM: i64 = 2_100;
const MAX_COLUMN_WIDTH: i64 = 240;
const COLUMN_GAP: i64 = 20;
const TIP_RADIUS: i64 = 40;
/// Longer periods show weeks, so columns stay wide enough to point at.
const MAX_DAILY_COLUMNS: i64 = 62;
const MAX_DATE_TICKS: usize = 7;
const MAX_GRID_LINES: i64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Money,
    Count,
}

pub struct Column {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub value: i64,
    pub compared: Option<i64>,
    /// Empty when the value is zero.
    pub path: String,
    pub hit_x: i64,
    pub hit_width: i64,
}

pub struct GridLine {
    pub y: i64,
    pub value: i64,
}

pub struct DateTick {
    pub x: i64,
    pub date: NaiveDate,
}

pub struct ColumnChart {
    pub id: &'static str,
    pub title_key: &'static str,
    pub unit: Unit,
    pub weekly: bool,
    pub columns: Vec<Column>,
    pub grid: Vec<GridLine>,
    pub ticks: Vec<DateTick>,
    /// Points of the comparison line. Empty without a comparison.
    pub comparison: String,
}

pub type Series = HashMap<NaiveDate, i64>;

impl ColumnChart {
    pub fn new(
        id: &'static str,
        title_key: &'static str,
        unit: Unit,
        (period, values): (Period, &Series),
        compared: Option<(Period, &Series)>,
    ) -> Self {
        let bucket_days = if period.days() > MAX_DAILY_COLUMNS {
            7
        } else {
            1
        };
        let current = bucketed(period, values, bucket_days);
        let compared = compared.map(|(period, values)| bucketed(period, values, bucket_days));
        let highest = current
            .iter()
            .chain(compared.iter().flatten())
            .map(|(_, _, value)| *value)
            .max()
            .unwrap_or(0);
        let step = grid_step(highest, unit);
        let lines = (highest + step - 1) / step;
        let scale = Scale {
            top: (lines * step).max(1),
        };

        let count = i64::try_from(current.len()).unwrap_or(i64::MAX).max(1);
        let slot = |index: usize| {
            let index = i64::try_from(index).unwrap_or(count);
            PLOT_LEFT + (PLOT_RIGHT - PLOT_LEFT) * index / count
        };
        let columns: Vec<Column> = current
            .iter()
            .enumerate()
            .map(|(index, &(from, to, value))| {
                let (left, right) = (slot(index), slot(index + 1));
                Column {
                    from,
                    to,
                    value,
                    compared: compared
                        .as_ref()
                        .and_then(|series| series.get(index))
                        .map(|(_, _, value)| *value),
                    path: column_path(left, right, scale.y(value)),
                    hit_x: left,
                    hit_width: right - left,
                }
            })
            .collect();
        let mut comparison = String::new();
        for column in &columns {
            if let Some(value) = column.compared {
                let x = column.hit_x + column.hit_width / 2;
                let _ = write!(comparison, "{x},{} ", scale.y(value));
            }
        }
        let every = columns.len().div_ceil(MAX_DATE_TICKS).max(1);
        Self {
            id,
            title_key,
            unit,
            weekly: bucket_days > 1,
            grid: (0..=lines)
                .map(|line| GridLine {
                    y: scale.y(line * step),
                    value: line * step,
                })
                .collect(),
            ticks: columns
                .iter()
                .step_by(every)
                .map(|column| DateTick {
                    x: column.hit_x + column.hit_width / 2,
                    date: column.from,
                })
                .collect(),
            comparison: comparison.trim_end().to_owned(),
            columns,
        }
    }

    /// Nothing to draw in either period.
    pub fn is_empty(&self) -> bool {
        self.columns
            .iter()
            .all(|column| column.value == 0 && column.compared.unwrap_or(0) == 0)
    }

    pub fn is_money(&self) -> bool {
        self.unit == Unit::Money
    }

    pub fn has_comparison(&self) -> bool {
        !self.comparison.is_empty()
    }
}

struct Scale {
    top: i64,
}

impl Scale {
    fn y(&self, value: i64) -> i64 {
        let height =
            i128::from(PLOT_BOTTOM - PLOT_TOP) * i128::from(value.max(0)) / i128::from(self.top);
        PLOT_BOTTOM - i64::try_from(height).unwrap_or(PLOT_BOTTOM - PLOT_TOP)
    }
}

fn bucketed(period: Period, values: &Series, bucket_days: i64) -> Vec<(NaiveDate, NaiveDate, i64)> {
    let mut buckets = Vec::new();
    let mut from = period.from;
    while from <= period.to {
        let to = (from + Duration::days(bucket_days - 1)).min(period.to);
        let total = from
            .iter_days()
            .take_while(|day| *day <= to)
            .filter_map(|day| values.get(&day))
            .sum();
        buckets.push((from, to, total));
        from = to + Duration::days(1);
    }
    buckets
}

/// Smallest 1, 2 or 5 step that covers `highest` with at most four lines.
fn grid_step(highest: i64, unit: Unit) -> i64 {
    // Money axes start at whole reais.
    let mut magnitude: i64 = if unit == Unit::Money { 100 } else { 1 };
    loop {
        for multiple in [1, 2, 5] {
            let step = magnitude.saturating_mul(multiple);
            if step.saturating_mul(MAX_GRID_LINES) >= highest {
                return step;
            }
        }
        magnitude = magnitude.saturating_mul(10);
    }
}

fn column_path(left: i64, right: i64, top: i64) -> String {
    if top >= PLOT_BOTTOM {
        return String::new();
    }
    let width = (right - left - COLUMN_GAP).clamp(10, MAX_COLUMN_WIDTH);
    let x = left + (right - left - width) / 2;
    let end = x + width;
    let radius = TIP_RADIUS.min(width / 2).min(PLOT_BOTTOM - top);
    format!(
        "M{x},{PLOT_BOTTOM}V{}Q{x},{top} {},{top}H{}Q{end},{top} {end},{}V{PLOT_BOTTOM}Z",
        top + radius,
        x + radius,
        end - radius,
        top + radius,
    )
}

/// Orders per weekday (Monday first) and hour with a colour level from 0 to 5.
pub struct Heatmap {
    pub rows: Vec<Vec<HeatCell>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeatCell {
    pub orders: i64,
    pub level: i64,
}

impl Heatmap {
    /// Input rows are `(Sunday-first weekday, hour, orders)`, as SQLite reports them.
    pub fn new(cells: impl IntoIterator<Item = (i64, i64, i64)>) -> Self {
        let mut rows = vec![vec![HeatCell::default(); 24]; 7];
        for (sunday_first, hour, orders) in cells {
            let weekday = usize::try_from((sunday_first + 6).rem_euclid(7)).unwrap_or(0);
            if let Some(cell) = usize::try_from(hour)
                .ok()
                .and_then(|hour| rows[weekday].get_mut(hour))
            {
                cell.orders += orders;
            }
        }
        let highest = rows.iter().flatten().map(|cell| cell.orders).max();
        if let Some(highest) = highest.filter(|highest| *highest > 0) {
            for cell in rows.iter_mut().flatten() {
                cell.level = (cell.orders * 5 + highest - 1) / highest;
            }
        }
        Self { rows }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.iter().flatten().all(|cell| cell.orders == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    #[test]
    fn grid_steps_cover_the_highest_value() {
        for (highest, unit, step) in [
            (0, Unit::Count, 1),
            (3, Unit::Count, 1),
            (5, Unit::Count, 2),
            (399, Unit::Count, 100),
            (401, Unit::Count, 200),
            (1, Unit::Money, 100),
            (123_456, Unit::Money, 50_000),
        ] {
            assert_eq!(grid_step(highest, unit), step, "{highest}");
        }
        assert!(grid_step(i64::MAX, Unit::Money) > 0);
    }

    #[test]
    fn long_periods_use_weeks_and_keep_every_centavo() {
        let period = Period::trailing(day("2026-12-25"), 366);
        let series: Series = period
            .from
            .iter_days()
            .take(366)
            .map(|day| (day, 7))
            .collect();
        let previous = Period::trailing(day("2025-12-24"), 366);
        let chart = ColumnChart::new(
            "sales",
            "t",
            Unit::Money,
            (period, &series),
            Some((previous, &Series::new())),
        );
        assert!(chart.weekly && chart.has_comparison() && !chart.is_empty());
        assert_eq!(chart.columns.len(), 53);
        assert_eq!(chart.columns.iter().map(|c| c.value).sum::<i64>(), 7 * 366);
        assert!(chart.ticks.len() <= MAX_DATE_TICKS + 1);
        assert_eq!(chart.columns[0].from, period.from);
        assert_eq!(chart.columns[52].to, period.to);
        for column in &chart.columns {
            assert!(column.hit_x >= PLOT_LEFT && column.hit_x + column.hit_width <= PLOT_RIGHT);
        }
    }

    #[test]
    fn daily_columns_draw_only_positive_values() {
        let period = Period::trailing(day("2026-12-25"), 7);
        let series = Series::from([(day("2026-12-25"), 10)]);
        let chart = ColumnChart::new("orders", "t", Unit::Count, (period, &series), None);
        assert_eq!(chart.columns.len(), 7);
        assert!(!chart.weekly && !chart.has_comparison());
        assert!(chart.columns[..6].iter().all(|c| c.path.is_empty()));
        assert!(chart.columns[6].path.starts_with('M'));
        assert_eq!(chart.grid.last().unwrap().value, 10);
        let empty = ColumnChart::new("orders", "t", Unit::Count, (period, &Series::new()), None);
        assert!(empty.is_empty());
        assert_eq!(empty.grid.len(), 1);
    }

    #[test]
    fn heatmap_starts_on_monday_and_scales_to_the_peak() {
        let map = Heatmap::new([(0, 20, 10), (1, 12, 1), (1, 99, 5)]);
        assert_eq!(
            map.rows[6][20],
            HeatCell {
                orders: 10,
                level: 5
            }
        );
        assert_eq!(
            map.rows[0][12],
            HeatCell {
                orders: 1,
                level: 1
            }
        );
        assert_eq!(map.rows[0][13].level, 0);
        assert!(Heatmap::new([]).is_empty());
    }
}
