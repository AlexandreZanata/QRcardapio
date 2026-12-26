//! Public invitation preview and acceptance handlers (`/invite/{token}`, ADR-022).

use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::http::header::{HeaderName, HeaderValue};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use axum_extra::extract::CookieJar;

use super::CsrfOnlyForm;
use crate::app::AppState;
use crate::application::team as service;
use crate::domain::team::{AcceptanceEffect, is_valid_invite_token};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{AuthContext, ClientIp, OptionalAuth, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::middleware::security_headers::no_store;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::team_invitations::AcceptOutcome;
use crate::rendering::team::InviteTemplate;
use crate::rendering::{PageMeta, render_html};

pub fn invite_router() -> Router<AppState> {
    Router::new()
        .route("/invite/{token}", get(invite_page))
        .route("/invite/{token}/accept", post(accept_invite_submit))
        .layer(middleware::from_fn(no_index))
        .layer(middleware::from_fn(no_store))
}

async fn no_index(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex, nofollow"),
    );
    response
}

fn invalid_invite_response(locale: Locale, jar: CookieJar) -> AppResult<Response> {
    let tpl = InviteTemplate {
        page: PageMeta::new(locale, "team.invite.invalid_title", None),
        mode: "invalid",
        token: String::new(),
        establishment_name: String::new(),
        role: String::new(),
        current_role: None,
        signed_in_email: None,
        message_key: Some("team.invite.invalid_body"),
        csrf_token: String::new(),
    };
    Ok((jar, render_html(&tpl, StatusCode::NOT_FOUND)?).into_response())
}

fn blocked_invite_response(
    locale: Locale,
    jar: CookieJar,
    status: StatusCode,
    message_key: &'static str,
    token: String,
    auth: &AuthContext,
) -> AppResult<Response> {
    let tpl = InviteTemplate {
        page: PageMeta::new(locale, "team.invite.page_title", None),
        mode: "blocked",
        token,
        establishment_name: String::new(),
        role: String::new(),
        current_role: None,
        signed_in_email: Some(auth.account.email.clone()),
        message_key: Some(message_key),
        csrf_token: auth.csrf_token.clone(),
    };
    Ok((jar, render_html(&tpl, status)?).into_response())
}

async fn invite_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    OptionalAuth(auth): OptionalAuth,
    Path(token): Path<String>,
    jar: CookieJar,
) -> AppResult<Response> {
    let (jar, flash) = take_flash(jar);
    let preview = service::load_invite_preview(
        &state.pool,
        &token,
        auth.as_ref().map(|a| a.account.id.as_str()),
    )
    .await?;
    let service::InvitePreview::Valid {
        establishment_name,
        role,
        existing_role,
        effect,
        courier_unavailable,
    } = preview
    else {
        return invalid_invite_response(locale, jar);
    };

    let (mode, message_key, signed_in_email, csrf_token) = match auth {
        Some(auth) if courier_unavailable => (
            "blocked",
            Some("team.error.courier_unavailable"),
            Some(auth.account.email),
            auth.csrf_token,
        ),
        None if courier_unavailable => (
            "blocked",
            Some("team.error.courier_unavailable"),
            None,
            String::new(),
        ),
        None => ("signed_out", None, None, String::new()),
        Some(auth) => match effect {
            AcceptanceEffect::AlreadyHigherRole => (
                "blocked",
                Some("team.invite.already_higher_role"),
                Some(auth.account.email),
                auth.csrf_token,
            ),
            AcceptanceEffect::AlreadyMember => (
                "blocked",
                Some("team.invite.already_member"),
                Some(auth.account.email),
                auth.csrf_token,
            ),
            AcceptanceEffect::ChangeRole => (
                "change_role",
                Some("team.invite.role_change_notice"),
                Some(auth.account.email),
                auth.csrf_token,
            ),
            AcceptanceEffect::Join => ("accept", None, Some(auth.account.email), auth.csrf_token),
        },
    };
    let tpl = InviteTemplate {
        page: PageMeta::new(locale, "team.invite.page_title", flash),
        mode,
        token,
        establishment_name,
        role: role.as_str().to_owned(),
        current_role: existing_role.map(|r| r.as_str().to_owned()),
        signed_in_email,
        message_key,
        csrf_token,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

async fn accept_invite_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    OptionalAuth(auth): OptionalAuth,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    if !is_valid_invite_token(&token) {
        return invalid_invite_response(locale, jar);
    }
    let Some(auth) = auth else {
        return Ok(Redirect::to(&format!("/login?invite={token}")).into_response());
    };
    if state
        .rate_limiters
        .team_invite_accept_ip
        .check_key(&ip)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }
    verify_csrf(&auth, &form._csrf)?;

    match service::accept_invitation(&state.pool, &token, &auth.account.id, &auth.session_id)
        .await?
    {
        AcceptOutcome::Invalid => invalid_invite_response(locale, jar),
        AcceptOutcome::SuspendedSecurity => blocked_invite_response(
            locale,
            jar,
            StatusCode::FORBIDDEN,
            "error.establishment_suspended",
            token,
            &auth,
        ),
        AcceptOutcome::AlreadyHigherRole => blocked_invite_response(
            locale,
            jar,
            StatusCode::CONFLICT,
            "team.invite.already_higher_role",
            token,
            &auth,
        ),
        AcceptOutcome::AlreadyMember => blocked_invite_response(
            locale,
            jar,
            StatusCode::CONFLICT,
            "team.invite.already_member",
            token,
            &auth,
        ),
        AcceptOutcome::CourierUnavailable => blocked_invite_response(
            locale,
            jar,
            StatusCode::CONFLICT,
            "team.error.courier_unavailable",
            token,
            &auth,
        ),
        AcceptOutcome::Accepted {
            establishment_id,
            role,
        } => {
            let start_path = service::role_start_path(
                &state.pool,
                &state.commercial_catalog,
                state.billing.enforcement(),
                &establishment_id,
                role,
            )
            .await?;
            Ok(with_flash_redirect(
                jar,
                start_path,
                false,
                "team.flash.invite_accepted",
                state.config.cookie_secure,
            ))
        }
    }
}
