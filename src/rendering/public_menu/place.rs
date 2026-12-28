//! View model and inert JSON schedule block for the opt-in public menu place section.

use serde::Serialize;

use crate::domain::commerce::business_hours::Windows;
use crate::domain::menu_profile::{MenuPlace, PublicHours, format_address_line, maps_link};
use crate::i18n::{Catalog, Locale};

/// Maximum number of latest exceptions embedded in `#qr-menu-hours` to keep static pages well
/// under the 128 KiB cache threshold.
pub const MAX_EMBEDDED_EXCEPTIONS: usize = 366;

pub struct WeekdayHoursView {
    pub label_pt: &'static str,
    pub label_en: &'static str,
    pub label_es: &'static str,
    pub label_display: &'static str,
    pub windows_text: Option<String>,
}

pub struct PublicPlaceView {
    pub has_hours: bool,
    pub hours_json: String,
    pub weekdays: Vec<WeekdayHoursView>,
    pub service_modes: Option<(bool, bool)>,
    pub address_line: Option<String>,
    pub maps_url: Option<String>,
    pub catalog: &'static Catalog,
    pub locale: Locale,
}

impl PublicPlaceView {
    pub fn from_place(place: &MenuPlace, saved_maps_url: Option<&str>, locale: Locale) -> Self {
        let catalog = Catalog::global();
        let (has_hours, hours_json, weekdays) = match &place.hours {
            Some(hours) => (
                true,
                build_hours_json(hours, catalog),
                build_weekday_rows(hours, catalog, locale),
            ),
            None => (false, String::new(), Vec::new()),
        };
        let (address_line, maps_url) = match &place.address {
            Some(addr) => (
                Some(format_address_line(addr)),
                Some(maps_link(saved_maps_url, addr)),
            ),
            None => (None, None),
        };
        Self {
            has_hours,
            hours_json,
            weekdays,
            service_modes: place.service_modes,
            address_line,
            maps_url,
            catalog,
            locale,
        }
    }

    pub fn t(&self, key: &'static str) -> &'static str {
        self.catalog.t(self.locale, key)
    }

    pub fn pt(&self, key: &'static str) -> &'static str {
        self.catalog.t(Locale::PtBr, key)
    }

    pub fn en(&self, key: &'static str) -> &'static str {
        self.catalog.t(Locale::En, key)
    }

    pub fn es(&self, key: &'static str) -> &'static str {
        self.catalog.t(Locale::Es, key)
    }
}

const WEEKDAY_KEYS: [&str; 7] = [
    "menu_place.mon",
    "menu_place.tue",
    "menu_place.wed",
    "menu_place.thu",
    "menu_place.fri",
    "menu_place.sat",
    "menu_place.sun",
];

fn build_weekday_rows(
    hours: &PublicHours,
    catalog: &'static Catalog,
    locale: Locale,
) -> Vec<WeekdayHoursView> {
    WEEKDAY_KEYS
        .into_iter()
        .zip(&hours.weekly)
        .map(|(key, windows)| {
            let text = (!windows.intervals().is_empty()).then(|| format_windows_pt(windows));
            WeekdayHoursView {
                label_pt: catalog.t(Locale::PtBr, key),
                label_en: catalog.t(Locale::En, key),
                label_es: catalog.t(Locale::Es, key),
                label_display: catalog.t(locale, key),
                windows_text: text,
            }
        })
        .collect()
}

fn format_windows_pt(windows: &Windows) -> String {
    windows
        .intervals()
        .iter()
        .map(|&(start, end)| format!("{}–{}", format_minute(start), format_minute(end)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_minute(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

#[derive(Serialize)]
struct HoursBlock<'a> {
    #[serde(rename = "timeZone")]
    time_zone: &'a str,
    weekly: Vec<Vec<[u16; 2]>>,
    exceptions: serde_json::Map<String, serde_json::Value>,
    labels: serde_json::Map<String, serde_json::Value>,
}

fn build_hours_json(hours: &PublicHours, catalog: &'static Catalog) -> String {
    let weekly = hours
        .weekly
        .iter()
        .map(|w| w.intervals().iter().map(|&(s, e)| [s, e]).collect())
        .collect();
    let mut exceptions = serde_json::Map::new();
    let mut latest = hours.latest_exceptions(MAX_EMBEDDED_EXCEPTIONS);
    latest.sort_by_key(|(date, _)| *date);
    for (date, windows) in latest {
        let pairs: Vec<[u16; 2]> = windows.intervals().iter().map(|&(s, e)| [s, e]).collect();
        exceptions.insert(date.to_string(), serde_json::json!(pairs));
    }
    let mut labels = serde_json::Map::new();
    for locale in Locale::ALL {
        // Inside a sentence Portuguese and Spanish write the day in lower case.
        let weekdays: Vec<String> = WEEKDAY_KEYS
            .into_iter()
            .map(|key| match locale {
                Locale::En => catalog.t(locale, key).to_owned(),
                Locale::PtBr | Locale::Es => catalog.t(locale, key).to_lowercase(),
            })
            .collect();
        labels.insert(
            locale.code().to_owned(),
            serde_json::json!({
                "open_until": catalog.t(locale, "menu_place.open_until"),
                "open_24h": catalog.t(locale, "menu_place.open_24h"),
                "at": catalog.t(locale, "menu_place.at"),
                "at_one": catalog.t(locale, "menu_place.at_one"),
                "closed": catalog.t(locale, "menu_place.closed"),
                "closed_opens_today": catalog.t(locale, "menu_place.closed_opens_today"),
                "closed_opens_tomorrow": catalog.t(locale, "menu_place.closed_opens_tomorrow"),
                "closed_opens_day": catalog.t(locale, "menu_place.closed_opens_day"),
                "special_heading": catalog.t(locale, "menu_place.special_days"),
                "weekdays": weekdays,
            }),
        );
    }
    let block = HoursBlock {
        time_zone: &hours.time_zone,
        weekly,
        exceptions,
        labels,
    };
    serde_json::to_string(&block)
        .unwrap_or_default()
        .replace("</", "<\\/")
}
