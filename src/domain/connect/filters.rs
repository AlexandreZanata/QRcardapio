//! Query-string date range parsing shared by QR Connect orders/payments APIs and MCP `list_orders`.

use chrono::NaiveDate;

use crate::error::{AppError, AppResult};

/// Maximum span in days between `from` and `to` inclusive (`(to - from) <= 365`).
const MAX_RANGE_SPAN_DAYS: i64 = 365;
const MIN_DATE_BOUND: &str = "0001-01-01";
const MAX_DATE_BOUND: &str = "9999-12-31";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusinessDateRange {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}

impl BusinessDateRange {
    /// Bounds for SQL `business_date BETWEEN ? AND ?` when one or both sides are given.
    pub fn sql_bounds(self) -> (String, String) {
        let from = self
            .from
            .map_or_else(|| MIN_DATE_BOUND.to_owned(), |d| d.to_string());
        let to = self
            .to
            .map_or_else(|| MAX_DATE_BOUND.to_owned(), |d| d.to_string());
        (from, to)
    }
}

pub fn parse_business_date_range(
    from: Option<&str>,
    to: Option<&str>,
) -> AppResult<Option<BusinessDateRange>> {
    let parse_one = |raw: Option<&str>| -> AppResult<Option<NaiveDate>> {
        let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        if trimmed.len() != 10 {
            return Err(AppError::Validation("connect.error.invalid_query"));
        }
        let date = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
            .map_err(|_| AppError::Validation("connect.error.invalid_query"))?;
        Ok(Some(date))
    };
    let start = parse_one(from)?;
    let end = parse_one(to)?;
    if start.is_none() && end.is_none() {
        return Ok(None);
    }
    if let (Some(f), Some(t)) = (start, end)
        && (f > t || (t - f).num_days() > MAX_RANGE_SPAN_DAYS)
    {
        return Err(AppError::Validation("connect.error.invalid_query"));
    }
    Ok(Some(BusinessDateRange {
        from: start,
        to: end,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_business_date_ranges() {
        assert_eq!(parse_business_date_range(None, None).unwrap(), None);
        assert_eq!(
            parse_business_date_range(Some(""), Some("  ")).unwrap(),
            None
        );
        let one = parse_business_date_range(None, Some("2026-12-27"))
            .unwrap()
            .unwrap();
        assert_eq!(one.sql_bounds(), ("0001-01-01".into(), "2026-12-27".into()));
        assert!(parse_business_date_range(Some("2026-01-01"), Some("2027-01-01")).is_ok());
        assert!(parse_business_date_range(Some("2026-01-01"), Some("2027-01-02")).is_err());
        assert!(parse_business_date_range(Some("2026-12-28"), Some("2026-12-27")).is_err());
        assert!(parse_business_date_range(Some("2026-1-1"), None).is_err());
    }
}
