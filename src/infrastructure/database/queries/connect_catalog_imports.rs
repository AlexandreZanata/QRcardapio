//! Tenant-scoped SQL helpers for atomic QR Connect batch catalog imports.

use std::collections::HashSet;

use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use super::audit;
use super::connect_catalog_writes::{ProductPatchData, update_product_fields_in};
use super::establishments::mark_menu_draft_changed;
use super::products::insert_product_in;
pub use super::units_copy_guard::MAX_MENU_ROWS_AFTER_COPY;
use super::units_copy_guard::count_menu_rows;
use crate::domain::audit::{Actor, AuditAction, AuditScope, NewAuditEntry};
use crate::domain::product::Product;
use crate::error::{AppError, AppResult};

const ID_CHUNK_SIZE: usize = 100;

pub struct ExistingMenuIds {
    pub categories: HashSet<String>,
    pub products: HashSet<String>,
}

pub enum ImportWriteOp<'a> {
    Create {
        line: usize,
        client_ref: Option<&'a str>,
        product: Product,
    },
    Update {
        line: usize,
        client_ref: Option<&'a str>,
        id: &'a str,
        patch: ProductPatchData<'a>,
    },
}

pub struct AppliedImportItem {
    pub line: usize,
    pub client_ref: Option<String>,
    pub id: String,
    pub action: &'static str,
}

pub async fn count_menu_rows_in(conn: &mut SqliteConnection, est_id: &str) -> AppResult<i64> {
    count_menu_rows(conn, est_id).await
}

pub async fn load_existing_ids_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    category_ids: &[String],
    product_ids: &[String],
) -> AppResult<ExistingMenuIds> {
    let categories = fetch_existing_in(conn, "categories", est_id, category_ids).await?;
    let products = fetch_existing_in(conn, "products", est_id, product_ids).await?;
    Ok(ExistingMenuIds {
        categories,
        products,
    })
}

async fn fetch_existing_in(
    conn: &mut SqliteConnection,
    table: &'static str,
    est_id: &str,
    ids: &[String],
) -> AppResult<HashSet<String>> {
    let mut found = HashSet::new();
    for chunk in ids.chunks(ID_CHUNK_SIZE) {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT id FROM ");
        qb.push(table)
            .push(" WHERE establishment_id = ")
            .push_bind(est_id)
            .push(" AND id IN (");
        let mut separated = qb.separated(", ");
        for id in chunk {
            separated.push_bind(id);
        }
        separated.push_unseparated(")");
        let rows: Vec<String> = qb.build_query_scalar().fetch_all(&mut *conn).await?;
        found.extend(rows);
    }
    Ok(found)
}

/// Applies all validated creates and updates inside the caller's savepoint, marking
/// the draft changed exactly once at the end. The history gets one row for everything that was
/// created and one row per price or availability that changed.
pub async fn apply_import_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    ops: &[ImportWriteOp<'_>],
    now: &str,
) -> AppResult<(usize, usize, Vec<AppliedImportItem>)> {
    let scope = AuditScope::with_actor(est_id, Actor::integration());
    let mut created = 0usize;
    let mut first_created = None;
    let mut updated = 0usize;
    let mut items = Vec::with_capacity(ops.len());
    for op in ops {
        match op {
            ImportWriteOp::Create {
                line,
                client_ref,
                product,
            } => {
                insert_product_in(&mut *conn, product).await?;
                created += 1;
                first_created.get_or_insert(product.id.as_str());
                items.push(AppliedImportItem {
                    line: *line,
                    client_ref: client_ref.map(ToOwned::to_owned),
                    id: product.id.clone(),
                    action: "created",
                });
            }
            ImportWriteOp::Update {
                line,
                client_ref,
                id,
                patch,
            } => {
                let diff = update_product_fields_in(
                    &mut *conn,
                    est_id,
                    id,
                    ProductPatchData {
                        category_id: patch.category_id,
                        name: patch.name,
                        name_en: patch.name_en,
                        name_es: patch.name_es,
                        description: patch.description,
                        description_en: patch.description_en,
                        description_es: patch.description_es,
                        price_centavos: patch.price_centavos,
                        is_available: patch.is_available,
                    },
                    now,
                )
                .await?;
                let Some(diff) = diff else {
                    return Err(AppError::NotFound("error.not_found"));
                };
                audit::append_product_diff_in(&mut *conn, scope, diff).await?;
                updated += 1;
                items.push(AppliedImportItem {
                    line: *line,
                    client_ref: client_ref.map(ToOwned::to_owned),
                    id: (*id).to_owned(),
                    action: "updated",
                });
            }
        }
    }
    if let Some(id) = first_created {
        let entry = NewAuditEntry::new(AuditAction::ProductCreated);
        let entry = match created {
            1 => entry.subject("product", id),
            _ => entry.quantity(created as i64),
        };
        audit::append_in(&mut *conn, scope, entry).await?;
    }
    mark_menu_draft_changed(&mut *conn, est_id, now).await?;
    Ok((created, updated, items))
}
