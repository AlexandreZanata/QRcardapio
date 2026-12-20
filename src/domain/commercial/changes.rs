//! Pure integer math and classification for modular subscription changes
//! (add/remove/replace modules and cycle changes).

use std::collections::BTreeSet;

use chrono::NaiveDate;

use super::{BillingCycle, Quote};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    AddModules,
    RemoveModules,
    ReplaceSelection,
    ChangeCycle,
}

impl ChangeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AddModules => "add_modules",
            Self::RemoveModules => "remove_modules",
            Self::ReplaceSelection => "replace_selection",
            Self::ChangeCycle => "change_cycle",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::AddModules => "billing.change_kind_add",
            Self::RemoveModules => "billing.change_kind_remove",
            Self::ReplaceSelection => "billing.change_kind_replace",
            Self::ChangeCycle => "billing.change_kind_cycle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveMode {
    NextRenewal,
    Immediate,
}

impl EffectiveMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NextRenewal => "next_renewal",
            Self::Immediate => "immediate",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "next_renewal" => Some(Self::NextRenewal),
            "immediate" => Some(Self::Immediate),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentTerms {
    pub contract_id: String,
    pub cycle: BillingCycle,
    pub total_centavos: i64,
    pub offer_codes: BTreeSet<String>,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionChangeQuote {
    pub kind: ChangeKind,
    pub mode: EffectiveMode,
    pub effective_on: NaiveDate,
    pub old_total_centavos: i64,
    pub new_total_centavos: i64,
    /// Difference billed immediately when upgrading mid-cycle (0 for next-renewal or downgrades).
    pub prorated_delta_centavos: i64,
    pub added_offers: Vec<String>,
    pub removed_offers: Vec<String>,
    pub new_quote: Quote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeError {
    NoChanges,
    ImmediateRequiresUpgrade,
}

impl ChangeError {
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::NoChanges => "error.billing_change_empty",
            Self::ImmediateRequiresUpgrade => "error.billing_change_immediate_upgrade_only",
        }
    }
}

/// Computes a provider-neutral change quote using exact integer arithmetic (`i128` round half up).
/// Downgrades and removals always apply at next renewal without automatic refunds.
pub fn compute_change_quote(
    current: &CurrentTerms,
    new_quote: Quote,
    requested_mode: EffectiveMode,
    today: NaiveDate,
) -> Result<SubscriptionChangeQuote, ChangeError> {
    let next_offers: BTreeSet<String> = new_quote
        .lines
        .iter()
        .map(|line| format!("{}:{}", line.kind.as_str(), line.code))
        .collect();
    let added: Vec<String> = next_offers
        .difference(&current.offer_codes)
        .cloned()
        .collect();
    let removed: Vec<String> = current
        .offer_codes
        .difference(&next_offers)
        .cloned()
        .collect();
    let cycle_changed = current.cycle != new_quote.cycle;
    if added.is_empty() && removed.is_empty() && !cycle_changed {
        return Err(ChangeError::NoChanges);
    }

    let kind = match (added.is_empty(), removed.is_empty(), cycle_changed) {
        (true, true, true) => ChangeKind::ChangeCycle,
        (false, true, false) => ChangeKind::AddModules,
        (true, false, false) => ChangeKind::RemoveModules,
        _ => ChangeKind::ReplaceSelection,
    };

    let is_upgrade = new_quote.total_centavos > current.total_centavos;
    let is_pure_addition = !added.is_empty() && removed.is_empty() && !cycle_changed && is_upgrade;

    let (mode, effective_on, prorated_delta_centavos) = match requested_mode {
        EffectiveMode::NextRenewal => (EffectiveMode::NextRenewal, current.period_end, 0),
        EffectiveMode::Immediate => {
            if !is_pure_addition {
                return Err(ChangeError::ImmediateRequiresUpgrade);
            }
            let diff = new_quote.total_centavos - current.total_centavos;
            let total_days = (current.period_end - current.period_start)
                .num_days()
                .max(1);
            let remaining_days = (current.period_end - today).num_days().clamp(0, total_days);
            let delta = prorate_half_up(diff, remaining_days, total_days);
            if delta == 0 {
                (EffectiveMode::NextRenewal, current.period_end, 0)
            } else {
                (EffectiveMode::Immediate, today, delta)
            }
        }
    };

    Ok(SubscriptionChangeQuote {
        kind,
        mode,
        effective_on,
        old_total_centavos: current.total_centavos,
        new_total_centavos: new_quote.total_centavos,
        prorated_delta_centavos,
        added_offers: added,
        removed_offers: removed,
        new_quote,
    })
}

