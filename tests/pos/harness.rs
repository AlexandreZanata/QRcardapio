//! Fixtures of the QR POS suites: one establishment with a grant, an owner who is an
//! operator, and one cash register.

use std::sync::Arc;

use axum::Router;
use http_body_util::BodyExt;
use sqlx::SqlitePool;
use tempfile::TempDir;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product,
};
use qrcardapio::application::pos::sales::SaleLineInput;
use qrcardapio::application::pos::setup;
use qrcardapio::domain::commerce::order::OrderItemSelection;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::pos::DiscountInput;
use qrcardapio::domain::pos::tenders::{TenderInput, TenderMethod};
use qrcardapio::error::AppResult;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::domain_events::{self, StoredEvent};
use qrcardapio::infrastructure::database::queries::pos_sessions::PosCashSession;
use qrcardapio::infrastructure::security::PasswordService;

use crate::support;

pub const ENFORCED: Enforcement = Enforcement::Enforced {
    environment: "production",
};

pub fn pos_catalog(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut catalog = catalog().clone();
    for module in &mut catalog.modules {
        if module.code == "pos" {
            module.lifecycle = lifecycle;
        }
    }
    catalog
}

/// i18n key of a refusal, or `"ok"`.
pub fn key<T>(result: AppResult<T>) -> &'static str {
    result.err().map_or("ok", |error| error.i18n_key())
}

/// A staff member acting on the counter.
pub struct Member {
    pub login: AuthSuccess,
    pub role: MemberRole,
}

impl Member {
    pub fn id(&self) -> &str {
        &self.login.account.id
    }
}

pub struct Pos {
    pub dir: Arc<TempDir>,
    pub pool: SqlitePool,
    pub app: Router,
    pub catalog: CommercialCatalog,
    pub passwords: PasswordService,
    pub est: String,
    pub owner: Member,
    pub register_id: String,
}

/// One sale to register. The defaults are the plain case, and tests change what they check.
pub struct Sale<'a> {
    pub session_id: &'a str,
    pub key: &'a str,
    pub lines: Vec<SaleLineInput>,
    pub order_discount: DiscountInput,
    pub approver: Option<(&'a str, &'a str)>,
    pub tenders: Vec<TenderInput>,
    pub complete_now: bool,
}

impl<'a> Sale<'a> {
    pub fn of(
        session: &'a PosCashSession,
        key: &'a str,
        product_id: &str,
        tenders: Vec<TenderInput>,
    ) -> Self {
        Self {
            session_id: &session.id,
            key,
            lines: vec![line(product_id, 1, DiscountInput::None)],
            order_discount: DiscountInput::None,
            approver: None,
            tenders,
            complete_now: true,
        }
    }

    pub fn kept_open(mut self) -> Self {
        self.complete_now = false;
        self
    }
}

pub fn line(product_id: &str, quantity: i64, discount: DiscountInput) -> SaleLineInput {
    SaleLineInput {
        selection: OrderItemSelection {
            product_id: product_id.to_owned(),
            variation_id: None,
            quantity,
            addons: Vec::new(),
            half: None,
        },
        discount,
    }
}

pub fn cash(amount_centavos: i64, tendered_centavos: i64) -> TenderInput {
    TenderInput {
        method: TenderMethod::Cash,
        amount_centavos,
        tendered_centavos: Some(tendered_centavos),
    }
}

pub fn pix(amount_centavos: i64) -> TenderInput {
    TenderInput {
        method: TenderMethod::Pix,
        amount_centavos,
        tendered_centavos: None,
    }
}

pub fn card(amount_centavos: i64) -> TenderInput {
    TenderInput {
        method: TenderMethod::Card,
        ..pix(amount_centavos)
    }
}

impl Pos {
    pub async fn new(slug: &str) -> Self {
        let dir = Arc::new(TempDir::new().unwrap());
        let config = support::config(&dir, true);
        let pool = init_pool(&config).await.unwrap();
        let catalog = pos_catalog(Lifecycle::InternalPreview);
        let app = build_router(
            AppState::new(config, pool.clone()).with_commercial_catalog(catalog.clone()),
        );
        Self::create(dir, pool, app, catalog, slug).await
    }

