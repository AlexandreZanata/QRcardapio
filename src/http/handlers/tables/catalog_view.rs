//! Catalog view serialization (guest JSON + staff form options) and staff order form parsing
//! for QR Tables, keeping `public.rs` and `sessions.rs` concise.

use serde_json::{Value, json};

use crate::domain::commerce::catalog_snapshot::{
    CatalogAddonGroup, CatalogContent, CatalogProduct,
};
use crate::domain::commerce::order::{OrderAddonSelection, OrderHalfSelection};
use crate::domain::commerce::pricing::MAX_LINE_QUANTITY;
use crate::error::{AppError, AppResult};
use crate::i18n::{Catalog, Locale, format_price};
use crate::rendering::choice_rule::choice_rule_key;
use crate::rendering::tables::{
    PublicTableProduct, TableStaffAddonGroup, TableStaffAddonOption, TableStaffHalfOption,
    TableStaffProductOption,
};

/// Escapes characters that could break out of an inert `<script type="application/json">` tag.
pub(super) fn escape_script_json(raw: String) -> String {
    raw.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn localized<'a>(locale: Locale, pt: &'a str, en: &'a str, es: &'a str) -> &'a str {
    match locale {
        Locale::En if !en.trim().is_empty() => en,
        Locale::Es if !es.trim().is_empty() => es,
        _ => pt,
    }
}

fn can_satisfy_required(product: &CatalogProduct) -> bool {
    product.addon_groups.iter().all(|g| {
        let avail = g.options.iter().filter(|o| o.is_available).count();
        i64::try_from(avail).is_ok_and(|n| n >= g.min_select)
    })
}

fn product_json(p: &CatalogProduct) -> Value {
    // Keep unavailable variations in the array so `validHalfCandidates` in storefront-cart.js
    // matches `domain::commerce::order::lines::assess_lines` (`product.variations.is_empty()`).
    let variations: Vec<Value> = p
        .variations
        .iter()
        .map(|v| {
            json!({
                "id": v.id,
                "name": v.name,
                "name_en": v.name_en,
                "name_es": v.name_es,
                "price_centavos": v.price_centavos,
                "is_available": v.is_available,
            })
        })
        .collect();
    let addon_groups: Vec<Value> = p
        .addon_groups
        .iter()
        .map(|g| {
            let options: Vec<Value> = g
                .options
                .iter()
                .map(|o| {
                    json!({
                        "id": o.id,
                        "name": o.name,
                        "name_en": o.name_en,
                        "name_es": o.name_es,
                        "price_centavos": o.price_centavos,
                        "max_quantity": o.max_quantity,
                        "is_available": o.is_available,
                    })
                })
                .collect();
            json!({
                "id": g.id,
                "name": g.name,
                "name_en": g.name_en,
                "name_es": g.name_es,
                "min_select": g.min_select,
                "max_select": g.max_select,
                "options": options,
            })
        })
        .collect();
    json!({
        "id": p.id,
        "name": p.name,
        "name_en": p.name_en,
        "name_es": p.name_es,
        "price_centavos": p.price_centavos,
        "is_available": p.is_available,
        "half_and_half": p.half_and_half,
        "variations": variations,
        "addon_groups": addon_groups,
    })
}

fn catalog_json_value(catalog_version: i64, content: &CatalogContent, locale: Locale) -> Value {
    let categories: Vec<Value> = content
        .categories
        .iter()
        .filter_map(|cat| {
            let products: Vec<Value> = cat
                .products
                .iter()
                .filter(|p| p.is_available && can_satisfy_required(p))
                .map(product_json)
                .collect();
            (!products.is_empty()).then(|| {
                json!({
                    "id": cat.id,
                    "name": cat.name,
                    "name_en": cat.name_en,
                    "name_es": cat.name_es,
                    "products": products,
                })
            })
        })
        .collect();
    json!({
        "catalog_version": catalog_version,
        "locale": locale.code(),
        "half_and_half_pricing": content.half_and_half_pricing.as_str(),
        "categories": categories,
    })
}

