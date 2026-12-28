//! Read-only JOINed views for the QR Fleet dispatch board and courier PWA.
//! Order number, address details, complement, reference, and scheduled slot are read by JOIN,
//! never copied onto `fleet_deliveries`. Proof codes are queried ONLY for the staff board,
//! never for courier queries.

use sqlx::SqlitePool;

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FleetBoardDeliveryRow {
    pub id: String,
    pub source: String,
    pub order_id: Option<String>,
    pub order_number: Option<i64>,
    pub order_state: Option<String>,
    pub external_reference: String,
    pub recipient_label: String,
    pub dropoff_address: String,
    pub odd_street: Option<String>,
    pub odd_street_number: Option<String>,
    pub odd_complement: Option<String>,
    pub odd_reference: Option<String>,
    pub odd_neighborhood: Option<String>,
    pub odd_city: Option<String>,
    pub odd_uf: Option<String>,
    pub scheduled_for: Option<String>,
    pub time_zone: Option<String>,
    pub notes: String,
    pub collect_centavos: i64,
    pub courier_id: Option<String>,
    pub courier_name: String,
    pub courier_fee_centavos: i64,
    pub state: String,
    pub proof_required: i64,
    pub proof_code: Option<String>,
    pub assignment_no: i64,
    pub version: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CourierDeliveryRow {
    pub id: String,
    pub source: String,
    pub order_id: Option<String>,
    pub order_number: Option<i64>,
    pub external_reference: String,
    pub recipient_label: String,
    pub dropoff_address: String,
    pub odd_street: Option<String>,
    pub odd_street_number: Option<String>,
    pub odd_complement: Option<String>,
    pub odd_reference: Option<String>,
    pub odd_neighborhood: Option<String>,
    pub odd_city: Option<String>,
    pub odd_uf: Option<String>,
    pub scheduled_for: Option<String>,
    pub time_zone: Option<String>,
    pub notes: String,
    pub collect_centavos: i64,
    pub courier_name: String,
    pub courier_fee_centavos: i64,
    pub state: String,
    pub proof_required: i64,
    /// Whether the customer holds a confirmation code for this delivery.
    pub has_proof_code: i64,
    pub version: i64,
    pub created_at: String,
}

pub async fn list_board_active_deliveries(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<FleetBoardDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.source, d.order_id, o.order_number, o.state AS order_state,
                d.external_reference, d.recipient_label, d.dropoff_address,
                odd.street AS odd_street, odd.street_number AS odd_street_number,
                odd.complement AS odd_complement, odd.reference AS odd_reference,
                odd.neighborhood_label AS odd_neighborhood, odd.city AS odd_city, odd.uf AS odd_uf,
                so.scheduled_for, cs.time_zone,
                d.notes, d.collect_centavos, d.courier_id,
                COALESCE(c.display_name, '') AS courier_name,
                d.courier_fee_centavos, d.state, d.proof_required,
                pc.proof_code,
                d.assignment_no, d.version, d.created_at
         FROM fleet_deliveries d
         LEFT JOIN fleet_couriers c
           ON c.id = d.courier_id AND c.establishment_id = d.establishment_id
         LEFT JOIN orders o
           ON o.establishment_id = d.establishment_id AND o.id = d.order_id
         LEFT JOIN order_delivery_details odd
           ON odd.establishment_id = d.establishment_id AND odd.order_id = d.order_id
         LEFT JOIN scheduled_orders so
           ON so.establishment_id = d.establishment_id AND so.order_id = d.order_id
         LEFT JOIN commercial_settings cs
           ON cs.establishment_id = d.establishment_id
         LEFT JOIN fleet_delivery_proof_codes pc
           ON pc.establishment_id = d.establishment_id AND pc.delivery_id = d.id
         WHERE d.establishment_id = ?
           AND d.state IN ('pending', 'assigned', 'picked_up', 'failed')
         ORDER BY CASE d.state WHEN 'failed' THEN 0 WHEN 'pending' THEN 1 WHEN 'assigned' THEN 2 ELSE 3 END ASC,
                  d.created_at ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

/// Lists active deliveries assigned to one courier. Intentionally never selects `proof_code`.
pub async fn list_courier_deliveries(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<Vec<CourierDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.source, d.order_id, o.order_number,
                d.external_reference, d.recipient_label, d.dropoff_address,
                odd.street AS odd_street, odd.street_number AS odd_street_number,
                odd.complement AS odd_complement, odd.reference AS odd_reference,
                odd.neighborhood_label AS odd_neighborhood, odd.city AS odd_city, odd.uf AS odd_uf,
                so.scheduled_for, cs.time_zone,
                d.notes, d.collect_centavos,
                COALESCE(c.display_name, '') AS courier_name,
                d.courier_fee_centavos, d.state, d.proof_required, d.proof_code_hash IS NOT NULL AS has_proof_code,
                d.version, d.created_at
         FROM fleet_deliveries d
         LEFT JOIN fleet_couriers c
           ON c.id = d.courier_id AND c.establishment_id = d.establishment_id
         LEFT JOIN orders o
           ON o.establishment_id = d.establishment_id AND o.id = d.order_id
         LEFT JOIN order_delivery_details odd
           ON odd.establishment_id = d.establishment_id AND odd.order_id = d.order_id
         LEFT JOIN scheduled_orders so
           ON so.establishment_id = d.establishment_id AND so.order_id = d.order_id
         LEFT JOIN commercial_settings cs
           ON cs.establishment_id = d.establishment_id
         WHERE d.establishment_id = ? AND d.courier_id = ?
           AND d.state IN ('assigned', 'picked_up', 'failed')
         ORDER BY CASE d.state WHEN 'picked_up' THEN 0 WHEN 'assigned' THEN 1 ELSE 2 END ASC,
                  d.created_at ASC",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_all(pool)
    .await?)
}
