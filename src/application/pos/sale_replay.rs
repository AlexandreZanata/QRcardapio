//! The sale form sent again with the same key: the same content returns the first sale, and
//! other content is refused, as in supplies, withdrawals and stock movements.

use sqlx::{Sqlite, Transaction};

use super::sales::{RegisterSaleInput, RegisterSaleResult};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::pos_sales;
use crate::infrastructure::security::sha256_hex;

/// Hash of everything the operator chose. Who approved it is left out, because a retry may
/// come without the password.
pub(super) fn request_hash(input: &RegisterSaleInput<'_>) -> AppResult<String> {
    let lines: Vec<_> = input
        .lines
        .iter()
        .map(|line| {
            let chosen = &line.selection;
            let mut addons: Vec<_> = chosen
                .addons
                .iter()
                .map(|addon| (&addon.option_id, addon.quantity))
                .collect();
            addons.sort_unstable();
            (
                &chosen.product_id,
                &chosen.variation_id,
                chosen.quantity,
                addons,
                line.discount.kind_str(),
                line.discount.raw_value(),
            )
        })
        .collect();
    // An empty method says nothing, and exact cash may be sent without what was handed over.
    let tenders: Vec<_> = input
        .tenders
        .iter()
        .filter(|tender| tender.amount_centavos != 0)
        .map(|tender| {
            let amount = tender.amount_centavos;
            let tendered = tender.tendered_centavos.unwrap_or(amount);
            (tender.method.as_str(), amount, tendered)
        })
        .collect();
    let has_half = input.lines.iter().any(|line| line.selection.half.is_some());
    let content = if has_half {
        let lines_v2: Vec<_> = input
            .lines
            .iter()
            .zip(&lines)
            .map(|(line, base)| {
                let half = line
                    .selection
                    .half
                    .as_ref()
                    .map(|h| (&h.product_id, &h.variation_id));
                (base, half)
            })
            .collect();
        serde_json::to_string(&(
            "pos.sale.v2",
            input.cash_session_id,
            lines_v2,
            input.order_discount.kind_str(),
            input.order_discount.raw_value(),
            input.discount_reason.trim(),
            tenders,
            input.complete_now,
        ))
    } else {
        // Keep `"pos.sale.v1"` byte-identical for sales without halves.
        serde_json::to_string(&(
            "pos.sale.v1",
            input.cash_session_id,
            lines,
            input.order_discount.kind_str(),
            input.order_discount.raw_value(),
            input.discount_reason.trim(),
            tenders,
            input.complete_now,
        ))
    }
    .map_err(|error| AppError::Internal(format!("sale serialization failed: {error}")))?;
    Ok(sha256_hex(&content))
}

/// The sale this key already registered, if any.
pub(super) async fn find_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    idempotency_key: &str,
    request_hash: &str,
) -> AppResult<Option<RegisterSaleResult>> {
    let Some((order_id, stored_hash)) =
        pos_sales::find_by_idempotency_in(tx, establishment_id, idempotency_key).await?
    else {
        return Ok(None);
    };
    // Sales of an earlier version have no hash to compare.
    if stored_hash.is_some_and(|stored| stored != request_hash) {
        return Err(AppError::Conflict("pos.error.idempotency_mismatch"));
    }
    let sale = pos_sales::get_by_order(&mut **tx, establishment_id, &order_id)
        .await?
        .ok_or_else(|| AppError::Internal("replayed counter sale is missing".into()))?;
    let (Some(receipt_id), Some(receipt_number)) = (sale.sale_receipt_id, sale.sale_receipt_number)
    else {
        return Err(AppError::Internal("counter sale has no receipt".into()));
    };
    Ok(Some(RegisterSaleResult {
        order_id: sale.order_id,
        order_number: sale.order_number,
        receipt_id,
        receipt_number,
        total_centavos: sale.total_centavos,
        total_change_centavos: sale.total_change_centavos,
        low_stock_warning: false,
        replayed: true,
    }))
}
