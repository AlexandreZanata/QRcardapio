//! SSR view-model builder for `/dashboard/integrations/automations`.

use std::collections::HashMap;

use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use uuid::Uuid;

use crate::app::AppState;
use crate::application::connect::access::staff_access;
use crate::domain::account::AccountRole;
use crate::domain::commerce::business_hours::{SUPPORTED_ZONES, zone};
use crate::domain::connect::automations::{
    AUTOMATION_EVENTS, AutomationRecipe, DisabledReason, RUN_STATS_DAYS, RunReason, RunStatus,
    trigger_event_i18n_key,
};
use crate::error::AppResult;
use crate::http::middleware::auth::TenantContext;
use crate::i18n::{Catalog, Locale, format_price};
use crate::infrastructure::database::queries::{
    analytics_aggregates, connect_automations, connect_webhooks,
};
use crate::rendering::connect_automations::{
    AutomationCardView, AutomationFormState, AutomationRunView, AutomationStatView,
    ConnectAutomationsTemplate, EventChoiceView, WebhookChoiceView,
};
use crate::rendering::{FlashMessage, PageMeta, render_html};

pub(super) fn default_form_state() -> AutomationFormState {
    AutomationFormState {
        accept_form_id: Uuid::now_v7().to_string(),
        webhook_form_id: Uuid::now_v7().to_string(),
        complete_form_id: Uuid::now_v7().to_string(),
        ..AutomationFormState::default()
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn render_page(
    state: &AppState,
    locale: Locale,
    tenant: &TenantContext,
    flash: Option<FlashMessage>,
    form: AutomationFormState,
    selected_endpoint: Option<&str>,
    selected_event: Option<&str>,
    status: StatusCode,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
    )
    .await?;
    let catalog = Catalog::global();
    let tz_name = analytics_aggregates::time_zone(&state.pool, &est.id)
        .await?
        .unwrap_or_else(|| SUPPORTED_ZONES[0].to_owned());
    let tz = zone(&tz_name).unwrap_or_else(|| jiff::tz::get!("America/Sao_Paulo"));
    let endpoints = connect_webhooks::list_for_est(&state.pool, &est.id).await?;
    let endpoint_labels: HashMap<String, String> = endpoints
        .iter()
        .map(|ep| (ep.id.clone(), ep.label.clone()))
        .collect();
    let webhook_choices = endpoints
        .iter()
        .map(|ep| WebhookChoiceView {
            id: ep.id.clone(),
            label: ep.label.clone(),
            selected: selected_endpoint == Some(ep.id.as_str()),
        })
        .collect();
    let event_choices = AUTOMATION_EVENTS
        .into_iter()
        .map(|ev| {
            let value = ev.as_str();
            EventChoiceView {
                value,
                label_key: trigger_event_i18n_key(value),
                selected: selected_event
                    .map(|sel| sel == value)
                    .unwrap_or(value == "OrderCreated"),
            }
        })
        .collect();

    let rows = connect_automations::list_for_est(&state.pool, &est.id).await?;
    let since_ms = (Utc::now() - Duration::days(RUN_STATS_DAYS)).timestamp_millis();
    let mut counts: HashMap<(String, String), i64> = HashMap::new();
    for item in connect_automations::counts_since_for_est(&state.pool, &est.id, since_ms).await? {
        counts.insert((item.automation_id, item.status), item.total);
    }

    let mut automations = Vec::with_capacity(rows.len());
    for row in rows {
        let count_of = |st: &str| {
            counts
                .get(&(row.id.clone(), st.to_owned()))
                .copied()
                .unwrap_or(0)
        };
        let (summary_key, summary_args, summary_text) =
            rule_summary(catalog, locale, &row, &endpoint_labels);
        let run_rows =
            connect_automations::recent_runs_for_rule(&state.pool, &est.id, &row.id, 10).await?;
        let runs = run_rows
            .into_iter()
            .map(|run| AutomationRunView {
                status_key: RunStatus::i18n_key(&run.status),
                is_succeeded: run.status == "succeeded",
                is_failed: run.status == "failed",
                reason_key: run.reason_code.as_deref().map(RunReason::i18n_key),
                event_label_key: trigger_event_i18n_key(&run.event_type),
                created_at_iso: DateTime::from_timestamp_millis(run.created_at_ms)
                    .map(|dt| dt.to_rfc3339())
                    .unwrap_or_default(),
                created_at_display: format_local_ms(run.created_at_ms, &tz, locale),
            })
            .collect();
        let hourly_limit_disabled = row.enabled == 0
            && row.disabled_reason.as_deref() == Some(DisabledReason::HourlyLimit.as_str());
        let succeeded = count_of("succeeded");
        let skipped = count_of("skipped");
        let failed = count_of("failed");
        automations.push(AutomationCardView {
            id: row.id,
            summary_key,
            summary_args,
            summary_text,
            enabled: row.enabled == 1,
            hourly_limit_disabled,
            disabled_reason_key: row.disabled_reason.as_deref().map(DisabledReason::i18n_key),
            succeeded_stat: stat_view(catalog, locale, succeeded, "succeeded"),
            skipped_stat: stat_view(catalog, locale, skipped, "skipped"),
            failed_stat: stat_view(catalog, locale, failed, "failed"),
            runs,
        });
    }

    let has_error = form.accept_error_key.is_some()
        || form.webhook_error_key.is_some()
        || form.complete_error_key.is_some();
    let open_recipes = automations.is_empty() || has_error;
    let tpl = ConnectAutomationsTemplate {
        page: PageMeta::new(locale, "connect.automations.page_title", flash)
            .with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "connect",
        csrf_token: tenant.auth.csrf_token.clone(),
        can_manage: access.manage_automations,
        can_disable: access.disable_automations,
        can_configure_webhook: access.configure_webhook,
        can_view_credentials: access.linked,
        can_view_orders: access.orders_linked,
        webhook_key_configured: state.connect_webhook_key.is_some(),
        open_recipes,
        form,
        webhook_choices,
        event_choices,
        automations,
    };
    render_html(&tpl, status)
}

fn rule_summary(
    catalog: &Catalog,
    locale: Locale,
    row: &connect_automations::AutomationRow,
    endpoint_labels: &HashMap<String, String>,
) -> (&'static str, String, String) {
    let amount_display = row
        .amount_centavos
        .map(|c| format_price(c, locale))
        .unwrap_or_default();
    match AutomationRecipe::parse(&row.recipe) {
        Some(AutomationRecipe::AcceptUpTo) => {
            let args = json!({ "amount": amount_display }).to_string();
            let text = catalog
                .t(locale, "connect.automations.rule.accept_summary")
                .replace("{amount}", &amount_display);
            ("connect.automations.rule.accept_summary", args, text)
        }
        Some(AutomationRecipe::WebhookAbove) => {
            let target = row
                .webhook_endpoint_id
                .as_deref()
                .and_then(|id| endpoint_labels.get(id))
                .map(String::as_str)
                .unwrap_or_else(|| catalog.t(locale, "connect.automations.missing_endpoint"));
            let event_label = catalog.t(locale, trigger_event_i18n_key(&row.trigger_event));
            let args = json!({
                "target": target,
                "amount": amount_display,
                "event": event_label,
            })
            .to_string();
            let text = catalog
                .t(locale, "connect.automations.rule.webhook_summary")
                .replace("{target}", target)
                .replace("{amount}", &amount_display)
                .replace("{event}", event_label);
            ("connect.automations.rule.webhook_summary", args, text)
        }
        _ => (
            "connect.automations.rule.complete_summary",
            "{}".to_owned(),
            catalog
                .t(locale, "connect.automations.rule.complete_summary")
                .to_owned(),
        ),
    }
}

fn stat_view(catalog: &Catalog, locale: Locale, count: i64, kind: &str) -> AutomationStatView {
    let key = match (kind, count == 1) {
        ("succeeded", true) => "connect.automations.stat_succeeded_one",
        ("succeeded", false) => "connect.automations.stat_succeeded",
        ("skipped", true) => "connect.automations.stat_skipped_one",
        ("skipped", false) => "connect.automations.stat_skipped",
        (_, true) => "connect.automations.stat_failed_one",
        (_, false) => "connect.automations.stat_failed",
    };
    let count_str = count.to_string();
    let args = json!({ "count": count }).to_string();
    let text = catalog.t(locale, key).replace("{count}", &count_str);
    AutomationStatView { key, args, text }
}

fn format_local_ms(ms: i64, tz: &jiff::tz::TimeZone, locale: Locale) -> String {
    let Ok(ts) = jiff::Timestamp::from_millisecond(ms) else {
        return String::new();
    };
    let local = tz.to_datetime(ts);
    match locale {
        Locale::En => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            local.year(),
            local.month(),
            local.day(),
            local.hour(),
            local.minute()
        ),
        Locale::PtBr | Locale::Es => format!(
            "{:02}/{:02}/{:04} {:02}:{:02}",
            local.day(),
            local.month(),
            local.year(),
            local.hour(),
            local.minute()
        ),
    }
}
