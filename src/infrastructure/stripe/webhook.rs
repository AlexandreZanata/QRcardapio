//! Stripe snapshot events (API `2026-11-18.endive`) translated into provider-neutral facts.

use serde::Deserialize;
use serde_json::Value;

mod helpers;
#[cfg(test)]
mod tests;

use super::valid_id;
use crate::domain::payments::{
    CheckoutState, GatewayEvent, PRIORITY_SETTLED, PaymentProvider, SubscriptionState,
};
use helpers::{billing_date, is_ours, text, timestamp, value_at};

const STRIPE: PaymentProvider = PaymentProvider::Stripe;

#[derive(Deserialize)]
pub struct Event {
    pub id: String,
    #[serde(rename = "type")]
    kind: String,
    created: i64,
    pub livemode: bool,
    data: EventData,
}

#[derive(Deserialize)]
struct EventData {
    object: Value,
}

/// What the application must do with one Stripe event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Apply(Vec<GatewayEvent>),
    /// A refund or dispute on a payment intent; the invoice is resolved through the API.
    Charge {
        payment_intent: String,
        restore: bool,
        at: String,
    },
    /// `invoice_payment.paid`: maps a payment intent to its invoice locally.
    InvoicePayment {
        payment_intent: String,
        invoice: String,
    },
    Ignore,
}

impl Event {
    pub fn dedupe_key(&self) -> Option<String> {
        valid_id(&self.id, "evt_").then(|| STRIPE.qualify(&self.id))
    }

    pub fn into_parsed(self) -> Result<Parsed, &'static str> {
        let at = timestamp(self.created).ok_or("invalid event timestamp")?;
        let object = &self.data.object;
        match self.kind.as_str() {
            "checkout.session.completed" | "checkout.session.async_payment_succeeded" => {
                if !is_ours(object.get("metadata")) {
                    return Ok(Parsed::Ignore);
                }
                if text(object, &["mode"]) != Some("subscription") {
                    return Ok(Parsed::Ignore);
                }
                let session = text(object, &["id"]).filter(|id| valid_id(id, "cs_"));
                let session = session.ok_or("invalid checkout session")?;
                let reference = text(object, &["client_reference_id"])
                    .and_then(|r| uuid::Uuid::parse_str(r).ok())
                    .map(|r| r.to_string());
                let mut events = vec![GatewayEvent::Checkout {
                    id: STRIPE.qualify(session),
                    reference,
                    state: CheckoutState::Paid,
                }];
                if let Some(subscription) =
                    text(object, &["subscription"]).filter(|id| valid_id(id, "sub_"))
                {
                    events.push(GatewayEvent::Subscription {
                        id: STRIPE.qualify(subscription),
                        checkout: Some(STRIPE.qualify(session)),
                        state: SubscriptionState::Active,
                        at,
                    });
                }
                Ok(Parsed::Apply(events))
            }
            "checkout.session.expired" => {
                if !is_ours(object.get("metadata")) {
                    return Ok(Parsed::Ignore);
                }
                let session = text(object, &["id"]).filter(|id| valid_id(id, "cs_"));
                let session = session.ok_or("invalid checkout session")?;
                Ok(Parsed::Apply(vec![GatewayEvent::Checkout {
                    id: STRIPE.qualify(session),
                    reference: None,
                    state: CheckoutState::Closed,
                }]))
            }
            "customer.subscription.created"
            | "customer.subscription.updated"
            | "customer.subscription.deleted" => {
                if !is_ours(object.get("metadata")) {
                    return Ok(Parsed::Ignore);
                }
                let id = text(object, &["id"]).filter(|id| valid_id(id, "sub_"));
                let id = id.ok_or("invalid subscription")?;
                let cancelling =
                    object.get("cancel_at_period_end").and_then(Value::as_bool) == Some(true);
                let state = match (self.kind.as_str(), text(object, &["status"])) {
                    ("customer.subscription.deleted", _)
                    | (_, Some("canceled" | "incomplete_expired")) => SubscriptionState::Deleted,
                    _ if cancelling => SubscriptionState::Deleted,
                    (_, Some("active" | "trialing")) => SubscriptionState::Active,
                    (_, Some("past_due" | "unpaid" | "paused")) => SubscriptionState::Inactive,
                    _ => return Ok(Parsed::Ignore),
                };
                Ok(Parsed::Apply(vec![GatewayEvent::Subscription {
                    id: STRIPE.qualify(id),
                    checkout: None,
                    state,
                    at,
                }]))
            }
            "invoice.paid" => parse_invoice(object, at),
            "invoice_payment.paid" => parse_invoice_payment(object),
            "charge.refunded" => {
                let fully = object.get("refunded").and_then(Value::as_bool) == Some(true);
                charge(object, !fully, false, at)
            }
            "charge.dispute.created" => charge(object, false, false, at),
            "charge.dispute.closed" => {
                let restore = matches!(text(object, &["status"]), Some("won" | "warning_closed"));
                charge(object, false, restore, at)
            }
            _ => Ok(Parsed::Ignore),
        }
    }
}

