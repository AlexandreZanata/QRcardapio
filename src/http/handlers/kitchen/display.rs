use std::collections::HashMap;

use axum::Form;
use axum::extract::{Path, State};
use axum::http::header::{ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::access::staff_access;
use crate::application::kitchen::stations;
use crate::application::kitchen::tickets::{self, ManualTicketInput, TransitionItemInput};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::{Actor, PreparationState};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::infrastructure::database::queries::kitchen_tickets;
use crate::rendering::kitchen::{
    DisplayItemView, DisplayTicketView, HistoryTicketView, KitchenBoardTemplate,
    KitchenDisplayBoardTemplate, KitchenDisplayTemplate, StationCardView, status_i18n_key,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
}

#[derive(Deserialize)]
pub struct ManualTicketForm {
    _csrf: String,
    station_id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    notes: String,
    item_name: String,
    #[serde(default = "default_qty")]
    quantity: i64,
    #[serde(default)]
    item_notes: String,
    #[serde(default)]
    priority: i64,
}

fn default_qty() -> i64 {
    1
}

#[derive(Deserialize)]
pub struct TransitionItemForm {
    _csrf: String,
    to: String,
    version: i64,
}

fn member_to_actor(role: MemberRole) -> Actor {
    match role {
        MemberRole::Owner => Actor::Owner,
        MemberRole::Manager => Actor::Manager,
        MemberRole::Cashier => Actor::Cashier,
        MemberRole::Waiter => Actor::Waiter,
        MemberRole::KitchenOperator => Actor::KitchenOperator,
        MemberRole::Courier => Actor::Courier,
    }
}

async fn ensure_progress(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::KitchenTicketProgress,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    Ok(())
}

async fn ensure_create(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::KitchenTicketCreate,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    Ok(())
}

pub async fn board_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let est_id = &tenant.establishment.id;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        est_id,
        tenant.role,
    )
    .await?;
    if !access.board {
        return Err(AppError::Forbidden("error.subscription_required"));
    }
    let station_rows = stations::list_stations(&state.pool, est_id).await?;
    let counts: HashMap<String, kitchen_tickets::StationSummaryCounts> =
        kitchen_tickets::station_counts(&state.pool, est_id)
            .await?
            .into_iter()
            .map(|c| (c.station_id.clone(), c))
            .collect();
    let history_rows = kitchen_tickets::list_recent_history(&state.pool, est_id, 15).await?;
    let (jar, flash) = take_flash(jar);

    let tpl = KitchenBoardTemplate {
        page: PageMeta::new(locale, "kitchen.board.heading", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "kitchen",
        csrf_token: tenant.auth.csrf_token,
        can_configure: access.configure,
        can_create: access.create,
        stations: station_rows
            .into_iter()
            .map(|s| {
                let c = counts.get(&s.id);
                StationCardView {
                    id: s.id,
                    name: s.name,
                    sector_name: s.sector_name,
                    is_default: s.is_default != 0,
                    delay_warn_minutes: s.delay_warn_minutes,
                    delay_critical_minutes: s.delay_critical_minutes,
                    queued: c.map_or(0, |r| r.queued),
                    in_progress: c.map_or(0, |r| r.in_progress),
                    ready: c.map_or(0, |r| r.ready),
                }
            })
            .collect(),
        history: history_rows
            .into_iter()
            .map(|h| HistoryTicketView {
                label: if h.label.is_empty() {
                    h.order_number
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "—".into())
                } else {
                    h.label
                },
                source_key: if h.source == "order" {
                    "kitchen.source.order"
                } else {
                    "kitchen.source.manual"
                },
                status_key: status_i18n_key(&h.status),
                status: h.status,
                created_at: h.created_at,
            })
            .collect(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

async fn load_display_tickets(
    state: &AppState,
    est_id: &str,
    station_id: &str,
    warn_minutes: i64,
    critical_minutes: i64,
    actor: Actor,
) -> AppResult<Vec<DisplayTicketView>> {
    let now = Utc::now();
    let tickets =
        kitchen_tickets::list_active_tickets_for_station(&state.pool, est_id, station_id).await?;
    tickets::sync_delay_alerts(
        &state.pool,
        est_id,
        &tickets,
        warn_minutes,
        critical_minutes,
        now,
    )
    .await?;
    let items = kitchen_tickets::list_items_for_station(&state.pool, est_id, station_id).await?;
    let alerts =
        kitchen_tickets::list_active_alerts_for_station(&state.pool, est_id, station_id).await?;

    let mut items_by_ticket: HashMap<String, Vec<DisplayItemView>> = HashMap::new();
    for item in items {
        let can_start = matches!(
            actor,
            Actor::Owner | Actor::Manager | Actor::KitchenOperator
        ) && item.state == "queued";
        let can_ready = matches!(
            actor,
            Actor::Owner | Actor::Manager | Actor::KitchenOperator
        ) && item.state == "in_progress";
        let can_handoff = item.state == "ready";
        let can_cancel = matches!(actor, Actor::Owner | Actor::Manager)
            && matches!(item.state.as_str(), "queued" | "in_progress" | "ready");
        items_by_ticket
            .entry(item.ticket_id)
            .or_default()
            .push(DisplayItemView {
                id: item.id,
                item_name: item.item_name,
                quantity: item.quantity,
                notes: item.notes,
                state_key: status_i18n_key(&item.state),
                state: item.state,
                version: item.version,
                can_start,
                can_ready,
                can_handoff,
                can_cancel,
            });
    }

    let mut alerts_by_ticket: HashMap<String, kitchen_tickets::KitchenDelayAlertRow> =
        HashMap::new();
    for alert in alerts {
        let replace = match alerts_by_ticket.get(&alert.ticket_id) {
            None => true,
            Some(existing) => alert.kind == "critical" && existing.kind != "critical",
        };
        if replace {
            alerts_by_ticket.insert(alert.ticket_id.clone(), alert);
        }
    }

    Ok(tickets
        .into_iter()
        .map(|t| {
            let elapsed_minutes = DateTime::parse_from_rfc3339(&t.created_at)
                .map(|dt| {
                    now.signed_duration_since(dt.with_timezone(&Utc))
                        .num_minutes()
                        .max(0)
                })
                .unwrap_or(0);
            let alert = alerts_by_ticket.get(&t.id);
            DisplayTicketView {
                label: if t.label.is_empty() {
                    t.order_number
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "—".into())
                } else {
                    t.label
                },
                source_key: if t.source == "order" {
                    "kitchen.source.order"
                } else {
                    "kitchen.source.manual"
                },
                status_key: status_i18n_key(&t.status),
                items: items_by_ticket.remove(&t.id).unwrap_or_default(),
                delay_kind: alert.map(|a| a.kind.clone()),
                delay_alert_id: alert.map(|a| a.id.clone()),
                delay_acknowledged: alert.is_some_and(|a| a.acknowledged_at.is_some()),
                id: t.id,
                notes: t.notes,
                status: t.status,
                priority: t.priority,
                created_at: t.created_at,
                elapsed_minutes,
            }
        })
        .collect())
}

pub async fn display_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(station_id): Path<String>,
    jar: CookieJar,
) -> AppResult<Response> {
    ensure_progress(&state, &tenant).await?;
    let est_id = &tenant.establishment.id;
    let station = stations::get_station(&state.pool, est_id, &station_id).await?;
    state
        .kitchen_revisions
        .set(est_id, &station.id, station.revision);
    let rev = state.kitchen_revisions.current(est_id, &station.id);
    let actor = member_to_actor(tenant.role);
    let can_create = authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        est_id,
        tenant.role,
        Operation::KitchenTicketCreate,
        billing_now().date_naive(),
    )
    .await?
    .is_ok();
    let tickets = load_display_tickets(
        &state,
        est_id,
        &station.id,
        station.delay_warn_minutes,
        station.delay_critical_minutes,
        actor,
    )
    .await?;
    let (jar, flash) = take_flash(jar);

    let tpl = KitchenDisplayTemplate {
        page: PageMeta::new(locale, "kitchen.display.heading", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "kitchen",
        csrf_token: tenant.auth.csrf_token,
        station_id: station.id,
        station_name: station.name,
        sector_name: station.sector_name,
        revision: rev,
        can_create,
        warn_minutes: station.delay_warn_minutes,
        critical_minutes: station.delay_critical_minutes,
        tickets,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

/// Conditional polling endpoint: returns `304 Not Modified` from memory when unchanged.
pub async fn display_board_partial(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(station_id): Path<String>,
    headers: HeaderMap,
) -> AppResult<Response> {
    ensure_progress(&state, &tenant).await?;
    let est_id = &tenant.establishment.id;
    let mem_rev = state.kitchen_revisions.current(est_id, &station_id);
    if mem_rev > 0 {
        let etag = format!("\"krev-{mem_rev}\"");
        if headers
            .get(IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == etag)
        {
            return Ok(StatusCode::NOT_MODIFIED.into_response());
        }
    }
    let station = stations::get_station(&state.pool, est_id, &station_id).await?;
    state
        .kitchen_revisions
        .set(est_id, &station.id, station.revision);
    let rev = state.kitchen_revisions.current(est_id, &station.id);
    let etag = format!("\"krev-{rev}\"");
    if headers
        .get(IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == etag)
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    let tickets = load_display_tickets(
        &state,
        est_id,
        &station.id,
        station.delay_warn_minutes,
        station.delay_critical_minutes,
        member_to_actor(tenant.role),
    )
    .await?;
    let tpl = KitchenDisplayBoardTemplate {
        page: PageMeta::new(locale, "kitchen.display.heading", None),
        csrf_token: tenant.auth.csrf_token,
        station_id: station.id,
        tickets,
    };
    let mut res = render_html(&tpl, StatusCode::OK)?.into_response();
    if let Ok(val) = HeaderValue::from_str(&etag) {
        res.headers_mut().insert(ETAG, val);
    }
    Ok(res)
}

pub async fn create_ticket_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<ManualTicketForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_create(&state, &tenant).await?;
    tickets::create_manual_ticket(
        &state.pool,
        &state.kitchen_revisions,
        ManualTicketInput {
            establishment_id: &tenant.establishment.id,
            station_id: &form.station_id,
            label: &form.label,
            notes: &form.notes,
            item_name: &form.item_name,
            quantity: form.quantity,
            item_notes: &form.item_notes,
            priority: form.priority,
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &format!("/dashboard/kitchen/display/{}", form.station_id),
        false,
        "kitchen.flash.ticket_created",
        state.config.cookie_secure,
    ))
}

pub async fn transition_item_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(item_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<TransitionItemForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_progress(&state, &tenant).await?;
    let to_state: PreparationState = form
        .to
        .parse()
        .map_err(|_| AppError::Validation("kitchen.error.state_conflict"))?;
    let station_id = tickets::transition_item(
        &state.pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &tenant.establishment.id,
            item_id: &item_id,
            to_state,
            expected_version: form.version,
            actor: member_to_actor(tenant.role),
            actor_account_id: Some(&tenant.auth.account.id),
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &format!("/dashboard/kitchen/display/{station_id}"),
        false,
        "kitchen.flash.item_updated",
        state.config.cookie_secure,
    ))
}

pub async fn acknowledge_alert_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(alert_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_progress(&state, &tenant).await?;
    let station_id = tickets::acknowledge_alert(
        &state.pool,
        &state.kitchen_revisions,
        &tenant.establishment.id,
        &alert_id,
        &tenant.auth.account.id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &format!("/dashboard/kitchen/display/{station_id}"),
        false,
        "kitchen.flash.alert_ack",
        state.config.cookie_secure,
    ))
}
