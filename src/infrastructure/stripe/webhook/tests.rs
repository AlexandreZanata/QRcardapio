use super::*;
use serde_json::json;

fn event(kind: &str, object: Value) -> Event {
    serde_json::from_value(json!({
        "id": "evt_1", "type": kind, "created": 1_798_765_432, "livemode": false,
        "data": {"object": object}
    }))
    .unwrap()
}

const OWNED: &str = r#"{"app": "qrcardapio"}"#;

fn owned_metadata() -> Value {
    serde_json::from_str(OWNED).unwrap()
}

#[test]
fn completed_checkout_links_session_and_subscription() {
    let parsed = event(
        "checkout.session.completed",
        json!({"id": "cs_test_a", "mode": "subscription", "subscription": "sub_9",
               "client_reference_id": "0193a0c0-0000-7000-8000-00000000000a",
               "metadata": owned_metadata()}),
    )
    .into_parsed()
    .unwrap();
    let Parsed::Apply(events) = parsed else {
        panic!("expected events")
    };
    assert_eq!(events.len(), 2);
    assert!(
        matches!(&events[1], GatewayEvent::Subscription { id, checkout: Some(c), .. }
        if id == "stripe:sub_9" && c == "stripe:cs_test_a")
    );
}

#[test]
fn paid_invoice_uses_the_line_period_in_billing_time() {
    let invoice = json!({
        "id": "in_1", "status": "paid", "currency": "brl", "amount_paid": 2990, "amount_remaining": 0,
        "parent": {"type": "subscription_details", "subscription_details": {"subscription": "sub_9", "metadata": owned_metadata()}},
        "lines": {"data": [{"parent": {"type": "subscription_item_details"}, "period": {"start": 1_798_772_400, "end": 1_801_450_800}}]}
    });
    let Parsed::Apply(events) = event("invoice.paid", invoice).into_parsed().unwrap() else {
        panic!("expected payment")
    };
    assert!(
        matches!(&events[0], GatewayEvent::Payment { id, subscription_id, confirmed_centavos: Some(2990), due_date, .. }
        if id == "stripe:in_1" && subscription_id == "stripe:sub_9"
           && *due_date == chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap())
    );
    let unpaid = json!({"id": "in_2", "status": "open", "currency": "brl", "amount_paid": 0, "amount_remaining": 2990,
        "parent": {"type": "subscription_details", "subscription_details": {"subscription": "sub_9", "metadata": owned_metadata()}},
        "lines": {"data": [{"parent": {"type": "subscription_item_details"}, "period": {"start": 1, "end": 2}}]}});
    assert_eq!(
        event("invoice.paid", unpaid).into_parsed().unwrap(),
        Parsed::Ignore
    );
}

#[test]
fn subscription_status_and_cancellation_map_to_local_states() {
    let state = |kind: &str, object: Value| match event(kind, object).into_parsed().unwrap() {
        Parsed::Apply(events) => match &events[0] {
            GatewayEvent::Subscription { state, .. } => *state,
            _ => panic!("subscription expected"),
        },
        other => panic!("unexpected {other:?}"),
    };
    let owned = |mut object: Value| {
        object["metadata"] = owned_metadata();
        object
    };
    assert_eq!(
        state(
            "customer.subscription.updated",
            owned(json!({"id": "sub_1", "status": "active"}))
        ),
        SubscriptionState::Active
    );
    assert_eq!(
        state(
            "customer.subscription.updated",
            owned(json!({"id": "sub_1", "status": "past_due"}))
        ),
        SubscriptionState::Inactive
    );
    assert_eq!(
        state(
            "customer.subscription.updated",
            owned(json!({"id": "sub_1", "status": "active", "cancel_at_period_end": true}))
        ),
        SubscriptionState::Deleted
    );
    assert_eq!(
        state(
            "customer.subscription.deleted",
            owned(json!({"id": "sub_1", "status": "canceled"}))
        ),
        SubscriptionState::Deleted
    );
}

#[test]
fn refunds_and_disputes_need_the_invoice_lookup() {
    let full = event(
        "charge.refunded",
        json!({"refunded": true, "payment_intent": "pi_1"}),
    );
    assert!(matches!(
        full.into_parsed().unwrap(),
        Parsed::Charge { restore: false, .. }
    ));
    let partial = event(
        "charge.refunded",
        json!({"refunded": false, "payment_intent": "pi_1"}),
    );
    assert_eq!(partial.into_parsed().unwrap(), Parsed::Ignore);
    let won = event(
        "charge.dispute.closed",
        json!({"status": "won", "payment_intent": "pi_1"}),
    );
    assert!(matches!(
        won.into_parsed().unwrap(),
        Parsed::Charge { restore: true, .. }
    ));
    let lost = event(
        "charge.dispute.closed",
        json!({"status": "lost", "payment_intent": "pi_1"}),
    );
    assert!(matches!(
        lost.into_parsed().unwrap(),
        Parsed::Charge { restore: false, .. }
    ));
}

// ------------------------------------------------------------ real fixtures

fn fixture_parsed(raw: &str) -> Parsed {
    serde_json::from_str::<Event>(raw)
        .unwrap()
        .into_parsed()
        .unwrap()
}

