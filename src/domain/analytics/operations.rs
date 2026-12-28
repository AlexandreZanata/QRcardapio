//! Duration metrics, fixed histogram bands and summary math for operational timing reports.
//! Integer arithmetic only; averages are always `sum(total_seconds) / sum(samples)`.

use chrono::{DateTime, Utc};

use super::metrics::{div_round_half_up, ratio_bps};

/// Samples above 12 hours are treated as stale outliers and discarded.
pub const MAX_DURATION_SECONDS: i64 = 12 * 3_600;
/// Below five samples the UI flags the reading as having little data.
pub const MIN_SAMPLE_COUNT: i64 = 5;

pub const BAND_15M_SECONDS: i64 = 15 * 60;
pub const BAND_30M_SECONDS: i64 = 30 * 60;
pub const BAND_45M_SECONDS: i64 = 45 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DurationKind {
    TicketPrep,
    OrderPrep,
    OrderDelivery,
    CourierTrip,
}

impl DurationKind {
    pub const ALL: [Self; 4] = [
        Self::TicketPrep,
        Self::OrderPrep,
        Self::OrderDelivery,
        Self::CourierTrip,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TicketPrep => "ticket_prep",
            Self::OrderPrep => "order_prep",
            Self::OrderDelivery => "order_delivery",
            Self::CourierTrip => "courier_trip",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == raw)
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::TicketPrep => "analytics.ops.kind_ticket_prep",
            Self::OrderPrep => "analytics.ops.kind_order_prep",
            Self::OrderDelivery => "analytics.ops.kind_order_delivery",
            Self::CourierTrip => "analytics.ops.kind_courier_trip",
        }
    }

    pub const fn count_label_key(self) -> &'static str {
        match self {
            Self::TicketPrep => "analytics.ops.tickets_count",
            Self::OrderPrep | Self::OrderDelivery => "analytics.ops.orders_count",
            Self::CourierTrip => "analytics.ops.deliveries_count",
        }
    }

    pub const fn empty_key(self) -> &'static str {
        match self {
            Self::TicketPrep => "analytics.ops.empty_ticket_prep",
            Self::OrderPrep => "analytics.ops.empty_order_prep",
            Self::OrderDelivery => "analytics.ops.empty_order_delivery",
            Self::CourierTrip => "analytics.ops.empty_courier_trip",
        }
    }
}

