//! Which sentence explains how many options of an add-on group may be chosen. The dialog script
//! (`storefront-cart.js`) picks the same keys.

/// `None` when the group accepts no choice at all. The text takes `{min}` and `{max}`.
pub fn choice_rule_key(min: i64, max: i64) -> Option<&'static str> {
    Some(match (min, max) {
        (_, ..=0) => return None,
        (min, 1) if min >= 1 => "storefront.option_exact_one",
        (min, max) if min >= max => "storefront.option_exact_many",
        (..=0, 1) => "storefront.option_upto_one",
        (..=0, _) => "storefront.option_upto_many",
        _ => "storefront.option_range",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_exactly_up_to_or_range() {
        assert_eq!(choice_rule_key(1, 1), Some("storefront.option_exact_one"));
        assert_eq!(choice_rule_key(2, 2), Some("storefront.option_exact_many"));
        assert_eq!(choice_rule_key(0, 1), Some("storefront.option_upto_one"));
        assert_eq!(choice_rule_key(0, 3), Some("storefront.option_upto_many"));
        assert_eq!(choice_rule_key(1, 3), Some("storefront.option_range"));
        assert_eq!(choice_rule_key(0, 0), None);
    }
}
