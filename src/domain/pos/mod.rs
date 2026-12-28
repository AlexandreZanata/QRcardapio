//! Pure domain types and invariants for QR POS (Phase 10).
//! Non-fiscal by design: no CPF, fiscal keys or tax document structures.

pub mod amounts;
pub mod pin;
pub mod print;
pub mod refunds;
pub mod tenders;

use crate::domain::commerce::discount::Discount;
use crate::domain::commerce::pricing::PricingError;
use crate::i18n::Locale;

pub const DEFAULT_DISCOUNT_APPROVAL_THRESHOLD_BPS: i64 = 1_000;
pub const DEFAULT_WITHDRAWAL_APPROVAL_THRESHOLD_CENTAVOS: i64 = 50_000;
pub const DEFAULT_PRINTER_WIDTH: &str = "80mm";
pub const MAX_DISCOUNT_BPS: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrinterWidth {
    Mm58,
    Mm80,
}

impl PrinterWidth {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mm58 => "58mm",
            Self::Mm80 => "80mm",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "58mm" => Some(Self::Mm58),
            "80mm" => Some(Self::Mm80),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CashMovementKind {
    OpeningFloat,
    Supply,
    Withdrawal,
    CashSale,
    CashRefund,
}

impl CashMovementKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpeningFloat => "opening_float",
            Self::Supply => "supply",
            Self::Withdrawal => "withdrawal",
            Self::CashSale => "cash_sale",
            Self::CashRefund => "cash_refund",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "opening_float" => Some(Self::OpeningFloat),
            "supply" => Some(Self::Supply),
            "withdrawal" => Some(Self::Withdrawal),
            "cash_sale" => Some(Self::CashSale),
            "cash_refund" => Some(Self::CashRefund),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptKind {
    Sale,
    Cancellation,
}

impl ReceiptKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sale => "sale",
            Self::Cancellation => "cancellation",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "sale" => Some(Self::Sale),
            "cancellation" => Some(Self::Cancellation),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StockMovementKind {
    Entry,
    Sale,
    SaleReversal,
    Adjustment,
    Loss,
}

impl StockMovementKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::Sale => "sale",
            Self::SaleReversal => "sale_reversal",
            Self::Adjustment => "adjustment",
            Self::Loss => "loss",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "entry" => Some(Self::Entry),
            "sale" => Some(Self::Sale),
            "sale_reversal" => Some(Self::SaleReversal),
            "adjustment" => Some(Self::Adjustment),
            "loss" => Some(Self::Loss),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscountInput {
    None,
    FixedCentavos(i64),
    BasisPoints(i64),
}

impl DiscountInput {
    pub fn parse(kind: &str, value: i64) -> Result<Self, &'static str> {
        match kind.trim() {
            "" | "none" => Ok(Self::None),
            "fixed" if value >= 0 => Ok(if value == 0 {
                Self::None
            } else {
                Self::FixedCentavos(value)
            }),
            "bps" if (0..=MAX_DISCOUNT_BPS).contains(&value) => Ok(if value == 0 {
                Self::None
            } else {
                Self::BasisPoints(value)
            }),
            _ => Err("pos.error.invalid_discount"),
        }
    }

    pub const fn kind_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::FixedCentavos(_) => "fixed",
            Self::BasisPoints(_) => "bps",
        }
    }

    pub const fn raw_value(self) -> i64 {
        match self {
            Self::None => 0,
            Self::FixedCentavos(v) | Self::BasisPoints(v) => v,
        }
    }

    /// Computes exact integer discount on `base_centavos`, refusing discounts exceeding `base_centavos`.
    pub fn compute_exact(self, base_centavos: i64) -> Result<i64, &'static str> {
        if base_centavos < 0 {
            return Err("pos.error.invalid_discount");
        }
        match self {
            Self::None => Ok(0),
            Self::FixedCentavos(amount) => {
                if amount < 0 || amount > base_centavos {
                    return Err("pos.error.discount_exceeds_total");
                }
                Ok(amount)
            }
            Self::BasisPoints(bps) => {
                Discount::BasisPoints(bps)
                    .amount(base_centavos)
                    .map_err(|err| match err {
                        PricingError::InvalidDiscount | PricingError::NegativeAmount => {
                            "pos.error.invalid_discount"
                        }
                        _ => "pos.error.discount_exceeds_total",
                    })
            }
        }
    }
}