/// Inclusive non-negative elapsed seconds, discarding negatives and outliers above 12 h.
pub fn measure_seconds(start: DateTime<Utc>, end: DateTime<Utc>) -> Option<i64> {
    let seconds = end.signed_duration_since(start).num_seconds();
    (0..=MAX_DURATION_SECONDS)
        .contains(&seconds)
        .then_some(seconds)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DurationSummary {
    pub samples: i64,
    pub total_seconds: i64,
    pub max_seconds: i64,
    pub b_le_15m: i64,
    pub b_15_30m: i64,
    pub b_30_45m: i64,
    pub b_gt_45m: i64,
}

impl DurationSummary {
    pub fn from_sample(seconds: i64) -> Self {
        let mut s = Self {
            samples: 1,
            total_seconds: seconds,
            max_seconds: seconds,
            ..Self::default()
        };
        if seconds <= BAND_15M_SECONDS {
            s.b_le_15m = 1;
        } else if seconds <= BAND_30M_SECONDS {
            s.b_15_30m = 1;
        } else if seconds <= BAND_45M_SECONDS {
            s.b_30_45m = 1;
        } else {
            s.b_gt_45m = 1;
        }
        s
    }

    pub fn add(&mut self, other: &Self) {
        self.samples = self.samples.saturating_add(other.samples);
        self.total_seconds = self.total_seconds.saturating_add(other.total_seconds);
        self.max_seconds = self.max_seconds.max(other.max_seconds);
        self.b_le_15m = self.b_le_15m.saturating_add(other.b_le_15m);
        self.b_15_30m = self.b_15_30m.saturating_add(other.b_15_30m);
        self.b_30_45m = self.b_30_45m.saturating_add(other.b_30_45m);
        self.b_gt_45m = self.b_gt_45m.saturating_add(other.b_gt_45m);
    }

    pub fn average_seconds(&self) -> Option<i64> {
        div_round_half_up(self.total_seconds, self.samples)
    }

    pub const fn is_low_sample(&self) -> bool {
        self.samples > 0 && self.samples < MIN_SAMPLE_COUNT
    }

    pub fn band_bps(&self, count: i64) -> Option<i64> {
        ratio_bps(count, self.samples)
    }

    /// Four mutually exclusive histogram bands with their counts and shares in basis points.
    pub fn bands(&self) -> [(&'static str, i64, Option<i64>); 4] {
        [
            (
                "analytics.ops.band_le_15m",
                self.b_le_15m,
                self.band_bps(self.b_le_15m),
            ),
            (
                "analytics.ops.band_15_30m",
                self.b_15_30m,
                self.band_bps(self.b_15_30m),
            ),
            (
                "analytics.ops.band_30_45m",
                self.b_30_45m,
                self.band_bps(self.b_30_45m),
            ),
            (
                "analytics.ops.band_gt_45m",
                self.b_gt_45m,
                self.band_bps(self.b_gt_45m),
            ),
        ]
    }
}

/// Difference across all three tenders of a closed cash session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CashDifferenceTotals {
    pub cash_centavos: i64,
    pub pix_centavos: i64,
    pub card_centavos: i64,
}

impl CashDifferenceTotals {
    pub const fn total_centavos(&self) -> i64 {
        self.cash_centavos
            .saturating_add(self.pix_centavos)
            .saturating_add(self.card_centavos)
    }

    pub fn add(&mut self, cash: i64, pix: i64, card: i64) {
        self.cash_centavos = self.cash_centavos.saturating_add(cash);
        self.pix_centavos = self.pix_centavos.saturating_add(pix);
        self.card_centavos = self.card_centavos.saturating_add(card);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(raw: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(raw)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn duration_kind_keys_match_what_is_counted() {
        assert_eq!(
            DurationKind::TicketPrep.count_label_key(),
            "analytics.ops.tickets_count"
        );
        assert_eq!(
            DurationKind::OrderPrep.count_label_key(),
            "analytics.ops.orders_count"
        );
        assert_eq!(
            DurationKind::OrderDelivery.count_label_key(),
            "analytics.ops.orders_count"
        );
        assert_eq!(
            DurationKind::CourierTrip.count_label_key(),
            "analytics.ops.deliveries_count"
        );
        assert_eq!(
            DurationKind::TicketPrep.empty_key(),
            "analytics.ops.empty_ticket_prep"
        );
        assert_eq!(
            DurationKind::OrderPrep.empty_key(),
            "analytics.ops.empty_order_prep"
        );
        assert_eq!(
            DurationKind::OrderDelivery.empty_key(),
            "analytics.ops.empty_order_delivery"
        );
        assert_eq!(
            DurationKind::CourierTrip.empty_key(),
            "analytics.ops.empty_courier_trip"
        );
    }

    #[test]
    fn measures_durations_and_discards_negatives_and_outliers() {
        assert_eq!(
            measure_seconds(ts("2026-12-27T12:00:00Z"), ts("2026-12-27T12:15:30Z")),
            Some(930)
        );
        assert_eq!(
            measure_seconds(ts("2026-12-27T12:00:00+00:00"), ts("2026-12-27T12:00:00Z")),
            Some(0)
        );
        assert_eq!(
            measure_seconds(ts("2026-12-27T12:10:00Z"), ts("2026-12-27T12:09:59Z")),
            None
        );
        assert_eq!(
            measure_seconds(ts("2026-12-27T00:00:00Z"), ts("2026-12-27T12:00:01Z")),
            None
        );
    }

    #[test]
    fn aggregates_bands_and_averages_without_averaging_averages() {
        let mut s = DurationSummary::default();
        s.add(&DurationSummary::from_sample(900));
        s.add(&DurationSummary::from_sample(901));
        s.add(&DurationSummary::from_sample(1_800));
        s.add(&DurationSummary::from_sample(2_700));
        s.add(&DurationSummary::from_sample(2_701));
        assert_eq!(s.samples, 5);
        assert!(!s.is_low_sample());
        assert_eq!(s.b_le_15m, 1);
        assert_eq!(s.b_15_30m, 2);
        assert_eq!(s.b_30_45m, 1);
        assert_eq!(s.b_gt_45m, 1);
        assert_eq!(s.max_seconds, 2_701);
        assert_eq!(s.average_seconds(), Some(1_800));
        assert_eq!(s.band_bps(s.b_15_30m), Some(4_000));
        assert!(DurationSummary::from_sample(10).is_low_sample());
    }
}
