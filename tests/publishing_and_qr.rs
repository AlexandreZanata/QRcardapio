use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, COOKIE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use image::{DynamicImage, ImageEncoder, codecs::png::PngEncoder};
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::register_owner;
use qrcardapio::application::demo_menu::seed_public_demo;
use qrcardapio::application::establishments::{
    CreateEstablishmentInput, create_establishment, upload_logo,
};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product,
};
use qrcardapio::application::publishing::{
    PublishLocks, publish_establishment, unpublish_establishment,
};
use qrcardapio::config::{Config, DbSynchronous, LogFormat};
use qrcardapio::domain::establishment::PUBLIC_DEMO_SLUG;
use qrcardapio::http::handlers::public::serve_published_file_from_disk;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{
    find_establishment_for_account, find_media_asset_for_est,
};
use qrcardapio::infrastructure::security::PasswordService;
use qrcardapio::qr::{generate_png, generate_svg};

fn test_config(dir: &TempDir) -> Config {
    Config {
        payments: Default::default(),
        asaas: None,
        mcp_enabled: false,
        connect_webhook_key: None,
        custom_domain_ipv4: None,
        google: None,
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        public_base_url: "https://qrcardapio.com.br".to_string(),
        data_dir: dir.path().join("data"),
        static_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static"),
        db_max_connections: 4,
        db_synchronous: DbSynchronous::Full,
        cookie_secure: false,
        trust_proxy: false,
        log_format: LogFormat::Pretty,
        log_level: "warn".to_string(),
    }
}

fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    let img = DynamicImage::new_rgba8(w, h);
    let rgba = img.to_rgba8();
    let mut out = Vec::new();
    PngEncoder::new(Cursor::new(&mut out))
        .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

