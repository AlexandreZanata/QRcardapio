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
    pub hint_key: Option<&'static str>,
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
    pub can_view_orders: bool,
    pub can_view_automations: bool,
    pub webhook_key_configured: bool,
    pub one_time_secret: Option<OneTimeSecretView>,
    pub read_scope_options: Vec<ScopeOptionView>,
    pub write_scope_options: Vec<ScopeOptionView>,
    pub event_options: Vec<EventOptionView>,
    pub credentials: Vec<CredentialView>,
    pub webhooks: Vec<WebhookEndpointView>,
    pub request_logs: Vec<RequestLogView>,
    pub delivery_logs: Vec<DeliveryLogView>,
}

pub struct ExternalOrderItemView {
    pub quantity: i64,
    pub name: String,
    pub variation: Option<String>,
    pub options_summary: String,
    pub note: String,
}

pub struct ExternalOrderCardView {
    pub order_id: String,
    pub order_number: i64,
    pub version: i64,
    pub state_key: &'static str,
    pub fulfillment_key: &'static str,
    pub is_terminal: bool,
    pub total_display: String,
    pub placed_at: String,
    pub placed_at_display: String,
    pub external_reference: String,
    pub label: String,
    pub note: String,
    pub items: Vec<ExternalOrderItemView>,
    pub payment_id: Option<String>,
    pub payment_method_raw: String,
    pub payment_method_key: Option<&'static str>,
    pub payment_state_key: Option<&'static str>,
    pub payment_version: Option<i64>,
    pub payment_amount_display: Option<String>,
    pub payment_refunded_display: Option<String>,
    pub payment_refund_due_centavos: i64,
    pub payment_refund_due_display: Option<String>,
    pub payment_change_for_display: Option<String>,
    pub can_accept: bool,
    pub can_reject: bool,
    pub can_prepare: bool,
    pub can_ready: bool,
    pub can_complete: bool,
    pub can_cancel: bool,
    pub can_confirm_payment: bool,
    pub can_refund: bool,
}

#[derive(Template)]
#[template(path = "dashboard/connect/orders.html")]
pub struct ConnectExternalOrdersTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_view_credentials: bool,
    pub can_view_automations: bool,
    pub notifications_enabled: bool,
    pub orders: Vec<ExternalOrderCardView>,
}
