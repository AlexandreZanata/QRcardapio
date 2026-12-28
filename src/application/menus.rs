use chrono::Utc;
use sqlx::SqlitePool;
use uuid::Uuid;

use super::images::{ensure_storage_left, remove_unused_files};
use crate::domain::audit::AuditScope;
use crate::domain::category::Category;
use crate::domain::establishment::{sanitize_optional_text, validate_non_empty_name};
use crate::domain::product::{Product, parse_price_centavos};
use crate::domain::publication::MediaKind;
use crate::error::{AppError, AppResult};
use crate::infrastructure::assets::AssetProcessor;
use crate::infrastructure::database::queries::{
    PhotoChange, delete_category_with_scope, delete_product_with_scope, find_category_for_est,
    find_product_for_est, insert_category_with_scope, insert_product_with_scope,
    move_category_for_est, move_product_for_est, remove_files_if_unused,
    toggle_product_availability_with_scope, update_category_for_est, update_product_with_scope,
};

pub struct CategoryInput<'a> {
    pub name: &'a str,
    pub name_en: &'a str,
    pub name_es: &'a str,
    pub description: &'a str,
    pub description_en: &'a str,
    pub description_es: &'a str,
    pub is_visible: bool,
}

pub struct ProductInput<'a> {
    pub category_id: &'a str,
    pub name: &'a str,
    pub name_en: &'a str,
    pub name_es: &'a str,
    pub description: &'a str,
    pub description_en: &'a str,
    pub description_es: &'a str,
    pub price_raw: &'a str,
    pub is_available: bool,
    pub is_visible: bool,
}

pub async fn create_category<'a>(
    pool: &SqlitePool,
    est_id: impl Into<AuditScope<'a>>,
    input: CategoryInput<'_>,
) -> AppResult<Category> {
    let scope = est_id.into();
    let est_id = scope.est_id;
    let name = validate_non_empty_name(input.name, 80)?;
    let now = Utc::now().to_rfc3339();
    let cat = Category {
        id: Uuid::now_v7().to_string(),
        establishment_id: est_id.to_string(),
        name,
        name_en: sanitize_optional_text(input.name_en, 80),
        name_es: sanitize_optional_text(input.name_es, 80),
        description: sanitize_optional_text(input.description, 240),
        description_en: sanitize_optional_text(input.description_en, 240),
        description_es: sanitize_optional_text(input.description_es, 240),
        position: 0,
        is_visible: input.is_visible,
        created_at: now.clone(),
        updated_at: now,
    };
    insert_category_with_scope(pool, scope, &cat).await?;
    find_category_for_est(pool, est_id, &cat.id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))
}

pub async fn update_category(
    pool: &SqlitePool,
    est_id: &str,
    cat_id: &str,
    input: CategoryInput<'_>,
) -> AppResult<()> {
    let name = validate_non_empty_name(input.name, 80)?;
    let now = Utc::now().to_rfc3339();
    let updated = update_category_for_est(
        pool,
        est_id,
        cat_id,
        &name,
        &sanitize_optional_text(input.name_en, 80),
        &sanitize_optional_text(input.name_es, 80),
        &sanitize_optional_text(input.description, 240),
        &sanitize_optional_text(input.description_en, 240),
        &sanitize_optional_text(input.description_es, 240),
        input.is_visible,
        &now,
    )
    .await?;

    if !updated {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

pub async fn delete_category<'a>(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    est_id: impl Into<AuditScope<'a>>,
    cat_id: &str,
) -> AppResult<()> {
    let scope = est_id.into();
    let est_id = scope.est_id;
    let now = Utc::now().to_rfc3339();
    for asset in delete_category_with_scope(pool, scope, cat_id, &now).await? {
        remove_files_if_unused(pool, assets, est_id, &asset).await;
    }
    Ok(())
}

pub async fn move_category(
    pool: &SqlitePool,
    est_id: &str,
    cat_id: &str,
    move_up: bool,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    if !move_category_for_est(pool, est_id, cat_id, move_up, &now).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

pub async fn create_product<'a>(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    est_id: impl Into<AuditScope<'a>>,
    input: ProductInput<'_>,
    image_bytes: Option<Vec<u8>>,
) -> AppResult<Product> {
    let scope = est_id.into();
    let est_id = scope.est_id;
    let name = validate_non_empty_name(input.name, 100)?;
    let price_centavos = parse_price_centavos(input.price_raw)?;

    if find_category_for_est(pool, est_id, input.category_id)
        .await?
        .is_none()
    {
        return Err(AppError::Forbidden("error.forbidden"));
    }

    let image_asset = match image_bytes {
        Some(bytes) if !bytes.is_empty() => {
            ensure_storage_left(pool, est_id).await?;
            let (asset, _, _) = assets
                .process_and_store(est_id, MediaKind::ProductImage, bytes)
                .await?;
            Some(asset)
        }
        _ => None,
    };

    let now = Utc::now().to_rfc3339();
    let prod = Product {
        id: Uuid::now_v7().to_string(),
        establishment_id: est_id.to_string(),
        category_id: input.category_id.to_string(),
        name,
        name_en: sanitize_optional_text(input.name_en, 100),
        name_es: sanitize_optional_text(input.name_es, 100),
        description: sanitize_optional_text(input.description, 320),
        description_en: sanitize_optional_text(input.description_en, 320),
        description_es: sanitize_optional_text(input.description_es, 320),
        price_centavos,
        image_asset_id: image_asset.as_ref().map(|a| a.id.clone()),
        position: 0,
        is_available: input.is_available,
        is_visible: input.is_visible,
        created_at: now.clone(),
        updated_at: now,
    };

    let photo = image_asset.as_ref();
    let saved = insert_product_with_scope(pool, scope, &prod, photo).await;
    remove_unused_files(pool, assets, est_id, photo, saved.map(|()| None)).await?;

    find_product_for_est(pool, est_id, &prod.id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))
}

