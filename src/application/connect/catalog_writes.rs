//! Product draft writes for QR Connect `/api/v1/catalog/products*`.
//! Category, option, and publication handlers live in sibling modules.

use axum::http::StatusCode;
use serde_json::json;
use sqlx::{Acquire, SqlitePool};
use uuid::Uuid;

pub use super::catalog_categories::{
    create_category, patch_category, patch_option, patch_variation,
};
pub use super::catalog_publish::publish_catalog;
pub use super::catalog_types::{
    CreateCategoryRequest, CreateProductRequest, EmptyRequest, PatchCategoryRequest,
    PatchPriceAvailabilityRequest, PatchProductRequest,
};
use super::catalog_types::{authorize_write, desc_text, opt_text, req_text, with_published_false};
use super::idempotency::{
    IdempotentOutcome, WriteContext, check_in, problem_outcome, save_if_final_in,
};
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::writes::{
    PRODUCT_DESC_MAX, PRODUCT_NAME_MAX, validate_product_price, validate_required_text,
};
use crate::domain::product::Product;
use crate::error::{AppError, AppResult};
use crate::infrastructure::assets::AssetProcessor;
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::connect_catalog_writes::{self, ProductPatchData};

pub async fn create_product(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    req: CreateProductRequest,
) -> AppResult<IdempotentOutcome> {
    authorize_write(pool, catalog, enforcement, ctx).await?;
    let mut tx = begin_immediate(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }

    let outcome = match build_product(ctx, req) {
        Ok(product) => {
            let mut sp = tx.begin().await?;
            match connect_catalog_writes::create_product_in(&mut sp, &product).await {
                Ok(created) => {
                    sp.commit().await?;
                    IdempotentOutcome::json(StatusCode::CREATED, with_published_false(created)?)
                }
                Err(AppError::NotFound(k)) => {
                    sp.rollback().await?;
                    return Err(AppError::NotFound(k));
                }
                Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => {
                    sp.rollback().await?;
                    problem_outcome(ctx, err.status_code(), err.i18n_key(), None)
                }
                Err(err) => return Err(err),
            }
        }
        Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => {
            problem_outcome(ctx, err.status_code(), err.i18n_key(), None)
        }
        Err(err) => return Err(err),
    };
    save_if_final_in(&mut tx, ctx, &outcome).await?;
    tx.commit().await?;
    Ok(outcome)
}

fn build_product(ctx: &WriteContext<'_>, req: CreateProductRequest) -> AppResult<Product> {
    let err_name = "error.name_required";
    let err_desc = "connect.error.invalid_catalog_input";
    let category_id = req.category_id.trim();
    if category_id.is_empty() || category_id.chars().any(char::is_control) {
        return Err(AppError::Validation(err_desc));
    }
    let now = ctx.now.to_rfc3339();
    Ok(Product {
        id: Uuid::now_v7().to_string(),
        establishment_id: ctx.establishment_id.to_owned(),
        category_id: category_id.to_owned(),
        name: validate_required_text(&req.name, PRODUCT_NAME_MAX, err_name)?,
        name_en: opt_text(req.name_en, PRODUCT_NAME_MAX, err_desc)?.unwrap_or_default(),
        name_es: opt_text(req.name_es, PRODUCT_NAME_MAX, err_desc)?.unwrap_or_default(),
        description: desc_text(req.description, PRODUCT_DESC_MAX, err_desc)?.unwrap_or_default(),
        description_en: desc_text(req.description_en, PRODUCT_DESC_MAX, err_desc)?
            .unwrap_or_default(),
        description_es: desc_text(req.description_es, PRODUCT_DESC_MAX, err_desc)?
            .unwrap_or_default(),
        price_centavos: validate_product_price(req.price_centavos)?,
        image_asset_id: None,
        position: 0,
        is_available: req.available.unwrap_or(true),
        is_visible: req.visible.unwrap_or(true),
        created_at: now.clone(),
        updated_at: now,
    })
}

