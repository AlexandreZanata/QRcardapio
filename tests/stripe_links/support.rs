//! Shared helpers for the Stripe Payment Links suites: app with embedded sandbox links,
//! real sandbox fixtures and signed webhook delivery.
#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Months, NaiveDate};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::entitlements::{Enforcement, resolve_capability};
use qrcardapio::application::payments::BillingGateways;
use qrcardapio::config::{AsaasEnvironment, StripeConfig};
use qrcardapio::domain::entitlements::Capability;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::billing;
use qrcardapio::infrastructure::stripe::{PaymentLinks, StripeClient, signature};

use crate::support::*;

pub const SECRET: &str = "whsec_test_signing_secret_0001";

pub async fn links_app(dir: &TempDir) -> (Router, SqlitePool) {
    let cfg = config(dir, false);
    let pool = init_pool(&cfg).await.unwrap();
    let stripe_config = StripeConfig::with_links(
        AsaasEnvironment::Sandbox,
        SECRET,
        PaymentLinks::embedded("sandbox").unwrap(),
        None,
    )
    .unwrap();
    assert!(!StripeClient::new(stripe_config.clone()).has_api_key());
    let gateways = BillingGateways::default().with_stripe(StripeClient::new(stripe_config));
    (
        build_router(AppState::new(cfg, pool.clone()).with_billing(gateways)),
        pool,
    )
}

pub async fn body(response: axum::response::Response) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

pub fn enforced() -> Enforcement {
    Enforcement::Enforced { environment: ENV }
}

pub fn fixture(name: &str) -> Value {
    let raw = match name {
        "checkout1" => include_str!("../fixtures/stripe/checkout_session_completed.json"),
        "checkout2" => include_str!("../fixtures/stripe/checkout_session_completed_2.json"),
        "sub1" => include_str!("../fixtures/stripe/customer_subscription_created.json"),
        "sub2" => include_str!("../fixtures/stripe/customer_subscription_created_2.json"),
        "invoice1" => include_str!("../fixtures/stripe/invoice_paid.json"),
        "invoice2" => include_str!("../fixtures/stripe/invoice_paid_2.json"),
        "refunded" => include_str!("../fixtures/stripe/charge_refunded.json"),
        "invoice_payment1" => include_str!("../fixtures/stripe/invoice_payment_paid.json"),
        "invoice_payment2" => include_str!("../fixtures/stripe/invoice_payment_paid_2.json"),
        "dispute_created" => include_str!("../fixtures/stripe/charge_dispute_created.json"),
        "dispute_closed" => include_str!("../fixtures/stripe/charge_dispute_closed.json"),
        "updated" => include_str!("../fixtures/stripe/customer_subscription_updated.json"),
        other => panic!("unknown fixture {other}"),
    };
    serde_json::from_str(raw).unwrap()
}

pub fn at(event: &mut Value, offset: i64) {
    event["created"] = json!(chrono::Utc::now().timestamp() + offset);
    event["livemode"] = json!(false);
}

pub fn invoice_period_now(event: &mut Value) {
    let start = chrono::Utc::now().timestamp();
    event["data"]["object"]["lines"]["data"][0]["period"]["start"] = json!(start);
    event["data"]["object"]["lines"]["data"][0]["period"]["end"] = json!(start + 2_678_400);
}

pub async fn signed(app: &Router, event: &Value, secret: &str) -> StatusCode {
    let raw = event.to_string();
    let header_value = signature::sign(
        raw.as_bytes(),
        secret.as_bytes(),
        chrono::Utc::now().timestamp(),
    );
    app.clone()
        .oneshot(
            Request::post("/webhooks/stripe")
                .header(header::CONTENT_TYPE, "application/json")
                .header("stripe-signature", header_value)
                .body(Body::from(raw))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

pub async fn send_ok(app: &Router, event: &Value) {
    assert_eq!(signed(app, event, SECRET).await, StatusCode::OK);
}

pub async fn allowed(pool: &SqlitePool, est: &str, today: NaiveDate) -> bool {
    resolve_capability(pool, enforced(), est, Capability::MenuPublish, today)
        .await
        .unwrap()
        .is_allowed()
}

pub async fn coverage_through(pool: &SqlitePool, est: &str, today: NaiveDate) -> Option<NaiveDate> {
    billing::paid_coverage(pool, ENV, est, today)
        .await
        .unwrap()
        .map(|row| row.paid_through)
}

pub async fn assert_paid_through(
    pool: &SqlitePool,
    est: &str,
    subscription: &str,
    months: u32,
    today: NaiveDate,
) {
    let due: NaiveDate = sqlx::query_scalar(
        "SELECT due_date FROM billing_payments WHERE environment = ? AND subscription_id = ? ORDER BY due_date DESC LIMIT 1",
    )
    .bind(ENV)
    .bind(subscription)
    .fetch_one(pool)
    .await
    .unwrap();
    let expected = due.checked_add_months(Months::new(months)).unwrap();
    assert_eq!(coverage_through(pool, est, today).await, Some(expected));
}

pub async fn checkout_row(
    pool: &SqlitePool,
    est: &str,
) -> (String, Option<String>, i64, Option<String>, String) {
    let row = sqlx::query(
        "SELECT reference, checkout_url, price_centavos, checkout_id, checkout_status
         FROM billing_checkouts WHERE environment = ? AND establishment_id = ?",
    )
    .bind(ENV)
    .bind(est)
    .fetch_one(pool)
    .await
    .unwrap();
    use sqlx::Row;
    (
        row.get("reference"),
        row.get("checkout_url"),
        row.get("price_centavos"),
        row.get("checkout_id"),
        row.get("checkout_status"),
    )
}
