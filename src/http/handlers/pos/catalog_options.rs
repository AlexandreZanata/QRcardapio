//! What the counter can sell: products with their variations, add-on groups, and full-catalog
//! half-and-half candidates (never clipped by the search filter).

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::app::AppState;
use crate::domain::commerce::catalog_snapshot::{
    CatalogAddonGroup, CatalogContent, CatalogProduct,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::catalog_snapshots;
use crate::rendering::choice_rule::choice_rule_key;
use crate::rendering::pos::{
    PosAddonGroupView, PosAddonOptionView, PosHalfOption, PosProductOption,
};

pub(super) struct SellableOptions {
    pub products: Vec<PosProductOption>,
    pub addon_groups: Vec<PosAddonGroupView>,
    pub half_options: Vec<PosHalfOption>,
    pub catalog_json: String,
}

/// Options read from the same content the sale captures, so nothing is offered that the sale
/// would refuse, like a product of a hidden category.
pub(super) async fn sellable_options(
    state: &AppState,
    establishment_id: &str,
    search: &str,
) -> AppResult<SellableOptions> {
    let content = catalog_snapshots::draft_content(&state.pool, establishment_id).await?;
    options_of(&content, search)
}

fn options_of(content: &CatalogContent, search: &str) -> AppResult<SellableOptions> {
    let search = search.trim().to_lowercase();
    let mut options = Vec::new();
    let mut groups = Vec::new();
    let mut seen = BTreeSet::new();
    let mut half_options = Vec::new();

    for category in &content.categories {
        for product in &category.products {
            if !product.is_available || !can_choose_required(product) {
                continue;
            }
            // Half candidates always come from the full catalog regardless of the search text.
            if product.half_and_half {
                if product.variations.is_empty() {
                    half_options.push(PosHalfOption {
                        id: product.id.clone(),
                        name: product.name.clone(),
                    });
                } else {
                    for variation in product.variations.iter().filter(|v| v.is_available) {
                        half_options.push(PosHalfOption {
                            id: format!("{}:{}", product.id, variation.id),
                            name: format!("{} ({})", product.name, variation.name),
                        });
                    }
                }
            }
            if !product.name.to_lowercase().contains(&search) {
                continue;
            }
            let group_ids: Vec<_> = product
                .addon_groups
                .iter()
                .filter(|group| available_count(group) > 0)
                .map(|group| group.id.as_str())
                .collect();
            let addon_groups = group_ids.join(" ");
            for group in &product.addon_groups {
                // One group can belong to several products and is listed once per sale line.
                if group_ids.contains(&group.id.as_str()) && seen.insert(group.id.as_str()) {
                    groups.push(group_view(group));
                }
            }
            if product.variations.is_empty() {
                options.push(PosProductOption {
                    id: product.id.clone(),
                    name: product.name.clone(),
                    price_centavos: product.price_centavos,
                    addon_groups,
                });
                continue;
            }
            // A product with variations is sold only as one of them (`product:variation`).
            options.extend(
                product
                    .variations
                    .iter()
                    .filter(|variation| variation.is_available)
                    .map(|variation| PosProductOption {
                        id: format!("{}:{}", product.id, variation.id),
                        name: format!("{} ({})", product.name, variation.name),
                        price_centavos: variation.price_centavos,
                        addon_groups: addon_groups.clone(),
                    }),
            );
        }
    }

    let catalog_json = build_pos_catalog_json(content)?;
    Ok(SellableOptions {
        products: options,
        addon_groups: groups,
        half_options,
        catalog_json,
    })
}

fn build_pos_catalog_json(content: &CatalogContent) -> AppResult<String> {
    let categories: Vec<Value> = content
        .categories
        .iter()
        .filter_map(|cat| {
            let products: Vec<Value> = cat
                .products
                .iter()
                .filter(|p| p.is_available)
                .map(|p| {
                    let vars: Vec<Value> = p
                        .variations
                        .iter()
                        .map(|v| {
                            json!({
                                "id": v.id,
                                "name": v.name,
                                "price_centavos": v.price_centavos,
                                "is_available": v.is_available,
                            })
                        })
                        .collect();
                    let groups: Vec<Value> = p
                        .addon_groups
                        .iter()
                        .map(|g| {
                            json!({
                                "id": g.id,
                                "min_select": g.min_select,
                            })
                        })
                        .collect();
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "price_centavos": p.price_centavos,
                        "is_available": p.is_available,
                        "half_and_half": p.half_and_half,
                        "variations": vars,
                        "addon_groups": groups,
                    })
                })
                .collect();
            (!products.is_empty()).then(|| json!({ "id": cat.id, "products": products }))
        })
        .collect();
    let raw = serde_json::to_string(&json!({
        "half_and_half_pricing": content.half_and_half_pricing.as_str(),
        "categories": categories,
    }))
    .map_err(|e| AppError::Internal(format!("pos catalog json failed: {e}")))?;
    Ok(raw
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029"))
}

fn available_count(group: &CatalogAddonGroup) -> usize {
    group
        .options
        .iter()
        .filter(|option| option.is_available)
        .count()
}

/// Whether every required group still has enough available options to be satisfied.
fn can_choose_required(product: &CatalogProduct) -> bool {
    product
        .addon_groups
        .iter()
        .all(|group| i64::try_from(available_count(group)).is_ok_and(|n| n >= group.min_select))
}

fn group_view(group: &CatalogAddonGroup) -> PosAddonGroupView {
    PosAddonGroupView {
        id: group.id.clone(),
        name: group.name.clone(),
        min_select: group.min_select,
        max_select: group.max_select,
        rule_key: choice_rule_key(group.min_select, group.max_select),
        options: group
            .options
            .iter()
            .filter(|option| option.is_available)
            .map(|option| PosAddonOptionView {
                id: option.id.clone(),
                name: option.name.clone(),
                price_centavos: option.price_centavos,
            })
            .collect(),
    }
}