#[tokio::test]
async fn public_demo_reseeds_without_creating_a_tenant_and_serves_the_complete_menu() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let index = cfg
        .published_dir()
        .join(PUBLIC_DEMO_SLUG)
        .join("index.html");

    seed_public_demo(&pool, &cfg).await.unwrap();
    let first = std::fs::read_to_string(&index).unwrap();
    seed_public_demo(&pool, &cfg).await.unwrap();
    assert_eq!(first, std::fs::read_to_string(&index).unwrap());
    assert_eq!(first.matches("data-cat-section=").count(), 5);
    assert_eq!(first.matches("data-menu-item").count(), 9);
    assert_eq!(first.matches("class=\"catalog-product-image\"").count(), 9);
    assert!(first.contains("data-en=\"House Burger\""));
    assert!(first.contains("data-es=\"Hamburguesa de la casa\""));
    assert!(first.contains("name=\"robots\" content=\"noindex, follow\""));
    assert!(!first.contains("application/ld+json"));

    let tenants: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM establishments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tenants, 0);

    let router = build_router(AppState::new(cfg.clone(), pool.clone()));
    let landing = router
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body = landing.into_body().collect().await.unwrap().to_bytes();
    let landing_html = std::str::from_utf8(&body).unwrap();
    assert!(landing_html.contains(&format!("href=\"/c/{PUBLIC_DEMO_SLUG}\" data-public-demo")));

    // Simulate a tenant created on a release predating the reservation.
    sqlx::query(
        "INSERT INTO establishments (id, slug, name, accent_color, created_at, updated_at)
         VALUES ('legacy-id', ?, 'Restaurante existente', '#263BE8', '2026-11-01', '2026-11-01')",
    )
    .bind(PUBLIC_DEMO_SLUG)
    .execute(&pool)
    .await
    .unwrap();
    assert!(seed_public_demo(&pool, &cfg).await.is_err());
    assert_eq!(first, std::fs::read_to_string(&index).unwrap());
    pool.close().await;

    for image in first
        .split("class=\"catalog-product-image\" src=\"")
        .skip(1)
    {
        let url = image.split('"').next().unwrap();
        let path = url
            .strip_prefix(&format!("/c/{PUBLIC_DEMO_SLUG}/"))
            .unwrap();
        let response = serve_published_file_from_disk(
            &cfg.published_dir(),
            PUBLIC_DEMO_SLUG,
            path,
            Locale::PtBr,
            &HeaderMap::new(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/jpeg");
    }
    let product_paths: Vec<_> = first
        .split(&format!("href=\"/c/{PUBLIC_DEMO_SLUG}/p/"))
        .skip(1)
        .map(|part| format!("p/{}", part.split('"').next().unwrap()))
        .collect();
    assert_eq!(product_paths.len(), 9);
    for path in product_paths {
        let response = serve_published_file_from_disk(
            &cfg.published_dir(),
            PUBLIC_DEMO_SLUG,
            &path,
            Locale::PtBr,
            &HeaderMap::new(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["content-type"],
            "text/html; charset=utf-8"
        );
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let product = std::str::from_utf8(&bytes).unwrap();
        let (_, photo) = product
            .split_once("class=\"product-photo\" src=\"")
            .unwrap();
        let url = photo.split('"').next().unwrap();
        let image_path = url
            .strip_prefix(&format!("/c/{PUBLIC_DEMO_SLUG}/"))
            .unwrap();
        assert!(image_path.ends_with(".jpg"));
        assert!(
            cfg.published_dir()
                .join(PUBLIC_DEMO_SLUG)
                .join(image_path)
                .is_file()
        );
    }
}

#[tokio::test]
async fn atomic_publish_xss_escaping_zero_db_delivery_and_recovery() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let pw = PasswordService::new();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();

    let auth = register_owner(
        &pool,
        &pw,
        "pub@cantina.com.br",
        "SenhaForte123",
        "SenhaForte123",
        Locale::PtBr,
    )
    .await
    .unwrap();

    let est = create_establishment(
        &pool,
        &auth.account.id,
        CreateEstablishmentInput {
            name: "Cantina <script>alert('xss')</script>",
            slug: "cantina-bella",
            description: "Massas \"artesanais\" & vinhos",
            accent_color: "#D9532F",
        },
    )
    .await
    .unwrap();

    let logo = upload_logo(&pool, &assets, &est, png_bytes(180, 180), None)
        .await
        .unwrap();

    let cat = create_category(
        &pool,
        &est.id,
        CategoryInput {
            name: "Massas <b>Frescas</b>",
            name_en: "Fresh Pasta",
            name_es: "Pastas Frescas",
            description: "",
            description_en: "",
            description_es: "",
            is_visible: true,
        },
    )
    .await
    .unwrap();

    let prod = create_product(
        &pool,
        &assets,
        &est.id,
        ProductInput {
            category_id: &cat.id,
            name: "Lasanha <img src=x onerror=alert(1)>",
            name_en: "Beef Lasagna",
            name_es: "Lasaña de Carne",
            description: "Molho da casa",
            description_en: "House ragu",
            description_es: "Salsa de la casa",
            price_raw: "42,90",
            is_available: true,
            is_visible: true,
        },
        Some(png_bytes(600, 400)),
    )
    .await
    .unwrap();

    // Unpublished menu returns 404
    let app = build_router(AppState::new(cfg.clone(), pool.clone()));
    let preview_path = format!("/dashboard/preview/produto/{}", prod.id);
    let preview_cookie = format!("qr_session={}", auth.raw_session_token);
    let preview = app
        .clone()
        .oneshot(
            Request::get(preview_path.as_str())
                .header(COOKIE, &preview_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview.status(), StatusCode::OK);
    assert_eq!(preview.headers()[CACHE_CONTROL], "no-store");
    let preview_body = preview.into_body().collect().await.unwrap().to_bytes();
    let preview_html = std::str::from_utf8(&preview_body).unwrap();
    assert!(preview_html.contains("noindex, nofollow"));
    assert!(preview_html.contains("/dashboard/media/"));
    assert!(!preview_html.contains("<img src=x onerror="));

    let unauthenticated = app
        .clone()
        .oneshot(Request::get(preview_path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(unauthenticated.status().is_redirection());

    let res_404 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/c/cantina-bella")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res_404.status(), StatusCode::NOT_FOUND);
    assert!(
        String::from_utf8_lossy(&res_404.into_body().collect().await.unwrap().to_bytes())
            .contains("state-missing.svg")
    );

    // Publish v1
    let out1 = publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    assert_eq!(out1.version, 1);

    // Verify XSS escaping and embedded i18n JSON in published HTML
    let res_pub = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/c/cantina-bella")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res_pub.status(), StatusCode::OK);
    let etag = res_pub
        .headers()
        .get(ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let html = String::from_utf8(
        res_pub
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        html.contains("&#60;script&#62;") || html.contains("&lt;script&gt;"),
        "expected HTML-escaped script tag"
    );
    assert!(!html.contains("<script>alert("));
    assert!(!html.contains("<img src=x onerror="));
    assert!(!html.contains("<b>Frescas</b>"));
    assert!(html.contains("id=\"qr-menu-i18n\""));
    assert!(html.contains("<details class=\"lang-picker\">"));
    assert!(html.contains("class=\"lang-current-code\">PT</span>"));
    assert!(html.contains("Beef Lasagna"));
    assert!(html.contains("Lasaña de Carne"));

    let cover_asset =
        find_media_asset_for_est(&pool, &est.id, prod.image_asset_id.as_deref().unwrap())
            .await
            .unwrap()
            .unwrap();
    let cover_url = format!("/c/cantina-bella/media/{}", cover_asset.filename_large);
    assert!(html.contains(&format!(
        "class=\"catalog-cover-image\" src=\"{cover_url}\""
    )));
    let product_id_attribute = format!("id=\"item-{}\" href=\"/c/cantina-bella/", prod.id);
    let product_path = html
        .split_once(&product_id_attribute)
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let cover_response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(cover_url)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cover_response.status(), StatusCode::OK);

    // Conditional ETag -> 304 Not Modified
    let res_304 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/c/cantina-bella")
                .header(IF_NONE_MATCH, etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res_304.status(), StatusCode::NOT_MODIFIED);

    // Path traversal blocked
    let traversal = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/c/cantina-bella/../../etc/passwd")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(traversal.status(), StatusCode::NOT_FOUND);

    // Logo static asset works from published media
    let logo_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/c/cantina-bella/media/{}", logo.filename_thumb))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logo_res.status(), StatusCode::OK);

    // Simulated failure recovery: create a 2nd product with an image, then delete its source file on disk
    // so publishing v2 fails before atomic rename; verify v1 remains live and serving!
    let prod2 = create_product(
        &pool,
        &assets,
        &est.id,
        ProductInput {
            category_id: &cat.id,
            name: "Nhoque",
            name_en: "Gnocchi",
            name_es: "Ñoquis",
            description: "Novo",
            description_en: "New",
            description_es: "Nuevo",
            price_raw: "35,00",
            is_available: true,
            is_visible: true,
        },
        Some(png_bytes(500, 500)),
    )
    .await
    .unwrap();
    let prod2_asset_id = prod2.image_asset_id.unwrap();
    let asset2 = find_media_asset_for_est(&pool, &est.id, &prod2_asset_id)
        .await
        .unwrap()
        .unwrap();
    std::fs::remove_file(cfg.media_dir().join(&est.id).join(&asset2.filename_thumb)).unwrap();
    let pub_fail = publish_establishment(&pool, &cfg, &locks, &est.id).await;
    assert!(
        pub_fail.is_err(),
        "expected failure due to missing source image"
    );

    // Previous v1 snapshot MUST still be intact and serving!
    let still_live = serve_published_file_from_disk(
        &cfg.published_dir(),
        "cantina-bella",
        "index.html",
        Locale::PtBr,
        &HeaderMap::new(),
    )
    .await;
    assert_eq!(still_live.status(), StatusCode::OK);
    let still_bytes = still_live.into_body().collect().await.unwrap().to_bytes();
    let still_html = String::from_utf8(still_bytes.to_vec()).unwrap();
    assert!(!still_html.contains("Nhoque"), "v1 must still be intact");

    // Remove the broken product and retry publication -> succeeds cleanly!
    qrcardapio::application::menus::delete_product(&pool, &assets, &est.id, &prod2.id)
        .await
        .unwrap();
    let out2 = publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    assert_eq!(out2.version, 2);

    // Concurrent reads during repeated publishing never observe partial HTML.
    let cfg_arc = Arc::new(cfg.clone());
    let pool_clone = pool.clone();
    let locks_clone = locks.clone();
    let est_id_clone = est.id.clone();

    let writer = tokio::spawn(async move {
        for _ in 0..5 {
            publish_establishment(&pool_clone, &cfg_arc, &locks_clone, &est_id_clone)
                .await
                .unwrap();
        }
    });

    let reader_app = app.clone();
    let reader = tokio::spawn(async move {
        for _ in 0..25 {
            let r = reader_app
                .clone()
                .oneshot(
                    Request::get("/c/cantina-bella")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            let body = r.into_body().collect().await.unwrap().to_bytes();
            let text = String::from_utf8(body.to_vec()).unwrap();
            assert!(text.starts_with("<!DOCTYPE html>"));
            assert!(text.trim_end().ends_with("</html>"));
        }
    });

    writer.await.unwrap();
    reader.await.unwrap();

    // Unpublish removes public snapshot -> returns 404.
    let est_latest = find_establishment_for_account(&pool, &auth.account.id)
        .await
        .unwrap()
        .unwrap();
    unpublish_establishment(&pool, &cfg, &locks, &est_latest, None)
        .await
        .unwrap();
    let after_unpub = app
        .clone()
        .oneshot(
            Request::get("/c/cantina-bella")
                .header(IF_NONE_MATCH, "*")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_unpub.status(), StatusCode::NOT_FOUND);
    let after_unpub_product = serve_published_file_from_disk(
        &cfg.published_dir(),
        "cantina-bella",
        product_path,
        Locale::PtBr,
        &HeaderMap::new(),
    )
    .await;
    assert_eq!(after_unpub_product.status(), StatusCode::NOT_FOUND);

    // Republish once more, then close & DELETE SQLite DB to prove zero-DB public delivery!
    publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    pool.close().await;
    std::fs::remove_file(cfg.db_path()).unwrap();

    let zero_db_res = app
        .oneshot(
            Request::get("/c/cantina-bella")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(zero_db_res.status(), StatusCode::OK);

    // QR Code SVG and PNG validity for permanent URL
    let qr_url = cfg.public_menu_url("cantina-bella");
    assert_eq!(qr_url, "https://qrcardapio.com.br/c/cantina-bella");
    let svg = generate_svg(&qr_url).unwrap();
    assert!(svg.contains("<svg") && svg.contains("</svg>"));
    let png = generate_png(&qr_url).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
}
