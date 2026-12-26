use askama::Template;

use super::PageMeta;

pub struct OneTimeSecretView {
    pub heading_key: &'static str,
    pub label: String,
    pub secret: String,
}

pub struct ScopeOptionView {
    pub value: &'static str,
    pub label_key: &'static str,
}

pub struct EventOptionView {
    pub value: &'static str,
}

pub struct CredentialView {
    pub id: String,
    pub label: String,
    pub prefix: String,
    pub last4: String,
    pub scopes: Vec<String>,
    pub status_key: &'static str,
    pub is_active: bool,
    /// Last day the credential works, in the billing offset.
    pub expires_on: Option<String>,
    pub last_used_at: Option<String>,
}

pub struct WebhookEndpointView {
    pub id: String,
    pub label: String,
    pub url: String,
    pub event_types: Vec<String>,
    pub secret_version: i64,
    pub enabled: bool,
    pub disabled_reason_key: Option<&'static str>,
    pub consecutive_failures: i64,
    pub last_delivery_at: Option<String>,
    pub last_status_code: Option<i64>,
}

pub struct RequestLogView {
    pub credential_label: Option<String>,
    pub method: String,
    pub route_template: String,
    pub status_code: i64,
    pub reason_code: Option<String>,
    pub latency_ms: i64,
    pub request_id: String,
    pub created_at: String,
}

pub struct DeliveryLogView {
    pub event_type: String,
    pub event_id: String,
    pub status_key: &'static str,
    pub attempts: i64,
    pub last_status_code: Option<i64>,
    pub last_error_code: Option<String>,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "dashboard/connect/credentials.html")]
pub struct ConnectCredentialsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub credential_form_id: String,
    pub webhook_form_id: String,
    pub can_issue: bool,
    pub can_revoke: bool,
    pub can_configure_webhook: bool,
    pub can_disable_webhook: bool,
    pub webhook_key_configured: bool,
    pub one_time_secret: Option<OneTimeSecretView>,
    pub scope_options: Vec<ScopeOptionView>,
    pub event_options: Vec<EventOptionView>,
    pub credentials: Vec<CredentialView>,
    pub webhooks: Vec<WebhookEndpointView>,
    pub request_logs: Vec<RequestLogView>,
    pub delivery_logs: Vec<DeliveryLogView>,
}
