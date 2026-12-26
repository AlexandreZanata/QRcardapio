//! Webhook harness: one database with Connect tenants, a local receiver and a switchable DNS.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::connect::consumers::enqueue_event_with_catalog;
use qrcardapio::application::connect::dispatcher::deliver_pending_with_catalog;
use qrcardapio::application::connect::webhooks::{
    CreateWebhookInput, WebhookSecretResult, create_endpoint,
};
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::config::{Config, ConnectWebhookKey};
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::error::AppResult;
use qrcardapio::infrastructure::connect::ssrf::ResolveFuture;
use qrcardapio::infrastructure::connect::{HostResolver, WebhookSender};
use qrcardapio::infrastructure::database::queries::domain_events::StoredEvent;
use qrcardapio::infrastructure::database::{begin_immediate, init_pool};

use crate::fixtures::{ENFORCED, connect_catalog, grant_connect};
use crate::support::{config, owner};

/// Resolves every host to one address that a test can change between two lookups.
pub struct SwitchableResolver(Mutex<IpAddr>);

impl SwitchableResolver {
    pub fn set(&self, addr: &str) {
        *self.0.lock().unwrap() = addr.parse().unwrap();
    }
}

impl HostResolver for SwitchableResolver {
    fn resolve<'a>(&'a self, _host: &'a str, _port: u16) -> ResolveFuture<'a> {
        let addr = *self.0.lock().unwrap();
        Box::pin(async move { Ok(vec![addr]) })
    }
}

pub struct Tenant {
    pub id: String,
    pub owner_id: String,
    pub login: AuthSuccess,
}

#[derive(sqlx::FromRow)]
pub struct Delivery {
    pub event_seq: i64,
    pub status: String,
    pub attempts: i64,
    pub next_attempt_at_ms: i64,
    pub last_status_code: Option<i64>,
    pub last_error_code: Option<String>,
}

#[derive(sqlx::FromRow)]
pub struct Endpoint {
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub consecutive_failures: i64,
    pub secret_version: i64,
    pub previous_secret_version: Option<i64>,
}

pub struct Hub {
    _dir: TempDir,
    cfg: Config,
    pub pool: SqlitePool,
    pub cat: CommercialCatalog,
    pub enforcement: Enforcement,
    pub key: ConnectWebhookKey,
    pub resolver: Arc<SwitchableResolver>,
}

impl Hub {
    pub async fn new(resolves_to: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let key = ConnectWebhookKey::from_bytes([11u8; 32]);
        let mut cfg = config(&dir, true);
        cfg.connect_webhook_key = Some(key.clone());
        Self {
            _dir: dir,
            pool: init_pool(&cfg).await.unwrap(),
            cfg,
            cat: connect_catalog(Lifecycle::InternalPreview),
            enforcement: ENFORCED,
            key,
            resolver: Arc::new(SwitchableResolver(Mutex::new(resolves_to.parse().unwrap()))),
        }
    }

    pub async fn tenant(&self, slug: &str) -> Tenant {
        let (login, id) = owner(&self.pool, slug).await;
        grant_connect(&self.pool, &id, &login.account.id, 30).await;
        Tenant {
            id,
            owner_id: login.account.id.clone(),
            login,
        }
    }

    /// The application over the same database, with this DNS.
    pub fn app(&self) -> Router {
        build_router(
            AppState::new(self.cfg.clone(), self.pool.clone())
                .with_commercial_catalog(self.cat.clone())
                .with_connect_resolver(self.resolver.clone()),
        )
    }

    pub async fn save(
        &self,
        tenant: &Tenant,
        url: &str,
        event_types: &[&str],
        allow_loopback: bool,
    ) -> AppResult<WebhookSecretResult> {
        let event_types: Vec<String> = event_types.iter().map(|t| (*t).to_owned()).collect();
        create_endpoint(
            &self.pool,
            &self.cat,
            ENFORCED,
            Some(&self.key),
            self.resolver.as_ref(),
            allow_loopback,
            &tenant.id,
            &tenant.owner_id,
            MemberRole::Owner,
            CreateWebhookInput {
                form_id: None,
                label: "Receiver",
                url,
                event_types: &event_types,
            },
            Utc::now(),
        )
        .await
    }

