//! Stripe Payment Links mode (no API key): embedded links reserve the checkout,
//! signed webhook fixtures grant and revoke coverage entirely without the API.

#[path = "stripe_links/support.rs"]
mod links;
#[path = "commercial/support.rs"]
mod support;

use axum::http::StatusCode;
use serde_json::json;
use tempfile::TempDir;

use links::*;
use qrcardapio::application::entitlements::authorize;
use qrcardapio::domain::billing::billing_now;
use qrcardapio::domain::entitlements::{MemberRole, Operation};
use qrcardapio::infrastructure::stripe::PaymentLinks;
use support::*;

#[tokio::test]
async fn payment_links_checkout_webhooks_and_portal_lifecycle() {
    let dir = TempDir::new().unwrap();
    let (app, pool) = links_app(&dir).await;
    let links = PaymentLinks::embedded("sandbox").unwrap();
    let today = billing_now().date_naive();
    let (owner_login, est1) = owner(&pool, "stripe-links-cafe").await;

    // 1. Card checkout reserves the contract and exposes only the embedded link.
    let res = post_form(
        &app,
        &owner_login,
        "/dashboard/billing/checkout",
        format!(
            "_csrf={}&plan=monthly&offer=menu&method=card",
            owner_login.csrf_token
        ),
    )
    .await;
    assert_eq!(location(&res), "/dashboard/billing");
    let (reference1, url1, price1, checkout_id1, status1) = checkout_row(&pool, &est1).await;
    assert_eq!(price1, 2990);
    assert_eq!(status1, "open");
    assert_eq!(checkout_id1, None);
    assert_eq!(
        url1.as_deref(),
        Some(
            links
                .checkout_url(
                    qrcardapio::domain::billing::BillingPlan::Monthly,
                    reference1.parse().unwrap()
                )
                .as_str()
        )
    );
    let page =
        String::from_utf8(body(get(&app, &owner_login, "/dashboard/billing").await).await).unwrap();
    assert!(page.contains(url1.as_deref().unwrap()));

    // 2. Signed fixture events (with our reference) grant coverage.
    let mut completed1 = fixture("checkout1");
    at(&mut completed1, 1);
    completed1["data"]["object"]["client_reference_id"] = json!(reference1);
    let mut sub1 = fixture("sub1");
    at(&mut sub1, 2);
    let mut invoice1 = fixture("invoice1");
    at(&mut invoice1, 3);
    invoice_period_now(&mut invoice1);
    for event in [&completed1, &sub1, &invoice1] {
        send_ok(&app, event).await;
    }
    assert_paid_through(
        &pool,
        &est1,
        "stripe:sub_1UoBGv4XVGVBGMloUVKbTtcn",
        1,
        today,
    )
    .await;
    let auth = authorize(
        &pool,
        enforced(),
        &est1,
        MemberRole::Owner,
        Operation::PublishMenu,
        today,
    )
    .await
    .unwrap();
    assert!(auth.is_ok(), "{auth:?}");

    // 3. Redelivery is a no-op.
    for event in [&completed1, &sub1, &invoice1] {
        send_ok(&app, event).await;
    }
    let activated: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_events WHERE event_type = 'SubscriptionActivated' AND establishment_id = ?",
    )
    .bind(&est1)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(activated, 1);

    // 8. Without an API key the page shows the portal, not cancel/reconcile;
    // a direct cancel POST is refused with the manage-with-provider error.
    let page =
        String::from_utf8(body(get(&app, &owner_login, "/dashboard/billing").await).await).unwrap();
    assert!(page.contains(links.portal_url()));
    assert!(page.contains("data-i18n=\"billing.manage_stripe\""));
    assert!(!page.contains("/dashboard/billing/cancel"));
    assert!(!page.contains("/dashboard/billing/reconcile"));
    let returned = String::from_utf8(
        body(
            get(
                &app,
                &owner_login,
                "/dashboard/billing?stripe=success&session_id=cs_test_a0foLggReturn",
            )
            .await,
        )
        .await,
    )
    .unwrap();
    assert!(returned.contains("Pagamento recebido pelo Stripe."));
    let res = post_form(
        &app,
        &owner_login,
        "/dashboard/billing/cancel",
        format!(
            "_csrf={}&subscription=stripe:sub_1UoBGv4XVGVBGMloUVKbTtcn&confirm=yes",
            owner_login.csrf_token
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(allowed(&pool, &est1, today).await);

    // 4. A refund before invoice_payment.paid waits on the payment intent.
    let mut refunded = fixture("refunded");
    at(&mut refunded, 10);
    send_ok(&app, &refunded).await;
    assert!(
        allowed(&pool, &est1, today).await,
        "refund waits for the mapping"
    );
    let mut invoice_payment1 = fixture("invoice_payment1");
    at(&mut invoice_payment1, 11);
    send_ok(&app, &invoice_payment1).await;
    assert!(
        !allowed(&pool, &est1, today).await,
        "refund revokes once mapped"
    );
    assert_eq!(coverage_through(&pool, &est1, today).await, None);

    // 5. Second establishment, semiannual: dispute waits, maps, then won restores.
    let (owner2, est2) = owner(&pool, "stripe-links-bistro").await;
    let res = post_form(
        &app,
        &owner2,
        "/dashboard/billing/checkout",
        format!(
            "_csrf={}&plan=semiannual&offer=menu&method=card",
            owner2.csrf_token
        ),
    )
    .await;
    assert_eq!(location(&res), "/dashboard/billing");
    let (reference2, url2, price2, _, _) = checkout_row(&pool, &est2).await;
    assert_eq!(price2, 17_043);
    assert!(url2.as_deref().unwrap().contains(&reference2));

    let mut completed2 = fixture("checkout2");
    at(&mut completed2, 20);
    completed2["data"]["object"]["client_reference_id"] = json!(reference2);
    let mut sub2 = fixture("sub2");
    at(&mut sub2, 21);
    let mut invoice2 = fixture("invoice2");
    at(&mut invoice2, 22);
    invoice_period_now(&mut invoice2);
    for event in [&completed2, &sub2, &invoice2] {
        send_ok(&app, event).await;
    }
    assert_paid_through(
        &pool,
        &est2,
        "stripe:sub_1UoBI24XVGVBGMloUc3q0Ftn",
        6,
        today,
    )
    .await;

    let mut dispute_created = fixture("dispute_created");
    at(&mut dispute_created, 23);
    send_ok(&app, &dispute_created).await;
    assert!(
        allowed(&pool, &est2, today).await,
        "dispute waits for the mapping"
    );
    let mut invoice_payment2 = fixture("invoice_payment2");
    at(&mut invoice_payment2, 24);
    send_ok(&app, &invoice_payment2).await;
    assert!(
        !allowed(&pool, &est2, today).await,
        "dispute revokes once mapped"
    );
    let mut dispute_closed = fixture("dispute_closed");
    at(&mut dispute_closed, 25);
    send_ok(&app, &dispute_closed).await;
    assert!(
        allowed(&pool, &est2, today).await,
        "won dispute restores coverage"
    );

    // 7. Foreign (shared-account) events change nothing; livemode and bad
    // signatures are rejected.
    let mut foreign_invoice = fixture("invoice1");
    at(&mut foreign_invoice, 30);
    foreign_invoice["id"] = json!("evt_foreign_invoice");
    foreign_invoice["data"]["object"]["id"] = json!("in_foreign123");
    foreign_invoice["data"]["object"]["parent"]["subscription_details"]["metadata"] =
        json!({"app": "storyandprayer"});
    invoice_period_now(&mut foreign_invoice);
    send_ok(&app, &foreign_invoice).await;
    assert!(!allowed(&pool, &est1, today).await);

    let mut foreign_checkout = fixture("checkout1");
    at(&mut foreign_checkout, 31);
    foreign_checkout["id"] = json!("evt_foreign_checkout");
    foreign_checkout["data"]["object"]["id"] = json!("cs_foreign123");
    foreign_checkout["data"]["object"]["subscription"] = json!("sub_foreign123");
    foreign_checkout["data"]["object"]["metadata"] = json!({"app": "storyandprayer"});
    send_ok(&app, &foreign_checkout).await;
    let mut foreign_sub = fixture("sub1");
    at(&mut foreign_sub, 32);
    foreign_sub["id"] = json!("evt_foreign_sub");
    foreign_sub["data"]["object"]["id"] = json!("sub_foreign123");
    foreign_sub["data"]["object"]["metadata"] = json!({"app": "storyandprayer"});
    send_ok(&app, &foreign_sub).await;
    let foreign_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM billing_checkouts WHERE subscription_id = 'stripe:sub_foreign123'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(foreign_rows, 0);

    let mut live = fixture("invoice2");
    at(&mut live, 33);
    live["id"] = json!("evt_live_links");
    live["livemode"] = json!(true);
    assert_eq!(
        signed(&app, &live, SECRET).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        signed(&app, &completed2, "whsec_wrong_secret_value").await,
        StatusCode::BAD_REQUEST
    );

    // 6. Cancelling renewal at period end keeps the paid period.
    let mut updated = fixture("updated");
    at(&mut updated, 40);
    updated["data"]["object"]["id"] = json!("sub_1UoBI24XVGVBGMloUc3q0Ftn");
    send_ok(&app, &updated).await;
    let subscription_status: String = sqlx::query_scalar(
        "SELECT subscription_status FROM billing_checkouts WHERE environment = ? AND establishment_id = ?",
    )
    .bind(ENV)
    .bind(&est2)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(subscription_status, "deleted");
    assert!(allowed(&pool, &est2, today).await, "paid period is kept");
    assert!(coverage_through(&pool, &est2, today).await.is_some());
}

#[tokio::test]
async fn payment_links_wrong_invoice_amount_never_grants_coverage() {
    let dir = TempDir::new().unwrap();
    let (app, pool) = links_app(&dir).await;
    let today = billing_now().date_naive();
    let (login, est) = owner(&pool, "stripe-links-wrong-amount").await;
    post_form(
        &app,
        &login,
        "/dashboard/billing/checkout",
        format!(
            "_csrf={}&plan=monthly&offer=menu&method=card",
            login.csrf_token
        ),
    )
    .await;
    let (reference, _, _, _, _) = checkout_row(&pool, &est).await;

    let mut completed = fixture("checkout1");
    at(&mut completed, 1);
    completed["data"]["object"]["client_reference_id"] = json!(reference);
    let mut sub = fixture("sub1");
    at(&mut sub, 2);
    let mut invoice = fixture("invoice1");
    at(&mut invoice, 3);
    invoice["data"]["object"]["amount_paid"] = json!(2989);
    invoice_period_now(&mut invoice);
    for event in [&completed, &sub, &invoice] {
        send_ok(&app, event).await;
    }
    assert!(!allowed(&pool, &est, today).await);
    assert_eq!(coverage_through(&pool, &est, today).await, None);
    let stored: Option<i64> = sqlx::query_scalar(
        "SELECT confirmed_centavos FROM billing_payments WHERE environment = ? AND payment_id = 'stripe:in_1UoBGu4XVGVBGMlowXJr8BPW'",
    )
    .bind(ENV)
    .fetch_optional(&pool)
    .await
    .unwrap()
    .flatten();
    assert_eq!(stored, Some(2989));
}
