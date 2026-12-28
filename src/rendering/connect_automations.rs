//! Askama view models for `/dashboard/integrations/automations`.

use askama::Template;

use super::PageMeta;

pub struct WebhookChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

pub struct EventChoiceView {
    pub value: &'static str,
    pub label_key: &'static str,
    pub selected: bool,
}

pub struct AutomationRunView {
    pub status_key: &'static str,
    pub is_succeeded: bool,
    pub is_failed: bool,
    pub reason_key: Option<&'static str>,
    pub event_label_key: &'static str,
    pub order_number: Option<i64>,
    pub order_href: Option<String>,
    pub amount_centavos: Option<i64>,
    pub amount_display: String,
    pub created_at_iso: String,
    pub created_at_display: String,
}

pub struct AutomationStatView {
    pub key: &'static str,
    pub args: String,
    pub text: String,
    pub is_zero: bool,
}

pub struct AutomationCardView {
    pub id: String,
    pub recipe_kind: &'static str,
    pub amount_centavos: i64,
    pub amount_display: String,
    pub endpoint_label: Option<String>,
    pub event_label_key: &'static str,
    pub enabled: bool,
    pub hourly_limit_disabled: bool,
    pub disabled_reason_key: Option<&'static str>,
    pub succeeded_stat: AutomationStatView,
    pub skipped_stat: AutomationStatView,
    pub failed_stat: AutomationStatView,
    pub runs: Vec<AutomationRunView>,
}

#[derive(Default)]
pub struct AutomationFormState {
    pub accept_form_id: String,
    pub accept_amount: String,
    pub accept_error_key: Option<&'static str>,
    pub accept_amount_error: bool,
    pub webhook_form_id: String,
    pub webhook_amount: String,
    pub webhook_error_key: Option<&'static str>,
    pub webhook_amount_error: bool,
    pub webhook_endpoint_error: bool,
    pub webhook_event_error: bool,
    pub complete_form_id: String,
    pub complete_error_key: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "dashboard/connect/automations.html")]
pub struct ConnectAutomationsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_manage: bool,
    pub can_disable: bool,
    pub can_configure_webhook: bool,
    pub can_view_credentials: bool,
    pub can_view_orders: bool,
    pub webhook_key_configured: bool,
    pub open_recipes: bool,
    pub form: AutomationFormState,
    pub webhook_choices: Vec<WebhookChoiceView>,
    pub event_choices: Vec<EventChoiceView>,
    pub automations: Vec<AutomationCardView>,
}
