//! Server-side pricing of a counter sale: line and order discounts in integer centavos.

use super::sales::SaleLineInput;
use crate::domain::commerce::catalog_snapshot::CatalogContent;
use crate::domain::commerce::discount::Discount;
use crate::domain::commerce::order::{
    LineError, OrderItemSelection, OrderItemSnapshot, snapshot_lines,
};
use crate::domain::commerce::pricing::{OrderTotal, price_order};
use crate::domain::pos::DiscountInput;
use crate::error::{AppError, AppResult};

const OVERFLOW: AppError = AppError::Validation("pos.error.math_overflow");

pub(super) struct PricedLine {
    pub discount: DiscountInput,
    pub gross_centavos: i64,
    pub discount_centavos: i64,
    pub net_centavos: i64,
}

pub(super) struct PricedSale<'a> {
    pub items: Vec<OrderItemSnapshot<'a>>,
    pub lines: Vec<PricedLine>,
    pub line_discount_centavos: i64,
    pub order_discount_centavos: i64,
    pub totals: OrderTotal,
}

impl PricedSale<'_> {
    /// Both discount levels together, as Commerce Core stores them on the order.
    pub(super) fn discount(&self) -> Option<Discount> {
        (self.totals.discount_centavos > 0)
            .then_some(Discount::FixedCentavos(self.totals.discount_centavos))
    }
}

/// Tells a wrong choice of add-ons, which the operator can correct, from a product that left
/// the catalog.
fn selection_error(content: &CatalogContent, selections: &[OrderItemSelection]) -> &'static str {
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
    if selections.iter().all(on_sale) {
        "pos.error.invalid_addons"
    } else {
        "pos.error.product_unavailable"
    }
}

pub(super) fn price_sale<'a>(
    content: &'a CatalogContent,
    selections: &[OrderItemSelection],
    inputs: &[SaleLineInput],
    order_discount: DiscountInput,
) -> AppResult<PricedSale<'a>> {
    let items = snapshot_lines(content, selections).map_err(|error| match error {
        LineError::InvalidSelection => AppError::Validation(selection_error(content, selections)),
        LineError::Price => AppError::Validation("commerce.invalid_order_price"),
    })?;

    let mut lines = Vec::with_capacity(items.len());
    let mut subtotal = 0_i64;
    let mut line_discount_centavos = 0_i64;
    for (item, input) in items.iter().zip(inputs) {
        let gross_centavos = item.price.line_total_centavos;
        let discount_centavos = input
            .discount
            .compute_exact(gross_centavos)
            .map_err(AppError::Validation)?;
        subtotal = subtotal.checked_add(gross_centavos).ok_or(OVERFLOW)?;
        line_discount_centavos = line_discount_centavos
            .checked_add(discount_centavos)
            .ok_or(OVERFLOW)?;
        lines.push(PricedLine {
            discount: input.discount,
            gross_centavos,
            discount_centavos,
            net_centavos: gross_centavos
                .checked_sub(discount_centavos)
                .ok_or(OVERFLOW)?,
        });
    }
    let after_lines = subtotal
        .checked_sub(line_discount_centavos)
        .ok_or(OVERFLOW)?;
    let order_discount_centavos = order_discount
        .compute_exact(after_lines)
        .map_err(AppError::Validation)?;
    let total_discount = line_discount_centavos
        .checked_add(order_discount_centavos)
        .ok_or(OVERFLOW)?;

    let prices: Vec<_> = items.iter().map(|item| item.price).collect();
    let totals = price_order(
        &prices,
        (total_discount > 0).then_some(Discount::FixedCentavos(total_discount)),
        0,
    )
    .map_err(|_| AppError::Validation("commerce.invalid_order_price"))?;

    Ok(PricedSale {
        items,
        lines,
        line_discount_centavos,
        order_discount_centavos,
        totals,
    })
}
