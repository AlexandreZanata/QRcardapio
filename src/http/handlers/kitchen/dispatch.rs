//! HTTP handlers for the kitchen dispatch view, conditional polling, and atomic hand-off.

use axum::extract::State;
use axum::http::header::{ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;

use super::display_view::{can_toggle_availability, member_to_actor, to_sold_out_views};
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::availability::{self, AvailabilitySets};
use crate::application::kitchen::dispatch::{self, HandoffInput, HandoffScope};
use crate::application::kitchen::revisions::parse_release_timestamps;
use crate::application::kitchen::transitions::DeviceActorRef;
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::Actor;
use crate::domain::delivery::schedule::format_scheduled_local;
use crate::domain::entitlements::Operation;
use crate::domain::kitchen::format_local_time;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{prefers_dialog_response, take_flash, with_flash_redirect};
use crate::i18n::{Catalog, Locale};
use crate::infrastructure::database::queries::{kitchen_dispatch, kitchen_order_details};
use crate::rendering::kitchen::{
    HalfSoldOutOptionView, KitchenAddonView, format_upcoming_item_summary,
};
use crate::rendering::kitchen_extra::{
    DispatchCardView, DispatchItemView, DispatchStationView, KitchenDispatchBoardTemplate,
    KitchenDispatchTemplate, UpcomingDispatchCardView, channel_i18n_key, station_status_key,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct DispatchHandoffForm {
    pub _csrf: String,
    pub scope: String,
    pub target_id: String,
    pub items: String,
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

pub(crate) async fn load_dispatch_cards_view(
    state: &AppState,
    locale: Locale,
    est_id: &str,
    avail_sets: &AvailabilitySets,
) -> AppResult<Vec<DispatchCardView>> {
    let now = Utc::now();
    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, est_id).await?;
    let cards = dispatch::load_dispatch_cards(&state.pool, est_id).await?;
    Ok(cards
        .into_iter()
        .map(|card| {
            let timer_start = card
                .release_at
                .clone()
                .unwrap_or_else(|| card.created_at.clone());
            let elapsed_minutes = DateTime::parse_from_rfc3339(&timer_start)
                .map(|dt| {
                    now.signed_duration_since(dt.with_timezone(&Utc))
                        .num_minutes()
                        .max(0)
                })
                .unwrap_or(0);
            let promised_label = card
                .promised_at
                .as_deref()
                .map(|raw| format_local_time(raw, &tz, now));
            let (scheduled_for, scheduled_label) = if card.release_at.is_some() {
                let raw_sched = card
                    .scheduled_for
                    .clone()
                    .or_else(|| card.release_at.clone());
                let label = raw_sched.as_deref().map(|raw| {
                    DateTime::parse_from_rfc3339(raw)
                        .map(|dt| format_scheduled_local(dt.with_timezone(&Utc), &tz, locale))
                        .unwrap_or_else(|_| raw.to_owned())
                });
                (raw_sched, label)
            } else {
                (None, None)
            };
            DispatchCardView {
                card_id: card.card_id,
                is_order: card.is_order,
                target_id: card.target_id,
                label: card.label,
                table_label: card.table_label,
                order_note: card.order_note,
                channel_key: card.channel.as_deref().map(channel_i18n_key),
                promised_at: card.promised_at,
                promised_label,
                scheduled_for,
                scheduled_label,
                created_at: card.created_at,
                timer_start,
                elapsed_minutes,
                all_ready: card.all_ready,
                all_items_encoded: card.all_items_encoded,
                stations: card
                    .stations
                    .into_iter()
                    .map(|st| DispatchStationView {
                        ticket_id: st.ticket_id,
                        station_name: st.station_name,
                        status_key: station_status_key(&st.status),
                        status: st.status,
                        can_handoff_station: st.can_handoff_station,
                        ready_items_encoded: st.ready_items_encoded,
                        items: st
                            .items
                            .into_iter()
                            .map(|item| {
                                let item_name = if item.order_item_id.is_some() {
                                    kitchen_order_details::pick_locale(
                                        locale,
                                        &item.item_name,
                                        &item.name_en,
                                        &item.name_es,
                                    )
                                    .to_owned()
                                } else {
                                    item.item_name
                                };
                                let variation_name = kitchen_order_details::pick_opt_locale(
                                    locale,
                                    item.variation_name.as_deref(),
                                    item.variation_name_en.as_deref(),
                                    item.variation_name_es.as_deref(),
                                );
                                let addons: Vec<KitchenAddonView> = item
                                    .addons
                                    .into_iter()
                                    .map(|a| KitchenAddonView {
                                        name: kitchen_order_details::pick_locale(
                                            locale, &a.name, &a.name_en, &a.name_es,
                                        )
                                        .to_owned(),
                                        quantity: a.quantity,
                                    })
                                    .collect();
                                let halves: Vec<HalfSoldOutOptionView> = item
                                    .halves
                                    .into_iter()
                                    .map(|row| HalfSoldOutOptionView {
                                        is_sold_out: avail_sets
                                            .badge_sold_out_ids
                                            .contains(&row.product_id),
                                        can_mark_sold_out: avail_sets
                                            .on_sale_ids
                                            .contains(&row.product_id),
                                        product_id: row.product_id,
                                        name: kitchen_order_details::pick_locale(
                                            locale,
                                            &row.name,
                                            &row.name_en,
                                            &row.name_es,
                                        )
                                        .to_owned(),
                                    })
                                    .collect();
                                let (is_sold_out, can_mark_sold_out) = if !halves.is_empty() {
                                    (
                                        halves.iter().any(|h| h.is_sold_out),
                                        halves.iter().any(|h| h.can_mark_sold_out),
                                    )
                                } else {
                                    (
                                        item.product_id.as_deref().is_some_and(|pid| {
                                            avail_sets.badge_sold_out_ids.contains(pid)
                                        }),
                                        item.product_id.as_deref().is_some_and(|pid| {
                                            avail_sets.on_sale_ids.contains(pid)
                                        }),
                                    )
                                };
                                DispatchItemView {
                                    id: item.id,
                                    product_id: item.product_id,
                                    item_name,
                                    variation_name,
                                    quantity: item.quantity,
                                    notes: item.notes,
                                    state_key: station_status_key(&item.state),
                                    state: item.state,
                                    is_sold_out,
                                    can_mark_sold_out,
                                    addons,
                                    halves,
                                }
                            })
                            .collect(),
                    })
                    .collect(),
            }
        })
        .collect())
}

pub(crate) async fn load_upcoming_dispatch_view(
    state: &AppState,
    locale: Locale,
    est_id: &str,
    now: DateTime<Utc>,
) -> AppResult<Vec<UpcomingDispatchCardView>> {
    let cards = dispatch::load_upcoming_dispatch_cards(&state.pool, est_id, now).await?;
    if cards.is_empty() {
        return Ok(Vec::new());
    }
    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, est_id).await?;
    let note_label = Catalog::global().t(locale, "kitchen.item.note_label");
    Ok(cards
        .into_iter()
        .filter_map(|card| {
            let release_at = card.release_at?;
            let release_label = DateTime::parse_from_rfc3339(&release_at)
                .map(|dt| format_scheduled_local(dt.with_timezone(&Utc), &tz, locale))
                .unwrap_or_else(|_| release_at.clone());
            let scheduled_for = card
                .scheduled_for
                .clone()
                .or_else(|| Some(release_at.clone()));
            let scheduled_label = scheduled_for.as_deref().map(|raw| {
                DateTime::parse_from_rfc3339(raw)
                    .map(|dt| format_scheduled_local(dt.with_timezone(&Utc), &tz, locale))
                    .unwrap_or_else(|_| raw.to_owned())
            });
            let items_summary = card
                .stations
                .into_iter()
                .flat_map(|st| st.items)
                .map(|item| {
                    let name = if item.order_item_id.is_some() {
                        kitchen_order_details::pick_locale(
                            locale,
                            &item.item_name,
                            &item.name_en,
                            &item.name_es,
                        )
                        .to_owned()
                    } else {
                        item.item_name
                    };
                    let variation_name = kitchen_order_details::pick_opt_locale(
                        locale,
                        item.variation_name.as_deref(),
                        item.variation_name_en.as_deref(),
                        item.variation_name_es.as_deref(),
                    );
                    let addons: Vec<KitchenAddonView> = item
                        .addons
                        .into_iter()
                        .map(|a| KitchenAddonView {
                            name: kitchen_order_details::pick_locale(
                                locale, &a.name, &a.name_en, &a.name_es,
                            )
                            .to_owned(),
                            quantity: a.quantity,
                        })
                        .collect();
                    format_upcoming_item_summary(
                        item.quantity,
                        &name,
                        variation_name.as_deref(),
                        &addons,
                        &item.notes,
                        note_label,
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            Some(UpcomingDispatchCardView {
                label: card.label,
                order_note: card.order_note,
                channel_key: card.channel.as_deref().map(channel_i18n_key),
                release_at,
                release_label,
                scheduled_for,
                scheduled_label,
                items_summary,
            })
        })
        .collect())
}

pub(crate) async fn sync_dispatch_releases(
    state: &AppState,
    est_id: &str,
    now_ts: i64,
) -> AppResult<()> {
    let raw = kitchen_dispatch::list_est_ticket_releases(&state.pool, est_id).await?;
    state
        .kitchen_revisions
        .set_dispatch_releases(est_id, &parse_release_timestamps(&raw), now_ts);
    Ok(())
}

pub(crate) async fn dispatch_revision(state: &AppState, est_id: &str) -> AppResult<u64> {
    let sql_sum = kitchen_dispatch::sum_station_revisions(&state.pool, est_id).await?;
    Ok(state.kitchen_revisions.set_dispatch(est_id, sql_sum))
}

pub async fn dispatch_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    ensure_progress(&state, &tenant).await?;
    let est_id = &tenant.establishment.id;
    let now = Utc::now();
    let rev_num = dispatch_revision(&state, est_id).await?;
    sync_dispatch_releases(&state, est_id, now.timestamp()).await?;
    let revision = state
        .kitchen_revisions
        .dispatch_revision_token(est_id, now.timestamp())
        .unwrap_or_else(|| rev_num.to_string());
    let can_avail = can_toggle_availability(&state, est_id, tenant.role).await?;
    let avail_sets = availability::load_availability_sets(&state.pool, est_id).await?;
    let sold_out_products = if can_avail {
        to_sold_out_views(&avail_sets)
    } else {
        Vec::new()
    };
    let cards = load_dispatch_cards_view(&state, locale, est_id, &avail_sets).await?;
    let upcoming_cards = load_upcoming_dispatch_view(&state, locale, est_id, now).await?;
    let (jar, flash) = take_flash(jar);

    let tpl = KitchenDispatchTemplate {
        page: PageMeta::new(locale, "kitchen.dispatch.heading", flash)
            .with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "kitchen",
        csrf_token: tenant.auth.csrf_token,
        action_prefix: "/dashboard/kitchen",
        return_to: "/dashboard/kitchen/dispatch",
        etag_prefix: state.kitchen_revisions.dispatch_etag_prefix(),
        revision,
        can_toggle_availability: can_avail,
        sold_out_products,
        cards,
        upcoming_cards,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn dispatch_board_partial(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    headers: HeaderMap,
) -> AppResult<Response> {
    ensure_progress(&state, &tenant).await?;
    let est_id = &tenant.establishment.id;
    let can_avail = can_toggle_availability(&state, est_id, tenant.role).await?;
    render_dispatch_board_partial(
        &state,
        locale,
        est_id,
        &headers,
        tenant.auth.csrf_token,
        "/dashboard/kitchen",
        "/dashboard/kitchen/dispatch",
        can_avail,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn render_dispatch_board_partial(
    state: &AppState,
    locale: Locale,
    est_id: &str,
    headers: &HeaderMap,
    csrf_token: String,
    action_prefix: &'static str,
    return_to: &'static str,
    can_avail: bool,
) -> AppResult<Response> {
    let now = Utc::now();
    let now_ts = now.timestamp();
    if let Some(etag) = state.kitchen_revisions.dispatch_etag_at(est_id, now_ts)
        && headers
            .get(IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == etag)
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    let rev = dispatch_revision(state, est_id).await?;
    sync_dispatch_releases(state, est_id, now_ts).await?;
    let etag = state
        .kitchen_revisions
        .dispatch_etag_at(est_id, now_ts)
        .unwrap_or_else(|| state.kitchen_revisions.dispatch_etag(rev));
    if headers
        .get(IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == etag)
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    let avail_sets = availability::load_availability_sets(&state.pool, est_id).await?;
    let sold_out_products = if can_avail {
        to_sold_out_views(&avail_sets)
    } else {
        Vec::new()
    };
    let cards = load_dispatch_cards_view(state, locale, est_id, &avail_sets).await?;
    let upcoming_cards = load_upcoming_dispatch_view(state, locale, est_id, now).await?;
    let tpl = KitchenDispatchBoardTemplate {
        page: PageMeta::new(locale, "kitchen.dispatch.heading", None),
        csrf_token,
        action_prefix,
        return_to,
        can_toggle_availability: can_avail,
        sold_out_products,
        cards,
        upcoming_cards,
    };
    let mut res = render_html(&tpl, StatusCode::OK)?.into_response();
    if let Ok(val) = HeaderValue::from_str(&etag) {
        res.headers_mut().insert(ETAG, val);
    }
    Ok(res)
}

pub async fn handoff_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<DispatchHandoffForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_progress(&state, &tenant).await?;
    execute_handoff(
        &state,
        locale,
        &headers,
        jar,
        &tenant.establishment.id,
        form,
        member_to_actor(tenant.role),
        Some(&tenant.auth.account.id),
        None,
        "/dashboard/kitchen/dispatch",
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_handoff(
    state: &AppState,
    locale: Locale,
    headers: &HeaderMap,
    jar: CookieJar,
    est_id: &str,
    form: DispatchHandoffForm,
    actor: Actor,
    actor_account_id: Option<&str>,
    device: Option<DeviceActorRef<'_>>,
    redirect_to: &str,
) -> AppResult<Response> {
    let scope = HandoffScope::parse(&form.scope)
        .ok_or(AppError::Validation("kitchen.error.state_conflict"))?;
    let result = dispatch::handoff_items(
        &state.pool,
        &state.kitchen_revisions,
        HandoffInput {
            establishment_id: est_id,
            scope,
            target_id: &form.target_id,
            encoded_items: &form.items,
            actor,
            actor_account_id,
            device,
        },
    )
    .await;
    let wants_json = prefers_dialog_response(headers);
    match result {
        Ok(count) if wants_json => {
            Ok((StatusCode::OK, Json(json!({ "handed_off": count }))).into_response())
        }
        Ok(_) => Ok(with_flash_redirect(
            jar,
            redirect_to,
            false,
            "kitchen.flash.item_updated",
            state.config.cookie_secure,
        )),
        Err(err @ AppError::Conflict(_)) if wants_json => {
            let key = err.i18n_key();
            let message = Catalog::global().t(locale, key);
            Ok((
                StatusCode::CONFLICT,
                Json(json!({ "key": key, "message": message })),
            )
                .into_response())
        }
        Err(
            err @ (AppError::Conflict(_)
            | AppError::NotFound(_)
            | AppError::Validation(_)
            | AppError::Forbidden(_)),
        ) if !wants_json => Ok(with_flash_redirect(
            jar,
            redirect_to,
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}
