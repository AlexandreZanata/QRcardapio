//! Integration tests for QR Loyalty customer referrals (ADR-034).

#[allow(dead_code)]
#[path = "delivery/fixture.rs"]
mod fixture;
#[path = "commerce/order_fixtures.rs"]
mod order_fixtures;
#[path = "loyalty_referral/pages.rs"]
mod pages;
#[path = "loyalty_referral/settlement.rs"]
mod settlement;
#[path = "commercial/support.rs"]
mod support;
#[path = "loyalty_referral/worker_order.rs"]
mod worker_order;

use axum::http::StatusCode;
use chrono::{DateTime, Datelike, Duration, FixedOffset, Months, Utc};
use serde_json::json;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use uuid::Uuid;

use fixture::{
    ORIGIN, Shop, body, checkout, expect_json, get_public, grant_preview, post_json, preview_router,
};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::loyalty::card as card_app;
use qrcardapio::application::loyalty::consumers::{
    evaluate_order_credit_with_catalog, handle_payment_refunded,
};
use qrcardapio::application::loyalty::growth as growth_app;
use qrcardapio::application::loyalty::ledger::{self, ManualEntryInput, ManualEntryKind};
use qrcardapio::application::loyalty::programs::{self, SaveProgramInput};
use qrcardapio::application::loyalty::referral as referral_app;
use qrcardapio::domain::commercial::catalog;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::domain_events::StoredEvent;
use qrcardapio::infrastructure::database::queries::{
    customer_privacy, loyalty_growth, loyalty_ledger, loyalty_referral_lists, loyalty_referrals,
    loyalty_wallets,
};
use qrcardapio::infrastructure::security::PasswordService;
use support::{assign_role_via_invite, get, harness, post_form};

async fn grant_loyalty(pool: &sqlx::SqlitePool, est_id: &str, grantor_id: &str, ends_offset: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'loyalty', 'internal_preview',
                   date('now', '-5 day'), date('now', ?), 'referral test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(ends_offset)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn setup_program(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    owner_id: &str,
    points_per_real: i64,
    referrer_points: i64,
    referred_points: i64,
    min_order_centavos: i64,
    monthly_limit: i64,
) {
    programs::save_program(
        pool,
        SaveProgramInput {
            establishment_id: est_id,
            points_per_real,
            min_eligible_centavos: 0,
            expiration_days: 90,
            daily_manual_cap_points: 100_000,
            status: "active",
            actor_account_id: Some(owner_id),
        },
    )
    .await
    .unwrap();
    referral_app::save_settings(
        pool,
        est_id,
        referrer_points,
        referred_points,
        min_order_centavos,
        monthly_limit,
    )
    .await
    .unwrap();
}

async fn create_customer(pool: &sqlx::SqlitePool, est_id: &str, name: &str, phone: &str) -> String {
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

#[allow(clippy::too_many_arguments)]
async fn insert_order_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    est_id: &str,
    customer_id: &str,
    state: &str,
    subtotal_centavos: i64,
    confirmed_centavos: i64,
    refunded_centavos: i64,
    at_iso: &str,
) -> String {
    let order_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO catalog_snapshots (
            establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current
         ) VALUES (?, 'storefront', 1, ?, '{}', ?, 1)
         ON CONFLICT (establishment_id, channel, version) DO NOTHING",
    )
    .bind(est_id)
    .bind("0".repeat(64))
    .bind(at_iso)
    .execute(&mut **tx)
    .await
    .unwrap();
    let completed_at = (state == "completed").then_some(at_iso);
    let cancelled_at = (state == "cancelled").then_some(at_iso);
    // Numbers above 1000: an order placed through the store on the same business day starts at 1.
    sqlx::query(
        "INSERT INTO orders (
            id, establishment_id, public_id, business_date, order_number,
            channel, fulfillment, catalog_channel, catalog_version, state, version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            acceptance_deadline_at, placed_at, completed_at, cancelled_at, updated_at
         ) VALUES (?, ?, ?, date('now'),
                   (SELECT max(COALESCE(MAX(order_number), 0), 1000) + 1
                    FROM orders WHERE establishment_id = ?),
                   'delivery', 'pickup', 'storefront', 1, ?, 2,
                   ?, 0, 0, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&order_id)
    .bind(est_id)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(est_id)
    .bind(state)
    .bind(subtotal_centavos)
    .bind(subtotal_centavos)
    .bind(at_iso)
    .bind(at_iso)
    .bind(completed_at)
    .bind(cancelled_at)
    .bind(at_iso)
    .execute(&mut **tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_customers (establishment_id, order_id, customer_id) VALUES (?, ?, ?)",
    )
    .bind(est_id)
    .bind(&order_id)
    .bind(customer_id)
    .execute(&mut **tx)
    .await
    .unwrap();
    if confirmed_centavos > 0 {
        let pay_state = if refunded_centavos >= confirmed_centavos {
            "refunded"
        } else if refunded_centavos > 0 {
            "partially_refunded"
        } else {
            "confirmed"
        };
        sqlx::query(
            "INSERT INTO order_payments (
                id, public_id, establishment_id, order_id, requested_method, method, state,
                version, amount_centavos, refunded_centavos, created_at, updated_at
             ) VALUES (?, ?, ?, ?, 'pix_on_delivery', 'pix_on_delivery', ?, 2, ?, ?, ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(Uuid::new_v4().simple().to_string())
        .bind(est_id)
        .bind(&order_id)
        .bind(pay_state)
        .bind(confirmed_centavos)
        .bind(refunded_centavos)
        .bind(at_iso)
        .bind(at_iso)
        .execute(&mut **tx)
        .await
        .unwrap();
    }
    order_id
}

