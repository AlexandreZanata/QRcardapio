use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::{NaiveDate, Utc};
use sqlx::Row;
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::admin::bootstrap_admin;
use qrcardapio::application::audit::prune_expired;
use qrcardapio::application::auth::register_owner;
use qrcardapio::application::establishments::{
    CreateEstablishmentInput, UpdateEstablishmentInput, create_establishment, update_profile,
};
use qrcardapio::application::menu_profile::{MenuInfoInput, save_menu_info};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product, delete_category, delete_product,
    toggle_product_availability, update_product,
};
use qrcardapio::application::operator::{GrantRequest, grant, revoke, set_operational_status};
use qrcardapio::application::publishing::{
    PublishLocks, publish_establishment, unpublish_establishment,
};
use qrcardapio::config::{Config, DbSynchronous, LogFormat};
use qrcardapio::domain::audit::{Actor, AuditAction, AuditScope, NewAuditEntry};
use qrcardapio::domain::entitlements::{GrantKind, OperationalStatus};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::audit::{append_at_ms_in, retention_cutoff_ms};
use qrcardapio::infrastructure::database::queries::{
    business_hours, connect_catalog_writes, find_establishment_by_id,
};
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

#[tokio::test]
async fn records_actions_from_member_integration_and_platform_without_operator_email() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let assets = AssetProcessor::new(cfg.media_dir());
    let locks = PublishLocks::default();
    let passwords = PasswordService::new();

    let admin = bootstrap_admin(
        &pool,
        &passwords,
        "ops-secret@qrcardapio.com.br",
        "AdminPass!123",
    )
    .await
    .unwrap();
    let owner = register_owner(
        &pool,
        &passwords,
        "dono@example.com",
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
            name: "Audit Bistro",
            slug: "audit-bistro",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    let scope = AuditScope::with_actor(&est.id, Actor::member(&owner.account.id));

    let cat = create_category(
        &pool,
        scope,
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
    .unwrap();
    let prod = create_product(
        &pool,
        &assets,
        scope,
        ProductInput {
            category_id: &cat.id,
            name: "Pizza <Calabresa>",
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
    )
    .await
    .unwrap();
    update_product(
        &pool,
        &assets,
        scope,
        &prod.id,
        ProductInput {
            category_id: &cat.id,
            name: "Pizza <Calabresa>",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "45,00",
            is_available: false,
            is_visible: true,
        },
        None,
        false,
    )
    .await
    .unwrap();
    toggle_product_availability(&pool, scope, &prod.id)
        .await
        .unwrap();
    publish_establishment(&pool, &cfg, &locks, scope)
        .await
        .unwrap();
    let est_live = find_establishment_by_id(&pool, &est.id)
        .await
        .unwrap()
        .unwrap();
    update_profile(
        &pool,
        &locks,
        &est_live,
        UpdateEstablishmentInput {
            name: "Audit Bistro Novo",
            slug: &est_live.slug,
            description: "Desc",
            description_en: "",
            description_es: "",
            accent_color: "#263BE8",
            google_maps_url: None,
            google_review_url: None,
        },
        Some(Actor::member(&owner.account.id)),
    )
    .await
    .unwrap();
    save_menu_info(
        &pool,
        scope,
        MenuInfoInput {
            show_hours: true,
            show_service_modes: false,
            show_address: true,
            street: "Rua A",
            street_number: "10",
            complement: "",
            neighborhood: "Centro",
            city: "Cuiabá",
            uf: "MT",
            cep: "78000-000",
        },
    )
    .await
    .unwrap();
    let mut week: [qrcardapio::domain::commerce::business_hours::Windows; 7] =
        std::array::from_fn(|_| Default::default());
    week[0] = "11:00-14:00".parse().unwrap();
    business_hours::save_weekly_with_scope(&pool, scope, &week, "2026-12-01T00:00:00Z")
        .await
        .unwrap();

    // Variation and addon option price changes emit product.price rows (not on initial insert).
    let var = qrcardapio::domain::commerce::catalog_options::ProductVariation {
        id: "var-audit-1".into(),
        name: "Grande".into(),
        name_en: String::new(),
        name_es: String::new(),
        price_centavos: 5000,
        position: 0,
        is_available: true,
    };
    qrcardapio::infrastructure::database::queries::product_variations::save_with_scope(
        &pool,
        scope,
        &prod.id,
        &var,
        "2026-12-01T00:00:00Z",
    )
    .await
    .unwrap();
    let mut var_upd = var;
    var_upd.price_centavos = 5500;
    qrcardapio::infrastructure::database::queries::product_variations::save_with_scope(
        &pool,
        scope,
        &prod.id,
        &var_upd,
        "2026-12-01T00:00:01Z",
    )
    .await
    .unwrap();

    let grp = qrcardapio::domain::commerce::catalog_options::AddonGroup {
        id: "grp-audit-1".into(),
        name: "Borda".into(),
        name_en: String::new(),
        name_es: String::new(),
        min_select: 0,
        max_select: 1,
        position: 0,
    };
    qrcardapio::infrastructure::database::queries::addon_groups::save(
        &pool,
        &est.id,
        &grp,
        "2026-12-01T00:00:00Z",
    )
    .await
    .unwrap();
    let opt = qrcardapio::domain::commerce::catalog_options::AddonOption {
        id: "opt-audit-1".into(),
        name: "Catupiry".into(),
        name_en: String::new(),
        name_es: String::new(),
        price_centavos: 800,
        position: 0,
        max_quantity: 1,
        is_available: true,
    };
    qrcardapio::infrastructure::database::queries::addon_options::save_with_scope(
        &pool,
        scope,
        &grp.id,
        &opt,
        "2026-12-01T00:00:00Z",
    )
    .await
    .unwrap();
    let mut opt_upd = opt;
    opt_upd.price_centavos = 1000;
    qrcardapio::infrastructure::database::queries::addon_options::save_with_scope(
        &pool,
        scope,
        &grp.id,
        &opt_upd,
        "2026-12-01T00:00:01Z",
    )
    .await
    .unwrap();

    // Kitchen screen availability change records actor_kind = 'kitchen_screen'.
    let revisions = qrcardapio::application::kitchen::revisions::KitchenRevisions::default();
    qrcardapio::application::kitchen::availability::set_product_availability(
        qrcardapio::application::kitchen::availability::AvailabilityContext {
            pool: &pool,
            config: &cfg,
            locks: &locks,
            revisions: &revisions,
            catalog: qrcardapio::domain::commercial::catalog(),
            enforcement: qrcardapio::application::entitlements::Enforcement::NotEnforced,
        },
        qrcardapio::application::kitchen::availability::AvailabilityRequest {
            establishment_id: &est.id,
            product_id: &prod.id,
            desired: false,
            actor: Some(Actor::kitchen_screen()),
        },
    )
    .await
    .unwrap();

    // MCP assistant product create + replay yields exactly 1 row (never doubled, never replayed).
    sqlx::query(
        "INSERT INTO mcp_grants (id, establishment_id, account_id, client_id, resource, scope, access_hash, refresh_hash, access_expires_at, refresh_expires_at, created_at)
         VALUES ('grant-aud', ?, ?, 'cli-aud', 'https://qrcardapio.com.br/mcp', 'menu.read menu.write', 'ah', 'rh', ?, ?, '2026-12-01T00:00:00Z')",
    )
    .bind(&est.id)
    .bind(&owner.account.id)
    .bind(Utc::now().timestamp() + 3600)
    .bind(Utc::now().timestamp() + 7200)
    .execute(&pool)
    .await
    .unwrap();
    let mcp_grant = qrcardapio::infrastructure::database::queries::mcp_oauth::Grant {
        id: "grant-aud".into(),
        account_id: owner.account.id.clone(),
        establishment_id: est.id.clone(),
        scope: "menu.read menu.write".into(),
        preferred_locale: "pt-BR".into(),
    };
    let mcp_changes = qrcardapio::domain::mcp_menu::ValidatedChanges {
        products: vec![qrcardapio::domain::product::Product {
            id: uuid::Uuid::now_v7().to_string(),
            establishment_id: est.id.clone(),
            category_id: cat.id.clone(),
            name: "MCP Item".into(),
            name_en: String::new(),
            name_es: String::new(),
            description: String::new(),
            description_en: String::new(),
            description_es: String::new(),
            price_centavos: 1900,
            image_asset_id: None,
            position: 6,
            is_available: true,
            is_visible: true,
            created_at: "2026-12-01T00:00:00Z".into(),
            updated_at: "2026-12-01T00:00:00Z".into(),
        }],
        ..Default::default()
    };
    let mcp_op = qrcardapio::infrastructure::database::queries::mcp_menu::Operation {
        key: "op-audit-1",
        hash: "hash-audit-1",
        now: Utc::now().timestamp(),
        timestamp: "2026-12-01T00:00:00Z",
    };
    qrcardapio::infrastructure::database::queries::mcp_menu::apply(
        &pool,
        &mcp_grant,
        mcp_op,
        mcp_changes,
    )
    .await
    .unwrap();
    qrcardapio::infrastructure::database::queries::mcp_menu::apply(
        &pool,
        &mcp_grant,
        qrcardapio::infrastructure::database::queries::mcp_menu::Operation {
            key: "op-audit-1",
            hash: "hash-audit-1",
            now: Utc::now().timestamp(),
            timestamp: "2026-12-01T00:00:00Z",
        },
        qrcardapio::domain::mcp_menu::ValidatedChanges::default(),
    )
    .await
    .unwrap();

    // OCR apply leaves 1 bulk row with quantity = 2.
    let ocr_rec = qrcardapio::application::ocr::extract_from_pasted_text(
        &pool,
        &est.id,
        "Suco 10,00\nAgua 5,00",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let ocr_items = vec![
        qrcardapio::domain::ocr::ApplyOcrItemInput {
            category_name: "Bebidas".into(),
            name: "Suco".into(),
            description: String::new(),
            price_raw: "10,00".into(),
            is_available: true,
        },
        qrcardapio::domain::ocr::ApplyOcrItemInput {
            category_name: "Bebidas".into(),
            name: "Agua".into(),
            description: String::new(),
            price_raw: "5,00".into(),
            is_available: true,
        },
    ];
    qrcardapio::application::ocr::apply_import(
        &pool,
        scope,
        &ocr_rec.id,
        &ocr_items,
        qrcardapio::domain::ocr::ApplyOcrOptions {
            reuse_existing_categories: true,
            mark_visible: true,
        },
        Locale::PtBr,
    )
    .await
    .unwrap();

    // Unit copy leaves 1 bulk row with quantity equal to copied products.
    let other_owner = register_owner(
        &pool,
        &passwords,
        "unit2@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let est_target = create_establishment(
        &pool,
        &other_owner.account.id,
        CreateEstablishmentInput {
            name: "Audit Unit 2",
            slug: "audit-unit-2",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'owner', ?)",
    )
    .bind(&est_target.id)
    .bind(&owner.account.id)
    .bind((Utc::now() + chrono::Duration::seconds(1)).to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    let copy_key = uuid::Uuid::new_v4().to_string();
    qrcardapio::infrastructure::database::queries::units_copy::copy_menu_between_units(
        &pool,
        qrcardapio::infrastructure::database::queries::units_copy::MenuCopy {
            source_est_id: &est.id,
            target_est_id: &est_target.id,
            account_id: &owner.account.id,
            idempotency_key: &copy_key,
            now: "2026-12-01T00:00:00Z",
            keys_expired_before: "2026-11-01T00:00:00Z",
        },
    )
    .await
    .unwrap();

    // Integration create produces exactly 1 ProductCreated row (never doubled).
    let mut tx = pool.begin().await.unwrap();
    let integ_prod = qrcardapio::domain::product::Product {
        id: uuid::Uuid::now_v7().to_string(),
        establishment_id: est.id.clone(),
        category_id: cat.id.clone(),
        name: "Integ Item".into(),
        name_en: String::new(),
        name_es: String::new(),
        description: String::new(),
        description_en: String::new(),
        description_es: String::new(),
        price_centavos: 1200,
        image_asset_id: None,
        position: 5,
        is_available: true,
        is_visible: true,
        created_at: "2026-12-01T00:00:00Z".into(),
        updated_at: "2026-12-01T00:00:00Z".into(),
    };
    connect_catalog_writes::create_product_in(&mut tx, &integ_prod)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Failed delete leaves no row.
    assert!(
        delete_product(&pool, &assets, scope, "missing-id")
            .await
            .is_err()
    );

    // Delete product and category record snapshot names.
    delete_product(&pool, &assets, scope, &prod.id)
        .await
        .unwrap();
    delete_category(&pool, &assets, scope, &cat.id)
        .await
        .unwrap();
    unpublish_establishment(
        &pool,
        &cfg,
        &locks,
        &est_live,
        Some(Actor::member(&owner.account.id)),
    )
    .await
    .unwrap();

    // Platform grant, revoke, and suspension never store or display the operator email.
    let today = Utc::now().date_naive();
    let gid = grant(
        &pool,
        GrantRequest {
            operator_email: &admin.email,
            establishment_slug: &est.slug,
            offer_code: "delivery",
            kind: GrantKind::InternalPreview,
            starts_on: today,
            ends_on: today + chrono::Duration::days(30),
            reason: "Motivo interno secreto",
        },
    )
    .await
    .unwrap();
    revoke(&pool, &admin.email, &est.slug, &gid).await.unwrap();
    set_operational_status(
        &pool,
        &admin.email,
        &est.slug,
        OperationalStatus::SuspendedAdmin,
        "Motivo secreto",
    )
    .await
    .unwrap();

    // Every write above left exactly the rows below, in this order.
    let recorded: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT actor_kind, action, subject_kind, details_json FROM establishment_audit_entries
         WHERE establishment_id = ? ORDER BY created_at_ms, id",
    )
    .bind(&est.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    let recorded: Vec<(&str, &str, &str, serde_json::Value)> = recorded
        .iter()
        .map(|(actor, action, subject, details)| {
            (
                actor.as_str(),
                action.as_str(),
                subject.as_deref().unwrap_or(""),
                details.as_deref().map_or(serde_json::Value::Null, |raw| {
                    serde_json::from_str(raw).unwrap()
                }),
            )
        })
        .collect();
    let nothing = serde_json::Value::Null;
    let grant_details = |action: &str| {
        serde_json::json!({
            "action": action, "grant_kind": "internal_preview", "offer": "delivery"
        })
    };
    assert_eq!(
        recorded,
        [
            ("member", "category.created", "category", nothing.clone()),
            ("member", "product.created", "product", nothing.clone()),
            ("member", "product.price", "product", nothing.clone()),
            (
                "member",
                "product.availability",
                "product",
                serde_json::json!({ "available": false })
            ),
            (
                "member",
                "product.availability",
                "product",
                serde_json::json!({ "available": true })
            ),
            (
                "member",
                "menu.published",
                "menu",
                serde_json::json!({ "version": 1 })
            ),
            (
                "member",
                "settings.changed",
                "",
                serde_json::json!({ "fields": ["name", "description"] })
            ),
            (
                "member",
                "settings.changed",
                "",
                serde_json::json!({ "fields": ["show_hours", "show_address"] })
            ),
            ("member", "address.changed", "", nothing.clone()),
            (
                "member",
                "hours.changed",
                "",
                serde_json::json!({ "part": "weekly" })
            ),
            ("member", "product.price", "variation", nothing.clone()),
            ("member", "product.price", "addon_option", nothing.clone()),
            (
                "kitchen_screen",
                "product.availability",
                "product",
                serde_json::json!({ "available": false })
            ),
            ("assistant", "product.created", "product", nothing.clone()),
            (
                "member",
                "product.created",
                "",
                serde_json::json!({ "source": "ocr" })
            ),
            ("integration", "product.created", "product", nothing.clone()),
            ("member", "product.removed", "product", nothing.clone()),
            ("member", "category.removed", "category", nothing.clone()),
            (
                "member",
                "menu.unpublished",
                "menu",
                serde_json::json!({ "version": 1 })
            ),
            (
                "platform",
                "platform.access",
                "grant",
                grant_details("granted")
            ),
            (
                "platform",
                "platform.access",
                "grant",
                grant_details("revoked")
            ),
            (
                "platform",
                "platform.access",
                "establishment",
                serde_json::json!({ "action": "suspended", "status": "suspended_admin" }),
            ),
        ]
    );

    let integ_created: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_audit_entries
         WHERE establishment_id = ? AND actor_kind = 'integration' AND action = 'product.created'",
    )
    .bind(&est.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(integ_created, 1);

    let price_row: (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT old_centavos, new_centavos FROM establishment_audit_entries
         WHERE establishment_id = ? AND action = 'product.price' AND subject_kind = 'product'",
    )
    .bind(&est.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(price_row, (Some(4000), Some(4500)));

    let option_prices: Vec<(String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT subject_kind, old_centavos, new_centavos FROM establishment_audit_entries
         WHERE establishment_id = ? AND action = 'product.price' AND subject_kind IN ('variation', 'addon_option')
         ORDER BY subject_kind ASC",
    )
    .bind(&est.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        option_prices,
        vec![
            ("addon_option".to_string(), Some(800), Some(1000)),
            ("variation".to_string(), Some(5000), Some(5500)),
        ]
    );

    let mcp_created: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_audit_entries
         WHERE establishment_id = ? AND actor_kind = 'assistant' AND action = 'product.created'",
    )
    .bind(&est.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mcp_created, 1);

    let kitchen_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_audit_entries
         WHERE establishment_id = ? AND actor_kind = 'kitchen_screen' AND action = 'product.availability'",
    )
    .bind(&est.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kitchen_rows, 1);

    let ocr_qty: Option<i64> = sqlx::query_scalar(
        "SELECT quantity FROM establishment_audit_entries
         WHERE establishment_id = ? AND action = 'product.created' AND details_json LIKE '%ocr%'",
    )
    .bind(&est.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ocr_qty, Some(2));

    let copy_qty: Option<i64> = sqlx::query_scalar(
        "SELECT quantity FROM establishment_audit_entries
         WHERE establishment_id = ? AND action = 'product.created' AND details_json LIKE '%unit_copy%'",
    )
    .bind(&est_target.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(copy_qty.unwrap_or(0) >= 2);

    let app = build_router(AppState::new(cfg, pool.clone()));
    let resp = app
        .oneshot(
            Request::get("/dashboard/audit")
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
        to_bytes(resp.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("R$ 40,00"));
    assert!(body.contains("R$ 45,00"));
    assert!(body.contains("&#60;Calabresa&#62;") || body.contains("&lt;Calabresa&gt;"));
    assert!(!body.contains("<Calabresa>"));
    assert!(!body.contains("ops-secret@qrcardapio.com.br"));
    assert!(!body.contains("Motivo interno secreto"));
    assert!(body.contains("Plataforma"));
    assert!(body.contains("Integração"));
}

#[tokio::test]
async fn owner_only_isolation_pagination_retention_unknown_action_and_deleted_account() {
    let dir = TempDir::new().unwrap();
    let cfg = test_config(&dir);
    let pool = init_pool(&cfg).await.unwrap();
    let passwords = PasswordService::new();

    let owner_a = register_owner(
        &pool,
        &passwords,
        "aud-a@example.com",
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
            name: "Est A",
            slug: "est-a",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    let owner_b = register_owner(
        &pool,
        &passwords,
        "aud-b@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    let est_b = create_establishment(
        &pool,
        &owner_b.account.id,
        CreateEstablishmentInput {
            name: "Est B",
            slug: "est-b",
            description: "",
            accent_color: "#263BE8",
        },
    )
    .await
    .unwrap();
    let ghost = register_owner(
        &pool,
        &passwords,
        "ghost@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();

    // 51 entries with identical created_at_ms must paginate cleanly into 50 + 1.
    let now_ms = Utc::now().timestamp_millis();
    let mut tx = pool.begin().await.unwrap();
    for _ in 0..51 {
        append_at_ms_in(
            &mut tx,
            &est_a.id,
            "member",
            Some(&ghost.account.id),
            NewAuditEntry::new(AuditAction::HoursChanged),
            now_ms,
        )
        .await
        .unwrap();
    }
    // 181-day entry (hidden and pruned) and 179-day entry (kept).
    let day_ms = 86_400_i64 * 1000;
    append_at_ms_in(
        &mut tx,
        &est_a.id,
        "member",
        Some(&owner_a.account.id),
        NewAuditEntry::new(AuditAction::CoverChanged),
        now_ms - 181 * day_ms,
    )
    .await
    .unwrap();
    append_at_ms_in(
        &mut tx,
        &est_a.id,
        "member",
        Some(&owner_a.account.id),
        NewAuditEntry::new(AuditAction::AddressChanged),
        now_ms - 179 * day_ms,
    )
    .await
    .unwrap();
    // Tenant B entry must never leak to A.
    append_at_ms_in(
        &mut tx,
        &est_b.id,
        "member",
        Some(&owner_b.account.id),
        NewAuditEntry::new(AuditAction::MenuPublished),
        now_ms,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Unknown action (newer binary, then rollback) must render neutrally.
    sqlx::query(
        "INSERT INTO establishment_audit_entries (id, establishment_id, actor_kind, action, created_at_ms)
         VALUES ('0000-unknown', ?, 'platform', 'future.unknown_action', ?)",
    )
    .bind(&est_a.id)
    .bind(now_ms - day_ms)
    .execute(&pool)
    .await
    .unwrap();

    // Deleting ghost account must succeed (trigger does NOT block actor_account_id SET NULL).
    sqlx::query("DELETE FROM accounts WHERE id = ?")
        .bind(&ghost.account.id)
        .execute(&pool)
        .await
        .unwrap();

    // Manager gets 403 on /dashboard/audit.
    let manager = register_owner(
        &pool,
        &passwords,
        "mgr@example.com",
        "StrongPass!123",
        "StrongPass!123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO establishment_members (account_id, establishment_id, member_role, created_at)
         VALUES (?, ?, 'manager', '2026-12-01T00:00:00Z')",
    )
    .bind(&manager.account.id)
    .bind(&est_a.id)
    .execute(&pool)
    .await
    .unwrap();

    let app = build_router(AppState::new(cfg, pool.clone()));
    let mgr_resp = app
        .clone()
        .oneshot(
            Request::get("/dashboard/audit")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", manager.raw_session_token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mgr_resp.status(), StatusCode::FORBIDDEN);

    let page1 = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/dashboard/audit?person={}&type=unknown",
                owner_b.account.id
            ))
            .header(
                header::COOKIE,
                format!("qr_session={}", owner_a.raw_session_token),
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page1.status(), StatusCode::OK);
    let body1 = String::from_utf8(
        to_bytes(page1.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body1.contains("Conta excluída"));
    assert!(body1.contains("Ver mais antigas"));
    assert!(!body1.contains("Publicou o cardápio"));

    // Extract cursor link and load page 2.
    let marker = "href=\"/dashboard/audit?before=";
    let start = body1.find(marker).unwrap() + marker.len();
    let end = body1[start..].find('"').unwrap() + start;
    let before = &body1[start..end];
    let page2 = app
        .oneshot(
            Request::get(format!("/dashboard/audit?before={before}"))
                .header(
                    header::COOKIE,
                    format!("qr_session={}", owner_a.raw_session_token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body2 = String::from_utf8(
        to_bytes(page2.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body2.contains("Fez uma alteração"));
    assert!(body2.contains("Alterou o endereço do estabelecimento"));
    assert!(!body2.contains("Atualizou a foto de capa"));

    // Prune deletes the 181-day entry and preserves the 179-day entry.
    let pruned = prune_expired(&pool).await.unwrap();
    assert_eq!(pruned, 1);

    // Query plans use the audit indexes without scanning or temp sorting.
    let cutoff = retention_cutoff_ms(now_ms);
    for sql in [
        "EXPLAIN QUERY PLAN SELECT id FROM establishment_audit_entries
         WHERE establishment_id = ? AND created_at_ms >= ?
         ORDER BY created_at_ms DESC, id DESC LIMIT 51",
        "EXPLAIN QUERY PLAN SELECT id FROM establishment_audit_entries
         WHERE establishment_id = ? AND action = 'hours.changed' AND created_at_ms >= ?
         ORDER BY created_at_ms DESC, id DESC LIMIT 51",
        "EXPLAIN QUERY PLAN SELECT id FROM establishment_audit_entries
         WHERE establishment_id = ? AND actor_account_id = 'x' AND created_at_ms >= ?
         ORDER BY created_at_ms DESC, id DESC LIMIT 51",
    ] {
        let rows = sqlx::query(sql)
            .bind(&est_a.id)
            .bind(cutoff)
            .fetch_all(&pool)
            .await
            .unwrap();
        let plan: String = rows
            .iter()
            .map(|r| r.get::<String, _>("detail"))
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(plan.contains("SEARCH"), "expected SEARCH in plan: {plan}");
        assert!(
            !plan.contains("TEMP B-TREE FOR ORDER BY"),
            "unexpected sort in plan: {plan}"
        );
    }
    let _ = NaiveDate::from_ymd_opt(2026, 12, 1);
}
