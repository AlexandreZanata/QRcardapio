//! Tenant-scoped bulk loader for order-level kitchen ticket context (channel, table/tab, order
//! note) and item-level details (localized names, variation, add-ons, halves, and full item note).
//! Reading from the order tables at display time preserves notes longer than 200 characters,
//! supports all three locales, and ensures LGPD customer-note erasure removes notes from KDS
//! immediately without copying them into `kitchen_tickets` or `kitchen_ticket_items`.

use std::collections::{BTreeSet, HashMap};

use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use crate::error::AppResult;
use crate::i18n::Locale;

const CHUNK_SIZE: usize = 400;

#[derive(Debug, Clone, sqlx::FromRow)]
struct RawOrderContextRow {
    order_id: String,
    channel: String,
    table_label: String,
    tab_label: String,
    order_note: String,
}

#[derive(Debug, Clone)]
pub struct KitchenOrderContext {
    pub channel: String,
    pub table_label: String,
    pub tab_label: String,
    pub order_note: String,
}

impl KitchenOrderContext {
    /// Formats table and tab labels cleanly without duplicating a "Mesa" prefix.
    pub fn table_and_tab_label(&self) -> String {
        let table = self.table_label.trim();
        let tab = self.tab_label.trim();
        match (table.is_empty(), tab.is_empty()) {
            (true, true) => String::new(),
            (false, true) => table.to_owned(),
            (true, false) => tab.to_owned(),
            (false, false) => format!("{table} · {tab}"),
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RawItemDetailRow {
    order_item_id: String,
    name: String,
    name_en: String,
    name_es: String,
    variation_name: Option<String>,
    variation_name_en: Option<String>,
    variation_name_es: Option<String>,
    note: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenOrderItemAddon {
    #[sqlx(default)]
    pub order_item_id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub quantity: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenOrderItemHalf {
    pub order_item_id: String,
    pub position: i64,
    pub product_id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
}

#[derive(Debug, Clone)]
pub struct KitchenOrderItemDetail {
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub variation_name: Option<String>,
    pub variation_name_en: Option<String>,
    pub variation_name_es: Option<String>,
    pub note: String,
    pub addons: Vec<KitchenOrderItemAddon>,
    pub halves: Vec<KitchenOrderItemHalf>,
}

#[derive(Debug, Default)]
pub struct KitchenOrderDetails {
    pub orders: HashMap<String, KitchenOrderContext>,
    pub items: HashMap<String, KitchenOrderItemDetail>,
}

/// Picks the localized label with fallback to the canonical Portuguese value.
pub fn pick_locale<'a>(locale: Locale, pt: &'a str, en: &'a str, es: &'a str) -> &'a str {
    match locale {
        Locale::En if !en.trim().is_empty() => en,
        Locale::Es if !es.trim().is_empty() => es,
        _ => pt,
    }
}

/// Picks the localized optional variation name with fallback to the canonical Portuguese value.
pub fn pick_opt_locale(
    locale: Locale,
    pt: Option<&str>,
    en: Option<&str>,
    es: Option<&str>,
) -> Option<String> {
    let base = pt.filter(|s| !s.trim().is_empty())?;
    let picked = pick_locale(locale, base, en.unwrap_or(""), es.unwrap_or(""));
    Some(picked.to_owned())
}

fn dedupe(ids: &[String]) -> Vec<&str> {
    let set: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    set.into_iter().collect()
}

/// Loads order context and item details for a whole board using bounded bulk queries (never
/// N+1). Never selects prices, customer names, phones, emails, or addresses.
pub async fn load_for_board(
    pool: &SqlitePool,
    establishment_id: &str,
    order_ids: &[String],
    order_item_ids: &[String],
) -> AppResult<KitchenOrderDetails> {
    let mut details = KitchenOrderDetails::default();
    let unique_orders = dedupe(order_ids);
    for chunk in unique_orders.chunks(CHUNK_SIZE) {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT o.id AS order_id, o.channel,
                    COALESCE(rt.label, '') AS table_label,
                    COALESCE(tt.label, '') AS tab_label,
                    COALESCE(NULLIF(dm.order_note, ''), NULLIF(tso.note, ''), xo.note, '') AS order_note
             FROM orders o
             LEFT JOIN table_session_orders tso
               ON tso.establishment_id = o.establishment_id AND tso.order_id = o.id
             LEFT JOIN table_sessions ts
               ON ts.establishment_id = tso.establishment_id AND ts.id = tso.session_id
             LEFT JOIN restaurant_tables rt
               ON rt.establishment_id = ts.establishment_id AND rt.id = ts.table_id
             LEFT JOIN table_tabs tt
               ON tt.establishment_id = tso.establishment_id
              AND tt.session_id = tso.session_id
              AND tt.id = tso.tab_id
             LEFT JOIN delivery_order_metadata dm
               ON dm.establishment_id = o.establishment_id AND dm.order_id = o.id
             LEFT JOIN connect_external_orders xo
               ON xo.establishment_id = o.establishment_id AND xo.order_id = o.id
             WHERE o.establishment_id = ",
        );
        qb.push_bind(establishment_id);
        qb.push(" AND o.id IN (");
        let mut sep = qb.separated(", ");
        for id in chunk {
            sep.push_bind(*id);
        }
        sep.push_unseparated(")");
        let rows: Vec<RawOrderContextRow> = qb.build_query_as().fetch_all(pool).await?;
        for row in rows {
            details.orders.insert(
                row.order_id,
                KitchenOrderContext {
                    channel: row.channel,
                    table_label: row.table_label,
                    tab_label: row.tab_label,
                    order_note: row.order_note,
                },
            );
        }
    }

    let unique_items = dedupe(order_item_ids);
    for chunk in unique_items.chunks(CHUNK_SIZE) {
        let mut item_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT oi.id AS order_item_id, oi.name, oi.name_en, oi.name_es,
                    oi.variation_name, oi.variation_name_en, oi.variation_name_es,
                    COALESCE(n.note, '') AS note
             FROM order_items oi
             LEFT JOIN delivery_order_item_notes n
               ON n.establishment_id = oi.establishment_id AND n.order_item_id = oi.id
             WHERE oi.establishment_id = ",
        );
        item_qb.push_bind(establishment_id);
        item_qb.push(" AND oi.id IN (");
        let mut sep = item_qb.separated(", ");
        for id in chunk {
            sep.push_bind(*id);
        }
        sep.push_unseparated(")");
        let rows: Vec<RawItemDetailRow> = item_qb.build_query_as().fetch_all(pool).await?;
        for row in rows {
            details.items.insert(
                row.order_item_id,
                KitchenOrderItemDetail {
                    name: row.name,
                    name_en: row.name_en,
                    name_es: row.name_es,
                    variation_name: row.variation_name,
                    variation_name_en: row.variation_name_en,
                    variation_name_es: row.variation_name_es,
                    note: row.note,
                    addons: Vec::new(),
                    halves: Vec::new(),
                },
            );
        }

        let mut opt_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT order_item_id, name, name_en, name_es, quantity
             FROM order_item_options
             WHERE establishment_id = ",
        );
        opt_qb.push_bind(establishment_id);
        opt_qb.push(" AND order_item_id IN (");
        let mut sep = opt_qb.separated(", ");
        for id in chunk {
            sep.push_bind(*id);
        }
        sep.push_unseparated(
            ") ORDER BY order_item_id ASC, group_name ASC, name ASC, option_id ASC",
        );
        let opt_rows: Vec<KitchenOrderItemAddon> = opt_qb.build_query_as().fetch_all(pool).await?;
        for opt in opt_rows {
            if let Some(detail) = details.items.get_mut(&opt.order_item_id) {
                detail.addons.push(opt);
            }
        }

        let mut half_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT order_item_id, position, product_id, name, name_en, name_es
             FROM order_item_halves
             WHERE establishment_id = ",
        );
        half_qb.push_bind(establishment_id);
        half_qb.push(" AND order_item_id IN (");
        let mut sep = half_qb.separated(", ");
        for id in chunk {
            sep.push_bind(*id);
        }
        sep.push_unseparated(") ORDER BY order_item_id ASC, position ASC");
        let half_rows: Vec<KitchenOrderItemHalf> = half_qb.build_query_as().fetch_all(pool).await?;
        for half in half_rows {
            if let Some(detail) = details.items.get_mut(&half.order_item_id) {
                detail.halves.push(half);
            }
        }
    }

    Ok(details)
}