pub async fn update_product<'a>(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    est_id: impl Into<AuditScope<'a>>,
    prod_id: &str,
    input: ProductInput<'_>,
    new_image: Option<Vec<u8>>,
    remove_image: bool,
) -> AppResult<()> {
    let scope = est_id.into();
    let est_id = scope.est_id;
    let existing = find_product_for_est(pool, est_id, prod_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;

    let name = validate_non_empty_name(input.name, 100)?;
    let price_centavos = parse_price_centavos(input.price_raw)?;

    if find_category_for_est(pool, est_id, input.category_id)
        .await?
        .is_none()
    {
        return Err(AppError::Forbidden("error.forbidden"));
    }

    let new_photo = match new_image {
        Some(bytes) if !bytes.is_empty() => {
            if existing.image_asset_id.is_none() {
                ensure_storage_left(pool, est_id).await?;
            }
            let (asset, _, _) = assets
                .process_and_store(est_id, MediaKind::ProductImage, bytes)
                .await?;
            Some(asset)
        }
        _ => None,
    };
    let photo = match &new_photo {
        Some(asset) => PhotoChange::Replace(asset),
        None if remove_image => PhotoChange::Remove,
        None => PhotoChange::Keep,
    };

    let prod = Product {
        category_id: input.category_id.to_string(),
        name,
        name_en: sanitize_optional_text(input.name_en, 100),
        name_es: sanitize_optional_text(input.name_es, 100),
        description: sanitize_optional_text(input.description, 320),
        description_en: sanitize_optional_text(input.description_en, 320),
        description_es: sanitize_optional_text(input.description_es, 320),
        price_centavos,
        is_available: input.is_available,
        is_visible: input.is_visible,
        updated_at: Utc::now().to_rfc3339(),
        ..existing
    };
    let saved = update_product_with_scope(pool, scope, &prod, photo).await;
    remove_unused_files(pool, assets, est_id, new_photo.as_ref(), saved).await
}

pub async fn toggle_product_availability<'a>(
    pool: &SqlitePool,
    est_id: impl Into<AuditScope<'a>>,
    prod_id: &str,
) -> AppResult<bool> {
    let now = Utc::now().to_rfc3339();
    toggle_product_availability_with_scope(pool, est_id.into(), prod_id, &now)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))
}

pub async fn delete_product<'a>(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    est_id: impl Into<AuditScope<'a>>,
    prod_id: &str,
) -> AppResult<()> {
    let scope = est_id.into();
    let est_id = scope.est_id;
    let now = Utc::now().to_rfc3339();
    let removed = delete_product_with_scope(pool, scope, prod_id, &now).await;
    remove_unused_files(pool, assets, est_id, None, removed).await
}

pub async fn move_product(
    pool: &SqlitePool,
    est_id: &str,
    prod_id: &str,
    move_up: bool,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    if !move_product_for_est(pool, est_id, prod_id, move_up, &now).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}
