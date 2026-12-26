//! Phase 12 custom domains integration tests (ADR-018). No test leaves the machine: domain
//! verification goes through `FakeVerifier`, or through a DNS server on the loopback address.

#[path = "custom_domains/ask.rs"]
mod ask;
#[path = "custom_domains/canonical.rs"]
mod canonical;
#[path = "custom_domains/dns_txt.rs"]
mod dns_txt;
#[path = "custom_domains/hosting.rs"]
mod hosting;
#[path = "custom_domains/management.rs"]
mod management;
#[path = "commercial/support.rs"]
mod support;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::custom_domains::dns_txt::TXT_MISMATCH;
use qrcardapio::application::custom_domains::verifier::{BoxVerifyFuture, DomainVerifier};
use qrcardapio::application::custom_domains::{self, CustomDomainHostMap};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product,
};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::domain_events;
use support::*;

const BASE_URL: &str = "https://menu.example.test";

#[derive(Clone)]
struct FakeVerifier {
    result: Arc<Mutex<Result<(), &'static str>>>,
    /// Tokens published for the hostname, as in a DNS zone. `None` accepts any token.
    published: Arc<Mutex<Option<Vec<String>>>>,
    calls: Arc<Mutex<usize>>,
}

impl FakeVerifier {
    fn allow() -> Self {
        Self {
            result: Arc::new(Mutex::new(Ok(()))),
            published: Arc::default(),
            calls: Arc::default(),
        }
    }

    fn set(&self, next: Result<(), &'static str>) {
        *self.result.lock().unwrap() = next;
    }

    fn publish(&self, tokens: Vec<String>) {
        *self.published.lock().unwrap() = Some(tokens);
    }

    fn call_count(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}

impl DomainVerifier for FakeVerifier {
    fn verify<'a>(&'a self, _hostname: &'a str, token: &'a str) -> BoxVerifyFuture<'a> {
        let published = self.published.lock().unwrap();
        let found = published
            .as_ref()
            .is_none_or(|tokens| tokens.iter().any(|published| published == token));
        let result = if found {
            *self.result.lock().unwrap()
        } else {
            Err(TXT_MISMATCH)
        };
        *self.calls.lock().unwrap() += 1;
        Box::pin(async move { result })
    }
}

fn domain_catalog(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for addon in &mut cat.addons {
        if addon.code == "custom_domain" {
            addon.lifecycle = lifecycle;
        }
    }
    cat
}

struct Domains {
    _dir: TempDir,
    pool: SqlitePool,
    state: AppState,
    verifier: FakeVerifier,
    hosts: CustomDomainHostMap,
    app: Router,
}

impl Domains {
    async fn new(lifecycle: Lifecycle) -> Self {
        Self::with_mcp(lifecycle, false).await
    }

    async fn with_mcp(lifecycle: Lifecycle, mcp_enabled: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let mut cfg = config(&dir, true);
        cfg.mcp_enabled = mcp_enabled;
        cfg.custom_domain_ipv4 = Some("203.0.113.10".parse().unwrap());
        let pool = init_pool(&cfg).await.unwrap();
        let verifier = FakeVerifier::allow();
        let state = AppState::new(cfg, pool.clone())
            .with_commercial_catalog(domain_catalog(lifecycle))
            .with_domain_verifier(Arc::new(verifier.clone()));
        Self {
            _dir: dir,
            pool,
            verifier,
            hosts: state.custom_domains.clone(),
            app: build_router(state.clone()),
            state,
        }
    }

    /// Owner of a new establishment that holds the `custom_domain` add-on.
    async fn entitled_owner(&self, slug: &str) -> (AuthSuccess, String) {
        let (login, est) = owner(&self.pool, slug).await;
        self.grant("custom_domain", "addon", &est, &login).await;
        (login, est)
    }

    async fn grant(&self, code: &str, kind: &str, est: &str, by: &AuthSuccess) {
        sqlx::query(
            "INSERT INTO entitlement_grants (
                id, establishment_id, offer_kind, offer_code, grant_kind,
                starts_on, ends_on, reason, granted_by_account_id, created_at
             ) VALUES (?, ?, ?, ?, 'internal_preview',
                       date('now', '-1 day'), date('now', '+30 day'), 'domain test', ?,
                       datetime('now'))",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(est)
        .bind(kind)
        .bind(code)
        .bind(&by.account.id)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// Adds and verifies a hostname, returning the domain id.
    async fn verified(&self, login: &AuthSuccess, est: &str, hostname: &str) -> String {
        let domain = custom_domains::add_domain(&self.pool, est, BASE_URL, hostname)
            .await
            .unwrap();
        let verified = self.act(login, &domain.id, "verify").await;
        assert_eq!(verified, StatusCode::SEE_OTHER);
        domain.id
    }

    async fn act(&self, login: &AuthSuccess, domain_id: &str, action: &str) -> StatusCode {
        let path = format!("/dashboard/domains/{domain_id}/{action}");
        let form = format!("_csrf={}", login.csrf_token);
        post_form(&self.app, login, &path, form).await.status()
    }

    async fn statuses(&self, est: &str) -> Vec<String> {
        let rows = custom_domains::list_domains(&self.pool, est).await.unwrap();
        rows.into_iter().map(|row| row.status).collect()
    }

    async fn domain_events(&self, est: &str) -> Vec<String> {
        domain_events::list_for_establishment(&self.pool, est)
            .await
            .unwrap()
            .into_iter()
            .filter(|event| event.event_type == "CustomDomainChanged")
            .map(|event| event.payload)
            .collect()
    }

    async fn add_product(&self, est: &str, name: &str) {
        let category = create_category(
            &self.pool,
            est,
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
        create_product(
            &self.pool,
            &self.state.assets,
            est,
            ProductInput {
                category_id: &category.id,
                name,
                name_en: "",
                name_es: "",
                description: "",
                description_en: "",
                description_es: "",
                price_raw: "42,00",
                is_available: true,
                is_visible: true,
            },
            None,
        )
        .await
        .unwrap();
    }

    async fn publish(&self, est: &str) {
        let canonical = custom_domains::active_canonical_origin(
            &self.pool,
            &self.state.commercial_catalog,
            self.state.billing.enforcement(),
            est,
        )
        .await
        .unwrap();
        qrcardapio::application::publishing::publish_establishment_with_canonical(
            &self.pool,
            &self.state.config,
            &self.state.publish_locks,
            est,
            canonical.as_deref(),
        )
        .await
        .unwrap();
    }

    fn live_html(&self, slug: &str) -> String {
        let dir = self.state.config.published_dir().join(slug);
        std::fs::read_to_string(dir.join("index.html")).unwrap()
    }

    async fn visit(&self, host: &str, path: &str) -> Response {
        let request = Request::get(path).header(header::HOST, host);
        self.app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn ask(&self, domain: &str) -> StatusCode {
        let loopback = "127.0.0.1:45000".parse().unwrap();
        self.ask_from(domain, Some(loopback), None).await
    }

    async fn ask_from(
        &self,
        domain: &str,
        peer: Option<SocketAddr>,
        extra_header: Option<(&str, &str)>,
    ) -> StatusCode {
        let mut builder = Request::get(format!("/internal/tls/ask?domain={domain}"));
        if let Some((name, value)) = extra_header {
            builder = builder.header(name, value);
        }
        let mut request = builder.body(Body::empty()).unwrap();
        if let Some(addr) = peer {
            request.extensions_mut().insert(ConnectInfo(addr));
        }
        self.app.clone().oneshot(request).await.unwrap().status()
    }
}

async fn body_text(resp: Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}
