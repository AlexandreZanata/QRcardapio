//! QR Loyalty (Phase 8) integration tests: consent enrollment, idempotent manual entries,
//! append-only ledger/allocation triggers, FEFO reward redemptions + void reversal,
//! cross-tenant isolation, RBAC (`cashier` vs `owner`), suspension, `development` gate,
//! automatic order credit (either event order), proportional refund reversal, cancellation
//! ineligibility, deterministic expiration sweep, and LGPD forfeiture.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::entitlements::{Enforcement, authorize_with_catalog};
use qrcardapio::application::loyalty::consumers::{
    evaluate_order_credit_with_catalog, handle_order_cancelled, handle_payment_refunded,
};
use qrcardapio::application::loyalty::ledger::{
    self, ManualEntryInput, ManualEntryKind, expire_due_lots,
};
use qrcardapio::application::loyalty::programs::{self, CreateRewardInput, SaveProgramInput};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::{MemberRole, Operation, OperationalStatus};
use qrcardapio::error::AppError;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::customer_privacy;
use qrcardapio::infrastructure::database::queries::domain_events::StoredEvent;
use qrcardapio::infrastructure::database::queries::{
    domain_events, loyalty_ledger, loyalty_wallets,
};
use support::*;

fn loyalty_catalog(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if m.code == "loyalty" {
            m.lifecycle = lifecycle;
        }
    }
    cat
}

async fn setup(lifecycle: Lifecycle) -> (TempDir, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let cat = loyalty_catalog(lifecycle);
    let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat.clone()));
    (dir, pool, app, cat)
}

async fn grant_loyalty(pool: &SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'loyalty', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'loyalty test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_customer(pool: &SqlitePool, est_id: &str, name: &str, phone: &str) -> String {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, ?, ?, datetime('now'), datetime('now'))",
    )
    .bind(&id)
    .bind(est_id)
    .bind(name)
    .bind(phone)
    .execute(pool)
    .await
    .unwrap();
    id
}

struct TestOrder<'a> {
    est_id: &'a str,
    customer_id: &'a str,
    num: i64,
    subtotal: i64,
    delivery_fee: i64,
    state: &'a str,
    payment_state: &'a str,
    refunded: i64,
}

async fn insert_completed_order(pool: &SqlitePool, ord: TestOrder<'_>) -> String {
    let TestOrder {
        est_id,
        customer_id,
        num,
        subtotal,
        delivery_fee,
        state,
        payment_state,
        refunded,
    } = ord;
    let order_id = Uuid::now_v7().to_string();
    let pub_id = Uuid::new_v4().simple().to_string();
    let pay_id = Uuid::now_v7().to_string();
    let pay_pub_id = Uuid::new_v4().simple().to_string();
    let total = subtotal + delivery_fee;
    let now = Utc::now().to_rfc3339();
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let completed_at = (state == "completed").then_some(now.as_str());
    let accepted_at = (state == "completed").then_some(now.as_str());
    let cancelled_at = (state == "cancelled").then_some(now.as_str());
    let reason = (state == "cancelled").then_some("consumer_request");
    sqlx::query(
        "INSERT OR IGNORE INTO catalog_snapshots (
            establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current
         ) VALUES (?, 'delivery', 1, ?, '{}', ?, 1)",
    )
    .bind(est_id)
    .bind("0".repeat(64))
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO orders (
            id, establishment_id, public_id, order_number, business_date,
            channel, fulfillment, state, version, catalog_channel, catalog_version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            placed_at, acceptance_deadline_at, updated_at, accepted_at, completed_at, cancelled_at, reason_code
         ) VALUES (?, ?, ?, ?, ?, 'delivery', 'delivery', ?, 1, 'delivery', 1, ?, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&order_id)
    .bind(est_id)
    .bind(&pub_id)
    .bind(num)
    .bind(&today)
    .bind(state)
    .bind(subtotal)
    .bind(delivery_fee)
    .bind(total)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(accepted_at)
    .bind(completed_at)
    .bind(cancelled_at)
    .bind(reason)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_customers (establishment_id, order_id, customer_id) VALUES (?, ?, ?)",
    )
    .bind(est_id)
    .bind(&order_id)
    .bind(customer_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_payments (
            id, public_id, establishment_id, order_id, requested_method, method,
            state, version, amount_centavos, refunded_centavos, created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'pix_on_delivery', 'pix_on_delivery', ?, 1, ?, ?, ?, ?)",
    )
    .bind(&pay_id)
    .bind(&pay_pub_id)
    .bind(est_id)
    .bind(&order_id)
    .bind(payment_state)
    .bind(total)
    .bind(refunded)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    order_id
}

