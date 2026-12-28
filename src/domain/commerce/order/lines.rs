use std::collections::{HashMap, HashSet};

use super::OrderItemSelection;
use crate::domain::commerce::catalog_options::{AddonOption, ProductVariation};
use crate::domain::commerce::catalog_snapshot::{
    CatalogAddonGroup, CatalogCategory, CatalogContent, CatalogProduct,
};
use crate::domain::commerce::half_and_half::{
    combine_half_prices, format_half_and_half_names, normalize_size_name,
};
use crate::domain::commerce::pricing::{AddonPrice, LinePrice, price_line};

#[derive(Debug)]
pub(crate) struct OrderHalfSnapshot<'a> {
    pub second_product: &'a CatalogProduct,
    pub first_whole_price_centavos: i64,
    pub second_whole_price_centavos: i64,
    pub names: (String, String, String),
}

#[derive(Debug)]
pub(crate) struct OrderItemSnapshot<'a> {
    pub product: &'a CatalogProduct,
    pub variation: Option<&'a ProductVariation>,
    pub base_price_centavos: i64,
    pub quantity: i64,
    pub price: LinePrice,
    pub addons: Vec<OrderAddonSnapshot<'a>>,
    pub half: Option<OrderHalfSnapshot<'a>>,
}

#[derive(Debug)]
pub(crate) struct OrderAddonSnapshot<'a> {
    pub group: &'a CatalogAddonGroup,
    pub option: &'a AddonOption,
    pub quantity: i64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum LineError {
    InvalidSelection,
    Price,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectionIssue {
    ProductUnavailable,
    InvalidHalf,
    InvalidAddons,
}

/// Distinguishes a product or variation that left the catalog from a wrong second half or
/// add-on choice that the caller can fix directly.
pub(crate) fn classify_selection_error(
    content: &CatalogContent,
    selections: &[OrderItemSelection],
) -> SelectionIssue {
    let on_sale = |selection: &OrderItemSelection| {
        content
            .product(&selection.product_id)
            .is_some_and(|product| {
                let mut variations = product.variations.iter().filter(|v| v.is_available);
                product.is_available
                    && match selection.variation_id.as_deref() {
                        Some(id) => variations.any(|variation| variation.id == id),
                        None => variations.next().is_none(),
                    }
            })
    };
    if !selections.iter().all(on_sale) {
        return SelectionIssue::ProductUnavailable;
    }
    if selections
        .iter()
        .any(|selection| !half_valid(content, selection))
    {
        return SelectionIssue::InvalidHalf;
    }
    SelectionIssue::InvalidAddons
}

fn half_valid(content: &CatalogContent, selection: &OrderItemSelection) -> bool {
    let Some(half_sel) = &selection.half else {
        return true;
    };
    if half_sel.product_id == selection.product_id {
        return false;
    }
    let find = |product_id: &str| {
        content.categories.iter().find_map(|cat| {
            cat.products
                .iter()
                .find(|p| p.id == product_id && p.is_available)
                .map(|p| (cat, p))
        })
    };
    let (Some((cat1, p1)), Some((cat2, p2))) =
        (find(&selection.product_id), find(&half_sel.product_id))
    else {
        return false;
    };
    if !p1.half_and_half || !p2.half_and_half || cat1.id != cat2.id {
        return false;
    }
    let (Ok(v1), Ok(v2)) = (
        selected_variation(p1, selection.variation_id.as_deref()),
        selected_variation(p2, half_sel.variation_id.as_deref()),
    ) else {
        return false;
    };
    match (v1, v2) {
        (None, None) if p1.variations.is_empty() && p2.variations.is_empty() => {}
        (Some(a), Some(b)) if normalize_size_name(&a.name) == normalize_size_name(&b.name) => {}
        _ => return false,
    }
    let first_groups: HashSet<&str> = p1.addon_groups.iter().map(|g| g.id.as_str()).collect();
    !p2.addon_groups
        .iter()
        .any(|g| g.min_select > 0 && !first_groups.contains(g.id.as_str()))
}

pub(crate) fn snapshot_lines<'a>(
    catalog: &'a CatalogContent,
    selections: &[OrderItemSelection],
) -> Result<Vec<OrderItemSnapshot<'a>>, LineError> {
    assess_lines(catalog, selections).collect()
}

