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
use crate::application::kitchen::revisions::{UPCOMING_HORIZON_SECS, parse_release_timestamps};
use crate::application::kitchen::{devices, stations, tickets};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::Actor;
use crate::domain::delivery::schedule::{format_scheduled_local, normalize_slot_utc};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::responses::take_flash;
use crate::i18n::{Catalog, Locale};
use crate::infrastructure::database::queries::{
    kitchen_dispatch, kitchen_order_details, kitchen_tickets,
};
use crate::rendering::kitchen::{
    DisplayItemView, DisplayTicketView, HalfSoldOutOptionView, HistoryTicketView, KitchenAddonView,
    KitchenBoardTemplate, KitchenDisplayBoardTemplate, KitchenDisplayTemplate, StationCardView,
    UpcomingTicketView, format_upcoming_item_summary, status_i18n_key,
};
use crate::rendering::kitchen_extra::{SoldOutProductView, channel_i18n_key};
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
    locale: Locale,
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
    let order_ids: Vec<String> = tickets.iter().filter_map(|t| t.order_id.clone()).collect();
    let order_item_ids: Vec<String> = items
        .iter()
        .filter_map(|item| item.order_item_id.clone())
        .collect();
    let details =
        kitchen_order_details::load_for_board(&state.pool, est_id, &order_ids, &order_item_ids)
            .await?;
    let alerts =
        kitchen_tickets::list_active_alerts_for_station(&state.pool, est_id, station_id).await?;
    let tz = if tickets.iter().any(|t| t.release_at.is_some()) {
        kitchen_dispatch::establishment_time_zone(&state.pool, est_id).await?
    } else {
        String::new()
    };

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
        let detail = item
            .order_item_id
            .as_deref()
            .and_then(|oid| details.items.get(oid));
        let item_name = detail.map_or_else(
            || item.item_name.clone(),
            |d| {
                kitchen_order_details::pick_locale(locale, &d.name, &d.name_en, &d.name_es)
                    .to_owned()
            },
        );
        let variation_name = detail.and_then(|d| {
            kitchen_order_details::pick_opt_locale(
                locale,
                d.variation_name.as_deref(),
                d.variation_name_en.as_deref(),
                d.variation_name_es.as_deref(),
            )
        });
        let notes = detail.map_or_else(|| item.notes.clone(), |d| d.note.clone());
        let addons: Vec<KitchenAddonView> = detail
            .map(|d| {
                d.addons
                    .iter()
                    .map(|a| KitchenAddonView {
                        name: kitchen_order_details::pick_locale(
                            locale, &a.name, &a.name_en, &a.name_es,
                        )
                        .to_owned(),
                        quantity: a.quantity,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let halves: Vec<HalfSoldOutOptionView> = detail
            .map(|d| {
                d.halves
                    .iter()
                    .map(|row| HalfSoldOutOptionView {
                        is_sold_out: avail_sets.badge_sold_out_ids.contains(&row.product_id),
                        can_mark_sold_out: avail_sets.on_sale_ids.contains(&row.product_id),
                        product_id: row.product_id.clone(),
                        name: kitchen_order_details::pick_locale(
                            locale,
                            &row.name,
                            &row.name_en,
                            &row.name_es,
                        )
                        .to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (is_sold_out, can_mark_sold_out) = if !halves.is_empty() {
            (
                halves.iter().any(|h| h.is_sold_out),
                halves.iter().any(|h| h.can_mark_sold_out),
            )
        } else {
            (
                item.product_id
                    .as_deref()
                    .is_some_and(|pid| avail_sets.badge_sold_out_ids.contains(pid)),
                item.product_id
                    .as_deref()
                    .is_some_and(|pid| avail_sets.on_sale_ids.contains(pid)),
            )
        };
        items_by_ticket
            .entry(item.ticket_id)
            .or_default()
            .push(DisplayItemView {
                id: item.id,
                product_id: item.product_id,
                item_name,
                variation_name,
                quantity: item.quantity,
                notes,
                state_key: status_i18n_key(&item.state),
                state: item.state,
                version: item.version,
                is_sold_out,
                can_mark_sold_out,
                can_start,
                can_ready,
                can_handoff,
                can_cancel,
                addons,
                halves,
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
            let timer_start = t.release_at.clone().unwrap_or_else(|| t.created_at.clone());
            let elapsed_minutes = DateTime::parse_from_rfc3339(&timer_start)
                .map(|dt| {
                    now.signed_duration_since(dt.with_timezone(&Utc))
                        .num_minutes()
                        .max(0)
                })
                .unwrap_or(0);
            let alert = alerts_by_ticket.get(&t.id);
            let (scheduled_for, scheduled_label) = if t.release_at.is_some() {
                let raw_sched = t.scheduled_for.clone().or_else(|| t.release_at.clone());
                let label = raw_sched.as_deref().map(|raw| {
                    DateTime::parse_from_rfc3339(raw)
                        .map(|dt| format_scheduled_local(dt.with_timezone(&Utc), &tz, locale))
                        .unwrap_or_else(|_| raw.to_owned())
                });
                (raw_sched, label)
            } else {
                (None, None)
            };
            let order_ctx = t
                .order_id
                .as_deref()
                .and_then(|oid| details.orders.get(oid));
            let table_label = order_ctx
                .map(kitchen_order_details::KitchenOrderContext::table_and_tab_label)
                .unwrap_or_default();
            let order_note = if t.order_id.is_some() {
                order_ctx
                    .map(|ctx| ctx.order_note.clone())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let channel_key = order_ctx.map(|ctx| channel_i18n_key(&ctx.channel));
            DisplayTicketView {
                label: if t.label.is_empty() {
                    t.order_number
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "—".into())
                } else {
                    t.label
                },
                table_label,
                order_note,
                channel_key,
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
                timer_start,
                elapsed_minutes,
                scheduled_for,
                scheduled_label,
            }
        })
        .collect())
}

pub(crate) async fn sync_station_releases(
    state: &AppState,
    est_id: &str,
    station_id: &str,
    now_ts: i64,
) -> AppResult<()> {
    let raw =
        kitchen_dispatch::list_station_ticket_releases(&state.pool, est_id, station_id).await?;
    state.kitchen_revisions.set_station_releases(
        est_id,
        station_id,
        &parse_release_timestamps(&raw),
        now_ts,
    );
    Ok(())
}

pub(crate) async fn load_upcoming_tickets(
    state: &AppState,
    locale: Locale,
    est_id: &str,
    station_id: &str,
    now: DateTime<Utc>,
) -> AppResult<Vec<UpcomingTicketView>> {
    let now_iso = normalize_slot_utc(now);
    let horizon_iso = normalize_slot_utc(now + chrono::Duration::seconds(UPCOMING_HORIZON_SECS));
    let rows = kitchen_tickets::list_upcoming_tickets_for_station(
        &state.pool,
        est_id,
        station_id,
        &now_iso,
        &horizon_iso,
    )
    .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, est_id).await?;
    let note_label = Catalog::global().t(locale, "kitchen.item.note_label");
    let ticket_ids: Vec<String> = rows.iter().map(|t| t.id.clone()).collect();
    let items = kitchen_tickets::list_items_for_tickets(&state.pool, est_id, &ticket_ids).await?;
    let order_ids: Vec<String> = rows.iter().filter_map(|t| t.order_id.clone()).collect();
    let order_item_ids: Vec<String> = items
        .iter()
        .filter_map(|item| item.order_item_id.clone())
        .collect();
    let details =
        kitchen_order_details::load_for_board(&state.pool, est_id, &order_ids, &order_item_ids)
            .await?;
    let mut by_ticket: HashMap<String, Vec<String>> = HashMap::new();
    for item in items {
        let detail = item
            .order_item_id
            .as_deref()
            .and_then(|oid| details.items.get(oid));
        let item_name = detail.map_or_else(
            || item.item_name.clone(),
            |d| {
                kitchen_order_details::pick_locale(locale, &d.name, &d.name_en, &d.name_es)
                    .to_owned()
            },
        );
        let variation_name = detail.and_then(|d| {
            kitchen_order_details::pick_opt_locale(
                locale,
                d.variation_name.as_deref(),
                d.variation_name_en.as_deref(),
                d.variation_name_es.as_deref(),
            )
        });
        let addons: Vec<KitchenAddonView> = detail
            .map(|d| {
                d.addons
                    .iter()
                    .map(|a| KitchenAddonView {
                        name: kitchen_order_details::pick_locale(
                            locale, &a.name, &a.name_en, &a.name_es,
                        )
                        .to_owned(),
                        quantity: a.quantity,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let note = detail.map_or(item.notes.as_str(), |d| d.note.as_str());
        by_ticket
            .entry(item.ticket_id)
            .or_default()
            .push(format_upcoming_item_summary(
                item.quantity,
                &item_name,
                variation_name.as_deref(),
                &addons,
                note,
                note_label,
            ));
    }
    Ok(rows
        .into_iter()
        .filter_map(|t| {
            let release_at = t.release_at?;
            let release_label = DateTime::parse_from_rfc3339(&release_at)
                .map(|dt| format_scheduled_local(dt.with_timezone(&Utc), &tz, locale))
                .unwrap_or_else(|_| release_at.clone());
            let scheduled_for = t.scheduled_for.clone().or_else(|| Some(release_at.clone()));
            let scheduled_label = scheduled_for.as_deref().map(|raw| {
                DateTime::parse_from_rfc3339(raw)
                    .map(|dt| format_scheduled_local(dt.with_timezone(&Utc), &tz, locale))
                    .unwrap_or_else(|_| raw.to_owned())
            });
            let order_note = t
                .order_id
                .as_deref()
                .and_then(|oid| details.orders.get(oid))
                .map(|ctx| ctx.order_note.clone())
                .unwrap_or_default();
            Some(UpcomingTicketView {
                label: if t.label.is_empty() {
                    t.order_number
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "—".into())
                } else {
                    t.label
                },
                order_note,
                release_at,
                release_label,
                scheduled_for,
                scheduled_label,
                items_summary: by_ticket.remove(&t.id).unwrap_or_default().join(", "),
            })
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
    let now = Utc::now();
    let station = stations::get_station(&state.pool, est_id, station_id).await?;
    state
        .kitchen_revisions
        .set(est_id, &station.id, station.revision);
    sync_station_releases(state, est_id, &station.id, now.timestamp()).await?;
    let rev = state
        .kitchen_revisions
        .station_revision_token(est_id, &station.id, now.timestamp())
        .unwrap_or_else(|| {
            state
                .kitchen_revisions
                .current(est_id, &station.id)
                .to_string()
        });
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
        locale,
        est_id,
        &station.id,
        station.delay_warn_minutes,
        station.delay_critical_minutes,
        actor,
        true,
        &avail_sets,
    )
    .await?;
    let upcoming_tickets = load_upcoming_tickets(state, locale, est_id, &station.id, now).await?;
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
        upcoming_tickets,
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
    let now = Utc::now();
    let now_ts = now.timestamp();
    if let Some(etag) = state
        .kitchen_revisions
        .station_etag_at(est_id, station_id, now_ts)
        && headers
            .get(IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == etag)
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    let station = stations::get_station(&state.pool, est_id, station_id).await?;
    state
        .kitchen_revisions
        .set(est_id, &station.id, station.revision);
    sync_station_releases(state, est_id, &station.id, now_ts).await?;
    let etag = state
        .kitchen_revisions
        .station_etag_at(est_id, &station.id, now_ts)
        .unwrap_or_else(|| {
            state
                .kitchen_revisions
                .station_etag(state.kitchen_revisions.current(est_id, &station.id))
        });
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
        locale,
        est_id,
        &station.id,
        station.delay_warn_minutes,
        station.delay_critical_minutes,
        params.actor,
        params.include_cancel,
        &avail_sets,
    )
    .await?;
    let upcoming_tickets = load_upcoming_tickets(state, locale, est_id, &station.id, now).await?;
    let tpl = KitchenDisplayBoardTemplate {
        page: PageMeta::new(locale, "kitchen.display.heading", None),
        csrf_token: params.csrf_token,
        action_prefix: params.action_prefix,
        return_to: params.return_to,
        station_id: station.id,
        can_toggle_availability: params.can_avail,
        sold_out_products,
        tickets,
        upcoming_tickets,
    };
    let mut res = render_html(&tpl, StatusCode::OK)?.into_response();
    if let Ok(val) = HeaderValue::from_str(&etag) {
        res.headers_mut().insert(ETAG, val);
    }
    Ok(res)
}