/// Server-side manager approval rule:
/// - Any 100% discount on a positive subtotal always requires approval.
/// - Otherwise approval is required when `total_discount / items_subtotal > threshold_bps / 10_000`.
pub fn discount_requires_approval(
    items_subtotal_centavos: i64,
    total_discount_centavos: i64,
    threshold_bps: i64,
) -> bool {
    if items_subtotal_centavos <= 0 || total_discount_centavos <= 0 {
        return false;
    }
    if total_discount_centavos >= items_subtotal_centavos {
        return true;
    }
    let lhs = i128::from(total_discount_centavos) * 10_000_i128;
    let rhs = i128::from(items_subtotal_centavos) * i128::from(threshold_bps.clamp(0, 10_000));
    lhs > rhs
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CashSummary {
    pub opening_float_centavos: i64,
    pub supplies_centavos: i64,
    pub withdrawals_centavos: i64,
    pub cash_gross_centavos: i64,
    pub cash_change_centavos: i64,
    pub cash_refunds_centavos: i64,
}

impl CashSummary {
    /// Expected cash = opening float + supplies - withdrawals + cash received - change given - cash refunds.
    pub fn expected_cash_centavos(self) -> Result<i64, &'static str> {
        self.opening_float_centavos
            .checked_add(self.supplies_centavos)
            .and_then(|v| v.checked_sub(self.withdrawals_centavos))
            .and_then(|v| v.checked_add(self.cash_gross_centavos))
            .and_then(|v| v.checked_sub(self.cash_change_centavos))
            .and_then(|v| v.checked_sub(self.cash_refunds_centavos))
            .ok_or("pos.error.math_overflow")
    }
}

/// Counted less expected, for amounts already checked by [`amounts`].
pub fn count_difference(
    counted_centavos: i64,
    expected_centavos: i64,
) -> Result<i64, &'static str> {
    counted_centavos
        .checked_sub(expected_centavos)
        .ok_or("pos.error.math_overflow")
}

/// Mandatory non-fiscal receipt label per locale (release gate).
pub const fn non_fiscal_label(locale: Locale) -> &'static str {
    match locale {
        Locale::PtBr => "Documento sem valor fiscal",
        Locale::En => "Non-fiscal document",
        Locale::Es => "Documento sin valor fiscal",
    }
}

pub fn normalize_operator_code(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().to_ascii_uppercase();
    if trimmed.is_empty() || trimmed.len() > 24 {
        return Err("pos.error.invalid_operator_code");
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("pos.error.invalid_operator_code");
    }
    Ok(trimmed)
}

pub fn normalize_label(
    raw: &str,
    max_len: usize,
    err_key: &'static str,
) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_len {
        return Err(err_key);
    }
    Ok(trimmed.to_owned())
}

/// Key the server renders in a form, so the same submission sent twice writes once.
pub fn normalize_idempotency_key(raw: &str) -> Result<&str, &'static str> {
    let key = raw.trim();
    if key.is_empty() || key.len() > 128 {
        return Err("pos.error.invalid_idempotency_key");
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cash_summary_reconciles_to_the_centavo() {
        let summary = CashSummary {
            opening_float_centavos: 10_000,
            supplies_centavos: 5_000,
            withdrawals_centavos: 3_000,
            cash_gross_centavos: 20_000,
            cash_change_centavos: 4_500,
            cash_refunds_centavos: 1_200,
        };
        assert_eq!(summary.expected_cash_centavos(), Ok(26_300));
        assert_eq!(count_difference(25_800, 26_300), Ok(-500));
        assert_eq!(count_difference(-200, -200), Ok(0));
    }

    #[test]
    fn discount_rounding_and_threshold_match_exact_integer_rules() {
        assert_eq!(DiscountInput::BasisPoints(5_000).compute_exact(3), Ok(2));
        assert_eq!(
            DiscountInput::FixedCentavos(501).compute_exact(500),
            Err("pos.error.discount_exceeds_total")
        );
        assert!(!discount_requires_approval(10_000, 1_000, 1_000));
        assert!(discount_requires_approval(10_000, 1_001, 1_000));
        assert!(discount_requires_approval(5_000, 5_000, 10_000));
        assert!(!discount_requires_approval(5_000, 0, 0));
    }

    #[test]
    fn non_fiscal_labels_are_free_of_fiscal_claims() {
        for locale in [Locale::PtBr, Locale::En, Locale::Es] {
            let label = non_fiscal_label(locale).to_lowercase();
            assert!(!label.contains("nfc-e"));
            assert!(!label.contains("cupom fiscal"));
            assert!(!label.contains("redução z"));
            assert!(!label.contains("sat/"));
        }
    }
}
