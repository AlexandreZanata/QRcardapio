use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;

use super::with_public_cache;
use crate::app::AppState;
use crate::error::AppResult;
use crate::http::middleware::auth::OptionalAuth;
use crate::i18n::{Catalog, Locale};
use crate::rendering::seo::{LegalPageTemplate, SeoNavContext};
use crate::rendering::{PageMeta, render_html};
use crate::seo::legal::LegalPageId;
use crate::seo::routes::RouteCluster;
use crate::seo::schema::legal_json_ld;
use crate::seo::{SeoMeta, absolute_url};

pub async fn terms_page_pt(
    State(state): State<AppState>,
    OptionalAuth(auth): OptionalAuth,
) -> AppResult<Response> {
    render_legal(&state, Locale::PtBr, LegalPageId::Terms, auth.is_some())
}

pub async fn terms_page_en(
    State(state): State<AppState>,
    OptionalAuth(auth): OptionalAuth,
) -> AppResult<Response> {
    render_legal(&state, Locale::En, LegalPageId::Terms, auth.is_some())
}

pub async fn terms_page_es(
    State(state): State<AppState>,
    OptionalAuth(auth): OptionalAuth,
) -> AppResult<Response> {
    render_legal(&state, Locale::Es, LegalPageId::Terms, auth.is_some())
}

pub async fn privacy_page_pt(
    State(state): State<AppState>,
    OptionalAuth(auth): OptionalAuth,
) -> AppResult<Response> {
    render_legal(&state, Locale::PtBr, LegalPageId::Privacy, auth.is_some())
}

pub async fn privacy_page_en(
    State(state): State<AppState>,
    OptionalAuth(auth): OptionalAuth,
) -> AppResult<Response> {
    render_legal(&state, Locale::En, LegalPageId::Privacy, auth.is_some())
}

pub async fn privacy_page_es(
    State(state): State<AppState>,
    OptionalAuth(auth): OptionalAuth,
) -> AppResult<Response> {
    render_legal(&state, Locale::Es, LegalPageId::Privacy, auth.is_some())
}

fn render_legal(
    state: &AppState,
    locale: Locale,
    id: LegalPageId,
    is_logged_in: bool,
) -> AppResult<Response> {
    let cat = Catalog::global();
    let base = &state.config.public_base_url;
    let doc = id.content(locale);
    let cluster = RouteCluster::Legal(id);
    let path = cluster.path_for(locale);
    let canonical = absolute_url(base, path);
    let home_url = absolute_url(base, RouteCluster::Home.path_for(locale));
    let json_ld = legal_json_ld(
        base,
        locale,
        &canonical,
        doc,
        cat.t(locale, "seo.home"),
        &home_url,
    );
    let seo = SeoMeta::indexable(
        base,
        locale,
        path,
        cluster.alternates(base),
        Some(doc.meta_title.to_string()),
        "landing.meta_description",
        Some(doc.meta_description.to_string()),
        "website",
        cat.t(locale, "landing.og_image_alt").to_string(),
        json_ld,
    );
    let tpl = LegalPageTemplate {
        page: PageMeta::with_seo(locale, "", None, seo),
        nav: SeoNavContext::build(locale, cluster, is_logged_in),
        doc,
    };
    with_public_cache(render_html(&tpl, StatusCode::OK)?, is_logged_in)
}
