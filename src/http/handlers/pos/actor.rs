//! Active-operator extractors and bound form tokens for QR POS routes.

use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;

use crate::app::AppState;
use crate::application::pos::pin::{PosActor, TerminalState, load_terminal, touch_active_operator};
use crate::domain::entitlements::MemberRole;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{AuthContext, TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{dialog_error, prefers_dialog_response, with_flash_redirect};
use crate::infrastructure::security::constant_time_eq;

/// Resolves the POS terminal state (`SignedIn`, `Active`, or `Locked`) on every request.
pub struct PosTerminal {
    pub tenant: TenantContext,
    pub state: TerminalState,
}

impl PosTerminal {
    /// Bound token for POS forms: `{csrf}.{switch_id}` during a switch, `{csrf}` otherwise.
    pub fn token(&self) -> String {
        match &self.state {
            TerminalState::Active { switch_id, .. } => {
                format!("{}.{switch_id}", self.tenant.auth.csrf_token)
            }
            TerminalState::SignedIn { .. } | TerminalState::Locked { .. } => {
                self.tenant.auth.csrf_token.clone()
            }
        }
    }

    pub fn idle_minutes(&self) -> i64 {
        match &self.state {
            TerminalState::SignedIn { idle_minutes, .. }
            | TerminalState::Active { idle_minutes, .. }
            | TerminalState::Locked { idle_minutes, .. } => *idle_minutes,
        }
    }

    pub fn active_actor(&self) -> Option<&PosActor> {
        match &self.state {
            TerminalState::SignedIn { actor, .. } | TerminalState::Active { actor, .. } => {
                Some(actor)
            }
            TerminalState::Locked { .. } => None,
        }
    }
}

/// Active POS operator context. Rejects locked terminals before handlers run.
pub struct PosContext {
    pub tenant: TenantContext,
    pub actor: PosActor,
    pub switch_id: Option<String>,
    pub token: String,
    pub idle_minutes: i64,
}

impl PosContext {
    /// Verifies the bound POS form token: wrong CSRF is `403 error.invalid_csrf`;
    /// valid CSRF with a stale or mismatched switch id is `409 pos.error.operator_changed`.
    pub fn verify(&self, submitted: &str) -> AppResult<()> {
        match &self.switch_id {
            Some(expected_switch) => {
                let (csrf_half, switch_half) = submitted.split_once('.').unwrap_or((submitted, ""));
                verify_csrf(&self.tenant.auth, csrf_half)?;
                if switch_half.is_empty() || !constant_time_eq(expected_switch, switch_half) {
                    return Err(AppError::Conflict("pos.error.operator_changed"));
                }
                Ok(())
            }
            None => {
                if let Some((csrf_half, _)) = submitted.split_once('.') {
                    verify_csrf(&self.tenant.auth, csrf_half)?;
                    return Err(AppError::Conflict("pos.error.operator_changed"));
                }
                verify_csrf(&self.tenant.auth, submitted)
            }
        }
    }

    /// Whether manager e-mail/password approval is required for restricted actions.
    /// Always `true` when operating by PIN, even for owner/manager accounts.
    pub fn needs_manager_auth(&self) -> bool {
        self.actor.by_pin || !matches!(self.actor.role, MemberRole::Owner | MemberRole::Manager)
    }
}

/// Verifies only the CSRF half of a plain or bound token (used by PIN switch and PIN creation).
pub fn verify_csrf_half(auth: &AuthContext, submitted: &str) -> AppResult<()> {
    let csrf_half = submitted.split_once('.').map_or(submitted, |(c, _)| c);
    verify_csrf(auth, csrf_half)
}

pub enum PosTerminalRejection {
    Auth(Response),
    Status(StatusCode),
    Locked(Response),
}

impl IntoResponse for PosTerminalRejection {
    fn into_response(self) -> Response {
        match self {
            Self::Auth(response) | Self::Locked(response) => response,
            Self::Status(status) => status.into_response(),
        }
    }
}

impl FromRequestParts<AppState> for PosTerminal {
    type Rejection = PosTerminalRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let tenant = TenantContext::from_request_parts(parts, state)
            .await
            .map_err(|rej| PosTerminalRejection::Auth(rej.into_response()))?;
        let terminal_state = load_terminal(
            &state.pool,
            &tenant.auth.session_id,
            &tenant.auth.account.id,
            tenant.role,
            &tenant.establishment.id,
            Utc::now(),
        )
        .await
        .map_err(|_| PosTerminalRejection::Status(StatusCode::INTERNAL_SERVER_ERROR))?;
        Ok(Self {
            tenant,
            state: terminal_state,
        })
    }
}

impl FromRequestParts<AppState> for PosContext {
    type Rejection = PosTerminalRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let terminal = PosTerminal::from_request_parts(parts, state).await?;
        let token = terminal.token();
        match terminal.state {
            TerminalState::SignedIn {
                actor,
                idle_minutes,
            } => Ok(Self {
                tenant: terminal.tenant,
                actor,
                switch_id: None,
                token,
                idle_minutes,
            }),
            TerminalState::Active {
                actor,
                switch_id,
                idle_minutes,
            } => {
                if parts.uri.path() != "/dashboard/pos/sales/context" {
                    touch_active_operator(
                        &state.pool,
                        &terminal.tenant.auth.session_id,
                        &switch_id,
                        Utc::now(),
                    )
                    .await;
                }
                Ok(Self {
                    tenant: terminal.tenant,
                    actor,
                    switch_id: Some(switch_id),
                    token,
                    idle_minutes,
                })
            }
            TerminalState::Locked { .. } => {
                let err = AppError::Conflict("pos.error.pin_required");
                if prefers_dialog_response(&parts.headers) {
                    let locale = RequestLocale::from_request_parts(parts, state)
                        .await
                        .map_or(crate::i18n::Locale::PtBr, |RequestLocale(l)| l);
                    Err(PosTerminalRejection::Locked(dialog_error(
                        state.catalog,
                        locale,
                        &err,
                    )))
                } else {
                    Err(PosTerminalRejection::Locked(with_flash_redirect(
                        CookieJar::new(),
                        "/dashboard/pos",
                        true,
                        err.i18n_key(),
                        state.config.cookie_secure,
                    )))
                }
            }
        }
    }
}
