//! Shared board/display view loading reused by both member KDS views and paired screens.

use std::collections::HashMap;

use axum::http::header::{ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::access::staff_access;
use crate::application::kitchen::availability::{self, AvailabilitySets};
use crate::application::kitchen::{devices, stations, tickets};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::Actor;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::responses::take_flash;
use crate::i18n::Locale;
use crate::infrastructure::database::queries::kitchen_tickets;
use crate::rendering::kitchen::{
    DisplayItemView, DisplayTicketView, HistoryTicketView, KitchenBoardTemplate,
    KitchenDisplayBoardTemplate, KitchenDisplayTemplate, StationCardView, status_i18n_key,
};
use crate::rendering::kitchen_extra::SoldOutProductView;
use crate::rendering::{PageMeta, render_html};

pub(crate) fn member_to_actor(role: MemberRole) -> Actor {
    match role {
        MemberRole::Owner => Actor::Owner,
        MemberRole::Manager => Actor::Manager,
        MemberRole::Cashier => Actor::Cashier,
        MemberRole::Waiter => Actor::Waiter,
        MemberRole::KitchenOperator => Actor::KitchenOperator,
        MemberRole::Courier => Actor::Courier,
    }
}

pub(crate) async fn can_toggle_availability(
    state: &AppState,
    est_id: &str,
    role: MemberRole,
) -> AppResult<bool> {
    Ok(authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        est_id,
        role,
        Operation::KitchenProductAvailability,
        billing_now().date_naive(),
    )
    .await?
    .is_ok())
}

pub(crate) fn to_sold_out_views(sets: &AvailabilitySets) -> Vec<SoldOutProductView> {
    sets.sold_out_products
        .iter()
        .map(|row| SoldOutProductView {
            id: row.id.clone(),
            name: row.name.clone(),
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn load_display_tickets(
    state: &AppState,
    est_id: &str,
    station_id: &str,
    warn_minutes: i64,
    critical_minutes: i64,
    actor: Actor,
    include_cancel: bool,
    avail_sets: &AvailabilitySets,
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
        let can_cancel = include_cancel
            && matches!(actor, Actor::Owner | Actor::Manager)
            && matches!(item.state.as_str(), "queued" | "in_progress" | "ready");
        let is_sold_out = item
            .product_id
            .as_deref()
            .is_some_and(|pid| avail_sets.badge_sold_out_ids.contains(pid));
        let can_mark_sold_out = item
            .product_id
            .as_deref()
            .is_some_and(|pid| !avail_sets.fully_sold_out_ids.contains(pid));
        items_by_ticket
            .entry(item.ticket_id)
            .or_default()
            .push(DisplayItemView {
                id: item.id,
                product_id: item.product_id,
                item_name: item.item_name,
                quantity: item.quantity,
                notes: item.notes,
                state_key: status_i18n_key(&item.state),
                state: item.state,
                version: item.version,
                is_sold_out,
                can_mark_sold_out,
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

pub(crate) async fn render_board_page(
    state: &AppState,
    locale: Locale,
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
    let ticket_ids: Vec<String> = history_rows.iter().map(|h| h.id.clone()).collect();
    let screen_map = devices::device_names_for_tickets(&state.pool, est_id, &ticket_ids).await?;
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
                    is_active: s.is_active != 0,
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
            .map(|h| {
                let screen_names = screen_map
                    .get(&h.id)
                    .map(|names| names.join(", "))
                    .unwrap_or_default();
                HistoryTicketView {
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
                    screen_names,
                    created_at: h.created_at,
                }
            })
            .collect(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub(crate) async fn render_member_display_page(
    state: &AppState,
    locale: Locale,
    tenant: TenantContext,
    station_id: &str,
    jar: CookieJar,
) -> AppResult<Response> {
    let est_id = &tenant.establishment.id;
    let station = stations::get_station(&state.pool, est_id, station_id).await?;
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
    let can_avail = can_toggle_availability(state, est_id, tenant.role).await?;
    let avail_sets = availability::load_availability_sets(&state.pool, est_id).await?;
    let sold_out_products = if can_avail {
        to_sold_out_views(&avail_sets)
    } else {
        Vec::new()
    };
    let tickets = load_display_tickets(
        state,
        est_id,
        &station.id,
        station.delay_warn_minutes,
        station.delay_critical_minutes,
        actor,
        true,
        &avail_sets,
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
        action_prefix: "/dashboard/kitchen",
        return_to: format!("/dashboard/kitchen/display/{}", station.id),
        station_id: station.id,
        station_name: station.name,
        sector_name: station.sector_name,
        etag_prefix: state.kitchen_revisions.station_etag_prefix(),
        revision: rev,
        can_create,
        can_toggle_availability: can_avail,
        warn_minutes: station.delay_warn_minutes,
        critical_minutes: station.delay_critical_minutes,
        sold_out_products,
        tickets,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub(crate) struct StationBoardPartialParams {
    pub establishment_id: String,
    pub station_id: String,
    pub actor: Actor,
    pub include_cancel: bool,
    pub can_avail: bool,
    pub csrf_token: String,
    pub action_prefix: &'static str,
    pub return_to: String,
}

pub(crate) async fn render_station_board_partial(
    state: &AppState,
    locale: Locale,
    headers: &HeaderMap,
    params: StationBoardPartialParams,
) -> AppResult<Response> {
    let est_id = params.establishment_id.as_str();
    let station_id = params.station_id.as_str();
    let mem_rev = state.kitchen_revisions.current(est_id, station_id);
    if mem_rev > 0 {
        let etag = state.kitchen_revisions.station_etag(mem_rev);
        if headers
            .get(IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == etag)
        {
            return Ok(StatusCode::NOT_MODIFIED.into_response());
        }
    }
    let station = stations::get_station(&state.pool, est_id, station_id).await?;
    state
        .kitchen_revisions
        .set(est_id, &station.id, station.revision);
    let rev = state.kitchen_revisions.current(est_id, &station.id);
    let etag = state.kitchen_revisions.station_etag(rev);
    if headers
        .get(IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == etag)
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    let avail_sets = availability::load_availability_sets(&state.pool, est_id).await?;
    let sold_out_products = if params.can_avail {
        to_sold_out_views(&avail_sets)
    } else {
        Vec::new()
    };
    let tickets = load_display_tickets(
        state,
        est_id,
        &station.id,
        station.delay_warn_minutes,
        station.delay_critical_minutes,
        params.actor,
        params.include_cancel,
        &avail_sets,
    )
    .await?;
    let tpl = KitchenDisplayBoardTemplate {
        page: PageMeta::new(locale, "kitchen.display.heading", None),
        csrf_token: params.csrf_token,
        action_prefix: params.action_prefix,
        return_to: params.return_to,
        station_id: station.id,
        can_toggle_availability: params.can_avail,
        sold_out_products,
        tickets,
    };
    let mut res = render_html(&tpl, StatusCode::OK)?.into_response();
    if let Ok(val) = HeaderValue::from_str(&etag) {
        res.headers_mut().insert(ETAG, val);
    }
    Ok(res)
}
