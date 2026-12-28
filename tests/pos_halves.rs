//! Integration tests for half-and-half items in QR POS and QR Connect (ADR-029):
//! pricing rule, `pos.sale.v1` hash pinning, `pos.sale.v2` replay/mismatch on halves,
//! integer stock splitting (`q - q/2` and `q/2`) and cancellation reversal, invalid half error,
//! full-catalog half options independent of search filter, and Connect create/read/OpenAPI halves.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::connect::credentials::{IssueCredentialInput, issue_credential};
use qrcardapio::application::pos::{
    sale_cancellation::{CancelSaleInput, cancel_sale},
    sales::{self, RegisterSaleInput, SaleLineInput},
    sessions::{self, OpenSessionInput},
    setup as pos_setup, stock,
};
use qrcardapio::domain::commerce::catalog_options::ProductVariation;
use qrcardapio::domain::commerce::half_and_half::HalfAndHalfPricingRule;
use qrcardapio::domain::commerce::order::{CancelReason, OrderHalfSelection, OrderItemSelection};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::pos::DiscountInput;
use qrcardapio::domain::pos::tenders::{TenderInput, TenderMethod};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{product_half_and_half, product_variations};
use qrcardapio::infrastructure::security::PasswordService;
use support::*;

fn preview_catalog() -> CommercialCatalog {
    let mut cat = catalog().clone();
    for m in &mut cat.modules {
        if matches!(m.code.as_str(), "pos" | "connect") {
            m.lifecycle = Lifecycle::InternalPreview;
        }
    }
    cat
}

async fn setup() -> (TempDir, SqlitePool, Router, CommercialCatalog) {
    let dir = TempDir::new().unwrap();
    let cfg = config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let cat = preview_catalog();
    let app = build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat.clone()));
    (dir, pool, app, cat)
}

async fn grant(pool: &SqlitePool, est_id: &str, grantor_id: &str, module: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'pos halves test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(module)
    .bind(grantor_id)
    .execute(pool)
    .await
    .unwrap();
}

