//! Opt-in public menu profile (hours, service modes, postal address, and cover image).

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::domain::commerce::business_hours::{Schedule, Windows};
use crate::domain::commerce::customer::PostalAddress;
use crate::error::AppResult;

/// Stored per-establishment switches, postal address, and optional custom cover photo.
/// Absence of a row means every option is off and the default cover behavior applies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublicMenuProfile {
    pub show_hours: bool,
    pub show_service_modes: bool,
    pub show_address: bool,
    pub street: String,
    pub street_number: String,
    pub complement: String,
    pub neighborhood: String,
    pub city: String,
    pub uf: String,
    pub cep: String,
    pub cover_asset_id: Option<String>,
    pub updated_at: String,
}

impl PublicMenuProfile {
    pub fn has_any_address_input(&self) -> bool {
        [
            self.street.as_str(),
            self.street_number.as_str(),
            self.complement.as_str(),
            self.neighborhood.as_str(),
            self.city.as_str(),
            self.uf.as_str(),
            self.cep.as_str(),
        ]
        .iter()
        .any(|s| !s.trim().is_empty())
    }

    pub fn postal_address(&self) -> PostalAddress {
        PostalAddress {
            street: self.street.clone(),
            street_number: self.street_number.clone(),
            complement: self.complement.clone(),
            neighborhood: self.neighborhood.clone(),
            city: self.city.clone(),
            uf: self.uf.clone(),
            cep: self.cep.clone(),
            reference: String::new(),
        }
    }

    /// Returns a normalized address when the switch is on or any address field is filled.
    /// Allows all fields empty when `show_address` is false.
    pub fn validate_address(&self) -> AppResult<Option<PostalAddress>> {
        if !self.show_address && !self.has_any_address_input() {
            return Ok(None);
        }
        let mut normalized = self.postal_address().normalized()?;
        normalized.reference.clear();
        Ok(Some(normalized))
    }

    /// The message of each address field that has to be corrected, in the order of the form.
    pub fn address_errors(&self) -> Vec<(&'static str, &'static str)> {
        if !self.show_address && !self.has_any_address_input() {
            return Vec::new();
        }
        let address = self.postal_address();
        address
            .invalid_fields()
            .into_iter()
            .map(|field| {
                let key = match field {
                    "street" if self.street.trim().is_empty() => "settings.address_error.street",
                    "street_number" if self.street_number.trim().is_empty() => {
                        "settings.address_error.street_number"
                    }
                    "neighborhood" if self.neighborhood.trim().is_empty() => {
                        "settings.address_error.neighborhood"
                    }
                    "city" if self.city.trim().is_empty() => "settings.address_error.city",
                    "uf" => "settings.address_error.uf",
                    "cep" => "settings.address_error.cep",
                    _ => "settings.address_error.too_long",
                };
                (field, key)
            })
            .collect()
    }

    pub fn published_address(&self) -> Option<PostalAddress> {
        if !self.show_address {
            return None;
        }
        let mut address = self.postal_address().normalized().ok()?;
        address.reference.clear();
        Some(address)
    }

    pub fn apply_address(&mut self, address: Option<PostalAddress>) {
        match address {
            Some(addr) => {
                self.street = addr.street;
                self.street_number = addr.street_number;
                self.complement = addr.complement;
                self.neighborhood = addr.neighborhood;
                self.city = addr.city;
                self.uf = addr.uf;
                self.cep = addr.cep;
            }
            None => {
                self.street.clear();
                self.street_number.clear();
                self.complement.clear();
                self.neighborhood.clear();
                self.city.clear();
                self.uf.clear();
                self.cep.clear();
            }
        }
    }
}

/// Public subset of business hours: excludes operational pause, minimum order, and acceptance time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicHours {
    pub time_zone: String,
    pub weekly: [Windows; 7],
    #[serde(default)]
    pub exceptions: BTreeMap<NaiveDate, Windows>,
}

impl PublicHours {
    pub fn from_schedule(schedule: &Schedule) -> Option<Self> {
        let has_weekly = schedule.weekly.iter().any(|w| !w.intervals().is_empty());
        if !has_weekly {
            return None;
        }
        Some(Self {
            time_zone: schedule.settings.time_zone.clone(),
            weekly: schedule.weekly.clone(),
            exceptions: schedule.exceptions.clone(),
        })
    }

    pub fn latest_exceptions(&self, limit: usize) -> Vec<(NaiveDate, &Windows)> {
        self.exceptions
            .iter()
            .rev()
            .take(limit)
            .map(|(date, windows)| (*date, windows))
            .collect()
    }
}

/// Opt-in location and schedule section carried on `MenuSnapshot` and stored snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuPlace {
    #[serde(default)]
    pub hours: Option<PublicHours>,
    #[serde(default)]
    pub service_modes: Option<(bool, bool)>,
    #[serde(default)]
    pub address: Option<PostalAddress>,
}

impl MenuPlace {
    pub fn from_profile_and_schedule(
        profile: &PublicMenuProfile,
        schedule: &Schedule,
    ) -> Option<Self> {
        let hours = if profile.show_hours {
            PublicHours::from_schedule(schedule)
        } else {
            None
        };
        let service_modes = if profile.show_service_modes
            && (schedule.settings.delivery || schedule.settings.pickup)
        {
            Some((schedule.settings.delivery, schedule.settings.pickup))
        } else {
            None
        };
        let address = profile.published_address();
        let place = Self {
            hours,
            service_modes,
            address,
        };
        (!place.is_empty()).then_some(place)
    }

    pub fn is_empty(&self) -> bool {
        self.hours.is_none() && self.service_modes.is_none() && self.address.is_none()
    }
}

/// Formats a Brazilian 8-digit CEP as `XXXXX-XXX`.
pub fn format_cep(raw: &str) -> String {
    if raw.len() == 8 && raw.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}", &raw[..5], &raw[5..])
    } else {
        raw.to_owned()
    }
}

/// Formats a validated address as a single human-readable line (without `reference`).
pub fn format_address_line(addr: &PostalAddress) -> String {
    let mut line = format!("{}, {}", addr.street, addr.street_number);
    if !addr.complement.is_empty() {
        line.push_str(" - ");
        line.push_str(&addr.complement);
    }
    line.push_str(" - ");
    line.push_str(&addr.neighborhood);
    line.push_str(", ");
    line.push_str(&addr.city);
    line.push_str(" - ");
    line.push_str(&addr.uf);
    if !addr.cep.is_empty() {
        line.push_str(", ");
        line.push_str(&format_cep(&addr.cep));
    }
    line
}

/// Returns the saved Google Maps link when present, otherwise a Maps search link for the address.
pub fn maps_link(saved_url: Option<&str>, addr: &PostalAddress) -> String {
    if let Some(url) = saved_url.map(str::trim).filter(|u| !u.is_empty()) {
        return url.to_owned();
    }
    let query = format_address_line(addr);
    format!(
        "https://www.google.com/maps/search/?api=1&query={}",
        encode_query_component(&query)
    )
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else if byte == b' ' {
            out.push('+');
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}
