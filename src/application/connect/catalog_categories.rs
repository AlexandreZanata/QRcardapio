//! Category, variation, and add-on option draft writes for QR Connect `/api/v1/catalog/*`.

use axum::http::StatusCode;
use sqlx::SqlitePool;
use uuid::Uuid;

use super::catalog_types::{
    CreateCategoryRequest, PatchCategoryRequest, PatchPriceAvailabilityRequest, authorize_write,
    desc_text, opt_text, req_text, with_published_false,
};
use super::idempotency::{
    IdempotentOutcome, WriteContext, check_in, problem_outcome, save_if_final_in,
};
use crate::application::entitlements::Enforcement;
use crate::domain::category::Category;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::writes::{
    CATEGORY_DESC_MAX, CATEGORY_NAME_MAX, validate_option_price, validate_required_text,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::connect_catalog_option_writes;
use crate::infrastructure::database::queries::connect_catalog_option_writes::PriceAvailabilityPatch;
use crate::infrastructure::database::queries::connect_catalog_writes::{self, CategoryPatchData};

pub async fn create_category(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    req: CreateCategoryRequest,
) -> AppResult<IdempotentOutcome> {
    authorize_write(pool, catalog, enforcement, ctx).await?;
    let mut tx = begin_immediate(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }

    let outcome = match build_category(ctx, req) {
        Ok(cat) => {
            let created = connect_catalog_writes::create_category_in(&mut tx, &cat).await?;
            IdempotentOutcome::json(StatusCode::CREATED, with_published_false(created)?)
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

fn build_category(ctx: &WriteContext<'_>, req: CreateCategoryRequest) -> AppResult<Category> {
    let err_name = "error.name_required";
    let err_desc = "connect.error.invalid_catalog_input";
    let now = ctx.now.to_rfc3339();
    Ok(Category {
        id: Uuid::now_v7().to_string(),
        establishment_id: ctx.establishment_id.to_owned(),
        name: validate_required_text(&req.name, CATEGORY_NAME_MAX, err_name)?,
        name_en: opt_text(req.name_en, CATEGORY_NAME_MAX, err_desc)?.unwrap_or_default(),
        name_es: opt_text(req.name_es, CATEGORY_NAME_MAX, err_desc)?.unwrap_or_default(),
        description: desc_text(req.description, CATEGORY_DESC_MAX, err_desc)?.unwrap_or_default(),
        description_en: desc_text(req.description_en, CATEGORY_DESC_MAX, err_desc)?
            .unwrap_or_default(),
        description_es: desc_text(req.description_es, CATEGORY_DESC_MAX, err_desc)?
            .unwrap_or_default(),
        position: 0,
        is_visible: req.visible.unwrap_or(true),
        created_at: now.clone(),
        updated_at: now,
    })
}

pub async fn patch_category(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    cat_id: &str,
    req: PatchCategoryRequest,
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
        if req.name.is_none()
            && req.name_en.is_none()
            && req.name_es.is_none()
            && req.description.is_none()
            && req.description_en.is_none()
            && req.description_es.is_none()
            && req.visible.is_none()
        {
            return Err(AppError::Validation(err_desc));
        }
        Ok((
            req_text(req.name, CATEGORY_NAME_MAX, err_name)?,
            opt_text(req.name_en, CATEGORY_NAME_MAX, err_desc)?,
            opt_text(req.name_es, CATEGORY_NAME_MAX, err_desc)?,
            desc_text(req.description, CATEGORY_DESC_MAX, err_desc)?,
            desc_text(req.description_en, CATEGORY_DESC_MAX, err_desc)?,
            desc_text(req.description_es, CATEGORY_DESC_MAX, err_desc)?,
            req.visible,
        ))
    })();

    let outcome = match validated {
        Ok((name, name_en, name_es, desc, desc_en, desc_es, visible)) => {
            let patch = CategoryPatchData {
                name: name.as_deref(),
                name_en: name_en.as_deref(),
                name_es: name_es.as_deref(),
                description: desc.as_deref(),
                description_en: desc_en.as_deref(),
                description_es: desc_es.as_deref(),
                is_visible: visible,
            };
            let Some(updated) = connect_catalog_writes::patch_category_in(
                &mut tx,
                ctx.establishment_id,
                cat_id,
                patch,
                &ctx.now.to_rfc3339(),
            )
            .await?
            else {
                return Err(AppError::NotFound("error.not_found"));
            };
            IdempotentOutcome::json(StatusCode::OK, with_published_false(updated)?)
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

pub async fn patch_variation(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    variation_id: &str,
    req: PatchPriceAvailabilityRequest,
) -> AppResult<IdempotentOutcome> {
    patch_price_availability(pool, catalog, enforcement, ctx, variation_id, req, true).await
}

pub async fn patch_option(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    option_id: &str,
    req: PatchPriceAvailabilityRequest,
) -> AppResult<IdempotentOutcome> {
    patch_price_availability(pool, catalog, enforcement, ctx, option_id, req, false).await
}

async fn patch_price_availability(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    id: &str,
    req: PatchPriceAvailabilityRequest,
    is_variation: bool,
) -> AppResult<IdempotentOutcome> {
    authorize_write(pool, catalog, enforcement, ctx).await?;
    let mut tx = begin_immediate(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }

    let validated = (|| -> AppResult<PriceAvailabilityPatch> {
        if req.price_centavos.is_none() && req.available.is_none() {
            return Err(AppError::Validation("commerce.catalog.invalid_options"));
        }
        Ok(PriceAvailabilityPatch {
            price_centavos: req.price_centavos.map(validate_option_price).transpose()?,
            is_available: req.available,
        })
    })();

    let outcome = match validated {
        Ok(patch) => {
            let now = ctx.now.to_rfc3339();
            let body = if is_variation {
                connect_catalog_option_writes::patch_variation_in(
                    &mut tx,
                    ctx.establishment_id,
                    id,
                    patch,
                    &now,
                )
                .await?
                .map(with_published_false)
                .transpose()?
            } else {
                connect_catalog_option_writes::patch_option_in(
                    &mut tx,
                    ctx.establishment_id,
                    id,
                    patch,
                    &now,
                )
                .await?
                .map(with_published_false)
                .transpose()?
            };
            let Some(body) = body else {
                return Err(AppError::NotFound("error.not_found"));
            };
            IdempotentOutcome::json(StatusCode::OK, body)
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
