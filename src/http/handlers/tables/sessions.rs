use axum::Form;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use chrono::{Duration, Utc};
use serde::Deserialize;

use super::catalog_view::{build_staff_catalog, extract_csrf, parse_staff_order_fields};
use crate::app::AppState;
use crate::application::kitchen::availability::refresh_boards_or_warn;
use crate::application::tables::{
    TABLE_CATALOG_CHANNEL, access, orders as table_orders, sessions as table_sessions_app,
};
use crate::domain::account::AccountRole;
use crate::domain::commerce::order::{CancelReason, OrderAction, OrderItemSelection, RejectReason};
use crate::domain::commerce::order_payment::{OfflineMethod, RefundReason};
use crate::domain::entitlements::Operation;
use crate::domain::product::parse_price_centavos;
use crate::domain::tables::split::SplitMode;
use crate::domain::tables::validate_label;
use crate::error::{AppError, AppResult};
use crate::http::handlers::categories::CsrfOnlyForm;
use crate::http::handlers::notifications;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::format_price;
use crate::infrastructure::database::queries::{
    catalog_snapshots, table_sessions, table_tabs, tables as queries,
};
use crate::rendering::tables::{
    BoardTableCard, EffectiveItemView, SessionOrderView, SplitView, TabView, TablesBoardTemplate,
    TablesSessionTemplate,
};
use crate::rendering::{PageMeta, render_html};

fn session_url(session_id: &str) -> String {
    format!("/dashboard/tables/sessions/{session_id}")
}

