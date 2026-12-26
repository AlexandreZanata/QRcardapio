//! Request DTOs and validation helpers for QR Connect draft catalog writes.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_date;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::writes::{
    reject_null, validate_description_text, validate_optional_text, validate_required_text,
};
use crate::domain::entitlements::{ActorRole, Operation};
use crate::error::{AppError, AppResult};
use sqlx::SqlitePool;

use super::idempotency::WriteContext;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateProductRequest {
    pub category_id: String,
    pub name: String,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_es: Option<String>,
    pub price_centavos: i64,
    #[serde(default, deserialize_with = "reject_null")]
    pub available: Option<bool>,
    #[serde(default, deserialize_with = "reject_null")]
    pub visible: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchProductRequest {
    #[serde(default, deserialize_with = "reject_null")]
    pub category_id: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub price_centavos: Option<i64>,
    #[serde(default, deserialize_with = "reject_null")]
    pub available: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCategoryRequest {
    pub name: String,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub visible: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchCategoryRequest {
    #[serde(default, deserialize_with = "reject_null")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub name_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_en: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub description_es: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub visible: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchPriceAvailabilityRequest {
    #[serde(default, deserialize_with = "reject_null")]
    pub price_centavos: Option<i64>,
    #[serde(default, deserialize_with = "reject_null")]
    pub available: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptyRequest {}

pub(super) async fn authorize_write(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
) -> AppResult<()> {
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        ctx.establishment_id,
        ActorRole::IntegrationCredential,
        Operation::ConnectCatalogWrite,
        billing_date(ctx.now),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    Ok(())
}

pub(super) fn with_published_false<T: Serialize>(value: T) -> AppResult<String> {
    let mut json_val = serde_json::to_value(value)
        .map_err(|e| AppError::Internal(format!("serialize catalog resource: {e}")))?;
    if let Value::Object(map) = &mut json_val {
        map.insert("published".into(), Value::Bool(false));
    }
    Ok(json_val.to_string())
}

pub(super) fn opt_text(
    raw: Option<String>,
    max_chars: usize,
    err_key: &'static str,
) -> AppResult<Option<String>> {
    raw.map(|v| validate_optional_text(&v, max_chars, err_key))
        .transpose()
}

pub(super) fn desc_text(
    raw: Option<String>,
    max_chars: usize,
    err_key: &'static str,
) -> AppResult<Option<String>> {
    raw.map(|v| validate_description_text(&v, max_chars, err_key))
        .transpose()
}

pub(super) fn req_text(
    raw: Option<String>,
    max_chars: usize,
    err_key: &'static str,
) -> AppResult<Option<String>> {
    raw.map(|v| validate_required_text(&v, max_chars, err_key))
        .transpose()
}
