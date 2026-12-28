//! Integration tests for general phone Web Push notifications (QR Core `notifications`, ADR-035).

#[path = "commercial/support.rs"]
mod support;

#[path = "notifications/kinds_and_text.rs"]
mod kinds_and_text;

#[path = "notifications/automatic_acceptance.rs"]
mod automatic_acceptance;

#[path = "notifications/access_and_concurrency.rs"]
mod access_and_concurrency;

#[path = "notifications/http_and_sweep.rs"]
mod http_and_sweep;

#[path = "notifications/customer.rs"]
mod customer;

#[path = "notifications/devices.rs"]
mod device_routes;

#[path = "notifications/gone_address.rs"]
mod gone_address;

#[path = "notifications/isolation.rs"]
mod isolation;

#[path = "notifications/offers_before_send.rs"]
mod offers_before_send;

#[path = "notifications/pages.rs"]
mod pages;

#[path = "notifications/sender_loop.rs"]
mod sender_loop;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, header};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::notifications::devices::{self, BrowserInput};
use qrcardapio::application::notifications::send::{Outgoing, deliver_pending};
use qrcardapio::domain::commercial::{CommercialCatalog, catalog};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::events::{EventType, NewEvent};
use qrcardapio::domain::notifications::{NotificationKind, PushProvider, Surface};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::database::queries::notification_device_registration::{
    DeviceRegistration, register_device,
};
use qrcardapio::infrastructure::database::queries::{
    domain_events, notification_orders, notification_queue,
};
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use qrcardapio::infrastructure::security::{PasswordService, sha256_hex};
use qrcardapio::infrastructure::web_push::{DeliveryResult, PushSubscription};

pub const TEST_KEY: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
pub const TEST_AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
pub const TEST_VAPID_PUBLIC: &str = "BDemoVapidPublicKeyForNotificationsTests_0123456789abcdef";
pub const ENFORCEMENT: Enforcement = Enforcement::Enforced {
    environment: "sandbox",
};

pub struct Fixture {
    pub _dir: TempDir,
    pub pool: SqlitePool,
    pub app: Router,
    pub app_no_key: Router,
    pub owner: AuthSuccess,
    pub est: String,
    pub cat: CommercialCatalog,
}

impl Fixture {
    pub async fn new(slug: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let cfg = support::config(&dir, true);
        let pool = init_pool(&cfg).await.unwrap();
        let cat = catalog().clone();
        let mut state_with_key =
            AppState::new(cfg.clone(), pool.clone()).with_commercial_catalog(cat.clone());
        state_with_key.staff_push_public_key = Some(TEST_VAPID_PUBLIC.to_owned());
        let app = build_router(state_with_key);
        let app_no_key =
            build_router(AppState::new(cfg, pool.clone()).with_commercial_catalog(cat.clone()));
        let (owner, est) = support::owner(&pool, slug).await;
        sqlx::query("UPDATE establishments SET name = 'Loja Teste' WHERE id = ?")
            .bind(&est)
            .execute(&pool)
            .await
            .unwrap();
        Self {
            _dir: dir,
            pool,
            app,
            app_no_key,
            owner,
            est,
            cat,
        }
    }

    pub async fn grant_all_modules(&self, est_id: &str, grantor: &str) {
        for module in ["delivery", "fleet", "tables", "connect", "pos"] {
            self.grant_module(est_id, grantor, module).await;
        }
    }