async fn body_text(res: axum::response::Response) -> String {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn seed_pizzas(pool: &SqlitePool, est_id: &str) {
    let now = Utc::now().to_rfc3339();
    for (cid, name) in [("c-pz", "Pizzas"), ("c-dr", "Bebidas")] {
        sqlx::query(
            "INSERT INTO categories (id, establishment_id, name, position, is_visible, created_at, updated_at)
             VALUES (?, ?, ?, 0, 1, ?, ?)",
        )
        .bind(cid)
        .bind(est_id)
        .bind(name)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    }
    for (pid, cid, name, price, half) in [
        ("p-cal", "c-pz", "Calabresa", 4000_i64, true),
        ("p-por", "c-pz", "Portuguesa", 4501_i64, true),
        ("p-mus", "c-pz", "Mussarela", 3800_i64, true),
        ("p-ref", "c-dr", "Refrigerante", 800_i64, false),
    ] {
        sqlx::query(
            "INSERT INTO products (id, establishment_id, category_id, name, price_centavos, is_available, is_visible, position, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, 1, 1, 0, ?, ?)",
        )
        .bind(pid)
        .bind(est_id)
        .bind(cid)
        .bind(name)
        .bind(price)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        if half {
            product_half_and_half::set_enabled(pool, est_id, pid, true, &now)
                .await
                .unwrap();
            product_variations::save(
                pool,
                est_id,
                pid,
                &ProductVariation {
                    id: format!("v-{pid}"),
                    name: "Grande".into(),
                    name_en: "Large".into(),
                    name_es: String::new(),
                    price_centavos: price,
                    is_available: true,
                    position: 0,
                },
                &now,
            )
            .await
            .unwrap();
        }
    }
}

#[tokio::test]
async fn pos_halves_pricing_v1_v2_hash_stock_split_and_search_independence() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_sess, est_id) = owner(&pool, "pos-halves-shop").await;
    grant(&pool, &est_id, &owner_sess.account.id, "pos").await;
    seed_pizzas(&pool, &est_id).await;
    product_half_and_half::set_pricing_rule_and_mark_dirty(
        &pool,
        &est_id,
        HalfAndHalfPricingRule::Average,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();

    let enf = qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV };
    pos_setup::upsert_operator(
        &pool,
        &cat,
        enf,
        &est_id,
        MemberRole::Owner,
        &owner_sess.account.id,
        "OP1",
    )
    .await
    .unwrap();
    let reg = pos_setup::create_register(&pool, &cat, enf, &est_id, MemberRole::Owner, "Balcão 1")
        .await
        .unwrap();
    let session = sessions::open_session(
        &pool,
        &cat,
        enf,
        OpenSessionInput {
            establishment_id: &est_id,
            actor_account_id: &owner_sess.account.id,
            actor_role: MemberRole::Owner,
            cash_register_id: &reg.id,
            opening_float_centavos: 0,
        },
    )
    .await
    .unwrap();

    // Link stock items to p-cal (10 units) and p-por (10 units).
    let s_cal = stock::create_item(
        &pool,
        &cat,
        enf,
        stock::CreateStockItemInput {
            establishment_id: &est_id,
            actor_role: MemberRole::Owner,
            actor_account_id: &owner_sess.account.id,
            product_id: Some("p-cal"),
            name: "Massa Cal",
            unit: "un",
            low_stock_threshold: 2,
            initial_units: 10,
        },
    )
    .await
    .unwrap();
    let s_por = stock::create_item(
        &pool,
        &cat,
        enf,
        stock::CreateStockItemInput {
            establishment_id: &est_id,
            actor_role: MemberRole::Owner,
            actor_account_id: &owner_sess.account.id,
            product_id: Some("p-por"),
            name: "Massa Por",
            unit: "un",
            low_stock_threshold: 2,
            initial_units: 10,
        },
    )
    .await
    .unwrap();

    let pw = PasswordService::new();

    // 1. Pin v1 hash for a sale WITHOUT halves!
    let plain_sale = sales::register_sale(
        &pool,
        &cat,
        enf,
        &pw,
        RegisterSaleInput {
            establishment_id: &est_id,
            establishment_name: "Pizzaria",
            cash_session_id: &session.id,
            actor_account_id: &owner_sess.account.id,
            actor_role: MemberRole::Owner,
            locale: Locale::PtBr,
            idempotency_key: "pos-plain-key",
            lines: vec![SaleLineInput {
                selection: OrderItemSelection {
                    product_id: "p-ref".into(),
                    variation_id: None,
                    quantity: 1,
                    addons: Vec::new(),
                    half: None,
                },
                discount: DiscountInput::None,
            }],
            order_discount: DiscountInput::None,
            discount_reason: "",
            approver_email: None,
            approver_password: None,
            tenders: vec![TenderInput {
                method: TenderMethod::Cash,
                amount_centavos: 800,
                tendered_centavos: Some(800),
            }],
            password_approval: false,
            offline_sold_at: None,
            complete_now: true,
        },
    )
    .await
    .unwrap();
    let expected_v1_payload = serde_json::to_string(&(
        "pos.sale.v1",
        &session.id,
        vec![(
            "p-ref",
            Option::<String>::None,
            1_i64,
            Vec::<(String, i64)>::new(),
            "none",
            0_i64,
        )],
        "none",
        0_i64,
        "",
        vec![("cash", 800_i64, 800_i64)],
        true,
    ))
    .unwrap();
    let stored_hash: String =
        sqlx::query_scalar("SELECT request_hash FROM pos_sale_requests WHERE order_id = ?")
            .bind(&plain_sale.order_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        stored_hash,
        qrcardapio::infrastructure::security::sha256_hex(&expected_v1_payload),
        "pos.sale.v1 hash must stay byte-identical when no line has a half"
    );

    // 2. Search text on /dashboard/pos keeps ALL half candidates in the dropdown!
    let filtered = body_text(get(&app, &owner_sess, "/dashboard/pos?q=Calabresa").await).await;
    assert!(filtered.contains("Portuguesa (Grande)"));
    assert!(filtered.contains("Mussarela (Grande)"));

    // 3. Invalid half (different category) returns pos.error.invalid_half.
    let bad_half = sales::register_sale(
        &pool,
        &cat,
        enf,
        &pw,
        RegisterSaleInput {
            establishment_id: &est_id,
            establishment_name: "Pizzaria",
            cash_session_id: &session.id,
            actor_account_id: &owner_sess.account.id,
            actor_role: MemberRole::Owner,
            locale: Locale::PtBr,
            idempotency_key: "pos-bad-half",
            lines: vec![SaleLineInput {
                selection: OrderItemSelection {
                    product_id: "p-cal".into(),
                    variation_id: Some("v-p-cal".into()),
                    quantity: 1,
                    addons: Vec::new(),
                    half: Some(OrderHalfSelection {
                        product_id: "p-ref".into(),
                        variation_id: None,
                    }),
                },
                discount: DiscountInput::None,
            }],
            order_discount: DiscountInput::None,
            discount_reason: "",
            approver_email: None,
            approver_password: None,
            tenders: vec![TenderInput {
                method: TenderMethod::Cash,
                amount_centavos: 4000,
                tendered_centavos: Some(4000),
            }],
            password_approval: false,
            offline_sold_at: None,
            complete_now: false,
        },
    )
    .await;
    assert_eq!(bad_half.err().unwrap().i18n_key(), "pos.error.invalid_half");

    // 4. Register half-and-half qty 3: avg(4000, 4501) = 4251 * 3 = 12753; stock splits 2 / 1!
    let half_sale = sales::register_sale(
        &pool,
        &cat,
        enf,
        &pw,
        RegisterSaleInput {
            establishment_id: &est_id,
            establishment_name: "Pizzaria",
            cash_session_id: &session.id,
            actor_account_id: &owner_sess.account.id,
            actor_role: MemberRole::Owner,
            locale: Locale::PtBr,
            idempotency_key: "pos-half-key",
            lines: vec![SaleLineInput {
                selection: OrderItemSelection {
                    product_id: "p-cal".into(),
                    variation_id: Some("v-p-cal".into()),
                    quantity: 3,
                    addons: Vec::new(),
                    half: Some(OrderHalfSelection {
                        product_id: "p-por".into(),
                        variation_id: Some("v-p-por".into()),
                    }),
                },
                discount: DiscountInput::None,
            }],
            order_discount: DiscountInput::None,
            discount_reason: "",
            approver_email: None,
            approver_password: None,
            tenders: vec![TenderInput {
                method: TenderMethod::Cash,
                amount_centavos: 12753,
                tendered_centavos: Some(12753),
            }],
            password_approval: false,
            offline_sold_at: None,
            complete_now: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(half_sale.total_centavos, 12753);

    // Same key, different second half -> pos.error.idempotency_mismatch!
    let mismatch = sales::register_sale(
        &pool,
        &cat,
        enf,
        &pw,
        RegisterSaleInput {
            establishment_id: &est_id,
            establishment_name: "Pizzaria",
            cash_session_id: &session.id,
            actor_account_id: &owner_sess.account.id,
            actor_role: MemberRole::Owner,
            locale: Locale::PtBr,
            idempotency_key: "pos-half-key",
            lines: vec![SaleLineInput {
                selection: OrderItemSelection {
                    product_id: "p-cal".into(),
                    variation_id: Some("v-p-cal".into()),
                    quantity: 3,
                    addons: Vec::new(),
                    half: Some(OrderHalfSelection {
                        product_id: "p-mus".into(),
                        variation_id: Some("v-p-mus".into()),
                    }),
                },
                discount: DiscountInput::None,
            }],
            order_discount: DiscountInput::None,
            discount_reason: "",
            approver_email: None,
            approver_password: None,
            tenders: vec![TenderInput {
                method: TenderMethod::Cash,
                amount_centavos: 12753,
                tendered_centavos: Some(12753),
            }],
            password_approval: false,
            offline_sold_at: None,
            complete_now: false,
        },
    )
    .await;
    assert_eq!(
        mismatch.err().unwrap().i18n_key(),
        "pos.error.idempotency_mismatch"
    );

    let bal_cal: i64 = sqlx::query_scalar("SELECT balance_units FROM pos_stock_items WHERE id = ?")
        .bind(&s_cal)
        .fetch_one(&pool)
        .await
        .unwrap();
    let bal_por: i64 = sqlx::query_scalar("SELECT balance_units FROM pos_stock_items WHERE id = ?")
        .bind(&s_por)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(bal_cal, 8, "first half deducts 3 - 3/2 = 2");
    assert_eq!(bal_por, 9, "second half deducts 3/2 = 1");

    // Cancel reverses both halves cleanly back to 10 / 10!
    cancel_sale(
        &pool,
        &cat,
        enf,
        CancelSaleInput {
            establishment_id: &est_id,
            order_id: &half_sale.order_id,
            actor_account_id: &owner_sess.account.id,
            actor_role: MemberRole::Owner,
            locale: Locale::PtBr,
            reason: CancelReason::Other,
            cash_session_id: Some(&session.id),
        },
    )
    .await
    .unwrap();
    let rev_cal: i64 = sqlx::query_scalar("SELECT balance_units FROM pos_stock_items WHERE id = ?")
        .bind(&s_cal)
        .fetch_one(&pool)
        .await
        .unwrap();
    let rev_por: i64 = sqlx::query_scalar("SELECT balance_units FROM pos_stock_items WHERE id = ?")
        .bind(&s_por)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((rev_cal, rev_por), (10, 10));
}

#[tokio::test]
async fn connect_external_order_accepts_reads_and_documents_halves() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_sess, est_id) = owner(&pool, "connect-halves").await;
    grant(&pool, &est_id, &owner_sess.account.id, "connect").await;
    seed_pizzas(&pool, &est_id).await;
    product_half_and_half::set_pricing_rule_and_mark_dirty(
        &pool,
        &est_id,
        HalfAndHalfPricingRule::Highest,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();

    let scopes = vec!["orders.read".to_owned(), "orders.write".to_owned()];
    let enf = qrcardapio::application::entitlements::Enforcement::Enforced { environment: ENV };
    let issued = issue_credential(
        &pool,
        &cat,
        enf,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        IssueCredentialInput {
            form_id: None,
            label: "ERP",
            scopes: &scopes,
            expires_on: None,
        },
        Utc::now(),
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", issued.plaintext_secret);

    let openapi_res = app
        .clone()
        .oneshot(
            Request::get("/api/v1/openapi.json")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(openapi_res.status(), StatusCode::OK);
    let openapi: Value = serde_json::from_str(&body_text(openapi_res).await).unwrap();
    assert!(
        openapi["paths"]["/api/v1/orders"]["post"]["requestBody"]["content"]["application/json"]
            ["schema"]["properties"]["lines"]["items"]["properties"]["half"]
            .is_object()
    );

    let create_res = app
        .clone()
        .oneshot(
            Request::post("/api/v1/orders")
                .header(header::AUTHORIZATION, &bearer)
                .header(header::CONTENT_TYPE, "application/json")
                .header("Idempotency-Key", "conn-half-1")
                .body(Body::from(
                    json!({
                        "external_reference": "EXT-HALF-1",
                        "fulfillment": "pickup",
                        "lines": [{
                            "product_id": "p-cal",
                            "variation_id": "v-p-cal",
                            "quantity": 1,
                            "half": { "product_id": "p-por", "variation_id": "v-p-por" }
                        }],
                        "payment": { "method": "cash" },
                        "expected_total_centavos": 4501
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let created: Value = serde_json::from_str(&body_text(create_res).await).unwrap();
    assert_eq!(created["total_centavos"], 4501);
    assert_eq!(created["items"][0]["halves"].as_array().unwrap().len(), 2);
    let order_id = created["id"].as_str().unwrap();

    let read_res = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/orders/{order_id}"))
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read_res.status(), StatusCode::OK);
    let read: Value = serde_json::from_str(&body_text(read_res).await).unwrap();
    assert_eq!(read["items"][0]["halves"][0]["product_id"], "p-cal");
    assert_eq!(read["items"][0]["halves"][1]["product_id"], "p-por");
    assert_eq!(read["items"][0]["halves"][1]["whole_price_centavos"], 4501);
}
