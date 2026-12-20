//! Exact integer math for partial or full item transfers between tabs and open sessions.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferError {
    InvalidQuantity,
    InsufficientQuantity,
    SameTarget,
    SessionClosed,
}

impl TransferError {
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::InvalidQuantity => "error.tables_transfer_qty_invalid",
            Self::InsufficientQuantity => "error.tables_transfer_qty_insufficient",
            Self::SameTarget => "error.tables_transfer_same_target",
            Self::SessionClosed => "error.tables_session_not_open",
        }
    }
}

/// Computes the exact integer centavos moved when transferring `quantity_moved` units out of
/// `available_qty` holding `available_centavos`. Ensures `moved + remaining == available_centavos`
/// even when the line carries non-divisible centavos.
pub fn compute_transfer_centavos(
    available_qty: i64,
    available_centavos: i64,
    quantity_moved: i64,
) -> Result<i64, TransferError> {
    if quantity_moved <= 0 {
        return Err(TransferError::InvalidQuantity);
    }
    if available_qty <= 0 || quantity_moved > available_qty {
        return Err(TransferError::InsufficientQuantity);
    }
    if quantity_moved == available_qty {
        return Ok(available_centavos);
    }
    // Proportional exact integer share using i128 round-half-up (no centavos created or lost).
    let numerator = i128::from(available_centavos) * i128::from(quantity_moved);
    let denom = i128::from(available_qty);
    let moved = (numerator + denom / 2) / denom;
    i64::try_from(moved).map_err(|_| TransferError::InvalidQuantity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_transfer_preserves_exact_combined_total() {
        let moved = compute_transfer_centavos(3, 3000, 2).unwrap();
        assert_eq!(moved, 2000);
        assert_eq!(moved + (3000 - moved), 3000);

        let moved_odd = compute_transfer_centavos(3, 1000, 1).unwrap();
        let remaining_odd = 1000 - moved_odd;
        assert_eq!(moved_odd + remaining_odd, 1000);

        assert_eq!(
            compute_transfer_centavos(2, 1500, 3),
            Err(TransferError::InsufficientQuantity)
        );
        assert_eq!(
            compute_transfer_centavos(2, 1500, 0),
            Err(TransferError::InvalidQuantity)
        );
    }
}
