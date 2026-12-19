//! Embedded Stripe Payment Links catalog (one link per billing cycle).
//! The capture files under `deploy/stripe/` are the source of truth for URLs;
//! amounts are never trusted from them — [`PaymentLinks::validate`] compares
//! every amount with the commercial catalog entry quote.

use serde::Deserialize;
use uuid::Uuid;

use crate::domain::billing::BillingPlan;
use crate::domain::commercial::{BillingCycle, ENTRY_OFFER, catalog};

const LIVE_JSON: &str = include_str!("../../../deploy/stripe/stripe.live.json");
const SANDBOX_JSON: &str = include_str!("../../../deploy/stripe/stripe.sandbox.json");

#[derive(Debug, Clone, Deserialize)]
struct RawLinks {
    mode: String,
    currency: String,
    offer: String,
    #[allow(dead_code)]
    catalog_version: Option<serde_json::Value>,
    link_url_monthly: String,
    link_url_semiannual: String,
    link_url_annual: String,
    amount_monthly: String,
    amount_semiannual: String,
    amount_annual: String,
    portal_login_url: String,
}

#[derive(Debug, Clone)]
pub struct PaymentLinks {
    mode: String,
    currency: String,
    offer: String,
    monthly_url: String,
    semiannual_url: String,
    annual_url: String,
    monthly_amount: String,
    semiannual_amount: String,
    annual_amount: String,
    portal_login_url: String,
}

impl PaymentLinks {
    /// Loads and validates the embedded catalog for `live` or `sandbox`.
    pub fn embedded(mode: &str) -> Result<Self, String> {
        let raw = match mode {
            "live" => LIVE_JSON,
            "sandbox" => SANDBOX_JSON,
            other => return Err(format!("unknown Stripe Payment Links mode '{other}'")),
        };
        let links = Self::parse(raw)?;
        if links.mode != mode {
            return Err(format!(
                "Stripe Payment Links mode '{mode}' does not match catalog mode '{}'",
                links.mode
            ));
        }
        links.validate()?;
        Ok(links)
    }

    fn parse(raw: &str) -> Result<Self, String> {
        let raw: RawLinks = serde_json::from_str(raw)
            .map_err(|_| "invalid Stripe Payment Links catalog".to_owned())?;
        Ok(Self {
            mode: raw.mode,
            currency: raw.currency,
            offer: raw.offer,
            monthly_url: raw.link_url_monthly,
            semiannual_url: raw.link_url_semiannual,
            annual_url: raw.link_url_annual,
            monthly_amount: raw.amount_monthly,
            semiannual_amount: raw.amount_semiannual,
            annual_amount: raw.amount_annual,
            portal_login_url: raw.portal_login_url,
        })
    }

    /// The catalog must price exactly the entry offer in BRL, with test-mode
    /// links only in sandbox mode.
    pub fn validate(&self) -> Result<(), String> {
        if self.mode != "live" && self.mode != "sandbox" {
            return Err("Stripe Payment Links mode must be live or sandbox".into());
        }
        if self.offer != ENTRY_OFFER {
            return Err("Stripe Payment Links offer must be the entry offer".into());
        }
        if self.currency != "brl" {
            return Err("Stripe Payment Links currency must be brl".into());
        }
        for cycle in BillingCycle::ALL {
            let expected = catalog().entry_quote(cycle).total_centavos;
            let listed: i64 = self
                .amount(cycle)
                .parse()
                .map_err(|_| "Stripe Payment Links amount must be integer centavos".to_owned())?;
            if listed != expected {
                return Err(format!(
                    "Stripe Payment Links amount for {} does not match the commercial catalog",
                    cycle.key()
                ));
            }
            check_link(self.link_url(cycle), &self.mode)?;
        }
        check_portal(&self.portal_login_url, &self.mode)
    }

    fn amount(&self, cycle: BillingCycle) -> &str {
        match cycle {
            BillingCycle::Monthly => &self.monthly_amount,
            BillingCycle::Semiannual => &self.semiannual_amount,
            BillingCycle::Annual => &self.annual_amount,
        }
    }

    fn link_url(&self, cycle: BillingCycle) -> &str {
        match cycle {
            BillingCycle::Monthly => &self.monthly_url,
            BillingCycle::Semiannual => &self.semiannual_url,
            BillingCycle::Annual => &self.annual_url,
        }
    }

    pub fn checkout_url(&self, plan: BillingPlan, reference: Uuid) -> String {
        format!("{}?client_reference_id={}", self.link_url(plan), reference)
    }

    pub fn portal_url(&self) -> &str {
        &self.portal_login_url
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }
}

fn check_link(url: &str, mode: &str) -> Result<(), String> {
    let test_prefix = "https://buy.stripe.com/test_";
    if !url.starts_with("https://buy.stripe.com/") {
        return Err("Stripe Payment Links URL must use https://buy.stripe.com/".into());
    }
    if (mode == "sandbox") != url.starts_with(test_prefix) {
        return Err("Stripe Payment Links test-mode URL does not match its mode".into());
    }
    Ok(())
}

fn check_portal(url: &str, mode: &str) -> Result<(), String> {
    let test_prefix = "https://billing.stripe.com/p/login/test_";
    if !url.starts_with("https://billing.stripe.com/p/login/") {
        return Err("Stripe portal URL must use https://billing.stripe.com/p/login/".into());
    }
    if (mode == "sandbox") != url.starts_with(test_prefix) {
        return Err("Stripe portal test-mode URL does not match its mode".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_embedded_catalogs_parse_and_validate() {
        for mode in ["live", "sandbox"] {
            let links = PaymentLinks::embedded(mode).unwrap();
            assert_eq!(links.mode(), mode);
            links.validate().unwrap();
            assert!(
                links
                    .portal_url()
                    .starts_with("https://billing.stripe.com/p/login/")
            );
        }
        assert!(PaymentLinks::embedded("production").is_err());
    }

    #[test]
    fn checkout_url_carries_the_reference() {
        let links = PaymentLinks::embedded("sandbox").unwrap();
        let reference = Uuid::nil();
        let url = links.checkout_url(BillingPlan::Monthly, reference);
        assert!(url.starts_with("https://buy.stripe.com/test_"));
        assert!(url.ends_with(&format!("?client_reference_id={reference}")));
        assert!(
            links
                .checkout_url(BillingPlan::Semiannual, reference)
                .starts_with("https://buy.stripe.com/test_")
        );
        assert!(
            links
                .checkout_url(BillingPlan::Annual, reference)
                .starts_with("https://buy.stripe.com/test_")
        );
    }

    #[test]
    fn tampered_amount_fails_validation() {
        let tampered = SANDBOX_JSON.replace(
            "\"amount_monthly\": \"2990\"",
            "\"amount_monthly\": \"2989\"",
        );
        assert_ne!(tampered, SANDBOX_JSON);
        let links = PaymentLinks::parse(&tampered).unwrap();
        assert!(links.validate().is_err());
    }

    #[test]
    fn wrong_offer_or_currency_fails_validation() {
        let wrong_offer = SANDBOX_JSON.replace("\"offer\": \"menu\"", "\"offer\": \"other\"");
        assert!(
            PaymentLinks::parse(&wrong_offer)
                .unwrap()
                .validate()
                .is_err()
        );
        let wrong_currency = SANDBOX_JSON.replace("\"currency\": \"brl\"", "\"currency\": \"usd\"");
        assert!(
            PaymentLinks::parse(&wrong_currency)
                .unwrap()
                .validate()
                .is_err()
        );
    }
}
