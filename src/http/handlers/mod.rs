pub mod admin;
pub mod admin_affiliate_detail;
pub mod admin_affiliates;
pub mod admin_outbox;
pub mod affiliates;
pub mod analytics;
pub mod audit;
pub mod auth;
mod auth_query;
pub mod billing;
pub mod billing_changes;
pub mod billing_links;
pub mod billing_payer;
pub mod billing_webhooks;
pub mod categories;
pub mod commerce;
pub mod connect;
pub mod custom_domain_host;
pub mod custom_domains;
pub mod dashboard;
pub mod data_export;
pub mod delivery;
pub mod fleet;
pub mod google;
pub mod health;
pub mod kitchen;
pub mod loyalty;
pub mod mcp;
pub mod menu_editor;
pub mod notifications;
pub mod ocr;
pub mod ocr_form;
pub mod onboarding;
pub mod pos;
pub mod product_multipart;
pub mod products;
pub mod public;
pub mod qr;
pub mod seo;
pub mod settings;
pub mod settings_menu;
pub mod tables;
pub mod team;
pub mod units;

use crate::app::AppState;
use crate::application::entitlements::{Denial, authorize_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::error::AppResult;
use crate::http::middleware::auth::TenantContext;

/// Checks an operational contract rule for the current tenant using the configured catalog.
pub(crate) async fn authorize_tenant(
    state: &AppState,
    tenant: &TenantContext,
    operation: Operation,
) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        operation,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    Ok(())
}
