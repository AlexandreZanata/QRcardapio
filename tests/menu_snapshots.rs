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
    PublishLocks, RepublishReport, publish_establishment, publish_establishment_with_canonical,
    republish_all, republish_report, unpublish_establishment,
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
    assert_eq!(rep.skipped, 1);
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
    assert_eq!(rep2.skipped, 1);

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
async fn menu_without_a_draft_is_rebuilt_from_the_vault_when_its_upload_is_gone() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();

    let (est_id, _, _) = setup_menu(
        &pool,
        &assets,
        "clean-vault@example.com",
        "clean-vault",
        "Com Foto",
        true,
    )
    .await;
    publish_establishment(&pool, &cfg, &locks, &est_id)
        .await
        .unwrap();
    let photos = |folder: std::path::PathBuf| {
        std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .collect::<Vec<_>>()
    };
    let uploads = photos(cfg.media_dir().join(&est_id));
    assert!(!uploads.is_empty());
    for file in uploads {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::remove_dir_all(cfg.published_dir().join("clean-vault")).unwrap();

    let report = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    assert_eq!(
        report,
        RepublishReport {
            republished: 1,
            ..Default::default()
        }
    );
    assert!(!photos(cfg.published_dir().join("clean-vault/media")).is_empty());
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

    // The operator finds the failure in the database, once, with the version that was tried.
    let failures: Vec<(String, i64, String, String)> = sqlx::query_as(
        "SELECT establishment_id, version, kind, error_message FROM storefront_publications
         WHERE status = 'failed'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(failures.len(), 1);
    let (failed_id, version, kind, message) = &failures[0];
    assert_eq!(
        (failed_id, *version, kind.as_str()),
        (&est_id, 2, "derived")
    );
    assert!(!message.is_empty());
}

#[test]
fn a_release_is_undone_only_when_no_menu_or_nothing_at_all_could_be_rendered() {
    let menus = |republished, unchanged, failed| RepublishReport {
        republished,
        unchanged,
        failed,
        ..Default::default()
    };
    let stores = |republished, failed| delivery_pub::StorefrontRepublishReport {
        republished,
        failed,
        ..Default::default()
    };
    // The only store is broken and the menus work: the deploy goes on.
    assert!(!delivery_pub::republish_failed(
        menus(3, 0, 0),
        stores(0, 1)
    ));
    assert!(!delivery_pub::republish_failed(
        menus(0, 3, 0),
        stores(0, 1)
    ));
    // Every live menu was left alone on purpose, as on the first deploy that stores copies, and none
    // failed: the broken store does not undo the deploy.
    let skipped_menus = |skipped, failed| RepublishReport {
        skipped,
        ..menus(0, 0, failed)
    };
    assert!(!delivery_pub::republish_failed(
        skipped_menus(3, 0),
        stores(0, 1)
    ));
    // Menus that were left alone do not hide that every menu that was tried failed.
    assert!(delivery_pub::republish_failed(
        skipped_menus(3, 1),
        stores(1, 0)
    ));
    // One of several menus or stores is broken: the deploy goes on.
    assert!(!delivery_pub::republish_failed(
        menus(2, 0, 1),
        stores(1, 1)
    ));
    // A store that works does not hide that every menu failed.
    assert!(delivery_pub::republish_failed(menus(0, 0, 3), stores(1, 0)));
    assert!(delivery_pub::republish_failed(menus(0, 0, 3), stores(0, 1)));
    // Nobody has a live menu and every store is broken.
    assert!(delivery_pub::republish_failed(menus(0, 0, 0), stores(0, 1)));
    // Nothing is published yet.
    assert!(!delivery_pub::republish_failed(
        menus(0, 0, 0),
        stores(0, 0)
    ));
}

/// Gives every product page of a published menu another name, as a release that changes a script
/// or a stylesheet does: the live pages are written again and the old ones are retired.
fn make_product_pages_stale(cfg: &Config, slug: &str) {
    let pages = cfg.published_dir().join(slug).join("p");
    let refs = cfg
        .published_tmp_dir()
        .join("retired-assets")
        .join(slug)
        .join("product-refs");
    for entry in std::fs::read_dir(&pages).unwrap() {
        let old = entry.unwrap().path();
        let name = format!("{}.html", &uuid::Uuid::new_v4().simple().to_string()[..24]);
        std::fs::rename(
            refs.join(format!(
                "{}.json",
                old.file_name().unwrap().to_str().unwrap()
            )),
            refs.join(format!("{name}.json")),
        )
        .unwrap();
        std::fs::rename(&old, pages.join(name)).unwrap();
    }
}

/// Run alone, on the disk that holds the temporary folder:
/// `cargo test --test menu_snapshots measure_republish -- --ignored --nocapture`
#[tokio::test]
#[ignore = "measurement of a deploy with 200 published menus, recorded in ADR-031"]
async fn measure_republish_all_200_menus() {
    const MENUS: usize = 200;
    const PRODUCTS: usize = 40;
    const AT: &str = "2026-12-01T00:00:00Z";

    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let locks = PublishLocks::default();
    let photo = dir.path().join("photo.jpg");
    std::fs::write(&photo, vec![7_u8; 60_000]).unwrap();

    for menu in 0..MENUS {
        let slug = format!("bench-menu-{menu:03}");
        let est_id = uuid::Uuid::now_v7().to_string();
        let cat_id = uuid::Uuid::now_v7().to_string();
        let uploads = cfg.media_dir().join(&est_id);
        let public = cfg.published_dir().join(&slug).join("media");
        std::fs::create_dir_all(&uploads).unwrap();
        std::fs::create_dir_all(&public).unwrap();

        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO establishments (id, slug, name, description, accent_color, created_at, updated_at)
             VALUES (?, ?, 'Bench Bistro', 'Desc', '#263BE8', ?, ?)",
        )
        .bind(&est_id)
        .bind(&slug)
        .bind(AT)
        .bind(AT)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO categories (id, establishment_id, name, position, created_at, updated_at)
             VALUES (?, ?, 'Pratos', 1, ?, ?)",
        )
        .bind(&cat_id)
        .bind(&est_id)
        .bind(AT)
        .bind(AT)
        .execute(&mut *tx)
        .await
        .unwrap();
        for product in 0..PRODUCTS {
            let asset_id = uuid::Uuid::now_v7().to_string();
            let files = [
                format!("{product:016x}_800.jpg"),
                format!("{product:016x}_400.jpg"),
            ];
            for file in &files {
                std::fs::hard_link(&photo, uploads.join(file)).unwrap();
                std::fs::hard_link(&photo, public.join(file)).unwrap();
            }
            sqlx::query(
                "INSERT INTO media_assets (id, establishment_id, kind, content_hash, mime_type, width, height, byte_size, filename_large, filename_thumb, created_at)
                 VALUES (?, ?, 'product_image', ?, 'image/jpeg', 800, 600, 60000, ?, ?, ?)",
            )
            .bind(&asset_id)
            .bind(&est_id)
            .bind(format!("{product:016x}"))
            .bind(&files[0])
            .bind(&files[1])
            .bind(AT)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO products (id, establishment_id, category_id, name, description, price_centavos, image_asset_id, position, is_available, is_visible, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'Molho da casa, queijo e manjericão', 2500, ?, ?, 1, 1, ?, ?)",
            )
            .bind(uuid::Uuid::now_v7().to_string())
            .bind(&est_id)
            .bind(&cat_id)
            .bind(format!("Item {product}"))
            .bind(&asset_id)
            .bind(product as i64)
            .bind(AT)
            .bind(AT)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();

        publish_establishment(&pool, &cfg, &locks, &est_id)
            .await
            .unwrap();
        // The first deploy of a release that changes a script: no private copy of the photos yet
        // and every product page has another name.
        std::fs::remove_dir_all(uploads.join("menu-published")).unwrap();
        make_product_pages_stale(&cfg, &slug);
        std::fs::write(
            cfg.published_dir().join(&slug).join("index.html"),
            "<html>old</html>",
        )
        .unwrap();
        // Half of the owners have a draft in progress.
        if menu % 2 == 1 {
            sqlx::query("UPDATE establishments SET has_unpublished_changes = 1 WHERE id = ?")
                .bind(&est_id)
                .execute(&pool)
                .await
                .unwrap();
        }
    }

    let started = Instant::now();
    let report = republish_report(&pool, &cfg, &locks, catalog(), Enforcement::NotEnforced)
        .await
        .unwrap();
    let elapsed_ms = started.elapsed().as_millis();
    assert_eq!(report.republished, MENUS);
    assert_eq!(report.failed, 0);
    let pages = std::fs::read_dir(cfg.published_dir().join("bench-menu-000/p"))
        .unwrap()
        .count();
    assert_eq!(pages, 2 * PRODUCTS, "the new pages and the retired ones");
    eprintln!("{MENUS} menus with {PRODUCTS} products each: {elapsed_ms} ms");
}
