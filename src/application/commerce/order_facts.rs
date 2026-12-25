//! Read port for modules that report on orders. It exposes immutable order facts without
//! customer data, so callers never query Commerce Core tables.

use sqlx::{Sqlite, Transaction};

use crate::error::AppResult;
use crate::infrastructure::database::queries::{order_items, order_payments, orders};

pub use order_items::SoldProduct;

/// Units and revenue per product of one order. Revenue includes variations and add-ons and
/// is taken before order-level discounts and fees.
pub async fn sold_products_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<SoldProduct>> {
    order_items::sold_products_in(tx, establishment_id, order_id).await
}

pub async fn channel_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<String>> {
    orders::channel_in(tx, establishment_id, order_id).await
}

/// Order channel and method of one payment.
pub async fn payment_origin_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    payment_id: &str,
) -> AppResult<Option<(String, String)>> {
    order_payments::origin_in(tx, establishment_id, payment_id).await
}
