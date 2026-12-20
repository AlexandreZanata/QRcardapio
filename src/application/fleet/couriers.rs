//! Courier management, proof settings, and append-only availability transitions.

use chrono::Utc;
use sqlx::SqlitePool;

use crate::domain::fleet::{AvailabilityStatus, ProofMode, VehicleKind, validate_courier};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::fleet_couriers::{self, FleetCourierRow, NewCourier};

pub struct CourierInput<'a> {
    pub establishment_id: &'a str,
    pub email: Option<&'a str>,
    pub display_name: &'a str,
    pub phone: &'a str,
    pub vehicle_kind: &'a str,
    pub fee_per_delivery_centavos: i64,
}

pub async fn get_proof_mode(pool: &SqlitePool, establishment_id: &str) -> AppResult<ProofMode> {
    let raw = fleet_couriers::get_proof_mode(pool, establishment_id).await?;
    Ok(ProofMode::parse(&raw).unwrap_or(ProofMode::None))
}

pub async fn set_proof_mode(
    pool: &SqlitePool,
    establishment_id: &str,
    proof_mode_raw: &str,
) -> AppResult<()> {
    let mode = ProofMode::parse(proof_mode_raw)
        .ok_or(AppError::Validation("fleet.error.invalid_settings"))?;
    fleet_couriers::upsert_proof_mode(
        pool,
        establishment_id,
        mode.as_str(),
        &Utc::now().to_rfc3339(),
    )
    .await
}

pub async fn list_couriers(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<FleetCourierRow>> {
    fleet_couriers::list_couriers(pool, establishment_id).await
}

pub async fn create_courier(pool: &SqlitePool, input: CourierInput<'_>) -> AppResult<String> {
    let (name, phone, fee) = validate_courier(
        input.display_name,
        input.phone,
        input.fee_per_delivery_centavos,
    )
    .map_err(AppError::Validation)?;
    let vehicle = VehicleKind::parse(input.vehicle_kind)
        .ok_or(AppError::Validation("fleet.error.invalid_courier"))?;
    let now_iso = Utc::now().to_rfc3339();
    fleet_couriers::create_courier(
        pool,
        NewCourier {
            establishment_id: input.establishment_id,
            email: input.email,
            display_name: name,
            phone,
            vehicle_kind: vehicle.as_str(),
            fee_per_delivery_centavos: fee,
            now_iso: &now_iso,
        },
    )
    .await
}

pub async fn set_availability(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    status_raw: &str,
    set_by_account_id: Option<&str>,
) -> AppResult<()> {
    let status = AvailabilityStatus::parse(status_raw)
        .ok_or(AppError::Validation("fleet.error.invalid_courier"))?;
    let updated = fleet_couriers::set_availability(
        pool,
        establishment_id,
        courier_id,
        status.as_str(),
        set_by_account_id,
        &Utc::now().to_rfc3339(),
    )
    .await?;
    if !updated {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}
