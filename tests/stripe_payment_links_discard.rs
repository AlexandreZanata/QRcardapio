//! Stripe Payment Links mode: the owner may discard an unpaid link to pick another cycle,
//! and a payment that still arrives for the discarded link is honoured (or flagged as a
//! duplicate when another checkout is already paid).

#[path = "stripe_links/support.rs"]
mod links;
#[path = "commercial/support.rs"]
mod support;

use serde_json::json;
use sqlx::{Row, SqlitePool};
use tempfile::TempDir;

use links::*;
use qrcardapio::domain::billing::billing_now;
use support::*;

/// `(reference, price, checkout_status)` of every checkout, shortest cycle first.
async fn checkouts(pool: &SqlitePool, est: &str) -> Vec<(String, i64, String)> {
    sqlx::query(
        "SELECT reference, price_centavos, checkout_status FROM billing_checkouts
         WHERE environment = ? AND establishment_id = ? ORDER BY plan_months",
    )
    .bind(ENV)
    .bind(est)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| {
        (
            row.get("reference"),
            row.get("price_centavos"),
            row.get("checkout_status"),
        )
    })
    .collect()
}

async fn start(app: &axum::Router, login: &qrcardapio::application::auth::AuthSuccess, plan: &str) {
    let res = post_form(
        app,
        login,
        "/dashboard/billing/checkout",
        format!(
            "_csrf={}&plan={plan}&offer=menu&method=card",
            login.csrf_token
        ),
    )
    .await;
    assert_eq!(location(&res), "/dashboard/billing");
}

async fn discard(app: &axum::Router, login: &qrcardapio::application::auth::AuthSuccess) {
    let res = post_form(
        app,
        login,
        "/dashboard/billing/checkout/discard",
        format!("_csrf={}", login.csrf_token),
    )
    .await;
    assert_eq!(location(&res), "/dashboard/billing");
}

async fn page(app: &axum::Router, login: &qrcardapio::application::auth::AuthSuccess) -> String {
    String::from_utf8(body(get(app, login, "/dashboard/billing").await).await).unwrap()
}

#[tokio::test]
async fn discarded_link_lets_the_owner_switch_cycles_and_late_payment_wins() {
    let dir = TempDir::new().unwrap();
    let (app, pool) = links_app(&dir).await;
    let today = billing_now().date_naive();
    let (login, est) = owner(&pool, "stripe-links-switch").await;

    start(&app, &login, "monthly").await;
    let html = page(&app, &login).await;
    assert!(html.contains("/dashboard/billing/checkout/discard"));
    assert!(html.contains("data-i18n=\"billing.discard_checkout\""));
    assert!(
        !html.contains("billing.manage_stripe\""),
        "no portal before paying"
    );

    discard(&app, &login).await;
    let rows = checkouts(&pool, &est).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].2, "closed");
    let monthly = rows[0].0.clone();
    let html = page(&app, &login).await;
    assert!(html.contains("action=\"/dashboard/billing/checkout\""));

    start(&app, &login, "annual").await;
    let rows = checkouts(&pool, &est).await;
    assert_eq!((rows[1].1, rows[1].2.as_str()), (32_292, "open"));

    // The customer had the monthly link open in another tab and pays it now.
    let mut completed = fixture("checkout1");
    at(&mut completed, 1);
    completed["data"]["object"]["client_reference_id"] = json!(monthly);
    let mut sub = fixture("sub1");
    at(&mut sub, 2);
    let mut invoice = fixture("invoice1");
    at(&mut invoice, 3);
    invoice_period_now(&mut invoice);
    for event in [&completed, &sub, &invoice] {
        send_ok(&app, event).await;
    }
    let rows = checkouts(&pool, &est).await;
    assert_eq!(
        (rows[0].0.as_str(), rows[0].1, rows[0].2.as_str()),
        (monthly.as_str(), 2990, "paid")
    );
    assert_eq!(rows[1].2, "closed", "the unpaid replacement gives way");
    assert!(allowed(&pool, &est, today).await);
    assert_paid_through(&pool, &est, "stripe:sub_1UoBGv4XVGVBGMloUVKbTtcn", 1, today).await;

    // A paid checkout cannot be discarded.
    discard(&app, &login).await;
    assert_eq!(checkouts(&pool, &est).await[0].2, "paid");
}

#[tokio::test]
async fn late_payment_for_a_discarded_link_never_replaces_a_paid_checkout() {
    let dir = TempDir::new().unwrap();
    let (app, pool) = links_app(&dir).await;
    let today = billing_now().date_naive();
    let (login, est) = owner(&pool, "stripe-links-duplicate").await;

    start(&app, &login, "monthly").await;
    discard(&app, &login).await;
    start(&app, &login, "semiannual").await;
    let rows = checkouts(&pool, &est).await;
    let (monthly, semiannual) = (rows[0].0.clone(), rows[1].0.clone());
    assert_eq!(rows[1].1, 17_043);

    let mut completed = fixture("checkout2");
    at(&mut completed, 1);
    completed["data"]["object"]["client_reference_id"] = json!(semiannual);
    let mut sub = fixture("sub2");
    at(&mut sub, 2);
    let mut invoice = fixture("invoice2");
    at(&mut invoice, 3);
    invoice_period_now(&mut invoice);
    for event in [&completed, &sub, &invoice] {
        send_ok(&app, event).await;
    }
    assert!(allowed(&pool, &est, today).await);

    // A second purchase of the discarded monthly link: acknowledged, never linked.
    let mut late = fixture("checkout1");
    at(&mut late, 4);
    late["id"] = json!("evt_late_duplicate_purchase");
    late["data"]["object"]["id"] = json!("cs_test_late_duplicate_purchase");
    late["data"]["object"]["subscription"] = json!("sub_late_duplicate_purchase");
    late["data"]["object"]["client_reference_id"] = json!(monthly);
    send_ok(&app, &late).await;
    let rows = checkouts(&pool, &est).await;
    assert_eq!(rows[0].2, "closed");
    assert_eq!(rows[1].2, "paid");
    let linked: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM billing_checkouts WHERE environment = ? AND establishment_id = ?
         AND subscription_id = 'stripe:sub_late_duplicate_purchase'",
    )
    .bind(ENV)
    .bind(&est)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked, 0);
    assert_paid_through(&pool, &est, "stripe:sub_1UoBI24XVGVBGMloUc3q0Ftn", 6, today).await;
}
