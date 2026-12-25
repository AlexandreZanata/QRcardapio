//! Split-tender validation and mapping onto Commerce Core `OfflineMethod`.

use super::amounts::check_amount;
use crate::domain::commerce::order_payment::OfflineMethod;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TenderMethod {
    Cash,
    Pix,
    Card,
}

impl TenderMethod {
    pub const ALL: [Self; 3] = [Self::Cash, Self::Pix, Self::Card];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cash => "cash",
            Self::Pix => "pix",
            Self::Card => "card",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "cash" => Some(Self::Cash),
            "pix" => Some(Self::Pix),
            "card" => Some(Self::Card),
            _ => None,
        }
    }

    /// Maps a counter tender leg onto Commerce Core's `OfflineMethod`.
    pub const fn to_offline_method(self) -> OfflineMethod {
        match self {
            Self::Cash => OfflineMethod::Cash,
            Self::Pix => OfflineMethod::PixOnDelivery,
            Self::Card => OfflineMethod::CardOnDelivery,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TenderInput {
    pub method: TenderMethod,
    pub amount_centavos: i64,
    /// Only meaningful for cash; ignored/forced equal to `amount_centavos` for pix/card.
    pub tendered_centavos: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedTender {
    pub method: TenderMethod,
    pub amount_centavos: i64,
    pub tendered_centavos: i64,
    pub change_centavos: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenderPlan {
    pub legs: Vec<ResolvedTender>,
    pub primary_offline_method: OfflineMethod,
    pub total_change_centavos: i64,
    pub cash_gross_centavos: i64,
    pub cash_change_centavos: i64,
    pub cash_net_centavos: i64,
}

impl TenderPlan {
    /// Amount each method settled, one entry per method, without tendered or change values.
    pub fn settled_by_method(&self) -> Vec<(OfflineMethod, i64)> {
        TenderMethod::ALL
            .into_iter()
            .filter_map(|method| {
                let amount: i64 = self
                    .legs
                    .iter()
                    .filter(|leg| leg.method == method)
                    .map(|leg| leg.amount_centavos)
                    .sum();
                (amount > 0).then_some((method.to_offline_method(), amount))
            })
            .collect()
    }
}

/// Validates that split tenders reconcile exactly to `order_total_centavos`.
/// Approved zero-total sales (100% discount) accept empty tenders.
pub fn resolve_tenders(
    order_total_centavos: i64,
    inputs: &[TenderInput],
) -> Result<TenderPlan, &'static str> {
    if order_total_centavos < 0 {
        return Err("pos.error.invalid_amount");
    }
    if order_total_centavos == 0 {
        let nonzero = inputs.iter().any(|t| t.amount_centavos > 0);
        if nonzero {
            return Err("pos.error.tender_mismatch");
        }
        return Ok(TenderPlan {
            legs: Vec::new(),
            primary_offline_method: OfflineMethod::Cash,
            total_change_centavos: 0,
            cash_gross_centavos: 0,
            cash_change_centavos: 0,
            cash_net_centavos: 0,
        });
    }

    let mut legs = Vec::new();
    let mut sum = 0_i64;
    let mut total_change = 0_i64;
    let mut cash_gross = 0_i64;
    let mut cash_change = 0_i64;

    for input in inputs {
        if input.amount_centavos < 0 {
            return Err("pos.error.invalid_amount");
        }
        if input.amount_centavos == 0 {
            continue;
        }
        sum = sum
            .checked_add(input.amount_centavos)
            .ok_or("pos.error.math_overflow")?;
        let (tendered_centavos, change_centavos) = match input.method {
            TenderMethod::Cash => {
                let tendered = input.tendered_centavos.unwrap_or(input.amount_centavos);
                check_amount(tendered)?;
                if tendered < input.amount_centavos {
                    return Err("pos.error.insufficient_cash_tendered");
                }
                let change = tendered
                    .checked_sub(input.amount_centavos)
                    .ok_or("pos.error.math_overflow")?;
                cash_gross = cash_gross
                    .checked_add(tendered)
                    .ok_or("pos.error.math_overflow")?;
                cash_change = cash_change
                    .checked_add(change)
                    .ok_or("pos.error.math_overflow")?;
                total_change = total_change
                    .checked_add(change)
                    .ok_or("pos.error.math_overflow")?;
                (tendered, change)
            }
            TenderMethod::Pix | TenderMethod::Card => {
                if let Some(tendered) = input.tendered_centavos
                    && tendered != input.amount_centavos
                {
                    return Err("pos.error.non_cash_change_forbidden");
                }
                (input.amount_centavos, 0)
            }
        };
        legs.push(ResolvedTender {
            method: input.method,
            amount_centavos: input.amount_centavos,
            tendered_centavos,
            change_centavos,
        });
    }

    if legs.is_empty() || sum != order_total_centavos {
        return Err("pos.error.tender_mismatch");
    }

    // Choose the largest tender leg as the single Commerce Core payment method (ties: Cash < Pix < Card).
    let primary = legs
        .iter()
        .max_by(|a, b| {
            a.amount_centavos
                .cmp(&b.amount_centavos)
                .then_with(|| b.method.cmp(&a.method))
        })
        .map(|l| l.method)
        .unwrap_or(TenderMethod::Cash);

    let cash_net = cash_gross
        .checked_sub(cash_change)
        .ok_or("pos.error.math_overflow")?;

    Ok(TenderPlan {
        legs,
        primary_offline_method: primary.to_offline_method(),
        total_change_centavos: total_change,
        cash_gross_centavos: cash_gross,
        cash_change_centavos: cash_change,
        cash_net_centavos: cash_net,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_tender_cash_and_pix_reconciles_with_change() {
        let plan = resolve_tenders(
            1990,
            &[
                TenderInput {
                    method: TenderMethod::Cash,
                    amount_centavos: 1000,
                    tendered_centavos: Some(2000),
                },
                TenderInput {
                    method: TenderMethod::Pix,
                    amount_centavos: 990,
                    tendered_centavos: None,
                },
            ],
        )
        .unwrap();
        assert_eq!(plan.legs.len(), 2);
        assert_eq!(plan.primary_offline_method, OfflineMethod::Cash);
        assert_eq!(plan.total_change_centavos, 1000);
        assert_eq!(plan.cash_gross_centavos, 2000);
        assert_eq!(plan.cash_change_centavos, 1000);
        assert_eq!(plan.cash_net_centavos, 1000);
        assert_eq!(
            plan.settled_by_method(),
            [
                (OfflineMethod::Cash, 1000),
                (OfflineMethod::PixOnDelivery, 990)
            ]
        );
    }

    #[test]
    fn legs_of_the_same_method_are_reported_once() {
        let card = |amount_centavos| TenderInput {
            method: TenderMethod::Card,
            amount_centavos,
            tendered_centavos: None,
        };
        let plan = resolve_tenders(1000, &[card(400), card(600)]).unwrap();
        assert_eq!(plan.legs.len(), 2);
        assert_eq!(
            plan.settled_by_method(),
            [(OfflineMethod::CardOnDelivery, 1000)]
        );
    }

    #[test]
    fn tender_mismatch_and_short_cash_fail() {
        assert_eq!(
            resolve_tenders(
                1000,
                &[TenderInput {
                    method: TenderMethod::Card,
                    amount_centavos: 999,
                    tendered_centavos: None,
                }]
            ),
            Err("pos.error.tender_mismatch")
        );
        assert_eq!(
            resolve_tenders(
                1000,
                &[TenderInput {
                    method: TenderMethod::Cash,
                    amount_centavos: 1000,
                    tendered_centavos: Some(500),
                }]
            ),
            Err("pos.error.insufficient_cash_tendered")
        );
    }

    #[test]
    fn approved_zero_total_accepts_empty_tenders() {
        let plan = resolve_tenders(0, &[]).unwrap();
        assert!(plan.legs.is_empty());
        assert!(plan.settled_by_method().is_empty());
        assert_eq!(plan.total_change_centavos, 0);
    }
}