#[allow(clippy::too_many_arguments)]
async fn insert_order(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    customer_id: &str,
    state: &str,
    subtotal_centavos: i64,
    confirmed_centavos: i64,
    refunded_centavos: i64,
    at_iso: &str,
) -> String {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let id = insert_order_in(
        &mut tx,
        est_id,
        customer_id,
        state,
        subtotal_centavos,
        confirmed_centavos,
        refunded_centavos,
        at_iso,
    )
    .await;
    tx.commit().await.unwrap();
    id
}

fn event(event_type: &str, est_id: &str, order_id: &str, occurred_at: &str) -> StoredEvent {
    let event_id = Uuid::now_v7().to_string();
    StoredEvent {
        seq: 1,
        event_id: event_id.clone(),
        event_type: event_type.to_owned(),
        event_version: 1,
        establishment_id: est_id.to_owned(),
        aggregate_type: "order".to_owned(),
        aggregate_id: order_id.to_owned(),
        correlation_id: event_id,
        causation_id: None,
        occurred_at: occurred_at.to_owned(),
        payload: json!({ "order_id": order_id }).to_string(),
    }
}

async fn run_credit(pool: &sqlx::SqlitePool, ev: &StoredEvent) {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    evaluate_order_credit_with_catalog(&mut tx, ev, catalog(), Some("production"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn run_refund(pool: &sqlx::SqlitePool, ev: &StoredEvent) {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    handle_payment_refunded(&mut tx, ev).await.unwrap();
    tx.commit().await.unwrap();
}

async fn attach(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    customer_id: &str,
    order_id: &str,
    code: Option<&str>,
    now: DateTime<Utc>,
) {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    referral_app::enroll_and_attach_referral_in(
        &mut tx,
        catalog(),
        Enforcement::Enforced {
            environment: "production",
        },
        est_id,
        customer_id,
        order_id,
        code,
        now,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn count_referrals(pool: &sqlx::SqlitePool, est_id: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM loyalty_referrals WHERE establishment_id = ?")
        .bind(est_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn balance(pool: &sqlx::SqlitePool, est_id: &str, wallet_id: &str) -> i64 {
    loyalty_wallets::get_wallet(pool, est_id, wallet_id)
        .await
        .unwrap()
        .unwrap()
        .balance_points
}

async fn invite_member(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    owner: &AuthSuccess,
    email: &str,
    role: &str,
) -> AuthSuccess {
    let mut invitee = register_owner(
        pool,
        &PasswordService::new(),
        email,
        "TestPassword123",
        "TestPassword123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    assign_role_via_invite(
        pool,
        est_id,
        owner,
        MemberRole::Owner,
        &mut invitee,
        role,
        None,
    )
    .await;
    invitee
}

#[tokio::test]
async fn referral_happy_path_idempotency_zero_points_minimum_and_cancelled_first() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "ref-happy", 0).await;
    grant_loyalty(&h.pool, &shop.id, &shop.owner.account.id, "+30 day").await;
    setup_program(
        &h.pool,
        &shop.id,
        &shop.owner.account.id,
        1,
        20,
        10,
        3_000,
        5,
    )
    .await;

    let now = Utc::now();
    let now_iso = now.to_rfc3339();
    let c_ref = create_customer(&h.pool, &shop.id, "Ana Indicou", "+5511999990001").await;
    let w_ref = ledger::enroll_wallet(&h.pool, &shop.id, &c_ref, true)
        .await
        .unwrap();
    let code = referral_app::ensure_code_for_card(&h.pool, &shop.id, &w_ref.id)
        .await
        .unwrap();

    // 1. Happy path + repeated events + payment after completion.
    let c1 = create_customer(&h.pool, &shop.id, "Beto Novo", "+5511999990002").await;
    let o1 = insert_order(&h.pool, &shop.id, &c1, "placed", 4_000, 0, 0, &now_iso).await;
    attach(&h.pool, &shop.id, &c1, &o1, Some(&code), now).await;
    let w1 = loyalty_wallets::find_wallet_by_customer(&h.pool, &shop.id, &c1)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE orders SET state = 'completed', completed_at = ? WHERE id = ?")
        .bind(&now_iso)
        .bind(&o1)
        .execute(&h.pool)
        .await
        .unwrap();
    let ev_comp = event("OrderCompleted", &shop.id, &o1, &now_iso);
    run_credit(&h.pool, &ev_comp).await;
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_ref.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        0
    );
    sqlx::query(
        "INSERT INTO order_payments (
            id, public_id, establishment_id, order_id, requested_method, method, state,
            version, amount_centavos, refunded_centavos, created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'pix_on_delivery', 'pix_on_delivery', 'confirmed', 2, 4000, 0, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(Uuid::new_v4().simple().to_string())
    .bind(&shop.id)
    .bind(&o1)
    .bind(&now_iso)
    .bind(&now_iso)
    .execute(&h.pool)
    .await
    .unwrap();
    let ev_pay = event("PaymentConfirmed", &shop.id, &o1, &now_iso);
    run_credit(&h.pool, &ev_pay).await;
    run_credit(&h.pool, &ev_pay).await;
    run_credit(&h.pool, &ev_comp).await;

    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_ref.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        20
    );
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w1.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        50
    );

    // 2. Cancelled first order leaves invitation pending; second order below minimum closes it.
    let c2 = create_customer(&h.pool, &shop.id, "Carla Abaixo", "+5511999990003").await;
    let o2_cancel = insert_order(&h.pool, &shop.id, &c2, "placed", 4_000, 0, 0, &now_iso).await;
    attach(&h.pool, &shop.id, &c2, &o2_cancel, Some(&code), now).await;
    let w2 = loyalty_wallets::find_wallet_by_customer(&h.pool, &shop.id, &c2)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE orders SET state = 'cancelled', cancelled_at = ? WHERE id = ?")
        .bind(&now_iso)
        .bind(&o2_cancel)
        .execute(&h.pool)
        .await
        .unwrap();
    assert!(
        loyalty_referrals::find_pending_by_referred_in(&h.pool, &shop.id, &w2.id)
            .await
            .unwrap()
            .is_some()
    );
    let o2_small = insert_order(
        &h.pool,
        &shop.id,
        &c2,
        "completed",
        2_000,
        2_000,
        0,
        &now_iso,
    )
    .await;
    run_credit(
        &h.pool,
        &event("OrderCompleted", &shop.id, &o2_small, &now_iso),
    )
    .await;
    let state_o2: String = sqlx::query_scalar(
        "SELECT state FROM loyalty_referrals WHERE establishment_id = ? AND referred_wallet_id = ?",
    )
    .bind(&shop.id)
    .bind(&w2.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(state_o2, "below_minimum");
    let o2_big = insert_order(
        &h.pool,
        &shop.id,
        &c2,
        "completed",
        5_000,
        5_000,
        0,
        &now_iso,
    )
    .await;
    run_credit(
        &h.pool,
        &event("OrderCompleted", &shop.id, &o2_big, &now_iso),
    )
    .await;
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_ref.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        20
    );

    // 3. Zero earned order points still settles the referral (points_per_real = 0).
    setup_program(
        &h.pool,
        &shop.id,
        &shop.owner.account.id,
        0,
        15,
        7,
        1_000,
        5,
    )
    .await;
    let c3 = create_customer(&h.pool, &shop.id, "Diego Zero", "+5511999990004").await;
    let o3 = insert_order(
        &h.pool,
        &shop.id,
        &c3,
        "completed",
        2_500,
        2_500,
        0,
        &now_iso,
    )
    .await;
    attach(&h.pool, &shop.id, &c3, &o3, Some(&code), now).await;
    let w3 = loyalty_wallets::find_wallet_by_customer(&h.pool, &shop.id, &c3)
        .await
        .unwrap()
        .unwrap();
    let ev3 = event("OrderCompleted", &shop.id, &o3, &now_iso);
    run_credit(&h.pool, &ev3).await;
    run_credit(&h.pool, &ev3).await;
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w3.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        7
    );
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_ref.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        35
    );
}

/// 90 minutes before and 30 minutes after the next month starts in America/Manaus (UTC-4, without
/// daylight saving time). In UTC both instants are already in the next month.
fn around_next_month_in_manaus() -> (DateTime<Utc>, DateTime<Utc>) {
    let manaus = FixedOffset::west_opt(4 * 3_600).unwrap();
    let today = Utc::now().with_timezone(&manaus).date_naive();
    let next_month = (today.with_day(1).unwrap() + Months::new(1))
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_local_timezone(manaus)
        .unwrap()
        .with_timezone(&Utc);
    (
        next_month - Duration::minutes(90),
        next_month + Duration::minutes(30),
    )
}

#[tokio::test]
async fn referral_monthly_limit_respects_establishment_timezone() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "ref-tz", 0).await;
    grant_loyalty(&h.pool, &shop.id, &shop.owner.account.id, "+60 day").await;
    setup_program(&h.pool, &shop.id, &shop.owner.account.id, 1, 20, 10, 0, 2).await;
    sqlx::query(
        "INSERT INTO commercial_settings (establishment_id, time_zone, delivery, pickup, minimum_centavos, acceptance_minutes, paused)
         VALUES (?, 'America/Manaus', 1, 1, 0, 15, 0)
         ON CONFLICT (establishment_id) DO UPDATE SET time_zone = 'America/Manaus'",
    )
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();

    let (month_end, month_start) = around_next_month_in_manaus();
    assert_eq!(month_end.month(), month_start.month());

    let c_ref = create_customer(&h.pool, &shop.id, "Indicador", "+5592999990001").await;
    let w_ref = ledger::enroll_wallet(&h.pool, &shop.id, &c_ref, true)
        .await
        .unwrap();
    let code = referral_app::ensure_code_for_card(&h.pool, &shop.id, &w_ref.id)
        .await
        .unwrap();

    for (idx, instant) in [month_end, month_end, month_end, month_start]
        .into_iter()
        .enumerate()
    {
        let iso = instant.to_rfc3339();
        let cust = create_customer(
            &h.pool,
            &shop.id,
            &format!("Amigo {idx}"),
            &format!("+559299999010{idx}"),
        )
        .await;
        let oid = insert_order(&h.pool, &shop.id, &cust, "completed", 2_000, 2_000, 0, &iso).await;
        attach(&h.pool, &shop.id, &cust, &oid, Some(&code), instant).await;
        run_credit(&h.pool, &event("PaymentConfirmed", &shop.id, &oid, &iso)).await;
    }

    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM loyalty_referrals WHERE establishment_id = ? ORDER BY created_at ASC, id ASC",
    )
    .bind(&shop.id)
    .fetch_all(&h.pool)
    .await
    .unwrap();
    assert_eq!(
        states,
        vec!["rewarded", "rewarded", "referred_only", "rewarded"]
    );
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_ref.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        60
    );
}

