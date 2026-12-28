use std::io::Cursor;
use std::time::Instant;

use image::{ImageEncoder, codecs::png::PngEncoder};
use tempfile::TempDir;

use qrcardapio::application::auth::register_owner;
use qrcardapio::application::delivery::publishing as delivery_pub;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::establishments::{CreateEstablishmentInput, create_establishment};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product, delete_product, update_product,
};
use qrcardapio::application::publishing::{
    PublishLocks, publish_establishment, publish_establishment_with_canonical, republish_all,
    republish_report, unpublish_establishment,
};
use qrcardapio::config::{Config, DbSynchronous, LogFormat};
use qrcardapio::domain::commercial::catalog;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::find_establishment_by_id;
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

fn png_bytes(shade: u8) -> Vec<u8> {
    let mut img = image::RgbaImage::new(120, 120);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([shade, (x % 255) as u8, (y % 255) as u8, 255]);
    }
    let mut out = Vec::new();
    PngEncoder::new(Cursor::new(&mut out))
        .write_image(&img, 120, 120, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

async fn setup_menu(
    pool: &sqlx::SqlitePool,
    assets: &AssetProcessor,
    email: &str,
    slug: &str,
    product_name: &str,
    with_photo: bool,
) -> (String, String, String) {
    let passwords = PasswordService::new();
    let owner = register_owner(
        pool,
        &passwords,
        email,
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let est = create_establishment(
        pool,
        &owner.account.id,
        CreateEstablishmentInput {
            name: "Snapshot Bistro",
            slug,
            description: "Desc",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    let cat = create_category(
        pool,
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
    let prod = create_product(
        pool,
        assets,
        &est.id,
        ProductInput {
            category_id: &cat.id,
            name: product_name,
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "30,00",
            is_available: true,
            is_visible: true,
        },
        with_photo.then(|| png_bytes(90)),
    )
    .await
    .unwrap();
    (est.id, cat.id, prod.id)
}

#[tokio::test]
async fn pending_draft_is_republished_from_stored_copy_without_exposing_draft_or_moving_revision() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();

    let (est_id, cat_id, prod_id) = setup_menu(
        &pool,
        &assets,
        "snap@example.com",
        "snap-bistro",
        "Prato Publicado",
        false,
    )
    .await;
    publish_establishment(&pool, &cfg, &locks, &est_id)
        .await
        .unwrap();

    // Edit the draft after publishing.
    update_product(
        &pool,
        &assets,
        &est_id,
        &prod_id,
        ProductInput {
            category_id: &cat_id,
            name: "Rascunho Secreto",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "99,00",
            is_available: true,
            is_visible: true,
        },
        None,
        false,
    )
    .await
    .unwrap();
    let before_est = find_establishment_by_id(&pool, &est_id)
        .await
        .unwrap()
        .unwrap();
    let before_rev: i64 =
        sqlx::query_scalar("SELECT revision FROM menu_draft_revisions WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Simulate older markup on disk.
    let index_path = cfg.published_dir().join("snap-bistro/index.html");
    std::fs::write(&index_path, "<html>old release</html>").unwrap();

    let report = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(report.republished, 1);
    assert_eq!(report.failed, 0);

    let html = std::fs::read_to_string(&index_path).unwrap();
    assert!(html.contains("Prato Publicado"));
    assert!(!html.contains("Rascunho Secreto"));

    let after_est = find_establishment_by_id(&pool, &est_id)
        .await
        .unwrap()
        .unwrap();
    let after_rev: i64 =
        sqlx::query_scalar("SELECT revision FROM menu_draft_revisions WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let snap_ver: i64 = sqlx::query_scalar(
        "SELECT publication_version FROM menu_publication_snapshots WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(after_est.has_unpublished_changes);
    assert_eq!(after_est.updated_at, before_est.updated_at);
    assert_eq!(after_rev, before_rev);
    assert_eq!(
        after_est.published_version,
        before_est.published_version + 1
    );
    assert_eq!(snap_ver, after_est.published_version);

    let events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_events WHERE establishment_id = ? AND event_type = 'CatalogPublished'",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(events, 2);

    // Second run with identical HTML reports 0 republished and 1 unchanged.
    assert_eq!(republish_all(&pool, &cfg, &locks).await.unwrap(), 0);
}

#[tokio::test]
async fn mismatched_version_unknown_schema_and_unpublish_do_not_use_stored_copy() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();

    let (est_id, cat_id, prod_id) = setup_menu(
        &pool,
        &assets,
        "mismatch@example.com",
        "mismatch-bistro",
        "Publicado",
        false,
    )
    .await;
    publish_establishment(&pool, &cfg, &locks, &est_id)
        .await
        .unwrap();
    update_product(
        &pool,
        &assets,
        &est_id,
        &prod_id,
        ProductInput {
            category_id: &cat_id,
            name: "Novo Rascunho",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "45,00",
            is_available: true,
            is_visible: true,
        },
        None,
        false,
    )
    .await
    .unwrap();
    let index_path = cfg.published_dir().join("mismatch-bistro/index.html");
    std::fs::write(&index_path, "<html>newer binary</html>").unwrap();

    // Version mismatch (e.g. rollback published a newer version without updating snapshot).
    sqlx::query("UPDATE establishments SET published_version = 9 WHERE id = ?")
        .bind(&est_id)
        .execute(&pool)
        .await
        .unwrap();
    let rep = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(rep.republished, 0);
    assert_eq!(
        std::fs::read_to_string(&index_path).unwrap(),
        "<html>newer binary</html>"
    );

    // Unknown schema version.
    sqlx::query("UPDATE establishments SET published_version = 1 WHERE id = ?")
        .bind(&est_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE menu_publication_snapshots SET schema_version = 99 WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .execute(&pool)
    .await
    .unwrap();
    let rep2 = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(rep2.republished, 0);

    // Unpublish removes the stored snapshot row.
    let est = find_establishment_by_id(&pool, &est_id)
        .await
        .unwrap()
        .unwrap();
    unpublish_establishment(&pool, &cfg, &locks, &est, None)
        .await
        .unwrap();
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM menu_publication_snapshots WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn broken_menu_is_isolated_records_one_failure_and_all_failed_is_fatal() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();

    let (ok_id, _, _) = setup_menu(&pool, &assets, "ok@example.com", "ok-menu", "Ok", false).await;
    let (bad_id, cat_id, prod_id) =
        setup_menu(&pool, &assets, "bad@example.com", "bad-menu", "Bad", false).await;
    publish_establishment(&pool, &cfg, &locks, &ok_id)
        .await
        .unwrap();
    publish_establishment(&pool, &cfg, &locks, &bad_id)
        .await
        .unwrap();

    // Put bad menu into pending-draft stored-copy path and corrupt its payload JSON.
    update_product(
        &pool,
        &assets,
        &bad_id,
        &prod_id,
        ProductInput {
            category_id: &cat_id,
            name: "Draft",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "10,00",
            is_available: true,
            is_visible: true,
        },
        None,
        false,
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE menu_publication_snapshots SET payload_json = '{}' WHERE establishment_id = ?",
    )
    .bind(&bad_id)
    .execute(&pool)
    .await
    .unwrap();

    let report = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(report.republished, 1);
    assert_eq!(report.failed, 1);
    assert!(!report.is_fatal());

    let failures: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM publications WHERE establishment_id = ? AND status = 'failed'",
    )
    .bind(&bad_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(failures, 1);

    // Unpublish ok menu -> only broken menu left -> fatal.
    let ok_est = find_establishment_by_id(&pool, &ok_id)
        .await
        .unwrap()
        .unwrap();
    unpublish_establishment(&pool, &cfg, &locks, &ok_est, None)
        .await
        .unwrap();
    let fatal_report = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(fatal_report.failed, 1);
    assert_eq!(fatal_report.republished + fatal_report.unchanged, 0);
    assert!(fatal_report.is_fatal());
}

#[tokio::test]
async fn vault_restores_deleted_draft_photo_and_missing_product_page_keeps_version() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();

    let (est_id, _, prod_id) = setup_menu(
        &pool,
        &assets,
        "vault@example.com",
        "vault-bistro",
        "Com Foto",
        true,
    )
    .await;
    publish_establishment_with_canonical(
        &pool,
        &cfg,
        &locks,
        &est_id,
        Some("https://menu.cliente.com.br"),
    )
    .await
    .unwrap();

    // Remove the product and its draft media file; pending draft now exists.
    delete_product(&pool, &assets, &est_id, &prod_id)
        .await
        .unwrap();

    // Delete a product page only: index matches, page is restored, version stays unchanged!
    let p_dir = cfg.published_dir().join("vault-bistro/p");
    let page_file = std::fs::read_dir(&p_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::remove_file(&page_file).unwrap();
    let rep_equal = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(rep_equal.unchanged, 1);
    assert_eq!(rep_equal.republished, 0);
    assert!(page_file.is_file());
    let ver_after_equal = find_establishment_by_id(&pool, &est_id)
        .await
        .unwrap()
        .unwrap()
        .published_version;
    assert_eq!(ver_after_equal, 1);

    // Wipe published/ completely: rebuilt from the media vault with saved custom canonical!
    std::fs::remove_dir_all(cfg.published_dir().join("vault-bistro")).unwrap();
    let rep_restore = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(rep_restore.republished, 1);
    let restored_html =
        std::fs::read_to_string(cfg.published_dir().join("vault-bistro/index.html")).unwrap();
    assert!(restored_html.contains("Com Foto"));
    assert!(restored_html.contains("https://menu.cliente.com.br/"));
}

#[tokio::test]
async fn minimal_payload_without_newer_fields_still_republishes() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();

    let (est_id, cat_id, prod_id) = setup_menu(
        &pool,
        &assets,
        "legacy@example.com",
        "legacy-bistro",
        "Prato Antigo",
        false,
    )
    .await;
    publish_establishment(&pool, &cfg, &locks, &est_id)
        .await
        .unwrap();
    update_product(
        &pool,
        &assets,
        &est_id,
        &prod_id,
        ProductInput {
            category_id: &cat_id,
            name: "Rascunho",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "40,00",
            is_available: true,
            is_visible: true,
        },
        None,
        false,
    )
    .await
    .unwrap();
    // Payload omits cover, place, description_en/es, google_maps_url, google_review_url, etc.
    let minimal = serde_json::json!({
        "establishment": {
            "id": est_id,
            "slug": "legacy-bistro",
            "name": "Legacy Bistro",
            "accent_color": "#263BE8",
            "is_published": true,
            "published_version": 1
        },
        "categories": []
    })
    .to_string();
    sqlx::query(
        "UPDATE menu_publication_snapshots SET payload_json = ? WHERE establishment_id = ?",
    )
    .bind(&minimal)
    .bind(&est_id)
    .execute(&pool)
    .await
    .unwrap();
    std::fs::write(
        cfg.published_dir().join("legacy-bistro/index.html"),
        "<html>old</html>",
    )
    .unwrap();

    let report = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(report.republished, 1);
    assert_eq!(report.failed, 0);
    let html =
        std::fs::read_to_string(cfg.published_dir().join("legacy-bistro/index.html")).unwrap();
    assert!(html.contains("Legacy Bistro"));
    assert!(!html.contains("Rascunho"));
}

#[tokio::test]
async fn delivery_storefront_republish_isolates_broken_storefront() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();

    let (ok_id, _, _) = setup_menu(
        &pool,
        &assets,
        "sf-ok@example.com",
        "sf-ok",
        "Item OK",
        false,
    )
    .await;
    let admin = qrcardapio::application::admin::bootstrap_admin(
        &pool,
        &PasswordService::new(),
        "sf-ops@qrcardapio.com.br",
        "AdminPass!123",
    )
    .await
    .unwrap();
    let today = chrono::Utc::now().date_naive();
    qrcardapio::application::operator::grant(
        &pool,
        qrcardapio::application::operator::GrantRequest {
            operator_email: &admin.email,
            establishment_slug: "sf-ok",
            offer_code: "delivery",
            kind: qrcardapio::domain::entitlements::GrantKind::InternalPreview,
            starts_on: today - chrono::Duration::days(1),
            ends_on: today + chrono::Duration::days(30),
            reason: "test",
        },
    )
    .await
    .unwrap();
    qrcardapio::infrastructure::database::queries::business_hours::save_settings(
        &pool,
        &ok_id,
        &qrcardapio::domain::commerce::business_hours::CommercialSettings {
            pickup: true,
            time_zone: "America/Sao_Paulo".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    delivery_pub::publish_storefront(
        &pool,
        &cfg,
        catalog(),
        Enforcement::NotEnforced,
        &locks,
        &ok_id,
        qrcardapio::domain::entitlements::MemberRole::Owner,
        delivery_pub::PublicationKind::Manual,
    )
    .await
    .unwrap();

    let (est_id, _, _) = setup_menu(
        &pool,
        &assets,
        "sf-bad@example.com",
        "sf-bad",
        "Item",
        false,
    )
    .await;
    sqlx::query(
        "INSERT INTO storefronts (establishment_id, status, published_version, updated_at)
         VALUES (?, 'published', 1, '2026-12-01T00:00:00Z')",
    )
    .bind(&est_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO storefront_presentations (establishment_id, publication_version, payload_json)
         VALUES (?, 1, '{bad')",
    )
    .bind(&est_id)
    .execute(&pool)
    .await
    .unwrap();

    let report = delivery_pub::republish_report(&pool, &cfg, catalog(), &locks)
        .await
        .unwrap();
    assert_eq!(report.republished, 1);
    assert_eq!(report.failed, 1);
    assert!(!report.is_fatal());
}

#[tokio::test]
#[ignore = "measurement script for 200 published menus recorded in ADR-031"]
async fn measure_republish_all_200_menus() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();
    let passwords = PasswordService::new();
    let photo = png_bytes(140);
    let owner = register_owner(
        &pool,
        &passwords,
        "bench-owner@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();

    for i in 0..200 {
        let slug = format!("bench-menu-{i:03}");
        let est_id = uuid::Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO establishments (id, slug, name, description, accent_color, created_at, updated_at)
             VALUES (?, ?, 'Bench Bistro', 'Desc', '#263BE8', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
        )
        .bind(&est_id)
        .bind(&slug)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
             VALUES (?, ?, 'owner', '2026-12-01T00:00:00Z')",
        )
        .bind(&est_id)
        .bind(&owner.account.id)
        .execute(&pool)
        .await
        .unwrap();
        let cat = create_category(
            &pool,
            &est_id,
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
        let _ = create_product(
            &pool,
            &assets,
            &est_id,
            ProductInput {
                category_id: &cat.id,
                name: "Item com Foto",
                name_en: "",
                name_es: "",
                description: "",
                description_en: "",
                description_es: "",
                price_raw: "25,00",
                is_available: true,
                is_visible: true,
            },
            Some(photo.clone()),
        )
        .await
        .unwrap();
        publish_establishment(&pool, &cfg, &locks, &est_id)
            .await
            .unwrap();
        // Simulate a release asset bump and cold media vault (worst-case first deploy).
        let _ = std::fs::remove_dir_all(cfg.media_dir().join(&est_id).join("menu-published"));
        std::fs::write(
            cfg.published_dir().join(&slug).join("index.html"),
            "<html>old</html>",
        )
        .unwrap();
    }

    let started = Instant::now();
    let report = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    let elapsed_ms = started.elapsed().as_millis();
    assert_eq!(report.republished, 200);
    assert_eq!(report.failed, 0);
    eprintln!("BENCH_REPUBLISH_200_MS={elapsed_ms}");
}
