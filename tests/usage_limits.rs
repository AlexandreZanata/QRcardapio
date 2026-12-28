use std::io::Cursor;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, NaiveDate, Utc};
use image::{ImageEncoder, codecs::png::PngEncoder};
use sqlx::Row;
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::register_owner;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::establishments::{CreateEstablishmentInput, create_establishment};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product,
};
use qrcardapio::application::ocr::extract_from_pasted_text;
use qrcardapio::application::subscription_expiry::emit_expired_subscriptions;
use qrcardapio::config::{Config, DbSynchronous, LogFormat};
use qrcardapio::domain::commercial::catalog;
use qrcardapio::domain::publication::{MediaAsset, MediaKind};
use qrcardapio::domain::usage::{MEDIA_LIMIT_BYTES, OCR_PAGES_PER_MONTH, ocr_month_bounds_rfc3339};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{insert_media_asset_within_limit, usage};
use qrcardapio::infrastructure::security::PasswordService;

fn test_config(dir: &TempDir) -> Config {
    Config {
        payments: Default::default(),
        asaas: None,
        mcp_enabled: false,
        connect_webhook_key: None,
        custom_domain_ipv4: None,
        google: None,
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        public_base_url: "https://qrcardapio.com.br".into(),
        data_dir: dir.path().join("data"),
        static_dir: dir.path().join("static"),
        db_max_connections: 4,
        db_synchronous: DbSynchronous::Full,
        cookie_secure: false,
        trust_proxy: false,
        log_format: LogFormat::Pretty,
        log_level: "warn".into(),
    }
}