pub(super) fn build_guest_catalog(
    catalog_version: i64,
    content: &CatalogContent,
    locale: Locale,
) -> AppResult<(Vec<PublicTableProduct>, String, String)> {
    let mut products = Vec::new();
    for cat in &content.categories {
        for p in &cat.products {
            if !p.is_available || !can_satisfy_required(p) {
                continue;
            }
            let avail_vars: Vec<_> = p.variations.iter().filter(|v| v.is_available).collect();
            if !p.variations.is_empty() && avail_vars.is_empty() {
                continue;
            }
            let min_price = if avail_vars.is_empty() {
                p.price_centavos
            } else {
                avail_vars
                    .iter()
                    .map(|v| v.price_centavos)
                    .min()
                    .unwrap_or(p.price_centavos)
            };
            let has_variations = !avail_vars.is_empty();
            products.push(PublicTableProduct {
                id: p.id.clone(),
                name: localized(locale, &p.name, &p.name_en, &p.name_es).to_owned(),
                price: format_price(min_price, locale),
                has_variations,
                half_and_half: p.half_and_half,
            });
        }
    }
    let catalog_json = escape_script_json(
        serde_json::to_string(&catalog_json_value(catalog_version, content, locale))
            .map_err(|e| AppError::Internal(format!("table catalog json failed: {e}")))?,
    );
    let i18n = Catalog::global();
    let keys = [
        "commerce.catalog.variations",
        "storefront.option_exact_one",
        "storefront.option_exact_many",
        "storefront.option_upto_one",
        "storefront.option_upto_many",
        "storefront.option_range",
        "storefront.required_badge",
        "storefront.invalid_options",
        "storefront.whole_item",
        "storefront.half_and_half_label",
        "tables.public.cart_items_one",
        "tables.public.cart_items_many",
        "tables.public.cart_remove",
        "tables.public.cart_note_label",
        "tables.public.msg_cart_updated",
        "tables.public.msg_call_ok",
        "tables.public.msg_call_err",
        "tables.public.msg_order_ok",
        "tables.public.msg_order_err",
        "tables.public.msg_order_repriced",
    ];
    let mut dict = serde_json::Map::new();
    for key in keys {
        dict.insert(
            key.to_owned(),
            Value::String(i18n.t(locale, key).to_owned()),
        );
    }
    let i18n_json = escape_script_json(
        serde_json::to_string(&Value::Object(dict))
            .map_err(|e| AppError::Internal(format!("table i18n json failed: {e}")))?,
    );
    Ok((products, catalog_json, i18n_json))
}

fn available_options_count(group: &CatalogAddonGroup) -> usize {
    group.options.iter().filter(|o| o.is_available).count()
}

pub(super) struct StaffCatalogView {
    pub products: Vec<TableStaffProductOption>,
    pub addon_groups: Vec<TableStaffAddonGroup>,
    pub half_options: Vec<TableStaffHalfOption>,
    pub catalog_json: String,
}

pub(super) fn build_staff_catalog(
    catalog_version: i64,
    content: &CatalogContent,
    locale: Locale,
) -> AppResult<StaffCatalogView> {
    let mut products = Vec::new();
    let mut addon_groups = Vec::new();
    let mut seen_groups = std::collections::BTreeSet::new();
    let mut half_options = Vec::new();

    for cat in &content.categories {
        for p in &cat.products {
            if !p.is_available || !can_satisfy_required(p) {
                continue;
            }
            let avail_vars: Vec<_> = p.variations.iter().filter(|v| v.is_available).collect();
            if !p.variations.is_empty() && avail_vars.is_empty() {
                continue;
            }
            let group_ids: Vec<&str> = p
                .addon_groups
                .iter()
                .filter(|g| available_options_count(g) > 0)
                .map(|g| g.id.as_str())
                .collect();
            for g in &p.addon_groups {
                if available_options_count(g) > 0 && seen_groups.insert(g.id.as_str()) {
                    addon_groups.push(TableStaffAddonGroup {
                        id: g.id.clone(),
                        name: localized(locale, &g.name, &g.name_en, &g.name_es).to_owned(),
                        min_select: g.min_select,
                        max_select: g.max_select,
                        rule_key: choice_rule_key(g.min_select, g.max_select),
                        options: g
                            .options
                            .iter()
                            .filter(|o| o.is_available)
                            .map(|o| TableStaffAddonOption {
                                id: o.id.clone(),
                                name: localized(locale, &o.name, &o.name_en, &o.name_es).to_owned(),
                                price_centavos: o.price_centavos,
                                price_label: format_price(o.price_centavos, locale),
                                max_quantity: o.max_quantity,
                            })
                            .collect(),
                    });
                }
            }
            let groups_attr = group_ids.join(" ");
            let p_name = localized(locale, &p.name, &p.name_en, &p.name_es);
            if avail_vars.is_empty() {
                let price_label = format_price(p.price_centavos, locale);
                products.push(TableStaffProductOption {
                    value: p.id.clone(),
                    label: format!("{p_name} — {price_label}"),
                    price_centavos: p.price_centavos,
                    addon_groups: groups_attr,
                    half_and_half: p.half_and_half,
                });
                if p.half_and_half {
                    half_options.push(TableStaffHalfOption {
                        value: p.id.clone(),
                        label: p_name.to_owned(),
                    });
                }
            } else {
                for v in avail_vars {
                    let v_name = localized(locale, &v.name, &v.name_en, &v.name_es);
                    let price_label = format_price(v.price_centavos, locale);
                    let value = format!("{}:{}", p.id, v.id);
                    products.push(TableStaffProductOption {
                        value: value.clone(),
                        label: format!("{p_name} ({v_name}) — {price_label}"),
                        price_centavos: v.price_centavos,
                        addon_groups: groups_attr.clone(),
                        half_and_half: p.half_and_half,
                    });
                    if p.half_and_half {
                        half_options.push(TableStaffHalfOption {
                            value,
                            label: format!("{p_name} ({v_name})"),
                        });
                    }
                }
            }
        }
    }

    let catalog_json = escape_script_json(
        serde_json::to_string(&catalog_json_value(catalog_version, content, locale))
            .map_err(|e| AppError::Internal(format!("table staff catalog json failed: {e}")))?,
    );

    Ok(StaffCatalogView {
        products,
        addon_groups,
        half_options,
        catalog_json,
    })
}

