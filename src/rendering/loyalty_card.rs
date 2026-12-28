use askama::Template;
use chrono::{DateTime, Datelike, NaiveDate, Timelike};

use super::PageMeta;
use crate::domain::commerce::business_hours::zone;
use crate::i18n::{Locale, format_price};

pub struct CardEntryView {
    pub seq: i64,
    pub kind_key: &'static str,
    pub label: Option<String>,
    pub points_display: String,
    pub is_positive: bool,
    pub occurred_at: String,
    pub expires_on: Option<String>,
}

pub struct CardRewardView {
    pub id: String,
    pub name: String,
    pub cost_points: i64,
    pub missing_points: i64,
    pub is_coupon: bool,
    pub is_coupon_redeemable: bool,
    pub coupon_label: Option<String>,
    pub coupon_valid_days: i64,
    pub form_key: String,
}

pub struct CardCouponView {
    pub reward_name: String,
    pub coupon_label: Option<String>,
    pub expires_on: String,
}

pub struct IssuedCouponView {
    pub code: String,
    pub reward_name: String,
    pub coupon_label: Option<String>,
    pub expires_on: Option<String>,
    pub storefront_coupon_url: Option<String>,
}

pub struct CardReferralView {
    pub share_url: String,
    pub rule_text: String,
    /// Only when the owner of the card earns points: how many invitations a month give them.
    pub limit_text: Option<String>,
    /// Written to the friend who receives it, never to the owner of the card.
    pub share_text: String,
    pub count_text: String,
}

#[derive(Template)]
#[template(path = "loyalty/card.html")]
pub struct LoyaltyCardTemplate {
    pub page: PageMeta,
    pub card_token: String,
    pub theme_css_href: String,
    pub lang_pt_url: String,
    pub lang_en_url: String,
    pub lang_es_url: String,
    pub establishment_name: String,
    pub storefront_url: Option<String>,
    pub switcher_label: String,
    pub balance_points: i64,
    pub next_expiry_date: Option<String>,
    pub next_expiry_points: Option<i64>,
    pub tier_summary: Option<super::loyalty::WalletTierSummaryView>,
    pub has_birthday: bool,
    pub can_save_birthday: bool,
    pub birthday_bonus_points: i64,
    pub referral: Option<CardReferralView>,
    pub can_redeem: bool,
    pub program_active: bool,
    pub module_redeem_allowed: bool,
    pub daily_remaining: i64,
    pub notice_key: Option<&'static str>,
    pub notice_is_error: bool,
    pub issued_coupon: Option<IssuedCouponView>,
    pub active_coupons: Vec<CardCouponView>,
    pub rewards: Vec<CardRewardView>,
    pub entries: Vec<CardEntryView>,
}

/// Formats fixed centavos or basis points as a short label with integer arithmetic only.
pub fn format_coupon_label(
    coupon_value_centavos: Option<i64>,
    coupon_value_bps: Option<i64>,
    locale: Locale,
) -> Option<String> {
    match (coupon_value_centavos, coupon_value_bps) {
        (Some(amount), None) if amount > 0 => Some(format_price(amount, locale)),
        (None, Some(bps)) if (1..=10_000).contains(&bps) => {
            let whole = bps / 100;
            let frac = bps % 100;
            if frac == 0 {
                Some(format!("{whole}%"))
            } else {
                let sep = match locale {
                    Locale::En => '.',
                    Locale::PtBr | Locale::Es => ',',
                };
                if frac % 10 == 0 {
                    Some(format!("{whole}{sep}{}%", frac / 10))
                } else {
                    Some(format!("{whole}{sep}{frac:02}%"))
                }
            }
        }
        _ => None,
    }
}

const EN_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn format_naive_date(date: NaiveDate, locale: Locale) -> String {
    match locale {
        Locale::En => {
            let month = EN_MONTHS
                .get(date.month0() as usize)
                .copied()
                .unwrap_or("Jan");
            format!("{:02} {month} {:04}", date.day(), date.year())
        }
        Locale::PtBr | Locale::Es => {
            format!("{:02}/{:02}/{:04}", date.day(), date.month(), date.year())
        }
    }
}

/// Formats an ISO `YYYY-MM-DD` date for the consumer card page in the viewer's locale.
pub fn format_card_date(iso_date: &str, locale: Locale) -> String {
    NaiveDate::parse_from_str(iso_date, "%Y-%m-%d")
        .map_or_else(|_| iso_date.to_owned(), |d| format_naive_date(d, locale))
}

/// Formats an RFC 3339 timestamp converted to the program's local time zone for the consumer card.
pub fn format_card_timestamp(rfc3339: &str, time_zone: &str, locale: Locale) -> String {
    let Ok(parsed) = DateTime::parse_from_rfc3339(rfc3339) else {
        return rfc3339.to_owned();
    };
    let utc = parsed.to_utc();
    let (date, hour, minute) = match zone(time_zone).and_then(|tz| {
        let ts = jiff::Timestamp::new(
            utc.timestamp(),
            i32::try_from(utc.timestamp_subsec_nanos()).ok()?,
        )
        .ok()?;
        let dt = ts.to_zoned_datetime(tz).datetime();
        let d = NaiveDate::from_ymd_opt(
            i32::from(dt.year()),
            u32::try_from(dt.month()).ok()?,
            u32::try_from(dt.day()).ok()?,
        )?;
        Some((
            d,
            u32::try_from(dt.hour()).ok()?,
            u32::try_from(dt.minute()).ok()?,
        ))
    }) {
        Some(parts) => parts,
        None => (utc.date_naive(), utc.hour(), utc.minute()),
    };
    let date_str = format_naive_date(date, locale);
    match locale {
        Locale::En => format!("{date_str}, {hour:02}:{minute:02}"),
        Locale::PtBr | Locale::Es => format!("{date_str} {hour:02}:{minute:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_coupon_discounts_without_floats() {
        assert_eq!(
            format_coupon_label(Some(1_000), None, Locale::PtBr).as_deref(),
            Some("R$ 10,00")
        );
        assert_eq!(
            format_coupon_label(None, Some(1_000), Locale::PtBr).as_deref(),
            Some("10%")
        );
        assert_eq!(
            format_coupon_label(None, Some(1_250), Locale::PtBr).as_deref(),
            Some("12,5%")
        );
        assert_eq!(
            format_coupon_label(None, Some(1_250), Locale::En).as_deref(),
            Some("12.5%")
        );
        assert_eq!(format_coupon_label(None, None, Locale::PtBr), None);
    }

    #[test]
    fn formats_card_dates_and_timestamps_in_program_timezone() {
        assert_eq!(format_card_date("2026-12-31", Locale::PtBr), "31/12/2026");
        assert_eq!(format_card_date("2026-12-31", Locale::Es), "31/12/2026");
        assert_eq!(format_card_date("2026-12-31", Locale::En), "31 Dec 2026");
        assert_eq!(
            format_card_timestamp("2026-12-27T01:30:00Z", "America/Sao_Paulo", Locale::PtBr),
            "26/12/2026 22:30"
        );
        assert_eq!(
            format_card_timestamp("2026-12-27T01:30:00Z", "America/Sao_Paulo", Locale::Es),
            "26/12/2026 22:30"
        );
        assert_eq!(
            format_card_timestamp("2026-12-27T01:30:00Z", "America/Sao_Paulo", Locale::En),
            "26 Dec 2026, 22:30"
        );
    }
}
