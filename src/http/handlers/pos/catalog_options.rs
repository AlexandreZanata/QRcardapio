//! What the counter can sell: products with their variations, and the add-on groups they use.

use std::collections::BTreeSet;

use crate::app::AppState;
use crate::domain::commerce::catalog_snapshot::{
    CatalogAddonGroup, CatalogContent, CatalogProduct,
};
use crate::error::AppResult;
use crate::infrastructure::database::queries::catalog_snapshots;
use crate::rendering::pos::{PosAddonGroupView, PosAddonOptionView, PosProductOption};

/// Options read from the same content the sale captures, so nothing is offered that the sale
/// would refuse, like a product of a hidden category.
pub(super) async fn sellable_options(
    state: &AppState,
    establishment_id: &str,
    search: &str,
) -> AppResult<(Vec<PosProductOption>, Vec<PosAddonGroupView>)> {
    let content = catalog_snapshots::draft_content(&state.pool, establishment_id).await?;
    Ok(options_of(&content, search))
}

fn options_of(
    content: &CatalogContent,
    search: &str,
) -> (Vec<PosProductOption>, Vec<PosAddonGroupView>) {
    let search = search.trim().to_lowercase();
    let mut options = Vec::new();
    let mut groups = Vec::new();
    let mut seen = BTreeSet::new();
    let products = content
        .categories
        .iter()
        .flat_map(|category| &category.products)
        .filter(|product| product.is_available && can_choose_required(product))
        .filter(|product| product.name.to_lowercase().contains(&search));
    for product in products {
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
    (options, groups)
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
