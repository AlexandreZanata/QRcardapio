//! Strict DTOs and per-line validation for QR Connect batch catalog imports.

use std::collections::HashSet;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::catalog_types::{desc_text, opt_text, req_text};
use crate::domain::connect::writes::{
    PRODUCT_DESC_MAX, PRODUCT_NAME_MAX, deserialize_object_vec_up_to, reject_null,
    validate_product_price, validate_required_text,
};
use crate::domain::product::Product;
use crate::error::AppError;

pub const MAX_IMPORT_ITEMS: usize = 200;
pub const IMPORT_MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_CLIENT_REF_LEN: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCatalogRequest {
    #[serde(deserialize_with = "bounded_items")]
    pub items: Vec<ImportCatalogItem>,
}

/// A body of 1 MiB fits hundreds of thousands of empty items: one more than the limit is enough to
/// refuse them.
fn bounded_items<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ImportCatalogItem>, D::Error> {
    deserialize_object_vec_up_to(deserializer, MAX_IMPORT_ITEMS + 1)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCatalogItem {
    #[serde(default, deserialize_with = "reject_null")]
    pub client_ref: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub category_id: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub price_centavos: Option<i64>,
    #[serde(default, deserialize_with = "reject_null")]
    pub available: Option<bool>,
    #[serde(default, deserialize_with = "reject_null")]
    pub visible: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportLineError {
    pub line: usize,
    pub client_ref: Option<String>,
    pub code: &'static str,
}

pub(super) enum StagedItem {
    Create {
        line: usize,
        client_ref: Option<String>,
        product: Product,
    },
    Update {
        line: usize,
        client_ref: Option<String>,
        id: String,
        category_id: Option<String>,
        name: Option<String>,
        name_en: Option<String>,
        name_es: Option<String>,
        description: Option<String>,
        description_en: Option<String>,
        description_es: Option<String>,
        price_centavos: Option<i64>,
        available: Option<bool>,
    },
}

/// Used ONLY to report per-line errors when strict JSON parsing failed on a valid outer
/// `{"items": [...]}` object. Never used for writing (duplicate keys are invisible to `Value`).
pub fn parse_import_errors_from_raw(bytes: &[u8]) -> Option<Vec<ImportLineError>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let Value::Object(map) = value else {
        return None;
    };
    if map.len() != 1 {
        return None;
    }
    let Value::Array(arr) = map.get("items")? else {
        return None;
    };
    if arr.is_empty() || arr.len() > MAX_IMPORT_ITEMS {
        return None;
    }
    let mut errors = Vec::new();
    for (idx, elem) in arr.iter().enumerate() {
        let client_ref = elem
            .get("client_ref")
            .and_then(Value::as_str)
            .and_then(|s| validate_client_ref(s).ok());
        if !elem.is_object() || serde_json::from_value::<ImportCatalogItem>(elem.clone()).is_err() {
            errors.push(ImportLineError {
                line: idx + 1,
                client_ref,
                code: "connect.error.invalid_catalog_input",
            });
        }
    }
    (!errors.is_empty()).then_some(errors)
}

pub(super) fn validate_items(
    est_id: &str,
    items: Vec<ImportCatalogItem>,
    now: &str,
) -> (Vec<StagedItem>, Vec<ImportLineError>) {
    let mut staged = Vec::new();
    let mut errors = Vec::new();
    let mut seen_refs = HashSet::new();
    let mut seen_ids = HashSet::new();

    for (idx, item) in items.into_iter().enumerate() {
        let line = idx + 1;
        let client_ref = match item.client_ref.as_deref() {
            None => None,
            Some(raw) => match validate_client_ref(raw) {
                Ok(val) => {
                    if !seen_refs.insert(val.clone()) {
                        errors.push(ImportLineError {
                            line,
                            client_ref: Some(val),
                            code: "connect.error.import_duplicate_ref",
                        });
                        continue;
                    }
                    Some(val)
                }
                Err(code) => {
                    errors.push(ImportLineError {
                        line,
                        client_ref: None,
                        code,
                    });
                    continue;
                }
            },
        };

        let result = match item.id.clone() {
            Some(raw_id) => stage_update(line, client_ref.clone(), raw_id, item, &mut seen_ids),
            None => stage_create(line, client_ref.clone(), est_id, item, now),
        };
        match result {
            Ok(item) => staged.push(item),
            Err(code) => errors.push(ImportLineError {
                line,
                client_ref,
                code,
            }),
        }
    }
    (staged, errors)
}

fn stage_update(
    line: usize,
    client_ref: Option<String>,
    raw_id: String,
    item: ImportCatalogItem,
    seen_ids: &mut HashSet<String>,
) -> Result<StagedItem, &'static str> {
    let err_desc = "connect.error.invalid_catalog_input";
    let id = raw_id.trim();
    if id.is_empty() || id.chars().any(char::is_control) {
        return Err(err_desc);
    }
    if !seen_ids.insert(id.to_owned()) {
        return Err("connect.error.import_duplicate_id");
    }
    if item.visible.is_some() {
        return Err("connect.error.import_visible_not_allowed");
    }
    if item.category_id.is_none()
        && item.name.is_none()
        && item.name_en.is_none()
        && item.name_es.is_none()
        && item.description.is_none()
        && item.description_en.is_none()
        && item.description_es.is_none()
        && item.price_centavos.is_none()
        && item.available.is_none()
    {
        return Err(err_desc);
    }
    let category_id = item
        .category_id
        .map(|c| {
            let t = c.trim();
            if t.is_empty() || t.chars().any(char::is_control) {
                Err(err_desc)
            } else {
                Ok(t.to_owned())
            }
        })
        .transpose()?;
    let err_key = |e: AppError| e.i18n_key();
    Ok(StagedItem::Update {
        line,
        client_ref,
        id: id.to_owned(),
        category_id,
        name: req_text(item.name, PRODUCT_NAME_MAX, "error.name_required").map_err(err_key)?,
        name_en: opt_text(item.name_en, PRODUCT_NAME_MAX, err_desc).map_err(err_key)?,
        name_es: opt_text(item.name_es, PRODUCT_NAME_MAX, err_desc).map_err(err_key)?,
        description: desc_text(item.description, PRODUCT_DESC_MAX, err_desc).map_err(err_key)?,
        description_en: desc_text(item.description_en, PRODUCT_DESC_MAX, err_desc)
            .map_err(err_key)?,
        description_es: desc_text(item.description_es, PRODUCT_DESC_MAX, err_desc)
            .map_err(err_key)?,
        price_centavos: item
            .price_centavos
            .map(validate_product_price)
            .transpose()
            .map_err(err_key)?,
        available: item.available,
    })
}

