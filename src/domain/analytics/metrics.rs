/// Sales counters shared by daily and channel aggregates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sales {
    pub orders_created: i64,
    pub orders_completed: i64,
    pub orders_cancelled: i64,
    pub orders_rejected: i64,
    pub gross_centavos: i64,
    pub refunded_centavos: i64,
}

impl Sales {
    pub fn add(&mut self, other: &Self) {
        for (total, value) in [
            (&mut self.orders_created, other.orders_created),
            (&mut self.orders_completed, other.orders_completed),
            (&mut self.orders_cancelled, other.orders_cancelled),
            (&mut self.orders_rejected, other.orders_rejected),
            (&mut self.gross_centavos, other.gross_centavos),
            (&mut self.refunded_centavos, other.refunded_centavos),
        ] {
            *total = total.saturating_add(value);
        }
    }

    /// Negative when a period only refunds sales confirmed before it.
    pub const fn net_centavos(&self) -> i64 {
        self.gross_centavos.saturating_sub(self.refunded_centavos)
    }

    pub fn average_ticket_centavos(&self) -> Option<i64> {
        div_round_half_up(self.net_centavos(), self.orders_completed)
    }

    pub fn cancellation_bps(&self) -> Option<i64> {
        ratio_bps(self.orders_cancelled, self.orders_created)
    }

    pub fn rejection_bps(&self) -> Option<i64> {
        ratio_bps(self.orders_rejected, self.orders_created)
    }

    pub fn refund_bps(&self) -> Option<i64> {
        ratio_bps(self.refunded_centavos, self.gross_centavos)
    }
}

/// Integer division rounded half away from zero. `None` without a positive divisor.
pub fn div_round_half_up(value: i64, divisor: i64) -> Option<i64> {
    if divisor <= 0 {
        return None;
    }
    let (value, divisor) = (i128::from(value), i128::from(divisor));
    let half = if value < 0 { -divisor } else { divisor };
    i64::try_from((value * 2 + half) / (divisor * 2)).ok()
}

/// Share of `whole` in basis points.
pub fn ratio_bps(part: i64, whole: i64) -> Option<i64> {
    if whole <= 0 {
        return None;
    }
    let (part, whole) = (i128::from(part), i128::from(whole));
    let half = if part < 0 { -whole } else { whole };
    i64::try_from((part * 20_000 + half) / (whole * 2)).ok()
}

/// Growth over a positive baseline, in basis points.
pub fn change_bps(current: i64, baseline: i64) -> Option<i64> {
    ratio_bps(current.checked_sub(baseline)?, baseline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_round_half_up_without_floats() {
        let sales = Sales {
            orders_created: 8,
            orders_completed: 6,
            orders_cancelled: 1,
            orders_rejected: 1,
            gross_centavos: 10_003,
            refunded_centavos: 1_000,
        };
        assert_eq!(sales.net_centavos(), 9_003);
        assert_eq!(sales.average_ticket_centavos(), Some(1_501));
        assert_eq!(sales.cancellation_bps(), Some(1_250));
        assert_eq!(sales.refund_bps(), Some(1_000));
        assert_eq!(Sales::default().average_ticket_centavos(), None);
        assert_eq!(Sales::default().refund_bps(), None);
        assert_eq!(div_round_half_up(5, 2), Some(3));
        assert_eq!(div_round_half_up(-5, 2), Some(-3));
        assert_eq!(change_bps(150, 100), Some(5_000));
        assert_eq!(change_bps(50, 100), Some(-5_000));
        assert_eq!(change_bps(50, 0), None);
        assert_eq!(ratio_bps(i64::MAX, 1), None);
    }
}
