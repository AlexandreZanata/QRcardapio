//! What people type at the counter: money in reais, percentages, and stock quantities. Every
//! value becomes an integer here and has an upper limit, so the sums of a cash session and
//! the balance of a stock item never overflow.

use crate::domain::product::{MAX_PRICE_CENTAVOS, parse_price_centavos};

/// Largest amount accepted from a form. The checks of the POS migration repeat it.
pub const MAX_TYPED_CENTAVOS: i64 = MAX_PRICE_CENTAVOS;
/// Largest quantity of one stock movement. The checks of the POS migration repeat it.
pub const MAX_STOCK_UNITS: i64 = 1_000_000;

pub fn check_amount(centavos: i64) -> Result<(), &'static str> {
    match centavos {
        ..0 => Err("pos.error.invalid_amount"),
        0..=MAX_TYPED_CENTAVOS => Ok(()),
        _ => Err("pos.error.math_overflow"),
    }
}

/// Same limit for a total that refunds can make negative: a Pix or card count.
pub fn check_signed_amount(centavos: i64) -> Result<(), &'static str> {
    if (-MAX_TYPED_CENTAVOS..=MAX_TYPED_CENTAVOS).contains(&centavos) {
        return Ok(());
    }
    Err("pos.error.math_overflow")
}

/// Reais (`12`, `12,50`, `1.250,00`) to centavos. A blank field is an error.
pub fn parse_amount(raw: &str) -> Result<i64, &'static str> {
    parse_price_centavos(raw).map_err(|_| "pos.error.invalid_amount")
}

/// Same as [`parse_amount`], with a blank field counting as zero.
pub fn parse_optional_amount(raw: &str) -> Result<i64, &'static str> {
    if raw.trim().is_empty() {
        return Ok(0);
    }
    parse_amount(raw)
}

/// Same as [`parse_amount`], accepting a leading minus sign.
pub fn parse_signed_amount(raw: &str) -> Result<i64, &'static str> {
    match raw.trim().strip_prefix('-') {
        Some(amount) => parse_amount(amount).map(|centavos| -centavos),
        None => parse_amount(raw),
    }
}

/// Percentage (`10`, `12,5`, `12,5%`) to basis points: two decimal places of a percentage are
/// basis points, as two of a real are centavos. A blank field is an error.
pub fn parse_percent(raw: &str) -> Option<i64> {
    parse_amount(raw.trim().trim_end_matches('%')).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reais_become_centavos_and_doubtful_text_is_refused() {
        for (raw, centavos) in [
            ("0", 0),
            ("12", 1_200),
            ("12,5", 1_250),
            ("12.50", 1_250),
            ("R$ 1.250,00", 125_000),
            ("999.999,99", MAX_TYPED_CENTAVOS),
        ] {
            assert_eq!(parse_amount(raw), Ok(centavos), "{raw}");
        }
        for raw in ["", " ", "-1", "1,234", "1.250", "x", "1000000,00"] {
            assert_eq!(parse_amount(raw), Err("pos.error.invalid_amount"), "{raw}");
        }
        assert_eq!(parse_optional_amount(" "), Ok(0));
        assert_eq!(parse_signed_amount(" -4,00 "), Ok(-400));
        assert_eq!(parse_signed_amount("4"), Ok(400));
        for raw in ["", "-", "--4"] {
            assert_eq!(parse_signed_amount(raw), Err("pos.error.invalid_amount"));
        }
        assert_eq!(parse_percent("12,5%"), Some(1_250));
        for raw in ["", "%", "dez", "-1"] {
            assert_eq!(parse_percent(raw), None, "{raw}");
        }
    }

    #[test]
    fn amounts_outside_the_limits_are_refused() {
        assert_eq!(check_amount(-1), Err("pos.error.invalid_amount"));
        assert_eq!(check_amount(0), Ok(()));
        assert_eq!(check_amount(MAX_TYPED_CENTAVOS), Ok(()));
        assert_eq!(check_signed_amount(-MAX_TYPED_CENTAVOS), Ok(()));
        assert!(check_signed_amount(i64::MIN).is_err());
        for centavos in [MAX_TYPED_CENTAVOS + 1, i64::MAX] {
            assert_eq!(check_amount(centavos), Err("pos.error.math_overflow"));
            assert_eq!(
                check_signed_amount(centavos),
                Err("pos.error.math_overflow")
            );
        }
    }
}
