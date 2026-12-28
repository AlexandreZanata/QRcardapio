//! Standalone paired kitchen screen handlers (`/kitchen/screen*`).

use axum::Form;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::availability::parse_available_flag;
use super::device_auth::{
    authorize_device, build_clear_device_cookie, device_missing_response, enforce_same_origin,
    resolve_device, unauthorized_response, verify_csrf,
};
use super::dispatch::{
    DispatchHandoffForm, dispatch_revision, execute_handoff, load_dispatch_cards_view,
    load_upcoming_dispatch_view, render_dispatch_board_partial, sync_dispatch_releases,
};
use super::display_view::{
    StationBoardPartialParams, can_toggle_availability, load_display_tickets,
    load_upcoming_tickets, render_station_board_partial, sync_station_releases, to_sold_out_views,
};
use crate::app::AppState;
use crate::application::kitchen::availability::{
    self, AvailabilityContext, AvailabilityRequest, AvailabilitySets,
};
use crate::application::kitchen::transitions::{DeviceActorRef, DeviceTransitionInput};
use crate::application::kitchen::{stations, transitions};
use crate::domain::commerce::state_machine::{Actor, PreparationState};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::kitchen::devices::{DeviceMode, derive_device_csrf};
use crate::error::{AppError, AppResult};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{prefers_dialog_response, take_flash, with_flash_redirect};
use crate::rendering::kitchen_extra::KitchenScreenTemplate;
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct DeviceCsrfForm {
    _csrf: String,
}

#[derive(Deserialize)]
pub struct DeviceTransitionForm {
    _csrf: String,
    to: String,
    version: i64,
}

#[derive(Deserialize)]
pub struct DeviceAvailabilityForm {
    _csrf: String,
    available: String,
}

/// Sends every failed action of a paired screen back to `/kitchen/screen` with its message: nobody
/// is there to leave an error page, which has no board and no polling.
fn screen_action_redirect(jar: CookieJar, err: AppError, secure: bool) -> AppResult<Response> {
    if err.status_code().is_server_error() {
        tracing::error!(error = %err, "kitchen_screen_action_failed");
    }
    Ok(with_flash_redirect(
        jar,
        "/kitchen/screen",
        true,
        err.i18n_key(),
        secure,
    ))
}

/// The refusal page of a paired screen tries again by itself, so the board returns after a renewal.
fn paused_screen_response(err: AppError) -> Response {
    let mut response = err.into_response();
    response.headers_mut().insert(
        header::REFRESH,
        HeaderValue::from_static("60; url=/kitchen/screen"),
    );
    response
}

