//! Money typed in fleet forms: reais in the current fields, whole centavos in the older ones.

use crate::domain::product::parse_price_centavos;

pub const INVALID_AMOUNT: &str = "fleet.error.invalid_amount";

/// `reais` is the current field (`"25,90"`); `legacy` is the older centavos field, still accepted.
pub fn optional_amount(reais: Option<&str>, legacy: &str) -> Result<i64, &'static str> {
    let (raw, is_reais) = match reais {
        Some(value) => (value.trim(), true),
        None => (legacy.trim(), false),
    };
    if raw.is_empty() {
        return Ok(0);
    }
    if is_reais {
        parse_price_centavos(raw).map_err(|_| INVALID_AMOUNT)
    } else {
        raw.parse().map_err(|_| INVALID_AMOUNT)
    }
}

/// Like [`optional_amount`] for payouts, where a leading minus deducts in an adjustment.
pub fn signed_amount(reais: &str) -> Result<i64, &'static str> {
    let trimmed = reais.trim();
    match trimmed.strip_prefix('-') {
        Some(rest) => parse_price_centavos(rest).map(|v| -v),
        None => parse_price_centavos(trimmed),
    }
    .map_err(|_| INVALID_AMOUNT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reais_win_over_the_legacy_centavos_field() {
        assert_eq!(optional_amount(Some("25,90"), "999"), Ok(2590));
        assert_eq!(optional_amount(None, "999"), Ok(999));
        assert_eq!(optional_amount(Some(""), ""), Ok(0));
        assert_eq!(optional_amount(Some("abc"), ""), Err(INVALID_AMOUNT));
        assert_eq!(signed_amount("-5,00"), Ok(-500));
        assert_eq!(signed_amount("15"), Ok(1500));
        assert_eq!(signed_amount("--1"), Err(INVALID_AMOUNT));
    }
}
