use std::collections::HashMap;

use sqlx::{QueryBuilder, Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::commerce::order::{Order, OrderItemSnapshot};
use crate::error::{AppError, AppResult};

pub(crate) async fn insert(
    tx: &mut Transaction<'_, Sqlite>,
    order: &Order,
    items: &[OrderItemSnapshot<'_>],
) -> AppResult<()> {
    for (position, item) in items.iter().enumerate() {
        let position =
            i64::try_from(position).map_err(|_| AppError::Validation("commerce.invalid_order"))?;
        let item_id = Uuid::now_v7().to_string();
        let (name, name_en, name_es) = match &item.half {
            Some(half) => (
                half.names.0.as_str(),
                half.names.1.as_str(),
                half.names.2.as_str(),
            ),
            None => (
                item.product.name.as_str(),
                item.product.name_en.as_str(),
                item.product.name_es.as_str(),
            ),
        };
        sqlx::query(
            "INSERT INTO order_items (
                id, establishment_id, order_id, position, product_id, name, name_en, name_es,
                variation_id, variation_name, variation_name_en, variation_name_es,
                base_price_centavos, unit_price_centavos, quantity, line_total_centavos
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&item_id)
        .bind(&order.establishment_id)
        .bind(&order.id)
        .bind(position)
        .bind(&item.product.id)
        .bind(name)
        .bind(name_en)
        .bind(name_es)
        .bind(item.variation.map(|variation| &variation.id))
        .bind(item.variation.map(|variation| &variation.name))
        .bind(item.variation.map(|variation| &variation.name_en))
        .bind(item.variation.map(|variation| &variation.name_es))
        .bind(item.base_price_centavos)
        .bind(item.price.unit_price_centavos)
        .bind(item.quantity)
        .bind(item.price.line_total_centavos)
        .execute(&mut **tx)
        .await?;

        if let Some(half) = &item.half {
            for (pos, prod, whole_price) in [
                (1_i64, item.product, half.first_whole_price_centavos),
                (2_i64, half.second_product, half.second_whole_price_centavos),
            ] {
                sqlx::query(
                    "INSERT INTO order_item_halves (
                        establishment_id, order_item_id, position, product_id,
                        name, name_en, name_es, whole_price_centavos
                     ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&order.establishment_id)
                .bind(&item_id)
                .bind(pos)
                .bind(&prod.id)
                .bind(&prod.name)
                .bind(&prod.name_en)
                .bind(&prod.name_es)
                .bind(whole_price)
                .execute(&mut **tx)
                .await?;
            }
        }

        for addon in &item.addons {
            sqlx::query(
                "INSERT INTO order_item_options (
                    establishment_id, order_item_id, option_id, group_id,
                    group_name, group_name_en, group_name_es,
                    name, name_en, name_es, unit_price_centavos, quantity
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&order.establishment_id)
            .bind(&item_id)
            .bind(&addon.option.id)
            .bind(&addon.group.id)
            .bind(&addon.group.name)
            .bind(&addon.group.name_en)
            .bind(&addon.group.name_es)
            .bind(&addon.option.name)
            .bind(&addon.option.name_en)
            .bind(&addon.option.name_es)
            .bind(addon.option.price_centavos)
            .bind(addon.quantity)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct OrderItemHalfRow {
    pub order_item_id: String,
    pub position: i64,
    pub product_id: String,
    pub name: String,
}

/// Loads both halves for any half-and-half order items in one tenant-scoped query.
pub async fn list_halves_for_order_items(
    pool: &SqlitePool,
    establishment_id: &str,
    order_item_ids: &[String],
) -> AppResult<HashMap<String, Vec<OrderItemHalfRow>>> {
    if order_item_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT order_item_id, position, product_id, name
         FROM order_item_halves
         WHERE establishment_id = ",
    );
    qb.push_bind(establishment_id);
    qb.push(" AND order_item_id IN (");
    let mut sep = qb.separated(", ");
    for id in order_item_ids {
        sep.push_bind(id);
    }
    sep.push_unseparated(") ORDER BY order_item_id ASC, position ASC");
    let rows: Vec<OrderItemHalfRow> = qb.build_query_as().fetch_all(pool).await?;
    let mut map: HashMap<String, Vec<OrderItemHalfRow>> = HashMap::new();
    for row in rows {
        map.entry(row.order_item_id.clone()).or_default().push(row);
    }
    Ok(map)
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SoldProduct {
    pub product_id: String,
    pub name: String,
    pub quantity: i64,
    pub gross_centavos: i64,
}

pub(crate) async fn sold_products_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<SoldProduct>> {
    Ok(sqlx::query_as(
        "SELECT i.product_id,
                MIN(COALESCE(h.name, i.name)) AS name,
                SUM(i.quantity) AS quantity,
                SUM(i.line_total_centavos) AS gross_centavos
         FROM order_items i
         LEFT JOIN order_item_halves h
           ON h.establishment_id = i.establishment_id
          AND h.order_item_id = i.id
          AND h.position = 1
         WHERE i.establishment_id = ? AND i.order_id = ?
         GROUP BY i.product_id",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?)
}