fn subscription_state(parsed: Parsed) -> SubscriptionState {
    match parsed {
        Parsed::Apply(events) => match &events[0] {
            GatewayEvent::Subscription { state, .. } => *state,
            other => panic!("subscription expected, got {other:?}"),
        },
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn real_checkout_fixtures_parse_to_paid_checkout_and_subscription() {
    let first = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/checkout_session_completed.json"
    ));
    let Parsed::Apply(events) = first else {
        panic!("expected events")
    };
    assert_eq!(events.len(), 2);
    assert!(
        matches!(&events[0], GatewayEvent::Checkout { id, state: CheckoutState::Paid, .. }
        if id == "stripe:cs_test_a0foLggiIXyIun3o4UhJeCWdUnVFcnhNfnNkSAxPeyCbdJpg8I2l2uEdGh")
    );
    assert!(matches!(&events[1], GatewayEvent::Subscription { id, .. }
        if id == "stripe:sub_1UoBGv4XVGVBGMloUVKbTtcn"));

    let second = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/checkout_session_completed_2.json"
    ));
    let Parsed::Apply(events) = second else {
        panic!("expected events")
    };
    assert_eq!(events.len(), 2);
}

#[test]
fn real_subscription_fixtures_parse_to_expected_states() {
    let created = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/customer_subscription_created.json"
    ));
    assert_eq!(subscription_state(created), SubscriptionState::Active);
    let created2 = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/customer_subscription_created_2.json"
    ));
    assert_eq!(subscription_state(created2), SubscriptionState::Active);
    // `incomplete` (payment never succeeded) grants nothing.
    let created3 = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/customer_subscription_created_3.json"
    ));
    assert_eq!(created3, Parsed::Ignore);
    let deleted = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/customer_subscription_deleted.json"
    ));
    assert_eq!(subscription_state(deleted), SubscriptionState::Deleted);
    let updated = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/customer_subscription_updated.json"
    ));
    assert_eq!(subscription_state(updated), SubscriptionState::Deleted);
}

#[test]
fn real_invoice_fixtures_parse_to_payments() {
    let first = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/invoice_paid.json"
    ));
    let Parsed::Apply(events) = first else {
        panic!("expected payment")
    };
    assert!(
        matches!(&events[0], GatewayEvent::Payment { id, subscription_id, confirmed_centavos: Some(2990), .. }
        if id == "stripe:in_1UoBGu4XVGVBGMlowXJr8BPW" && subscription_id == "stripe:sub_1UoBGv4XVGVBGMloUVKbTtcn")
    );

    let second = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/invoice_paid_2.json"
    ));
    let Parsed::Apply(events) = second else {
        panic!("expected payment")
    };
    assert!(matches!(
        &events[0],
        GatewayEvent::Payment {
            confirmed_centavos: Some(17_043),
            ..
        }
    ));

    let failed = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/invoice_payment_failed.json"
    ));
    assert_eq!(failed, Parsed::Ignore);
}

#[test]
fn real_invoice_payment_fixtures_parse_to_invoice_payment() {
    let first = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/invoice_payment_paid.json"
    ));
    assert_eq!(
        first,
        Parsed::InvoicePayment {
            payment_intent: "pi_3UoBGu4XVGVBGMlo03jD4C3j".to_owned(),
            invoice: "in_1UoBGu4XVGVBGMlowXJr8BPW".to_owned(),
        }
    );
    let second = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/invoice_payment_paid_2.json"
    ));
    assert_eq!(
        second,
        Parsed::InvoicePayment {
            payment_intent: "pi_3UoBI04XVGVBGMlo0Bp5RNcv".to_owned(),
            invoice: "in_1UoBI04XVGVBGMlolSiOM1ha".to_owned(),
        }
    );
}

#[test]
fn real_charge_fixtures_parse_to_charge_facts() {
    let refunded = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/charge_refunded.json"
    ));
    assert!(
        matches!(&refunded, Parsed::Charge { payment_intent, restore: false, .. }
        if payment_intent == "pi_3UoBGu4XVGVBGMlo03jD4C3j")
    );
    let dispute = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/charge_dispute_created.json"
    ));
    assert!(matches!(dispute, Parsed::Charge { restore: false, .. }));
    let closed = fixture_parsed(include_str!(
        "../../../../tests/fixtures/stripe/charge_dispute_closed.json"
    ));
    assert!(matches!(closed, Parsed::Charge { restore: true, .. }));
}

#[test]
fn foreign_copies_of_shared_account_events_are_ignored() {
    let foreign = json!({"app": "storyandprayer"});
    let mut checkout: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/stripe/checkout_session_completed.json"
    ))
    .unwrap();
    checkout["data"]["object"]["metadata"] = foreign.clone();
    assert_eq!(
        serde_json::from_value::<Event>(checkout)
            .unwrap()
            .into_parsed()
            .unwrap(),
        Parsed::Ignore
    );

    let mut subscription: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/stripe/customer_subscription_created.json"
    ))
    .unwrap();
    subscription["data"]["object"]["metadata"] = foreign.clone();
    assert_eq!(
        serde_json::from_value::<Event>(subscription)
            .unwrap()
            .into_parsed()
            .unwrap(),
        Parsed::Ignore
    );

    let mut invoice: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/stripe/invoice_paid.json"
    ))
    .unwrap();
    invoice["data"]["object"]["parent"]["subscription_details"]["metadata"] = foreign;
    assert_eq!(
        serde_json::from_value::<Event>(invoice.clone())
            .unwrap()
            .into_parsed()
            .unwrap(),
        Parsed::Ignore
    );

    // A metadata reference that is our UUID still marks the event as ours.
    let mut ours_by_reference = invoice;
    ours_by_reference["data"]["object"]["parent"]["subscription_details"]["metadata"] =
        json!({"reference": "0193a0c0-0000-7000-8000-00000000000a"});
    assert!(matches!(
        serde_json::from_value::<Event>(ours_by_reference)
            .unwrap()
            .into_parsed()
            .unwrap(),
        Parsed::Apply(_)
    ));
}