fn png_bytes() -> Vec<u8> {
    let mut img = image::RgbaImage::new(64, 64);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([80, (x % 255) as u8, (y % 255) as u8, 255]);
    }
    let mut out = Vec::new();
    PngEncoder::new(Cursor::new(&mut out))
        .write_image(&img, 64, 64, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

#[tokio::test]
async fn storage_limit_enforces_atomically_and_allows_smaller_replacement_when_over_limit() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let passwords = PasswordService::new();

    let owner = register_owner(
        &pool,
        &passwords,
        "quota@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let est = create_establishment(
        &pool,
        &owner.account.id,
        CreateEstablishmentInput {
            name: "Quota Bistro",
            slug: "quota-bistro",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    let cat = create_category(
        &pool,
        &est.id,
        CategoryInput {
            name: "Pratos",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            is_visible: true,
        },
    )
    .await
    .unwrap();

    // Seed storage right below 500 MB (leaving 1000 bytes).
    sqlx::query(
        "INSERT INTO media_assets (id, establishment_id, kind, content_hash, mime_type, width, height, byte_size, filename_large, filename_thumb, created_at)
         VALUES ('seed-big', ?, 'product_image', 'aaaaaaaaaaaaaaaa', 'image/jpeg', 800, 600, ?, 'seed_800.jpg', 'seed_400.jpg', '2026-12-01T00:00:00+00:00')",
    )
    .bind(&est.id)
    .bind(MEDIA_LIMIT_BYTES - 1000)
    .execute(&pool)
    .await
    .unwrap();

    // Two concurrent inserts of 800 bytes: only ONE can fit.
    let mk = |id: &str| MediaAsset {
        id: id.into(),
        establishment_id: est.id.clone(),
        kind: MediaKind::ProductImage,
        content_hash: id.into(),
        mime_type: "image/jpeg".into(),
        width: 100,
        height: 100,
        byte_size: 800,
        filename_large: format!("{id}_800.jpg"),
        filename_thumb: format!("{id}_400.jpg"),
        created_at: "2026-12-01T00:00:00+00:00".into(),
    };
    let a1 = mk("race-1");
    let a2 = mk("race-2");
    let (r1, r2) = tokio::join!(
        insert_media_asset_within_limit(&pool, &a1, 0),
        insert_media_asset_within_limit(&pool, &a2, 0),
    );
    assert_eq!(usize::from(r1.is_ok()) + usize::from(r2.is_ok()), 1);

    // Push tenant above the limit: new product with photo is refused, no extra file left.
    sqlx::query("UPDATE media_assets SET byte_size = ? WHERE id = 'seed-big'")
        .bind(MEDIA_LIMIT_BYTES + 1000)
        .execute(&pool)
        .await
        .unwrap();
    let refused = create_product(
        &pool,
        &assets,
        &est.id,
        ProductInput {
            category_id: &cat.id,
            name: "Bloqueado",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "10,00",
            is_available: true,
            is_visible: true,
        },
        Some(png_bytes()),
    )
    .await;
    assert!(refused.is_err());

    // Smaller replacement is still allowed even above the limit.
    let smaller = mk("smaller");
    insert_media_asset_within_limit(&pool, &smaller, 5000)
        .await
        .unwrap();

    // Settings page renders the storage meter and warning at 80%+.
    let app = build_router(AppState::new(cfg, pool.clone()));
    let settings_resp = app
        .oneshot(
            Request::get("/dashboard/settings")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner.raw_session_token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(settings_resp.status(), StatusCode::OK);
    let body = String::from_utf8(
        to_bytes(settings_resp.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("<progress"));
    assert!(body.contains("settings-usage"));
}

#[tokio::test]
async fn ocr_counts_only_scanned_kinds_per_utc_minus_3_month_and_sums_use_indexes() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let passwords = PasswordService::new();

    let owner = register_owner(
        &pool,
        &passwords,
        "ocrq@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let est = create_establishment(
        &pool,
        &owner.account.id,
        CreateEstablishmentInput {
            name: "OCR Bistro",
            slug: "ocr-bistro",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    let other_owner = register_owner(
        &pool,
        &passwords,
        "ocrq2@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let other_est = create_establishment(
        &pool,
        &other_owner.account.id,
        CreateEstablishmentInput {
            name: "Other Bistro",
            slug: "other-bistro",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();

    // 2027-01-01T02:30:00+00:00 is still December 2026 in UTC-3.
    let dec_late: DateTime<Utc> = "2027-01-01T02:30:00+00:00".parse().unwrap();
    let jan_early: DateTime<Utc> = "2027-01-01T03:00:01+00:00".parse().unwrap();
    let insert = |id: &str, est_id: &str, kind: &str, pages: i64, at: &str| {
        sqlx::query(
            "INSERT INTO ocr_imports (id, establishment_id, source_filename, source_kind, status, page_count, raw_text, parsed_json, warnings_json, created_at)
             VALUES (?, ?, 'f.pdf', ?, 'review', ?, '', '{}', '[]', ?)",
        )
        .bind(id)
        .bind(est_id)
        .bind(kind)
        .bind(pages)
        .bind(at)
        .execute(&pool)
    };
    insert(
        "i1",
        &est.id,
        "pdf_ocr",
        OCR_PAGES_PER_MONTH,
        &dec_late.to_rfc3339(),
    )
    .await
    .unwrap();
    insert("i2", &est.id, "pdf_text", 50, &dec_late.to_rfc3339())
        .await
        .unwrap();
    insert("i3", &other_est.id, "image", 40, &dec_late.to_rfc3339())
        .await
        .unwrap();

    let (dec_used, _) = usage::ocr_pages_used_in_month(&pool, &est.id, dec_late)
        .await
        .unwrap();
    assert_eq!(dec_used, OCR_PAGES_PER_MONTH);
    let (jan_used, _) = usage::ocr_pages_used_in_month(&pool, &est.id, jan_early)
        .await
        .unwrap();
    assert_eq!(jan_used, 0);

    // Pasted text stays free even at the monthly limit.
    let pasted = extract_from_pasted_text(&pool, &est.id, "Pizza 40,00", Locale::PtBr)
        .await
        .unwrap();
    assert_eq!(pasted.page_count, 1);

    // Both sum queries must use SEARCH on an index (no table SCAN).
    let (start, end, _) = ocr_month_bounds_rfc3339(dec_late);
    let media_plan: String = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT COALESCE(SUM(byte_size), 0) FROM media_assets WHERE establishment_id = ?",
    )
    .bind(&est.id)
    .fetch_all(&pool)
    .await
    .unwrap()
    .iter()
    .map(|r| r.get::<String, _>("detail"))
    .collect::<Vec<_>>()
    .join(" | ");
    assert!(
        media_plan.contains("SEARCH") && !media_plan.contains("SCAN"),
        "{media_plan}"
    );

    let ocr_plan: String = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT COALESCE(SUM(page_count), 0) FROM ocr_imports
         WHERE establishment_id = ? AND created_at >= ? AND created_at < ? AND source_kind IN ('image', 'pdf_ocr')",
    )
    .bind(&est.id)
    .bind(&start)
    .bind(&end)
    .fetch_all(&pool)
    .await
    .unwrap()
    .iter()
    .map(|r| r.get::<String, _>("detail"))
    .collect::<Vec<_>>()
    .join(" | ");
    assert!(
        ocr_plan.contains("SEARCH") && !ocr_plan.contains("SCAN"),
        "{ocr_plan}"
    );
}

async fn seed_contract(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    ref_id: &str,
    contract_id: &str,
    due: NaiveDate,
    ends_on: NaiveDate,
    status: &str,
) {
    let pay_id = format!("pay-{contract_id}");
    let sub_id = format!("sub-{contract_id}");
    let checkout_status = if status == "active" { "paid" } else { "closed" };
    sqlx::query(
        "INSERT INTO billing_checkouts (reference, environment, establishment_id, checkout_id, checkout_status, subscription_id, subscription_status, plan_months, price_centavos, created_at)
         VALUES (?, 'sandbox', ?, ?, ?, ?, ?, 1, 2990, '2026-11-01T00:00:00Z')",
    )
    .bind(ref_id)
    .bind(est_id)
    .bind(format!("chk-{contract_id}"))
    .bind(checkout_status)
    .bind(&sub_id)
    .bind(status)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO billing_payments (environment, payment_id, subscription_id, due_date, event_at, event_priority, confirmed_centavos, settled_centavos)
         VALUES ('sandbox', ?, ?, ?, '2026-11-01T00:00:00Z', 1, 2990, 2990)",
    )
    .bind(&pay_id)
    .bind(&sub_id)
    .bind(due.to_string())
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO commercial_contracts (id, environment, establishment_id, billing_reference, origin, cycle_code, cycle_months, cycle_discount_bps, currency, list_total_centavos, total_centavos, affiliate_eligible_centavos, activated_at, created_at)
         VALUES (?, 'sandbox', ?, ?, 'checkout', 'monthly', 1, 0, 'BRL', 2990, 2990, 2990, '2026-11-01T00:00:00Z', '2026-11-01T00:00:00Z')",
    )
    .bind(contract_id)
    .bind(est_id)
    .bind(ref_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO commercial_contract_items (contract_id, line_no, offer_kind, offer_code, offer_version, monthly_price_centavos, list_price_centavos, discount_bps, price_centavos, affiliate_eligible)
         VALUES (?, 1, 'module', 'menu', 1, 2990, 2990, 0, 2990, 1)",
    )
    .bind(contract_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO commercial_contract_capabilities (contract_id, line_no, offer_code, capability)
         VALUES (?, 1, 'menu', 'menu.publish')",
    )
    .bind(contract_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO billing_payment_contracts (environment, payment_id, establishment_id, subscription_id, contract_id, change_id, expected_centavos, plan_months, starts_on, ends_on, is_proration, recorded_at)
         VALUES ('sandbox', ?, ?, ?, ?, NULL, 2990, 1, ?, ?, 0, '2026-11-01T00:00:00Z')",
    )
    .bind(&pay_id)
    .bind(est_id)
    .bind(&sub_id)
    .bind(contract_id)
    .bind(due.to_string())
    .bind(ends_on.to_string())
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn subscription_expired_emits_once_respects_grace_supersessions_refunds_and_window() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let passwords = PasswordService::new();

    let owner = register_owner(
        &pool,
        &passwords,
        "exp@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let est = create_establishment(
        &pool,
        &owner.account.id,
        CreateEstablishmentInput {
            name: "Exp Bistro",
            slug: "exp-bistro",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();

    // k-ended: due 2026-11-18 -> ends_on 2026-12-18 (within 7 days of 2026-12-20).
    let d_ended = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
    let d_end = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
    seed_contract(
        &pool,
        &est.id,
        "ref-ended",
        "k-ended",
        d_ended,
        d_end,
        "inactive",
    )
    .await;

    // k-old: due 2026-11-10 -> ends_on 2026-12-10 (> 7 days before 2026-12-20).
    seed_contract(
        &pool,
        &est.id,
        "ref-old",
        "k-old",
        NaiveDate::from_ymd_opt(2026, 11, 10).unwrap(),
        NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
        "inactive",
    )
    .await;

    // Upgrade case: k-superseded ends 2026-12-18, replaced by k-new whose period ALSO ends 2026-12-18!
    seed_contract(
        &pool,
        &est.id,
        "ref-sup",
        "k-superseded",
        d_ended,
        d_end,
        "inactive",
    )
    .await;
    seed_contract(
        &pool, &est.id, "ref-new", "k-new", d_ended, d_end, "inactive",
    )
    .await;
    sqlx::query(
        "INSERT INTO commercial_contract_supersessions (contract_id, supersedes_contract_id, created_at)
         VALUES ('k-new', 'k-superseded', '2026-12-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();

    let today = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
    // NotEnforced emits 0.
    assert_eq!(
        emit_expired_subscriptions(&pool, catalog(), Enforcement::NotEnforced, today)
            .await
            .unwrap(),
        0
    );

    let enforced = Enforcement::Enforced {
        environment: "sandbox",
    };
    let emitted = emit_expired_subscriptions(&pool, catalog(), enforced, today)
        .await
        .unwrap();
    assert_eq!(emitted, 2); // k-ended and k-new only (k-superseded skipped, k-old too old).

    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT aggregate_id FROM domain_events WHERE event_type = 'SubscriptionExpired' ORDER BY aggregate_id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(ids, vec!["k-ended".to_string(), "k-new".to_string()]);

    // Second run emits 0.
    assert_eq!(
        emit_expired_subscriptions(&pool, catalog(), enforced, today)
            .await
            .unwrap(),
        0
    );

    // Refund moving end date backward does NOT emit a second event for k-ended.
    sqlx::query(
        "INSERT INTO billing_payments (environment, payment_id, subscription_id, due_date, event_at, event_priority, confirmed_centavos, settled_centavos)
         VALUES ('sandbox', 'pay-k-ended-earlier', 'sub-k-ended', '2026-10-18', '2026-10-18T00:00:00Z', 1, 2990, 2990)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO billing_payment_contracts (environment, payment_id, establishment_id, subscription_id, contract_id, change_id, expected_centavos, plan_months, starts_on, ends_on, is_proration, recorded_at)
         VALUES ('sandbox', 'pay-k-ended-earlier', ?, 'sub-k-ended', 'k-ended', NULL, 2990, 1, '2026-10-18', '2026-11-18', 0, '2026-10-18T00:00:00Z')",
    )
    .bind(&est.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE billing_payments SET confirmed_centavos = NULL WHERE payment_id = 'pay-k-ended'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        emit_expired_subscriptions(&pool, catalog(), enforced, today)
            .await
            .unwrap(),
        0
    );

    // Renewing contract respects custom payment_grace_days (0 emitted during grace, 1 after grace).
    seed_contract(
        &pool,
        &est.id,
        "ref-grace",
        "k-grace",
        NaiveDate::from_ymd_opt(2026, 11, 18).unwrap(),
        NaiveDate::from_ymd_opt(2026, 12, 18).unwrap(),
        "active",
    )
    .await;
    let mut grace_catalog = catalog().clone();
    grace_catalog.payment_grace_days = 10;
    assert_eq!(
        emit_expired_subscriptions(&pool, &grace_catalog, enforced, today)
            .await
            .unwrap(),
        0
    );
    let after_grace = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
    assert_eq!(
        emit_expired_subscriptions(&pool, &grace_catalog, enforced, after_grace)
            .await
            .unwrap(),
        1
    );
}