    /// Another establishment of the same deployment.
    pub async fn neighbour(&self, slug: &str) -> Self {
        Self::create(
            self.dir.clone(),
            self.pool.clone(),
            self.app.clone(),
            self.catalog.clone(),
            slug,
        )
        .await
    }

    async fn create(
        dir: Arc<TempDir>,
        pool: SqlitePool,
        app: Router,
        catalog: CommercialCatalog,
        slug: &str,
    ) -> Self {
        let (login, est) = support::owner(&pool, slug).await;
        grant(&pool, &est, "pos", &login.account.id).await;
        let mut pos = Self {
            dir,
            pool,
            app,
            catalog,
            passwords: PasswordService::new(),
            est,
            owner: Member {
                login,
                role: MemberRole::Owner,
            },
            register_id: String::new(),
        };
        pos.operator(pos.owner.id(), "OWN").await.unwrap();
        pos.register_id = pos.register("Caixa 1").await;
        pos
    }

    pub async fn operator(&self, account_id: &str, code: &str) -> AppResult<()> {
        setup::upsert_operator(
            &self.pool,
            &self.catalog,
            ENFORCED,
            &self.est,
            MemberRole::Owner,
            account_id,
            code,
        )
        .await
        .map(|_| ())
    }

    pub async fn register(&self, name: &str) -> String {
        setup::create_register(
            &self.pool,
            &self.catalog,
            ENFORCED,
            &self.est,
            MemberRole::Owner,
            name,
        )
        .await
        .unwrap()
        .id
    }

    pub async fn manager(&self, email: &str) -> Member {
        Member {
            login: support::manager(&self.pool, &self.est, email).await,
            role: MemberRole::Manager,
        }
    }

    pub async fn cashier(&self, email: &str) -> Member {
        let login = register_owner(
            &self.pool,
            &self.passwords,
            email,
            "TestPassword123",
            "TestPassword123",
            Locale::PtBr,
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
             VALUES (?, ?, 'cashier', datetime('now'))",
        )
        .bind(&self.est)
        .bind(&login.account.id)
        .execute(&self.pool)
        .await
        .unwrap();
        Member {
            login,
            role: MemberRole::Cashier,
        }
    }

    pub async fn product(&self, name: &str, price_centavos: i64) -> String {
        let category = create_category(
            &self.pool,
            &self.est,
            CategoryInput {
                name,
                name_en: name,
                name_es: name,
                description: "",
                description_en: "",
                description_es: "",
                is_visible: true,
            },
        )
        .await
        .unwrap();
        let assets = AssetProcessor::new(self.dir.path().join("media"));
        create_product(
            &self.pool,
            &assets,
            &self.est,
            ProductInput {
                category_id: &category.id,
                name,
                name_en: name,
                name_es: name,
                description: "",
                description_en: "",
                description_es: "",
                price_raw: &format!("{},{:02}", price_centavos / 100, price_centavos % 100),
                is_available: true,
                is_visible: true,
            },
            None,
        )
        .await
        .unwrap()
        .id
    }

    /// A number read with the establishment id bound to the only parameter.
    pub async fn number(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .bind(&self.est)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    pub async fn events(&self, kind: &str) -> Vec<StoredEvent> {
        domain_events::list_for_establishment(&self.pool, &self.est)
            .await
            .unwrap()
            .into_iter()
            .filter(|event| event.event_type == kind)
            .collect()
    }

    pub async fn suspend(&self) {
        sqlx::query(
            "INSERT INTO establishment_operational_states (establishment_id, status, reason, changed_by_account_id, changed_at)
             VALUES (?, 'suspended_admin', 'test suspension', ?, datetime('now'))",
        )
        .bind(&self.est)
        .bind(self.owner.id())
        .execute(&self.pool)
        .await
        .unwrap();
    }
}

pub async fn grant(pool: &SqlitePool, est: &str, module: &str, granted_by: &str) {
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', ?, 'internal_preview',
                   date('now', '-5 day'), date('now', '+10 day'), 'pos test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est)
    .bind(module)
    .bind(granted_by)
    .execute(pool)
    .await
    .unwrap();
}

pub async fn body(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}