pub async fn board_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let staff_access = access::staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
    )
    .await?;
    if !staff_access.board {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let all_tables = queries::list_tables(&state.pool, &est.id).await?;
    let active_sessions = table_sessions::list_active_sessions(&state.pool, &est.id).await?;
    let cards: Vec<BoardTableCard> = all_tables
        .into_iter()
        .map(|t| {
            let active = active_sessions.iter().find(|s| s.table_id == t.id);
            BoardTableCard {
                id: t.id,
                label: t.label,
                area: t.area,
                capacity: t.capacity,
                is_active: t.is_active,
                session_id: active.map(|s| s.session_id.clone()),
                session_state: active.map(|s| s.state.clone()),
                join_code: active.and_then(|s| s.join_code.clone()),
                open_calls: active.map_or(0, |s| s.open_calls),
            }
        })
        .collect();
    let (snapshot_version, is_outdated) =
        catalog_snapshots::channel_status(&state.pool, &est.id, TABLE_CATALOG_CHANNEL).await?;
    let notifications_enabled = notifications::page_available(&state, &tenant).await?;
    let (jar, flash) = take_flash(jar);
    let tpl = TablesBoardTemplate {
        page: PageMeta::new(locale, "tables.board.heading", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "tables",
        csrf_token: tenant.auth.csrf_token,
        tables: cards,
        can_manage_settings: staff_access.settings,
        notifications_enabled,
        catalog_missing: snapshot_version.is_none(),
        catalog_outdated: snapshot_version.is_some() && is_outdated,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn open_session_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(table_id): Path<String>,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Redirect> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let (session, _) = table_sessions_app::open(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &table_id,
    )
    .await?;
    Ok(Redirect::to(&session_url(&session.id)))
}

pub async fn session_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let staff_access = access::staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
    )
    .await?;
    if !staff_access.board {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let session = table_sessions::get_session(&state.pool, &est.id, &session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let table = queries::get_table(&state.pool, &est.id, &session.table_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let join_code = table_sessions::active_join_code(&state.pool, &est.id, &session_id).await?;
    let tabs = table_tabs::list_tabs(&state.pool, &est.id, &session_id).await?;
    let balance = table_tabs::compute_session_balance(&state.pool, &est.id, &session_id).await?;
    let orders = table_tabs::list_session_orders(&state.pool, &est.id, &session_id).await?;
    let calls = table_tabs::list_waiter_calls(&state.pool, &est.id, &session_id).await?;
    let splits = table_tabs::list_bill_splits(&state.pool, &est.id, &session_id).await?;
    let all_tables = queries::list_tables(&state.pool, &est.id).await?;
    let active_sessions = table_sessions::list_active_sessions(&state.pool, &est.id).await?;

    let mut transfer_targets = Vec::new();
    for s in &active_sessions {
        let s_tabs = table_tabs::list_tabs(&state.pool, &est.id, &s.session_id).await?;
        let t_label = all_tables
            .iter()
            .find(|t| t.id == s.table_id)
            .map_or("", |t| t.label.as_str());
        for tab in s_tabs {
            transfer_targets.push((
                s.session_id.clone(),
                tab.id,
                format!("{t_label} · {}", tab.label),
            ));
        }
    }

    let free_tables: Vec<(String, String)> = all_tables
        .into_iter()
        .filter(|t| {
            t.is_active && t.id != table.id && !active_sessions.iter().any(|s| s.table_id == t.id)
        })
        .map(|t| (t.id, t.label))
        .collect();

    let tab_views: Vec<TabView> = tabs
        .iter()
        .map(|tab| {
            let total = balance.tab_totals.get(&tab.id).copied().unwrap_or(0);
            TabView {
                id: tab.id.clone(),
                label: tab.label.clone(),
                total: format_price(total, locale),
            }
        })
        .collect();
    let item_views: Vec<EffectiveItemView> = balance
        .effective_items
        .iter()
        .map(|it| {
            let tab_label = tabs
                .iter()
                .find(|t| t.id == it.tab_id)
                .map_or("", |t| t.label.as_str())
                .to_owned();
            EffectiveItemView {
                order_item_id: it.order_item_id.clone(),
                item_name: it.item_name.clone(),
                tab_id: it.tab_id.clone(),
                tab_label,
                quantity: it.quantity,
                total: format_price(it.total_centavos, locale),
            }
        })
        .collect();
    let order_views: Vec<SessionOrderView> = orders
        .into_iter()
        .map(|o| SessionOrderView {
            order_id: o.order_id,
            order_number: o.order_number,
            state: o.state,
            version: o.version,
            total: format_price(o.total_centavos, locale),
            payment_id: o.payment_id,
            payment_state: o.payment_state,
            payment_version: o.payment_version,
        })
        .collect();
    let split_views: Vec<SplitView> = splits
        .into_iter()
        .map(|s| SplitView {
            split_mode: s.split_mode,
            total: format_price(s.total_centavos, locale),
            parts_json: s.parts_json,
            created_at: s.created_at,
        })
        .collect();

    let snapshot = catalog_snapshots::current(&state.pool, &est.id, TABLE_CATALOG_CHANNEL).await?;
    let (catalog_version, products, addon_groups, half_options, staff_catalog_json) =
        match snapshot.and_then(|s| s.decode().ok().map(|c| (s.version, c))) {
            Some((ver, content)) => {
                let built = build_staff_catalog(ver, &content, locale)?;
                (
                    Some(ver),
                    built.products,
                    built.addon_groups,
                    built.half_options,
                    built.catalog_json,
                )
            }
            None => (None, Vec::new(), Vec::new(), Vec::new(), "{}".to_owned()),
        };

    let (jar, flash) = take_flash(jar);
    let tpl = TablesSessionTemplate {
        page: PageMeta::new(locale, "tables.session.heading", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "tables",
        csrf_token: tenant.auth.csrf_token,
        session_id: session.id,
        table_label: table.label,
        state: session.state.as_str().to_owned(),
        is_open: matches!(
            session.state,
            crate::domain::commerce::state_machine::TableSessionState::Open
                | crate::domain::commerce::state_machine::TableSessionState::BillRequested
        ),
        join_code,
        items_total: format_price(balance.items_total_centavos, locale),
        paid_total: format_price(balance.confirmed_payments_centavos, locale),
        remaining_total: format_price(balance.remaining_centavos, locale),
        has_unsettled_balance: balance.remaining_centavos > 0,
        can_override_close: matches!(
            tenant.role,
            crate::domain::entitlements::MemberRole::Owner
                | crate::domain::entitlements::MemberRole::Manager
        ),
        can_manage_session: Operation::TablesSessionManage.permits(tenant.role),
        tabs: tab_views,
        items: item_views,
        orders: order_views,
        calls,
        splits: split_views,
        transfer_targets,
        free_tables,
        products,
        addon_groups,
        half_options,
        catalog_version,
        staff_catalog_json,
        idempotency_seed: uuid::Uuid::now_v7().to_string(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn rotate_code_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    table_sessions_app::rotate_code(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &session_id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.session.code_rotated",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct MoveTableForm {
    _csrf: String,
    target_table_id: String,
}

pub async fn move_table_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<MoveTableForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    table_sessions_app::move_party(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &session_id,
        &form.target_table_id,
    )
    .await?;
    refresh_boards_or_warn(
        &state.pool,
        &state.kitchen_revisions,
        &tenant.establishment.id,
        "table_session_move",
    )
    .await;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.session.moved",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct TabForm {
    _csrf: String,
    label: String,
}

pub async fn create_tab_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<TabForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let label = validate_label(&form.label).map_err(AppError::Validation)?;
    table_sessions_app::create_tab(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &session_id,
        &label,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.tab.created",
        state.config.cookie_secure,
    ))
}

pub async fn place_order_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(fields): Form<Vec<(String, String)>>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, extract_csrf(&fields))?;
    // Enforce permission before parsing form fields so refused roles always receive 403.
    crate::application::entitlements::authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::TablesOrderPlace,
        crate::domain::billing::billing_now().date_naive(),
    )
    .await?
    .map_err(crate::application::entitlements::Denial::into_error)?;
    let form = parse_staff_order_fields(&fields)?;
    table_orders::place_order(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        table_orders::PlaceTableOrder {
            establishment_id: &tenant.establishment.id,
            session_id: &session_id,
            tab_id: &form.tab_id,
            actor_role: tenant.role.into(),
            participant_id: None,
            catalog_version: form.catalog_version,
            items: vec![OrderItemSelection {
                product_id: form.product_id,
                variation_id: form.variation_id,
                quantity: form.quantity,
                addons: form.addons,
                half: form.half,
            }],
            item_notes: vec![form.item_note],
            note: &form.note,
            idempotency_key: form.idempotency_key.as_deref(),
            payment_method: OfflineMethod::Cash,
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.order.created",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct OrderTransitionForm {
    _csrf: String,
    expected_version: i64,
    action: String,
}

pub async fn transition_order_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path((session_id, order_id)): Path<(String, String)>,
    jar: CookieJar,
    Form(form): Form<OrderTransitionForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let action = match form.action.as_str() {
        "accept" => OrderAction::Accept {
            promised_at: Utc::now() + Duration::minutes(20),
        },
        "prepare" => OrderAction::Prepare,
        "ready" => OrderAction::MarkReady,
        "complete" => OrderAction::Complete,
        "reject" => OrderAction::Reject {
            reason: RejectReason::Other,
        },
        "cancel" => OrderAction::Cancel {
            reason: CancelReason::Other,
        },
        _ => return Err(AppError::Validation("error.tables_invalid_transition")),
    };
    table_orders::progress_order(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &session_id,
        &order_id,
        tenant.role,
        &tenant.auth.account.id,
        form.expected_version,
        action,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.order.updated",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct ConfirmPaymentForm {
    _csrf: String,
    expected_version: i64,
    method: String,
}

pub async fn confirm_payment_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path((session_id, order_id, payment_id)): Path<(String, String, String)>,
    jar: CookieJar,
    Form(form): Form<ConfirmPaymentForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let method = OfflineMethod::parse(&form.method)
        .ok_or(AppError::Validation("error.tables_invalid_payment_method"))?;
    table_orders::confirm_payment(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &session_id,
        &order_id,
        &payment_id,
        form.expected_version,
        method,
        tenant.role,
        &tenant.auth.account.id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.payment.confirmed",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct RefundPaymentForm {
    _csrf: String,
    expected_version: i64,
    amount: String,
}

pub async fn refund_payment_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path((session_id, order_id, payment_id)): Path<(String, String, String)>,
    jar: CookieJar,
    Form(form): Form<RefundPaymentForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let centavos = parse_price_centavos(&form.amount)
        .map_err(|_| AppError::Validation("commerce.invalid_order_price"))?;
    table_orders::refund_payment(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &session_id,
        &order_id,
        &payment_id,
        form.expected_version,
        centavos,
        RefundReason::Other,
        tenant.role,
        &tenant.auth.account.id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.payment.refunded",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct TransferItemForm {
    _csrf: String,
    order_item_id: String,
    from_tab_id: String,
    /// Encoded as `<to_session_id>|<to_tab_id>`.
    target: String,
    quantity: i64,
    #[serde(default)]
    reason: String,
}

pub async fn transfer_item_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<TransferItemForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let (to_session_id, to_tab_id) = form
        .target
        .split_once('|')
        .ok_or(AppError::Validation("error.tables_transfer_same_target"))?;
    table_orders::transfer_item(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        tenant.role,
        table_tabs::ItemTransferCommand {
            establishment_id: &tenant.establishment.id,
            order_item_id: &form.order_item_id,
            from_session_id: &session_id,
            from_tab_id: &form.from_tab_id,
            to_session_id,
            to_tab_id,
            quantity_moved: form.quantity,
            transferred_by_account_id: &tenant.auth.account.id,
            reason: &form.reason,
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.transfer.done",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct SplitBillForm {
    _csrf: String,
    mode: String,
    #[serde(default)]
    parts: usize,
    #[serde(default)]
    custom_amounts: String,
    #[serde(default)]
    item_amount: String,
}

pub async fn split_bill_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<SplitBillForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let mode = SplitMode::parse(&form.mode)
        .ok_or(AppError::Validation("error.tables_split_parts_invalid"))?;
    let custom: Vec<i64> = if form.custom_amounts.trim().is_empty() {
        Vec::new()
    } else {
        form.custom_amounts
            .split([',', ';'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                parse_price_centavos(s)
                    .map_err(|_| AppError::Validation("error.tables_split_sum_mismatch"))
            })
            .collect::<AppResult<Vec<_>>>()?
    };
    let item_total = if form.item_amount.trim().is_empty() {
        None
    } else {
        Some(
            parse_price_centavos(&form.item_amount)
                .map_err(|_| AppError::Validation("error.tables_split_negative"))?,
        )
    };
    table_orders::create_bill_split(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &session_id,
        tenant.role,
        &tenant.auth.account.id,
        mode,
        form.parts.max(1),
        &custom,
        item_total,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.split.saved",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct CallStatusForm {
    _csrf: String,
    status: String,
}

pub async fn update_call_status_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path((session_id, call_id)): Path<(String, String)>,
    jar: CookieJar,
    Form(form): Form<CallStatusForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    table_sessions_app::update_call_status(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &session_id,
        &call_id,
        &form.status,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.call.updated",
        state.config.cookie_secure,
    ))
}

pub async fn request_bill_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    table_sessions_app::request_bill_staff(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &session_id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.session.bill_requested",
        state.config.cookie_secure,
    ))
}

pub async fn reopen_bill_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    table_sessions_app::reopen_bill(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &session_id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &session_url(&session_id),
        false,
        "tables.session.reopened",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct CloseBillForm {
    _csrf: String,
    #[serde(default)]
    override_pending: Option<String>,
    #[serde(default)]
    override_reason: String,
}

pub async fn close_bill_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CloseBillForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    table_sessions_app::close_bill(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &session_id,
        form.override_pending.is_some(),
        &form.override_reason,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/tables",
        false,
        "tables.session.closed",
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct VoidSessionForm {
    _csrf: String,
    #[serde(default)]
    reason: String,
}

pub async fn void_session_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<VoidSessionForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    table_sessions_app::void_session(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &session_id,
        &form.reason,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/tables",
        false,
        "tables.session.voided",
        state.config.cookie_secure,
    ))
}
