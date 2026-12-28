//! Pure domain rules and integer math for QR Delivery order ratings.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::i18n::Locale;

pub const MAX_RATING_TEXT_LEN: usize = 500;
pub const RATING_WINDOW_DAYS: i64 = 30;
pub const MIN_PUBLIC_RATING_COUNT: i64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicRatingAverage {
    /// Rounded half-up to tenths (e.g. `46` means `4.6`).
    pub average_tenths: i64,
    pub count: i64,
}

impl PublicRatingAverage {
    /// Returns `Some` only when `show_average` is on and `count >= 5`.
    pub fn from_totals(show_average: bool, count: i64, sum_stars: i64) -> Option<Self> {
        if !show_average || count < MIN_PUBLIC_RATING_COUNT || sum_stars <= 0 {
            return None;
        }
        let average_tenths = compute_average_tenths(count, sum_stars)?;
        Some(Self {
            average_tenths,
            count,
        })
    }

    pub fn format_average(self, locale: Locale) -> String {
        format_tenths(self.average_tenths, locale)
    }
}

/// Computes `round_half_up(sum_stars * 10 / count)` using integer math only.
pub fn compute_average_tenths(count: i64, sum_stars: i64) -> Option<i64> {
    if count <= 0 || sum_stars < 0 {
        return None;
    }
    let numerator = i128::from(sum_stars)
        .checked_mul(10)?
        .checked_add(i128::from(count) / 2)?;
    let tenths = numerator / i128::from(count);
    i64::try_from(tenths.clamp(0, 50)).ok()
}

pub fn format_tenths(tenths: i64, locale: Locale) -> String {
    let clamped = tenths.clamp(0, 50);
    let whole = clamped / 10;
    let frac = clamped % 10;
    let sep = match locale {
        Locale::En => '.',
        Locale::PtBr | Locale::Es => ',',
    };
    format!("{whole}{sep}{frac}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RatingFilter {
    All,
    Low,
    Unanswered,
    Hidden,
}

impl RatingFilter {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Low => "low",
            Self::Unanswered => "unanswered",
            Self::Hidden => "hidden",
        }
    }

    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("low") => Self::Low,
            Some("unanswered") => Self::Unanswered,
            Some("hidden") => Self::Hidden,
            _ => Self::All,
        }
    }
}

pub fn validate_stars(stars: i64) -> AppResult<i64> {
    if (1..=5).contains(&stars) {
        Ok(stars)
    } else {
        Err(AppError::Validation("delivery.rating.invalid"))
    }
}

pub fn validate_comment(raw: &str) -> AppResult<String> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.chars().count() > MAX_RATING_TEXT_LEN
        || trimmed.chars().any(|c| c.is_control() && c != '\n')
    {
        return Err(AppError::Validation("delivery.rating.invalid"));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_reply(raw: &str) -> AppResult<String> {
    let cleaned = validate_comment(raw)?;
    if cleaned.is_empty() {
        return Err(AppError::Validation("delivery.rating.invalid_reply"));
    }
    Ok(cleaned)
}

/// Checks whether a completed order is still inside the 30-day rating window.
pub fn is_within_rating_window(completed_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    let Some(done) = completed_at else {
        return false;
    };
    let elapsed = now.signed_duration_since(done);
    elapsed <= Duration::days(RATING_WINDOW_DAYS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn average_tenths_rounds_half_up_and_requires_threshold() {
        assert_eq!(PublicRatingAverage::from_totals(false, 10, 45), None);
        assert_eq!(PublicRatingAverage::from_totals(true, 4, 20), None);
        let avg = PublicRatingAverage::from_totals(true, 5, 23).unwrap();
        assert_eq!(avg.average_tenths, 46);
        assert_eq!(avg.count, 5);
        assert_eq!(avg.format_average(Locale::PtBr), "4,6");
        assert_eq!(avg.format_average(Locale::En), "4.6");
        assert_eq!(avg.format_average(Locale::Es), "4,6");
        // 13 / 3 = 4.333... -> 43; 14 / 3 = 4.666... -> 47; 23 / 6 = 3.833 -> 38; 9 / 2 = 4.5 -> 45
        assert_eq!(compute_average_tenths(3, 13), Some(43));
        assert_eq!(compute_average_tenths(3, 14), Some(47));
        assert_eq!(compute_average_tenths(2, 9), Some(45));
        assert_eq!(compute_average_tenths(6, 23), Some(38));
        assert_eq!(compute_average_tenths(0, 0), None);
    }

    #[test]
    fn rating_window_and_validation_rules() {
        let done = "2026-12-01T12:00:00Z".parse::<DateTime<Utc>>().unwrap();
        assert!(is_within_rating_window(
            Some(done),
            done + Duration::days(30)
        ));
        assert!(!is_within_rating_window(
            Some(done),
            done + Duration::days(30) + Duration::seconds(1)
        ));
        assert!(!is_within_rating_window(None, done));
        assert!(validate_stars(1).is_ok());
        assert!(validate_stars(5).is_ok());
        assert!(validate_stars(0).is_err());
        assert!(validate_stars(6).is_err());
        assert_eq!(
            validate_comment("  Muito bom\r\nTop! ").unwrap(),
            "Muito bom\nTop!"
        );
        assert!(validate_comment(&"a".repeat(501)).is_err());
        assert!(validate_comment("bad\0text").is_err());
        assert!(validate_reply("   ").is_err());
    }
}
