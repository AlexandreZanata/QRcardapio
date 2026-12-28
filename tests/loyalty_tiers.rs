//! Integration tests for QR Loyalty campaign weekdays, tiers, tier bonuses,
//! proportional refund reversals, birthday bonuses, real statement labels, and LGPD export/erasure.

#[path = "loyalty_tiers/birthday_isolation.rs"]
mod birthday_isolation;
#[path = "commercial/support.rs"]
mod support;

use axum::http::{StatusCode, header};
use chrono::{DateTime, Datelike, Duration, Utc};
use serde_json::json;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::loyalty::birthday_sweep;
use qrcardapio::application::loyalty::card as card_app;
use qrcardapio::application::loyalty::consumers::{
    evaluate_order_credit_with_catalog, handle_payment_refunded,
};
use qrcardapio::application::loyalty::growth as growth_app;
use qrcardapio::application::loyalty::ledger::{self, ManualEntryInput, ManualEntryKind};
use qrcardapio::application::loyalty::programs::{self, SaveProgramInput};
use qrcardapio::domain::commercial::catalog;
use qrcardapio::domain::delivery::coupon_rules::local_naive_for_tz;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::domain_events::StoredEvent;
use qrcardapio::infrastructure::database::queries::{
    commercial_catalog, customer_privacy, loyalty_growth, loyalty_ledger, loyalty_programs,
    loyalty_wallets,
};
use qrcardapio::infrastructure::security::PasswordService;
use support::{assign_role_via_invite, config, get, harness, owner, post_form};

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

async fn submit(
    app: &axum::Router,
    login: &AuthSuccess,
    path: &str,
    fields: &str,
) -> axum::response::Response {
    post_form(
        app,
        login,
        path,
        format!("_csrf={}&{fields}", login.csrf_token),
    )
    .await
}

async fn grant_loyalty(pool: &sqlx::SqlitePool, est_id: &str, grantor_id: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'loyalty', 'internal_preview',
                   date('now', '-2 day'), date('now', '+30 day'), 'loyalty growth test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_completed_paid_order(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    cust_id: &str,
    subtotal_centavos: i64,
    refunded_centavos: i64,
) -> String {
    let order_id = Uuid::now_v7().to_string();
    let payment_id = Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO catalog_snapshots (
            establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current
         ) VALUES (?, 'storefront', 1, ?, '{}', ?, 1)
         ON CONFLICT (establishment_id, channel, version) DO NOTHING",
    )
    .bind(est_id)
    .bind("0".repeat(64))
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO orders (
            id, establishment_id, public_id, business_date, order_number,
            channel, fulfillment, catalog_channel, catalog_version, state, version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            acceptance_deadline_at, placed_at, completed_at, updated_at
         ) VALUES (?, ?, ?, date('now'),
                   (SELECT COALESCE(MAX(order_number), 0) + 1 FROM orders WHERE establishment_id = ?),
                   'delivery', 'delivery', 'storefront', 1, 'completed', 2,
                   ?, 0, 0, ?, ?, ?, ?, ?)",
    )
    .bind(&order_id)
    .bind(est_id)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(est_id)
    .bind(subtotal_centavos)
    .bind(subtotal_centavos)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_customers (establishment_id, order_id, customer_id)
         VALUES (?, ?, ?)",
    )
    .bind(est_id)
    .bind(&order_id)
    .bind(cust_id)
    .execute(pool)
    .await
    .unwrap();
    let pay_state = if refunded_centavos == 0 {
        "confirmed"
    } else if refunded_centavos < subtotal_centavos {
        "partially_refunded"
    } else {
        "refunded"
    };
    sqlx::query(
        "INSERT INTO order_payments (
            id, public_id, establishment_id, order_id, requested_method, method, state, version,
            amount_centavos, refunded_centavos, refund_due_centavos, created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'cash', 'cash', ?, 1, ?, ?, 0, ?, ?)",
    )
    .bind(&payment_id)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(est_id)
    .bind(&order_id)
    .bind(pay_state)
    .bind(subtotal_centavos)
    .bind(refunded_centavos)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    order_id
}

