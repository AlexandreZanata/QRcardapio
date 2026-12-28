//! What the owner reads in `/dashboard/audit`: every sentence, the person below it, and the switch
//! of the language without a reload.

use std::io::Cursor;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::{NaiveDate, Utc};
use image::{ImageEncoder, codecs::png::PngEncoder};
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::establishments::{
    CreateEstablishmentInput, UpdateEstablishmentInput, create_establishment, update_profile,
};
use qrcardapio::application::menu_profile::{
    MenuInfoInput, remove_cover, save_menu_info, upload_cover,
};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product, update_product,
};
use qrcardapio::application::publishing::{
    PublishLocks, publish_establishment, unpublish_establishment,
};
use qrcardapio::application::team::{
    accept_invitation, change_member_role, create_invitation, remove_member,
};
use qrcardapio::config::{Config, DbSynchronous, LogFormat};
use qrcardapio::domain::audit::{Actor, AuditScope};
use qrcardapio::domain::commerce::business_hours::Windows;
use qrcardapio::domain::commerce::catalog_options::{AddonGroup, AddonOption, ProductVariation};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::establishment::Establishment;
use qrcardapio::domain::mcp_account::ValidatedAccountPatch;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::{
    addon_groups, addon_options, business_hours, find_establishment_by_id, mcp_account, mcp_menu,
    mcp_oauth, product_variations,
};
use qrcardapio::infrastructure::security::PasswordService;

const NOW: &str = "2026-12-01T00:00:00Z";

struct Bistro {
    _dir: TempDir,
    cfg: Config,
    pool: SqlitePool,
    assets: AssetProcessor,
    locks: PublishLocks,
    owner: AuthSuccess,
    est: Establishment,
}

