//! Allocation of refunds over the immutable tenders of a counter sale.

use super::tenders::TenderMethod;

/// What one stored tender can still give back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenderBalance {
    pub tender_id: String,
    pub method: TenderMethod,
    pub remaining_centavos: i64,
}

/// One refund row. `tender_id` is `None` when the money goes back by a method, or beyond an
/// amount, that the sale did not receive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundPart {
    pub tender_id: Option<String>,
    pub method: TenderMethod,
    pub amount_centavos: i64,
}

/// Splits what the payment still holds over its tenders, in the order they were taken.
/// An earlier refund by another method leaves tenders with more than the payment holds, so
/// the payment sets the limit. `None` means the tenders cannot cover the payment.
pub fn allocate_cancellation(
    balances: &[TenderBalance],
    payment_remaining_centavos: i64,
) -> Option<Vec<RefundPart>> {
    let (parts, left) = take(balances.iter(), payment_remaining_centavos);
    (left == 0).then_some(parts)
}

/// Allocates a refund by `method`: first over tenders of that method, then unlinked.
pub fn allocate_refund(
    balances: &[TenderBalance],
    method: TenderMethod,
    amount_centavos: i64,
) -> Vec<RefundPart> {
    let same_method = balances.iter().filter(|balance| balance.method == method);
    let (mut parts, left) = take(same_method, amount_centavos);
    if left > 0 {
        parts.push(RefundPart {
            tender_id: None,
            method,
            amount_centavos: left,
        });
    }
    parts
}

/// Cash that leaves the drawer for these parts.
pub fn cash_centavos(parts: &[RefundPart]) -> i64 {
    parts
        .iter()
        .filter(|part| part.method == TenderMethod::Cash)
        .map(|part| part.amount_centavos)
        .sum()
}

fn take<'a>(
    balances: impl Iterator<Item = &'a TenderBalance>,
    amount_centavos: i64,
) -> (Vec<RefundPart>, i64) {
    let mut left = amount_centavos;
    let mut parts = Vec::new();
    for balance in balances {
        let amount = balance.remaining_centavos.min(left);
        if amount <= 0 {
            continue;
        }
        left -= amount;
        parts.push(RefundPart {
            tender_id: Some(balance.tender_id.clone()),
            method: balance.method,
            amount_centavos: amount,
        });
    }
    (parts, left)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn balance(id: &str, method: TenderMethod, remaining_centavos: i64) -> TenderBalance {
        TenderBalance {
            tender_id: id.to_owned(),
            method,
            remaining_centavos,
        }
    }

    fn amounts(parts: &[RefundPart]) -> Vec<(Option<&str>, i64)> {
        parts
            .iter()
            .map(|part| (part.tender_id.as_deref(), part.amount_centavos))
            .collect()
    }

    #[test]
    fn cancellation_never_returns_more_than_the_payment_holds() {
        let balances = [
            balance("cash", TenderMethod::Cash, 1000),
            balance("pix", TenderMethod::Pix, 990),
        ];
        let full = allocate_cancellation(&balances, 1990).unwrap();
        assert_eq!(amounts(&full), [(Some("cash"), 1000), (Some("pix"), 990)]);

        let capped = allocate_cancellation(&balances, 1690).unwrap();
        assert_eq!(amounts(&capped), [(Some("cash"), 1000), (Some("pix"), 690)]);
        assert_eq!(cash_centavos(&capped), 1000);

        let cash_only = allocate_cancellation(&balances, 400).unwrap();
        assert_eq!(amounts(&cash_only), [(Some("cash"), 400)]);
        assert_eq!(allocate_cancellation(&balances, 1991), None);
    }

    #[test]
    fn refund_by_another_method_is_not_linked_to_a_tender() {
        let balances = [
            balance("cash", TenderMethod::Cash, 300),
            balance("pix", TenderMethod::Pix, 990),
        ];
        let mixed = allocate_refund(&balances, TenderMethod::Cash, 500);
        assert_eq!(amounts(&mixed), [(Some("cash"), 300), (None, 200)]);
        assert_eq!(cash_centavos(&mixed), 500);

        let card = allocate_refund(&balances, TenderMethod::Card, 500);
        assert_eq!(amounts(&card), [(None, 500)]);
        assert_eq!(cash_centavos(&card), 0);
    }
}
