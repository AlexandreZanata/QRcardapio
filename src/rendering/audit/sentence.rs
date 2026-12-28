//! What a history row says: the change as a sentence, and the person below it.

use serde_json::Value;

use super::parts::{AuditPart, Price, counted, sentence, translated, words};
use crate::domain::audit::AuditAction;
use crate::i18n::{Catalog, Locale, format_price};
use crate::infrastructure::database::queries::audit::AuditEntryRow;

/// The person of the row and, for an assistant, the account that uses it.
pub(super) fn person(row: &AuditEntryRow, me: &str, locale: Locale) -> Vec<AuditPart> {
    let account = if row.actor_account_id.as_deref() == Some(me) {
        Some(translated(locale, "audit.you"))
    } else {
        name_of(row.actor_label.as_deref(), row.actor_email.as_deref())
    };
    let own = |key| vec![translated(locale, key)];
    match row.actor_kind.as_str() {
        "assistant" => own("audit.actor.assistant")
            .into_iter()
            .chain(account)
            .collect(),
        "integration" => own("audit.actor.integration"),
        "kitchen_screen" => own("audit.actor.kitchen_screen"),
        "platform" => own("audit.actor.platform"),
        _ => account.map_or_else(|| own("audit.actor.deleted"), |account| vec![account]),
    }
}

/// The name that the owner gave in the invitation, or the e-mail.
fn name_of(label: Option<&str>, email: Option<&str>) -> Option<AuditPart> {
    label
        .filter(|label| !label.trim().is_empty())
        .or(email)
        .map(|name| AuditPart::Name(name.to_owned()))
}

pub(super) fn change(row: &AuditEntryRow, locale: Locale) -> Vec<AuditPart> {
    let details: Value = row
        .details_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or(Value::Null);
    let detail = |name: &str| details.get(name).and_then(Value::as_str);
    let plain = |key: &str| sentence(locale, key, Vec::new());
    let about = |key: &str, item: AuditPart| sentence(locale, key, vec![("item", vec![item])]);
    let product = || item_name(row).unwrap_or_else(|| translated(locale, gone_item_key(row)));

    match AuditAction::parse(&row.action) {
        Some(AuditAction::MenuPublished) => plain("audit.entry.menu_published"),
        Some(AuditAction::MenuUnpublished) => plain("audit.entry.menu_unpublished"),
        Some(AuditAction::ProductCreated) => match (row.quantity, item_name(row)) {
            (Some(count), _) => counted(locale, created_key(detail("source"), count), count),
            (None, Some(item)) => about("audit.entry.product_created", item),
            (None, None) => plain("audit.entry.product_created_gone"),
        },
        Some(AuditAction::ProductRemoved) => about("audit.entry.product_removed", product()),
        Some(AuditAction::ProductPrice) => {
            let price = |centavos: Option<i64>| {
                let centavos = centavos.unwrap_or(0);
                Price {
                    centavos,
                    display: format_price(centavos, locale),
                }
            };
            sentence(
                locale,
                "audit.entry.product_price",
                vec![
                    ("item", vec![product()]),
                    ("old", vec![AuditPart::OldPrice(price(row.old_centavos))]),
                    ("new", vec![AuditPart::NewPrice(price(row.new_centavos))]),
                ],
            )
        }
        Some(AuditAction::ProductAvailability) => {
            let available = details.get("available").and_then(Value::as_bool) == Some(true);
            let key = if available {
                "audit.entry.product_available"
            } else {
                "audit.entry.product_unavailable"
            };
            about(key, product())
        }
        Some(AuditAction::CategoryCreated) => match category_name(row) {
            Some(item) => about("audit.entry.category_created", item),
            None => plain("audit.entry.category_created_gone"),
        },
        Some(AuditAction::CategoryRemoved) => {
            let item =
                category_name(row).unwrap_or_else(|| translated(locale, "audit.deleted_category"));
            let count = row.quantity.unwrap_or(0);
            let key = match count {
                0 => "audit.entry.category_removed_empty",
                1 => "audit.entry.category_removed_one",
                _ => "audit.entry.category_removed_many",
            };
            let count = words(locale, |_| count.to_string());
            sentence(
                locale,
                key,
                vec![("item", vec![item]), ("count", vec![count])],
            )
        }
        Some(AuditAction::SettingsChanged) => fields_changed(&details, locale),
        Some(AuditAction::HoursChanged) => match detail("part") {
            Some("exception") => plain("audit.entry.hours_exception"),
            Some("exception_removed") => plain("audit.entry.hours_exception_removed"),
            None if details.get("fields").is_some() => fields_changed(&details, locale),
            _ => plain("audit.entry.hours_changed"),
        },
        Some(AuditAction::CoverChanged) => plain(match detail("action") {
            Some("removed") => "audit.entry.cover_removed",
            _ => "audit.entry.cover_updated",
        }),
        Some(AuditAction::AddressChanged) => plain("audit.entry.address_changed"),
        Some(AuditAction::TeamChanged) => {
            let member = name_of(
                row.resolved_member_label.as_deref(),
                row.resolved_member_email.as_deref(),
            )
            .unwrap_or_else(|| translated(locale, "audit.deleted_account"));
            let role = detail("role").map_or_else(
                || translated(locale, "audit.entry.team_member_fallback"),
                |role| translated(locale, &format!("units.role.{role}")),
            );
            let key = match detail("action") {
                Some("joined") => "audit.entry.team_joined",
                Some("removed") => "audit.entry.team_removed",
                _ => "audit.entry.team_changed",
            };
            sentence(
                locale,
                key,
                vec![("member", vec![member]), ("role", vec![role])],
            )
        }
        Some(AuditAction::DataExported) => plain("audit.entry.data_exported"),
        Some(AuditAction::PlatformAccess) => plain(match detail("action") {
            Some("granted") => "audit.entry.platform_granted",
            Some("revoked") => "audit.entry.platform_revoked",
            Some("suspended") => "audit.entry.platform_suspended",
            Some("reinstated") => "audit.entry.platform_reinstated",
            _ => "audit.entry.platform_generic",
        }),
        None => plain("audit.entry.unknown"),
    }
}

