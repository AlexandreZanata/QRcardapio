//! Pure domain rules, integer math, and formatting for loyalty tiers, birthdays, and statements.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};

use crate::i18n::{Catalog, Locale, pick_localized_text};

pub const MAX_LOYALTY_TIERS: usize = 4;
pub const MIN_TIER_MULTIPLIER_BPS: i64 = 10_000;
pub const MAX_TIER_MULTIPLIER_BPS: i64 = 50_000;
pub const MAX_TIER_MIN_POINTS: i64 = 10_000_000;
pub const MAX_TIER_NAME_LEN: usize = 40;
pub const TIER_PERIOD_DAYS: [i64; 3] = [90, 180, 365];
pub const DEFAULT_TIER_PERIOD_DAYS: i64 = 365;
pub const MAX_BIRTHDAY_BONUS_POINTS: i64 = 10_000;
pub const BIRTHDAY_CHANGE_COOLDOWN_DAYS: i64 = 30;
pub const BIRTHDAY_CATCHUP_DAYS: i64 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierDefinition {
    pub id: String,
    pub name_pt: String,
    pub name_en: String,
    pub name_es: String,
    pub min_points: i64,
    pub multiplier_bps: i64,
}

impl TierDefinition {
    pub fn localized_name(&self, locale: Locale) -> &str {
        pick_localized_text(locale, &self.name_pt, &self.name_en, &self.name_es)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierStatus {
    pub current: Option<TierDefinition>,
    pub next: Option<TierDefinition>,
    pub period_points: i64,
    pub missing_for_next: i64,
    pub period_days: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BonusLabelInfo {
    pub bonus_kind: String,
    pub tier_name_pt: String,
    pub tier_name_en: String,
    pub tier_name_es: String,
    pub is_reversal: bool,
    pub is_expiration: bool,
}

pub fn validate_tier_period_days(days: i64) -> Result<i64, &'static str> {
    if TIER_PERIOD_DAYS.contains(&days) {
        Ok(days)
    } else {
        Err("loyalty.error.invalid_tier")
    }
}

pub fn validate_birthday_bonus_points(points: i64) -> Result<i64, &'static str> {
    if (0..=MAX_BIRTHDAY_BONUS_POINTS).contains(&points) {
        Ok(points)
    } else {
        Err("loyalty.error.invalid_birthday")
    }
}

pub fn validate_tier_input(
    name_pt: &str,
    name_en: &str,
    name_es: &str,
    min_points: i64,
    multiplier_bps: i64,
) -> Result<(String, String, String), &'static str> {
    let (pt, en, es) = (name_pt.trim(), name_en.trim(), name_es.trim());
    let valid_name = |s: &str| {
        !s.is_empty() && s.chars().count() <= MAX_TIER_NAME_LEN && !s.chars().any(char::is_control)
    };
    if !valid_name(pt) || !valid_name(en) || !valid_name(es) {
        return Err("loyalty.error.invalid_tier");
    }
    if !(0..=MAX_TIER_MIN_POINTS).contains(&min_points)
        || !(MIN_TIER_MULTIPLIER_BPS..=MAX_TIER_MULTIPLIER_BPS).contains(&multiplier_bps)
    {
        return Err("loyalty.error.invalid_tier");
    }
    Ok((pt.to_owned(), en.to_owned(), es.to_owned()))
}

/// Parses a human-friendly multiplier (`1`, `1,5`, `1.50`, `2,00x`) into basis points (`10000..=50000`)
/// without floating point arithmetic.
pub fn parse_multiplier_bps(raw: &str) -> Result<i64, &'static str> {
    let trimmed = raw.trim().trim_end_matches(['x', 'X']).trim();
    if trimmed.is_empty() {
        return Err("loyalty.error.invalid_tier");
    }
    let normalized = trimmed.replace(',', ".");
    let mut parts = normalized.split('.');
    let int_part = parts.next().unwrap_or("");
    let frac_part = parts.next();
    if parts.next().is_some()
        || int_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("loyalty.error.invalid_tier");
    }
    let whole: i64 = int_part.parse().map_err(|_| "loyalty.error.invalid_tier")?;
    let hundredths: i64 = match frac_part {
        None | Some("") => 0,
        Some(frac) if frac.len() <= 2 && frac.bytes().all(|b| b.is_ascii_digit()) => {
            let padded = format!("{frac:0<2}");
            padded.parse().map_err(|_| "loyalty.error.invalid_tier")?
        }
        _ => return Err("loyalty.error.invalid_tier"),
    };
    let bps = whole
        .checked_mul(10_000)
        .and_then(|v| v.checked_add(hundredths.checked_mul(100)?))
        .ok_or("loyalty.error.invalid_tier")?;
    if (MIN_TIER_MULTIPLIER_BPS..=MAX_TIER_MULTIPLIER_BPS).contains(&bps) {
        Ok(bps)
    } else {
        Err("loyalty.error.invalid_tier")
    }
}

