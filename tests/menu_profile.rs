use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, NaiveDate, Utc};
use image::{DynamicImage, ImageEncoder, codecs::png::PngEncoder};
use serde::Deserialize;
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::register_owner;
use qrcardapio::application::establishments::{CreateEstablishmentInput, create_establishment};
use qrcardapio::application::menu_profile::{
    MenuInfoInput, remove_cover, save_menu_info, upload_cover,
};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product, delete_product,
};
use qrcardapio::application::publishing::{PublishLocks, publish_establishment};
use qrcardapio::config::{Config, DbSynchronous, LogFormat};
use qrcardapio::domain::audit::AuditScope;
use qrcardapio::domain::category::Category;
use qrcardapio::domain::commerce::business_hours::{
    CommercialSettings, Schedule, ServiceMode, Windows,
};
use qrcardapio::domain::commerce::catalog_options::{AddonOption, ProductVariation};
use qrcardapio::domain::commerce::catalog_snapshot::CatalogAddonGroup;
use qrcardapio::domain::commerce::customer::PostalAddress;
use qrcardapio::domain::establishment::Establishment;
use qrcardapio::domain::menu_profile::{MenuPlace, PublicHours};
use qrcardapio::domain::product::Product;
use qrcardapio::domain::publication::{
    MediaAsset, MediaKind, MenuSnapshot, ProductCatalogOptions, SnapshotCategory, SnapshotProduct,
};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{
    business_hours, capture_menu_publication, find_media_asset_for_est,
};
use qrcardapio::infrastructure::security::PasswordService;
use qrcardapio::rendering::public_menu::{
    generate_brand_theme_css, render_product_detail_html, render_public_menu_html,
};

const FIXED_TIME: &str = "2026-12-01T12:00:00Z";
const BASE_URL: &str = "https://qrcardapio.com.br";