pub(super) struct ParsedStaffOrder {
    pub tab_id: String,
    pub idempotency_key: Option<String>,
    pub catalog_version: Option<i64>,
    pub product_id: String,
    pub variation_id: Option<String>,
    pub quantity: i64,
    pub addons: Vec<OrderAddonSelection>,
    pub half: Option<OrderHalfSelection>,
    pub note: String,
    pub item_note: String,
}

fn split_product_var(raw: &str) -> (&str, Option<String>) {
    match raw.split_once(':') {
        Some((p, v)) if !v.trim().is_empty() => (p.trim(), Some(v.trim().to_owned())),
        _ => (raw.trim(), None),
    }
}

pub(super) fn extract_csrf(fields: &[(String, String)]) -> &str {
    fields
        .iter()
        .find(|(k, _)| k == "_csrf")
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

pub(super) fn parse_staff_order_fields(fields: &[(String, String)]) -> AppResult<ParsedStaffOrder> {
    let mut tab_id = String::new();
    let mut idempotency_key = None;
    let mut catalog_version = None;
    let mut raw_product = String::new();
    let mut explicit_variation = None;
    let mut quantity = 1_i64;
    let mut addons: Vec<OrderAddonSelection> = Vec::new();
    let mut half_raw: Option<String> = None;
    let mut half_product_id: Option<String> = None;
    let mut half_variation_id: Option<String> = None;
    let mut note = String::new();
    let mut item_note = String::new();

    for (key, value) in fields {
        let trimmed = value.trim();
        if let Some(option_id) = key.strip_prefix("addon_qty:") {
            if trimmed.is_empty() || trimmed == "0" {
                continue;
            }
            let qty: i64 = trimmed
                .parse()
                .ok()
                .filter(|&q| (1..=MAX_LINE_QUANTITY).contains(&q))
                .ok_or(AppError::Validation("error.tables_invalid_quantity"))?;
            addons.push(OrderAddonSelection {
                option_id: option_id.to_owned(),
                quantity: qty,
            });
            continue;
        }
        match key.as_str() {
            "tab_id" => tab_id = trimmed.to_owned(),
            "idempotency_key" if !trimmed.is_empty() => idempotency_key = Some(trimmed.to_owned()),
            "catalog_version" if !trimmed.is_empty() => {
                catalog_version = Some(
                    trimmed
                        .parse()
                        .map_err(|_| AppError::Validation("commerce.invalid_checkout"))?,
                );
            }
            "product_id" => raw_product = trimmed.to_owned(),
            "variation_id" if !trimmed.is_empty() => explicit_variation = Some(trimmed.to_owned()),
            "quantity" if !trimmed.is_empty() => {
                let parsed: i64 = trimmed
                    .parse()
                    .map_err(|_| AppError::Validation("error.tables_invalid_quantity"))?;
                quantity = if parsed == 0 {
                    1
                } else if (1..=MAX_LINE_QUANTITY).contains(&parsed) {
                    parsed
                } else {
                    return Err(AppError::Validation("error.tables_invalid_quantity"));
                };
            }
            "addon" if !trimmed.is_empty() => addons.push(OrderAddonSelection {
                option_id: trimmed.to_owned(),
                quantity: 1,
            }),
            "half" if !trimmed.is_empty() => half_raw = Some(trimmed.to_owned()),
            "half_product_id" if !trimmed.is_empty() => half_product_id = Some(trimmed.to_owned()),
            "half_variation_id" if !trimmed.is_empty() => {
                half_variation_id = Some(trimmed.to_owned())
            }
            "note" => note = value.clone(),
            "item_note" => item_note = value.clone(),
            _ => {}
        }
    }

    let (product_id, split_var) = split_product_var(&raw_product);
    let variation_id = explicit_variation.or(split_var);
    let half = match half_product_id.or(half_raw) {
        Some(raw) => {
            let (pid, h_split_var) = split_product_var(&raw);
            Some(OrderHalfSelection {
                product_id: pid.to_owned(),
                variation_id: half_variation_id.or(h_split_var),
            })
        }
        None if half_variation_id.is_some() => {
            return Err(AppError::Validation("commerce.invalid_checkout"));
        }
        None => None,
    };

    Ok(ParsedStaffOrder {
        tab_id,
        idempotency_key,
        catalog_version,
        product_id: product_id.to_owned(),
        variation_id,
        quantity,
        addons,
        half,
        note,
        item_note,
    })
}
