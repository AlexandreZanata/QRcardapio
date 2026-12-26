//! Pure domain rules for half-and-half items across catalog snapshots and checkout.

use serde::{Deserialize, Serialize};

use super::pricing::PricingError;

/// Maximum Unicode character length accepted by `kitchen_ticket_items.item_name`.
pub const MAX_COMBINED_NAME_CHARS: usize = 120;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HalfAndHalfPricingRule {
    #[default]
    Highest,
    Average,
}

impl HalfAndHalfPricingRule {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Highest => "highest",
            Self::Average => "average",
        }
    }

    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Highest)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "highest" => Some(Self::Highest),
            "average" => Some(Self::Average),
            _ => None,
        }
    }
}

/// Computes the integer centavos base price of a half-and-half item.
/// `Average` divides the sum by two with half-up rounding in integer arithmetic.
pub fn combine_half_prices(
    rule: HalfAndHalfPricingRule,
    first_centavos: i64,
    second_centavos: i64,
) -> Result<i64, PricingError> {
    if first_centavos < 0 || second_centavos < 0 {
        return Err(PricingError::NegativeAmount);
    }
    Ok(match rule {
        HalfAndHalfPricingRule::Highest => first_centavos.max(second_centavos),
        HalfAndHalfPricingRule::Average => {
            let sum = i128::from(first_centavos) + i128::from(second_centavos);
            i64::try_from((sum + 1) / 2).map_err(|_| PricingError::Overflow)?
        }
    })
}

/// Normalizes a Portuguese variation name for size matching: trimmed, Unicode lowercase.
pub fn normalize_size_name(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Formats `"½ {first} + ½ {second}"`, staying within `MAX_COMBINED_NAME_CHARS` Unicode characters
/// so every downstream table (including `kitchen_ticket_items`) accepts it verbatim.
pub fn format_half_and_half_name(first: &str, second: &str) -> String {
    const PREFIX: &str = "½ ";
    const SEP: &str = " + ½ ";
    const BUDGET: usize = MAX_COMBINED_NAME_CHARS - 7; // 2 + 5 chars overhead

    let first = first.trim();
    let second = second.trim();
    let len_a = first.chars().count();
    let len_b = second.chars().count();
    if len_a + len_b <= BUDGET {
        return format!("{PREFIX}{first}{SEP}{second}");
    }
    let half = BUDGET / 2;
    let (cap_a, cap_b) = if len_a <= half {
        (len_a, BUDGET - len_a)
    } else if len_b <= half {
        (BUDGET - len_b, len_b)
    } else {
        (half, BUDGET - half)
    };
    let a: String = first.chars().take(cap_a).collect();
    let b: String = second.chars().take(cap_b).collect();
    format!("{PREFIX}{}{SEP}{}", a.trim_end(), b.trim_end())
}

/// Builds `(pt, en, es)` combined display names.
/// Localized fields stay empty only when both halves lack that translation so fallback works cleanly.
pub fn format_half_and_half_names(
    first: (&str, &str, &str),
    second: (&str, &str, &str),
) -> (String, String, String) {
    let pt = format_half_and_half_name(first.0, second.0);
    let en = if first.1.trim().is_empty() && second.1.trim().is_empty() {
        String::new()
    } else {
        let a = if first.1.trim().is_empty() {
            first.0
        } else {
            first.1
        };
        let b = if second.1.trim().is_empty() {
            second.0
        } else {
            second.1
        };
        format_half_and_half_name(a, b)
    };
    let es = if first.2.trim().is_empty() && second.2.trim().is_empty() {
        String::new()
    } else {
        let a = if first.2.trim().is_empty() {
            first.0
        } else {
            first.2
        };
        let b = if second.2.trim().is_empty() {
            second.0
        } else {
            second.2
        };
        format_half_and_half_name(a, b)
    };
    (pt, en, es)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pricing_rules_use_exact_integer_half_up_math() {
        assert_eq!(
            combine_half_prices(HalfAndHalfPricingRule::Highest, 3990, 4590).unwrap(),
            4590
        );
        assert_eq!(
            combine_half_prices(HalfAndHalfPricingRule::Average, 3990, 4590).unwrap(),
            4290
        );
        assert_eq!(
            combine_half_prices(HalfAndHalfPricingRule::Average, 1000, 1001).unwrap(),
            1001
        );
        assert_eq!(
            combine_half_prices(HalfAndHalfPricingRule::Average, i64::MAX, i64::MAX).unwrap(),
            i64::MAX
        );
        assert_eq!(
            combine_half_prices(HalfAndHalfPricingRule::Highest, -1, 100),
            Err(PricingError::NegativeAmount)
        );
    }

    #[test]
    fn size_normalization_and_120_char_name_limit() {
        assert_eq!(
            normalize_size_name(" Grande "),
            normalize_size_name("grande")
        );
        assert_eq!(normalize_size_name("MÉDIA"), normalize_size_name(" média "));
        assert_eq!(
            format_half_and_half_name("Calabresa", "Portuguesa"),
            "½ Calabresa + ½ Portuguesa"
        );
        let long_a = "A".repeat(90);
        let long_b = "B".repeat(90);
        let combined = format_half_and_half_name(&long_a, &long_b);
        assert!(combined.chars().count() <= MAX_COMBINED_NAME_CHARS);
        assert!(combined.starts_with("½ "));
        assert!(combined.contains(" + ½ "));
        let short_plus_long = format_half_and_half_name("Margherita", &"Z".repeat(120));
        assert!(short_plus_long.chars().count() <= MAX_COMBINED_NAME_CHARS);
        assert!(short_plus_long.starts_with("½ Margherita + ½ "));
    }
}