pub(crate) fn assess_lines<'a>(
    catalog: &'a CatalogContent,
    selections: &[OrderItemSelection],
) -> impl Iterator<Item = Result<OrderItemSnapshot<'a>, LineError>> {
    let products: HashMap<_, (&CatalogCategory, &CatalogProduct)> = catalog
        .categories
        .iter()
        .flat_map(|category| {
            category
                .products
                .iter()
                .filter(|product| product.is_available)
                .map(move |product| (product.id.as_str(), (category, product)))
        })
        .collect();
    let rule = catalog.half_and_half_pricing;
    selections.iter().map(move |item| {
        let (category, product) = products
            .get(item.product_id.as_str())
            .copied()
            .ok_or(LineError::InvalidSelection)?;
        let variation = selected_variation(product, item.variation_id.as_deref())?;
        let addons = selected_addons(product, item)?;
        let first_whole = variation.map_or(product.price_centavos, |option| option.price_centavos);
        let (base_price_centavos, half) = match &item.half {
            None => (first_whole, None),
            Some(half_sel) => {
                if !product.half_and_half || half_sel.product_id == product.id {
                    return Err(LineError::InvalidSelection);
                }
                let (second_category, second_product) = products
                    .get(half_sel.product_id.as_str())
                    .copied()
                    .ok_or(LineError::InvalidSelection)?;
                if !second_product.half_and_half || second_category.id != category.id {
                    return Err(LineError::InvalidSelection);
                }
                let second_variation =
                    selected_variation(second_product, half_sel.variation_id.as_deref())?;
                match (variation, second_variation) {
                    (None, None)
                        if product.variations.is_empty()
                            && second_product.variations.is_empty() => {}
                    (Some(v1), Some(v2))
                        if normalize_size_name(&v1.name) == normalize_size_name(&v2.name) => {}
                    _ => return Err(LineError::InvalidSelection),
                }
                let first_group_ids: HashSet<&str> = product
                    .addon_groups
                    .iter()
                    .map(|group| group.id.as_str())
                    .collect();
                if second_product.addon_groups.iter().any(|group| {
                    group.min_select > 0 && !first_group_ids.contains(group.id.as_str())
                }) {
                    return Err(LineError::InvalidSelection);
                }
                let second_whole = second_variation
                    .map_or(second_product.price_centavos, |option| {
                        option.price_centavos
                    });
                let combined = combine_half_prices(rule, first_whole, second_whole)
                    .map_err(|_| LineError::Price)?;
                let names = format_half_and_half_names(
                    (&product.name, &product.name_en, &product.name_es),
                    (
                        &second_product.name,
                        &second_product.name_en,
                        &second_product.name_es,
                    ),
                );
                (
                    combined,
                    Some(OrderHalfSnapshot {
                        second_product,
                        first_whole_price_centavos: first_whole,
                        second_whole_price_centavos: second_whole,
                        names,
                    }),
                )
            }
        };
        let addon_prices: Vec<_> = addons
            .iter()
            .map(|addon| AddonPrice {
                price_centavos: addon.option.price_centavos,
                quantity: addon.quantity,
            })
            .collect();
        let price = price_line(base_price_centavos, item.quantity, &addon_prices)
            .map_err(|_| LineError::Price)?;
        Ok(OrderItemSnapshot {
            product,
            variation,
            base_price_centavos,
            quantity: item.quantity,
            price,
            addons,
            half,
        })
    })
}

fn selected_variation<'a>(
    product: &'a CatalogProduct,
    id: Option<&str>,
) -> Result<Option<&'a ProductVariation>, LineError> {
    let mut available = product
        .variations
        .iter()
        .filter(|option| option.is_available);
    match id {
        Some(id) => available
            .find(|option| option.id == id)
            .map(Some)
            .ok_or(LineError::InvalidSelection),
        None if available.next().is_none() => Ok(None),
        None => Err(LineError::InvalidSelection),
    }
}

fn selected_addons<'a>(
    product: &'a CatalogProduct,
    item: &OrderItemSelection,
) -> Result<Vec<OrderAddonSnapshot<'a>>, LineError> {
    let mut remaining = HashMap::new();
    for addon in &item.addons {
        if remaining
            .insert(addon.option_id.as_str(), addon.quantity)
            .is_some()
        {
            return Err(LineError::InvalidSelection);
        }
    }

    let mut addons = Vec::new();
    for group in &product.addon_groups {
        let mut selected_count = 0;
        for option in &group.options {
            let Some(quantity) = remaining.remove(option.id.as_str()) else {
                continue;
            };
            if !option.is_available || !(1..=option.max_quantity).contains(&quantity) {
                return Err(LineError::InvalidSelection);
            }
            addons.push(OrderAddonSnapshot {
                group,
                option,
                quantity,
            });
            selected_count += 1;
        }
        if !(group.min_select..=group.max_select).contains(&selected_count) {
            return Err(LineError::InvalidSelection);
        }
    }
    if !remaining.is_empty() {
        return Err(LineError::InvalidSelection);
    }
    Ok(addons)
}