fn test_config(dir: &TempDir) -> Config {
    Config {
        payments: Default::default(),
        asaas: None,
        mcp_enabled: false,
        connect_webhook_key: None,
        custom_domain_ipv4: None,
        google: None,
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        public_base_url: BASE_URL.into(),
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

fn png_bytes(w: u32, h: u32, shade: u8) -> Vec<u8> {
    let mut img = image::RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([shade, (x % 255) as u8, (y % 255) as u8, 255]);
    }
    let mut out = Vec::new();
    PngEncoder::new(Cursor::new(&mut out))
        .write_image(&img, w, h, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn tiny_png() -> Vec<u8> {
    let img = DynamicImage::new_rgba8(64, 64);
    let mut out = Vec::new();
    PngEncoder::new(Cursor::new(&mut out))
        .write_image(&img.to_rgba8(), 64, 64, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn asset(
    id: &str,
    kind: MediaKind,
    hash: &str,
    large: &str,
    thumb: &str,
    w: i64,
    h: i64,
) -> MediaAsset {
    MediaAsset {
        id: id.into(),
        establishment_id: "est-golden".into(),
        kind,
        content_hash: hash.into(),
        mime_type: if kind == MediaKind::Logo {
            "image/png".into()
        } else {
            "image/jpeg".into()
        },
        width: w,
        height: h,
        byte_size: 4096,
        filename_large: large.into(),
        filename_thumb: thumb.into(),
        created_at: FIXED_TIME.into(),
    }
}

fn golden_snapshot() -> MenuSnapshot {
    let logo = asset(
        "media-logo",
        MediaKind::Logo,
        "1111111111111111",
        "1111111111111111_512.png",
        "1111111111111111_192.png",
        512,
        512,
    );
    let photo = asset(
        "media-pizza",
        MediaKind::ProductImage,
        "2222222222222222",
        "2222222222222222_800.jpg",
        "2222222222222222_400.jpg",
        800,
        600,
    );
    MenuSnapshot {
        establishment: Establishment {
            id: "est-golden".into(),
            slug: "pizzaria-modelo".into(),
            name: "Pizzaria Modelo".into(),
            description: "Massa fermentada naturalmente.".into(),
            description_en: "Naturally fermented dough.".into(),
            description_es: "Masa fermentada naturalmente.".into(),
            accent_color: "#263BE8".into(),
            logo_asset_id: Some(logo.id.clone()),
            google_maps_url: Some("https://maps.google.com/?q=Pizzaria+Modelo".into()),
            google_review_url: None,
            is_published: true,
            published_version: 1,
            has_unpublished_changes: false,
            last_published_at: Some(FIXED_TIME.into()),
            created_at: FIXED_TIME.into(),
            updated_at: FIXED_TIME.into(),
        },
        logo: Some(logo),
        cover: None,
        place: None,
        categories: vec![SnapshotCategory {
            category: Category {
                id: "cat-pizzas".into(),
                establishment_id: "est-golden".into(),
                name: "Pizzas".into(),
                name_en: "Pizzas".into(),
                name_es: "Pizzas".into(),
                description: "Assadas no forno a lenha.".into(),
                description_en: "Wood-fired.".into(),
                description_es: "Al horno de leña.".into(),
                position: 0,
                is_visible: true,
                created_at: FIXED_TIME.into(),
                updated_at: FIXED_TIME.into(),
            },
            products: vec![
                SnapshotProduct {
                    product: Product {
                        id: "prod-calabresa".into(),
                        establishment_id: "est-golden".into(),
                        category_id: "cat-pizzas".into(),
                        name: "Calabresa".into(),
                        name_en: "Calabresa".into(),
                        name_es: "Calabresa".into(),
                        description: "Calabresa artesanal e cebola roxa.".into(),
                        description_en: "Artisanal sausage and red onion.".into(),
                        description_es: "Longaniza artesanal y cebolla morada.".into(),
                        price_centavos: 4500,
                        image_asset_id: Some(photo.id.clone()),
                        position: 0,
                        is_available: true,
                        is_visible: true,
                        created_at: FIXED_TIME.into(),
                        updated_at: FIXED_TIME.into(),
                    },
                    image: Some(photo),
                    choices: Vec::new(),
                    catalog_options: ProductCatalogOptions {
                        variations: vec![ProductVariation {
                            id: "var-grande".into(),
                            name: "Grande".into(),
                            name_en: "Large".into(),
                            name_es: "Grande".into(),
                            price_centavos: 5500,
                            position: 0,
                            is_available: true,
                        }],
                        addon_groups: vec![CatalogAddonGroup {
                            id: "grp-bordas".into(),
                            name: "Borda".into(),
                            name_en: "Crust".into(),
                            name_es: "Borde".into(),
                            min_select: 0,
                            max_select: 1,
                            options: vec![AddonOption {
                                id: "opt-catupiry".into(),
                                name: "Catupiry".into(),
                                name_en: "Catupiry".into(),
                                name_es: "Catupiry".into(),
                                price_centavos: 800,
                                position: 0,
                                max_quantity: 1,
                                is_available: true,
                            }],
                        }],
                        half_and_half: true,
                    },
                },
                SnapshotProduct {
                    product: Product {
                        id: "prod-margherita".into(),
                        establishment_id: "est-golden".into(),
                        category_id: "cat-pizzas".into(),
                        name: "Margherita".into(),
                        name_en: "Margherita".into(),
                        name_es: "Margherita".into(),
                        description: "Tomate pelado e manjericão.".into(),
                        description_en: "Peeled tomato and basil.".into(),
                        description_es: "Tomate pelado y albahaca.".into(),
                        price_centavos: 4200,
                        image_asset_id: None,
                        position: 1,
                        is_available: false,
                        is_visible: true,
                        created_at: FIXED_TIME.into(),
                        updated_at: FIXED_TIME.into(),
                    },
                    image: None,
                    choices: Vec::new(),
                    catalog_options: Default::default(),
                },
            ],
        }],
    }
}

/// Normalizes `?v=<12 hex>` and `/p/<24 hex>.html` so asset version bumps do not invalidate the
/// HTML structure baseline. Only regenerate fixtures when an intentional template or `public_menu.*`
/// / `lang.*` change alters menus without profile options enabled.
fn normalize_golden(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"?v=")
            && bytes.len() >= i + 15
            && bytes[i + 3..i + 15]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        {
            out.push_str("?v=ASSET_VERSION");
            i += 15;
            continue;
        }
        if bytes[i..].starts_with(b"/p/")
            && bytes.len() >= i + 32
            && bytes[i + 3..i + 27]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
            && bytes[i + 27..].starts_with(b".html")
        {
            out.push_str("/p/PRODUCT_HASH.html");
            i += 32;
            continue;
        }
        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn render_snapshot(snapshot: &MenuSnapshot) -> (String, String) {
    let (theme_filename, _) = generate_brand_theme_css(&snapshot.establishment.accent_color);
    let theme_href = format!("/c/{}/{theme_filename}", snapshot.establishment.slug);
    let media_base = format!("/c/{}/media", snapshot.establishment.slug);
    let product_urls = HashMap::from([
        (
            "prod-calabresa",
            "/c/pizzaria-modelo/p/0123456789abcdef01234567.html".to_string(),
        ),
        (
            "prod-margherita",
            "/c/pizzaria-modelo/p/fedcba9876543210fedcba98.html".to_string(),
        ),
    ]);
    let index = render_public_menu_html(
        snapshot,
        Locale::PtBr,
        false,
        &media_base,
        &theme_href,
        BASE_URL,
        &product_urls,
    )
    .unwrap();
    let product = render_product_detail_html(
        snapshot,
        &snapshot.categories[0],
        &snapshot.categories[0].products[0],
        Locale::PtBr,
        false,
        &media_base,
        &theme_href,
        BASE_URL,
    )
    .unwrap();
    (index, product)
}

#[test]
fn golden_menu_without_profile_options_stays_byte_identical() {
    let (index, product) = render_snapshot(&golden_snapshot());
    assert_eq!(
        normalize_golden(&index),
        std::fs::read_to_string(fixture_path("menu_golden_index.html")).unwrap()
    );
    assert_eq!(
        normalize_golden(&product),
        std::fs::read_to_string(fixture_path("menu_golden_product.html")).unwrap()
    );
}

#[tokio::test]
async fn absent_profile_and_all_off_render_identical_clean_bytes() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let passwords = PasswordService::new();
    let locks = PublishLocks::default();

    let owner = register_owner(
        &pool,
        &passwords,
        "clean@example.com",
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
            name: "Clean Cafe",
            slug: "clean-cafe",
            description: "Cafe",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    let index_path = cfg.published_dir().join("clean-cafe/index.html");
    let before = std::fs::read_to_string(&index_path).unwrap();
    assert!(!before.contains("qr-menu-hours"));
    assert!(!before.contains("openingHoursSpecification"));
    assert!(!before.contains("PostalAddress"));
    assert!(!before.contains("menu-place"));

    // Everything on and off again leaves a row with every option off.
    for on in [true, false] {
        let text = |value: &'static str| if on { value } else { "" };
        save_menu_info(
            &pool,
            AuditScope::system(&est.id),
            MenuInfoInput {
                show_hours: on,
                show_service_modes: on,
                show_address: on,
                street: text("Rua das Flores"),
                street_number: text("10"),
                complement: "",
                neighborhood: text("Centro"),
                city: text("Campo Grande"),
                uf: text("MS"),
                cep: text("79002-330"),
            },
        )
        .await
        .unwrap();
    }
    let all_off: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public_menu_profiles
         WHERE establishment_id = ? AND show_hours + show_service_modes + show_address = 0",
    )
    .bind(&est.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(all_off, 1);
    publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&index_path).unwrap(), before);
}

#[test]
fn each_switch_shows_only_its_section_and_json_ld_maps_times_deterministically() {
    let mut weekly: [Windows; 7] = Default::default();
    weekly[0] = "18:00-02:00".parse().unwrap();
    weekly[1] = "09:00-24:00".parse().unwrap();
    let mut exceptions = BTreeMap::new();
    exceptions.insert(
        NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
        Windows::default(),
    );
    exceptions.insert(
        NaiveDate::from_ymd_opt(2030, 12, 25).unwrap(),
        "10:00-14:00".parse().unwrap(),
    );
    let hours = PublicHours {
        time_zone: "America/Sao_Paulo".into(),
        weekly,
        exceptions,
    };
    let address = PostalAddress {
        street: "Rua <Script>".into(),
        street_number: "100".into(),
        complement: "".into(),
        neighborhood: "Centro".into(),
        city: "Cuiabá".into(),
        uf: "MT".into(),
        cep: "78000001".into(),
        reference: "Segredo".into(),
    };

    let mut only_hours = golden_snapshot();
    only_hours.place = Some(MenuPlace {
        hours: Some(hours.clone()),
        service_modes: None,
        address: None,
    });
    let (h1, _) = render_snapshot(&only_hours);
    let (h2, _) = render_snapshot(&only_hours);
    assert_eq!(h1, h2);
    assert!(h1.contains("qr-menu-hours"));
    assert!(h1.contains("openingHoursSpecification"));
    assert!(h1.contains("specialOpeningHoursSpecification"));
    assert!(h1.contains(
        "\"closes\":\"02:00\",\"dayOfWeek\":\"https://schema.org/Monday\",\"opens\":\"18:00\""
    ));
    assert!(h1.contains(
        "\"closes\":\"23:59\",\"dayOfWeek\":\"https://schema.org/Tuesday\",\"opens\":\"09:00\""
    ));
    assert!(h1.contains("\"closes\":\"00:00\",\"opens\":\"00:00\",\"validFrom\":\"2020-01-01\""));
    assert!(!h1.contains("PostalAddress"));
    assert!(!h1.contains("menu-place-modes"));
    // The table starts each day with a capital letter, the status sentence does not.
    let block = &h1[h1.find("id=\"qr-menu-hours\"").unwrap()..];
    let block = &block[block.find('>').unwrap() + 1..block.find("</script>").unwrap()];
    let hours: serde_json::Value = serde_json::from_str(block).unwrap();
    for (locale, thursday, at_one) in [
        ("pt-BR", "quinta", "à {time}"),
        ("en", "Thursday", "at {time}"),
        ("es", "jueves", "a la {time}"),
    ] {
        assert_eq!(hours["labels"][locale]["weekdays"][3], thursday);
        assert_eq!(hours["labels"][locale]["at_one"], at_one);
    }
    assert!(h1.contains(">Quinta<"));

    let mut only_modes = golden_snapshot();
    only_modes.place = Some(MenuPlace {
        hours: None,
        service_modes: Some((true, false)),
        address: None,
    });
    let (m_html, _) = render_snapshot(&only_modes);
    assert!(m_html.contains("Entrega"));
    assert!(!m_html.contains("Retirada"));
    assert!(!m_html.contains("qr-menu-hours"));
    assert!(!m_html.contains("PostalAddress"));

    let mut only_addr = golden_snapshot();
    only_addr.place = Some(MenuPlace {
        hours: None,
        service_modes: None,
        address: Some(address),
    });
    let (a_html, _) = render_snapshot(&only_addr);
    assert!(a_html.contains("PostalAddress"));
    assert!(a_html.contains("&#60;Script&#62;") || a_html.contains("&lt;Script&gt;"));
    assert!(a_html.contains("\\u003cScript\\u003e"));
    assert!(!a_html.contains("<Script>"));
    assert!(!a_html.contains("Segredo"));
    assert!(!a_html.contains("qr-menu-hours"));
}

#[tokio::test]
async fn hours_edits_mark_draft_only_when_switch_is_on_and_changed() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let passwords = PasswordService::new();
    let locks = PublishLocks::default();

    let owner = register_owner(
        &pool,
        &passwords,
        "hrs@example.com",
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
            name: "Horas Bistro",
            slug: "horas-bistro",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();

    // Switch off: weekly change does NOT mark draft.
    let mut week: [Windows; 7] = Default::default();
    week[0] = "11:00-15:00".parse().unwrap();
    assert!(
        !business_hours::save_weekly_with_scope(
            &pool,
            AuditScope::system(&est.id),
            &week,
            FIXED_TIME
        )
        .await
        .unwrap()
    );
    let after_off: bool =
        sqlx::query_scalar("SELECT has_unpublished_changes FROM establishments WHERE id = ?")
            .bind(&est.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!after_off);

    // Pause never marks draft even after switch is on.
    save_menu_info(
        &pool,
        AuditScope::system(&est.id),
        MenuInfoInput {
            show_hours: true,
            show_service_modes: false,
            show_address: false,
            street: "",
            street_number: "",
            complement: "",
            neighborhood: "",
            city: "",
            uf: "",
            cep: "",
        },
    )
    .await
    .unwrap();
    publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    business_hours::set_pause(&pool, &est.id, true, None)
        .await
        .unwrap();
    let after_pause: bool =
        sqlx::query_scalar("SELECT has_unpublished_changes FROM establishments WHERE id = ?")
            .bind(&est.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!after_pause);

    // No-op weekly save does not mark draft.
    assert!(
        !business_hours::save_weekly_with_scope(
            &pool,
            AuditScope::system(&est.id),
            &week,
            FIXED_TIME
        )
        .await
        .unwrap()
    );

    // Real change with switch on marks draft.
    week[1] = "18:00-23:00".parse().unwrap();
    assert!(
        business_hours::save_weekly_with_scope(
            &pool,
            AuditScope::system(&est.id),
            &week,
            FIXED_TIME
        )
        .await
        .unwrap()
    );
    let after_change: bool =
        sqlx::query_scalar("SELECT has_unpublished_changes FROM establishments WHERE id = ?")
            .bind(&est.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(after_change);

    // Turning on service modes: unchanged settings do not mark draft; changing delivery does.
    save_menu_info(
        &pool,
        AuditScope::system(&est.id),
        MenuInfoInput {
            show_hours: true,
            show_service_modes: true,
            show_address: false,
            street: "",
            street_number: "",
            complement: "",
            neighborhood: "",
            city: "",
            uf: "",
            cep: "",
        },
    )
    .await
    .unwrap();
    publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    let settings = business_hours::load(&pool, &est.id).await.unwrap().settings;
    assert!(
        !business_hours::save_settings_with_scope(
            &pool,
            AuditScope::system(&est.id),
            &settings,
            FIXED_TIME
        )
        .await
        .unwrap()
    );
    let mut toggled = settings;
    toggled.delivery = !toggled.delivery;
    assert!(
        business_hours::save_settings_with_scope(
            &pool,
            AuditScope::system(&est.id),
            &toggled,
            FIXED_TIME
        )
        .await
        .unwrap()
    );

    let app = build_router(AppState::new(cfg, pool.clone()));
    let resp = app
        .oneshot(
            Request::get("/dashboard/hours")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner.raw_session_token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = String::from_utf8(
        to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("Há mudanças no cardápio que ainda não foram publicadas."));
    assert!(!body.contains("Horários atualizados."));
}

#[tokio::test]
async fn invalid_address_preserves_typed_fields_and_other_tenant_is_isolated() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let passwords = PasswordService::new();

    let owner_a = register_owner(
        &pool,
        &passwords,
        "addr-a@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let est_a = create_establishment(
        &pool,
        &owner_a.account.id,
        CreateEstablishmentInput {
            name: "Casa A",
            slug: "casa-a",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    let owner_b = register_owner(
        &pool,
        &passwords,
        "addr-b@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let _est_b = create_establishment(
        &pool,
        &owner_b.account.id,
        CreateEstablishmentInput {
            name: "Casa B",
            slug: "casa-b",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();

    save_menu_info(
        &pool,
        AuditScope::system(&est_a.id),
        MenuInfoInput {
            show_hours: false,
            show_service_modes: false,
            show_address: true,
            street: "Rua Exclusiva A",
            street_number: "42",
            complement: "",
            neighborhood: "Centro",
            city: "São Paulo",
            uf: "SP",
            cep: "01001-000",
        },
    )
    .await
    .unwrap();

    let app = build_router(AppState::new(cfg, pool.clone()));
    let bad_form = format!(
        "_csrf={}&show_address=1&street=Av+Digitada&street_number=9&neighborhood=Bairro&city=Cidade&uf=ZZ&cep=123",
        owner_a.csrf_token
    );
    let res = app
        .clone()
        .oneshot(
            Request::post("/dashboard/settings/menu-info")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_a.raw_session_token),
                )
                .body(Body::from(bad_form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = String::from_utf8(
        to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("Av Digitada"));
    assert!(body.contains("role=\"alert\""));

    let b_settings = app
        .oneshot(
            Request::get("/dashboard/settings")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_b.raw_session_token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let b_body = String::from_utf8(
        to_bytes(b_settings.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(!b_body.contains("Rua Exclusiva A"));
}

#[tokio::test]
async fn cover_overrides_hero_og_jsonld_while_storefront_keeps_product_photo_and_shared_files_survive()
 {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let passwords = PasswordService::new();
    let locks = PublishLocks::default();

    let owner = register_owner(
        &pool,
        &passwords,
        "cover@example.com",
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
            name: "Cover Grill",
            slug: "cover-grill",
            description: "Churrasco",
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
    let prod_bytes = png_bytes(400, 300, 120);
    let p1 = create_product(
        &pool,
        &assets,
        &est.id,
        ProductInput {
            category_id: &cat.id,
            name: "Picanha",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "89,90",
            is_available: true,
            is_visible: true,
        },
        Some(prod_bytes.clone()),
    )
    .await
    .unwrap();
    // Same photo uploaded twice: deleting p2 must NOT delete p1's file on disk.
    let p2 = create_product(
        &pool,
        &assets,
        &est.id,
        ProductInput {
            category_id: &cat.id,
            name: "Picanha Dupla",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "120,00",
            is_available: true,
            is_visible: true,
        },
        Some(prod_bytes.clone()),
    )
    .await
    .unwrap();
    let p1_asset = find_media_asset_for_est(&pool, &est.id, p1.image_asset_id.as_deref().unwrap())
        .await
        .unwrap()
        .unwrap();
    delete_product(&pool, &assets, &est.id, &p2.id)
        .await
        .unwrap();
    assert!(
        assets
            .asset_file_path(&est.id, &p1_asset.filename_large)
            .unwrap()
            .is_file()
    );

    // Same bytes uploaded as cover and later removed must not erase the product photo file.
    let same_cover = upload_cover(&pool, &assets, AuditScope::system(&est.id), prod_bytes)
        .await
        .unwrap();
    assert!(same_cover.filename_large.ends_with("_cover1600.jpg"));
    remove_cover(&pool, &assets, AuditScope::system(&est.id))
        .await
        .unwrap();
    assert!(
        assets
            .asset_file_path(&est.id, &p1_asset.filename_large)
            .unwrap()
            .is_file()
    );

    let cover_asset = upload_cover(&pool, &assets, AuditScope::system(&est.id), tiny_png())
        .await
        .unwrap();
    assert!(cover_asset.filename_large.ends_with("_cover1600.jpg"));
    let captured = capture_menu_publication(&pool, &est.id)
        .await
        .unwrap()
        .unwrap();
    // Delivery storefront uses cover_image() (first product photo), NOT the custom cover.
    assert_eq!(
        captured.snapshot.cover_image().unwrap().filename_large,
        p1_asset.filename_large
    );
    assert_eq!(
        captured.snapshot.menu_cover().unwrap().filename_large,
        cover_asset.filename_large
    );

    publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    let html = std::fs::read_to_string(cfg.published_dir().join("cover-grill/index.html")).unwrap();
    assert!(html.contains(&cover_asset.filename_large));
    assert!(html.contains(&format!(
        "og:image\" content=\"{BASE_URL}/c/cover-grill/media/{}\"",
        cover_asset.filename_large
    )));

    remove_cover(&pool, &assets, AuditScope::system(&est.id))
        .await
        .unwrap();
    publish_establishment(&pool, &cfg, &locks, &est.id)
        .await
        .unwrap();
    let after =
        std::fs::read_to_string(cfg.published_dir().join("cover-grill/index.html")).unwrap();
    assert!(!after.contains(&cover_asset.filename_large));
    assert!(after.contains(&p1_asset.filename_large));
}

#[derive(Deserialize)]
struct HoursCase {
    name: String,
    #[serde(rename = "timeZone")]
    time_zone: String,
    weekly: Vec<Vec<[u16; 2]>>,
    exceptions: BTreeMap<String, Vec<[u16; 2]>>,
    instant: String,
    #[serde(rename = "expectedOpen")]
    expected_open: bool,
}

#[test]
fn shared_hours_cases_match_schedule_service_at() {
    let raw = std::fs::read_to_string(fixture_path("menu_hours_cases.json")).unwrap();
    let cases: Vec<HoursCase> = serde_json::from_str(&raw).unwrap();
    for c in cases {
        let weekly: [Windows; 7] = c
            .weekly
            .iter()
            .map(|list| {
                Windows::validated_from_json(&serde_json::to_string(list).unwrap()).unwrap()
            })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let exceptions = c
            .exceptions
            .iter()
            .map(|(d, list)| {
                (
                    NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap(),
                    Windows::validated_from_json(&serde_json::to_string(list).unwrap()).unwrap(),
                )
            })
            .collect();
        let schedule = Schedule {
            settings: CommercialSettings {
                time_zone: c.time_zone,
                delivery: true,
                pickup: false,
                ..CommercialSettings::default()
            },
            weekly,
            exceptions,
        };
        let instant: DateTime<Utc> = c.instant.parse().unwrap();
        assert_eq!(
            schedule
                .service_at(instant, ServiceMode::Delivery)
                .is_some(),
            c.expected_open,
            "case {}",
            c.name
        );
    }
}