fn fake_event(est_id: &str, event_type: &str, order_id: &str, suffix: &str) -> StoredEvent {
    StoredEvent {
        seq: 1,
        event_id: format!("evt-{suffix}"),
        event_type: event_type.into(),
        event_version: 1,
        establishment_id: est_id.into(),
        aggregate_type: "order".into(),
        aggregate_id: order_id.into(),
        correlation_id: format!("corr-{suffix}"),
        causation_id: None,
        occurred_at: Utc::now().to_rfc3339(),
        payload: json!({ "order_id": order_id }).to_string(),
    }
}

fn cookie_of(sess: &qrcardapio::application::auth::AuthSuccess) -> String {
    format!("qr_session={}", sess.raw_session_token)
}

#[tokio::test]
async fn loyalty_manual_entries_triggers_redemption_rbac_suspension_and_isolation() {
    let (_dir, pool, app, preview_cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est_a) = support::owner(&pool, "cafe-a").await;
    let (_other, est_b) = support::owner(&pool, "cafe-b").await;
    grant_loyalty(&pool, &est_a, &owner_sess.account.id).await;

    // Lifecycle `development` denies even with explicit grant.
    let dev_cat = loyalty_catalog(Lifecycle::Development);
    assert!(
        authorize_with_catalog(
            &pool,
            &dev_cat,
            Enforcement::Enforced {
                environment: "production"
            },
            &est_a,
            MemberRole::Owner,
            Operation::LoyaltyPointsCredit,
            Utc::now().date_naive(),
        )
        .await
        .unwrap()
        .is_err()
    );

    // RBAC: cashier can credit/debit/redeem, cannot configure/reverse.
    for op in [
        Operation::LoyaltyPointsCredit,
        Operation::LoyaltyPointsDebit,
        Operation::LoyaltyRewardRedeem,
    ] {
        assert!(op.permits(MemberRole::Cashier));
    }
    assert!(!Operation::LoyaltyPointsReverse.permits(MemberRole::Cashier));
    assert!(!Operation::LoyaltyRewardConfigure.permits(MemberRole::Cashier));

    // HTTP dashboard loads for granted owner and returns 404 for cross-tenant wallet.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/dashboard/loyalty")
                .header(header::COOKIE, cookie_of(&owner_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let cust_a = insert_customer(&pool, &est_a, "Ana", "+5511999990001").await;
    let cust_b = insert_customer(&pool, &est_b, "Beto", "+5511999990002").await;

    // Unconsented enrollment rejected.
    let err = ledger::enroll_wallet(&pool, &est_a, &cust_a, false)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        AppError::Validation("loyalty.error.consent_required")
    ));

    let wallet_a = ledger::enroll_wallet(&pool, &est_a, &cust_a, true)
        .await
        .unwrap();
    let wallet_b = ledger::enroll_wallet(&pool, &est_b, &cust_b, true)
        .await
        .unwrap();

    // Cross-tenant wallet lookup returns 404.
    let cross = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/dashboard/loyalty/wallets/{}", wallet_b.id))
                .header(header::COOKIE, cookie_of(&owner_sess))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross.status(), StatusCode::NOT_FOUND);

    // Manual credit + idempotent replay appends once.
    let first = ledger::append_manual_entry(
        &pool,
        ManualEntryInput {
            establishment_id: &est_a,
            wallet_id: &wallet_a.id,
            kind: ManualEntryKind::Credit,
            points: 100,
            reason: "Welcome bonus",
            reverses_entry_id: None,
            idempotency_key: "idem-welcome-1",
            actor_account_id: &owner_sess.account.id,
        },
    )
    .await
    .unwrap();
    assert!(!first.replayed);
    let replay = ledger::append_manual_entry(
        &pool,
        ManualEntryInput {
            establishment_id: &est_a,
            wallet_id: &wallet_a.id,
            kind: ManualEntryKind::Credit,
            points: 100,
            reason: "Welcome bonus",
            reverses_entry_id: None,
            idempotency_key: "idem-welcome-1",
            actor_account_id: &owner_sess.account.id,
        },
    )
    .await
    .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.entry_id, first.entry_id);

    // Append-only triggers block UPDATE and DELETE on ledger entries.
    assert!(
        sqlx::query("UPDATE loyalty_ledger_entries SET points = 999 WHERE id = ?")
            .bind(&first.entry_id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM loyalty_ledger_entries WHERE id = ?")
            .bind(&first.entry_id)
            .execute(&pool)
            .await
            .is_err()
    );

    // Reward redemption: coupon reward returns 8-char code once; insufficient balance returns Conflict.
    let rw_id = programs::create_reward(
        &pool,
        CreateRewardInput {
            establishment_id: &est_a,
            kind: "coupon",
            name: "Cafe gratis",
            name_en: "Free coffee",
            name_es: "Cafe gratis",
            cost_points: 60,
            product_id: None,
            coupon_value_centavos: Some(1_000),
            coupon_value_bps: None,
            coupon_valid_days: 30,
        },
    )
    .await
    .unwrap();
    let red = ledger::redeem_reward(&pool, &est_a, &wallet_a.id, &rw_id, &owner_sess.account.id)
        .await
        .unwrap();
    assert_eq!(red.one_time_code.as_ref().unwrap().len(), 8);
    let err = ledger::redeem_reward(&pool, &est_a, &wallet_a.id, &rw_id, &owner_sess.account.id)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        AppError::Conflict("loyalty.error.insufficient_balance")
    ));

    // Allocation trigger blocks mutation.
    assert!(
        sqlx::query("UPDATE loyalty_lot_allocations SET points = 1 WHERE establishment_id = ?")
            .bind(&est_a)
            .execute(&pool)
            .await
            .is_err()
    );

    // Void unfulfilled redemption restores points and emits LoyaltyPointsReversed.
    ledger::void_redemption(&pool, &est_a, &red.redemption_id, &owner_sess.account.id)
        .await
        .unwrap();
    let wal = loyalty_wallets::get_wallet(&pool, &est_a, &wallet_a.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wal.balance_points, 100);

    // Suspension blocks credit, allows reverse & data.export.
    assert!(OperationalStatus::SuspendedAdmin.blocks(Operation::LoyaltyPointsCredit));
    assert!(!OperationalStatus::SuspendedAdmin.blocks(Operation::LoyaltyPointsReverse));
    assert!(!OperationalStatus::SuspendedAdmin.blocks(Operation::ExportData));
    let _ = preview_cat;

    // LGPD erasure forfeits balance and closes wallet.
    customer_privacy::erase(&pool, &est_a, &cust_a, &Utc::now().to_rfc3339())
        .await
        .unwrap();
    let closed = loyalty_wallets::get_wallet(&pool, &est_a, &wallet_a.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(closed.balance_points, 0);
    assert!(closed.closed_at.is_some());
}

