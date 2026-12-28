//! Tenant-scoped comparison between a stored table order and a repeated idempotency request.

use std::collections::HashMap;

use sqlx::{QueryBuilder, Sqlite, Transaction};

use crate::domain::commerce::catalog_snapshot::CatalogContent;
use crate::domain::commerce::half_and_half::normalize_size_name;
use crate::domain::commerce::order::OrderItemSelection;
use crate::error::AppResult;

#[derive(sqlx::FromRow)]
struct StoredItemRow {
    id: String,
    product_id: String,
    variation_id: Option<String>,
    variation_name: Option<String>,
    quantity: i64,
    note: String,
    half_product_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct StoredAddonRow {
    order_item_id: String,
    option_id: String,
    quantity: i64,
}

pub struct OrderReplayCandidate<'a> {
    pub establishment_id: &'a str,
    pub session_id: &'a str,
    pub order_id: &'a str,
    pub catalog_channel: &'a str,
    pub catalog_version: i64,
    pub tab_id: &'a str,
    pub order_note: &'a str,
    pub items: &'a [OrderItemSelection],
    pub item_notes: &'a [String],
}

/// Returns `true` only when the stored order matches the incoming request's tab, order note,
/// lines (product, variation, quantity, sorted add-ons, second half, and line note).
pub async fn matches_existing_order(
    tx: &mut Transaction<'_, Sqlite>,
    candidate: OrderReplayCandidate<'_>,
) -> AppResult<bool> {
    let link: Option<(String, String)> = sqlx::query_as(
        "SELECT tab_id, note FROM table_session_orders
         WHERE establishment_id = ? AND session_id = ? AND order_id = ?",
    )
    .bind(candidate.establishment_id)
    .bind(candidate.session_id)
    .bind(candidate.order_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((stored_tab, stored_note)) = link else {
        return Ok(false);
    };
    let clean_order_note: String = candidate.order_note.trim().chars().take(240).collect();
    if stored_tab != candidate.tab_id || stored_note != clean_order_note {
        return Ok(false);
    }

    let items: Vec<StoredItemRow> = sqlx::query_as(
        "SELECT oi.id, oi.product_id, oi.variation_id, oi.variation_name, oi.quantity,
                COALESCE(n.note, '') AS note,
                h.product_id AS half_product_id
         FROM order_items oi
         LEFT JOIN delivery_order_item_notes n
           ON n.establishment_id = oi.establishment_id AND n.order_item_id = oi.id
         LEFT JOIN order_item_halves h
           ON h.establishment_id = oi.establishment_id
          AND h.order_item_id = oi.id
          AND h.position = 2
         WHERE oi.establishment_id = ? AND oi.order_id = ?
         ORDER BY oi.position ASC, oi.id ASC",
    )
    .bind(candidate.establishment_id)
    .bind(candidate.order_id)
    .fetch_all(&mut **tx)
    .await?;
    if items.len() != candidate.items.len() {
        return Ok(false);
    }

    let mut addons_by_item: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    if !items.is_empty() {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT order_item_id, option_id, quantity FROM order_item_options
             WHERE establishment_id = ",
        );
        qb.push_bind(candidate.establishment_id);
        qb.push(" AND order_item_id IN (");
        let mut sep = qb.separated(", ");
        for item in &items {
            sep.push_bind(&item.id);
        }
        sep.push_unseparated(")");
        let rows: Vec<StoredAddonRow> = qb.build_query_as().fetch_all(&mut **tx).await?;
        for row in rows {
            addons_by_item
                .entry(row.order_item_id)
                .or_default()
                .push((row.option_id, row.quantity));
        }
    }

    let needs_snapshot = items.iter().any(|it| it.half_product_id.is_some());
    let snapshot_content: Option<CatalogContent> = if needs_snapshot {
        let raw: Option<String> = sqlx::query_scalar(
            "SELECT snapshot_json FROM catalog_snapshots
             WHERE establishment_id = ? AND channel = ? AND version = ?",
        )
        .bind(candidate.establishment_id)
        .bind(candidate.catalog_channel)
        .bind(candidate.catalog_version)
        .fetch_optional(&mut **tx)
        .await?;
        raw.and_then(|json| serde_json::from_str(&json).ok())
    } else {
        None
    };

    for (idx, (stored, req)) in items.iter().zip(candidate.items.iter()).enumerate() {
        let req_note = candidate.item_notes.get(idx).map_or("", String::as_str);
        if stored.product_id != req.product_id
            || stored.variation_id != req.variation_id
            || stored.quantity != req.quantity
            || stored.note != req_note
        {
            return Ok(false);
        }
        let mut stored_addons = addons_by_item.remove(&stored.id).unwrap_or_default();
        let mut req_addons: Vec<(String, i64)> = req
            .addons
            .iter()
            .map(|a| (a.option_id.clone(), a.quantity))
            .collect();
        stored_addons.sort();
        req_addons.sort();
        if stored_addons != req_addons {
            return Ok(false);
        }
        match (&stored.half_product_id, &req.half) {
            (None, None) => {}
            (Some(stored_pid), Some(req_half)) if stored_pid == &req_half.product_id => {
                if let Some(content) = &snapshot_content {
                    let expected_var_id = expected_half_variation_id(
                        content,
                        stored_pid,
                        stored.variation_name.as_deref(),
                    );
                    if req_half.variation_id.as_deref() != expected_var_id {
                        return Ok(false);
                    }
                }
            }
            _ => return Ok(false),
        }
    }

    Ok(true)
}

fn expected_half_variation_id<'a>(
    content: &'a CatalogContent,
    product_id: &str,
    variation_name: Option<&str>,
) -> Option<&'a str> {
    let target = variation_name.map(normalize_size_name)?;
    let product = content.product(product_id)?;
    product
        .variations
        .iter()
        .find(|v| v.is_available && normalize_size_name(&v.name) == target)
        .map(|v| v.id.as_str())
}
