//! Scheduling settings, slot generation, slot validation, and acceptance deadline math.

use std::collections::HashMap;

use chrono::{DateTime, Datelike, Duration, NaiveDate, SecondsFormat, Timelike, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::commerce::business_hours::{Schedule, ServiceMode, zone};
use crate::error::{AppError, AppResult};
use crate::i18n::Locale;

const EN_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub const DEFAULT_MIN_NOTICE_MINUTES: i64 = 60;
pub const MIN_NOTICE_MINUTES: i64 = 30;
pub const MAX_NOTICE_MINUTES: i64 = 1440;
pub const DEFAULT_DAYS_AHEAD: i64 = 2;
pub const MAX_DAYS_AHEAD: i64 = 14;
pub const DEFAULT_SLOT_INTERVAL_MINUTES: i64 = 30;
pub const MAX_ORDERS_PER_SLOT_LIMIT: i64 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryScheduleSettings {
    pub scheduling_enabled: bool,
    pub min_notice_minutes: i64,
    pub days_ahead: i64,
    pub slot_interval_minutes: i64,
    pub max_orders_per_slot: Option<i64>,
}

impl Default for DeliveryScheduleSettings {
    fn default() -> Self {
        Self {
            scheduling_enabled: false,
            min_notice_minutes: DEFAULT_MIN_NOTICE_MINUTES,
            days_ahead: DEFAULT_DAYS_AHEAD,
            slot_interval_minutes: DEFAULT_SLOT_INTERVAL_MINUTES,
            max_orders_per_slot: None,
        }
    }
}

impl DeliveryScheduleSettings {
    pub fn validate(&self) -> AppResult<()> {
        if !(MIN_NOTICE_MINUTES..=MAX_NOTICE_MINUTES).contains(&self.min_notice_minutes) {
            return Err(AppError::Validation("delivery.invalid_schedule_settings"));
        }
        if !(0..=MAX_DAYS_AHEAD).contains(&self.days_ahead) {
            return Err(AppError::Validation("delivery.invalid_schedule_settings"));
        }
        if !matches!(self.slot_interval_minutes, 15 | 30 | 60) {
            return Err(AppError::Validation("delivery.invalid_schedule_settings"));
        }
        if let Some(limit) = self.max_orders_per_slot
            && !(1..=MAX_ORDERS_PER_SLOT_LIMIT).contains(&limit)
        {
            return Err(AppError::Validation("delivery.invalid_schedule_settings"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleSlot {
    pub scheduled_for: String,
    pub local_date: String,
    pub local_time: String,
}

/// Normalizes a UTC instant to `YYYY-MM-DDTHH:MM:SSZ` for exact SQLite indexing and matching.
pub fn normalize_slot_utc(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Parses a client-supplied `scheduled_for` RFC 3339 timestamp, requiring whole minutes (`:00Z` equivalent).
pub fn parse_scheduled_for(raw: &str) -> AppResult<DateTime<Utc>> {
    let trimmed = raw.trim();
    let parsed = DateTime::parse_from_rfc3339(trimmed)
        .map_err(|_| AppError::Validation("delivery.slot_unavailable"))?;
    let utc = parsed.with_timezone(&Utc);
    if utc.second() != 0 || utc.nanosecond() != 0 {
        return Err(AppError::Validation("delivery.slot_unavailable"));
    }
    Ok(utc)
}

/// Formats a scheduled UTC instant in the establishment's time zone:
/// `DD Mon HH:MM` in English, `DD/MM HH:MM` in Portuguese and Spanish.
pub fn format_scheduled_local(dt: DateTime<Utc>, tz_name: &str, locale: Locale) -> String {
    let Some(tz) = zone(tz_name).or_else(|| zone("America/Sao_Paulo")) else {
        return normalize_slot_utc(dt);
    };
    let Ok(ts) = jiff::Timestamp::from_second(dt.timestamp()) else {
        return normalize_slot_utc(dt);
    };
    let local = tz.to_datetime(ts);
    match locale {
        Locale::En => {
            let month_idx = usize::try_from(local.month() - 1).unwrap_or(0);
            let month = EN_MONTHS.get(month_idx).copied().unwrap_or("Jan");
            format!(
                "{:02} {month} {:02}:{:02}",
                local.day(),
                local.hour(),
                local.minute()
            )
        }
        Locale::PtBr | Locale::Es => format!(
            "{:02}/{:02} {:02}:{:02}",
            local.day(),
            local.month(),
            local.hour(),
            local.minute()
        ),
    }
}

/// Generates all open, unpaused, aligned slots in `[earliest, last_local_day]` excluding full slots.
pub fn available_slots(
    schedule: &Schedule,
    settings: &DeliveryScheduleSettings,
    mode: ServiceMode,
    now: DateTime<Utc>,
    slot_counts: &HashMap<String, i64>,
) -> Vec<ScheduleSlot> {
    if !settings.scheduling_enabled || !schedule.settings.serves(mode) {
        return Vec::new();
    }
    let Some(tz) = zone(&schedule.settings.time_zone) else {
        return Vec::new();
    };
    let Ok(now_ts) = jiff::Timestamp::from_second(now.timestamp()) else {
        return Vec::new();
    };
    let local_now = tz.to_datetime(now_ts);
    let Some(today) = NaiveDate::from_ymd_opt(
        i32::from(local_now.year()),
        u32::try_from(local_now.month()).unwrap_or(1),
        u32::try_from(local_now.day()).unwrap_or(1),
    ) else {
        return Vec::new();
    };
    let interval = settings.slot_interval_minutes;
    let earliest = now + Duration::minutes(settings.min_notice_minutes);
    let mut slots = Vec::new();

    for day_offset in 0..=settings.days_ahead {
        let Some(date) = today.checked_add_signed(Duration::days(day_offset)) else {
            break;
        };
        let Ok(civil_date) = jiff::civil::Date::new(
            i16::try_from(date.year()).unwrap_or(2026),
            i8::try_from(date.month()).unwrap_or(1),
            i8::try_from(date.day()).unwrap_or(1),
        ) else {
            continue;
        };
        let mut minute = 0_i64;
        while minute < 1440 {
            let hour = (minute / 60) as i8;
            let min = (minute % 60) as i8;
            let Ok(zoned) = tz.to_zoned_datetime(civil_date.at(hour, min, 0, 0)) else {
                minute += interval;
                continue;
            };
            let Some(candidate) = DateTime::from_timestamp(zoned.timestamp().as_second(), 0) else {
                minute += interval;
                continue;
            };
            if candidate >= earliest && schedule.service_at(candidate, mode).is_some() {
                let iso = normalize_slot_utc(candidate);
                let taken = slot_counts.get(&iso).copied().unwrap_or(0);
                let fits = settings
                    .max_orders_per_slot
                    .is_none_or(|limit| taken < limit);
                if fits {
                    slots.push(ScheduleSlot {
                        scheduled_for: iso,
                        local_date: date.to_string(),
                        local_time: format!("{hour:02}:{min:02}"),
                    });
                }
            }
            minute += interval;
        }
    }
    slots
}

/// Validates a requested scheduled slot against settings, opening hours, pause, notice,
/// day window, and local-time interval alignment. Capacity is checked in the caller's write tx.
pub fn validate_requested_slot(
    schedule: &Schedule,
    settings: &DeliveryScheduleSettings,
    mode: ServiceMode,
    now: DateTime<Utc>,
    raw_scheduled_for: &str,
) -> AppResult<DateTime<Utc>> {
    if !settings.scheduling_enabled {
        return Err(AppError::Validation("delivery.slot_unavailable"));
    }
    if !schedule.settings.serves(mode) {
        return Err(AppError::Validation("delivery.mode_unavailable"));
    }
    let slot = parse_scheduled_for(raw_scheduled_for)?;
    let tz = zone(&schedule.settings.time_zone)
        .ok_or(AppError::Validation("delivery.slot_unavailable"))?;
    let now_ts = jiff::Timestamp::from_second(now.timestamp())
        .map_err(|_| AppError::Validation("delivery.slot_unavailable"))?;
    let slot_ts = jiff::Timestamp::from_second(slot.timestamp())
        .map_err(|_| AppError::Validation("delivery.slot_unavailable"))?;
    let local_now = tz.to_datetime(now_ts);
    let local_slot = tz.to_datetime(slot_ts);
    let today = NaiveDate::from_ymd_opt(
        i32::from(local_now.year()),
        u32::try_from(local_now.month())
            .map_err(|_| AppError::Validation("delivery.slot_unavailable"))?,
        u32::try_from(local_now.day())
            .map_err(|_| AppError::Validation("delivery.slot_unavailable"))?,
    )
    .ok_or(AppError::Validation("delivery.slot_unavailable"))?;
    let slot_date = NaiveDate::from_ymd_opt(
        i32::from(local_slot.year()),
        u32::try_from(local_slot.month())
            .map_err(|_| AppError::Validation("delivery.slot_unavailable"))?,
        u32::try_from(local_slot.day())
            .map_err(|_| AppError::Validation("delivery.slot_unavailable"))?,
    )
    .ok_or(AppError::Validation("delivery.slot_unavailable"))?;
    let last_date = today
        .checked_add_signed(Duration::days(settings.days_ahead))
        .ok_or(AppError::Validation("delivery.slot_unavailable"))?;
    if slot_date < today || slot_date > last_date {
        return Err(AppError::Validation("delivery.slot_unavailable"));
    }
    if i64::from(local_slot.minute()) % settings.slot_interval_minutes != 0 {
        return Err(AppError::Validation("delivery.slot_unavailable"));
    }
    let earliest = now + Duration::minutes(settings.min_notice_minutes);
    if slot < earliest {
        return Err(AppError::Validation("delivery.slot_unavailable"));
    }
    if schedule.service_at(slot, mode).is_none() {
        return Err(AppError::Validation("delivery.slot_unavailable"));
    }
    Ok(slot)
}

/// Computes total lead time (in minutes) before `scheduled_for`:
/// `default_prep_minutes` plus the delivery zone's `eta_max_minutes` for delivery orders,
/// or 0 extra minutes for pickup orders and delivery orders without a zone.
pub fn scheduled_lead_minutes(
    default_prep_minutes: i64,
    is_delivery: bool,
    zone_eta_max_minutes: Option<i64>,
) -> i64 {
    let extra = if is_delivery {
        zone_eta_max_minutes.unwrap_or(0).max(0)
    } else {
        0
    };
    default_prep_minutes.saturating_add(extra)
}

/// Computes the acceptance deadline for a scheduled order:
/// the later of `now + acceptance_minutes` and `scheduled_for - lead_minutes`,
/// always strictly before `scheduled_for`.
pub fn scheduled_acceptance_deadline(
    now: DateTime<Utc>,
    acceptance_minutes: i64,
    scheduled_for: DateTime<Utc>,
    lead_minutes: i64,
) -> AppResult<DateTime<Utc>> {
    let from_now = now
        .checked_add_signed(Duration::minutes(acceptance_minutes))
        .ok_or(AppError::Validation("commerce.invalid_acceptance_deadline"))?;
    let release_at = scheduled_for
        .checked_sub_signed(Duration::minutes(lead_minutes))
        .ok_or(AppError::Validation("commerce.invalid_acceptance_deadline"))?;
    let max_before_slot = scheduled_for
        .checked_sub_signed(Duration::seconds(1))
        .ok_or(AppError::Validation("commerce.invalid_acceptance_deadline"))?;
    let deadline = from_now.max(release_at).min(max_before_slot);
    if deadline <= now {
        return Err(AppError::Validation("commerce.invalid_acceptance_deadline"));
    }
    Ok(deadline)
}

/// Truncates a UTC instant down to the start of its minute (`:00Z`).
pub fn truncate_to_minute(dt: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(dt.timestamp().div_euclid(60) * 60, 0).unwrap_or(dt)
}

/// Computes the UTC instant when a scheduled ticket is released to the kitchen board.
pub fn ticket_release_at(scheduled_for: DateTime<Utc>, lead_minutes: i64) -> DateTime<Utc> {
    scheduled_for - Duration::minutes(lead_minutes)
}

/// Computes the ticket release moment clamped to at least `now` truncated down to the minute,
/// so a ticket accepted after its nominal release appears immediately with zero elapsed time.
pub fn clamped_ticket_release_at(
    scheduled_for: DateTime<Utc>,
    lead_minutes: i64,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    ticket_release_at(scheduled_for, lead_minutes).max(truncate_to_minute(now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::commerce::business_hours::Windows;

    fn schedule(tz: &str, hours: &str) -> Schedule {
        let mut s = Schedule::default();
        s.settings.time_zone = tz.into();
        s.settings.delivery = true;
        s.settings.pickup = true;
        let w: Windows = hours.parse().unwrap();
        s.weekly = std::array::from_fn(|_| w.clone());
        s
    }

    #[test]
    fn validates_settings_bounds() {
        assert!(DeliveryScheduleSettings::default().validate().is_ok());
        for bad in [29, 1441] {
            let s = DeliveryScheduleSettings {
                min_notice_minutes: bad,
                ..Default::default()
            };
            assert!(s.validate().is_err());
        }
        for bad in [-1, 15] {
            let s = DeliveryScheduleSettings {
                days_ahead: bad,
                ..Default::default()
            };
            assert!(s.validate().is_err());
        }
        for bad in [10, 20, 45, 120] {
            let s = DeliveryScheduleSettings {
                slot_interval_minutes: bad,
                ..Default::default()
            };
            assert!(s.validate().is_err());
        }
        let s = DeliveryScheduleSettings {
            max_orders_per_slot: Some(0),
            ..Default::default()
        };
        assert!(s.validate().is_err());
    }

    #[test]
    fn generates_slots_across_midnight_and_respects_timezone_and_pause() {
        // Manaus is UTC-4. At 2026-12-27T02:10:00Z it is 2026-12-26 22:10 local time.
        let now: DateTime<Utc> = "2026-12-27T02:10:00Z".parse().unwrap();
        let mut s = schedule("America/Manaus", "18:00-02:00");
        let cfg = DeliveryScheduleSettings {
            scheduling_enabled: true,
            min_notice_minutes: 60,
            days_ahead: 0,
            slot_interval_minutes: 30,
            max_orders_per_slot: Some(2),
        };
        // Local today is 2026-12-26. Earliest is 23:10 local -> first slot is 23:30 local (03:30Z).
        // With days_ahead = 0, only 2026-12-26 local slots appear (not 2026-12-27 00:00).
        let today_only = available_slots(&s, &cfg, ServiceMode::Delivery, now, &HashMap::new());
        assert_eq!(today_only.len(), 1);
        assert_eq!(today_only[0].scheduled_for, "2026-12-27T03:30:00Z");

        // With days_ahead = 1, overnight spillover 2026-12-27 00:00-01:30 appears too.
        let mut counts = HashMap::new();
        counts.insert("2026-12-27T03:30:00Z".to_owned(), 2);
        let cfg_next = DeliveryScheduleSettings {
            days_ahead: 1,
            ..cfg
        };
        let slots = available_slots(&s, &cfg_next, ServiceMode::Delivery, now, &counts);
        // 23:30 on 2026-12-26 (03:30Z) is full and omitted.
        assert!(
            !slots
                .iter()
                .any(|x| x.scheduled_for == "2026-12-27T03:30:00Z")
        );
        // 00:00 on 2026-12-27 (04:00Z) is open via overnight window from 2026-12-26!
        assert!(
            slots
                .iter()
                .any(|x| x.scheduled_for == "2026-12-27T04:00:00Z"
                    && x.local_date == "2026-12-27"
                    && x.local_time == "00:00")
        );
        assert!(
            slots
                .iter()
                .any(|x| x.scheduled_for == "2026-12-27T05:30:00Z")
        );
        // 02:00 local (06:00Z) is closed.
        assert!(
            !slots
                .iter()
                .any(|x| x.scheduled_for == "2026-12-27T06:00:00Z")
        );

        // Pause ending at 04:30Z blocks 04:00Z, allows 04:30Z.
        s.settings.paused = true;
        s.settings.paused_until = Some(
            "2026-12-27T04:30:00Z"
                .parse::<DateTime<Utc>>()
                .unwrap()
                .timestamp(),
        );
        assert!(
            validate_requested_slot(
                &s,
                &cfg_next,
                ServiceMode::Delivery,
                now,
                "2026-12-27T04:00:00Z"
            )
            .is_err()
        );
        assert!(
            validate_requested_slot(
                &s,
                &cfg_next,
                ServiceMode::Delivery,
                now,
                "2026-12-27T04:30:00Z"
            )
            .is_ok()
        );

        // Indefinite pause blocks everything.
        s.settings.paused_until = None;
        assert!(
            available_slots(&s, &cfg_next, ServiceMode::Delivery, now, &HashMap::new()).is_empty()
        );
        assert!(
            validate_requested_slot(
                &s,
                &cfg_next,
                ServiceMode::Delivery,
                now,
                "2026-12-27T04:30:00Z"
            )
            .is_err()
        );
    }

    #[test]
    fn acceptance_deadline_stays_strictly_before_scheduled_for() {
        let now: DateTime<Utc> = "2026-12-27T10:00:00Z".parse().unwrap();
        let later: DateTime<Utc> = "2026-12-27T18:00:00Z".parse().unwrap();
        assert_eq!(
            scheduled_acceptance_deadline(now, 10, later, 25).unwrap(),
            "2026-12-27T17:35:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        let soon: DateTime<Utc> = "2026-12-27T10:30:00Z".parse().unwrap();
        assert_eq!(
            scheduled_acceptance_deadline(now, 10, soon, 25).unwrap(),
            "2026-12-27T10:10:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(
            scheduled_acceptance_deadline(now, 30, soon, 25).unwrap(),
            "2026-12-27T10:29:59Z".parse::<DateTime<Utc>>().unwrap()
        );
    }

    #[test]
    fn scheduled_lead_adds_zone_eta_only_for_delivery() {
        assert_eq!(scheduled_lead_minutes(30, true, Some(60)), 90);
        assert_eq!(scheduled_lead_minutes(30, true, None), 30);
        assert_eq!(scheduled_lead_minutes(30, true, Some(-5)), 30);
        assert_eq!(scheduled_lead_minutes(30, false, Some(60)), 30);
        assert_eq!(scheduled_lead_minutes(30, false, None), 30);
        let slot: DateTime<Utc> = "2026-12-27T20:00:00Z".parse().unwrap();
        let lead = scheduled_lead_minutes(30, true, Some(60));
        assert_eq!(
            ticket_release_at(slot, lead),
            "2026-12-27T18:30:00Z".parse::<DateTime<Utc>>().unwrap()
        );
    }

    #[test]
    fn formats_scheduled_local_by_locale() {
        let dt: DateTime<Utc> = "2026-01-02T04:30:00Z".parse().unwrap();
        assert_eq!(
            format_scheduled_local(dt, "America/Sao_Paulo", Locale::PtBr),
            "02/01 01:30"
        );
        assert_eq!(
            format_scheduled_local(dt, "America/Sao_Paulo", Locale::Es),
            "02/01 01:30"
        );
        assert_eq!(
            format_scheduled_local(dt, "America/Sao_Paulo", Locale::En),
            "02 Jan 01:30"
        );
    }
}