pub fn format_multiplier_bps(bps: i64, locale: Locale) -> String {
    let clamped = bps.clamp(MIN_TIER_MULTIPLIER_BPS, MAX_TIER_MULTIPLIER_BPS);
    let whole = clamped / 10_000;
    let hundredths = (clamped % 10_000) / 100;
    let sep = match locale {
        Locale::En => '.',
        Locale::PtBr | Locale::Es => ',',
    };
    format!("{whole}{sep}{hundredths:02}x")
}

pub fn format_multiplier_input(bps: i64) -> String {
    let clamped = bps.clamp(MIN_TIER_MULTIPLIER_BPS, MAX_TIER_MULTIPLIER_BPS);
    format!("{},{:02}", clamped / 10_000, (clamped % 10_000) / 100)
}

/// Computes `floor(base_points * (multiplier_bps - 10_000) / 10_000)` using checked integer math.
/// Does not stack on campaigns because callers pass base (pre-campaign) points.
pub fn compute_tier_bonus_points(base_points: i64, multiplier_bps: i64) -> i64 {
    if base_points <= 0 || multiplier_bps <= MIN_TIER_MULTIPLIER_BPS {
        return 0;
    }
    let extra_bps = multiplier_bps.min(MAX_TIER_MULTIPLIER_BPS) - MIN_TIER_MULTIPLIER_BPS;
    let Some(product) = i128::from(base_points).checked_mul(i128::from(extra_bps)) else {
        return 0;
    };
    (product / 10_000).clamp(0, i128::from(i64::MAX)) as i64
}

pub fn resolve_tier_status(
    tiers: &[TierDefinition],
    period_points: i64,
    period_days: i64,
) -> TierStatus {
    let mut sorted: Vec<&TierDefinition> = tiers.iter().collect();
    sorted.sort_by_key(|t| t.min_points);
    let effective_points = period_points.max(0);
    let current = sorted
        .iter()
        .rev()
        .find(|t| effective_points >= t.min_points)
        .copied()
        .cloned();
    let next = sorted
        .iter()
        .find(|t| t.min_points > effective_points)
        .copied()
        .cloned();
    let missing_for_next = next
        .as_ref()
        .map_or(0, |t| (t.min_points - effective_points).max(0));
    TierStatus {
        current,
        next,
        period_points: effective_points,
        missing_for_next,
        period_days,
    }
}

pub struct PeriodLedgerSample<'a> {
    pub kind: &'a str,
    pub points: i64,
    pub occurred_at: &'a str,
    pub reversed_occurred_at: Option<&'a str>,
    pub reversed_kind: Option<&'a str>,
    pub is_bonus: bool,
    pub reversed_is_bonus: bool,
}

