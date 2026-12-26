//! Shared query parsing and private-header helpers for invite/plan authentication flows.

use axum::http::header::{HeaderName, HeaderValue, REFERRER_POLICY};
use axum::response::Response;
use serde::Deserialize;

use super::onboarding::PlanIntent;
use crate::app::AppState;
use crate::domain::team::is_valid_invite_token;

#[derive(Deserialize)]
pub struct AuthQuery {
    #[serde(flatten)]
    pub plan: PlanIntent,
    #[serde(default)]
    pub invite: Option<String>,
}

impl AuthQuery {
    pub(super) fn valid_invite(&self) -> Option<&str> {
        self.invite
            .as_deref()
            .filter(|token| is_valid_invite_token(token))
    }

    pub(super) fn return_suffix(&self, state: &AppState) -> (String, bool) {
        if let Some(token) = self.valid_invite() {
            (format!("?invite={token}"), true)
        } else {
            (self.plan.suffix(state), false)
        }
    }

    pub(super) fn signed_in_destination(&self, state: &AppState) -> String {
        if let Some(token) = self.valid_invite() {
            return format!("/invite/{token}");
        }
        let plan_suffix = self.plan.suffix(state);
        if plan_suffix.is_empty() {
            "/dashboard".to_owned()
        } else {
            format!("/onboarding{plan_suffix}")
        }
    }

    pub(super) fn registered_destination(&self, state: &AppState) -> String {
        if let Some(token) = self.valid_invite() {
            return format!("/invite/{token}");
        }
        format!("/onboarding{}", self.plan.suffix(state))
    }
}

pub(super) fn with_invite_headers(mut response: Response, has_invite: bool) -> Response {
    if has_invite {
        response
            .headers_mut()
            .insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
        response.headers_mut().insert(
            HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex, nofollow"),
        );
    }
    response
}
