//! QR Analytics domain: buckets, periods and metric definitions. Integer math only.

pub mod goals;
pub mod import;
pub mod insights;
pub mod metrics;
pub mod operations;
pub mod period;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use jiff::tz::TimeZone;

/// Origin of an aggregate row. Imported history never mixes silently with live events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Live,
    Import,
}

impl Source {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Import => "import",
        }
    }
}

/// Which sources a report reads. `All` is always an explicit choice of the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SourceFilter {
    #[default]
    Live,
    Import,
    All,
}

impl SourceFilter {
    pub const ALL: [Self; 3] = [Self::Live, Self::Import, Self::All];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Import => "import",
            Self::All => "all",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.as_str() == raw)
    }
}

/// Channel of imported rows that did not name one.
pub const UNKNOWN_CHANNEL: &str = "unknown";
/// `payment_method` of rows that count orders instead of payments.
pub const NO_METHOD: &str = "none";

/// Local calendar bucket of an instant in the establishment's time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    pub date: NaiveDate,
    pub hour: i64,
}

impl Bucket {
    pub fn at(instant: DateTime<Utc>, zone: &TimeZone) -> Option<Self> {
        let timestamp = jiff::Timestamp::from_second(instant.timestamp()).ok()?;
        let local = zone.to_datetime(timestamp);
        let date = NaiveDate::from_ymd_opt(
            i32::from(local.year()),
            u32::try_from(local.month()).ok()?,
            u32::try_from(local.day()).ok()?,
        )?;
        Some(Self {
            date,
            hour: i64::from(local.hour()),
        })
    }
}

/// Monday-first weekday index (0 to 6).
pub fn weekday_index(date: NaiveDate) -> usize {
    date.weekday().num_days_from_monday() as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::commerce::business_hours::zone;

    #[test]
    fn buckets_follow_the_establishment_time_zone() {
        let late: DateTime<Utc> = "2026-12-26T02:30:00Z".parse().unwrap();
        let sao_paulo = Bucket::at(late, &zone("America/Sao_Paulo").unwrap()).unwrap();
        assert_eq!(
            (sao_paulo.date.to_string().as_str(), sao_paulo.hour),
            ("2026-12-25", 23)
        );
        let noronha = Bucket::at(late, &zone("America/Noronha").unwrap()).unwrap();
        assert_eq!(
            (noronha.date.to_string().as_str(), noronha.hour),
            ("2026-12-26", 0)
        );
        let acre = Bucket::at(late, &zone("America/Rio_Branco").unwrap()).unwrap();
        assert_eq!(
            (acre.date.to_string().as_str(), acre.hour),
            ("2026-12-25", 21)
        );
        assert_eq!(weekday_index(sao_paulo.date), 4);
    }
}
