pub mod admin;
pub mod affiliates;
pub mod analytics;
pub mod assets;
pub mod audit;
pub mod auth;
pub mod billing;
pub mod choice_rule;
pub mod connect;
pub mod connect_automations;
pub mod custom_domains;
pub mod dashboard;
pub mod data_export;
pub mod delivery;
pub mod delivery_ratings;
pub mod error_page;
pub mod fleet;
pub mod google;
pub mod journey;
pub mod kitchen;
pub mod kitchen_extra;
pub mod landing;
pub mod loyalty;
pub mod loyalty_card;
pub mod loyalty_referral;
pub mod mcp;
pub mod menu_editor;
pub mod notifications;
pub mod ocr;
pub mod pos;
pub mod pos_terminal;
pub mod public_menu;
pub mod qr;
pub mod seo;
pub mod storefront;
pub mod tables;
pub mod team;
pub mod units;
pub mod usage;

use askama::Template;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use crate::error::{AppError, AppResult};
use crate::i18n::{Catalog, Locale, format_price};
use crate::seo::SeoMeta;
use crate::seo::legal::LegalPageId;
use crate::seo::routes::RouteCluster;

#[derive(Debug, Clone)]
pub struct FlashMessage {
    pub is_error: bool,
    pub key: String,
}

#[derive(Debug, Clone)]
pub struct PageMeta {
    pub locale: Locale,
    pub locale_code: &'static str,
    pub i18n_version: String,
    pub title_key: &'static str,
    pub flash: Option<FlashMessage>,
    pub catalog: &'static Catalog,
    pub seo: SeoMeta,
    /// Shows the Team sidebar link only for owners and managers.
    pub can_manage_team: bool,
}

impl PageMeta {
    /// Terms of use page in the page's locale.
    pub fn terms_url(&self) -> &'static str {
        RouteCluster::Legal(LegalPageId::Terms).path_for(self.locale)
    }

    /// Privacy policy page in the page's locale.
    pub fn privacy_url(&self) -> &'static str {
        RouteCluster::Legal(LegalPageId::Privacy).path_for(self.locale)
    }

    pub fn new(locale: Locale, title_key: &'static str, flash: Option<FlashMessage>) -> Self {
        Self::with_seo(
            locale,
            title_key,
            flash,
            SeoMeta::noindex("landing.meta_description"),
        )
    }

    pub fn with_seo(
        locale: Locale,
        title_key: &'static str,
        flash: Option<FlashMessage>,
        seo: SeoMeta,
    ) -> Self {
        let catalog = Catalog::global();
        Self {
            locale,
            locale_code: locale.code(),
            i18n_version: catalog.version_hash().to_string(),
            title_key,
            flash,
            catalog,
            seo,
            can_manage_team: false,
        }
    }

    /// Enables the Team navigation link for owners and managers only.
    pub fn with_member_role(mut self, role: crate::domain::entitlements::MemberRole) -> Self {
        self.can_manage_team = matches!(
            role,
            crate::domain::entitlements::MemberRole::Owner
                | crate::domain::entitlements::MemberRole::Manager
        );
        self
    }

    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.catalog.t(self.locale, key)
    }

    pub fn t_ns(&self, prefix: &str, value: &str) -> String {
        let key = format!("{prefix}.{value}");
        self.catalog.t(self.locale, &key).to_owned()
    }

    pub fn seo_title(&self) -> &str {
        self.seo
            .title_override
            .as_deref()
            .unwrap_or_else(|| self.t(self.title_key))
    }

    pub fn seo_description(&self) -> &str {
        self.seo
            .description_override
            .as_deref()
            .unwrap_or_else(|| self.t(self.seo.description_key))
    }

    /// A calendar date (`YYYY-MM-DD`) as the reader writes it. `i18n.js` formats the same way
    /// for elements with `data-local-date`.
    pub fn local_date(&self, iso: &str) -> String {
        chrono::NaiveDate::parse_from_str(iso, "%Y-%m-%d").map_or_else(
            |_| iso.to_owned(),
            |date| analytics::format_date(date, self.locale),
        )
    }

    pub fn timestamp(&self, timestamp: &str) -> String {
        chrono::DateTime::parse_from_rfc3339(timestamp).map_or_else(
            |_| timestamp.to_owned(),
            |date| date.to_utc().format("%Y-%m-%d %H:%M UTC").to_string(),
        )
    }

    pub fn price(&self, centavos: i64) -> String {
        format_price(centavos, self.locale)
    }
}

pub fn render_html<T: Template>(tpl: &T, status: StatusCode) -> AppResult<Response> {
    let body = tpl
        .render()
        .map_err(|e| AppError::Internal(format!("template render failed: {e}")))?;
    Ok((status, Html(assets::version_static_assets(body))).into_response())
}