    pub async fn grant_module(&self, est_id: &str, grantor: &str, module: &str) {
        sqlx::query(
            "INSERT INTO entitlement_grants (
                id, establishment_id, offer_kind, offer_code, grant_kind,
                starts_on, ends_on, reason, granted_by_account_id, created_at
             ) VALUES (?, ?, 'module', ?, 'internal_preview',
                       date('now', '-2 day'), date('now', '+30 day'), 'notify test', ?, datetime('now'))",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(est_id)
        .bind(module)
        .bind(grantor)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    pub async fn add_staff(&self, email: &str, role: &str, locale: Locale) -> AuthSuccess {
        let acc = register_owner(
            &self.pool,
            &PasswordService::new(),
            email,
            "TestPassword123",
            "TestPassword123",
            locale,
        )
        .await
        .unwrap();
        if matches!(role, "owner" | "manager") {
            sqlx::query(
                "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
                 VALUES (?, ?, ?, datetime('now'))",
            )
            .bind(&self.est)
            .bind(&acc.account.id)
            .bind(role)
            .execute(&self.pool)
            .await
            .unwrap();
        } else {
            sqlx::query(
                "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
                 VALUES (?, ?, ?, datetime('now'))",
            )
            .bind(&self.est)
            .bind(&acc.account.id)
            .bind(role)
            .execute(&self.pool)
            .await
            .unwrap();
        }
        acc
    }

    pub async fn add_courier(&self, slug: &str, locale: Locale) -> (AuthSuccess, String) {
        let mut login = self
            .add_staff(&format!("{slug}@example.test"), "waiter", locale)
            .await;
        sqlx::query(
            "DELETE FROM establishment_member_roles WHERE establishment_id = ? AND account_id = ?",
        )
        .bind(&self.est)
        .bind(&login.account.id)
        .execute(&self.pool)
        .await
        .unwrap();
        let courier_id = couriers::create_courier(
            &self.pool,
            CourierInput {
                establishment_id: &self.est,
                display_name: slug,
                phone: "",
                vehicle_kind: "motorcycle",
                fee_per_delivery_centavos: 700,
            },
        )
        .await
        .unwrap();
        support::assign_role_via_invite(
            &self.pool,
            &self.est,
            &self.owner,
            MemberRole::Owner,
            &mut login,
            "courier",
            Some(&courier_id),
        )
        .await;
        couriers::set_availability(
            &self.pool,
            &self.est,
            &courier_id,
            "available",
            Some(&self.owner.account.id),
        )
        .await
        .unwrap();
        (login, courier_id)
    }

    #[allow(dead_code)]
    pub async fn set_locale(&self, account_id: &str, locale: Locale) {
        sqlx::query("UPDATE accounts SET preferred_locale = ? WHERE id = ?")
            .bind(locale.code())
            .bind(account_id)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    pub async fn ensure_catalog_snapshot(&self, est_id: &str, channel: &str) {
        sqlx::query(
            "INSERT INTO catalog_snapshots (establishment_id, channel, version, content_hash,
                snapshot_json, published_at, is_current)
             VALUES (?, ?, 1, hex(zeroblob(32)), '{}', datetime('now'), 1)
             ON CONFLICT DO NOTHING",
        )
        .bind(est_id)
        .bind(channel)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn seed_order(
        &self,
        est_id: &str,
        order_id: &str,
        public_id: &str,
        order_number: i64,
        channel: &str,
        fulfillment: &str,
        state: &str,
        now: DateTime<Utc>,
    ) {
        let cat_channel = match channel {
            "delivery" | "pickup" => "storefront",
            "table" => "table",
            "external" => "external",
            "counter" => "counter",
            _ => "storefront",
        };
        self.ensure_catalog_snapshot(est_id, cat_channel).await;
        sqlx::query(
            "INSERT INTO orders (id, establishment_id, public_id, order_number, business_date,
                channel, fulfillment, state, catalog_channel, catalog_version,
                items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
                placed_at, acceptance_deadline_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1,
                2500, 0, 0, 2500, ?10, ?11, ?10)",
        )
        .bind(order_id)
        .bind(est_id)
        .bind(public_id)
        .bind(order_number)
        .bind(now.date_naive().to_string())
        .bind(channel)
        .bind(fulfillment)
        .bind(state)
        .bind(cat_channel)
        .bind(now.to_rfc3339())
        .bind((now + Duration::minutes(30)).to_rfc3339())
        .execute(&self.pool)
        .await
        .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn seed_order_with_customer_meta(
        &self,
        est_id: &str,
        order_id: &str,
        public_id: &str,
        order_number: i64,
        channel: &str,
        fulfillment: &str,
        state: &str,
        cancel_token: &str,
        now: DateTime<Utc>,
    ) -> String {
        self.seed_order(
            est_id,
            order_id,
            public_id,
            order_number,
            channel,
            fulfillment,
            state,
            now,
        )
        .await;
        let customer_id = Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
             VALUES (?, ?, 'Maria Segredo', ?, ?, ?)",
        )
        .bind(&customer_id)
        .bind(est_id)
        .bind(format!("+551199999{:04}", order_number % 10000))
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO order_customers (establishment_id, order_id, customer_id) VALUES (?, ?, ?)",
        )
        .bind(est_id)
        .bind(order_id)
        .bind(&customer_id)
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO delivery_order_metadata (
                establishment_id, order_id, cancel_token_hash, neighborhood_label, order_note, created_at
             ) VALUES (?, ?, ?, 'Bairro Secreto', 'Sem cebola', ?)",
        )
        .bind(est_id)
        .bind(order_id)
        .bind(sha256_hex(cancel_token))
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO order_delivery_details (
                establishment_id, order_id, recipient_name, recipient_phone, street, street_number,
                complement, neighborhood_label, city, uf, cep, reference
             ) VALUES (?, ?, 'Maria Segredo', '+5511999998888', 'Rua Secreta', '123',
                       '', 'Bairro Secreto', 'SP', 'SP', '01001000', '')",
        )
        .bind(est_id)
        .bind(order_id)
        .execute(&self.pool)
        .await
        .unwrap();
        customer_id
    }

    pub async fn seed_payment_refund(
        &self,
        est_id: &str,
        order_id: &str,
        payment_id: &str,
        refund_id: &str,
    ) {
        sqlx::query(
            "INSERT INTO order_payments (
                id, public_id, establishment_id, order_id, requested_method, method,
                state, version, amount_centavos, refunded_centavos, created_at, updated_at
             ) VALUES (?, ?, ?, ?, 'cash', 'cash', 'refunded', 2, 2500, 2500, datetime('now'), datetime('now'))",
        )
        .bind(payment_id)
        .bind(Uuid::now_v7().simple().to_string())
        .bind(est_id)
        .bind(order_id)
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO payment_refunds (id, establishment_id, payment_id, amount_centavos, reason_code, recorded_at)
             VALUES (?, ?, ?, 2500, 'customer_request', datetime('now'))",
        )
        .bind(refund_id)
        .bind(est_id)
        .bind(payment_id)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    pub async fn append_and_dispatch(
        &self,
        event_type: EventType,
        est_id: &str,
        aggregate_id: &str,
        payload: Value,
        now: DateTime<Utc>,
    ) {
        let mut tx = self.pool.begin().await.unwrap();
        domain_events::append(
            &mut tx,
            &NewEvent::new(event_type, est_id, aggregate_id, payload),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        while dispatch_batch(&self.pool, CONSUMERS, now).await.unwrap() != 0 {}
    }

    pub async fn register_team_device(
        &self,
        account_id: &str,
        role: MemberRole,
        endpoint: &str,
        now: DateTime<Utc>,
    ) -> String {
        let sub = PushSubscription::parse(endpoint, TEST_KEY, TEST_AUTH).unwrap();
        devices::register_team_device(
            &self.pool,
            &self.cat,
            ENFORCEMENT,
            &self.est,
            account_id,
            role,
            BrowserInput {
                subscription: &sub,
                known_device_id: None,
                user_agent: "Mozilla/5.0 (Linux; Android 14) Chrome/126.0",
            },
            now,
        )
        .await
        .unwrap()
        .0
    }

    pub async fn register_courier_device(
        &self,
        account_id: &str,
        endpoint: &str,
        now: DateTime<Utc>,
    ) -> String {
        let sub = PushSubscription::parse(endpoint, TEST_KEY, TEST_AUTH).unwrap();
        devices::register_courier_device(
            &self.pool,
            &self.est,
            account_id,
            BrowserInput {
                subscription: &sub,
                known_device_id: None,
                user_agent: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0) Safari/604.1",
            },
            now,
        )
        .await
        .unwrap()
        .0
    }

    pub async fn register_customer_sub(
        &self,
        est_id: &str,
        order_id: &str,
        endpoint: &str,
        locale: Locale,
        now: DateTime<Utc>,
    ) -> String {
        let sub = PushSubscription::parse(endpoint, TEST_KEY, TEST_AUTH).unwrap();
        let provider = PushProvider::from_endpoint(endpoint).unwrap();
        let mut tx = self.pool.begin().await.unwrap();
        let id = notification_orders::register_order_sub_in(
            &mut tx,
            est_id,
            order_id,
            &sub,
            provider.as_str(),
            locale.code(),
            now.timestamp(),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    pub async fn drain_fake(&self, now: DateTime<Utc>) -> Vec<Outgoing> {
        let sent = Arc::new(Mutex::new(Vec::new()));
        loop {
            let rec = sent.clone();
            let count = deliver_pending(&self.pool, &self.cat, ENFORCEMENT, now, move |notice| {
                let rec = rec.clone();
                async move {
                    rec.lock().unwrap().push(notice);
                    DeliveryResult::Delivered
                }
            })
            .await
            .unwrap();
            if count == 0 {
                break;
            }
        }
        let sent = Arc::try_unwrap(sent).unwrap().into_inner().unwrap();
        for notice in &sent {
            assert_eq!(
                notice.body["title"], "Loja Teste",
                "the title of {:?} must name the store",
                notice.kind
            );
        }
        sent
    }

    pub async fn count(&self, table: &'static str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

/// Registers a browser as the device query does it, without the check of the role.
pub async fn register_browser(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    endpoint: &str,
    kind: NotificationKind,
    now_unix: i64,
) -> (String, bool) {
    let subscription = PushSubscription::parse(endpoint, TEST_KEY, TEST_AUTH).unwrap();
    register_device(
        pool,
        DeviceRegistration {
            establishment_id: est_id,
            account_id,
            surface: Surface::Team,
            subscription: &subscription,
            known_device_id: None,
            provider: PushProvider::from_endpoint(endpoint).unwrap().as_str(),
            browser: "chrome",
            system: "android",
            default_kinds: &[kind],
            now_unix,
        },
    )
    .await
    .unwrap()
}

pub async fn enqueue_test_notice(
    pool: &SqlitePool,
    est_id: &str,
    device_id: &str,
    provider: &str,
    subject_key: &str,
    now: DateTime<Utc>,
) -> bool {
    let mut tx = pool.begin().await.unwrap();
    let queued = notification_queue::enqueue_device_in(
        &mut tx,
        notification_queue::SingleEnqueue {
            establishment_id: est_id,
            kind: NotificationKind::Test,
            subject_key,
            subject_id: device_id,
            assignment_no: None,
            device_id,
            provider,
            now_unix: now.timestamp(),
            expires_at: (now + Duration::minutes(10)).timestamp(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    queued
}

pub async fn html(response: axum::response::Response) -> String {
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

pub fn sub_endpoint(provider: &str, id: &str) -> String {
    match provider {
        "mozilla" => format!("https://updates.push.services.mozilla.com/wpush/v2/{id}"),
        "apple" => format!("https://web.push.apple.com/{id}"),
        "windows" => format!("https://wns2-bl2p.notify.windows.com/w/?token={id}"),
        _ => format!("https://fcm.googleapis.com/fcm/send/{id}"),
    }
}

pub async fn post_json(
    app: &Router,
    uri: &str,
    cookie: Option<&str>,
    origin: Option<&str>,
    payload: Value,
) -> axum::response::Response {
    let mut req = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, format!("qr_session={c}"));
    }
    if let Some(o) = origin {
        req = req.header(header::ORIGIN, o);
    }
    app.clone()
        .oneshot(req.body(Body::from(payload.to_string())).unwrap())
        .await
        .unwrap()
}

pub fn assert_no_pii(notice: &Outgoing) {
    let raw = notice.body.to_string();
    for secret in [
        "Maria Segredo",
        "999998888",
        "Rua Secreta",
        "Bairro Secreto",
        "Comentario secreto",
        "REF-SECRET",
        "Destinatario",
    ] {
        assert!(!raw.contains(secret), "leaked PII ({secret}) in {raw}");
    }
}

pub fn new_public_id() -> String {
    Uuid::now_v7().simple().to_string()
}
