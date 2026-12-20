//! Modular subscription billing: multi-module checkout, next-renewal add/remove,
//! immediate prorated upgrade, cancellation, reversals, and RBAC/CSRF/tenant isolation.

#[path = "commercial/support.rs"]
mod support;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::routing::{get as route_get, post as route_post};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::entitlements::{Enforcement, resolve_capability_with_catalog};
use qrcardapio::application::payments::BillingGateways;
use qrcardapio::config::{PaymentsConfig, StripeConfig};
use qrcardapio::domain::billing::billing_now;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::{Capability, EntitlementStatus};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::commercial_changes;
use qrcardapio::infrastructure::stripe::{StripeClient, signature};
use support::*;

const STRIPE_SECRET: &str = "whsec_modular_test_signing_secret_0001";

#[derive(Default, Clone)]
struct RecordedStripe {
    calls: Arc<Mutex<Vec<(String, String)>>>,
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

async fn stripe_mock(recorded: RecordedStripe) -> String {
    let router = Router::new()
        .route(
            "/v1/checkout/sessions",
            route_post(|State(rec): State<RecordedStripe>, body: String| async move {
                rec.calls.lock().unwrap().push(("POST /v1/checkout/sessions".into(), body));
                axum::Json(json!({
                    "id": "cs_mod_1",
                    "url": "https://checkout.stripe.com/c/pay/cs_mod_1"
                }))
            }),
        )
        .route(
            "/v1/subscriptions/{id}",
            route_get(|Path(id): Path<String>| async move {
                axum::Json(json!({
                    "id": id,
                    "customer": "cus_mod_1",
                    "items": {
                        "data": [{
                            "id": "si_mod_1",
                            "price": { "product": "prod_mod_1" }
                        }]
                    }
                }))
            })
            .post(|State(rec): State<RecordedStripe>, Path(id): Path<String>, body: String| async move {
                rec.calls.lock().unwrap().push((format!("POST /v1/subscriptions/{id}"), body));
                axum::Json(json!({ "id": id }))
            }),
        )
        .route(
            "/v1/invoiceitems",
            route_post(|State(rec): State<RecordedStripe>, body: String| async move {
                rec.calls.lock().unwrap().push(("POST /v1/invoiceitems".into(), body));
                axum::Json(json!({ "id": "ii_mod_1" }))
            }),
        )
        .route(
            "/v1/invoices",
            route_post(|State(rec): State<RecordedStripe>, body: String| async move {
                rec.calls.lock().unwrap().push(("POST /v1/invoices".into(), body));
                axum::Json(json!({ "id": "in_proration_1" }))
            }),
        )
        .with_state(recorded);
    serve(router).await
}

async fn send_stripe_event(app: &Router, event: Value) -> StatusCode {
    let raw = event.to_string();
    let header = signature::sign(
        raw.as_bytes(),
        STRIPE_SECRET.as_bytes(),
        chrono::Utc::now().timestamp(),
    );
    app.clone()
        .oneshot(
            Request::post("/webhooks/stripe")
                .header("content-type", "application/json")
                .header("stripe-signature", header)
                .body(Body::from(raw))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

fn modular_catalog() -> CommercialCatalog {
    let mut cat = catalog().clone();
    for module in &mut cat.modules {
        if module.code == "tables" || module.code == "delivery" {
            module.lifecycle = Lifecycle::Available;
        }
    }
    cat
}

fn enforced() -> Enforcement {
    Enforcement::Enforced { environment: ENV }
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn setup(recorded: RecordedStripe) -> (TempDir, sqlx::SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let mut cfg = config(&dir, false);
    let stripe_origin = stripe_mock(recorded).await;
    let stripe_cfg = StripeConfig::new("sk_test_modular_123456", STRIPE_SECRET).unwrap();
    cfg.payments = PaymentsConfig {
        stripe: Some(stripe_cfg.clone()),
        inter: None,
        card_provider: None,
    };
    let pool = init_pool(&cfg).await.unwrap();
    let cat = modular_catalog();
    let client = StripeClient::for_loopback_tests(stripe_cfg, &stripe_origin);
    let gateways = BillingGateways::default().with_stripe(client);
    let app = build_router(
        AppState::new(cfg, pool.clone())
            .with_billing(gateways)
            .with_commercial_catalog(cat.clone()),
    );
    (dir, pool, app, cat)
}

#[tokio::test]
async fn modular_checkout_and_next_renewal_add_remove_flow() {
    let recorded = RecordedStripe::default();
    let (_dir, pool, app, cat) = setup(recorded.clone()).await;
    let (owner_auth, est_id) = owner(&pool, "modular-casa").await;
    let mgr_auth = manager(&pool, &est_id, "mgr@modular.test").await;

    // 1. Server quote endpoint prices menu (2990) + tables (3990) = 6980 in monthly cycle.
    let quote_resp = get(
        &app,
        &owner_auth,
        "/dashboard/billing/quote?offers=menu,tables&plan=monthly",
    )
    .await;
    assert_eq!(quote_resp.status(), StatusCode::OK);
    let quote_json: Value = serde_json::from_str(&body_text(quote_resp).await).unwrap();
    assert_eq!(quote_json["total_centavos"], 6980);

    // 2. Manager cannot change or start billing.
    let mgr_checkout = post_form(
        &app,
        &mgr_auth,
        "/dashboard/billing/checkout",
        format!("_csrf={}&offer=menu&plan=monthly", mgr_auth.csrf_token),
    )
    .await;
    assert_eq!(mgr_checkout.status(), StatusCode::FORBIDDEN);

    // 3. Owner subscribes initially to QR Menu (2990).
    let checkout_resp = post_form(
        &app,
        &owner_auth,
        "/dashboard/billing/checkout",
        format!(
            "_csrf={}&offer=menu&plan=monthly&method=card",
            owner_auth.csrf_token
        ),
    )
    .await;
    assert_eq!(checkout_resp.status(), StatusCode::SEE_OTHER);
    let reference: String =
        sqlx::query_scalar("SELECT reference FROM billing_checkouts WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Confirm checkout + initial invoice paid (2990) via Stripe webhook.
    let today = billing_now().date_naive();
    let period_start_ts = today.and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp();
    let now_ts = chrono::Utc::now().timestamp();
    assert_eq!(
        send_stripe_event(
            &app,
            json!({
                "id": "evt_cs_1",
                "type": "checkout.session.completed",
                "created": now_ts,
                "livemode": false,
                "data": {"object": {
                    "id": "cs_mod_1",
                    "mode": "subscription",
                    "client_reference_id": reference,
                    "subscription": "sub_mod_1",
                    "metadata": {"app": "qrcardapio", "reference": reference}
                }}
            }),
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        send_stripe_event(
            &app,
            json!({
                "id": "evt_in_1",
                "type": "invoice.paid",
                "created": now_ts,
                "livemode": false,
                "data": {"object": {
                    "id": "in_initial_1",
                    "status": "paid",
                    "currency": "brl",
                    "amount_paid": 2990,
                    "amount_remaining": 0,
                    "parent": {
                        "type": "subscription_details",
                        "subscription_details": {
                            "subscription": "sub_mod_1",
                            "metadata": {"app": "qrcardapio"}
                        }
                    },
                    "lines": {"data": [{"parent": {"type": "subscription_item_details"}, "period": {"start": period_start_ts}}]}
                }}
            }),
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        resolve_capability_with_catalog(
            &pool,
            &cat,
            enforced(),
            &est_id,
            Capability::MenuPublish,
            today
        )
        .await
        .unwrap()
        .status,
        EntitlementStatus::Active
    );
    assert_eq!(
        resolve_capability_with_catalog(
            &pool,
            &cat,
            enforced(),
            &est_id,
            Capability::TablesSessionManage,
            today
        )
        .await
        .unwrap()
        .status,
        EntitlementStatus::NotContracted
    );

    // 4. Owner schedules adding QR Tables for next renewal (2990 -> 6980, proration_behavior=none).
    let add_resp = post_form(
        &app,
        &owner_auth,
        "/dashboard/billing/subscription/change",
        format!(
            "_csrf={}&offer=menu&offer=tables&plan=monthly&mode=next_renewal",
            owner_auth.csrf_token
        ),
    )
    .await;
    assert_eq!(add_resp.status(), StatusCode::SEE_OTHER);
    let pending = commercial_changes::pending_change(&pool, ENV, &est_id)
        .await
        .unwrap()
        .expect("scheduled change recorded");
    assert_eq!(pending.change_kind, "add_modules");
    assert_eq!(pending.old_total_centavos, 2990);
    assert_eq!(pending.new_total_centavos, 6980);
    assert_eq!(pending.status, "scheduled");

    // Stripe subscription update used proration_behavior=none and exact unit_amount=6980.
    let sub_call = recorded
        .calls
        .lock()
        .unwrap()
        .iter()
        .find(|(path, _)| path == "POST /v1/subscriptions/sub_mod_1")
        .cloned()
        .expect("stripe subscription updated");
    assert!(sub_call.1.contains("unit_amount%5D=6980"));
    assert!(sub_call.1.contains("proration_behavior=none"));

    // Renewal invoice NOT paid yet -> Tables still denied.
    assert_eq!(
        resolve_capability_with_catalog(
            &pool,
            &cat,
            enforced(),
            &est_id,
            Capability::TablesSessionManage,
            today
        )
        .await
        .unwrap()
        .status,
        EntitlementStatus::NotContracted
    );

    // Renewal invoice settles at exact 6980 -> BOTH menu and tables become active!
    assert_eq!(
        send_stripe_event(
            &app,
            json!({
                "id": "evt_in_renewal_2",
                "type": "invoice.paid",
                "created": now_ts + 10,
                "livemode": false,
                "data": {"object": {
                    "id": "in_renewal_2",
                    "status": "paid",
                    "currency": "brl",
                    "amount_paid": 6980,
                    "amount_remaining": 0,
                    "parent": {
                        "type": "subscription_details",
                        "subscription_details": {
                            "subscription": "sub_mod_1",
                            "metadata": {"app": "qrcardapio"}
                        }
                    },
                    "lines": {"data": [{"parent": {"type": "subscription_item_details"}, "period": {"start": period_start_ts}}]}
                }}
            }),
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        resolve_capability_with_catalog(
            &pool,
            &cat,
            enforced(),
            &est_id,
            Capability::TablesSessionManage,
            today
        )
        .await
        .unwrap()
        .status,
        EntitlementStatus::Active
    );

    // 5. Outbox emitted SubscriptionChanged.
    let event_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_events WHERE establishment_id = ? AND event_type = 'SubscriptionChanged'",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(event_count, 1);

    // 6. Owner schedules removing QR Tables (downgrade -> 2990 at next renewal) and cancels it.
    let rm_resp = post_form(
        &app,
        &owner_auth,
        "/dashboard/billing/subscription/change",
        format!(
            "_csrf={}&offer=menu&plan=monthly&mode=next_renewal",
            owner_auth.csrf_token
        ),
    )
    .await;
    assert_eq!(rm_resp.status(), StatusCode::SEE_OTHER);
    let rm_change = commercial_changes::pending_change(&pool, ENV, &est_id)
        .await
        .unwrap()
        .expect("downgrade scheduled");
    assert_eq!(rm_change.change_kind, "remove_modules");
    assert_eq!(rm_change.new_total_centavos, 2990);

    // Paid access for Tables stays active through the paid period.
    assert_eq!(
        resolve_capability_with_catalog(
            &pool,
            &cat,
            enforced(),
            &est_id,
            Capability::TablesSessionManage,
            today
        )
        .await
        .unwrap()
        .status,
        EntitlementStatus::Active
    );

    let cancel_resp = post_form(
        &app,
        &owner_auth,
        &format!(
            "/dashboard/billing/subscription/change/{}/cancel",
            rm_change.id
        ),
        format!("_csrf={}", owner_auth.csrf_token),
    )
    .await;
    assert_eq!(cancel_resp.status(), StatusCode::SEE_OTHER);
    assert!(
        commercial_changes::pending_change(&pool, ENV, &est_id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn immediate_upgrade_prorates_and_unlocks_only_after_exact_payment() {
    let recorded = RecordedStripe::default();
    let (_dir, pool, app, cat) = setup(recorded.clone()).await;
    let (owner_auth, est_id) = owner(&pool, "modular-imediato").await;

    // Seed an active QR Menu checkout + payment starting 15 days ago.
    let today = billing_now().date_naive();
    let period_start = today - chrono::Duration::days(15);
    let period_start_ts = period_start
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp();
    let now_ts = chrono::Utc::now().timestamp();
    let checkout_resp = post_form(
        &app,
        &owner_auth,
        "/dashboard/billing/checkout",
        format!(
            "_csrf={}&offer=menu&plan=monthly&method=card",
            owner_auth.csrf_token
        ),
    )
    .await;
    assert_eq!(checkout_resp.status(), StatusCode::SEE_OTHER);
    let reference: String =
        sqlx::query_scalar("SELECT reference FROM billing_checkouts WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        send_stripe_event(
            &app,
            json!({
                "id": "evt_imm_cs",
                "type": "checkout.session.completed",
                "created": now_ts,
                "livemode": false,
                "data": {"object": {
                    "id": "cs_mod_1",
                    "mode": "subscription",
                    "client_reference_id": reference,
                    "subscription": "sub_imm_1",
                    "metadata": {"app": "qrcardapio", "reference": reference}
                }}
            }),
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        send_stripe_event(
            &app,
            json!({
                "id": "evt_imm_in",
                "type": "invoice.paid",
                "created": now_ts,
                "livemode": false,
                "data": {"object": {
                    "id": "in_imm_1",
                    "status": "paid",
                    "currency": "brl",
                    "amount_paid": 2990,
                    "amount_remaining": 0,
                    "parent": {
                        "type": "subscription_details",
                        "subscription_details": {
                            "subscription": "sub_imm_1",
                            "metadata": {"app": "qrcardapio"}
                        }
                    },
                    "lines": {"data": [{"parent": {"type": "subscription_item_details"}, "period": {"start": period_start_ts}}]}
                }}
            }),
        )
        .await,
        StatusCode::OK
    );

    let add_resp = post_form(
        &app,
        &owner_auth,
        "/dashboard/billing/subscription/change",
        format!(
            "_csrf={}&offer=menu&offer=tables&plan=monthly&mode=immediate",
            owner_auth.csrf_token
        ),
    )
    .await;
    assert_eq!(add_resp.status(), StatusCode::SEE_OTHER);
    let pending = commercial_changes::pending_change(&pool, ENV, &est_id)
        .await
        .unwrap()
        .expect("pending proration change");
    assert_eq!(pending.status, "pending_payment");
    assert_eq!(
        pending.provider_ref.as_deref(),
        Some("stripe:in_proration_1")
    );
    assert!(pending.prorated_delta_centavos > 0);
    assert!(pending.prorated_delta_centavos < 3990);

    // Before payment settles, Tables stays locked.
    assert_eq!(
        resolve_capability_with_catalog(
            &pool,
            &cat,
            enforced(),
            &est_id,
            Capability::TablesSessionManage,
            today
        )
        .await
        .unwrap()
        .status,
        EntitlementStatus::NotContracted
    );

    // Pay exact prorated delta invoice -> Tables unlocks immediately!
    assert_eq!(
        send_stripe_event(
            &app,
            json!({
                "id": "evt_imm_proration_paid",
                "type": "invoice.paid",
                "created": now_ts + 5,
                "livemode": false,
                "data": {"object": {
                    "id": "in_proration_1",
                    "status": "paid",
                    "currency": "brl",
                    "amount_paid": pending.prorated_delta_centavos,
                    "amount_remaining": 0,
                    "parent": {
                        "type": "subscription_details",
                        "subscription_details": {
                            "subscription": "sub_imm_1",
                            "metadata": {"app": "qrcardapio"}
                        }
                    },
                    "lines": {"data": [{"parent": {"type": "subscription_item_details"}, "period": {"start": period_start_ts}}]}
                }}
            }),
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        resolve_capability_with_catalog(
            &pool,
            &cat,
            enforced(),
            &est_id,
            Capability::TablesSessionManage,
            today
        )
        .await
        .unwrap()
        .status,
        EntitlementStatus::Active
    );

    // Check invoiceitem created with exact backend delta.
    let ii_call = recorded
        .calls
        .lock()
        .unwrap()
        .iter()
        .find(|(path, _)| path == "POST /v1/invoiceitems")
        .cloned()
        .expect("proration invoiceitem sent");
    assert!(
        ii_call
            .1
            .contains(&format!("amount={}", pending.prorated_delta_centavos))
    );
}