/// Exact integer proration: `amount * remaining_days / total_days`, round half up.
pub fn prorate_half_up(amount_centavos: i64, remaining_days: i64, total_days: i64) -> i64 {
    if amount_centavos <= 0 || remaining_days <= 0 || total_days <= 0 {
        return 0;
    }
    let clamped = remaining_days.min(total_days) as i128;
    let total = total_days as i128;
    let numerator = amount_centavos as i128 * clamped;
    let rounded = (numerator + total / 2) / total;
    i64::try_from(rounded).expect("prorated amount fits in i64")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::commercial::{OfferKind, OfferRef, QuoteRequest, SaleChannel, catalog};

    fn base_terms(
        cycle: BillingCycle,
        total: i64,
        start: NaiveDate,
        end: NaiveDate,
    ) -> CurrentTerms {
        CurrentTerms {
            contract_id: "c1".into(),
            cycle,
            total_centavos: total,
            offer_codes: BTreeSet::from(["module:menu".to_owned()]),
            period_start: start,
            period_end: end,
        }
    }

    #[test]
    fn proration_rounds_half_up_in_integer_centavos() {
        assert_eq!(prorate_half_up(3990, 15, 30), 1995);
        assert_eq!(prorate_half_up(100, 1, 3), 33);
        assert_eq!(prorate_half_up(100, 2, 3), 67);
        assert_eq!(prorate_half_up(1001, 1, 2), 501);
        assert_eq!(prorate_half_up(3990, 0, 30), 0);
        assert_eq!(prorate_half_up(3990, 45, 30), 3990);
    }

    #[test]
    fn cycle_change_and_no_change_are_classified_cleanly() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let current = base_terms(BillingCycle::Monthly, 2990, start, end);

        let same = catalog()
            .quote(
                &QuoteRequest::module("menu", BillingCycle::Monthly),
                SaleChannel::Standard,
            )
            .unwrap();
        assert_eq!(
            compute_change_quote(&current, same, EffectiveMode::NextRenewal, start),
            Err(ChangeError::NoChanges)
        );

        let annual = catalog()
            .quote(
                &QuoteRequest::module("menu", BillingCycle::Annual),
                SaleChannel::Standard,
            )
            .unwrap();
        let changed =
            compute_change_quote(&current, annual, EffectiveMode::NextRenewal, start).unwrap();
        assert_eq!(changed.kind, ChangeKind::ChangeCycle);
        assert_eq!(changed.mode, EffectiveMode::NextRenewal);
        assert_eq!(changed.prorated_delta_centavos, 0);
        assert_eq!(changed.effective_on, end);
    }

    #[test]
    fn immediate_mode_only_applies_to_pure_additions() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let mut current = base_terms(BillingCycle::Monthly, 2990, start, end);
        current.offer_codes.insert("module:tables".to_owned());
        current.total_centavos = 6980;
        let downgraded = catalog()
            .quote(
                &QuoteRequest::module("menu", BillingCycle::Monthly),
                SaleChannel::Standard,
            )
            .unwrap();
        assert_eq!(
            compute_change_quote(&current, downgraded, EffectiveMode::Immediate, start),
            Err(ChangeError::ImmediateRequiresUpgrade)
        );
        let _ = OfferRef {
            kind: OfferKind::Module,
            code: "menu".into(),
        };
    }
}
