//! Askama view models for `/dashboard/audit`.

mod parts;
mod sentence;

use askama::Template;
use chrono::{DateTime, NaiveDate, Utc};

pub use self::parts::AuditPart;
use super::PageMeta;
use crate::domain::audit::AuditAction;
use crate::domain::commerce::business_hours::zone;
use crate::i18n::{Catalog, Locale};
use crate::infrastructure::database::queries::audit::{AuditActorOption, AuditEntryRow};

#[derive(Template)]
#[template(path = "dashboard/audit.html")]
pub struct AuditTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub selected_action: String,
    pub selected_person: String,
    pub has_filters: bool,
    pub action_options: Vec<AuditFilterOption>,
    pub actor_options: Vec<AuditFilterOption>,
    pub days: Vec<AuditDayGroup>,
    pub older_url: Option<String>,
}

pub struct AuditFilterOption {
    pub value: String,
    pub label: String,
    pub i18n_key: Option<&'static str>,
    pub selected: bool,
}

pub struct AuditDayGroup {
    pub date_iso: String,
    pub date_label: String,
    pub entries: Vec<AuditEntryView>,
}

pub struct AuditEntryView {
    pub time_label: String,
    pub mark: AuditMark,
    pub change: Vec<AuditPart>,
    pub person: Vec<AuditPart>,
}

pub fn build_action_options(
    locale: Locale,
    selected: Option<AuditAction>,
) -> Vec<AuditFilterOption> {
    let catalog = Catalog::global();
    AuditAction::ALL
        .into_iter()
        .map(|action| {
            let key = action_filter_key(action);
            AuditFilterOption {
                value: action.as_str().to_owned(),
                label: catalog.t(locale, key).to_owned(),
                i18n_key: Some(key),
                selected: selected == Some(action),
            }
        })
        .collect()
}

pub fn build_actor_options(
    actors: &[AuditActorOption],
    selected: Option<&str>,
    me: &str,
    locale: Locale,
) -> Vec<AuditFilterOption> {
    actors
        .iter()
        .map(|a| {
            let i18n_key = (a.account_id == me).then_some("audit.you");
            let name = a.label.as_deref().filter(|s| !s.trim().is_empty());
            AuditFilterOption {
                value: a.account_id.clone(),
                label: i18n_key
                    .map(|key| Catalog::global().t(locale, key))
                    .or(name)
                    .unwrap_or(&a.email)
                    .to_owned(),
                i18n_key,
                selected: selected == Some(a.account_id.as_str()),
            }
        })
        .collect()
}

pub fn group_entries_by_day(
    rows: &[AuditEntryRow],
    time_zone_name: &str,
    me: &str,
    locale: Locale,
) -> Vec<AuditDayGroup> {
    let tz = zone(time_zone_name).unwrap_or_else(|| jiff::tz::get!("America/Sao_Paulo"));
    let mut groups: Vec<AuditDayGroup> = Vec::new();
    for row in rows {
        let (date_iso, time_label) = format_local_instant(row.created_at_ms, &tz);
        let entry = AuditEntryView {
            time_label,
            mark: mark(&row.action),
            change: sentence::change(row, locale),
            person: sentence::person(row, me, locale),
        };
        if let Some(last) = groups.last_mut()
            && last.date_iso == date_iso
        {
            last.entries.push(entry);
            continue;
        }
        let date_label = NaiveDate::parse_from_str(&date_iso, "%Y-%m-%d").map_or_else(
            |_| date_iso.clone(),
            |d| super::analytics::format_date(d, locale),
        );
        groups.push(AuditDayGroup {
            date_iso,
            date_label,
            entries: vec![entry],
        });
    }
    groups
}

fn format_local_instant(ms: i64, tz: &jiff::tz::TimeZone) -> (String, String) {
    let fallback = DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_default();
    let Ok(ts) = jiff::Timestamp::from_millisecond(ms) else {
        return (
            fallback.format("%Y-%m-%d").to_string(),
            fallback.format("%H:%M").to_string(),
        );
    };
    let dt = tz.to_datetime(ts);
    (
        format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day()),
        format!("{:02}:{:02}", dt.hour(), dt.minute()),
    )
}

/// The mark in front of a row, which tells the kind of change at a glance.
pub struct AuditMark {
    pub icon: &'static str,
    pub group: &'static str,
}

fn mark(action: &str) -> AuditMark {
    let (icon, group) = match AuditAction::parse(action) {
        Some(AuditAction::MenuPublished | AuditAction::MenuUnpublished) => {
            ("publish", "publication")
        }
        Some(
            AuditAction::ProductCreated
            | AuditAction::ProductRemoved
            | AuditAction::ProductPrice
            | AuditAction::ProductAvailability
            | AuditAction::CategoryCreated
            | AuditAction::CategoryRemoved,
        ) => ("menu", "menu"),
        Some(AuditAction::HoursChanged) => ("pending", "hours"),
        Some(AuditAction::TeamChanged) => ("users", "team"),
        Some(AuditAction::DataExported) => ("download", "settings"),
        Some(AuditAction::PlatformAccess) => ("lock", "platform"),
        Some(
            AuditAction::SettingsChanged | AuditAction::CoverChanged | AuditAction::AddressChanged,
        )
        | None => ("settings", "settings"),
    };
    AuditMark { icon, group }
}

fn action_filter_key(action: AuditAction) -> &'static str {
    match action {
        AuditAction::MenuPublished => "audit.filter.menu_published",
        AuditAction::MenuUnpublished => "audit.filter.menu_unpublished",
        AuditAction::ProductCreated => "audit.filter.product_created",
        AuditAction::ProductRemoved => "audit.filter.product_removed",
        AuditAction::ProductPrice => "audit.filter.product_price",
        AuditAction::ProductAvailability => "audit.filter.product_availability",
        AuditAction::CategoryCreated => "audit.filter.category_created",
        AuditAction::CategoryRemoved => "audit.filter.category_removed",
        AuditAction::SettingsChanged => "audit.filter.settings_changed",
        AuditAction::HoursChanged => "audit.filter.hours_changed",
        AuditAction::CoverChanged => "audit.filter.cover_changed",
        AuditAction::AddressChanged => "audit.filter.address_changed",
        AuditAction::TeamChanged => "audit.filter.team_changed",
        AuditAction::DataExported => "audit.filter.data_exported",
        AuditAction::PlatformAccess => "audit.filter.platform_access",
    }
}
