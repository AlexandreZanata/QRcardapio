//! Fixed per-establishment storage and monthly OCR page quotas (QR Core).

use chrono::{Datelike, NaiveDate, NaiveTime, TimeZone, Utc};

use crate::domain::billing::billing_date;

/// Maximum persisted image storage per establishment (counted from `media_assets.byte_size`,
/// which tracks the large variant only).
pub const MEDIA_LIMIT_BYTES: i64 = 500 * 1024 * 1024;
/// Maximum billable OCR pages (uploaded images and scanned PDFs) per calendar month in UTC-03:00.
pub const OCR_PAGES_PER_MONTH: i64 = 60;
/// Warning threshold shown in the dashboard before the quota blocks new uploads.
pub const WARN_PERCENT: i64 = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageLevel {
    Normal,
    Warning,
    LimitReached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageMeter {
    pub used: i64,
    pub limit: i64,
}

impl UsageMeter {
    pub const fn new(used: i64, limit: i64) -> Self {
        Self { used, limit }
    }

    /// Integer percentage used (round down so 79.9% does not warn prematurely, capped at 999%).
    pub fn percent(&self) -> i64 {
        if self.limit <= 0 || self.used <= 0 {
            return 0;
        }
        let pct = self.used.saturating_mul(100) / self.limit;
        pct.min(999)
    }

    /// Value bounded to `0..=limit` for HTML `<progress>`.
    pub fn progress_value(&self) -> i64 {
        self.used.clamp(0, self.limit.max(0))
    }

    pub fn level(&self) -> UsageLevel {
        if self.used >= self.limit {
            UsageLevel::LimitReached
        } else if self.used.saturating_mul(100) >= self.limit.saturating_mul(WARN_PERCENT) {
            UsageLevel::Warning
        } else {
            UsageLevel::Normal
        }
    }

    pub fn is_warning(&self) -> bool {
        self.level() == UsageLevel::Warning
    }

    pub fn is_at_limit(&self) -> bool {
        self.level() == UsageLevel::LimitReached
    }
}

/// Checks whether storing `new_bytes` while replacing `replaced_bytes` fits within
/// `MEDIA_LIMIT_BYTES`. Replacing an image with a smaller or equal-sized file is always allowed
/// even when an establishment is already above the limit.
pub fn media_upload_allowed(used_bytes: i64, replaced_bytes: i64, new_bytes: i64) -> bool {
    if new_bytes <= replaced_bytes {
        return true;
    }
    let projected = used_bytes
        .saturating_sub(replaced_bytes)
        .saturating_add(new_bytes);
    projected <= MEDIA_LIMIT_BYTES
}

/// First day of the next calendar month after `day`.
pub fn next_month_start(day: NaiveDate) -> NaiveDate {
    if day.month() == 12 {
        NaiveDate::from_ymd_opt(day.year() + 1, 1, 1).expect("valid January date")
    } else {
        NaiveDate::from_ymd_opt(day.year(), day.month() + 1, 1).expect("valid month start")
    }
}

/// Inclusive lower and exclusive upper UTC RFC 3339 timestamps for the calendar month of `now`
/// in the billing offset (UTC-03:00). Matches `Utc::now().to_rfc3339()` formatting (`+00:00`).
pub fn ocr_month_bounds_rfc3339(now: chrono::DateTime<Utc>) -> (String, String, NaiveDate) {
    let today = billing_date(now);
    let month_start =
        NaiveDate::from_ymd_opt(today.year(), today.month(), 1).expect("valid first day of month");
    let next_start = next_month_start(month_start);
    let start_utc =
        Utc.from_utc_datetime(&(month_start.and_time(NaiveTime::MIN) + chrono::Duration::hours(3)));
    let end_utc =
        Utc.from_utc_datetime(&(next_start.and_time(NaiveTime::MIN) + chrono::Duration::hours(3)));
    (start_utc.to_rfc3339(), end_utc.to_rfc3339(), next_start)
}

/// Formats bytes as integer/one-decimal MB for owners (e.g. `12,4 MB` or `500 MB`).
pub fn format_mb(bytes: i64, decimal_comma: bool) -> String {
    const MB: i64 = 1024 * 1024;
    let clamped = bytes.max(0);
    let tenths = clamped.saturating_mul(10) / MB;
    let whole = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 {
        format!("{whole} MB")
    } else if decimal_comma {
        format!("{whole},{frac} MB")
    } else {
        format!("{whole}.{frac} MB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_levels_and_replacement_rule() {
        assert_eq!(UsageMeter::new(0, 100).level(), UsageLevel::Normal);
        assert_eq!(UsageMeter::new(79, 100).level(), UsageLevel::Normal);
        assert_eq!(UsageMeter::new(80, 100).level(), UsageLevel::Warning);
        assert_eq!(UsageMeter::new(99, 100).level(), UsageLevel::Warning);
        assert_eq!(UsageMeter::new(100, 100).level(), UsageLevel::LimitReached);
        assert_eq!(UsageMeter::new(120, 100).progress_value(), 100);

        // Above the limit: smaller or equal replacement still passes, larger fails.
        let over = MEDIA_LIMIT_BYTES + 10_000;
        assert!(media_upload_allowed(over, 50_000, 40_000));
        assert!(media_upload_allowed(over, 50_000, 50_000));
        assert!(!media_upload_allowed(over, 50_000, 50_001));
        assert!(media_upload_allowed(MEDIA_LIMIT_BYTES - 100, 0, 100));
        assert!(!media_upload_allowed(MEDIA_LIMIT_BYTES - 100, 0, 101));
    }

    #[test]
    fn ocr_month_bounds_follow_utc_minus_3_and_rfc3339_ordering() {
        // 2027-01-01T02:59:59Z is still 2026-12-31 23:59:59 in UTC-3.
        let dec_end: chrono::DateTime<Utc> = "2027-01-01T02:59:59.999999+00:00".parse().unwrap();
        let (start, end, reset) = ocr_month_bounds_rfc3339(dec_end);
        assert_eq!(start, "2026-12-01T03:00:00+00:00");
        assert_eq!(end, "2027-01-01T03:00:00+00:00");
        assert_eq!(reset, NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        let ts = dec_end.to_rfc3339();
        assert!(ts.as_str() >= start.as_str() && ts.as_str() < end.as_str());

        let jan_start: chrono::DateTime<Utc> = "2027-01-01T03:00:00.000001+00:00".parse().unwrap();
        let (j_start, j_end, j_reset) = ocr_month_bounds_rfc3339(jan_start);
        assert_eq!(j_start, "2027-01-01T03:00:00+00:00");
        assert_eq!(j_end, "2027-02-01T03:00:00+00:00");
        assert_eq!(j_reset, NaiveDate::from_ymd_opt(2027, 2, 1).unwrap());
        let j_ts = jan_start.to_rfc3339();
        assert!(j_ts.as_str() >= j_start.as_str() && j_ts.as_str() < j_end.as_str());
    }
}
