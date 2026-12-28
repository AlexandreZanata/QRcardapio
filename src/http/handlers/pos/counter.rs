//! Counter screen: new sale, cash sessions, recent sales, operator switch, and setup.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::actor::PosTerminal;
use super::catalog_options::sellable_options;
use super::map_sale_view;
use crate::app::AppState;
use crate::application::pos::access::staff_access;
use crate::application::pos::pin::{TerminalState, touch_active_operator};
use crate::domain::account::AccountRole;
use crate::domain::entitlements::MemberRole;
use crate::domain::pos::pin::is_locked;
use crate::domain::pos::print::local_time_label_in;
use crate::domain::product::format_price_input;
use crate::error::{AppError, AppResult};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::i18n::Locale;
use crate::infrastructure::database::queries::{
    kitchen_dispatch, pos_operators, pos_pins, pos_registers, pos_sales, pos_session_pages,
    pos_sessions, pos_settings,
};
use crate::rendering::analytics::format_date;
use crate::rendering::pos::{
    PosCounterTemplate, PosEligibleMemberView, PosOperatorRowView, PosRegisterView,
    PosSessionCardView,
};
use crate::rendering::pos_terminal::{
    PosLockedTemplate, PosOperatorBarView, PosOperatorEventView, PosPinOperatorOption,
    PosPinSummaryView, escape_script_json, terminal_texts,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct CounterQuery {
    #[serde(default)]
    q: String,
    sessions_page: Option<String>,
}

pub async fn counter_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    terminal: PosTerminal,
    Query(query): Query<CounterQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    let pos_token = terminal.token();
    let est = &terminal.tenant.establishment;
    let now = Utc::now();

    let (actor, idle_minutes) = match &terminal.state {
        TerminalState::Locked {
            operator_code,
            idle_minutes,
            ..
        } => {
            let signed_access = staff_access(
                &state.pool,
                &state.commercial_catalog,
                state.billing.enforcement(),
                &est.id,
                terminal.tenant.role,
            )
            .await?;
            if !signed_access.board {
                return Err(AppError::Forbidden("error.module_unavailable"));
            }
            let pin_operators = load_pin_operators(&state, &est.id).await?;
            let operator_codes: BTreeMap<String, String> =
                pos_operators::list(&state.pool, &est.id)
                    .await?
                    .into_iter()
                    .map(|o| (o.id, o.display_code))
                    .collect();
            let texts = terminal_texts(state.catalog, locale);
            let tz = kitchen_dispatch::establishment_time_zone(&state.pool, &est.id).await?;
            let terminal_data_json = build_terminal_json(
                &est.id,
                "",
                "",
                true,
                true,
                *idle_minutes,
                0,
                &tz,
                &pos_token,
                false,
                false,
                false,
                &[],
                &pin_operators,
                &operator_codes,
                &texts,
            )?;
            let (jar, flash) = take_flash(jar);
            let tpl = PosLockedTemplate {
                page: PageMeta::new(locale, "pos.pin.locked_heading", flash)
                    .with_member_role(terminal.tenant.role),
                brand_name: est.name.clone(),
                has_establishment: true,
                has_theme: true,
                is_admin: terminal.tenant.auth.account.role == AccountRole::Admin,
                active_nav: "pos",
                csrf_token: terminal.tenant.auth.csrf_token,
                pos_token,
                establishment_id: est.id.clone(),
                locked_operator_code: operator_code.clone().unwrap_or_default(),
                pin_operators,
                terminal_data_json,
            };
            return Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response());
        }
        TerminalState::Active {
            actor,
            switch_id,
            idle_minutes,
        } => {
            touch_active_operator(
                &state.pool,
                &terminal.tenant.auth.session_id,
                switch_id,
                now,
            )
            .await;
            (actor.clone(), *idle_minutes)
        }
        TerminalState::SignedIn {
            actor,
            idle_minutes,
        } => (actor.clone(), *idle_minutes),
    };

    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        actor.role,
    )
    .await?;
    if !access.board {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }

    let settings = pos_settings::get_or_default(&state.pool, &est.id).await?;
    let registers_db = pos_registers::list(&state.pool, &est.id).await?;
    let operators_db = pos_operators::list(&state.pool, &est.id).await?;
    let pin_summaries: HashMap<String, Option<String>> =
        pos_pins::list_pin_summaries(&state.pool, &est.id)
            .await?
            .into_iter()
            .map(|row| (row.operator_id, row.locked_until))
            .collect();
    let eligible_db = pos_operators::list_eligible_members(&state.pool, &est.id).await?;
    let open_db = pos_sessions::list_open(&state.pool, &est.id).await?;
    let sessions_page = query.sessions_page.and_then(|page| page.parse().ok());
    let sessions =
        pos_session_pages::list_page(&state.pool, &est.id, sessions_page.unwrap_or(1)).await?;
    let has_actor_operator = !actor.operator_id.is_empty();
    let signed_in_op =
        pos_operators::get_by_account(&state.pool, &est.id, &terminal.tenant.auth.account.id)
            .await?
            .filter(|op| op.is_active);
    let signed_in_has_pin = signed_in_op
        .as_ref()
        .is_some_and(|op| pin_summaries.contains_key(&op.id));
    let recent_sales_db = pos_sales::list_recent(&state.pool, &est.id, 20).await?;
    let sellable = sellable_options(&state, &est.id, &query.q).await?;
    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, &est.id).await?;
    let pin_operators = load_pin_operators(&state, &est.id).await?;
    let operator_codes: BTreeMap<String, String> = operators_db
        .iter()
        .map(|o| (o.id.clone(), o.display_code.clone()))
        .collect();
    let operator_events = if access.approve_discount {
        pos_pins::list_recent_events(&state.pool, &est.id, 50)
            .await?
            .into_iter()
            .map(|e| PosOperatorEventView {
                operator_code: e.operator_code,
                signed_in_as: e.signed_in_as,
                kind_key: format!("pos.pin.event_{}", e.kind),
                timestamp: local_time_label_in(&e.created_at, &tz, locale).unwrap_or(e.created_at),
            })
            .collect()
    } else {
        Vec::new()
    };

    let open_session_json: Vec<serde_json::Value> = open_db
        .iter()
        .map(|s| {
            let date = chrono::NaiveDate::parse_from_str(&s.business_date, "%Y-%m-%d")
                .map_or_else(|_| s.business_date.clone(), |d| format_date(d, locale));
            json!({
                "id": s.id,
                "label": format!("{} — {} ({date})", s.register_name, s.opened_by_code),
            })
        })
        .collect();
    let has_sale_form = access.register_sale
        && !open_db.is_empty()
        && (!sellable.products.is_empty() || !query.q.is_empty());
    let is_manager = matches!(actor.role, MemberRole::Owner | MemberRole::Manager);
    let can_self_approve = is_manager && !actor.by_pin;
    let can_switch = matches!(
        terminal.tenant.role,
        MemberRole::Owner | MemberRole::Manager | MemberRole::Cashier
    );
    let texts = terminal_texts(state.catalog, locale);
    let terminal_data_json = build_terminal_json(
        &est.id,
        &actor.operator_id,
        &actor.operator_code,
        false,
        actor.by_pin,
        idle_minutes,
        settings.discount_approval_threshold_bps,
        &tz,
        &pos_token,
        is_manager,
        can_self_approve,
        has_sale_form,
        &open_session_json,
        &pin_operators,
        &operator_codes,
        &texts,
    )?;

    let (jar, flash) = take_flash(jar);
    let tpl = PosCounterTemplate {
        page: PageMeta::new(locale, "pos.counter.heading", flash)
            .with_member_role(terminal.tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: terminal.tenant.auth.account.role == AccountRole::Admin,
        active_nav: "pos",
        csrf_token: terminal.tenant.auth.csrf_token,
        pos_token,
        establishment_id: est.id.clone(),
        operator_bar: PosOperatorBarView {
            operator_id: actor.operator_id,
            operator_code: actor.operator_code,
            by_pin: actor.by_pin,
            idle_minutes,
            can_switch,
        },
        pin_operators,
        pin_summary: PosPinSummaryView {
            idle_minutes,
            signed_in_has_operator: signed_in_op.is_some(),
            signed_in_has_pin,
            by_pin: actor.by_pin,
        },
        operator_events,
        discount_threshold_bps: settings.discount_approval_threshold_bps,
        terminal_data_json,
        needs_manager_auth: !can_self_approve,
        access,
        discount_threshold: format_price_input(settings.discount_approval_threshold_bps),
        withdrawal_threshold: format_price_input(settings.withdrawal_approval_threshold_centavos),
        default_printer_width: settings.default_printer_width,
        has_actor_operator,
        registers: registers_db
            .into_iter()
            .map(|r| PosRegisterView {
                id: r.id,
                name: r.name,
                is_active: r.is_active,
            })
            .collect(),
        operators: operators_db
            .into_iter()
            .map(|o| {
                let pin_entry = pin_summaries.get(&o.id);
                let is_pin_locked = pin_entry
                    .and_then(|opt| opt.as_deref())
                    .is_some_and(|until| is_locked(Some(until), now));
                PosOperatorRowView {
                    id: o.id,
                    email: o.email,
                    member_role: o.member_role,
                    display_code: o.display_code,
                    is_active: o.is_active,
                    has_pin: pin_entry.is_some(),
                    is_pin_locked,
                }
            })
            .collect(),
        eligible_members: eligible_db
            .into_iter()
            .map(|m| {
                let role_key = format!("units.role.{}", m.member_role);
                let role_in = |locale| state.catalog.t(locale, &role_key).to_owned();
                PosEligibleMemberView {
                    role_pt: role_in(Locale::PtBr),
                    role_en: role_in(Locale::En),
                    role_es: role_in(Locale::Es),
                    account_id: m.account_id,
                    email: m.email,
                    member_role: m.member_role,
                }
            })
            .collect(),
        open_sessions: open_db.into_iter().map(map_session_card).collect(),
        previous_sessions: (sessions.current > 1).then(|| sessions.current - 1),
        next_sessions: (sessions.current < sessions.pages).then(|| sessions.current + 1),
        recent_sessions: sessions.rows.into_iter().map(map_session_card).collect(),
        products: sellable.products,
        half_options: sellable.half_options,
        addon_groups: sellable.addon_groups,
        catalog_json: sellable.catalog_json,
        recent_sales: recent_sales_db
            .into_iter()
            .map(|s| map_sale_view(s, actor.role, String::new()))
            .collect(),
        search_query: query.q,
        idempotency_seed: Uuid::now_v7().to_string(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

async fn load_pin_operators(
    state: &AppState,
    establishment_id: &str,
) -> AppResult<Vec<PosPinOperatorOption>> {
    Ok(
        pos_operators::list_pin_operators(&state.pool, establishment_id)
            .await?
            .into_iter()
            .map(|op| PosPinOperatorOption {
                id: op.id,
                display_code: op.display_code,
            })
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_terminal_json(
    establishment_id: &str,
    operator_id: &str,
    operator_code: &str,
    locked: bool,
    by_pin: bool,
    idle_minutes: i64,
    discount_threshold_bps: i64,
    time_zone: &str,
    token: &str,
    can_manage: bool,
    can_self_approve: bool,
    has_sale_form: bool,
    open_sessions: &[serde_json::Value],
    pin_operators: &[PosPinOperatorOption],
    operator_codes: &BTreeMap<String, String>,
    texts: &serde_json::Value,
) -> AppResult<String> {
    let pin_ops: Vec<_> = pin_operators
        .iter()
        .map(|o| json!({ "id": o.id, "display_code": o.display_code }))
        .collect();
    let raw = serde_json::to_string(&json!({
        "establishment_id": establishment_id,
        "operator_id": operator_id,
        "operator_code": operator_code,
        "locked": locked,
        "by_pin": by_pin,
        "idle_minutes": idle_minutes,
        "discount_threshold_bps": discount_threshold_bps,
        "time_zone": time_zone,
        "token": token,
        "can_manage": can_manage,
        "can_self_approve": can_self_approve,
        "has_sale_form": has_sale_form,
        "open_sessions": open_sessions,
        "pin_operators": pin_ops,
        "operator_codes": operator_codes,
        "texts": texts,
    }))
    .map_err(|e| AppError::Internal(format!("terminal json failed: {e}")))?;
    Ok(escape_script_json(raw))
}

pub(super) fn map_session_card(s: pos_sessions::PosCashSession) -> PosSessionCardView {
    PosSessionCardView {
        id: s.id,
        register_name: s.register_name,
        opened_by_code: s.opened_by_code,
        state_key: format!("pos.session_state.{}", s.state),
        state: s.state,
        version: s.version,
        business_date: s.business_date,
        opening_float_centavos: s.opening_float_centavos,
        opened_at: s.opened_at,
    }
}