    pub async fn enqueue(&self, event: &StoredEvent) {
        // Like the outbox worker. A read that later turns into a write fails while the sender writes.
        let mut tx = begin_immediate(&self.pool).await.unwrap();
        enqueue_event_with_catalog(&mut tx, event, &self.cat, self.enforcement)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    pub fn sender(&self) -> WebhookSender {
        WebhookSender::for_loopback_tests(self.key.clone(), self.resolver.clone())
    }

    pub async fn deliver(&self, now: DateTime<Utc>) -> usize {
        deliver_pending_with_catalog(&self.pool, &self.sender(), &self.cat, self.enforcement, now)
            .await
            .unwrap()
    }

    pub async fn make_due(&self) {
        sqlx::query("UPDATE connect_webhook_deliveries SET next_attempt_at_ms = 0")
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// State of the only endpoint.
    pub async fn endpoint(&self) -> Endpoint {
        sqlx::query_as(
            "SELECT enabled, disabled_reason, consecutive_failures, secret_version,
                    previous_secret_version
             FROM connect_webhook_endpoints",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    pub async fn deliveries(&self) -> Vec<Delivery> {
        sqlx::query_as(
            "SELECT event_seq, status, attempts, next_attempt_at_ms, last_status_code,
                    last_error_code
             FROM connect_webhook_deliveries ORDER BY event_seq",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }
}

pub fn order_event(seq: i64, est_id: &str, aggregate_id: &str) -> StoredEvent {
    StoredEvent {
        seq,
        event_id: Uuid::now_v7().to_string(),
        event_type: "OrderCreated".into(),
        event_version: 1,
        establishment_id: est_id.to_owned(),
        aggregate_type: "order".into(),
        aggregate_id: aggregate_id.to_owned(),
        correlation_id: Uuid::now_v7().to_string(),
        causation_id: None,
        occurred_at: Utc::now().to_rfc3339(),
        payload: json!({
            "order_id": aggregate_id, "channel": "delivery", "total_centavos": 2500,
            "item_count": 2, "catalog_version": 1
        })
        .to_string(),
    }
}

pub struct Call {
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Call {
    pub fn header(&self, name: &str) -> &str {
        self.headers[name].to_str().unwrap()
    }

    /// Timestamp and signature headers.
    pub fn signature(&self) -> (i64, &str) {
        (
            self.header("x-qrcardapio-timestamp").parse().unwrap(),
            self.header("x-qrcardapio-signature"),
        )
    }
}

/// HTTP server on loopback that stores each call when it arrives.
pub struct Receiver {
    pub url: String,
    calls: Arc<Mutex<Vec<Call>>>,
    status: Arc<AtomicU16>,
    /// Answers wait for it. A closed gate lets every answer through.
    gate: Arc<Semaphore>,
}

impl Receiver {
    pub async fn answering(status: StatusCode) -> Self {
        let receiver = Self::holding(status).await;
        receiver.release();
        receiver
    }

    /// Keeps every caller waiting until `release`.
    pub async fn holding(status: StatusCode) -> Self {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let status = Arc::new(AtomicU16::new(status.as_u16()));
        let gate = Arc::new(Semaphore::new(0));
        let (store, answer, wait) = (calls.clone(), status.clone(), gate.clone());
        let app = Router::new().route(
            "/hook",
            post(move |headers: HeaderMap, body: Bytes| async move {
                store.lock().unwrap().push(Call { headers, body });
                let _ = wait.acquire().await;
                StatusCode::from_u16(answer.load(Ordering::SeqCst)).unwrap()
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url,
            calls,
            status,
            gate,
        }
    }

    pub fn release(&self) {
        self.gate.close();
    }

    /// Changes the answer of the next calls.
    pub fn answer(&self, status: StatusCode) {
        self.status.store(status.as_u16(), Ordering::SeqCst);
    }

    pub fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    /// Takes the oldest call.
    pub fn take(&self) -> Call {
        self.calls.lock().unwrap().remove(0)
    }
}