/// Sums non-bonus credits minus their reversals inside `[as_of - period_days, as_of]`.
/// Parses RFC 3339 timestamps instead of comparing text.
pub fn compute_period_points(
    entries: &[PeriodLedgerSample<'_>],
    as_of: DateTime<Utc>,
    period_days: i64,
) -> i64 {
    compute_period_points_between(entries, as_of - Duration::days(period_days), as_of)
}

/// Sums non-bonus credits minus their reversals with `occurred_at` in `[window_start, upper_bound]`.
/// Separating the bounds lets late-processed outbox credits see earlier credits stamped at processing time.
pub fn compute_period_points_between(
    entries: &[PeriodLedgerSample<'_>],
    window_start: DateTime<Utc>,
    upper_bound: DateTime<Utc>,
) -> i64 {
    let mut total: i64 = 0;
    for entry in entries {
        if entry.is_bonus {
            continue;
        }
        let Ok(dt) = DateTime::parse_from_rfc3339(entry.occurred_at) else {
            continue;
        };
        let dt_utc = dt.with_timezone(&Utc);
        if matches!(entry.kind, "manual_credit" | "order_credit") && entry.points > 0 {
            if dt_utc >= window_start && dt_utc <= upper_bound {
                total = total.saturating_add(entry.points);
            }
        } else if entry.kind == "reversal"
            && entry.points < 0
            && !entry.reversed_is_bonus
            && matches!(entry.reversed_kind, Some("manual_credit" | "order_credit"))
            && dt_utc <= upper_bound
            && let Some(orig_raw) = entry.reversed_occurred_at
            && let Ok(orig_dt) = DateTime::parse_from_rfc3339(orig_raw)
        {
            let orig_utc = orig_dt.with_timezone(&Utc);
            if orig_utc >= window_start && orig_utc <= upper_bound {
                total = total.saturating_add(entry.points);
            }
        }
    }
    total.max(0)
}

pub fn validate_birth_day_month(day: i64, month: i64) -> Result<(i64, i64), &'static str> {
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 29,
        _ => return Err("loyalty.error.invalid_birthday"),
    };
    if (1..=max_day).contains(&day) {
        Ok((day, month))
    } else {
        Err("loyalty.error.invalid_birthday")
    }
}

/// Maps Feb 29 to Feb 28 in non-leap years.
pub fn celebration_date_for_year(day: i64, month: i64, year: i32) -> Option<NaiveDate> {
    let (d, m) = validate_birth_day_month(day, month).ok()?;
    if m == 2 && d == 29 {
        NaiveDate::from_ymd_opt(year, 2, 29).or_else(|| NaiveDate::from_ymd_opt(year, 2, 28))
    } else {
        NaiveDate::from_ymd_opt(year, m as u32, d as u32)
    }
}

/// Returns the celebration year eligible for a birthday grant inside the 7-day catch-up window
/// `[local_today - 6 days, local_today]` (handles year boundaries such as Dec 30 -> Jan 2).
pub fn birthday_grant_year(day: i64, month: i64, local_today: NaiveDate) -> Option<i32> {
    let earliest = local_today - Duration::days(BIRTHDAY_CATCHUP_DAYS - 1);
    for year in [local_today.year(), local_today.year() - 1] {
        if let Some(date) = celebration_date_for_year(day, month, year)
            && date >= earliest
            && date <= local_today
        {
            return Some(year);
        }
    }
    None
}

/// Returns the date when a birthday falls in the next 7 days (`[local_today, local_today + 6 days]`).
pub fn upcoming_birthday_date(day: i64, month: i64, local_today: NaiveDate) -> Option<NaiveDate> {
    let latest = local_today + Duration::days(BIRTHDAY_CATCHUP_DAYS - 1);
    for year in [local_today.year(), local_today.year() + 1] {
        if let Some(date) = celebration_date_for_year(day, month, year)
            && date >= local_today
            && date <= latest
        {
            return Some(date);
        }
    }
    None
}

pub fn format_day_month(day: i64, month: i64, locale: Locale) -> String {
    const EN_MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    match locale {
        Locale::En => {
            let label = EN_MONTHS
                .get((month - 1).max(0) as usize)
                .copied()
                .unwrap_or("Jan");
            format!("{day:02} {label}")
        }
        Locale::PtBr | Locale::Es => format!("{day:02}/{month:02}"),
    }
}