pub async fn screen_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    jar: CookieJar,
) -> AppResult<Response> {
    let Some(session) = resolve_device(&state, &jar).await? else {
        let jar = jar.add(build_clear_device_cookie(state.config.cookie_secure));
        return Ok((jar, Redirect::to("/kitchen/pair")).into_response());
    };
    let est_id = &session.device.establishment_id;
    match authorize_device(&state, est_id, Operation::KitchenTicketProgress).await {
        Err(err @ AppError::Forbidden(_)) => return Ok(paused_screen_response(err)),
        other => other?,
    }
    let can_avail = can_toggle_availability(&state, est_id, MemberRole::KitchenOperator).await?;
    let sold_out_views = |sets: &AvailabilitySets| {
        if can_avail {
            to_sold_out_views(sets)
        } else {
            Vec::new()
        }
    };
    let csrf_token = derive_device_csrf(&session.raw_token);
    let (jar, flash) = take_flash(jar);
    // Each mode reads the revision first: data loaded after it is never older than its ETag.

    let now = chrono::Utc::now();
    let tpl = match session.mode {
        DeviceMode::Station => {
            let station_id = session
                .device
                .station_id
                .as_deref()
                .ok_or(AppError::NotFound("error.not_found"))?;
            let station = stations::get_station(&state.pool, est_id, station_id).await?;
            state
                .kitchen_revisions
                .set(est_id, &station.id, station.revision);
            sync_station_releases(&state, est_id, &station.id, now.timestamp()).await?;
            let rev = state
                .kitchen_revisions
                .station_revision_token(est_id, &station.id, now.timestamp())
                .unwrap_or_else(|| {
                    state
                        .kitchen_revisions
                        .current(est_id, &station.id)
                        .to_string()
                });
            let avail_sets = availability::load_availability_sets(&state.pool, est_id).await?;
            let tickets = load_display_tickets(
                &state,
                locale,
                est_id,
                &station.id,
                station.delay_warn_minutes,
                station.delay_critical_minutes,
                Actor::KitchenOperator,
                false,
                &avail_sets,
            )
            .await?;
            let upcoming_tickets =
                load_upcoming_tickets(&state, locale, est_id, &station.id, now).await?;
            KitchenScreenTemplate {
                page: PageMeta::new(locale, "kitchen.display.heading", flash),
                device_name: session.device.name,
                is_dispatch: false,
                station_name: station.name,
                sector_name: station.sector_name,
                csrf_token,
                action_prefix: "/kitchen/screen",
                return_to: "/kitchen/screen",
                etag_prefix: state.kitchen_revisions.station_etag_prefix(),
                revision: rev,
                warn_minutes: station.delay_warn_minutes,
                critical_minutes: station.delay_critical_minutes,
                can_toggle_availability: can_avail,
                sold_out_products: sold_out_views(&avail_sets),
                tickets,
                upcoming_tickets,
                cards: Vec::new(),
                upcoming_cards: Vec::new(),
            }
        }
        DeviceMode::Dispatch => {
            let rev_num = dispatch_revision(&state, est_id).await?;
            sync_dispatch_releases(&state, est_id, now.timestamp()).await?;
            let revision = state
                .kitchen_revisions
                .dispatch_revision_token(est_id, now.timestamp())
                .unwrap_or_else(|| rev_num.to_string());
            let avail_sets = availability::load_availability_sets(&state.pool, est_id).await?;
            let cards = load_dispatch_cards_view(&state, locale, est_id, &avail_sets).await?;
            let upcoming_cards = load_upcoming_dispatch_view(&state, locale, est_id, now).await?;
            KitchenScreenTemplate {
                page: PageMeta::new(locale, "kitchen.dispatch.heading", flash),
                device_name: session.device.name,
                is_dispatch: true,
                station_name: String::new(),
                sector_name: String::new(),
                csrf_token,
                action_prefix: "/kitchen/screen",
                return_to: "/kitchen/screen",
                etag_prefix: state.kitchen_revisions.dispatch_etag_prefix(),
                revision,
                warn_minutes: 15,
                critical_minutes: 25,
                can_toggle_availability: can_avail,
                sold_out_products: sold_out_views(&avail_sets),
                tickets: Vec::new(),
                upcoming_tickets: Vec::new(),
                cards,
                upcoming_cards,
            }
        }
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn screen_board_partial(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    headers: HeaderMap,
    jar: CookieJar,
) -> AppResult<Response> {
    let Some(session) = resolve_device(&state, &jar).await? else {
        return Ok(unauthorized_response(jar, state.config.cookie_secure));
    };
    let est_id = &session.device.establishment_id;
    authorize_device(&state, est_id, Operation::KitchenTicketProgress).await?;
    let can_avail = can_toggle_availability(&state, est_id, MemberRole::KitchenOperator).await?;
    let csrf_token = derive_device_csrf(&session.raw_token);
    match session.mode {
        DeviceMode::Station => {
            let station_id = session
                .device
                .station_id
                .as_deref()
                .ok_or(AppError::NotFound("error.not_found"))?;
            render_station_board_partial(
                &state,
                locale,
                &headers,
                StationBoardPartialParams {
                    establishment_id: est_id.clone(),
                    station_id: station_id.to_owned(),
                    actor: Actor::KitchenOperator,
                    include_cancel: false,
                    can_avail,
                    csrf_token,
                    action_prefix: "/kitchen/screen",
                    return_to: "/kitchen/screen".to_owned(),
                },
            )
            .await
        }
        DeviceMode::Dispatch => {
            render_dispatch_board_partial(
                &state,
                locale,
                est_id,
                &headers,
                csrf_token,
                "/kitchen/screen",
                "/kitchen/screen",
                can_avail,
            )
            .await
        }
    }
}

pub async fn screen_transition_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<DeviceTransitionForm>,
) -> AppResult<Response> {
    enforce_same_origin(&headers, &state.config.public_base_url)?;
    let Some(session) = resolve_device(&state, &jar).await? else {
        return Ok(device_missing_response(
            &headers,
            jar,
            state.config.cookie_secure,
        ));
    };
    verify_csrf(&session, &form._csrf)?;
    if session.mode != DeviceMode::Station {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let Some(station_id) = session.device.station_id.as_deref() else {
        return screen_action_redirect(
            jar,
            AppError::NotFound("error.not_found"),
            state.config.cookie_secure,
        );
    };
    let est_id = &session.device.establishment_id;
    if let Err(err) = authorize_device(&state, est_id, Operation::KitchenTicketProgress).await {
        return screen_action_redirect(jar, err, state.config.cookie_secure);
    }
    let to_state: PreparationState = match form.to.parse() {
        Ok(s) => s,
        Err(_) => {
            return screen_action_redirect(
                jar,
                AppError::Validation("kitchen.error.state_conflict"),
                state.config.cookie_secure,
            );
        }
    };
    if let Err(err) = transitions::transition_item_with_device(
        &state.pool,
        &state.kitchen_revisions,
        DeviceTransitionInput {
            establishment_id: est_id,
            required_station_id: station_id,
            item_id: &item_id,
            to_state,
            expected_version: form.version,
            device: DeviceActorRef {
                id: &session.device.id,
                name: &session.device.name,
            },
        },
    )
    .await
    {
        return screen_action_redirect(jar, err, state.config.cookie_secure);
    }
    Ok(with_flash_redirect(
        jar,
        "/kitchen/screen",
        false,
        "kitchen.flash.item_updated",
        state.config.cookie_secure,
    ))
}

pub async fn screen_acknowledge_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(alert_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<DeviceCsrfForm>,
) -> AppResult<Response> {
    enforce_same_origin(&headers, &state.config.public_base_url)?;
    let Some(session) = resolve_device(&state, &jar).await? else {
        return Ok(device_missing_response(
            &headers,
            jar,
            state.config.cookie_secure,
        ));
    };
    verify_csrf(&session, &form._csrf)?;
    if session.mode != DeviceMode::Station {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let Some(station_id) = session.device.station_id.as_deref() else {
        return screen_action_redirect(
            jar,
            AppError::NotFound("error.not_found"),
            state.config.cookie_secure,
        );
    };
    let est_id = &session.device.establishment_id;
    if let Err(err) = authorize_device(&state, est_id, Operation::KitchenTicketProgress).await {
        return screen_action_redirect(jar, err, state.config.cookie_secure);
    }
    if let Err(err) = transitions::acknowledge_alert_for_station(
        &state.pool,
        &state.kitchen_revisions,
        est_id,
        station_id,
        &alert_id,
    )
    .await
    {
        return screen_action_redirect(jar, err, state.config.cookie_secure);
    }
    Ok(with_flash_redirect(
        jar,
        "/kitchen/screen",
        false,
        "kitchen.flash.alert_ack",
        state.config.cookie_secure,
    ))
}

pub async fn screen_availability_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(product_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<DeviceAvailabilityForm>,
) -> AppResult<Response> {
    enforce_same_origin(&headers, &state.config.public_base_url)?;
    let Some(session) = resolve_device(&state, &jar).await? else {
        return Ok(device_missing_response(
            &headers,
            jar,
            state.config.cookie_secure,
        ));
    };
    verify_csrf(&session, &form._csrf)?;
    let est_id = &session.device.establishment_id;
    if let Err(err) = authorize_device(&state, est_id, Operation::KitchenProductAvailability).await
    {
        return screen_action_redirect(jar, err, state.config.cookie_secure);
    }
    let desired = match parse_available_flag(&form.available) {
        Ok(flag) => flag,
        Err(err) => return screen_action_redirect(jar, err, state.config.cookie_secure),
    };
    let outcome = match availability::set_product_availability(
        AvailabilityContext {
            pool: &state.pool,
            config: &state.config,
            locks: &state.publish_locks,
            revisions: &state.kitchen_revisions,
            catalog: &state.commercial_catalog,
            enforcement: state.billing.enforcement(),
        },
        AvailabilityRequest {
            establishment_id: est_id,
            product_id: &product_id,
            desired,
            actor: Some(crate::domain::audit::Actor::kitchen_screen()),
        },
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => return screen_action_redirect(jar, err, state.config.cookie_secure),
    };
    Ok(with_flash_redirect(
        jar,
        "/kitchen/screen",
        false,
        outcome.flash_key(),
        state.config.cookie_secure,
    ))
}

pub async fn screen_handoff_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<DispatchHandoffForm>,
) -> AppResult<Response> {
    enforce_same_origin(&headers, &state.config.public_base_url)?;
    let Some(session) = resolve_device(&state, &jar).await? else {
        return Ok(device_missing_response(
            &headers,
            jar,
            state.config.cookie_secure,
        ));
    };
    verify_csrf(&session, &form._csrf)?;
    if session.mode != DeviceMode::Dispatch {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let est_id = &session.device.establishment_id;
    if let Err(err) = authorize_device(&state, est_id, Operation::KitchenTicketProgress).await {
        if prefers_dialog_response(&headers) {
            return Err(err);
        }
        return screen_action_redirect(jar, err, state.config.cookie_secure);
    }
    execute_handoff(
        &state,
        locale,
        &headers,
        jar,
        est_id,
        form,
        Actor::KitchenOperator,
        None,
        Some(DeviceActorRef {
            id: &session.device.id,
            name: &session.device.name,
        }),
        "/kitchen/screen",
    )
    .await
}