#[tokio::test]
async fn loyalty_auto_credit_refund_reversal_cancellation_and_expiration() {
    let (_dir, pool, _app, preview_cat) = setup(Lifecycle::InternalPreview).await;
    let (owner_sess, est) = support::owner(&pool, "burger-auto").await;
    grant_loyalty(&pool, &est, &owner_sess.account.id).await;
    programs::save_program(
        &pool,
        SaveProgramInput {
            establishment_id: &est,
            points_per_real: 1,
            min_eligible_centavos: 1_000,
            expiration_days: 30,
            daily_manual_cap_points: 10_000,
            status: "active",
            actor_account_id: Some(&owner_sess.account.id),
        },
    )
    .await
    .unwrap();
    let cust = insert_customer(&pool, &est, "Carlos", "+5511999990003").await;
    let wallet = ledger::enroll_wallet(&pool, &est, &cust, true)
        .await
        .unwrap();

    // Order R$ 100 items + R$ 10 delivery -> eligible = 10000 centavos -> 100 pts.
    let order_ok = insert_completed_order(
        &pool,
        TestOrder {
            est_id: &est,
            customer_id: &cust,
            num: 1,
            subtotal: 10_000,
            delivery_fee: 1_000,
            state: "completed",
            payment_state: "confirmed",
            refunded: 0,
        },
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    evaluate_order_credit_with_catalog(
        &mut tx,
        &fake_event(&est, "OrderCompleted", &order_ok, "oc-1"),
        &preview_cat,
        Some("production"),
    )
    .await
    .unwrap();
    // Replay PaymentConfirmed -> still credited only once.
    evaluate_order_credit_with_catalog(
        &mut tx,
        &fake_event(&est, "PaymentConfirmed", &order_ok, "pc-1"),
        &preview_cat,
        Some("production"),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let wal = loyalty_wallets::get_wallet(&pool, &est, &wallet.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wal.balance_points, 100);

    // Partial refund of R$ 40,00 -> should remain 60 pts, reverse 40 pts.
    sqlx::query("UPDATE order_payments SET state = 'partially_refunded', refunded_centavos = 4000 WHERE order_id = ?")
        .bind(&order_ok)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    handle_payment_refunded(
        &mut tx,
        &fake_event(&est, "PaymentRefunded", &order_ok, "pr-1"),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        loyalty_wallets::get_wallet(&pool, &est, &wallet.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        60
    );

    // Cancelled order is ineligible even if a late PaymentConfirmed arrives.
    let order_cancel = insert_completed_order(
        &pool,
        TestOrder {
            est_id: &est,
            customer_id: &cust,
            num: 2,
            subtotal: 5_000,
            delivery_fee: 0,
            state: "cancelled",
            payment_state: "confirmed",
            refunded: 0,
        },
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    handle_order_cancelled(
        &mut tx,
        &fake_event(&est, "OrderCancelled", &order_cancel, "can-1"),
    )
    .await
    .unwrap();
    evaluate_order_credit_with_catalog(
        &mut tx,
        &fake_event(&est, "PaymentConfirmed", &order_cancel, "pc-late"),
        &preview_cat,
        Some("production"),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(
        loyalty_ledger::find_order_credit(&pool, &est, &order_cancel)
            .await
            .unwrap()
            .is_none()
    );

    // Deterministic expiration sweep emits LoyaltyPointsExpired once per lot.
    let future = Utc::now() + Duration::days(45);
    assert_eq!(expire_due_lots(&pool, future).await.unwrap(), 1);
    assert_eq!(expire_due_lots(&pool, future).await.unwrap(), 0);
    assert_eq!(
        loyalty_wallets::get_wallet(&pool, &est, &wallet.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        0
    );
    let evs = domain_events::list_for_establishment(&pool, &est)
        .await
        .unwrap();
    assert!(evs.iter().any(|e| e.event_type == "LoyaltyPointsGranted"));
    assert!(evs.iter().any(|e| e.event_type == "LoyaltyPointsReversed"));
    assert!(evs.iter().any(|e| e.event_type == "LoyaltyPointsExpired"));
}
