use axum::Form;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::establishments::{
    CreateEstablishmentInput, create_establishment_for_session,
};
use crate::domain::billing::BillingPlan;
use crate::domain::establishment::AccentColor;
use crate::error::AppResult;
use crate::http::middleware::auth::{AuthContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::infrastructure::database::queries::find_owned_establishment_for_account;
use crate::rendering::dashboard::OnboardingTemplate;
use crate::rendering::journey::JourneyPlan;
use crate::rendering::{PageMeta, render_html};

const BILLING_PAGE: &str = "/dashboard/billing";

#[derive(Deserialize)]
pub struct PlanIntent {
    #[serde(default)]
    plan: String,
}

impl PlanIntent {
    pub(crate) fn selected(&self) -> Option<BillingPlan> {
        BillingPlan::from_key(&self.plan)
    }

    pub(crate) fn suffix(&self, state: &AppState) -> String {
        if state.billing.enabled()
            && let Some(plan) = self.selected()
        {
            return format!("?plan={}", plan.key());
        }
        String::new()
    }

    /// The plan to show along sign-up and onboarding, when billing is on.
    pub(crate) fn journey(&self, state: &AppState) -> Option<JourneyPlan> {
        if !state.billing.enabled() {
            return None;
        }
        self.selected().map(JourneyPlan::new)
    }
}

#[derive(Deserialize)]
pub struct OnboardingIntent {
    #[serde(flatten)]
    plan: PlanIntent,
    mcp: Option<String>,
}

impl OnboardingIntent {
    fn mcp(&self, state: &AppState) -> Option<uuid::Uuid> {
        self.mcp
            .as_deref()
            .filter(|_| state.config.mcp_enabled)
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
    }

    fn journey(&self, state: &AppState) -> Option<JourneyPlan> {
        if self.mcp(state).is_some() {
            return None;
        }
        self.plan.journey(state)
    }

    fn suffix(&self, state: &AppState) -> String {
        self.mcp(state)
            .map_or_else(|| self.plan.suffix(state), |id| format!("?mcp={id}"))
    }

    fn destination(&self, state: &AppState, default: &str) -> String {
        if let Some(id) = self.mcp(state) {
            return format!("/mcp/oauth/consent?flow={id}");
        }
        let plan = self.plan.suffix(state);
        if plan.is_empty() {
            default.to_owned()
        } else {
            format!("{BILLING_PAGE}{plan}")
        }
    }
}

#[derive(Deserialize)]
pub struct OnboardingForm {
    pub _csrf: String,
    pub name: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub accent_color: String,
}

pub async fn onboarding_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    auth: AuthContext,
    jar: CookieJar,
    Query(intent): Query<OnboardingIntent>,
) -> AppResult<Response> {
    let continuation_suffix = intent.suffix(&state);
    if find_owned_establishment_for_account(&state.pool, &auth.account.id)
        .await?
        .is_some()
    {
        let destination = intent.destination(&state, "/dashboard");
        return Ok(Redirect::to(&destination).into_response());
    }

    let (jar, flash) = take_flash(jar);
    let tpl = OnboardingTemplate {
        google_enabled: state.google.is_some(),
        page: PageMeta::new(locale, "onboarding.page_title", flash),
        csrf_token: auth.csrf_token,
        plan_choice: intent.journey(&state),
        continuation_suffix,
        base_host: state.config.public_base_url.clone(),
        name_value: String::new(),
        slug_value: String::new(),
        description_value: String::new(),
        accent_color: AccentColor::DEFAULT_HEX.to_string(),
        error_key: None,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn onboarding_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    auth: AuthContext,
    jar: CookieJar,
    Query(intent): Query<OnboardingIntent>,
    Form(form): Form<OnboardingForm>,
) -> AppResult<Response> {
    verify_csrf(&auth, &form._csrf)?;
    let continuation_suffix = intent.suffix(&state);

    let res = create_establishment_for_session(
        &state.pool,
        &auth.session_id,
        &auth.account.id,
        CreateEstablishmentInput {
            name: &form.name,
            slug: &form.slug,
            description: &form.description,
            accent_color: &form.accent_color,
        },
    )
    .await;

    match res {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            &intent.destination(&state, "/dashboard/menu"),
            false,
            if intent.journey(&state).is_some() {
                "flash.establishment_created_plan"
            } else {
                "flash.establishment_created"
            },
            state.config.cookie_secure,
        )),
        Err(err) => {
            let tpl = OnboardingTemplate {
                google_enabled: state.google.is_some(),
                page: PageMeta::new(locale, "onboarding.page_title", None),
                csrf_token: auth.csrf_token,
                plan_choice: intent.journey(&state),
                continuation_suffix,
                base_host: state.config.public_base_url.clone(),
                name_value: form.name,
                slug_value: form.slug,
                description_value: form.description,
                accent_color: if form.accent_color.trim().is_empty() {
                    AccentColor::DEFAULT_HEX.to_string()
                } else {
                    form.accent_color
                },
                error_key: Some(err.i18n_key().to_string()),
            };
            render_html(&tpl, err.status_code())
        }
    }
}