fn created_key(source: Option<&str>, count: i64) -> &'static str {
    match (source, count == 1) {
        (Some("ocr"), true) => "audit.entry.products_ocr_one",
        (Some("ocr"), false) => "audit.entry.products_ocr_many",
        (Some("unit_copy"), true) => "audit.entry.products_copy_one",
        (Some("unit_copy"), false) => "audit.entry.products_copy_many",
        (_, true) => "audit.entry.product_created_one",
        (_, false) => "audit.entry.product_created_many",
    }
}

/// The product, `Pizza Calabresa (Grande)` for a variation or `Borda: Catupiry` for an extra.
fn item_name(row: &AuditEntryRow) -> Option<AuditPart> {
    let product = row.resolved_product_name.as_deref();
    let name = match (
        row.resolved_variation_name.as_deref(),
        row.resolved_option_name.as_deref(),
    ) {
        (Some(variation), _) => product.map_or_else(
            || variation.to_owned(),
            |product| format!("{product} ({variation})"),
        ),
        (None, Some(option)) => row
            .resolved_group_name
            .as_deref()
            .map_or_else(|| option.to_owned(), |group| format!("{group}: {option}")),
        (None, None) => product.or(row.subject_name.as_deref())?.to_owned(),
    };
    Some(AuditPart::Name(name))
}

fn gone_item_key(row: &AuditEntryRow) -> &'static str {
    match row.subject_kind.as_deref() {
        Some("variation" | "addon_option") => "audit.deleted_option",
        _ => "audit.deleted_product",
    }
}

fn category_name(row: &AuditEntryRow) -> Option<AuditPart> {
    row.resolved_category_name
        .as_deref()
        .or(row.subject_name.as_deref())
        .map(|name| AuditPart::Name(name.to_owned()))
}

fn fields_changed(details: &Value, locale: Locale) -> Vec<AuditPart> {
    let mut keys: Vec<&str> = Vec::new();
    for field in details
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let key = field_key(field);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        keys.push("audit.field.generic");
    }
    let last = keys.len() - 1;
    let mut fields = Vec::new();
    for (i, key) in keys.into_iter().enumerate() {
        if i > 0 && i == last {
            fields.push(words(locale, |l| {
                format!(" {} ", Catalog::global().t(l, "audit.list_and"))
            }));
        } else if i > 0 {
            fields.push(words(locale, |_| ", ".to_owned()));
        }
        fields.push(translated(locale, key));
    }
    sentence(
        locale,
        "audit.entry.fields_changed",
        vec![("fields", fields)],
    )
}

fn field_key(field: &str) -> &'static str {
    match field {
        "name" => "audit.field.name",
        "slug" => "audit.field.slug",
        "description" => "audit.field.description",
        "accent_color" => "audit.field.accent_color",
        "logo" => "audit.field.logo",
        "google_maps_url" | "google_review_url" => "audit.field.google_links",
        "show_hours" => "audit.field.show_hours",
        "show_service_modes" => "audit.field.show_service_modes",
        "show_address" => "audit.field.show_address",
        "time_zone" => "audit.field.time_zone",
        "delivery" => "audit.field.delivery",
        "pickup" => "audit.field.pickup",
        "minimum" => "audit.field.minimum",
        "acceptance_minutes" => "audit.field.acceptance_minutes",
        _ => "audit.field.generic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(parts: &[AuditPart], locale: Locale) -> String {
        parts
            .iter()
            .map(|part| match (part, locale) {
                (AuditPart::Words(words), Locale::PtBr) => words.pt.clone(),
                (AuditPart::Words(words), Locale::En) => words.en.clone(),
                (AuditPart::Words(words), Locale::Es) => words.es.clone(),
                (AuditPart::Name(name), _) => name.clone(),
                (AuditPart::OldPrice(price) | AuditPart::NewPrice(price), _) => {
                    price.display.clone()
                }
            })
            .collect()
    }

    #[test]
    fn changed_fields_are_a_list_without_repeats_in_every_language() {
        let fields =
            |names: &[&str]| fields_changed(&serde_json::json!({ "fields": names }), Locale::PtBr);
        let one = fields(&["google_maps_url", "google_review_url"]);
        assert_eq!(text(&one, Locale::PtBr), "Alterou os links do Google");
        let two = fields(&["show_hours", "show_service_modes"]);
        assert_eq!(
            text(&two, Locale::PtBr),
            "Alterou a exibição dos horários e a exibição de entrega e retirada"
        );
        let three = fields(&["name", "slug", "minimum"]);
        assert_eq!(
            text(&three, Locale::PtBr),
            "Alterou o nome, o link do cardápio e o pedido mínimo"
        );
        assert_eq!(
            text(&three, Locale::En),
            "Changed the name, the menu link and the minimum order"
        );
        assert_eq!(
            text(&three, Locale::Es),
            "Se hicieron cambios en el nombre, el enlace del menú y el pedido mínimo"
        );
    }
}