fn stage_create(
    line: usize,
    client_ref: Option<String>,
    est_id: &str,
    item: ImportCatalogItem,
    now: &str,
) -> Result<StagedItem, &'static str> {
    let err_desc = "connect.error.invalid_catalog_input";
    let err_key = |e: AppError| e.i18n_key();
    let category_id = item.category_id.ok_or(err_desc)?;
    let category_id = category_id.trim();
    if category_id.is_empty() || category_id.chars().any(char::is_control) {
        return Err(err_desc);
    }
    let name_raw = item.name.ok_or("error.name_required")?;
    let price_raw = item.price_centavos.ok_or(err_desc)?;
    let product = Product {
        id: Uuid::now_v7().to_string(),
        establishment_id: est_id.to_owned(),
        category_id: category_id.to_owned(),
        name: validate_required_text(&name_raw, PRODUCT_NAME_MAX, "error.name_required")
            .map_err(err_key)?,
        name_en: opt_text(item.name_en, PRODUCT_NAME_MAX, err_desc)
            .map_err(err_key)?
            .unwrap_or_default(),
        name_es: opt_text(item.name_es, PRODUCT_NAME_MAX, err_desc)
            .map_err(err_key)?
            .unwrap_or_default(),
        description: desc_text(item.description, PRODUCT_DESC_MAX, err_desc)
            .map_err(err_key)?
            .unwrap_or_default(),
        description_en: desc_text(item.description_en, PRODUCT_DESC_MAX, err_desc)
            .map_err(err_key)?
            .unwrap_or_default(),
        description_es: desc_text(item.description_es, PRODUCT_DESC_MAX, err_desc)
            .map_err(err_key)?
            .unwrap_or_default(),
        price_centavos: validate_product_price(price_raw).map_err(err_key)?,
        image_asset_id: None,
        position: 0,
        is_available: item.available.unwrap_or(true),
        is_visible: item.visible.unwrap_or(true),
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
    };
    Ok(StagedItem::Create {
        line,
        client_ref,
        product,
    })
}

fn validate_client_ref(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_CLIENT_REF_LEN
        || trimmed.chars().any(char::is_control)
    {
        return Err("connect.error.invalid_catalog_input");
    }
    Ok(trimmed.to_owned())
}

pub(super) fn collect_distinct_categories(staged: &[StagedItem]) -> Vec<String> {
    let mut set = HashSet::new();
    for item in staged {
        match item {
            StagedItem::Create { product, .. } => {
                set.insert(product.category_id.clone());
            }
            StagedItem::Update {
                category_id: Some(cid),
                ..
            } => {
                set.insert(cid.clone());
            }
            StagedItem::Update { .. } => {}
        }
    }
    set.into_iter().collect()
}

pub(super) fn collect_distinct_products(staged: &[StagedItem]) -> Vec<String> {
    let mut set = HashSet::new();
    for item in staged {
        if let StagedItem::Update { id, .. } = item {
            set.insert(id.clone());
        }
    }
    set.into_iter().collect()
}
