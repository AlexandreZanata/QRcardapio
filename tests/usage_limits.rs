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
use qrcardapio::application::establishments::{
    CreateEstablishmentInput, create_establishment, remove_logo, upload_logo,
};
use qrcardapio::application::menu_profile::upload_cover;
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product, delete_product, update_product,
};
use qrcardapio::application::ocr::extract_from_pasted_text;
use qrcardapio::application::subscription_expiry::emit_expired_subscriptions;
use qrcardapio::config::{Config, DbSynchronous, LogFormat};
use qrcardapio::domain::audit::AuditScope;
use qrcardapio::domain::commercial::catalog;
use qrcardapio::domain::establishment::Establishment;
use qrcardapio::domain::publication::MediaKind;
use qrcardapio::domain::usage::{MEDIA_LIMIT_BYTES, OCR_PAGES_PER_MONTH, ocr_month_bounds_rfc3339};
use qrcardapio::error::{AppError, AppResult};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{find_product_for_est, usage};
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

/// A photo whose stored size grows with `side`. Another `shade` gives another file name.
fn photo(side: u32, shade: u8) -> Vec<u8> {
    let mut img = image::RgbaImage::new(side, side);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([shade, (x * 37 % 255) as u8, (y * 53 % 255) as u8, 255]);
    }
    let mut out = Vec::new();
    PngEncoder::new(Cursor::new(&mut out))
        .write_image(&img, side, side, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn dish<'a>(category_id: &'a str, name: &'a str) -> ProductInput<'a> {
    ProductInput {
        category_id,
        name,
        name_en: "",
        name_es: "",
        description: "",
        description_en: "",
        description_es: "",
        price_raw: "10,00",
        is_available: true,
        is_visible: true,
    }
}

struct Shop {
    _dir: TempDir,
    cfg: Config,
    pool: sqlx::SqlitePool,
    assets: AssetProcessor,
    est: Establishment,
    category_id: String,
    session: String,
}

impl Shop {
    async fn open(slug: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let cfg = test_config(&dir);
        let pool = init_pool(&cfg).await.unwrap();
        let assets = AssetProcessor::new(cfg.media_dir());
        let owner = register_owner(
            &pool,
            &PasswordService::new(),
            &format!("{slug}@example.com"),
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
                slug,
                description: "",
                accent_color: "#263BE8",
            },
        )
        .await
        .unwrap();
        let category = create_category(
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
        // One large image that fills the storage as far as a test needs.
        sqlx::query(
            "INSERT INTO media_assets (id, establishment_id, kind, content_hash, mime_type, width, height, byte_size, filename_large, filename_thumb, created_at)
             VALUES ('filler', ?, 'product_image', 'aaaaaaaaaaaaaaaa', 'image/jpeg', 800, 600, 1, 'filler_800.jpg', 'filler_400.jpg', '2026-12-01T00:00:00+00:00')",
        )
        .bind(&est.id)
        .execute(&pool)
        .await
        .unwrap();
        Self {
            _dir: dir,
            cfg,
            pool,
            assets,
            est,
            category_id: category.id,
            session: owner.raw_session_token,
        }
    }

    /// Sets the filler so that exactly `bytes` are left (negative: above the limit).
    async fn leave(&self, bytes: i64) {
        sqlx::query(
            "UPDATE media_assets SET byte_size = ?1 - (
                 SELECT COALESCE(SUM(byte_size), 0) FROM media_assets
                 WHERE establishment_id = ?2 AND id <> 'filler'
             ) WHERE id = 'filler'",
        )
        .bind(MEDIA_LIMIT_BYTES - bytes)
        .bind(&self.est.id)
        .execute(&self.pool)
        .await
        .unwrap();
        let used = usage::media_bytes_used(&self.pool, &self.est.id)
            .await
            .unwrap();
        assert_eq!(MEDIA_LIMIT_BYTES - used, bytes);
    }

    /// The images that the database counts and the files on the disk.
    async fn stored(&self) -> (Vec<String>, Vec<String>) {
        let rows = sqlx::query_scalar(
            "SELECT id FROM media_assets WHERE establishment_id = ? AND id <> 'filler' ORDER BY id",
        )
        .bind(&self.est.id)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        let mut files: Vec<String> = std::fs::read_dir(self.cfg.media_dir().join(&self.est.id))
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap())
                    .filter(|entry| entry.file_type().unwrap().is_file())
                    .map(|entry| entry.file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        (rows, files)
    }

    async fn size_of(&self, bytes: Vec<u8>) -> i64 {
        self.assets
            .process_and_store("size-probe", MediaKind::ProductImage, bytes)
            .await
            .unwrap()
            .0
            .byte_size
    }

    async fn page(&self, path: &str) -> String {
        let response = build_router(AppState::new(self.cfg.clone(), self.pool.clone()))
            .oneshot(
                Request::get(path)
                    .header(header::COOKIE, format!("qr_session={}", self.session))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }
}

fn is_storage_refusal<T: std::fmt::Debug>(result: &AppResult<T>) -> bool {
    matches!(
        result,
        Err(AppError::Validation("settings.storage_limit_reached"))
    )
}

#[tokio::test]
async fn a_photo_refused_at_the_storage_limit_leaves_no_file_and_no_row() {
    let shop = Shop::open("limite").await;
    let (first, second) = (photo(64, 10), photo(64, 200));
    let largest = shop
        .size_of(first.clone())
        .await
        .max(shop.size_of(second.clone()).await);

    // Two photos at the same time and room for only one of them.
    shop.leave(largest).await;
    let (a, b) = tokio::join!(
        create_product(
            &shop.pool,
            &shop.assets,
            &shop.est.id,
            dish(&shop.category_id, "A"),
            Some(first),
        ),
        create_product(
            &shop.pool,
            &shop.assets,
            &shop.est.id,
            dish(&shop.category_id, "B"),
            Some(second),
        ),
    );
    let results = [a, b];
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(results.iter().filter(|r| is_storage_refusal(r)).count(), 1);
    let after_race = shop.stored().await;
    assert_eq!((after_race.0.len(), after_race.1.len()), (1, 2));

    // A few bytes are left: the check before the work passes and the exact one refuses.
    shop.leave(5).await;
    let refused = create_product(
        &shop.pool,
        &shop.assets,
        &shop.est.id,
        dish(&shop.category_id, "C"),
        Some(photo(64, 90)),
    )
    .await;
    assert!(is_storage_refusal(&refused), "{refused:?}");
    let scope = AuditScope::system(&shop.est.id);
    let refused = upload_cover(&shop.pool, &shop.assets, scope, photo(300, 90)).await;
    assert!(is_storage_refusal(&refused), "{refused:?}");
    let refused = upload_logo(&shop.pool, &shop.assets, &shop.est, photo(64, 91), None).await;
    assert!(is_storage_refusal(&refused), "{refused:?}");
    assert_eq!(shop.stored().await, after_race);
}

#[tokio::test]
async fn above_the_storage_limit_only_a_smaller_photo_takes_the_place_of_another() {
    let shop = Shop::open("troca").await;
    let product = create_product(
        &shop.pool,
        &shop.assets,
        &shop.est.id,
        dish(&shop.category_id, "A"),
        Some(photo(200, 10)),
    )
    .await
    .unwrap();
    shop.leave(-1000).await;
    let replace = |bytes: Vec<u8>| {
        update_product(
            &shop.pool,
            &shop.assets,
            &shop.est.id,
            &product.id,
            dish(&shop.category_id, "A"),
            Some(bytes),
            false,
        )
    };
    let before = shop.stored().await;
    let larger = replace(photo(400, 20)).await;
    assert!(is_storage_refusal(&larger), "{larger:?}");
    assert_eq!(shop.stored().await, before);

    replace(photo(32, 30)).await.unwrap();
    let after = shop.stored().await;
    assert_eq!((after.0.len(), after.1.len()), (1, 2));
    assert_ne!(after, before);
}

#[tokio::test]
async fn photos_replaced_at_the_same_time_leave_only_the_one_that_is_shown() {
    let shop = Shop::open("clique-duplo").await;
    let product = create_product(
        &shop.pool,
        &shop.assets,
        &shop.est.id,
        dish(&shop.category_id, "A"),
        Some(photo(64, 10)),
    )
    .await
    .unwrap();
    let replace = |shade: u8| {
        update_product(
            &shop.pool,
            &shop.assets,
            &shop.est.id,
            &product.id,
            dish(&shop.category_id, "A"),
            Some(photo(64, shade)),
            false,
        )
    };
    let (a, b) = tokio::join!(replace(20), replace(30));
    a.unwrap();
    b.unwrap();
    let shown = find_product_for_est(&shop.pool, &shop.est.id, &product.id)
        .await
        .unwrap()
        .unwrap()
        .image_asset_id
        .unwrap();
    let (rows, files) = shop.stored().await;
    assert_eq!(rows, [shown]);
    assert_eq!(files.len(), 2);

    // The same for the logo: both requests start from a page without a logo.
    let logo = |shade: u8| upload_logo(&shop.pool, &shop.assets, &shop.est, photo(64, shade), None);
    let (a, b) = tokio::join!(logo(40), logo(50));
    a.unwrap();
    b.unwrap();
    let (rows, files) = shop.stored().await;
    assert_eq!((rows.len(), files.len()), (2, 4));

    delete_product(&shop.pool, &shop.assets, &shop.est.id, &product.id)
        .await
        .unwrap();
    remove_logo(&shop.pool, &shop.assets, &shop.est, None)
        .await
        .unwrap();
    assert_eq!(shop.stored().await, (Vec::new(), Vec::new()));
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

#[tokio::test]
async fn a_live_subscription_is_not_expired_on_the_day_of_its_renewal_payment() {
    let shop = Shop::open("renova").await;
    let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
    let enforced = Enforcement::Enforced {
        environment: "sandbox",
    };
    assert_eq!(catalog().payment_grace_days, 0);
    // Both end on 2026-12-18: one renews on that day, the other was cancelled.
    for (id, status) in [("renews", "active"), ("cancelled", "inactive")] {
        let paid_on = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
        seed_contract(&shop.pool, &shop.est.id, id, id, paid_on, day(18), status).await;
    }
    let emit = |today: NaiveDate| {
        let pool = shop.pool.clone();
        async move {
            emit_expired_subscriptions(&pool, catalog(), enforced, today)
                .await
                .unwrap();
            sqlx::query_scalar::<_, String>(
                "SELECT aggregate_id FROM domain_events
                 WHERE event_type = 'SubscriptionExpired' ORDER BY aggregate_id",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(emit(day(18)).await, ["cancelled"]);
    assert_eq!(emit(day(19)).await, ["cancelled", "renews"]);

    // The window of 7 days starts after the wait, so its last day still finds the contract.
    sqlx::query("DELETE FROM domain_events")
        .execute(&shop.pool)
        .await
        .unwrap();
    assert_eq!(emit(day(25)).await, ["renews"]);
}

#[tokio::test]
async fn the_meters_warn_from_80_percent_and_say_when_the_limit_is_reached() {
    const PHOTOS_WARN: &str = "Você passou de 80% do limite de fotos.";
    const PHOTOS_FULL: &str = "Limite de fotos atingido.";
    const PAGES_WARN: &str = "Você passou de 80% das páginas de leitura";
    const PAGES_FULL: &str = "Limite mensal atingido para fotos e PDFs escaneados.";
    let shop = Shop::open("medidores").await;
    let read_pages = |pages: i64| {
        let pool = shop.pool.clone();
        let est = shop.est.id.clone();
        async move {
            sqlx::query("DELETE FROM ocr_imports")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO ocr_imports (id, establishment_id, source_filename, source_kind, status, page_count, parsed_json, created_at)
                 VALUES ('scan', ?, 'menu.pdf', 'pdf_ocr', 'review', ?, '{}', ?)",
            )
            .bind(est)
            .bind(pages)
            .bind(Utc::now().to_rfc3339())
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let told = |page: &str| {
        [PHOTOS_WARN, PHOTOS_FULL, PAGES_WARN, PAGES_FULL].map(|text| page.contains(text))
    };
    const MB: i64 = 1024 * 1024;

    shop.leave(100 * MB + MB / 2).await;
    read_pages(47).await;
    let page = shop.page("/dashboard/settings").await;
    assert_eq!(told(&page), [false; 4]);
    // The value changes its language with the page: decimal mark, words and unit.
    assert!(page.contains(
        "data-i18n-text-pt=\"399,5 MB de 500 MB (79%)\" data-i18n-text-en=\"399.5 MB of 500 MB (79%)\""
    ));
    assert!(page.contains(">47 de 60 páginas (78%)</span>"));

    shop.leave(100 * MB).await;
    read_pages(48).await;
    let page = shop.page("/dashboard/settings").await;
    assert_eq!(told(&page), [true, false, true, false]);

    shop.leave(0).await;
    read_pages(OCR_PAGES_PER_MONTH).await;
    let page = shop.page("/dashboard/settings").await;
    assert_eq!(told(&page), [false, true, false, true]);
    assert!(page.contains(">60 de 60 páginas (100%)</span>"));

    let import_page = shop.page("/dashboard/ocr").await;
    assert_eq!(told(&import_page), [false, false, false, true]);
    // The upload comes first; the meter stands inside its card.
    let meter = import_page.find("settings-meter").unwrap();
    assert!(import_page.find("name=\"menu_file\"").unwrap() < meter);
}
