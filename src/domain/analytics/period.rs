use chrono::{Datelike, Duration, NaiveDate};

use crate::error::{AppError, AppResult};

pub const MAX_PERIOD_DAYS: i64 = 366;
pub const DEFAULT_PERIOD_DAYS: i64 = 30;
/// Whole weeks, so the comparison keeps the same weekdays.
const YEAR_SHIFT_DAYS: i64 = 364;

/// Inclusive range of local dates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    pub from: NaiveDate,
    pub to: NaiveDate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Compare {
    #[default]
    Previous,
    YearEarlier,
    None,
}

impl Compare {
    pub const ALL: [Self; 3] = [Self::Previous, Self::YearEarlier, Self::None];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Previous => "previous",
            Self::YearEarlier => "year",
            Self::None => "none",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.as_str() == raw)
    }
}

impl Period {
    pub fn new(from: NaiveDate, to: NaiveDate) -> AppResult<Self> {
        let period = Self { from, to };
        let years = from.year() >= 1 && to.year() <= 9_999;
        if from > to || !years || period.days() > MAX_PERIOD_DAYS {
            return Err(AppError::Validation("analytics.error.invalid_period"));
        }
        Ok(period)
    }

    /// The last `days` local days, ending today.
    pub fn trailing(today: NaiveDate, days: i64) -> Self {
        let days = days.clamp(1, MAX_PERIOD_DAYS);
        Self {
            from: today - Duration::days(days - 1),
            to: today,
        }
    }

    pub fn days(&self) -> i64 {
        (self.to - self.from).num_days() + 1
    }

    /// Comparison range. It always has the same length as `self`.
    pub fn compared(&self, compare: Compare) -> Option<Self> {
        let shift = match compare {
            Compare::None => return None,
            Compare::Previous => self.days(),
            // A period longer than the shift would overlap itself.
            Compare::YearEarlier => YEAR_SHIFT_DAYS.max(self.days()),
        };
        let shift = Duration::days(shift);
        Some(Self {
            from: self.from.checked_sub_signed(shift)?,
            to: self.to.checked_sub_signed(shift)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::analytics::weekday_index;

    fn day(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    #[test]
    fn comparisons_have_equal_length_and_never_overlap() {
        for days in [1, 7, 30, 90, 365, 366] {
            let period = Period::trailing(day("2026-12-25"), days);
            assert_eq!(period.days(), days);
            for compare in [Compare::Previous, Compare::YearEarlier] {
                let other = period.compared(compare).unwrap();
                assert_eq!(other.days(), days);
                assert!(other.to < period.from, "{days} {compare:?}");
            }
            assert_eq!(period.compared(Compare::None), None);
        }
        let week = Period::trailing(day("2026-12-25"), 7);
        let year = week.compared(Compare::YearEarlier).unwrap();
        assert_eq!(weekday_index(week.from), weekday_index(year.from));
    }

    #[test]
    fn periods_are_bounded() {
        assert!(Period::new(day("2026-01-01"), day("2027-01-01")).is_ok());
        assert!(Period::new(day("2026-01-01"), day("2027-01-02")).is_err());
        assert!(Period::new(day("2026-01-02"), day("2026-01-01")).is_err());
        assert!(Period::new(NaiveDate::MAX, NaiveDate::MAX).is_err());
        assert!(Period::new(NaiveDate::MIN, NaiveDate::MIN).is_err());
    }
}
