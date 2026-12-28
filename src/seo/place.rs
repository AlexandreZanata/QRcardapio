//! JSON-LD helpers for opt-in establishment address and opening hours.

use serde_json::{Value, json};

use crate::domain::commerce::business_hours::Windows;
use crate::domain::menu_profile::{MenuPlace, PublicHours};

/// Maximum number of latest exceptions emitted as `specialOpeningHoursSpecification`.
pub const MAX_JSON_LD_EXCEPTIONS: usize = 60;

const SCHEMA_DAYS: [&str; 7] = [
    "https://schema.org/Monday",
    "https://schema.org/Tuesday",
    "https://schema.org/Wednesday",
    "https://schema.org/Thursday",
    "https://schema.org/Friday",
    "https://schema.org/Saturday",
    "https://schema.org/Sunday",
];

pub(crate) fn attach_place_json_ld(establishment: &mut Value, place: &MenuPlace) {
    if let Some(addr) = &place.address {
        let mut street = format!("{}, {}", addr.street, addr.street_number);
        if !addr.complement.is_empty() {
            street.push_str(" - ");
            street.push_str(&addr.complement);
        }
        street.push_str(" - ");
        street.push_str(&addr.neighborhood);
        let mut postal = json!({
            "@type": "PostalAddress",
            "streetAddress": street,
            "addressLocality": addr.city,
            "addressRegion": addr.uf,
            "addressCountry": "BR"
        });
        if !addr.cep.is_empty() {
            postal["postalCode"] = json!(addr.cep);
        }
        establishment["address"] = postal;
    }

    if let Some(hours) = &place.hours {
        let weekly = opening_hours_specs(hours);
        if !weekly.is_empty() {
            establishment["openingHoursSpecification"] = json!(weekly);
        }
        let special = special_opening_hours_specs(hours);
        if !special.is_empty() {
            establishment["specialOpeningHoursSpecification"] = json!(special);
        }
    }
}

fn opening_hours_specs(hours: &PublicHours) -> Vec<Value> {
    let mut specs = Vec::new();
    for (idx, windows) in hours.weekly.iter().enumerate() {
        for &(start, end) in windows.intervals() {
            specs.push(json!({
                "@type": "OpeningHoursSpecification",
                "dayOfWeek": SCHEMA_DAYS[idx],
                "opens": schema_time(start),
                "closes": schema_time(end),
            }));
        }
    }
    specs
}

fn special_opening_hours_specs(hours: &PublicHours) -> Vec<Value> {
    let mut latest = hours.latest_exceptions(MAX_JSON_LD_EXCEPTIONS);
    latest.sort_by_key(|(date, _)| *date);
    let mut specs = Vec::new();
    for (date, windows) in latest {
        let day = date.to_string();
        push_special_day(&mut specs, &day, windows);
    }
    specs
}

fn push_special_day(specs: &mut Vec<Value>, day: &str, windows: &Windows) {
    if windows.intervals().is_empty() {
        specs.push(json!({
            "@type": "OpeningHoursSpecification",
            "opens": "00:00",
            "closes": "00:00",
            "validFrom": day,
            "validThrough": day,
        }));
        return;
    }
    for &(start, end) in windows.intervals() {
        specs.push(json!({
            "@type": "OpeningHoursSpecification",
            "opens": schema_time(start),
            "closes": schema_time(end),
            "validFrom": day,
            "validThrough": day,
        }));
    }
}

/// Maps minute offset to Schema.org `HH:MM`, turning `24:00` (`1440`) into `23:59`.
/// Overnight windows (`end < start`) keep their real closing time on the next day.
fn schema_time(minute: u16) -> String {
    let clamped = if minute >= 1440 { 23 * 60 + 59 } else { minute };
    format!("{:02}:{:02}", clamped / 60, clamped % 60)
}