async fn account(pool: &SqlitePool, email: &str) -> AuthSuccess {
    register_owner(
        pool,
        &PasswordService::new(),
        email,
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap()
}

impl Bistro {
    async fn open() -> Self {
        let dir = TempDir::new().unwrap();
        let cfg = Config {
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
        };
        let pool = init_pool(&cfg).await.unwrap();
        let owner = account(&pool, "dono@example.com").await;
        let est = create_establishment(
            &pool,
            &owner.account.id,
            CreateEstablishmentInput {
                name: "Bistrô",
                slug: "bistro",
                description: "",
                accent_color: "#263BE8",
            },
        )
        .await
        .unwrap();
        Self {
            _dir: dir,
            assets: AssetProcessor::new(cfg.media_dir()),
            locks: PublishLocks::default(),
            cfg,
            pool,
            owner,
            est,
        }
    }

    fn scope(&self) -> AuditScope<'_> {
        AuditScope::with_actor(&self.est.id, Actor::member(&self.owner.account.id))
    }

    /// A new person of the team, with the role of the invitation and no name in it.
    async fn hire(&self, email: &str, role: &str) -> AuthSuccess {
        let invitation = create_invitation(
            &self.pool,
            &self.est.id,
            &self.owner.account.id,
            MemberRole::Owner,
            role,
            "",
            None,
        )
        .await
        .unwrap();
        let person = account(&self.pool, email).await;
        let session: String = sqlx::query_scalar("SELECT id FROM sessions WHERE account_id = ?")
            .bind(&person.account.id)
            .fetch_one(&self.pool)
            .await
            .unwrap();
        accept_invitation(
            &self.pool,
            &invitation.raw_token,
            &person.account.id,
            &session,
        )
        .await
        .unwrap();
        person
    }

    async fn page(&self, query: &str) -> String {
        let response = build_router(AppState::new(self.cfg.clone(), self.pool.clone()))
            .oneshot(
                Request::get(format!("/dashboard/audit{query}"))
                    .header(
                        header::COOKIE,
                        format!("qr_session={}", self.owner.raw_session_token),
                    )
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

    /// The sentences of the page from the oldest to the newest.
    async fn sentences(&self, language: &str) -> Vec<String> {
        let mut rows = paragraphs(&self.page("").await, "audit-change", language);
        rows.reverse();
        rows
    }
}

/// The text of each `<p class="{class}">` after the script changed the page to `language`.
fn paragraphs(body: &str, class: &str, language: &str) -> Vec<String> {
    let open = format!("<p class=\"{class}\">");
    let attribute = format!("data-i18n-text-{language}=\"");
    body.split(&open)
        .skip(1)
        .map(|rest| {
            let html = &rest[..rest.find("</p>").unwrap()];
            let mut text = String::new();
            let mut words = None;
            for piece in html.split('<') {
                let (tag, after) = piece.split_once('>').unwrap_or(("", piece));
                if let Some((_, value)) = tag.split_once(&attribute) {
                    words = Some(value.split('"').next().unwrap().to_owned());
                }
                match words.take() {
                    Some(value) if !tag.starts_with('/') => text.push_str(&value),
                    _ => text.push_str(after),
                }
            }
            text.replace("&#60;", "<").replace("&#62;", ">")
        })
        .collect()
}

fn photo(shade: u8) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([shade, 90, 120, 255]));
    let mut out = Vec::new();
    PngEncoder::new(Cursor::new(&mut out))
        .write_image(&img, 64, 64, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn dish<'a>(category_id: &'a str, price: &'a str) -> ProductInput<'a> {
    ProductInput {
        category_id,
        name: "Pizza <Calabresa>",
        name_en: "",
        name_es: "",
        description: "",
        description_en: "",
        description_es: "",
        price_raw: price,
        is_available: true,
        is_visible: true,
    }
}

async fn pizzas(shop: &Bistro) -> String {
    create_category(
        &shop.pool,
        shop.scope(),
        CategoryInput {
            name: "Pizzas",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            is_visible: true,
        },
    )
    .await
    .unwrap()
    .id
}

#[tokio::test]
async fn a_price_names_the_product_of_the_variation_and_the_group_of_the_extra() {
    let shop = Bistro::open().await;
    let category = pizzas(&shop).await;
    let product = create_product(
        &shop.pool,
        &shop.assets,
        shop.scope(),
        dish(&category, "40,00"),
        None,
    )
    .await
    .unwrap();
    update_product(
        &shop.pool,
        &shop.assets,
        shop.scope(),
        &product.id,
        dish(&category, "45,00"),
        None,
        false,
    )
    .await
    .unwrap();

    let mut size = ProductVariation {
        id: "grande".into(),
        name: "Grande".into(),
        name_en: String::new(),
        name_es: String::new(),
        price_centavos: 5000,
        position: 0,
        is_available: true,
    };
    let group = AddonGroup {
        id: "borda".into(),
        name: "Borda".into(),
        name_en: String::new(),
        name_es: String::new(),
        min_select: 0,
        max_select: 1,
        position: 0,
    };
    let mut extra = AddonOption {
        id: "catupiry".into(),
        name: "Catupiry".into(),
        name_en: String::new(),
        name_es: String::new(),
        price_centavos: 800,
        position: 0,
        max_quantity: 1,
        is_available: true,
    };
    addon_groups::save(&shop.pool, &shop.est.id, &group, NOW)
        .await
        .unwrap();
    let save_size = |size: ProductVariation| {
        let (pool, scope, product_id) = (&shop.pool, shop.scope(), &product.id);
        async move {
            product_variations::save_with_scope(pool, scope, product_id, &size, NOW)
                .await
                .unwrap();
        }
    };
    let save_extra = |extra: AddonOption| {
        let (pool, scope) = (&shop.pool, shop.scope());
        async move {
            addon_options::save_with_scope(pool, scope, "borda", &extra, NOW)
                .await
                .unwrap();
        }
    };
    save_size(size.clone()).await;
    save_extra(extra.clone()).await;
    size.price_centavos = 5500;
    save_size(size.clone()).await;
    size.is_available = false;
    save_size(size).await;
    extra.price_centavos = 1000;
    save_extra(extra.clone()).await;
    extra.is_available = false;
    save_extra(extra).await;

    let space = |text: &str| text.replace('\u{a0}', " ");
    let shown: Vec<_> = shop
        .sentences("pt")
        .await
        .iter()
        .map(|s| space(s))
        .collect();
    assert_eq!(
        shown,
        [
            "Criou a categoria Pizzas",
            "Criou o produto Pizza <Calabresa>",
            "Mudou o preço de Pizza <Calabresa> de R$ 40,00 para R$ 45,00",
            "Mudou o preço de Pizza <Calabresa> (Grande) de R$ 50,00 para R$ 55,00",
            "Marcou Pizza <Calabresa> (Grande) como indisponível",
            "Mudou o preço de Borda: Catupiry de R$ 8,00 para R$ 10,00",
            "Marcou Borda: Catupiry como indisponível",
        ]
    );
    let body = shop.page("").await;
    assert!(!body.contains("<Calabresa>"));
    // The amounts are formatted again by the script for each language.
    assert!(body.contains("data-price-centavos=\"5000\""));
    assert!(body.contains("data-price-centavos=\"5500\""));
}

#[tokio::test]
async fn hours_settings_address_and_cover_are_told_as_what_they_are() {
    let shop = Bistro::open().await;
    let (pool, scope) = (&shop.pool, shop.scope());

    let mut settings = business_hours::load(pool, &shop.est.id)
        .await
        .unwrap()
        .settings;
    settings.minimum_centavos = 3000;
    settings.acceptance_minutes += 1;
    business_hours::save_settings_with_scope(pool, scope, &settings, NOW)
        .await
        .unwrap();
    let mut week: [Windows; 7] = Default::default();
    week[0] = "11:00-14:00".parse().unwrap();
    business_hours::save_weekly_with_scope(pool, scope, &week, NOW)
        .await
        .unwrap();
    let christmas = NaiveDate::from_ymd_opt(2030, 12, 25).unwrap();
    business_hours::save_exception_with_scope(pool, scope, christmas, &Windows::default(), NOW)
        .await
        .unwrap();
    business_hours::delete_exception_with_scope(pool, scope, christmas, NOW)
        .await
        .unwrap();

    let info = |show_address: bool, street: &'static str| MenuInfoInput {
        show_hours: true,
        show_service_modes: true,
        show_address,
        street,
        street_number: "10",
        complement: "",
        neighborhood: "Centro",
        city: "Cuiabá",
        uf: "MT",
        cep: "78000-000",
    };
    save_menu_info(pool, scope, info(false, "Rua A"))
        .await
        .unwrap();
    save_menu_info(pool, scope, info(true, "Rua A"))
        .await
        .unwrap();
    save_menu_info(pool, scope, info(true, "Rua B"))
        .await
        .unwrap();
    save_menu_info(pool, scope, info(true, "Rua B"))
        .await
        .unwrap();

    update_profile(
        pool,
        &shop.locks,
        &shop.est,
        UpdateEstablishmentInput {
            name: "Bistrô",
            slug: "bistro-novo",
            description: "",
            description_en: "",
            description_es: "",
            accent_color: "#263BE8",
            google_maps_url: Some("https://maps.google.com/?q=bistro"),
            google_review_url: Some("https://g.page/r/bistro/review"),
        },
        scope.actor,
    )
    .await
    .unwrap();
    upload_cover(pool, &shop.assets, scope, photo(10))
        .await
        .unwrap();
    remove_cover(pool, &shop.assets, scope).await.unwrap();
    remove_cover(pool, &shop.assets, scope).await.unwrap();

    assert_eq!(
        shop.sentences("pt").await,
        [
            "Alterou o pedido mínimo e o prazo de aceite dos pedidos",
            "Alterou os horários de funcionamento",
            "Alterou o horário de uma data especial",
            "Removeu o horário de uma data especial",
            "Alterou a exibição dos horários e a exibição de entrega e retirada",
            "Alterou o endereço do estabelecimento",
            "Alterou a exibição do endereço",
            "Alterou o endereço do estabelecimento",
            "Alterou o link do cardápio e os links do Google",
            "Atualizou a foto de capa",
            "Removeu a foto de capa",
        ]
    );
    // Every word changes with the language, without a reload.
    let english = shop.sentences("en").await;
    assert_eq!(
        (english[0].as_str(), english[4].as_str()),
        (
            "Changed the minimum order and the time to accept orders",
            "Changed the display of opening hours and the display of delivery and pickup",
        )
    );
    assert_eq!(
        shop.sentences("es").await[8],
        "Se hicieron cambios en el enlace del menú y los enlaces de Google"
    );
}

#[tokio::test]
async fn a_removed_member_keeps_the_email_until_the_account_is_deleted() {
    let shop = Bistro::open().await;
    let bob = shop.hire("bob@example.com", "waiter").await;
    let owner_id = &shop.owner.account.id;
    change_member_role(
        &shop.pool,
        &shop.est.id,
        owner_id,
        MemberRole::Owner,
        &bob.account.id,
        "cashier",
        None,
    )
    .await
    .unwrap();
    remove_member(
        &shop.pool,
        &shop.est.id,
        owner_id,
        MemberRole::Owner,
        &bob.account.id,
    )
    .await
    .unwrap();

    assert_eq!(
        shop.sentences("pt").await,
        [
            "Entrou na equipe como Garçom",
            "Alterou o papel de bob@example.com para Caixa",
            "Removeu bob@example.com da equipe (Caixa)",
        ]
    );
    assert_eq!(
        shop.sentences("en").await[2],
        "Removed bob@example.com from the team (Cashier)"
    );
    let people = |body: &str, language: &str| -> Vec<String> {
        paragraphs(body, "audit-person", language)
            .iter()
            .map(|line| line.rsplit_once(" · ").unwrap().0.to_owned())
            .collect()
    };
    let body = shop.page("").await;
    assert_eq!(people(&body, "pt"), ["Você", "Você", "bob@example.com"]);
    assert_eq!(people(&body, "es"), ["Tú", "Tú", "bob@example.com"]);

    sqlx::query("DELETE FROM accounts WHERE id = ?")
        .bind(&bob.account.id)
        .execute(&shop.pool)
        .await
        .unwrap();
    assert_eq!(
        shop.sentences("pt").await[2],
        "Removeu uma conta excluída da equipe (Caixa)"
    );
    let body = shop.page("").await;
    assert_eq!(people(&body, "pt")[2], "Conta excluída");
    assert_eq!(people(&body, "en")[2], "Deleted account");
}

#[tokio::test]
async fn the_assistant_records_only_the_settings_that_changed() {
    let shop = Bistro::open().await;
    sqlx::query(
        "INSERT INTO mcp_grants (id, establishment_id, account_id, client_id, resource, scope, access_hash, refresh_hash, access_expires_at, refresh_expires_at, created_at)
         VALUES ('grant', ?, ?, 'client', 'https://qrcardapio.com.br/mcp', 'menu.read menu.write', 'ah', 'rh', ?, ?, ?)",
    )
    .bind(&shop.est.id)
    .bind(&shop.owner.account.id)
    .bind(Utc::now().timestamp() + 3600)
    .bind(Utc::now().timestamp() + 7200)
    .bind(NOW)
    .execute(&shop.pool)
    .await
    .unwrap();
    let grant = mcp_oauth::Grant {
        id: "grant".into(),
        account_id: shop.owner.account.id.clone(),
        establishment_id: shop.est.id.clone(),
        scope: "menu.read menu.write".into(),
        preferred_locale: "pt-BR".into(),
    };
    // The assistant sends back everything that it read. The second call changes one text.
    for (key, description) in [("same", ""), ("other", "Massas da casa")] {
        let current = find_establishment_by_id(&shop.pool, &shop.est.id)
            .await
            .unwrap()
            .unwrap();
        mcp_account::apply_settings(
            &shop.pool,
            &grant,
            mcp_menu::Operation {
                key,
                hash: key,
                now: Utc::now().timestamp(),
                timestamp: &Utc::now().to_rfc3339(),
            },
            ValidatedAccountPatch {
                expected_updated_at: current.updated_at,
                name: Some(current.name),
                slug: Some(current.slug),
                description: Some(description.into()),
                description_en: Some(current.description_en),
                description_es: Some(current.description_es),
                accent_color: Some(current.accent_color),
                google_maps_url: Some(None),
                google_review_url: Some(None),
                preferred_locale: None,
            },
        )
        .await
        .unwrap();
    }
    assert_eq!(shop.sentences("pt").await, ["Alterou a descrição"]);
    let person = paragraphs(&shop.page("").await, "audit-person", "en").remove(0);
    assert!(person.starts_with("Assistant · You · "), "{person}");
}

#[tokio::test]
async fn a_menu_is_taken_offline_once_and_a_filter_without_results_says_so() {
    let shop = Bistro::open().await;
    let unpublish = || async {
        let est = find_establishment_by_id(&shop.pool, &shop.est.id)
            .await
            .unwrap()
            .unwrap();
        unpublish_establishment(&shop.pool, &shop.cfg, &shop.locks, &est, shop.scope().actor)
            .await
            .unwrap();
    };
    let empty = shop.page("").await;
    assert!(empty.contains("Nenhuma alteração registrada nos últimos 180 dias"));
    unpublish().await;
    publish_establishment(&shop.pool, &shop.cfg, &shop.locks, shop.scope())
        .await
        .unwrap();
    unpublish().await;
    unpublish().await;
    assert_eq!(
        shop.sentences("pt").await,
        ["Publicou o cardápio", "Tirou o cardápio do ar"]
    );

    assert!(shop.page("").await.contains(">Publicou o cardápio</span>"));

    let filtered = shop.page("?type=cover.changed").await;
    assert!(filtered.contains("Nenhuma alteração com esses filtros."));
    assert!(!filtered.contains("Nenhuma alteração registrada"));
    assert!(filtered.contains("data-i18n=\"audit.empty_filtered\""));
}

#[tokio::test]
async fn a_full_export_is_told_with_the_person_who_asked() {
    let shop = Bistro::open().await;
    qrcardapio::application::data_export::request_export(
        &shop.pool,
        &shop.est.id,
        &shop.owner.account.id,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    for (language, text) in [
        (
            "pt",
            "Pediu um arquivo com todos os dados do estabelecimento",
        ),
        (
            "en",
            "Requested a file with all the data of the establishment",
        ),
        (
            "es",
            "Se pidió un archivo con todos los datos del establecimiento",
        ),
    ] {
        assert_eq!(shop.sentences(language).await, [text]);
    }
    let page = shop.page("?type=data.exported").await;
    assert_eq!(paragraphs(&page, "audit-change", "pt").len(), 1);
    assert!(page.contains("data-i18n=\"audit.filter.data_exported\""));
}