pub fn format_statement_reason(
    locale: Locale,
    raw_reason: &str,
    bonus: Option<&BonusLabelInfo>,
) -> String {
    let cat = Catalog::global();
    if let Some(info) = bonus {
        let tier_name = pick_localized_text(
            locale,
            &info.tier_name_pt,
            &info.tier_name_en,
            &info.tier_name_es,
        );
        return match (
            info.bonus_kind.as_str(),
            info.is_reversal,
            info.is_expiration,
        ) {
            ("tier_bonus", false, false) => cat
                .t(locale, "loyalty.statement.tier_bonus")
                .replace("{tier}", tier_name),
            ("tier_bonus", true, false) => cat
                .t(locale, "loyalty.statement.tier_bonus_reversal")
                .replace("{tier}", tier_name),
            ("tier_bonus", false, true) => cat
                .t(locale, "loyalty.statement.tier_bonus_expired")
                .replace("{tier}", tier_name),
            ("birthday_bonus", false, false) => {
                cat.t(locale, "loyalty.statement.birthday_bonus").to_owned()
            }
            ("birthday_bonus", true, false) => cat
                .t(locale, "loyalty.statement.birthday_bonus_reversal")
                .to_owned(),
            ("birthday_bonus", false, true) => cat
                .t(locale, "loyalty.statement.birthday_bonus_expired")
                .to_owned(),
            ("referral_bonus", false, false) => {
                cat.t(locale, "loyalty.statement.referral_bonus").to_owned()
            }
            ("referral_bonus", true, false) => cat
                .t(locale, "loyalty.statement.referral_bonus_reversal")
                .to_owned(),
            ("referral_bonus", false, true) => cat
                .t(locale, "loyalty.statement.referral_bonus_expired")
                .to_owned(),
            _ => format_plain_statement_reason(cat, locale, raw_reason),
        };
    }
    format_plain_statement_reason(cat, locale, raw_reason)
}

