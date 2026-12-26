//! SQLite queries for kitchen sectors, stations, routing rules, staff assignments, and order reads.

use sqlx::{Row, Sqlite, SqliteExecutor, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::kitchen::RoutingRule;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenSectorRow {
    pub id: String,
    pub name: String,
    pub position: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenStationRow {
    pub id: String,
    pub sector_id: Option<String>,
    pub sector_name: String,
    pub name: String,
    pub is_default: i64,
    pub delay_warn_minutes: i64,
    pub delay_critical_minutes: i64,
    pub is_active: i64,
    pub position: i64,
    pub revision: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenRoutingRuleRow {
    pub id: String,
    pub station_id: String,
    pub station_name: String,
    pub product_id: Option<String>,
    pub product_name: String,
    pub category_id: Option<String>,
    pub category_name: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenStaffRow {
    pub account_id: String,
    pub email: String,
    pub member_role: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AcceptedOrderInfo {
    pub order_number: i64,
    pub promised_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AcceptedOrderItem {
    pub id: String,
    pub product_id: String,
    pub category_id: Option<String>,
    pub name: String,
    pub quantity: i64,
}

pub async fn list_sectors<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<KitchenSectorRow>> {
    Ok(sqlx::query_as(
        "SELECT id, name, position FROM kitchen_sectors
         WHERE establishment_id = ? ORDER BY position ASC, name ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn create_sector(
    pool: &SqlitePool,
    establishment_id: &str,
    name: &str,
    position: i64,
) -> AppResult<String> {
    let id = Uuid::now_v7().to_string();
    let res = sqlx::query(
        "INSERT INTO kitchen_sectors (id, establishment_id, name, position, created_at, updated_at)
         VALUES (?, ?, ?, ?, datetime('now'), datetime('now'))",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(name)
    .bind(position)
    .execute(pool)
    .await;
    match res {
        Ok(_) => Ok(id),
        Err(err) if err.to_string().contains("UNIQUE") => {
            Err(AppError::Conflict("kitchen.error.name_taken"))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn delete_sector(
    pool: &SqlitePool,
    establishment_id: &str,
    sector_id: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    sqlx::query(
        "UPDATE kitchen_stations SET sector_id = NULL, updated_at = datetime('now')
         WHERE establishment_id = ? AND sector_id = ?",
    )
    .bind(establishment_id)
    .bind(sector_id)
    .execute(&mut *tx)
    .await?;
    let done = sqlx::query("DELETE FROM kitchen_sectors WHERE establishment_id = ? AND id = ?")
        .bind(establishment_id)
        .bind(sector_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(done.rows_affected() == 1)
}

pub async fn list_stations<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<KitchenStationRow>> {
    Ok(sqlx::query_as(
        "SELECT s.id, s.sector_id, COALESCE(sec.name, '') AS sector_name, s.name,
                s.is_default, s.delay_warn_minutes, s.delay_critical_minutes,
                s.is_active, s.position, s.revision
         FROM kitchen_stations s
         LEFT JOIN kitchen_sectors sec
           ON sec.id = s.sector_id AND sec.establishment_id = s.establishment_id
         WHERE s.establishment_id = ?
         ORDER BY s.position ASC, s.name ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn has_active_station<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM kitchen_stations WHERE establishment_id = ? AND is_active = 1)",
    )
    .bind(establishment_id)
    .fetch_one(executor)
    .await?)
}

pub async fn get_station<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<Option<KitchenStationRow>> {
    Ok(sqlx::query_as(
        "SELECT s.id, s.sector_id, COALESCE(sec.name, '') AS sector_name, s.name,
                s.is_default, s.delay_warn_minutes, s.delay_critical_minutes,
                s.is_active, s.position, s.revision
         FROM kitchen_stations s
         LEFT JOIN kitchen_sectors sec
           ON sec.id = s.sector_id AND sec.establishment_id = s.establishment_id
         WHERE s.establishment_id = ? AND s.id = ?",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_optional(executor)
    .await?)
}

pub struct NewStation<'a> {
    pub establishment_id: &'a str,
    pub sector_id: Option<&'a str>,
    pub name: &'a str,
    pub is_default: bool,
    pub delay_warn_minutes: i64,
    pub delay_critical_minutes: i64,
    pub position: i64,
}

pub async fn create_station(pool: &SqlitePool, input: NewStation<'_>) -> AppResult<String> {
    let mut tx = begin_immediate(pool).await?;
    if let Some(sector_id) = input.sector_id {
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM kitchen_sectors WHERE establishment_id = ? AND id = ?)",
        )
        .bind(input.establishment_id)
        .bind(sector_id)
        .fetch_one(&mut *tx)
        .await?;
        if !valid {
            return Err(AppError::NotFound("error.not_found"));
        }
    }
    let has_default: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM kitchen_stations WHERE establishment_id = ? AND is_default = 1)",
    )
    .bind(input.establishment_id)
    .fetch_one(&mut *tx)
    .await?;
    let is_default = input.is_default || !has_default;
    if is_default {
        sqlx::query(
            "UPDATE kitchen_stations SET is_default = 0, updated_at = datetime('now')
             WHERE establishment_id = ? AND is_default = 1",
        )
        .bind(input.establishment_id)
        .execute(&mut *tx)
        .await?;
    }
    let id = Uuid::now_v7().to_string();
    let res = sqlx::query(
        "INSERT INTO kitchen_stations (
            id, establishment_id, sector_id, name, is_default,
            delay_warn_minutes, delay_critical_minutes, is_active, position, revision,
            created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, 1, datetime('now'), datetime('now'))",
    )
    .bind(&id)
    .bind(input.establishment_id)
    .bind(input.sector_id)
    .bind(input.name)
    .bind(i64::from(is_default))
    .bind(input.delay_warn_minutes)
    .bind(input.delay_critical_minutes)
    .bind(input.position)
    .execute(&mut *tx)
    .await;
    match res {
        Ok(_) => {
            tx.commit().await?;
            Ok(id)
        }
        Err(err) if err.to_string().contains("UNIQUE") => {
            Err(AppError::Conflict("kitchen.error.name_taken"))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn set_default_station(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let is_active: Option<i64> = sqlx::query_scalar(
        "SELECT is_active FROM kitchen_stations WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(is_active) = is_active else {
        return Ok(false);
    };
    if is_active == 0 {
        return Err(AppError::Conflict("kitchen.error.station_inactive"));
    }
    sqlx::query(
        "UPDATE kitchen_stations SET is_default = 0, updated_at = datetime('now')
         WHERE establishment_id = ? AND is_default = 1",
    )
    .bind(establishment_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE kitchen_stations SET is_default = 1, updated_at = datetime('now')
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(station_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn bump_station_revision_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<i64> {
    let row = sqlx::query(
        "UPDATE kitchen_stations SET revision = revision + 1, updated_at = datetime('now')
         WHERE establishment_id = ? AND id = ?
         RETURNING revision",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(row.get("revision"))
}

pub async fn list_routing_rules(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<KitchenRoutingRuleRow>> {
    Ok(sqlx::query_as(
        "SELECT r.id, r.station_id, s.name AS station_name,
                r.product_id, COALESCE(p.name, '') AS product_name,
                r.category_id, COALESCE(c.name, '') AS category_name
         FROM kitchen_routing_rules r
         JOIN kitchen_stations s
           ON s.id = r.station_id AND s.establishment_id = r.establishment_id
         LEFT JOIN products p
           ON p.id = r.product_id AND p.establishment_id = r.establishment_id
         LEFT JOIN categories c
           ON c.id = r.category_id AND c.establishment_id = r.establishment_id
         WHERE r.establishment_id = ?
         ORDER BY r.product_id IS NULL ASC, s.name ASC, r.created_at ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn load_domain_routing_rules_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
) -> AppResult<(Vec<RoutingRule>, Option<String>)> {
    let rows = sqlx::query(
        "SELECT r.id, r.station_id, r.product_id, r.category_id
         FROM kitchen_routing_rules r
         JOIN kitchen_stations s
           ON s.id = r.station_id AND s.establishment_id = r.establishment_id
         WHERE r.establishment_id = ? AND s.is_active = 1",
    )
    .bind(establishment_id)
    .fetch_all(&mut **tx)
    .await?;
    let rules = rows
        .into_iter()
        .map(|r| RoutingRule {
            id: r.get("id"),
            station_id: r.get("station_id"),
            product_id: r.get("product_id"),
            category_id: r.get("category_id"),
        })
        .collect();
    let default_station: Option<String> = sqlx::query_scalar(
        "SELECT id FROM kitchen_stations
         WHERE establishment_id = ? AND is_active = 1
         ORDER BY is_default DESC, position ASC, created_at ASC LIMIT 1",
    )
    .bind(establishment_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok((rules, default_station))
}

pub async fn upsert_routing_rule(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
    product_id: Option<&str>,
    category_id: Option<&str>,
) -> AppResult<String> {
    if product_id.is_some() == category_id.is_some() {
        return Err(AppError::Validation("kitchen.error.invalid_rule"));
    }
    let mut tx = begin_immediate(pool).await?;
    let is_active: Option<i64> = sqlx::query_scalar(
        "SELECT is_active FROM kitchen_stations WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(is_active) = is_active else {
        return Err(AppError::NotFound("error.not_found"));
    };
    if is_active == 0 {
        return Err(AppError::Conflict("kitchen.error.station_inactive"));
    }
    let id = Uuid::now_v7().to_string();
    if let Some(pid) = product_id {
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM products WHERE establishment_id = ? AND id = ?)",
        )
        .bind(establishment_id)
        .bind(pid)
        .fetch_one(&mut *tx)
        .await?;
        if !valid {
            return Err(AppError::NotFound("error.not_found"));
        }
        sqlx::query(
            "DELETE FROM kitchen_routing_rules WHERE establishment_id = ? AND product_id = ?",
        )
        .bind(establishment_id)
        .bind(pid)
        .execute(&mut *tx)
        .await?;
    } else if let Some(cid) = category_id {
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM categories WHERE establishment_id = ? AND id = ?)",
        )
        .bind(establishment_id)
        .bind(cid)
        .fetch_one(&mut *tx)
        .await?;
        if !valid {
            return Err(AppError::NotFound("error.not_found"));
        }
        sqlx::query(
            "DELETE FROM kitchen_routing_rules WHERE establishment_id = ? AND category_id = ?",
        )
        .bind(establishment_id)
        .bind(cid)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO kitchen_routing_rules (id, establishment_id, station_id, product_id, category_id, created_at)
         VALUES (?, ?, ?, ?, ?, datetime('now'))",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(station_id)
    .bind(product_id)
    .bind(category_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn delete_routing_rule(
    pool: &SqlitePool,
    establishment_id: &str,
    rule_id: &str,
) -> AppResult<bool> {
    let done =
        sqlx::query("DELETE FROM kitchen_routing_rules WHERE establishment_id = ? AND id = ?")
            .bind(establishment_id)
            .bind(rule_id)
            .execute(pool)
            .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn list_staff(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<KitchenStaffRow>> {
    Ok(sqlx::query_as(
        "SELECT r.account_id, a.email, r.member_role
         FROM establishment_member_roles r
         JOIN accounts a ON a.id = r.account_id
         WHERE r.establishment_id = ? AND r.member_role = 'kitchen_operator'
         ORDER BY a.email",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn assign_kitchen_operator(
    pool: &SqlitePool,
    establishment_id: &str,
    email: &str,
) -> AppResult<()> {
    let account_id: Option<String> = sqlx::query_scalar("SELECT id FROM accounts WHERE email = ?")
        .bind(email.trim().to_ascii_lowercase())
        .fetch_optional(pool)
        .await?;
    let account_id = account_id.ok_or(AppError::NotFound("kitchen.error.staff_not_found"))?;
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'kitchen_operator', datetime('now'))
         ON CONFLICT(establishment_id, account_id) DO UPDATE SET member_role = excluded.member_role",
    )
    .bind(establishment_id)
    .bind(&account_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn remove_kitchen_operator(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<bool> {
    let done = sqlx::query(
        "DELETE FROM establishment_member_roles
         WHERE establishment_id = ? AND account_id = ? AND member_role = 'kitchen_operator'",
    )
    .bind(establishment_id)
    .bind(account_id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Commerce Core read port: accepted order metadata + items with product category ids for routing.
pub async fn accepted_order_items_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<(AcceptedOrderInfo, Vec<AcceptedOrderItem>)>> {
    let info: Option<AcceptedOrderInfo> = sqlx::query_as(
        "SELECT order_number, promised_at FROM orders WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(info) = info else {
        return Ok(None);
    };
    let items: Vec<AcceptedOrderItem> = sqlx::query_as(
        "SELECT oi.id, oi.product_id, p.category_id, oi.name, oi.quantity
         FROM order_items oi
         LEFT JOIN products p ON p.id = oi.product_id AND p.establishment_id = oi.establishment_id
         WHERE oi.establishment_id = ? AND oi.order_id = ?
         ORDER BY oi.position ASC",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(Some((info, items)))
}