pub async fn patch_product(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    product_id: &str,
    req: PatchProductRequest,
) -> AppResult<IdempotentOutcome> {
    authorize_write(pool, catalog, enforcement, ctx).await?;
    let mut tx = begin_immediate(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }

    let err_name = "error.name_required";
    let err_desc = "connect.error.invalid_catalog_input";
    let validated = (|| -> AppResult<_> {
        if req.category_id.is_none()
            && req.name.is_none()
            && req.name_en.is_none()
            && req.name_es.is_none()
            && req.description.is_none()
            && req.description_en.is_none()
            && req.description_es.is_none()
            && req.price_centavos.is_none()
            && req.available.is_none()
        {
            return Err(AppError::Validation(err_desc));
        }
        let category_id = req
            .category_id
            .map(|c| {
                let trimmed = c.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                    Err(AppError::Validation(err_desc))
                } else {
                    Ok(trimmed.to_owned())
                }
            })
            .transpose()?;
        Ok((
            category_id,
            req_text(req.name, PRODUCT_NAME_MAX, err_name)?,
            opt_text(req.name_en, PRODUCT_NAME_MAX, err_desc)?,
            opt_text(req.name_es, PRODUCT_NAME_MAX, err_desc)?,
            desc_text(req.description, PRODUCT_DESC_MAX, err_desc)?,
            desc_text(req.description_en, PRODUCT_DESC_MAX, err_desc)?,
            desc_text(req.description_es, PRODUCT_DESC_MAX, err_desc)?,
            req.price_centavos.map(validate_product_price).transpose()?,
            req.available,
        ))
    })();

    let outcome = match validated {
        Ok((cat_id, name, name_en, name_es, desc, desc_en, desc_es, price, available)) => {
            let mut sp = tx.begin().await?;
            let patch = ProductPatchData {
                category_id: cat_id.as_deref(),
                name: name.as_deref(),
                name_en: name_en.as_deref(),
                name_es: name_es.as_deref(),
                description: desc.as_deref(),
                description_en: desc_en.as_deref(),
                description_es: desc_es.as_deref(),
                price_centavos: price,
                is_available: available,
            };
            match connect_catalog_writes::patch_product_in(
                &mut sp,
                ctx.establishment_id,
                product_id,
                patch,
                &ctx.now.to_rfc3339(),
            )
            .await
            {
                Ok(Some(updated)) => {
                    sp.commit().await?;
                    IdempotentOutcome::json(StatusCode::OK, with_published_false(updated)?)
                }
                Ok(None) => {
                    sp.rollback().await?;
                    return Err(AppError::NotFound("error.not_found"));
                }
                Err(AppError::NotFound(k)) => {
                    sp.rollback().await?;
                    return Err(AppError::NotFound(k));
                }
                Err(err) => return Err(err),
            }
        }
        Err(err @ AppError::Validation(_)) => {
            problem_outcome(ctx, err.status_code(), err.i18n_key(), None)
        }
        Err(err) => return Err(err),
    };
    save_if_final_in(&mut tx, ctx, &outcome).await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn delete_product(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    product_id: &str,
) -> AppResult<IdempotentOutcome> {
    authorize_write(pool, catalog, enforcement, ctx).await?;
    let mut tx = begin_immediate(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }

    let Some(orphaned) = connect_catalog_writes::delete_product_in(
        &mut tx,
        ctx.establishment_id,
        product_id,
        &ctx.now.to_rfc3339(),
    )
    .await?
    else {
        return Err(AppError::NotFound("error.not_found"));
    };

    let outcome = IdempotentOutcome::json(
        StatusCode::OK,
        json!({ "id": product_id, "deleted": true, "published": false }).to_string(),
    );
    save_if_final_in(&mut tx, ctx, &outcome).await?;
    tx.commit().await?;

    if let Some(asset) = orphaned {
        crate::infrastructure::database::queries::remove_files_if_unused(
            pool,
            assets,
            ctx.establishment_id,
            &asset,
        )
        .await;
    }
    Ok(outcome)
}