fn parse_invoice(object: &Value, at: String) -> Result<Parsed, &'static str> {
    if !is_ours(value_at(
        object,
        &["parent", "subscription_details", "metadata"],
    )) {
        return Ok(Parsed::Ignore);
    }
    if text(object, &["parent", "type"]) != Some("subscription_details") {
        return Ok(Parsed::Ignore);
    }
    let invoice = text(object, &["id"]).filter(|id| valid_id(id, "in_"));
    let invoice = invoice.ok_or("invalid invoice")?;
    let subscription = text(object, &["parent", "subscription_details", "subscription"])
        .filter(|id| valid_id(id, "sub_"))
        .ok_or("invoice without subscription")?;
    let period_start = object
        .get("lines")
        .and_then(|lines| lines.get("data"))
        .and_then(Value::as_array)
        .and_then(|lines| {
            lines
                .iter()
                .find(|line| text(line, &["parent", "type"]) == Some("subscription_item_details"))
                .or_else(|| {
                    lines.iter().find(|line| {
                        text(line, &["parent", "type"]) == Some("invoice_item_details")
                    })
                })
        })
        .and_then(|line| line.get("period")?.get("start")?.as_i64())
        .ok_or("invoice without subscription period")?;
    let due_date = billing_date(period_start).ok_or("invalid period")?;
    let settled = text(object, &["status"]) == Some("paid")
        && text(object, &["currency"]) == Some("brl")
        && object.get("amount_remaining").and_then(Value::as_i64) == Some(0);
    let confirmed = object
        .get("amount_paid")
        .and_then(Value::as_i64)
        .filter(|amount| settled && *amount > 0);
    let Some(confirmed) = confirmed else {
        return Ok(Parsed::Ignore);
    };
    Ok(Parsed::Apply(vec![GatewayEvent::Payment {
        id: STRIPE.qualify(invoice),
        checkout: None,
        subscription_id: STRIPE.qualify(subscription),
        confirmed_centavos: Some(confirmed),
        due_date,
        priority: PRIORITY_SETTLED,
        at,
    }]))
}

fn parse_invoice_payment(object: &Value) -> Result<Parsed, &'static str> {
    if text(object, &["status"]) != Some("paid")
        || text(object, &["payment", "type"]) != Some("payment_intent")
    {
        return Ok(Parsed::Ignore);
    }
    let payment_intent =
        text(object, &["payment", "payment_intent"]).filter(|id| valid_id(id, "pi_"));
    let invoice = text(object, &["invoice"]).filter(|id| valid_id(id, "in_"));
    match (payment_intent, invoice) {
        (Some(payment_intent), Some(invoice)) => Ok(Parsed::InvoicePayment {
            payment_intent: payment_intent.to_owned(),
            invoice: invoice.to_owned(),
        }),
        _ => Ok(Parsed::Ignore),
    }
}

fn charge(
    object: &Value,
    partial: bool,
    restore: bool,
    at: String,
) -> Result<Parsed, &'static str> {
    if partial {
        // Partial refunds keep coverage (same policy as Asaas partial refunds).
        return Ok(Parsed::Ignore);
    }
    let Some(payment_intent) = text(object, &["payment_intent"]).filter(|id| valid_id(id, "pi_"))
    else {
        return Ok(Parsed::Ignore);
    };
    Ok(Parsed::Charge {
        payment_intent: payment_intent.to_owned(),
        restore,
        at,
    })
}