#[tokio::test]
async fn referral_guards_public_indistinguishability_and_order_idempotency() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "ref-guards", 0).await;
    grant_preview(&h, &shop).await;
    grant_loyalty(&h.pool, &shop.id, &shop.owner.account.id, "+30 day").await;
    setup_program(&h.pool, &shop.id, &shop.owner.account.id, 1, 20, 10, 0, 5).await;
    let app = preview_router(&h).await;
    shop.publish(&app).await;

    let other_shop = Shop::create(&h, "ref-other", 0).await;
    grant_loyalty(
        &h.pool,
        &other_shop.id,
        &other_shop.owner.account.id,
        "+30 day",
    )
    .await;
    setup_program(
        &h.pool,
        &other_shop.id,
        &other_shop.owner.account.id,
        1,
        20,
        10,
        0,
        5,
    )
    .await;

    let now = Utc::now();
    let iso = now.to_rfc3339();
    let c_ref = create_customer(&h.pool, &shop.id, "Dono Codigo", "+5511988887777").await;
    let w_ref = ledger::enroll_wallet(&h.pool, &shop.id, &c_ref, true)
        .await
        .unwrap();
    let code = referral_app::ensure_code_for_card(&h.pool, &shop.id, &w_ref.id)
        .await
        .unwrap();
    let c_other_ref =
        create_customer(&h.pool, &other_shop.id, "Outra Loja", "+5511988886666").await;
    let w_other_ref = ledger::enroll_wallet(&h.pool, &other_shop.id, &c_other_ref, true)
        .await
        .unwrap();
    let other_code = referral_app::ensure_code_for_card(&h.pool, &other_shop.id, &w_other_ref.id)
        .await
        .unwrap();

    // Self-referral (same customer), prior order, existing wallet.
    let o_self = insert_order(&h.pool, &shop.id, &c_ref, "placed", 2_000, 0, 0, &iso).await;
    attach(&h.pool, &shop.id, &c_ref, &o_self, Some(&code), now).await;

    let c_prior = create_customer(&h.pool, &shop.id, "Ja Pediu", "+5511988880001").await;
    let _old = insert_order(
        &h.pool,
        &shop.id,
        &c_prior,
        "completed",
        2_000,
        2_000,
        0,
        &iso,
    )
    .await;
    let o_new = insert_order(&h.pool, &shop.id, &c_prior, "placed", 2_000, 0, 0, &iso).await;
    attach(&h.pool, &shop.id, &c_prior, &o_new, Some(&code), now).await;

    let c_wallet = create_customer(&h.pool, &shop.id, "Ja Tem Carteira", "+5511988880002").await;
    let _w = ledger::enroll_wallet(&h.pool, &shop.id, &c_wallet, true)
        .await
        .unwrap();
    let o_w = insert_order(&h.pool, &shop.id, &c_wallet, "placed", 2_000, 0, 0, &iso).await;
    attach(&h.pool, &shop.id, &c_wallet, &o_w, Some(&code), now).await;

    assert_eq!(count_referrals(&h.pool, &shop.id).await, 0);

    // Public quote, order, and tracking responses are identical across valid/unknown/malformed/other-store codes.
    let version = shop.catalog_version(&h).await;
    let quote_req = shop.quote(version, None, None);
    let q = expect_json(
        post_json(&app, &shop.api("quotes"), &quote_req, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q["referral_active"], true);

    let mut order_keys = None;
    let mut track_keys = None;
    for (i, candidate) in [
        Some(code.as_str()),
        Some("ZZZZZZZZZZ"),
        Some("bad"),
        Some(other_code.as_str()),
    ]
    .into_iter()
    .enumerate()
    {
        let mut payload = checkout(&quote_req, &q, None);
        payload["customer"]["phone"] = json!(format!("+551197777000{i}"));
        payload["loyalty_opt_in"] = json!(true);
        if let Some(c) = candidate {
            payload["referral_code"] = json!(c);
        }
        let key = Uuid::new_v4();
        let resp = post_json(&app, &shop.api("orders"), &payload, ORIGIN, Some(key)).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let placed = serde_json::from_str::<serde_json::Value>(&body(resp).await).unwrap();
        let keys: Vec<String> = placed.as_object().unwrap().keys().cloned().collect();
        match &order_keys {
            None => order_keys = Some(keys),
            Some(prev) => assert_eq!(&keys, prev),
        }
        let trk = expect_json(
            get_public(&app, placed["tracking_path"].as_str().unwrap(), None).await,
            StatusCode::OK,
        )
        .await;
        let tkeys: Vec<String> = trk.as_object().unwrap().keys().cloned().collect();
        match &track_keys {
            None => track_keys = Some(tkeys),
            Some(prev) => assert_eq!(&tkeys, prev),
        }
    }
    // Only the valid code attached an invitation, and its answers were compared with the others.
    assert_eq!(count_referrals(&h.pool, &shop.id).await, 1);

    // Without the opt-in a valid code does nothing. Neither does the referrer's own phone, typed
    // in another format. Both orders are accepted.
    // Each new router avoids the limit of 4 orders per minute and address.
    let app2 = preview_router(&h).await;
    for (phone, opt_in) in [("+5511977779998", false), ("(11) 98888-7777", true)] {
        let mut payload = checkout(&quote_req, &q, None);
        payload["customer"]["phone"] = json!(phone);
        payload["loyalty_opt_in"] = json!(opt_in);
        payload["referral_code"] = json!(code);
        let key = Uuid::new_v4();
        let resp = post_json(&app2, &shop.api("orders"), &payload, ORIGIN, Some(key)).await;
        assert_eq!(resp.status(), StatusCode::CREATED, "{phone}");
    }
    // `o_self` above and the order of the second phone, which is the customer who invites.
    let own_orders: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM order_customers WHERE customer_id = ?")
            .bind(&c_ref)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(own_orders, 2);
    assert_eq!(count_referrals(&h.pool, &shop.id).await, 1);

    // Valid opt-in order with idempotency key replay returns same receipt and creates one referral.
    let app2 = preview_router(&h).await;
    let mut good_order = checkout(&quote_req, &q, None);
    good_order["customer"]["phone"] = json!("+5511977779999");
    good_order["loyalty_opt_in"] = json!(true);
    good_order["referral_code"] = json!(code);
    let idem_key = Uuid::new_v4();
    let r1 = expect_json(
        post_json(
            &app2,
            &shop.api("orders"),
            &good_order,
            ORIGIN,
            Some(idem_key),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let r2 = expect_json(
        post_json(
            &app2,
            &shop.api("orders"),
            &good_order,
            ORIGIN,
            Some(idem_key),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(r1["order_id"], r2["order_id"]);
    assert_eq!(count_referrals(&h.pool, &shop.id).await, 2);

    // Replaying same idempotency key with a different referral code is refused as mismatch.
    good_order["referral_code"] = json!("ZZZZZZZZZZ");
    let mismatch = expect_json(
        post_json(
            &app2,
            &shop.api("orders"),
            &good_order,
            ORIGIN,
            Some(idem_key),
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(mismatch["code"], "commerce.idempotency_mismatch");
}

#[tokio::test]
async fn referral_refund_reversals_partial_vs_full_expiry_and_tier_isolation() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "ref-refund", 0).await;
    grant_loyalty(&h.pool, &shop.id, &shop.owner.account.id, "+30 day").await;
    setup_program(&h.pool, &shop.id, &shop.owner.account.id, 0, 30, 15, 0, 5).await;
    growth_app::save_tier(
        &h.pool,
        growth_app::SaveTierInput {
            establishment_id: &shop.id,
            tier_id: None,
            name_pt: "Ouro",
            name_en: "Gold",
            name_es: "Oro",
            min_points: 20,
            multiplier_bps: 15_000,
        },
    )
    .await
    .unwrap();

    let now = Utc::now();
    let iso = now.to_rfc3339();
    let c_ref = create_customer(&h.pool, &shop.id, "Ref", "+5511966660001").await;
    let w_ref = ledger::enroll_wallet(&h.pool, &shop.id, &c_ref, true)
        .await
        .unwrap();
    let code = referral_app::ensure_code_for_card(&h.pool, &shop.id, &w_ref.id)
        .await
        .unwrap();
    let c_new = create_customer(&h.pool, &shop.id, "New", "+5511966660002").await;
    let o_id = insert_order(
        &h.pool,
        &shop.id,
        &c_new,
        "completed",
        5_000,
        5_000,
        0,
        &iso,
    )
    .await;
    attach(&h.pool, &shop.id, &c_new, &o_id, Some(&code), now).await;
    let w_new = loyalty_wallets::find_wallet_by_customer(&h.pool, &shop.id, &c_new)
        .await
        .unwrap()
        .unwrap();
    run_credit(&h.pool, &event("OrderCompleted", &shop.id, &o_id, &iso)).await;

    // Tier points stay 0 after referral bonus.
    assert_eq!(
        loyalty_growth::period_points_in(&h.pool, &shop.id, &w_ref.id, now, 365)
            .await
            .unwrap(),
        0
    );
    // Manual credit with typed reason `referral_bonus` stays a normal credit.
    let _manual = ledger::append_manual_entry(
        &h.pool,
        ManualEntryInput {
            establishment_id: &shop.id,
            wallet_id: &w_ref.id,
            kind: ManualEntryKind::Credit,
            points: 5,
            reason: "referral_bonus",
            reverses_entry_id: None,
            idempotency_key: "manual-ref-reason",
            actor_account_id: &shop.owner.account.id,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        loyalty_growth::period_points_in(&h.pool, &shop.id, &w_ref.id, Utc::now(), 365)
            .await
            .unwrap(),
        5
    );
    let ref_entries = loyalty_ledger::list_for_wallet(&h.pool, &shop.id, &w_ref.id, 10, 0)
        .await
        .unwrap();
    let labels_pt = growth_app::resolve_entry_labels(&h.pool, &shop.id, &ref_entries, Locale::PtBr)
        .await
        .unwrap();
    let labels_en = growth_app::resolve_entry_labels(&h.pool, &shop.id, &ref_entries, Locale::En)
        .await
        .unwrap();
    let labels_es = growth_app::resolve_entry_labels(&h.pool, &shop.id, &ref_entries, Locale::Es)
        .await
        .unwrap();
    assert!(labels_pt.contains(&"Bônus de indicação".to_owned()));
    assert!(labels_en.contains(&"Referral bonus".to_owned()));
    assert!(labels_es.contains(&"Bono por invitación".to_owned()));
    assert!(labels_pt.contains(&"referral_bonus".to_owned()));

    // CSV export includes localized referral bonus label.
    let csv_res = get(&h.app, &shop.owner, "/dashboard/loyalty/export").await;
    assert_eq!(csv_res.status(), StatusCode::OK);
    let csv = body(csv_res).await;
    assert!(csv.contains("Bônus de indicação"));

    // First partial refund (2500 of 5000) does nothing to referral.
    sqlx::query("UPDATE order_payments SET refunded_centavos = 2500, state = 'partially_refunded' WHERE order_id = ?")
        .bind(&o_id)
        .execute(&h.pool)
        .await
        .unwrap();
    run_refund(&h.pool, &event("PaymentRefunded", &shop.id, &o_id, &iso)).await;
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_ref.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        35
    );

    // Expire 10 of referred's 15 pts and expire module grant.
    let ref_entry_id: String = sqlx::query_scalar(
        "SELECT referred_entry_id FROM loyalty_referrals WHERE establishment_id = ? AND settled_order_id = ?",
    )
    .bind(&shop.id)
    .bind(&o_id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO loyalty_ledger_entries (
            id, establishment_id, wallet_id, seq, kind, points, reverses_entry_id,
            idempotency_key, reason, occurred_at
         ) VALUES (?, ?, ?, 2, 'expiration', -10, ?, 'exp-test', 'expiration', ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&shop.id)
    .bind(&w_new.id)
    .bind(&ref_entry_id)
    .bind(&iso)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE loyalty_wallets SET balance_points = 5, next_seq = 3 WHERE id = ?")
        .bind(&w_new.id)
        .execute(&h.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE entitlement_grants SET ends_on = date('now', '-1 day') WHERE establishment_id = ?",
    )
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();

    // Second partial refund completes full refund (5000 of 5000): reverses both once even after expiry.
    sqlx::query(
        "UPDATE order_payments SET refunded_centavos = 5000, state = 'refunded' WHERE order_id = ?",
    )
    .bind(&o_id)
    .execute(&h.pool)
    .await
    .unwrap();
    let ev_ref = event("PaymentRefunded", &shop.id, &o_id, &iso);
    run_refund(&h.pool, &ev_ref).await;
    run_refund(&h.pool, &ev_ref).await;

    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_ref.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        5
    );
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_new.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        0
    );
    assert_eq!(
        loyalty_growth::period_points_in(&h.pool, &shop.id, &w_ref.id, Utc::now(), 365)
            .await
            .unwrap(),
        5
    );
}

#[tokio::test]
async fn referral_concurrency_erasure_card_visibility_and_panel_isolation() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "ref-card", 0).await;
    let other = Shop::create(&h, "ref-card-b", 0).await;
    grant_preview(&h, &shop).await;
    grant_loyalty(&h.pool, &shop.id, &shop.owner.account.id, "+30 day").await;
    setup_program(
        &h.pool,
        &shop.id,
        &shop.owner.account.id,
        1,
        20,
        10,
        3_000,
        5,
    )
    .await;
    grant_loyalty(&h.pool, &other.id, &other.owner.account.id, "+30 day").await;
    let app = preview_router(&h).await;

    let c_ref = create_customer(&h.pool, &shop.id, "Ana Secreta", "+5511955550001").await;
    let w_ref = ledger::enroll_wallet(&h.pool, &shop.id, &c_ref, true)
        .await
        .unwrap();
    let link = card_app::create_card_link(&h.pool, &shop.id, &w_ref.id, &shop.owner.account.id)
        .await
        .unwrap();

    // Unpublished storefront hides referral block on card.
    let unpub_card = body(get_public(&app, &format!("/f/{}", link.raw_token), None).await).await;
    assert!(!unpub_card.contains("lcard-referral"));

    shop.publish(&app).await;

    // Two concurrent calls create exactly one code.
    let barrier = std::sync::Arc::new(Barrier::new(2));
    let mut set = JoinSet::new();
    for _ in 0..2 {
        let p = h.pool.clone();
        let e = shop.id.clone();
        let w = w_ref.id.clone();
        let b = barrier.clone();
        set.spawn(async move {
            b.wait().await;
            referral_app::ensure_code_for_card(&p, &e, &w)
                .await
                .unwrap()
        });
    }
    let c1 = set.join_next().await.unwrap().unwrap();
    let c2 = set.join_next().await.unwrap().unwrap();
    assert_eq!(c1, c2);

    // Two concurrent orders for the same new customer create exactly one invitation.
    let now = Utc::now();
    let iso = now.to_rfc3339();
    let c_new = create_customer(&h.pool, &shop.id, "Convidado Privado", "+5511955550002").await;
    let b2 = std::sync::Arc::new(Barrier::new(2));
    let mut set2 = JoinSet::new();
    for _ in 0..2 {
        let p = h.pool.clone();
        let e = shop.id.clone();
        let cu = c_new.clone();
        let code = c1.clone();
        let at_iso = iso.clone();
        let b = b2.clone();
        set2.spawn(async move {
            b.wait().await;
            let mut tx = p.begin_with("BEGIN IMMEDIATE").await.unwrap();
            let oid = insert_order_in(&mut tx, &e, &cu, "placed", 4_000, 0, 0, &at_iso).await;
            referral_app::enroll_and_attach_referral_in(
                &mut tx,
                catalog(),
                Enforcement::Enforced {
                    environment: "production",
                },
                &e,
                &cu,
                &oid,
                Some(&code),
                now,
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        });
    }
    while let Some(res) = set2.join_next().await {
        res.unwrap();
    }
    assert_eq!(count_referrals(&h.pool, &shop.id).await, 1);

    // Published card shows code and minimum, never invited customer PII or pending count.
    let card_html = body(get_public(&app, &format!("/f/{}", link.raw_token), None).await).await;
    assert!(card_html.contains(&format!("#indica={c1}")));
    assert!(card_html.contains("R$ 30,00"));
    assert!(!card_html.contains("Convidado Privado"));
    assert!(!card_html.contains("955550002"));

    // Points 0 hides referral block; paused program hides it too.
    referral_app::save_settings(&h.pool, &shop.id, 0, 0, 0, 5)
        .await
        .unwrap();
    let zero_card = body(get_public(&app, &format!("/f/{}", link.raw_token), None).await).await;
    assert!(!zero_card.contains("lcard-referral"));
    referral_app::save_settings(&h.pool, &shop.id, 20, 10, 3_000, 5)
        .await
        .unwrap();
    sqlx::query("UPDATE loyalty_programs SET status = 'paused' WHERE establishment_id = ?")
        .bind(&shop.id)
        .execute(&h.pool)
        .await
        .unwrap();
    let paused_card = body(get_public(&app, &format!("/f/{}", link.raw_token), None).await).await;
    assert!(!paused_card.contains("lcard-referral"));
    sqlx::query("UPDATE loyalty_programs SET status = 'active' WHERE establishment_id = ?")
        .bind(&shop.id)
        .execute(&h.pool)
        .await
        .unwrap();

    // LGPD export includes own code and referral without naming the other person.
    let exported = serde_json::to_value(
        customer_privacy::export(&h.pool, &shop.id, &c_ref)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(exported["loyalty"]["referral_code"], c1);
    assert!(!exported.to_string().contains("Convidado Privado"));

    // Erasure of invited person cancels pending referral and shows "cliente removido".
    customer_privacy::erase(&h.pool, &shop.id, &c_new, &iso)
        .await
        .unwrap();
    let list_html = body(get(&app, &shop.owner, "/dashboard/loyalty/referrals").await).await;
    assert!(list_html.contains("cliente removido"));
    assert!(list_html.contains("Cancelada"));

    // Cross-tenant isolation.
    let other_html = body(get(&app, &other.owner, "/dashboard/loyalty/referrals").await).await;
    assert!(!other_html.contains("Ana Secreta"));

    // Manager can still read referral list after expiry; config POST is forbidden.
    let manager = invite_member(
        &h.pool,
        &shop.id,
        &shop.owner,
        "mgr-ref@test.com",
        "manager",
    )
    .await;
    sqlx::query(
        "UPDATE entitlement_grants SET ends_on = date('now', '-1 day')
         WHERE establishment_id = ? AND offer_code = 'loyalty'",
    )
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let expired_card = body(get_public(&app, &format!("/f/{}", link.raw_token), None).await).await;
    assert!(!expired_card.contains("lcard-referral"));
    assert_eq!(
        get(&app, &manager, "/dashboard/loyalty/referrals")
            .await
            .status(),
        StatusCode::OK
    );
    let save_after_exp = post_form(
        &app,
        &shop.owner,
        "/dashboard/loyalty/referral",
        format!(
            "_csrf={}&referrer_points=10&referred_points=5&min_order=0,00&monthly_limit=5",
            shop.owner.csrf_token
        ),
    )
    .await;
    assert_eq!(save_after_exp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn referral_erasing_inviter_removes_code_but_still_pays_invited_friend() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "ref-erase-inviter", 0).await;
    grant_loyalty(&h.pool, &shop.id, &shop.owner.account.id, "+30 day").await;
    setup_program(&h.pool, &shop.id, &shop.owner.account.id, 0, 20, 12, 0, 5).await;

    let now = Utc::now();
    let iso = now.to_rfc3339();
    let c_ref = create_customer(&h.pool, &shop.id, "Saiu", "+5511944440001").await;
    let w_ref = ledger::enroll_wallet(&h.pool, &shop.id, &c_ref, true)
        .await
        .unwrap();
    let code = referral_app::ensure_code_for_card(&h.pool, &shop.id, &w_ref.id)
        .await
        .unwrap();
    let c_new = create_customer(&h.pool, &shop.id, "Ficou", "+5511944440002").await;
    let o_id = insert_order(
        &h.pool,
        &shop.id,
        &c_new,
        "completed",
        3_000,
        3_000,
        0,
        &iso,
    )
    .await;
    attach(&h.pool, &shop.id, &c_new, &o_id, Some(&code), now).await;
    let w_new = loyalty_wallets::find_wallet_by_customer(&h.pool, &shop.id, &c_new)
        .await
        .unwrap()
        .unwrap();

    customer_privacy::erase(&h.pool, &shop.id, &c_ref, &iso)
        .await
        .unwrap();
    assert!(
        loyalty_referrals::get_code_for_wallet(&h.pool, &shop.id, &w_ref.id)
            .await
            .unwrap()
            .is_none()
    );
    run_credit(&h.pool, &event("OrderCompleted", &shop.id, &o_id, &iso)).await;
    assert_eq!(
        loyalty_wallets::get_wallet(&h.pool, &shop.id, &w_new.id)
            .await
            .unwrap()
            .unwrap()
            .balance_points,
        12
    );
    let state: String = sqlx::query_scalar(
        "SELECT state FROM loyalty_referrals WHERE establishment_id = ? AND referred_wallet_id = ?",
    )
    .bind(&shop.id)
    .bind(&w_new.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(state, "referred_only");
}