fn format_plain_statement_reason(cat: &Catalog, locale: Locale, raw_reason: &str) -> String {
    match raw_reason {
        "order_completed" => cat
            .t(locale, "loyalty.statement.order_completed")
            .to_owned(),
        "payment_refunded" => cat
            .t(locale, "loyalty.statement.payment_refunded")
            .to_owned(),
        "redemption_void" => cat
            .t(locale, "loyalty.statement.redemption_void")
            .to_owned(),
        "expiration" => cat.t(locale, "loyalty.kind.expiration").to_owned(),
        "lgpd_erasure" => cat.t(locale, "loyalty.statement.lgpd_erasure").to_owned(),
        "manual_reversal" => cat
            .t(locale, "loyalty.statement.manual_reversal")
            .to_owned(),
        "birthday_bonus" => cat.t(locale, "loyalty.statement.birthday_bonus").to_owned(),
        other => other.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiplier_parsing_and_tier_bonus_math_use_integers() {
        assert_eq!(parse_multiplier_bps("1"), Ok(10_000));
        assert_eq!(parse_multiplier_bps("1,5"), Ok(15_000));
        assert_eq!(parse_multiplier_bps("1.25x"), Ok(12_500));
        assert_eq!(parse_multiplier_bps("5,00"), Ok(50_000));
        assert!(parse_multiplier_bps("0,99").is_err());
        assert!(parse_multiplier_bps("5,01").is_err());
        assert!(parse_multiplier_bps("1,234").is_err());
        assert_eq!(format_multiplier_bps(15_000, Locale::PtBr), "1,50x");
        assert_eq!(format_multiplier_bps(15_000, Locale::En), "1.50x");
        // base 101 at 1.50x -> floor(101 * 5000 / 10000) = 50
        assert_eq!(compute_tier_bonus_points(101, 15_000), 50);
        assert_eq!(compute_tier_bonus_points(100, 10_000), 0);
    }

    #[test]
    fn birthday_leap_year_and_year_boundary_windows() {
        // Non-leap year 2026: Feb 29 maps to Feb 28.
        let feb28 = NaiveDate::from_ymd_opt(2026, 2, 28).unwrap();
        let mar06 = NaiveDate::from_ymd_opt(2026, 3, 6).unwrap();
        let mar07 = NaiveDate::from_ymd_opt(2026, 3, 7).unwrap();
        assert_eq!(birthday_grant_year(29, 2, feb28), Some(2026));
        assert_eq!(birthday_grant_year(29, 2, mar06), Some(2026));
        assert_eq!(birthday_grant_year(29, 2, mar07), None);

        // Year boundary: Dec 30 birthday caught on Jan 2 of next year grants for previous year!
        let jan02 = NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
        assert_eq!(birthday_grant_year(30, 12, jan02), Some(2026));

        // Upcoming 7 days wraps from Dec 28 to Jan 3.
        let dec28 = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        assert_eq!(
            upcoming_birthday_date(3, 1, dec28),
            Some(NaiveDate::from_ymd_opt(2027, 1, 3).unwrap())
        );
        assert_eq!(upcoming_birthday_date(4, 1, dec28), None);
    }

    #[test]
    fn period_points_excludes_bonuses_and_parses_mixed_rfc3339() {
        let as_of: DateTime<Utc> = "2026-12-27T12:00:00Z".parse().unwrap();
        let samples = vec![
            PeriodLedgerSample {
                kind: "order_credit",
                points: 100,
                occurred_at: "2026-12-01T09:00:00+00:00",
                reversed_occurred_at: None,
                reversed_kind: None,
                is_bonus: false,
                reversed_is_bonus: false,
            },
            PeriodLedgerSample {
                kind: "order_credit",
                points: 50,
                occurred_at: "2026-12-01T09:00:00Z",
                reversed_occurred_at: None,
                reversed_kind: None,
                is_bonus: true,
                reversed_is_bonus: false,
            },
            PeriodLedgerSample {
                kind: "reversal",
                points: -30,
                occurred_at: "2026-12-10T10:00:00Z",
                reversed_occurred_at: Some("2026-12-01T09:00:00+00:00"),
                reversed_kind: Some("order_credit"),
                is_bonus: false,
                reversed_is_bonus: false,
            },
            PeriodLedgerSample {
                kind: "reversal",
                points: -15,
                occurred_at: "2026-12-10T10:00:00Z",
                reversed_occurred_at: Some("2026-12-01T09:00:00Z"),
                reversed_kind: Some("order_credit"),
                is_bonus: false,
                reversed_is_bonus: true,
            },
            PeriodLedgerSample {
                kind: "order_credit",
                points: 200,
                occurred_at: "2025-01-01T00:00:00Z",
                reversed_occurred_at: None,
                reversed_kind: None,
                is_bonus: false,
                reversed_is_bonus: false,
            },
        ];
        assert_eq!(compute_period_points(&samples, as_of, 90), 70);
    }

    #[test]
    fn statement_reasons_map_every_literal_code_and_distinguish_expiry_from_reversal() {
        for (raw, expected_pt) in [
            ("order_completed", "Pedido concluído"),
            ("payment_refunded", "Estorno de pagamento"),
            ("redemption_void", "Resgate cancelado"),
            ("expiration", "Expiração"),
            ("lgpd_erasure", "Encerramento por exclusão de dados"),
            ("manual_reversal", "Estorno manual"),
            ("birthday_bonus", "Bônus de aniversário"),
        ] {
            assert_eq!(
                format_statement_reason(Locale::PtBr, raw, None),
                expected_pt
            );
        }
        let tier_exp = BonusLabelInfo {
            bonus_kind: "tier_bonus".into(),
            tier_name_pt: "Ouro".into(),
            tier_name_en: "Gold".into(),
            tier_name_es: "Oro".into(),
            is_reversal: false,
            is_expiration: true,
        };
        assert_eq!(
            format_statement_reason(Locale::PtBr, "expiration", Some(&tier_exp)),
            "Expiração do bônus de nível Ouro"
        );
        let bday_exp = BonusLabelInfo {
            bonus_kind: "birthday_bonus".into(),
            tier_name_pt: String::new(),
            tier_name_en: String::new(),
            tier_name_es: String::new(),
            is_reversal: false,
            is_expiration: true,
        };
        assert_eq!(
            format_statement_reason(Locale::PtBr, "expiration", Some(&bday_exp)),
            "Expiração do bônus de aniversário"
        );
        let bday_rev = BonusLabelInfo {
            is_reversal: true,
            is_expiration: false,
            ..bday_exp
        };
        assert_eq!(
            format_statement_reason(Locale::PtBr, "manual_reversal", Some(&bday_rev)),
            "Estorno do bônus de aniversário"
        );
    }
}
