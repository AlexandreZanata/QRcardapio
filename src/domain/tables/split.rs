//! Exact integer centavo bill splitting (`equal`, `by_item`, `by_tab`, `custom`).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitMode {
    Equal,
    ByTab,
    ByItem,
    Custom,
}

impl SplitMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::ByTab => "by_tab",
            Self::ByItem => "by_item",
            Self::Custom => "custom",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "equal" => Some(Self::Equal),
            "by_tab" => Some(Self::ByTab),
            "by_item" => Some(Self::ByItem),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitError {
    InvalidParts,
    AmountMismatch,
    NegativeAmount,
}

impl SplitError {
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::InvalidParts => "error.tables_split_parts_invalid",
            Self::AmountMismatch => "error.tables_split_sum_mismatch",
            Self::NegativeAmount => "error.tables_split_negative",
        }
    }
}

/// Splits `total_centavos` evenly across `parts`, placing remainder centavos on the first parts.
/// Example: `split_equal(10000, 3) == [3334, 3333, 3333]`.
pub fn split_equal(total_centavos: i64, parts: usize) -> Result<Vec<i64>, SplitError> {
    if total_centavos < 0 {
        return Err(SplitError::NegativeAmount);
    }
    if parts == 0 || parts > 100 {
        return Err(SplitError::InvalidParts);
    }
    let count = i64::try_from(parts).map_err(|_| SplitError::InvalidParts)?;
    let base = total_centavos / count;
    let rem = total_centavos % count;
    Ok((0..count)
        .map(|idx| if idx < rem { base + 1 } else { base })
        .collect())
}

/// Splits one item total across `parts` identically to `split_equal`.
/// Example: `split_item(1001, 2) == [501, 500]`.
pub fn split_item(item_total_centavos: i64, parts: usize) -> Result<Vec<i64>, SplitError> {
    split_equal(item_total_centavos, parts)
}

/// Validates a custom split: every part >= 0, at least 1 part, and exact integer sum.
pub fn split_custom(total_centavos: i64, amounts: &[i64]) -> Result<Vec<i64>, SplitError> {
    if total_centavos < 0 {
        return Err(SplitError::NegativeAmount);
    }
    if amounts.is_empty() || amounts.len() > 100 {
        return Err(SplitError::InvalidParts);
    }
    let mut sum: i128 = 0;
    for &part in amounts {
        if part < 0 {
            return Err(SplitError::NegativeAmount);
        }
        sum += i128::from(part);
    }
    if sum != i128::from(total_centavos) {
        return Err(SplitError::AmountMismatch);
    }
    Ok(amounts.to_vec())
}

/// Verifies that tab totals reconcile exactly to `session_total_centavos`.
pub fn split_by_tab(
    session_total_centavos: i64,
    tab_totals: &[i64],
) -> Result<Vec<i64>, SplitError> {
    split_custom(session_total_centavos, tab_totals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_equal_and_item_splits() {
        assert_eq!(split_equal(10_000, 3).unwrap(), vec![3334, 3333, 3333]);
        assert_eq!(split_item(1001, 2).unwrap(), vec![501, 500]);
        assert_eq!(split_equal(0, 4).unwrap(), vec![0, 0, 0, 0]);
        assert_eq!(split_equal(100, 0), Err(SplitError::InvalidParts));
        assert_eq!(split_equal(-1, 2), Err(SplitError::NegativeAmount));
    }

    #[test]
    fn custom_and_tab_splits_require_exact_sum() {
        assert_eq!(split_custom(5000, &[2000, 3000]).unwrap(), vec![2000, 3000]);
        assert_eq!(
            split_custom(5000, &[2000, 2999]),
            Err(SplitError::AmountMismatch)
        );
        assert_eq!(
            split_custom(5000, &[-100, 5100]),
            Err(SplitError::NegativeAmount)
        );
    }
}
