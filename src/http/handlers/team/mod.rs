//! HTTP handlers for the team management page and link invitations (ADR-022).

mod invite;
mod page;

pub use invite::invite_router;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use uuid::Uuid;

use self::page::render_team_page;
use crate::app::AppState;
use crate::application::entitlements::{Denial, authorize_with_catalog};
use crate::application::team as service;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::domain::team::{InvitableRole, whatsapp_share_url};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::middleware::security_headers::no_store;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::Catalog;
use crate::rendering::FlashMessage;
use crate::rendering::team::CreatedInviteView;

const TEAM_PATH: &str = "/dashboard/team";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/dashboard/team", get(team_page))
        .route(
            "/dashboard/team/invitations",
            get(redirect_to_team).post(create_invitation_submit),
        )
        .route(
            "/dashboard/team/invitations/{id}/revoke",
            post(revoke_invitation_submit),
        )
        .route(
            "/dashboard/team/members/{account_id}/role",
            post(change_role_submit),
        )
        .route(
            "/dashboard/team/members/{account_id}/remove",
            post(remove_member_submit),
        )
        .layer(middleware::from_fn(no_store))
}

#[derive(Deserialize)]
pub struct TeamQuery {
    #[serde(default)]
    role: String,
    #[serde(default)]
    courier_id: String,
}

#[derive(Deserialize)]
pub struct CreateInviteForm {
    _csrf: String,
    role: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    courier_id: String,
}

#[derive(Deserialize)]
pub struct ChangeRoleForm {
    _csrf: String,
    role: String,
    #[serde(default)]
    courier_id: String,
}

#[derive(Deserialize)]
pub struct CsrfOnlyForm {
    _csrf: String,
}

pub(super) async fn authorize(
    state: &AppState,
    tenant: &TenantContext,
    op: Operation,
) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        op,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    Ok(())
}

async fn redirect_to_team(
    State(state): State<AppState>,
    tenant: TenantContext,
) -> AppResult<Response> {
    authorize(&state, &tenant, Operation::MembersView).await?;
    Ok(Redirect::to(TEAM_PATH).into_response())
}

pub async fn team_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Query(query): Query<TeamQuery>,
) -> AppResult<Response> {
    authorize(&state, &tenant, Operation::MembersView).await?;
    let (jar, flash) = take_flash(jar);
    let response = render_team_page(
        &state,
        locale,
        &tenant,
        flash,
        query.role.trim(),
        query.courier_id.trim(),
        None,
        StatusCode::OK,
    )
    .await?;
    Ok((jar, response).into_response())
}

fn error_redirect_path(role_raw: &str, courier_id_raw: &str) -> String {
    let mut params = Vec::new();
    if let Some(role) = InvitableRole::parse(role_raw.trim()) {
        params.push(format!("role={}", role.as_str()));
    }
    if let Ok(cid) = Uuid::parse_str(courier_id_raw.trim()) {
        params.push(format!("courier_id={cid}"));
    }
    if params.is_empty() {
        TEAM_PATH.to_owned()
    } else {
        format!("{TEAM_PATH}?{}", params.join("&"))
    }
}

pub async fn create_invitation_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CreateInviteForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize(&state, &tenant, Operation::MembersManage).await?;
    if state
        .rate_limiters
        .team_invite_create_est
        .check_key(&tenant.establishment.id)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }

    let created = match service::create_invitation(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        &form.role,
        &form.label,
        Some(&form.courier_id),
    )
    .await
    {
        Ok(created) => created,
        Err(AppError::Validation(key) | AppError::Conflict(key)) => {
            let target = error_redirect_path(&form.role, &form.courier_id);
            return Ok(with_flash_redirect(
                jar,
                &target,
                true,
                key,
                state.config.cookie_secure,
            ));
        }
        Err(err) => return Err(err),
    };

    let invite_url = format!(
        "{}/invite/{}",
        state.config.public_base_url.trim_end_matches('/'),
        created.raw_token
    );
    let share_prefix = Catalog::global().t(locale, "team.whatsapp_message");
    let role_key = format!("units.role.{}", created.role.as_str());
    let role_label = Catalog::global().t(locale, &role_key);
    let message = format!(
        "{share_prefix} {} ({role_label}): {invite_url}",
        tenant.establishment.name
    );
    let view = CreatedInviteView {
        whatsapp_url: whatsapp_share_url(&message),
        url: invite_url,
        role: created.role.as_str().to_owned(),
        label: created.label,
        expires_at: created.expires_at,
    };
    let response = render_team_page(
        &state,
        locale,
        &tenant,
        Some(FlashMessage {
            is_error: false,
            key: "team.flash.invite_created".to_owned(),
        }),
        created.role.as_str(),
        "",
        Some(view),
        StatusCode::CREATED,
    )
    .await?;
    Ok((jar, response).into_response())
}

pub async fn revoke_invitation_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize(&state, &tenant, Operation::MembersManage).await?;
    match service::revoke_invitation(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        &id,
    )
    .await
    {
        Ok(()) => Ok(with_flash_redirect(
            jar,
            TEAM_PATH,
            false,
            "team.flash.invite_revoked",
            state.config.cookie_secure,
        )),
        Err(AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            TEAM_PATH,
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn change_role_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(account_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<ChangeRoleForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize(&state, &tenant, Operation::MembersManage).await?;
    match service::change_member_role(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        &account_id,
        &form.role,
        Some(&form.courier_id),
    )
    .await
    {
        Ok(()) => Ok(with_flash_redirect(
            jar,
            TEAM_PATH,
            false,
            "team.flash.role_changed",
            state.config.cookie_secure,
        )),
        Err(AppError::Validation(key) | AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            TEAM_PATH,
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn remove_member_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(account_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize(&state, &tenant, Operation::MembersManage).await?;
    service::remove_member(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        &account_id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        TEAM_PATH,
        false,
        "team.flash.member_removed",
        state.config.cookie_secure,
    ))
}