#[tokio::test]
async fn campaign_weekdays_tiers_bonus_refund_labels_and_export() {
    let h = harness(false).await;
    let cat = catalog().clone();
    commercial_catalog::sync_registry(&h.pool, &cat)
        .await
        .unwrap();
    let app = build_router(AppState::new(config(&h.dir, false), h.pool.clone()));

    let (est_owner, est_id) = owner(&h.pool, "loyalty-tiers-a").await;
    let (other_owner, other_id) = owner(&h.pool, "loyalty-tiers-b").await;
    grant_loyalty(&h.pool, &est_id, &est_owner.account.id).await;
    grant_loyalty(&h.pool, &other_id, &other_owner.account.id).await;
    let cashier = invite_member(
        &h.pool,
        &est_id,
        &est_owner,
        "cashier-loyalty@example.test",
        "cashier",
    )
    .await;
    let waiter = invite_member(
        &h.pool,
        &est_id,
        &est_owner,
        "waiter-loyalty@example.test",
        "waiter",
    )
    .await;

    programs::save_program(
        &h.pool,
        SaveProgramInput {
            establishment_id: &est_id,
            points_per_real: 1,
            min_eligible_centavos: 0,
            expiration_days: 180,
            daily_manual_cap_points: 100_000,
            status: "active",
            actor_account_id: Some(&est_owner.account.id),
        },
    )
    .await
    .unwrap();

    // Wrong CSRF token rejected cleanly.
    assert_eq!(
        post_form(
            &app,
            &est_owner,
            "/dashboard/loyalty/growth",
            "_csrf=wrong&tier_period_days=90&birthday_bonus_points=50".to_owned(),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // Denied roles get 403, not 422, even with malformed values: the cashier cannot configure growth or
    // tiers, and the waiter (no loyalty.points.credit) cannot save a birthday.
    assert_eq!(
        submit(
            &app,
            &cashier,
            "/dashboard/loyalty/growth",
            "tier_period_days=999&birthday_bonus_points=-1",
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        submit(
            &app,
            &cashier,
            "/dashboard/loyalty/tiers",
            "name_pt=&name_en=&name_es=&min_points=0&multiplier=bad",
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        submit(
            &app,
            &waiter,
            "/dashboard/loyalty/wallets/any/birthday",
            "action=save&birth_day=abc&birth_month=",
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    // Owner sending malformed birthday gets flash redirect instead of 422.
    assert_eq!(
        submit(
            &app,
            &est_owner,
            "/dashboard/loyalty/wallets/any/birthday",
            "action=save&birth_day=abc&birth_month=5&consent=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    // Campaign weekdays derived from the test clock in America/Sao_Paulo (never hardcoded).
    let base_now = Utc::now();
    let base_local_date = local_naive_for_tz(base_now, "America/Sao_Paulo")
        .unwrap()
        .date();
    // Yesterday is on too: the late orders below happened up to 3 hours ago, maybe before midnight.
    let wd_idx = base_local_date.weekday().num_days_from_monday();
    let wd_prev = (wd_idx + 6) % 7;
    let camp_start = (base_local_date - Duration::days(1)).format("%Y-%m-%d");
    let camp_end = (base_local_date + Duration::days(30)).format("%Y-%m-%d");
    assert_eq!(
        submit(
            &app,
            &est_owner,
            "/dashboard/loyalty/campaigns",
            &format!(
                "name=Dia+Dobro&kind=multiplier&multiplier_bps=20000&starts_on={camp_start}&ends_on={camp_end}&has_weekdays=1&weekday_{wd_idx}=1&weekday_{wd_prev}=1"
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let campaigns = loyalty_programs::list_campaigns(&h.pool, &est_id)
        .await
        .unwrap();
    assert_eq!(campaigns.len(), 1);
    assert_eq!(
        campaigns[0].weekdays_mask,
        (1i64 << wd_idx) | (1i64 << wd_prev)
    );

    // Configure 90-day period and 50-point birthday bonus.
    assert_eq!(
        submit(
            &app,
            &est_owner,
            "/dashboard/loyalty/growth",
            "tier_period_days=90&birthday_bonus_points=50",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    // Create 4 tiers (max 4); 5th is rejected via flash error.
    for (pt, en, es, min, mult) in [
        ("Bronze", "Bronze", "Bronce", 0, "1,00"),
        ("Prata", "Silver", "Plata", 50, "1,25"),
        ("Ouro", "Gold", "Oro", 100, "1,50"),
        ("Diamante", "Diamond", "Diamante", 500, "2,00"),
    ] {
        assert_eq!(
            submit(
                &app,
                &est_owner,
                "/dashboard/loyalty/tiers",
                &format!(
                    "name_pt={pt}&name_en={en}&name_es={es}&min_points={min}&multiplier={mult}"
                ),
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
    }
    let tiers = loyalty_growth::list_tiers(&h.pool, &est_id).await.unwrap();
    assert_eq!(tiers.len(), 4);
    // Double-submit of an identical tier returns the existing id instead of tier_limit/duplicate.
    let dup_id = growth_app::save_tier(
        &h.pool,
        growth_app::SaveTierInput {
            establishment_id: &est_id,
            tier_id: None,
            name_pt: "Diamante",
            name_en: "Diamond",
            name_es: "Diamante",
            min_points: 500,
            multiplier_bps: 20_000,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        dup_id,
        tiers.iter().find(|t| t.name_pt == "Diamante").unwrap().id
    );
    assert!(
        growth_app::save_tier(
            &h.pool,
            growth_app::SaveTierInput {
                establishment_id: &est_id,
                tier_id: None,
                name_pt: "Extra",
                name_en: "Extra",
                name_es: "Extra",
                min_points: 1000,
                multiplier_bps: 30_000,
            },
        )
        .await
        .is_err()
    );
    // Cross-tenant tier delete returns 404.
    assert_eq!(
        submit(
            &app,
            &other_owner,
            &format!("/dashboard/loyalty/tiers/{}/delete", tiers[0].id),
            "",
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Enroll customer and seed 120 pts so they reach Ouro (1.50x).
    let cust_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Ana Ouro', '+5511988881111', datetime('now'), datetime('now'))",
    )
    .bind(&cust_id)
    .bind(&est_id)
    .execute(&h.pool)
    .await
    .unwrap();
    let wallet = ledger::enroll_wallet(&h.pool, &est_id, &cust_id, true)
        .await
        .unwrap();
    ledger::append_manual_entry(
        &h.pool,
        ManualEntryInput {
            establishment_id: &est_id,
            wallet_id: &wallet.id,
            kind: ManualEntryKind::Credit,
            points: 120,
            reason: "seed-tier",
            reverses_entry_id: None,
            idempotency_key: "seed-tier-120",
            actor_account_id: &est_owner.account.id,
        },
    )
    .await
    .unwrap();

    // Order R$ 100,00 using the current clock after the seed credit (aligned with the campaign):
    // Campaign (2x) applies to main order_credit -> 200 pts.
    // Tier Ouro (1.50x) bonus applies to BASE points (100), NOT campaign -> 50 pts!
    let event_at = Utc::now();
    let order_id = insert_completed_paid_order(&h.pool, &est_id, &cust_id, 10_000, 0).await;
    let event = StoredEvent {
        seq: 1,
        event_id: Uuid::now_v7().to_string(),
        event_type: "OrderCompleted".into(),
        event_version: 1,
        establishment_id: est_id.clone(),
        aggregate_type: "order".into(),
        aggregate_id: order_id.clone(),
        correlation_id: Uuid::now_v7().to_string(),
        causation_id: None,
        occurred_at: event_at.to_rfc3339(),
        payload: json!({ "order_id": order_id }).to_string(),
    };
    let mut tx = h.pool.begin().await.unwrap();
    evaluate_order_credit_with_catalog(&mut tx, &event, &cat, Some("production"))
        .await
        .unwrap();
    // Replay same event -> no duplicate credit or tier bonus!
    evaluate_order_credit_with_catalog(&mut tx, &event, &cat, Some("production"))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let w_after = loyalty_wallets::get_wallet(&h.pool, &est_id, &wallet.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(w_after.balance_points, 120 + 200 + 50);

    // Period points exclude the 50-pt tier bonus: 120 + 200 = 320!
    let tier_status = growth_app::wallet_tier_status(&h.pool, &est_id, &wallet.id, Utc::now())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tier_status.current.unwrap().name_pt, "Ouro");
    assert_eq!(tier_status.period_points, 320);
    assert_eq!(tier_status.missing_for_next, 180);

    // Rename Ouro -> Platina; statements & CSV MUST still show snapshot "Bônus de nível Ouro"!
    let ouro = tiers.iter().find(|t| t.name_pt == "Ouro").unwrap();
    growth_app::save_tier(
        &h.pool,
        growth_app::SaveTierInput {
            establishment_id: &est_id,
            tier_id: Some(&ouro.id),
            name_pt: "Platina",
            name_en: "Platinum",
            name_es: "Platino",
            min_points: 100,
            multiplier_bps: 15_000,
        },
    )
    .await
    .unwrap();

    let wallet_html = String::from_utf8(
        axum::body::to_bytes(
            get(
                &app,
                &est_owner,
                &format!("/dashboard/loyalty/wallets/{}", wallet.id),
            )
            .await
            .into_body(),
            usize::MAX,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    assert!(wallet_html.contains("Bônus de nível Ouro"));
    assert!(wallet_html.contains("nos últimos 90 dias"));
    assert!(!wallet_html.contains("90 dias de validade"));
    assert!(wallet_html.contains("Multiplicador 1,50x"));
    assert!(wallet_html.contains("O cliente autorizou salvar o dia e o mês do aniversário"));
    assert!(wallet_html.contains("Se faltarem menos de 30 dias para o aniversário"));
    assert!(!wallet_html.contains(">tier_bonus<"));

    let csv_resp = get(&app, &est_owner, "/dashboard/loyalty/export").await;
    assert_eq!(csv_resp.status(), StatusCode::OK);
    let csv = String::from_utf8(
        axum::body::to_bytes(csv_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(csv.contains("Bônus de nível Ouro"));

    // Partial 50% refund (5000 of 10000): reverses 100 main pts + 25 tier bonus pts!
    sqlx::query("UPDATE order_payments SET state = 'partially_refunded', refunded_centavos = 5000 WHERE establishment_id = ? AND order_id = ?")
        .bind(&est_id)
        .bind(&order_id)
        .execute(&h.pool)
        .await
        .unwrap();
    let refund_event_1 = StoredEvent {
        seq: 2,
        event_id: Uuid::now_v7().to_string(),
        event_type: "PaymentRefunded".into(),
        event_version: 1,
        establishment_id: est_id.clone(),
        aggregate_type: "order_payment".into(),
        aggregate_id: order_id.clone(),
        correlation_id: Uuid::now_v7().to_string(),
        causation_id: None,
        occurred_at: Utc::now().to_rfc3339(),
        payload: json!({ "order_id": order_id }).to_string(),
    };
    let mut tx = h.pool.begin().await.unwrap();
    handle_payment_refunded(&mut tx, &refund_event_1)
        .await
        .unwrap();
    // Replaying the same refund event is a no-op!
    handle_payment_refunded(&mut tx, &refund_event_1)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let w_part = loyalty_wallets::get_wallet(&h.pool, &est_id, &wallet.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(w_part.balance_points, 120 + 100 + 25);

    // Full refund (10000 of 10000): reverses remaining 100 main pts + 25 tier bonus pts -> back to 120!
    sqlx::query("UPDATE order_payments SET state = 'refunded', refunded_centavos = 10000 WHERE establishment_id = ? AND order_id = ?")
        .bind(&est_id)
        .bind(&order_id)
        .execute(&h.pool)
        .await
        .unwrap();
    let refund_event_2 = StoredEvent {
        seq: 3,
        event_id: Uuid::now_v7().to_string(),
        event_type: "PaymentRefunded".into(),
        event_version: 1,
        establishment_id: est_id.clone(),
        aggregate_type: "order_payment".into(),
        aggregate_id: order_id.clone(),
        correlation_id: Uuid::now_v7().to_string(),
        causation_id: None,
        occurred_at: Utc::now().to_rfc3339(),
        payload: json!({ "order_id": order_id }).to_string(),
    };
    let mut tx = h.pool.begin().await.unwrap();
    handle_payment_refunded(&mut tx, &refund_event_2)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let w_full = loyalty_wallets::get_wallet(&h.pool, &est_id, &wallet.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(w_full.balance_points, 120);

    // Check LGPD export includes loyalty wallet, tier, and entries with real label!
    let exported = customer_privacy::export(&h.pool, &est_id, &cust_id)
        .await
        .unwrap();
    let exported_json = serde_json::to_value(exported).unwrap();
    assert_eq!(exported_json["loyalty"]["wallet"]["balance_points"], 120);
    assert_eq!(exported_json["loyalty"]["tier"]["name_pt"], "Platina");
    let entries = exported_json["loyalty"]["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["label"] == "Bônus de nível Ouro"));

    // Late-processed outbox credits: order A (T-3h) and order B (T-2h) both processed at T.
    // Order B must still see A's credit (stamped at T) and earn the tier bonus!
    let late_cust = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Lia Atraso', '+5511966663333', datetime('now'), datetime('now'))",
    )
    .bind(&late_cust)
    .bind(&est_id)
    .execute(&h.pool)
    .await
    .unwrap();
    let late_wallet = ledger::enroll_wallet(&h.pool, &est_id, &late_cust, true)
        .await
        .unwrap();
    let ord_a = insert_completed_paid_order(&h.pool, &est_id, &late_cust, 10_000, 0).await;
    let ord_b = insert_completed_paid_order(&h.pool, &est_id, &late_cust, 10_000, 0).await;
    let ev_a = StoredEvent {
        seq: 10,
        event_id: Uuid::now_v7().to_string(),
        event_type: "OrderCompleted".into(),
        event_version: 1,
        establishment_id: est_id.clone(),
        aggregate_type: "order".into(),
        aggregate_id: ord_a.clone(),
        correlation_id: Uuid::now_v7().to_string(),
        causation_id: None,
        occurred_at: (Utc::now() - Duration::hours(3)).to_rfc3339(),
        payload: json!({ "order_id": ord_a }).to_string(),
    };
    let ev_b = StoredEvent {
        seq: 11,
        event_id: Uuid::now_v7().to_string(),
        event_type: "OrderCompleted".into(),
        event_version: 1,
        establishment_id: est_id.clone(),
        aggregate_type: "order".into(),
        aggregate_id: ord_b.clone(),
        correlation_id: Uuid::now_v7().to_string(),
        causation_id: None,
        occurred_at: (Utc::now() - Duration::hours(2)).to_rfc3339(),
        payload: json!({ "order_id": ord_b }).to_string(),
    };
    let mut tx = h.pool.begin().await.unwrap();
    evaluate_order_credit_with_catalog(&mut tx, &ev_a, &cat, Some("production"))
        .await
        .unwrap();
    evaluate_order_credit_with_catalog(&mut tx, &ev_b, &cat, Some("production"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let late_after = loyalty_wallets::get_wallet(&h.pool, &est_id, &late_wallet.id)
        .await
        .unwrap()
        .unwrap();
    // A: 200 pts (no prior points, campaign 2x). B: sees A (200 pts -> Platina 1.50x) -> 200 + 50 bonus!
    assert_eq!(late_after.balance_points, 200 + 200 + 50);

    // Expiring a tier bonus lot shows "Expiração do bônus de nível Platina", never "Estorno".
    let bonus_row = loyalty_growth::find_tier_bonus_for_order(&h.pool, &est_id, &ord_b)
        .await
        .unwrap()
        .unwrap();
    let exp_entry_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO loyalty_ledger_entries (
            id, establishment_id, wallet_id, seq, kind, points, idempotency_key,
            reverses_entry_id, reason, occurred_at
         ) VALUES (?, ?, ?, ?, 'expiration', ?, ?, ?, 'expiration', ?)",
    )
    .bind(&exp_entry_id)
    .bind(&est_id)
    .bind(&late_wallet.id)
    .bind(late_after.next_seq)
    .bind(-bonus_row.credited_points)
    .bind(format!("expiration:{}", bonus_row.entry_id))
    .bind(&bonus_row.entry_id)
    .bind(Utc::now().to_rfc3339())
    .execute(&h.pool)
    .await
    .unwrap();
    let exp_entries = loyalty_ledger::list_for_wallet(&h.pool, &est_id, &late_wallet.id, 10, 0)
        .await
        .unwrap();
    let exp_labels = growth_app::resolve_entry_labels(&h.pool, &est_id, &exp_entries, Locale::PtBr)
        .await
        .unwrap();
    assert!(
        exp_labels
            .iter()
            .any(|l| l == "Expiração do bônus de nível Platina")
    );
    assert!(
        !exp_labels
            .iter()
            .any(|l| l == "Estorno do bônus de nível Platina")
    );
}

#[tokio::test]
async fn birthday_card_consent_cooldown_concurrent_sweep_removal_and_erasure() {
    let h = harness(false).await;
    let cat = catalog().clone();
    commercial_catalog::sync_registry(&h.pool, &cat)
        .await
        .unwrap();
    let app = build_router(AppState::new(config(&h.dir, false), h.pool.clone()));

    let (est_owner, est_id) = owner(&h.pool, "loyalty-bday-a").await;
    grant_loyalty(&h.pool, &est_id, &est_owner.account.id).await;
    programs::save_program(
        &h.pool,
        SaveProgramInput {
            establishment_id: &est_id,
            points_per_real: 1,
            min_eligible_centavos: 0,
            expiration_days: 180,
            daily_manual_cap_points: 100_000,
            status: "active",
            actor_account_id: Some(&est_owner.account.id),
        },
    )
    .await
    .unwrap();
    growth_app::save_growth_settings(&h.pool, &est_id, 365, 75)
        .await
        .unwrap();

    let cust_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Bia Festa', '+5511977772222', datetime('now'), datetime('now'))",
    )
    .bind(&cust_id)
    .bind(&est_id)
    .execute(&h.pool)
    .await
    .unwrap();
    let wallet = ledger::enroll_wallet(&h.pool, &est_id, &cust_id, true)
        .await
        .unwrap();
    let issued = card_app::create_card_link(&h.pool, &est_id, &wallet.id, &est_owner.account.id)
        .await
        .unwrap();

    let now = Utc::now();
    let today_local = local_naive_for_tz(now, "America/Sao_Paulo").unwrap().date();

    // Saving on card without consent fails.
    assert!(
        growth_app::save_birthday_by_card(
            &h.pool,
            &cat,
            qrcardapio::application::entitlements::Enforcement::NotEnforced,
            &issued.raw_token,
            today_local.day().into(),
            today_local.month().into(),
            false,
            now
        )
        .await
        .is_err()
    );
    // Invalid date fails.
    assert!(
        growth_app::save_birthday_by_card(
            &h.pool,
            &cat,
            qrcardapio::application::entitlements::Enforcement::NotEnforced,
            &issued.raw_token,
            30,
            2,
            true,
            now
        )
        .await
        .is_err()
    );
    // When bonus is 0, card hides the save form and refuses saving on the server.
    growth_app::save_growth_settings(&h.pool, &est_id, 365, 0)
        .await
        .unwrap();
    let off_card_html = String::from_utf8(
        axum::body::to_bytes(
            tower::ServiceExt::oneshot(
                app.clone(),
                axum::http::Request::builder()
                    .uri(format!("/f/{}", issued.raw_token))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body(),
            usize::MAX,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    assert!(!off_card_html.contains("lcard-birthday-heading"));
    assert!(
        growth_app::save_birthday_by_card(
            &h.pool,
            &cat,
            qrcardapio::application::entitlements::Enforcement::NotEnforced,
            &issued.raw_token,
            today_local.day().into(),
            today_local.month().into(),
            true,
            now
        )
        .await
        .is_err()
    );
    growth_app::save_growth_settings(&h.pool, &est_id, 365, 75)
        .await
        .unwrap();

    // Valid save via card HTTP route redirects (PRG 303); double-click also succeeds (303).
    let save_body = format!(
        "action=save&birth_day={}&birth_month={}&consent=1",
        today_local.day(),
        today_local.month()
    );
    let res = tower::ServiceExt::oneshot(
        app.clone(),
        axum::http::Request::builder()
            .method("POST")
            .uri(format!("/f/{}/birthday", issued.raw_token))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ORIGIN, "https://menu.example.test")
            .body(axum::body::Body::from(save_body.clone()))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let replay_res = tower::ServiceExt::oneshot(
        app.clone(),
        axum::http::Request::builder()
            .method("POST")
            .uri(format!("/f/{}/birthday", issued.raw_token))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ORIGIN, "https://menu.example.test")
            .body(axum::body::Body::from(save_body))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(replay_res.status(), StatusCode::SEE_OTHER);

    // Cooldown (<30 days): sweep grants 0.
    assert_eq!(
        birthday_sweep::grant_due_birthdays(&h.pool, &cat, Some("production"), now)
            .await
            .unwrap(),
        0
    );

    // Board shows upcoming birthday inside the birthdays section specifically (today is in next 7 days).
    let board_html = String::from_utf8(
        axum::body::to_bytes(
            get(&app, &est_owner, "/dashboard/loyalty")
                .await
                .into_body(),
            usize::MAX,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    let bday_start = board_html.find("id=\"loyalty-birthdays-heading\"").unwrap();
    let bday_end = board_html[bday_start..].find("</section>").unwrap();
    let bday_section = &board_html[bday_start..bday_start + bday_end];
    assert!(bday_section.contains("Bia Festa"));

    // Age updated_at by 31 days; re-saving the same date as staff MUST NOT restart cooldown!
    let aged = (now - Duration::days(31)).to_rfc3339();
    sqlx::query("UPDATE loyalty_birthdays SET updated_at = ? WHERE wallet_id = ?")
        .bind(&aged)
        .bind(&wallet.id)
        .execute(&h.pool)
        .await
        .unwrap();
    growth_app::save_birthday_by_staff(
        &h.pool,
        &est_id,
        &wallet.id,
        today_local.day().into(),
        today_local.month().into(),
        true,
        &est_owner.account.id,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        loyalty_growth::get_birthday(&h.pool, &est_id, &wallet.id)
            .await
            .unwrap()
            .unwrap()
            .updated_at,
        aged
    );

    let barrier = std::sync::Arc::new(Barrier::new(2));
    let mut set = JoinSet::new();
    for _ in 0..2 {
        let pool = h.pool.clone();
        let cat = cat.clone();
        let barrier = barrier.clone();
        set.spawn(async move {
            barrier.wait().await;
            birthday_sweep::grant_due_birthdays(&pool, &cat, Some("production"), now)
                .await
                .unwrap()
        });
    }
    let mut total_granted = 0usize;
    while let Some(r) = set.join_next().await {
        total_granted += r.unwrap();
    }
    assert_eq!(total_granted, 1);

    let w_after = loyalty_wallets::get_wallet(&h.pool, &est_id, &wallet.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(w_after.balance_points, 75);

    // Card page shows "Bônus de aniversário" label and saved confirmation, NEVER the date itself.
    let card_html = String::from_utf8(
        axum::body::to_bytes(
            tower::ServiceExt::oneshot(
                app.clone(),
                axum::http::Request::builder()
                    .uri(format!("/f/{}?notice=birthday_saved", issued.raw_token))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body(),
            usize::MAX,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    assert!(card_html.contains("Bônus de aniversário"));
    assert!(card_html.contains("Sua data de aniversário está salva."));
    assert!(!card_html.contains(&format!(
        "lcard-pill-yellow\">{:02}/{:02}",
        today_local.day(),
        today_local.month()
    )));
    assert!(!card_html.contains("birthday_bonus"));

    // Customer removes date on card -> redirects (303) and deletes cleanly.
    assert_eq!(
        tower::ServiceExt::oneshot(
            app.clone(),
            axum::http::Request::builder()
                .method("POST")
                .uri(format!("/f/{}/birthday", issued.raw_token))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::ORIGIN, "https://menu.example.test")
                .body(axum::body::Body::from("action=remove"))
                .unwrap(),
        )
        .await
        .unwrap()
        .status(),
        StatusCode::SEE_OTHER
    );
    assert!(
        loyalty_growth::get_birthday(&h.pool, &est_id, &wallet.id)
            .await
            .unwrap()
            .is_none()
    );

    // Staff re-saves birthday, then LGPD erasure trigger deletes it even if run directly.
    growth_app::save_birthday_by_staff(
        &h.pool,
        &est_id,
        &wallet.id,
        15,
        5,
        true,
        &est_owner.account.id,
        now,
    )
    .await
    .unwrap();
    let exported = serde_json::to_value(
        customer_privacy::export(&h.pool, &est_id, &cust_id)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(exported["loyalty"]["birthday"]["day"], 15);
    assert_eq!(exported["loyalty"]["birthday"]["month"], 5);

    customer_privacy::erase(&h.pool, &est_id, &cust_id, &Utc::now().to_rfc3339())
        .await
        .unwrap();
    assert!(
        loyalty_growth::get_birthday(&h.pool, &est_id, &wallet.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        loyalty_ledger::list_for_wallet(&h.pool, &est_id, &wallet.id, 20, 0)
            .await
            .unwrap()
            .iter()
            .any(|e| e.kind == "forfeiture")
    );
}

#[tokio::test]
async fn birthday_sweep_and_board_use_establishment_timezone_near_midnight() {
    let h = harness(false).await;
    let cat = catalog().clone();
    commercial_catalog::sync_registry(&h.pool, &cat)
        .await
        .unwrap();
    let (est_owner, est_id) = owner(&h.pool, "loyalty-tz-rb").await;
    // Grant covers fixed test date 2026-12-28 regardless of real wall clock.
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'loyalty', 'internal_preview',
                   '2026-12-01', '2027-01-31', 'tz test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_id)
    .bind(&est_owner.account.id)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO commercial_settings (establishment_id, time_zone) VALUES (?, 'America/Rio_Branco')",
    )
    .bind(&est_id)
    .execute(&h.pool)
    .await
    .unwrap();
    programs::save_program(
        &h.pool,
        SaveProgramInput {
            establishment_id: &est_id,
            points_per_real: 1,
            min_eligible_centavos: 0,
            expiration_days: 180,
            daily_manual_cap_points: 100_000,
            status: "active",
            actor_account_id: Some(&est_owner.account.id),
        },
    )
    .await
    .unwrap();
    growth_app::save_growth_settings(&h.pool, &est_id, 365, 50)
        .await
        .unwrap();

    let cust_28 = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Acre 28', '+5568999991111', datetime('now'), datetime('now'))",
    )
    .bind(&cust_28)
    .bind(&est_id)
    .execute(&h.pool)
    .await
    .unwrap();
    let w28 = ledger::enroll_wallet(&h.pool, &est_id, &cust_28, true)
        .await
        .unwrap();
    let saved_at: DateTime<Utc> = "2026-11-01T12:00:00Z".parse().unwrap();
    growth_app::save_birthday_by_staff(
        &h.pool,
        &est_id,
        &w28.id,
        28,
        12,
        true,
        &est_owner.account.id,
        saved_at,
    )
    .await
    .unwrap();

    let cust_27 = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Acre 27', '+5568999992222', datetime('now'), datetime('now'))",
    )
    .bind(&cust_27)
    .bind(&est_id)
    .execute(&h.pool)
    .await
    .unwrap();
    let w27 = ledger::enroll_wallet(&h.pool, &est_id, &cust_27, true)
        .await
        .unwrap();
    growth_app::save_birthday_by_staff(
        &h.pool,
        &est_id,
        &w27.id,
        27,
        12,
        true,
        &est_owner.account.id,
        saved_at,
    )
    .await
    .unwrap();

    // 2026-12-28T03:00:00Z = 2026-12-27 22:00 in America/Rio_Branco (UTC-5),
    // already 2026-12-28 00:00 in America/Sao_Paulo and 03:00 in UTC.
    // Only the Dec 27 customer is due: a clock in UTC or São Paulo would grant Dec 28 instead.
    let before_midnight_rb: DateTime<Utc> = "2026-12-28T03:00:00Z".parse().unwrap();
    assert_eq!(
        birthday_sweep::grant_due_birthdays(&h.pool, &cat, Some("production"), before_midnight_rb)
            .await
            .unwrap(),
        1
    );
    let entries_of = async |wallet_id: &str| {
        loyalty_ledger::list_for_wallet(&h.pool, &est_id, wallet_id, 10, 0)
            .await
            .unwrap()
            .len()
    };
    assert_eq!(entries_of(&w27.id).await, 1);
    assert_eq!(entries_of(&w28.id).await, 0);
    let board_before = growth_app::upcoming_birthdays_for_board(
        &h.pool,
        &est_id,
        before_midnight_rb,
        "America/Rio_Branco",
    )
    .await
    .unwrap();
    assert!(board_before.iter().any(|b| b.customer_name == "Acre 27"));

    // 2026-12-28T05:00:00Z = 2026-12-28 00:00 in America/Rio_Branco -> granted now and Dec 27 drops off board!
    let at_midnight_rb: DateTime<Utc> = "2026-12-28T05:00:00Z".parse().unwrap();
    assert_eq!(
        birthday_sweep::grant_due_birthdays(&h.pool, &cat, Some("production"), at_midnight_rb)
            .await
            .unwrap(),
        1
    );
    assert_eq!(entries_of(&w27.id).await, 1);
    assert_eq!(entries_of(&w28.id).await, 1);
    let board_after = growth_app::upcoming_birthdays_for_board(
        &h.pool,
        &est_id,
        at_midnight_rb,
        "America/Rio_Branco",
    )
    .await
    .unwrap();
    assert!(!board_after.iter().any(|b| b.customer_name == "Acre 27"));
    assert!(board_after.iter().any(|b| b.customer_name == "Acre 28"));
}
