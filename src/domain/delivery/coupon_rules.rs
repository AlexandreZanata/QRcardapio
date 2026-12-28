//! Pure domain rules and plain-language formatting for QR Delivery coupon restrictions.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, Timelike, Utc};
use serde::Serialize;

use crate::domain::commerce::business_hours::zone;
use crate::error::{AppError, AppResult};
use crate::i18n::{Catalog, Locale};

pub const ALL_WEEKDAYS_MASK: i64 = 127;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CouponRules {
    pub first_order_only: bool,
    /// Bitmask with Mon = bit 0 (`1`), ..., Sun = bit 6 (`64`), in `1..=127`.
    pub weekdays_mask: i64,
    /// Local minute of day `0..=1439` when the window opens.
    pub start_minute: Option<i64>,
    /// Local minute of day `0..=1439` when the window closes (exclusive).
    /// When `end_minute < start_minute`, the window crosses midnight and belongs to its opening day.
    pub end_minute: Option<i64>,
    /// When true, delivery fee is waived (`0`) and item discount is `0` (delivery orders only).
    pub free_delivery: bool,
    /// Real active flag used when the coupon carries restrictions (`coupons.is_active` stays `0`
    /// so an older binary fails closed).
    pub is_active: bool,
}

impl Default for CouponRules {
    fn default() -> Self {
        Self {
            first_order_only: false,
            weekdays_mask: ALL_WEEKDAYS_MASK,
            start_minute: None,
            end_minute: None,
            free_delivery: false,
            is_active: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ScheduleCondition {
    pub weekdays_mask: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_minute: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_minute: Option<i64>,
}

impl CouponRules {
    pub fn has_restrictions(&self) -> bool {
        self.first_order_only
            || self.weekdays_mask != ALL_WEEKDAYS_MASK
            || self.start_minute.is_some()
            || self.end_minute.is_some()
            || self.free_delivery
    }

    pub fn validate(&self, allow_delivery: bool) -> AppResult<()> {
        if !(1..=ALL_WEEKDAYS_MASK).contains(&self.weekdays_mask) {
            return Err(AppError::Validation("delivery.coupons.error_weekdays"));
        }
        match (self.start_minute, self.end_minute) {
            (None, None) => {}
            (Some(s), Some(e)) if (0..1440).contains(&s) && (0..1440).contains(&e) && s != e => {}
            _ => return Err(AppError::Validation("delivery.coupons.error_time_pair")),
        }
        if self.free_delivery && !allow_delivery {
            return Err(AppError::Validation(
                "delivery.coupons.error_free_delivery_mode",
            ));
        }
        Ok(())
    }

    pub fn schedule_condition(&self) -> ScheduleCondition {
        ScheduleCondition {
            weekdays_mask: self.weekdays_mask,
            start_minute: self.start_minute,
            end_minute: self.end_minute,
        }
    }

    /// Evaluates weekday and hour restrictions at the local ordering moment (`local_now`).
    /// An overnight window (`start > end`) belongs to the day it opened.
    pub fn check_schedule(&self, local_now: NaiveDateTime) -> bool {
        let minute = i64::from(local_now.hour()) * 60 + i64::from(local_now.minute());
        let today_bit = weekday_bit_for_date(local_now.date());
        match (self.start_minute, self.end_minute) {
            (None, None) => (self.weekdays_mask & today_bit) != 0,
            (Some(start), Some(end)) if start < end => {
                (self.weekdays_mask & today_bit) != 0 && minute >= start && minute < end
            }
            (Some(start), Some(end)) => {
                if minute >= start {
                    (self.weekdays_mask & today_bit) != 0
                } else if minute < end {
                    let prev_bit = weekday_bit_for_date(local_now.date() - Duration::days(1));
                    (self.weekdays_mask & prev_bit) != 0
                } else {
                    false
                }
            }
            _ => false,
        }
    }
}

pub fn weekday_bit_for_date(date: NaiveDate) -> i64 {
    1i64 << date.weekday().num_days_from_monday()
}

pub fn local_naive_for_tz(now: DateTime<Utc>, time_zone: &str) -> Option<NaiveDateTime> {
    let tz = zone(time_zone)?;
    let ts = jiff::Timestamp::new(
        now.timestamp(),
        i32::try_from(now.timestamp_subsec_nanos()).ok()?,
    )
    .ok()?;
    let dt = ts.to_zoned_datetime(tz).datetime();
    let date = NaiveDate::from_ymd_opt(
        i32::from(dt.year()),
        u32::try_from(dt.month()).ok()?,
        u32::try_from(dt.day()).ok()?,
    )?;
    let time = chrono::NaiveTime::from_hms_opt(
        u32::try_from(dt.hour()).ok()?,
        u32::try_from(dt.minute()).ok()?,
        u32::try_from(dt.second()).ok()?,
    )?;
    Some(NaiveDateTime::new(date, time))
}

pub fn parse_time_minute(raw: &str) -> AppResult<Option<i64>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some((hh, mm)) = trimmed.split_once(':') else {
        return Err(AppError::Validation("delivery.coupons.error_time_pair"));
    };
    let h: i64 = hh
        .parse()
        .map_err(|_| AppError::Validation("delivery.coupons.error_time_pair"))?;
    let m: i64 = mm
        .parse()
        .map_err(|_| AppError::Validation("delivery.coupons.error_time_pair"))?;
    if !(0..24).contains(&h) || !(0..60).contains(&m) {
        return Err(AppError::Validation("delivery.coupons.error_time_pair"));
    }
    Ok(Some(h * 60 + m))
}

pub fn format_minute_hm(minute: i64) -> String {
    let clamped = minute.clamp(0, 1439);
    format!("{:02}:{:02}", clamped / 60, clamped % 60)
}

fn weekday_short_names(locale: Locale) -> [&'static str; 7] {
    match locale {
        Locale::PtBr => ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"],
        Locale::En => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
        Locale::Es => ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"],
    }
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Formats a weekday bitmask (Mon=bit0..Sun=bit6) in plain words, e.g. `"Seg a qui"`.
pub fn format_weekdays_label(mask: i64, locale: Locale) -> String {
    let names = weekday_short_names(locale);
    let to_word = match locale {
        Locale::PtBr | Locale::Es => "a",
        Locale::En => "to",
    };
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut idx = 0usize;
    while idx < 7 {
        if (mask & (1i64 << idx)) != 0 {
            let start = idx;
            while idx + 1 < 7 && (mask & (1i64 << (idx + 1))) != 0 {
                idx += 1;
            }
            runs.push((start, idx));
        }
        idx += 1;
    }
    let parts: Vec<String> = runs
        .into_iter()
        .map(|(start, end)| {
            if end - start >= 2 {
                format!("{} {to_word} {}", names[start], names[end])
            } else if end > start {
                format!("{}, {}", names[start], names[end])
            } else {
                names[start].to_owned()
            }
        })
        .collect();
    capitalize_first(&parts.join(", "))
}

pub fn format_hour_window(start: i64, end: i64, locale: Locale) -> String {
    let fmt_pt = |m: i64| {
        let h = m / 60;
        let min = m % 60;
        if min == 0 {
            format!("{h}h")
        } else {
            format!("{h}h{min:02}")
        }
    };
    match locale {
        Locale::PtBr => format!("{} às {}", fmt_pt(start), fmt_pt(end)),
        Locale::En => format!("{} to {}", format_minute_hm(start), format_minute_hm(end)),
        Locale::Es => format!("{} a {}", format_minute_hm(start), format_minute_hm(end)),
    }
}

pub fn format_schedule_condition(cond: ScheduleCondition, locale: Locale) -> String {
    let has_days = cond.weekdays_mask != ALL_WEEKDAYS_MASK;
    match (has_days, cond.start_minute, cond.end_minute) {
        (true, Some(s), Some(e)) => format!(
            "{}, {}",
            format_weekdays_label(cond.weekdays_mask, locale),
            format_hour_window(s, e, locale)
        ),
        (true, None, None) => format_weekdays_label(cond.weekdays_mask, locale),
        (false, Some(s), Some(e)) => format_hour_window(s, e, locale),
        _ => String::new(),
    }
}

/// Formats active coupon rules into concise owner-facing phrases.
pub fn format_coupon_rules_summary(rules: &CouponRules, locale: Locale) -> Vec<String> {
    let cat = Catalog::global();
    let mut out = Vec::new();
    if rules.first_order_only {
        out.push(
            cat.t(locale, "delivery.coupons.rule_first_order_short")
                .to_owned(),
        );
    }
    let sched = format_schedule_condition(rules.schedule_condition(), locale);
    if !sched.is_empty() {
        out.push(sched);
    }
    if rules.free_delivery {
        out.push(
            cat.t(locale, "delivery.coupons.rule_free_delivery")
                .to_owned(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overnight_window_belongs_to_opening_day_in_establishment_tz() {
        // Monday only (bit 0), 22:00 to 02:00.
        let rules = CouponRules {
            weekdays_mask: 1,
            start_minute: Some(22 * 60),
            end_minute: Some(2 * 60),
            ..CouponRules::default()
        };
        // 2026-12-28 is Monday. 2026-12-29T01:00Z = Mon 2026-12-28 22:00 BRT.
        let mon_open =
            local_naive_for_tz("2026-12-29T01:00:00Z".parse().unwrap(), "America/Sao_Paulo")
                .unwrap();
        assert!(rules.check_schedule(mon_open));
        // 2026-12-29T04:30Z = Tue 2026-12-29 01:30 BRT -> belongs to Monday!
        let tue_early =
            local_naive_for_tz("2026-12-29T04:30:00Z".parse().unwrap(), "America/Sao_Paulo")
                .unwrap();
        assert!(rules.check_schedule(tue_early));
        // 2026-12-29T05:00Z = Tue 2026-12-29 02:00 BRT -> closed!
        let tue_end =
            local_naive_for_tz("2026-12-29T05:00:00Z".parse().unwrap(), "America/Sao_Paulo")
                .unwrap();
        assert!(!rules.check_schedule(tue_end));
        // 2026-12-30T01:30Z = Tue 2026-12-29 22:30 BRT -> Tuesday is not enabled!
        let tue_night =
            local_naive_for_tz("2026-12-30T01:30:00Z".parse().unwrap(), "America/Sao_Paulo")
                .unwrap();
        assert!(!rules.check_schedule(tue_night));
    }

    #[test]
    fn normal_window_and_labels_format_cleanly() {
        let rules = CouponRules {
            first_order_only: true,
            weekdays_mask: 0b0001111, // Mon-Thu
            start_minute: Some(18 * 60),
            end_minute: Some(22 * 60),
            free_delivery: true,
            is_active: true,
        };
        assert_eq!(format_weekdays_label(0b0001111, Locale::PtBr), "Seg a qui");
        assert_eq!(format_weekdays_label(0b0001111, Locale::En), "Mon to Thu");
        assert_eq!(format_weekdays_label(0b0001111, Locale::Es), "Lun a jue");
        assert_eq!(
            format_schedule_condition(rules.schedule_condition(), Locale::PtBr),
            "Seg a qui, 18h às 22h"
        );
        assert_eq!(
            format_hour_window(18 * 60 + 30, 22 * 60, Locale::PtBr),
            "18h30 às 22h"
        );
        assert!(rules.check_schedule(
            NaiveDateTime::parse_from_str("2026-12-28T18:00:00", "%Y-%m-%dT%H:%M:%S").unwrap()
        ));
        assert!(!rules.check_schedule(
            NaiveDateTime::parse_from_str("2026-12-28T22:00:00", "%Y-%m-%dT%H:%M:%S").unwrap()
        ));
        assert!(!rules.check_schedule(
            NaiveDateTime::parse_from_str("2026-12-26T19:00:00", "%Y-%m-%dT%H:%M:%S").unwrap()
        ));
    }
}
