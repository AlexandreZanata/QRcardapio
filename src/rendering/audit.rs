//! Askama view models and human-readable sentence formatting for `/dashboard/audit`.

use askama::Template;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};

use super::PageMeta;
use crate::domain::audit::AuditAction;
use crate::domain::commerce::business_hours::zone;
use crate::i18n::{Catalog, Locale, format_price};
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
    pub prefix_key: &'static str,
    pub prefix_args: String,
    pub prefix_text: String,
    pub price_change: Option<AuditPriceChange>,
}

pub struct AuditPriceChange {
    pub old_centavos: i64,
    pub old_display: String,
    pub new_centavos: i64,
    pub new_display: String,
    pub between_key: &'static str,
    pub between_text: String,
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
) -> Vec<AuditFilterOption> {
    actors
        .iter()
        .map(|a| {
            let display = a
                .label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&a.email)
                .to_owned();
            AuditFilterOption {
                value: a.account_id.clone(),
                label: display,
                i18n_key: None,
                selected: selected == Some(a.account_id.as_str()),
            }
        })
        .collect()
}

pub fn group_entries_by_day(
    rows: &[AuditEntryRow],
    time_zone_name: &str,
    locale: Locale,
) -> Vec<AuditDayGroup> {
    let tz = zone(time_zone_name).unwrap_or_else(|| jiff::tz::get!("America/Sao_Paulo"));
    let mut groups: Vec<AuditDayGroup> = Vec::new();
    for row in rows {
        let (date_iso, time_label) = format_local_instant(row.created_at_ms, &tz);
        let entry = build_entry_view(row, locale, time_label);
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

fn build_entry_view(row: &AuditEntryRow, locale: Locale, time_label: String) -> AuditEntryView {
    let cat = Catalog::global();
    let actor = resolve_actor_label(row, cat, locale);
    let details: Value = row
        .details_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null);
    let mut price_change = None;

    let (prefix_key, args) = match AuditAction::parse(&row.action) {
        Some(AuditAction::MenuPublished) => {
            ("audit.entry.menu_published", json!({ "actor": actor }))
        }
        Some(AuditAction::MenuUnpublished) => {
            ("audit.entry.menu_unpublished", json!({ "actor": actor }))
        }
        Some(AuditAction::ProductCreated) => {
            if let Some(qty) = row.quantity {
                let source = details.get("source").and_then(Value::as_str);
                let key = match (source, qty == 1) {
                    (Some("ocr"), true) => "audit.entry.products_ocr_one",
                    (Some("ocr"), false) => "audit.entry.products_ocr_many",
                    (Some("unit_copy"), true) => "audit.entry.products_copy_one",
                    (Some("unit_copy"), false) => "audit.entry.products_copy_many",
                    (_, true) => "audit.entry.product_created_one",
                    (_, false) => "audit.entry.product_created_many",
                };
                (key, json!({ "actor": actor, "count": qty }))
            } else {
                let item = resolve_item_name(row, cat, locale);
                (
                    "audit.entry.product_created",
                    json!({ "actor": actor, "item": item }),
                )
            }
        }
        Some(AuditAction::ProductRemoved) => {
            let item = resolve_item_name(row, cat, locale);
            (
                "audit.entry.product_removed",
                json!({ "actor": actor, "item": item }),
            )
        }
        Some(AuditAction::ProductPrice) => {
            let item = resolve_item_name(row, cat, locale);
            if let (Some(old_c), Some(new_c)) = (row.old_centavos, row.new_centavos) {
                let between_key = "audit.entry.price_to";
                price_change = Some(AuditPriceChange {
                    old_centavos: old_c,
                    old_display: format_price(old_c, locale),
                    new_centavos: new_c,
                    new_display: format_price(new_c, locale),
                    between_key,
                    between_text: cat.t(locale, between_key).to_owned(),
                });
                (
                    "audit.entry.product_price_from",
                    json!({ "actor": actor, "item": item }),
                )
            } else {
                (
                    "audit.entry.product_price_unknown",
                    json!({ "actor": actor, "item": item }),
                )
            }
        }
        Some(AuditAction::ProductAvailability) => {
            let item = resolve_item_name(row, cat, locale);
            let available = details
                .get("available")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let key = if available {
                "audit.entry.product_available"
            } else {
                "audit.entry.product_unavailable"
            };
            (key, json!({ "actor": actor, "item": item }))
        }
        Some(AuditAction::CategoryCreated) => {
            let item = resolve_category_name(row, cat, locale);
            (
                "audit.entry.category_created",
                json!({ "actor": actor, "item": item }),
            )
        }
        Some(AuditAction::CategoryRemoved) => {
            let item = resolve_category_name(row, cat, locale);
            let count = row.quantity.unwrap_or(0);
            let key = match count {
                0 => "audit.entry.category_removed_empty",
                1 => "audit.entry.category_removed_one",
                _ => "audit.entry.category_removed_many",
            };
            (key, json!({ "actor": actor, "item": item, "count": count }))
        }
        Some(AuditAction::SettingsChanged) => {
            let fields = human_fields(&details, cat, locale);
            (
                "audit.entry.settings_changed",
                json!({ "actor": actor, "fields": fields }),
            )
        }
        Some(AuditAction::HoursChanged) => ("audit.entry.hours_changed", json!({ "actor": actor })),
        Some(AuditAction::CoverChanged) => {
            let key = if details.get("action").and_then(Value::as_str) == Some("removed") {
                "audit.entry.cover_removed"
            } else {
                "audit.entry.cover_updated"
            };
            (key, json!({ "actor": actor }))
        }
        Some(AuditAction::AddressChanged) => {
            ("audit.entry.address_changed", json!({ "actor": actor }))
        }
        Some(AuditAction::TeamChanged) => {
            let target = row
                .resolved_member_label
                .as_deref()
                .or(row.resolved_member_email.as_deref())
                .unwrap_or_else(|| cat.t(locale, "audit.deleted_account"));
            let role_key = details
                .get("role")
                .and_then(Value::as_str)
                .map(|r| format!("units.role.{r}"))
                .unwrap_or_default();
            let role = if role_key.is_empty() {
                cat.t(locale, "audit.entry.team_member_fallback")
            } else {
                cat.t(locale, &role_key)
            };
            let key = match details.get("action").and_then(Value::as_str) {
                Some("joined") => "audit.entry.team_joined",
                Some("removed") => "audit.entry.team_removed",
                _ => "audit.entry.team_changed",
            };
            (
                key,
                json!({ "actor": actor, "member": target, "role": role }),
            )
        }
        Some(AuditAction::PlatformAccess) => {
            let key = match details.get("action").and_then(Value::as_str) {
                Some("granted") => "audit.entry.platform_granted",
                Some("revoked") => "audit.entry.platform_revoked",
                Some("suspended") => "audit.entry.platform_suspended",
                Some("reinstated") => "audit.entry.platform_reinstated",
                _ => "audit.entry.platform_generic",
            };
            (key, json!({ "actor": actor }))
        }
        None => ("audit.entry.unknown", json!({ "actor": actor })),
    };

    let prefix_args = args.to_string();
    let prefix_text = interpolate(cat.t(locale, prefix_key), &args);
    AuditEntryView {
        time_label,
        prefix_key,
        prefix_args,
        prefix_text,
        price_change,
    }
}

fn resolve_actor_label(row: &AuditEntryRow, cat: &'static Catalog, locale: Locale) -> String {
    match row.actor_kind.as_str() {
        "member" => row
            .actor_label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(row.actor_email.as_deref())
            .unwrap_or_else(|| cat.t(locale, "audit.deleted_account"))
            .to_owned(),
        "assistant" => match row
            .actor_label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(row.actor_email.as_deref())
        {
            Some(name) => format!("{} ({name})", cat.t(locale, "audit.actor.assistant")),
            None => cat.t(locale, "audit.actor.assistant").to_owned(),
        },
        "integration" => cat.t(locale, "audit.actor.integration").to_owned(),
        "kitchen_screen" => cat.t(locale, "audit.actor.kitchen_screen").to_owned(),
        "platform" => cat.t(locale, "audit.actor.platform").to_owned(),
        _ => cat.t(locale, "audit.deleted_account").to_owned(),
    }
}

fn resolve_item_name(row: &AuditEntryRow, cat: &'static Catalog, locale: Locale) -> String {
    row.resolved_product_name
        .as_deref()
        .or(row.resolved_variation_name.as_deref())
        .or(row.resolved_option_name.as_deref())
        .or(row.subject_name.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cat.t(locale, "audit.deleted_product"))
        .to_owned()
}

fn resolve_category_name(row: &AuditEntryRow, cat: &'static Catalog, locale: Locale) -> String {
    row.resolved_category_name
        .as_deref()
        .or(row.subject_name.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cat.t(locale, "audit.deleted_category"))
        .to_owned()
}

fn human_fields(details: &Value, cat: &'static Catalog, locale: Locale) -> String {
    let Some(list) = details.get("fields").and_then(Value::as_array) else {
        return cat.t(locale, "audit.field.generic").to_owned();
    };
    let names: Vec<&str> = list
        .iter()
        .filter_map(Value::as_str)
        .map(|f| match f {
            "name" => cat.t(locale, "audit.field.name"),
            "slug" => cat.t(locale, "audit.field.slug"),
            "description" => cat.t(locale, "audit.field.description"),
            "accent_color" => cat.t(locale, "audit.field.accent_color"),
            "logo" => cat.t(locale, "audit.field.logo"),
            "google_maps_url" | "google_review_url" => cat.t(locale, "audit.field.google_links"),
            "show_hours" => cat.t(locale, "audit.field.show_hours"),
            "show_service_modes" => cat.t(locale, "audit.field.show_service_modes"),
            _ => cat.t(locale, "audit.field.generic"),
        })
        .collect();
    if names.is_empty() {
        cat.t(locale, "audit.field.generic").to_owned()
    } else {
        names.join(", ")
    }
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
        AuditAction::PlatformAccess => "audit.filter.platform_access",
    }
}

fn interpolate(template: &str, args: &Value) -> String {
    let mut out = template.to_owned();
    if let Some(map) = args.as_object() {
        for (k, v) in map {
            let val = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out = out.replace(&format!("{{{k}}}"), &val);
        }
    }
    out
}
