//! Integration tests for QR Loyalty campaign weekdays, tiers, tier bonuses,
//! proportional refund reversals, birthday bonuses, real statement labels, and LGPD export/erasure.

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
use qrcardapio::application::loyalty::card as card_app;
use qrcardapio::application::loyalty::consumers::{
    evaluate_order_credit_with_catalog, handle_payment_refunded,
};
use qrcardapio::application::loyalty::growth as growth_app;
use qrcardapio::application::loyalty::ledger::{self, ManualEntryInput, ManualEntryKind};
use qrcardapio::application::loyalty::programs::{self, SaveProgramInput};
use qrcardapio::domain::commercial::catalog;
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
                   date('now', '-1 day'), date('now', '+30 day'), 'loyalty growth test', ?, datetime('now'))",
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
         ) VALUES (?, ?, ?, date('now'), 1,
                   'delivery', 'delivery', 'storefront', 1, 'completed', 2,
                   ?, 0, 0, ?, ?, ?, ?, ?)",
    )
    .bind(&order_id)
    .bind(est_id)
    .bind(Uuid::new_v4().simple().to_string())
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

    // Cashier denied on growth/tiers even with invalid values.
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

    // Campaign weekdays: Tuesday only (weekday_1=1).
    assert_eq!(
        submit(
            &app,
            &est_owner,
            "/dashboard/loyalty/campaigns",
            "name=Terca+Dobro&kind=multiplier&multiplier_bps=20000&starts_on=2026-01-01&ends_on=2027-12-31&has_weekdays=1&weekday_1=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let campaigns = loyalty_programs::list_campaigns(&h.pool, &est_id)
        .await
        .unwrap();
    assert_eq!(campaigns.len(), 1);
    assert_eq!(campaigns[0].weekdays_mask, 2);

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

    // Order R$ 100,00 on a Tuesday (2026-12-29T15:00Z = Tue 12:00 BRT):
    // Campaign (2x) applies to main order_credit -> 200 pts.
    // Tier Ouro (1.50x) bonus applies to BASE points (100), NOT campaign -> 50 pts!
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
        occurred_at: "2026-12-29T15:00:00Z".into(),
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

    let now: DateTime<Utc> = "2026-12-27T15:00:00Z".parse().unwrap();
    let today_local = now.date_naive();

    // Saving on card without consent fails.
    assert!(
        growth_app::save_birthday_by_card(&h.pool, &issued.raw_token, 27, 12, false, now)
            .await
            .is_err()
    );
    // Invalid date fails.
    assert!(
        growth_app::save_birthday_by_card(&h.pool, &issued.raw_token, 30, 2, true, now)
            .await
            .is_err()
    );
    // Valid save via card HTTP route works.
    let res = tower::ServiceExt::oneshot(
        app.clone(),
        axum::http::Request::builder()
            .method("POST")
            .uri(format!("/f/{}/birthday", issued.raw_token))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ORIGIN, "https://menu.example.test")
            .body(axum::body::Body::from(format!(
                "action=save&birth_day={}&birth_month={}&consent=1",
                today_local.day(),
                today_local.month()
            )))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Cooldown (<30 days): sweep grants 0.
    assert_eq!(
        growth_app::grant_due_birthdays(&h.pool, &cat, Some("production"), now)
            .await
            .unwrap(),
        0
    );

    // Board shows upcoming birthday (today is in next 7 days).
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
    assert!(board_html.contains("Bia Festa"));

    // Age updated_at by 31 days -> two concurrent sweeps grant strictly ONCE (75 pts)!
    let aged = (now - Duration::days(31)).to_rfc3339();
    sqlx::query("UPDATE loyalty_birthdays SET updated_at = ? WHERE wallet_id = ?")
        .bind(&aged)
        .bind(&wallet.id)
        .execute(&h.pool)
        .await
        .unwrap();

    let barrier = std::sync::Arc::new(Barrier::new(2));
    let mut set = JoinSet::new();
    for _ in 0..2 {
        let pool = h.pool.clone();
        let cat = cat.clone();
        let barrier = barrier.clone();
        set.spawn(async move {
            barrier.wait().await;
            growth_app::grant_due_birthdays(&pool, &cat, Some("production"), now)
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

    // Card page shows "Bônus de aniversário" label and saved date.
    let card_html = String::from_utf8(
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
    assert!(card_html.contains("Bônus de aniversário"));
    assert!(!card_html.contains("birthday_bonus"));

    // Customer removes date on card -> deleted cleanly.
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
        StatusCode::OK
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
