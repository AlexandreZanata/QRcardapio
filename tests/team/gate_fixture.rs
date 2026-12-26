//! An establishment with every module granted, a little data and one person per staff role.

use sqlx::SqlitePool;
use tempfile::TempDir;
use uuid::Uuid;

use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::kitchen::stations::{self, StationInput};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product,
};
use qrcardapio::application::ocr::extract_from_pasted_text;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;

use crate::support::{assign_role_via_invite, manager, owner};
use crate::{grant_module, setup, standalone_user};

pub(crate) struct Gate {
    /// Keeps the database file until the test ends.
    _dir: TempDir,
    pub pool: SqlitePool,
    pub app: axum::Router,
    pub est: String,
    pub owner: AuthSuccess,
    pub manager: AuthSuccess,
    /// Waiter, cashier, kitchen operator and courier.
    pub staff: Vec<(MemberRole, AuthSuccess)>,
    pub category: String,
    pub product: String,
    pub import: String,
    pub station: String,
    pub table: String,
    pub session: String,
}

impl Gate {
    pub fn staff(&self, role: MemberRole) -> &AuthSuccess {
        &self.staff.iter().find(|(r, _)| *r == role).unwrap().1
    }
}

pub(crate) async fn gate(slug: &str) -> Gate {
    let (dir, pool, app) = setup(true).await;
    let (owner_login, est) = owner(&pool, slug).await;
    let manager_login = manager(&pool, &est, &format!("{slug}-mgr@example.test")).await;
    for module in [
        "menu",
        "delivery",
        "tables",
        "kitchen",
        "fleet",
        "loyalty",
        "analytics",
        "pos",
        "connect",
    ] {
        grant_module(&pool, &est, &owner_login.account.id, module).await;
    }
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'addon', 'custom_domain', 'internal_preview',
                   date('now', '-1 day'), date('now', '+30 day'), 'team test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&owner_login.account.id)
    .execute(&pool)
    .await
    .unwrap();

    let category = create_category(
        &pool,
        &est,
        CategoryInput {
            name: "Bebidas",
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
    let product = create_product(
        &pool,
        &AssetProcessor::new(dir.path().join("media")),
        &est,
        ProductInput {
            category_id: &category.id,
            name: "Cafe",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "12,00",
            is_available: true,
            is_visible: true,
        },
        None,
    )
    .await
    .unwrap();
    let import = extract_from_pasted_text(&pool, &est, "Suco - 8,00", Locale::PtBr)
        .await
        .unwrap();
    let station = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est,
            sector_id: None,
            name: "Chapa",
            is_default: true,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 0,
        },
    )
    .await
    .unwrap();
    let courier = couriers::create_courier(
        &pool,
        CourierInput {
            establishment_id: &est,
            display_name: "Moto Gate",
            phone: "11999990001",
            vehicle_kind: "motorcycle",
            fee_per_delivery_centavos: 700,
        },
    )
    .await
    .unwrap();
    // A storefront that was published once keeps its order history open.
    sqlx::query(
        "INSERT INTO storefronts (establishment_id, status, published_version, updated_at)
         VALUES (?, 'unpublished', 1, datetime('now'))",
    )
    .bind(&est)
    .execute(&pool)
    .await
    .unwrap();
    let table = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO restaurant_tables (id, establishment_id, label, area, capacity, position, is_active, created_at, updated_at)
         VALUES (?, ?, 'Mesa 1', '', 4, 0, 1, datetime('now'), datetime('now'))",
    )
    .bind(&table)
    .bind(&est)
    .execute(&pool)
    .await
    .unwrap();
    let session = open_table_session(&pool, &est, &table, &owner_login.account.id).await;

    let mut staff = Vec::new();
    for role in [
        MemberRole::Waiter,
        MemberRole::Cashier,
        MemberRole::KitchenOperator,
        MemberRole::Courier,
    ] {
        let email = format!("{slug}-{}@example.test", role.as_str().replace('_', "-"));
        let mut login = standalone_user(&pool, &email).await;
        assign_role_via_invite(
            &pool,
            &est,
            &owner_login,
            MemberRole::Owner,
            &mut login,
            role.as_str(),
            (role == MemberRole::Courier).then_some(courier.as_str()),
        )
        .await;
        staff.push((role, login));
    }
    Gate {
        _dir: dir,
        pool,
        app,
        est,
        owner: owner_login,
        manager: manager_login,
        staff,
        category: category.id,
        product: product.id,
        import: import.id,
        station,
        table,
        session,
    }
}

async fn open_table_session(pool: &SqlitePool, est: &str, table: &str, account: &str) -> String {
    let session = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO table_sessions (id, establishment_id, table_id, state, version, business_date, opened_by_account_id, opened_at, updated_at)
         VALUES (?, ?, ?, 'open', 1, date('now'), ?, datetime('now'), datetime('now'))",
    )
    .bind(&session)
    .bind(est)
    .bind(table)
    .bind(account)
    .execute(pool)
    .await
    .unwrap();
    session
}
