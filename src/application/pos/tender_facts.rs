//! Read port for modules that report on payments. A counter sale can split one Commerce Core
//! payment over several methods; the payment itself only names the largest one.

use sqlx::{Sqlite, Transaction};

use crate::domain::pos::tenders::TenderMethod;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::pos_tenders;

/// Amount per method, in the method names of Commerce Core payments.
pub type MethodAmounts = Vec<(&'static str, i64)>;

/// How a payment was collected. Empty when it does not belong to a counter sale.
pub async fn settled_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    payment_id: &str,
) -> AppResult<MethodAmounts> {
    payment_methods(pos_tenders::settled_in(tx, establishment_id, order_id, payment_id).await?)
}

/// How a refund was given back. Empty when QR POS did not register it.
pub async fn refunded_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    refund_id: &str,
) -> AppResult<MethodAmounts> {
    payment_methods(pos_tenders::refunded_in(tx, establishment_id, order_id, refund_id).await?)
}

fn payment_methods(rows: Vec<(String, i64)>) -> AppResult<MethodAmounts> {
    rows.into_iter()
        .map(|(method, amount)| {
            TenderMethod::parse(&method)
                .map(|method| (method.to_offline_method().as_str(), amount))
                .ok_or_else(|| AppError::Internal("unknown tender method".into()))
        })
        .collect()
}
