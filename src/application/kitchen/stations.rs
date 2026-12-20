//! Kitchen sectors, stations, routing rules, and operator staff management.

use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::kitchen_stations::{
    self, KitchenRoutingRuleRow, KitchenSectorRow, KitchenStaffRow, KitchenStationRow, NewStation,
};

pub struct StationInput<'a> {
    pub establishment_id: &'a str,
    pub sector_id: Option<&'a str>,
    pub name: &'a str,
    pub is_default: bool,
    pub delay_warn_minutes: i64,
    pub delay_critical_minutes: i64,
    pub position: i64,
}

pub async fn list_sectors(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<KitchenSectorRow>> {
    kitchen_stations::list_sectors(pool, establishment_id).await
}

pub async fn create_sector(
    pool: &SqlitePool,
    establishment_id: &str,
    name: &str,
    position: i64,
) -> AppResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 || position < 0 {
        return Err(AppError::Validation("kitchen.error.invalid_station"));
    }
    kitchen_stations::create_sector(pool, establishment_id, name, position).await
}

pub async fn delete_sector(
    pool: &SqlitePool,
    establishment_id: &str,
    sector_id: &str,
) -> AppResult<()> {
    if !kitchen_stations::delete_sector(pool, establishment_id, sector_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

pub async fn list_stations(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<KitchenStationRow>> {
    kitchen_stations::list_stations(pool, establishment_id).await
}

pub async fn get_station(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<KitchenStationRow> {
    kitchen_stations::get_station(pool, establishment_id, station_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))
}

pub async fn create_station(pool: &SqlitePool, input: StationInput<'_>) -> AppResult<String> {
    let name = input.name.trim();
    if name.is_empty()
        || name.chars().count() > 60
        || !(1..=240).contains(&input.delay_warn_minutes)
        || input.delay_critical_minutes <= input.delay_warn_minutes
        || input.delay_critical_minutes > 360
        || input.position < 0
    {
        return Err(AppError::Validation("kitchen.error.invalid_station"));
    }
    let sector_id = input.sector_id.map(str::trim).filter(|s| !s.is_empty());
    kitchen_stations::create_station(
        pool,
        NewStation {
            establishment_id: input.establishment_id,
            sector_id,
            name,
            is_default: input.is_default,
            delay_warn_minutes: input.delay_warn_minutes,
            delay_critical_minutes: input.delay_critical_minutes,
            position: input.position,
        },
    )
    .await
}

pub async fn set_default_station(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<()> {
    if !kitchen_stations::set_default_station(pool, establishment_id, station_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

pub async fn list_routing_rules(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<KitchenRoutingRuleRow>> {
    kitchen_stations::list_routing_rules(pool, establishment_id).await
}

pub async fn upsert_routing_rule(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
    product_id: Option<&str>,
    category_id: Option<&str>,
) -> AppResult<String> {
    let product_id = product_id.map(str::trim).filter(|s| !s.is_empty());
    let category_id = category_id.map(str::trim).filter(|s| !s.is_empty());
    kitchen_stations::upsert_routing_rule(
        pool,
        establishment_id,
        station_id,
        product_id,
        category_id,
    )
    .await
}

pub async fn delete_routing_rule(
    pool: &SqlitePool,
    establishment_id: &str,
    rule_id: &str,
) -> AppResult<()> {
    if !kitchen_stations::delete_routing_rule(pool, establishment_id, rule_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

pub async fn list_staff(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<KitchenStaffRow>> {
    kitchen_stations::list_staff(pool, establishment_id).await
}

pub async fn assign_kitchen_operator(
    pool: &SqlitePool,
    establishment_id: &str,
    email: &str,
) -> AppResult<()> {
    let email = email.trim();
    if email.is_empty() || !email.contains('@') {
        return Err(AppError::Validation("kitchen.error.staff_not_found"));
    }
    kitchen_stations::assign_kitchen_operator(pool, establishment_id, email).await
}

pub async fn remove_kitchen_operator(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<()> {
    if !kitchen_stations::remove_kitchen_operator(pool, establishment_id, account_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}
