use axum::Form;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use chrono::Utc;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::resolve_capability_with_catalog;
use crate::application::tables::{TABLE_CATALOG_CHANNEL, TABLE_COOKIE_NAME};
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Capability;
use crate::domain::tables::hash_secret;
use crate::error::{AppError, AppResult};
use crate::i18n::format_price;
use crate::infrastructure::database::queries::{
    catalog_snapshots, table_sessions, table_tabs, tables,
};
use crate::rendering::tables::{PublicTableProduct, PublicTableTemplate};
use crate::rendering::{PageMeta, render_html};

fn participant_cookie(token: String, secure: bool) -> Cookie<'static> {
    Cookie::build((TABLE_COOKIE_NAME, token))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(secure)
        .build()
}

pub async fn table_page(
    State(state): State<AppState>,
    crate::http::middleware::locale::RequestLocale(locale): crate::http::middleware::locale::RequestLocale,
    Path(table_token): Path<String>,
    jar: CookieJar,
) -> AppResult<Response> {
    let resolved = tables::resolve_active_token(&state.pool, &table_token)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    let entitled = resolve_capability_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &resolved.establishment_id,
        Capability::TablesOrderCreate,
        today,
    )
    .await?
    .is_allowed();
    let active_session = if entitled && resolved.is_active {
        table_sessions::get_open_session_for_table(
            &state.pool,
            &resolved.establishment_id,
            &resolved.table_id,
        )
        .await?
    } else {
        None
    };

    let mut admitted = false;
    let mut default_tab_id = None;
    let mut session_id = None;
    let mut catalog_version = None;
    let mut products = Vec::new();
    let mut order_total = None;

    if let Some(session) = &active_session {
        session_id = Some(session.id.clone());
        if let Some(cookie) = jar.get(TABLE_COOKIE_NAME) {
            admitted = table_sessions::find_admitted_participant(
                &state.pool,
                &resolved.establishment_id,
                &session.id,
                cookie.value(),
            )
            .await?
            .is_some();
        }
        if admitted {
            let tabs =
                table_tabs::list_tabs(&state.pool, &resolved.establishment_id, &session.id).await?;
            default_tab_id = tabs.first().map(|t| t.id.clone());
            let bal = table_tabs::compute_session_balance(
                &state.pool,
                &resolved.establishment_id,
                &session.id,
            )
            .await?;
            order_total = Some(format_price(bal.items_total_centavos, locale));
        }
        if let Some(snap) = catalog_snapshots::current(
            &state.pool,
            &resolved.establishment_id,
            TABLE_CATALOG_CHANNEL,
        )
        .await?
        {
            catalog_version = Some(snap.version);
            if let Ok(content) = snap.decode() {
                for cat in content.categories {
                    for p in cat.products {
                        if p.is_available {
                            products.push(PublicTableProduct {
                                id: p.id,
                                name: p.name,
                                price: format_price(p.price_centavos, locale),
                            });
                        }
                    }
                }
            }
        }
    }

    let tpl = PublicTableTemplate {
        page: PageMeta::new(locale, "tables.public.title", None),
        table_token,
        establishment_name: resolved.establishment_name,
        menu_url: resolved
            .is_menu_published
            .then(|| format!("/c/{}", resolved.establishment_slug)),
        table_label: resolved.table_label,
        available: entitled && resolved.is_active && active_session.is_some(),
        admitted,
        session_id,
        default_tab_id,
        catalog_version,
        products,
        order_total,
    };
    render_html(&tpl, StatusCode::OK)
}

#[derive(Deserialize)]
pub struct JoinTableForm {
    join_code: String,
    #[serde(default)]
    display_label: String,
}

pub async fn join_submit(
    State(state): State<AppState>,
    Path(table_token): Path<String>,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<JoinTableForm>,
) -> AppResult<Response> {
    let resolved = tables::resolve_active_token(&state.pool, &table_token)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let session = table_sessions::get_open_session_for_table(
        &state.pool,
        &resolved.establishment_id,
        &resolved.table_id,
    )
    .await?
    .ok_or(AppError::Forbidden("error.tables_session_not_open"))?;
    let client_ip = headers
        .get("x-forwarded-for")
        .or_else(|| headers.get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("loopback");
    let client_key = hash_secret(client_ip);
    let raw_token = table_sessions::verify_and_admit_participant(
        &state.pool,
        &resolved.establishment_id,
        &session.id,
        &client_key,
        &form.join_code,
        &form.display_label,
        Utc::now(),
    )
    .await?;
    let jar = jar.add(participant_cookie(raw_token, state.config.cookie_secure));
    Ok((jar, Redirect::to(&format!("/t/{table_token}"))).into_response())
}
