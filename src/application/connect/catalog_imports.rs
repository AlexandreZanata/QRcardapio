//! Synchronous atomic batch catalog import for QR Connect `POST /api/v1/catalog/imports`.

use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use sqlx::{Acquire, SqlitePool};

pub use super::catalog_import_validation::{
    IMPORT_MAX_BODY_BYTES, ImportCatalogItem, ImportCatalogRequest, ImportLineError,
    MAX_IMPORT_ITEMS, parse_import_errors_from_raw,
};
use super::catalog_import_validation::{
    StagedItem, collect_distinct_categories, collect_distinct_products, validate_items,
};
use super::catalog_types::authorize_write;
use super::idempotency::{
    IdempotentOutcome, WriteContext, check_in, problem_outcome, save_if_final_in,
};
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::connect_catalog_imports::{
    self, ImportWriteOp, MAX_MENU_ROWS_AFTER_COPY,
};
use crate::infrastructure::database::queries::connect_catalog_writes::ProductPatchData;

pub async fn store_import_line_errors(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    errors: Vec<ImportLineError>,
) -> AppResult<IdempotentOutcome> {
    authorize_write(pool, catalog, enforcement, ctx).await?;
    let mut tx = begin_immediate(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }
    let outcome = errors_outcome(ctx, &errors);
    save_if_final_in(&mut tx, ctx, &outcome).await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn import_catalog(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    req: ImportCatalogRequest,
) -> AppResult<IdempotentOutcome> {
    authorize_write(pool, catalog, enforcement, ctx).await?;
    let mut tx = begin_immediate(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }

    if req.items.is_empty() || req.items.len() > MAX_IMPORT_ITEMS {
        let outcome = problem_outcome(
            ctx,
            StatusCode::UNPROCESSABLE_ENTITY,
            "connect.error.import_invalid_items",
            None,
        );
        save_if_final_in(&mut tx, ctx, &outcome).await?;
        tx.commit().await?;
        return Ok(outcome);
    }

    let now_str = ctx.now.to_rfc3339();
    let (staged, mut errors) = validate_items(ctx.establishment_id, req.items, &now_str);
    let existing = connect_catalog_imports::load_existing_ids_in(
        &mut tx,
        ctx.establishment_id,
        &collect_distinct_categories(&staged),
        &collect_distinct_products(&staged),
    )
    .await?;

    for item in &staged {
        match item {
            StagedItem::Create {
                line,
                client_ref,
                product,
            } if !existing.categories.contains(&product.category_id) => {
                errors.push(ImportLineError {
                    line: *line,
                    client_ref: client_ref.clone(),
                    code: "error.not_found",
                });
            }
            StagedItem::Update {
                line,
                client_ref,
                id,
                category_id,
                ..
            } => {
                if !existing.products.contains(id) {
                    errors.push(ImportLineError {
                        line: *line,
                        client_ref: client_ref.clone(),
                        code: "error.not_found",
                    });
                }
                if let Some(cid) = category_id
                    && !existing.categories.contains(cid)
                {
                    errors.push(ImportLineError {
                        line: *line,
                        client_ref: client_ref.clone(),
                        code: "error.not_found",
                    });
                }
            }
            _ => {}
        }
    }

    if !errors.is_empty() {
        errors.sort_by_key(|e| e.line);
        let outcome = errors_outcome(ctx, &errors);
        save_if_final_in(&mut tx, ctx, &outcome).await?;
        tx.commit().await?;
        return Ok(outcome);
    }

    let create_count = staged
        .iter()
        .filter(|it| matches!(it, StagedItem::Create { .. }))
        .count() as i64;
    if create_count > 0 {
        let current_rows =
            connect_catalog_imports::count_menu_rows_in(&mut tx, ctx.establishment_id).await?;
        if current_rows.saturating_add(create_count) > MAX_MENU_ROWS_AFTER_COPY {
            let outcome = problem_outcome(
                ctx,
                StatusCode::UNPROCESSABLE_ENTITY,
                "connect.error.import_too_large",
                None,
            );
            save_if_final_in(&mut tx, ctx, &outcome).await?;
            tx.commit().await?;
            return Ok(outcome);
        }
    }

    let write_ops = to_write_ops(&staged);
    let mut sp = tx.begin().await?;
    let (created, updated, applied) = connect_catalog_imports::apply_import_in(
        &mut sp,
        ctx.establishment_id,
        &write_ops,
        &now_str,
    )
    .await?;
    sp.commit().await?;

    let items_json: Vec<Value> = applied
        .into_iter()
        .map(|row| {
            json!({
                "line": row.line,
                "client_ref": row.client_ref,
                "id": row.id,
                "action": row.action,
            })
        })
        .collect();
    let outcome = IdempotentOutcome::json(
        StatusCode::OK,
        json!({
            "published": false,
            "created": created,
            "updated": updated,
            "items": items_json,
        })
        .to_string(),
    );
    save_if_final_in(&mut tx, ctx, &outcome).await?;
    tx.commit().await?;
    Ok(outcome)
}

fn to_write_ops(staged: &[StagedItem]) -> Vec<ImportWriteOp<'_>> {
    staged
        .iter()
        .map(|it| match it {
            StagedItem::Create {
                line,
                client_ref,
                product,
            } => ImportWriteOp::Create {
                line: *line,
                client_ref: client_ref.as_deref(),
                product: product.clone(),
            },
            StagedItem::Update {
                line,
                client_ref,
                id,
                category_id,
                name,
                name_en,
                name_es,
                description,
                description_en,
                description_es,
                price_centavos,
                available,
            } => ImportWriteOp::Update {
                line: *line,
                client_ref: client_ref.as_deref(),
                id,
                patch: ProductPatchData {
                    category_id: category_id.as_deref(),
                    name: name.as_deref(),
                    name_en: name_en.as_deref(),
                    name_es: name_es.as_deref(),
                    description: description.as_deref(),
                    description_en: description_en.as_deref(),
                    description_es: description_es.as_deref(),
                    price_centavos: *price_centavos,
                    is_available: *available,
                },
            },
        })
        .collect()
}

fn errors_outcome(ctx: &WriteContext<'_>, errors: &[ImportLineError]) -> IdempotentOutcome {
    let mut extra = Map::new();
    extra.insert(
        "errors".into(),
        serde_json::to_value(errors).unwrap_or(Value::Array(vec![])),
    );
    problem_outcome(
        ctx,
        StatusCode::UNPROCESSABLE_ENTITY,
        "connect.error.import_invalid_items",
        Some(extra),
    )
}
