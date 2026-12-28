//! Delivery lifecycle (`delivery` state machine), proof verification, incidents,
//! append-only payout ledger entries, and transactional outbox consumers.

use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::commerce::order::{OrderAction, TransitionOrder};
use crate::domain::commerce::state_machine::{
    Actor, DeliveryState, Machine, OrderState, can_transition,
};
use crate::domain::commercial::{GrantPolicy, catalog};
use crate::domain::entitlements::{Capability, GrantKind, OperationalStatus};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::fleet::{
    DeliverySource, IncidentReason, MAX_PROOF_CODE_ATTEMPTS, PayoutKind, ProofMode,
    generate_proof_code, hash_proof_code, validate_delivery, verify_proof_code,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::domain_events::StoredEvent;
use crate::infrastructure::database::queries::{
    domain_events, entitlements as entitlement_queries, fleet_couriers, fleet_deliveries,
    fleet_dispatch, fleet_offers, orders,
};
use crate::infrastructure::events::dispatcher::notify_committed;

pub struct RegisterDeliveryInput<'a> {
    pub establishment_id: &'a str,
    pub source: DeliverySource,
    pub external_reference: &'a str,
    pub recipient_label: &'a str,
    pub dropoff_address: &'a str,
    pub notes: &'a str,
    pub collect_centavos: i64,
}

/// Registers a manual or external delivery (works standalone with QR Core only).
/// Returns `(delivery_id, optional_plaintext_proof_code)` so staff can hand the 4-digit code to the recipient.
pub async fn register_delivery(
    pool: &SqlitePool,
    input: RegisterDeliveryInput<'_>,
) -> AppResult<(String, Option<String>)> {
    if input.source == DeliverySource::Order {
        return Err(AppError::Validation("fleet.error.invalid_delivery"));
    }
    let (ext, rec, addr, notes, collect) = validate_delivery(
        input.external_reference,
        input.recipient_label,
        input.dropoff_address,
        input.notes,
        input.collect_centavos,
    )
    .map_err(AppError::Validation)?;
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let proof_mode =
        ProofMode::parse(&fleet_couriers::get_proof_mode(&mut *tx, input.establishment_id).await?)
            .unwrap_or(ProofMode::None);
    let delivery_id = Uuid::now_v7().to_string();
    let (proof_code, proof_hash) = if matches!(proof_mode, ProofMode::Code | ProofMode::Any) {
        let code = generate_proof_code().map_err(|k| AppError::Internal(k.to_owned()))?;
        let hash = hash_proof_code(&delivery_id, &code);
        (Some(code), Some(hash))
    } else {
        (None, None)
    };
    let inserted = fleet_deliveries::insert_delivery_in(
        &mut tx,
        fleet_deliveries::NewDelivery {
            id: &delivery_id,
            establishment_id: input.establishment_id,
            source: input.source.as_str(),
            order_id: None,
            external_reference: ext,
            recipient_label: rec,
            dropoff_address: addr,
            notes,
            collect_centavos: collect,
            proof_required: proof_mode.requires_proof(),
            proof_code_hash: proof_hash.as_deref(),
            now_iso: &now_iso,
        },
    )
    .await?;
    if inserted && let Some(code) = proof_code.as_deref() {
        fleet_dispatch::insert_proof_code_in(
            &mut tx,
            input.establishment_id,
            &delivery_id,
            code,
            &now_iso,
        )
        .await?;
    }
    domain_events::append(
        &mut tx,
        &NewEvent {
            event_type: EventType::DeliveryCreated,
            establishment_id: input.establishment_id.to_owned(),
            aggregate_id: delivery_id.clone(),
            correlation_id: Some(delivery_id.clone()),
            causation_id: None,
            payload: json!({
                "delivery_id": delivery_id,
                "order_id": serde_json::Value::Null,
                "source": input.source.as_str(),
            }),
            dedupe_key: Some(format!("delivery:{delivery_id}:created")),
        },
    )
    .await?;
    tx.commit().await?;
    notify_committed();
    Ok((delivery_id, proof_code))
}

pub struct DeliveryTransitionInput<'a> {
    pub establishment_id: &'a str,
    pub delivery_id: &'a str,
    pub to_state: DeliveryState,
    pub expected_version: i64,
    pub actor: Actor,
    pub actor_account_id: Option<&'a str>,
    pub courier_id: Option<&'a str>,
    pub proof_code: Option<&'a str>,
    pub proof_note: Option<&'a str>,
    pub incident_reason: Option<&'a str>,
    pub incident_note: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
}

/// Shared assignment helper used by manual assign, offer acceptance, and trip creation.
/// Validates courier activity, snapshots fee, bumps `assignment_no`, updates the delivery,
/// withdraws any open offer, and emits `DeliveryAssigned` in the same transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn assign_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery: &fleet_deliveries::FleetDeliveryRow,
    courier: &fleet_couriers::FleetCourierRow,
    actor: Actor,
    actor_account_id: Option<&str>,
    idempotency_key: Option<&str>,
    now_iso: &str,
) -> AppResult<i64> {
    if courier.is_active == 0 {
        return Err(AppError::Validation("fleet.error.courier_inactive"));
    }
    let next_assign_no = delivery.assignment_no + 1;
    let next_fee = courier.fee_per_delivery_centavos;
    let ok = fleet_deliveries::apply_delivery_update_in(
        tx,
        fleet_deliveries::DeliveryStateUpdate {
            establishment_id,
            delivery_id: &delivery.id,
            expected_state: &delivery.state,
            expected_version: delivery.version,
            to_state: DeliveryState::Assigned.as_str(),
            courier_id: Some(&courier.id),
            courier_fee_centavos: next_fee,
            assignment_no: next_assign_no,
            failure_attempt_no: delivery.failure_attempt_no,
            actor_role: actor.as_str(),
            actor_account_id,
            idempotency_key,
            now_iso,
        },
    )
    .await?;
    if !ok {
        return Err(AppError::Conflict("fleet.error.state_conflict"));
    }
    fleet_offers::withdraw_open_offers_for_delivery_in(tx, establishment_id, &delivery.id, now_iso)
        .await?;
    domain_events::append(
        tx,
        &NewEvent {
            event_type: EventType::DeliveryAssigned,
            establishment_id: establishment_id.to_owned(),
            aggregate_id: delivery.id.clone(),
            correlation_id: delivery
                .order_id
                .clone()
                .or_else(|| Some(delivery.id.clone())),
            causation_id: None,
            payload: json!({ "delivery_id": delivery.id, "courier_id": courier.id }),
            dedupe_key: Some(format!(
                "delivery:{}:assigned:{next_assign_no}",
                delivery.id
            )),
        },
    )
    .await?;
    Ok(next_assign_no)
}

/// Shared courier pickup helper used by single delivery pickup and trip "left with all".
pub(crate) async fn pickup_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery: &fleet_deliveries::FleetDeliveryRow,
    actor_account_id: Option<&str>,
    idempotency_key: Option<&str>,
    now_iso: &str,
) -> AppResult<bool> {
    let updated = fleet_deliveries::apply_delivery_update_in(
        tx,
        fleet_deliveries::DeliveryStateUpdate {
            establishment_id,
            delivery_id: &delivery.id,
            expected_state: DeliveryState::Assigned.as_str(),
            expected_version: delivery.version,
            to_state: DeliveryState::PickedUp.as_str(),
            courier_id: delivery.courier_id.as_deref(),
            courier_fee_centavos: delivery.courier_fee_centavos,
            assignment_no: delivery.assignment_no,
            failure_attempt_no: delivery.failure_attempt_no,
            actor_role: Actor::Courier.as_str(),
            actor_account_id,
            idempotency_key,
            now_iso,
        },
    )
    .await?;
    if updated && let Some(order_id) = delivery.order_id.as_deref() {
        let now_unix = DateTime::parse_from_rfc3339(now_iso)
            .map(|dt| dt.with_timezone(&Utc).timestamp())
            .unwrap_or_else(|_| Utc::now().timestamp());
        crate::application::notifications::feed::enqueue_customer_on_the_way_in(
            tx,
            establishment_id,
            &delivery.id,
            order_id,
            delivery.assignment_no,
            now_unix,
        )
        .await;
    }
    Ok(updated)
}

/// Applies one transition of the `delivery` state machine with optimistic concurrency,
/// optional client idempotency key, proof verification, incident requirement,
/// payout fee append, and outbox event emission.
pub async fn transition_delivery(
    pool: &SqlitePool,
    input: DeliveryTransitionInput<'_>,
) -> AppResult<()> {
    // Couriers can only transition `pending -> assigned` by accepting an open offer.
    if input.actor == Actor::Courier && input.to_state == DeliveryState::Assigned {
        return Err(AppError::Conflict("fleet.error.state_conflict"));
    }
    let now_iso = Utc::now().to_rfc3339();
    let idem = input
        .idempotency_key
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut tx = begin_immediate(pool).await?;
    if let Some(key) = idem
        && fleet_deliveries::transition_exists_for_idem_in(
            &mut tx,
            input.establishment_id,
            input.delivery_id,
            key,
        )
        .await?
    {
        return Ok(());
    }
    let delivery =
        fleet_deliveries::get_delivery_in(&mut tx, input.establishment_id, input.delivery_id)
            .await?
            .ok_or(AppError::NotFound("error.not_found"))?;

    // Couriers can only mutate deliveries currently assigned to them.
    if input.actor == Actor::Courier {
        let Some(acc_id) = input.actor_account_id else {
            return Err(AppError::Forbidden("error.permission_denied"));
        };
        let Some(courier) =
            fleet_couriers::get_courier_by_account(&mut *tx, input.establishment_id, acc_id)
                .await?
        else {
            return Err(AppError::Forbidden("error.permission_denied"));
        };
        if delivery.courier_id.as_deref() != Some(courier.id.as_str()) {
            return Err(AppError::NotFound("error.not_found"));
        }
    }

    let from_state: DeliveryState = delivery
        .state
        .parse()
        .map_err(|_| AppError::Internal("invalid stored delivery state".into()))?;
    if delivery.version != input.expected_version {
        return Err(AppError::Conflict("fleet.error.state_conflict"));
    }
    if !can_transition(
        Machine::Delivery,
        from_state.into(),
        input.to_state.into(),
        input.actor,
    ) {
        return Err(AppError::Conflict("fleet.error.state_conflict"));
    }

    if input.to_state == DeliveryState::Assigned {
        let cid = input
            .courier_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(AppError::Validation("fleet.error.courier_required"))?;
        let courier = fleet_couriers::get_courier(&mut *tx, input.establishment_id, cid)
            .await?
            .ok_or(AppError::NotFound("error.not_found"))?;
        let now_unix = DateTime::parse_from_rfc3339(&now_iso)
            .map(|dt| dt.with_timezone(&Utc).timestamp())
            .unwrap_or_else(|_| Utc::now().timestamp());
        let next_assign_no = assign_in(
            &mut tx,
            input.establishment_id,
            &delivery,
            &courier,
            input.actor,
            input.actor_account_id,
            idem,
            &now_iso,
        )
        .await?;
        if let Some(prev_courier_id) = delivery.courier_id.as_deref()
            && prev_courier_id != courier.id
            && from_state == DeliveryState::Failed
        {
            crate::application::notifications::feed::enqueue_courier_removed_in(
                &mut tx,
                input.establishment_id,
                &delivery.id,
                prev_courier_id,
                delivery.assignment_no,
                now_unix,
            )
            .await;
        }
        crate::application::notifications::feed::enqueue_courier_assigned_in(
            &mut tx,
            input.establishment_id,
            &delivery.id,
            &courier.id,
            next_assign_no,
            now_unix,
        )
        .await;
        tx.commit().await?;
        notify_committed();
        return Ok(());
    }
    if input.to_state == DeliveryState::PickedUp && input.actor == Actor::Courier {
        if !pickup_in(
            &mut tx,
            input.establishment_id,
            &delivery,
            input.actor_account_id,
            idem,
            &now_iso,
        )
        .await?
        {
            return Err(AppError::Conflict("fleet.error.state_conflict"));
        }
        tx.commit().await?;
        notify_committed();
        return Ok(());
    }

    let mut next_courier_id = delivery.courier_id.clone();
    let next_fee = delivery.courier_fee_centavos;
    let next_assign_no = delivery.assignment_no;
    let mut next_fail_no = delivery.failure_attempt_no;

    if input.to_state == DeliveryState::Pending {
        next_courier_id = None;
    } else if input.to_state == DeliveryState::Delivered {
        let note = input.proof_note.unwrap_or("").trim();
        let code = input.proof_code.unwrap_or("").trim();
        let proof_mode = ProofMode::parse(
            &fleet_couriers::get_proof_mode(&mut *tx, input.establishment_id).await?,
        )
        .unwrap_or(ProofMode::None);
        let mut verified_kind: Option<&'static str> = None;
        let mut code_ok = false;
        let is_staff = matches!(input.actor, Actor::Owner | Actor::Manager);
        if let Some(stored_hash) = delivery.proof_code_hash.as_deref() {
            if !code.is_empty() {
                if !is_staff && delivery.proof_code_attempts >= MAX_PROOF_CODE_ATTEMPTS {
                    return Err(AppError::Validation("fleet.error.proof_attempts_exceeded"));
                }
                if !verify_proof_code(&delivery.id, stored_hash, code) {
                    if !is_staff {
                        fleet_deliveries::increment_proof_attempts_in(
                            &mut tx,
                            input.establishment_id,
                            &delivery.id,
                        )
                        .await?;
                        tx.commit().await?;
                    }
                    return Err(AppError::Validation("fleet.error.invalid_proof_code"));
                }
                verified_kind = Some("code");
                code_ok = true;
            } else if proof_mode == ProofMode::Code && !is_staff {
                let has_stored_code = fleet_dispatch::has_proof_code_in(
                    &mut tx,
                    input.establishment_id,
                    &delivery.id,
                )
                .await?;
                if has_stored_code {
                    return Err(AppError::Validation("fleet.error.proof_required"));
                }
                if !note.is_empty() {
                    verified_kind = Some("note");
                }
            } else if !note.is_empty() {
                verified_kind = Some("note");
            }
        } else if !note.is_empty() {
            verified_kind = Some("note");
        }
        if delivery.proof_required != 0 && verified_kind.is_none() {
            return Err(AppError::Validation("fleet.error.proof_required"));
        }
        if let Some(kind) = verified_kind {
            fleet_deliveries::insert_proof_in(
                &mut tx,
                fleet_deliveries::NewProof {
                    establishment_id: input.establishment_id,
                    delivery_id: &delivery.id,
                    kind,
                    note,
                    code_verified: code_ok,
                    captured_by: input.actor_account_id,
                    now_iso: &now_iso,
                },
            )
            .await?;
        }
    } else if input.to_state == DeliveryState::Failed {
        let reason = input
            .incident_reason
            .and_then(IncidentReason::parse)
            .ok_or(AppError::Validation("fleet.error.incident_required"))?;
        let note = input.incident_note.unwrap_or("").trim();
        fleet_deliveries::insert_incident_in(
            &mut tx,
            input.establishment_id,
            &delivery.id,
            reason.as_str(),
            note,
            input.actor_account_id,
            &now_iso,
        )
        .await?;
        next_fail_no += 1;
    }

    let ok = fleet_deliveries::apply_delivery_update_in(
        &mut tx,
        fleet_deliveries::DeliveryStateUpdate {
            establishment_id: input.establishment_id,
            delivery_id: &delivery.id,
            expected_state: from_state.as_str(),
            expected_version: input.expected_version,
            to_state: input.to_state.as_str(),
            courier_id: next_courier_id.as_deref(),
            courier_fee_centavos: next_fee,
            assignment_no: next_assign_no,
            failure_attempt_no: next_fail_no,
            actor_role: input.actor.as_str(),
            actor_account_id: input.actor_account_id,
            idempotency_key: idem,
            now_iso: &now_iso,
        },
    )
    .await?;
    if !ok {
        return Err(AppError::Conflict("fleet.error.state_conflict"));
    }

    if from_state == DeliveryState::Assigned
        && matches!(
            input.to_state,
            DeliveryState::Pending | DeliveryState::Cancelled
        )
        && input.actor != Actor::Courier
        && let Some(prev_courier_id) = delivery.courier_id.as_deref()
    {
        let now_unix = DateTime::parse_from_rfc3339(&now_iso)
            .map(|dt| dt.with_timezone(&Utc).timestamp())
            .unwrap_or_else(|_| Utc::now().timestamp());
        crate::application::notifications::feed::enqueue_courier_removed_in(
            &mut tx,
            input.establishment_id,
            &delivery.id,
            prev_courier_id,
            delivery.assignment_no,
            now_unix,
        )
        .await;
    }

    if matches!(
        input.to_state,
        DeliveryState::Delivered | DeliveryState::Returned | DeliveryState::Cancelled
    ) {
        fleet_dispatch::delete_proof_code_in(&mut tx, input.establishment_id, &delivery.id).await?;
    }
    if input.to_state == DeliveryState::Cancelled {
        fleet_offers::withdraw_open_offers_for_delivery_in(
            &mut tx,
            input.establishment_id,
            &delivery.id,
            &now_iso,
        )
        .await?;
    }

    if input.to_state == DeliveryState::Delivered {
        if let Some(cid) = next_courier_id.as_deref()
            && next_fee > 0
        {
            fleet_deliveries::append_payout_entry_in(
                &mut tx,
                fleet_deliveries::NewPayoutEntry {
                    establishment_id: input.establishment_id,
                    courier_id: cid,
                    kind: PayoutKind::DeliveryFee.as_str(),
                    amount_centavos: next_fee,
                    delivery_id: Some(&delivery.id),
                    reverses_entry_id: None,
                    note: "",
                    created_by_account_id: input.actor_account_id,
                    now_iso: &now_iso,
                },
            )
            .await?;
        }
        domain_events::append(
            &mut tx,
            &NewEvent {
                event_type: EventType::DeliveryCompleted,
                establishment_id: input.establishment_id.to_owned(),
                aggregate_id: delivery.id.clone(),
                correlation_id: delivery
                    .order_id
                    .clone()
                    .or_else(|| Some(delivery.id.clone())),
                causation_id: None,
                payload: json!({
                    "delivery_id": delivery.id,
                    "order_id": delivery.order_id,
                    "completed_at": now_iso,
                }),
                dedupe_key: Some(format!("delivery:{}:completed", delivery.id)),
            },
        )
        .await?;
    } else if input.to_state == DeliveryState::Failed {
        let reason_code = input.incident_reason.unwrap_or("other");
        domain_events::append(
            &mut tx,
            &NewEvent {
                event_type: EventType::DeliveryFailed,
                establishment_id: input.establishment_id.to_owned(),
                aggregate_id: delivery.id.clone(),
                correlation_id: delivery
                    .order_id
                    .clone()
                    .or_else(|| Some(delivery.id.clone())),
                causation_id: None,
                payload: json!({
                    "delivery_id": delivery.id,
                    "order_id": delivery.order_id,
                    "reason_code": reason_code,
                }),
                dedupe_key: Some(format!("delivery:{}:failed:{next_fail_no}", delivery.id)),
            },
        )
        .await?;
    }

    tx.commit().await?;
    notify_committed();
    Ok(())
}

pub struct PayoutInput<'a> {
    pub establishment_id: &'a str,
    pub courier_id: &'a str,
    pub kind: PayoutKind,
    pub amount_centavos: i64,
    pub reverses_entry_id: Option<&'a str>,
    pub note: &'a str,
    pub created_by_account_id: &'a str,
}

/// Appends a manual payout adjustment, settlement (negative), or reversal to the append-only ledger.
pub async fn record_payout_entry(pool: &SqlitePool, input: PayoutInput<'_>) -> AppResult<()> {
    let note = input.note.trim();
    if note.chars().count() > 200 {
        return Err(AppError::Validation("fleet.error.invalid_payout"));
    }
    let mut tx = begin_immediate(pool).await?;
    let (courier_id, amount) = match input.kind {
        PayoutKind::DeliveryFee => return Err(AppError::Validation("fleet.error.invalid_payout")),
        PayoutKind::Adjustment => {
            if note.is_empty() || input.amount_centavos == 0 {
                return Err(AppError::Validation("fleet.error.invalid_payout"));
            }
            (input.courier_id.to_owned(), input.amount_centavos)
        }
        PayoutKind::Settlement => {
            if input.amount_centavos <= 0 {
                return Err(AppError::Validation("fleet.error.invalid_payout"));
            }
            (input.courier_id.to_owned(), -input.amount_centavos)
        }
        PayoutKind::Reversal => {
            let orig_id = input
                .reverses_entry_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(AppError::Validation("fleet.error.invalid_payout"))?;
            let (orig_courier, orig_amount) =
                fleet_deliveries::get_payout_entry_in(&mut tx, input.establishment_id, orig_id)
                    .await?
                    .ok_or(AppError::NotFound("error.not_found"))?;
            if fleet_deliveries::payout_entry_already_reversed_in(
                &mut tx,
                input.establishment_id,
                orig_id,
            )
            .await?
            {
                return Err(AppError::Conflict("fleet.error.payout_already_reversed"));
            }
            (orig_courier, orig_amount.saturating_neg())
        }
    };
    let exists = fleet_couriers::get_courier(&mut *tx, input.establishment_id, &courier_id)
        .await?
        .is_some();
    if !exists {
        return Err(AppError::NotFound("error.not_found"));
    }
    fleet_deliveries::append_payout_entry_in(
        &mut tx,
        fleet_deliveries::NewPayoutEntry {
            establishment_id: input.establishment_id,
            courier_id: &courier_id,
            kind: input.kind.as_str(),
            amount_centavos: amount,
            delivery_id: None,
            reverses_entry_id: input
                .reverses_entry_id
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            note,
            created_by_account_id: Some(input.created_by_account_id),
            now_iso: &Utc::now().to_rfc3339(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn system_can_create_delivery_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    occurred_at: DateTime<Utc>,
) -> AppResult<bool> {
    let policy = catalog()
        .capability_lifecycle(Capability::FleetDeliveryCreate)
        .grants();
    if policy == GrantPolicy::Never {
        return Ok(false);
    }
    let op_raw = entitlement_queries::operational_status(&mut **tx, establishment_id).await?;
    if OperationalStatus::parse(&op_raw).unwrap_or(OperationalStatus::Active)
        != OperationalStatus::Active
    {
        return Ok(false);
    }
    let date = occurred_at.date_naive();
    let rows = entitlement_queries::coverage_rows(&mut **tx, None, establishment_id).await?;
    for row in rows {
        if date < row.starts_on || date > row.ends_on {
            continue;
        }
        match (row.source.as_str(), row.capability.as_deref()) {
            ("contract", Some(cap)) if cap == Capability::FleetDeliveryCreate.as_str() => {
                return Ok(true);
            }
            ("grant", _) => {
                if let Some(kind) = row.grant_kind.as_deref().and_then(GrantKind::parse) {
                    let allowed = match policy {
                        GrantPolicy::Always => true,
                        GrantPolicy::ExplicitGrantOnly => kind == GrantKind::InternalPreview,
                        GrantPolicy::Never => false,
                    };
                    if allowed
                        && catalog()
                            .offer_capabilities(&row.offer_code)
                            .contains(&Capability::FleetDeliveryCreate)
                    {
                        return Ok(true);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(false)
}

/// Outbox consumer: creates a `source = order` delivery when a delivery order becomes `ready`.
/// Does nothing when the order already left `ready`: there is nothing left to deliver.
pub async fn handle_order_ready(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let occurred_at = DateTime::parse_from_rfc3339(&event.occurred_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    if !system_can_create_delivery_in(tx, &event.establishment_id, occurred_at).await? {
        return Ok(());
    }
    let Some((fulfillment, total_centavos, address)) =
        fleet_deliveries::order_delivery_view_in(tx, &event.establishment_id, &event.aggregate_id)
            .await?
    else {
        return Ok(());
    };
    if fulfillment != "delivery" {
        return Ok(());
    }
    let delivery_id = Uuid::now_v7().to_string();
    let proof_mode = ProofMode::parse(
        &fleet_couriers::get_proof_mode(&mut **tx, &event.establishment_id).await?,
    )
    .unwrap_or(ProofMode::None);
    let (proof_code, proof_hash) = if matches!(proof_mode, ProofMode::Code | ProofMode::Any) {
        let code = generate_proof_code().map_err(|k| AppError::Internal(k.to_owned()))?;
        let hash = hash_proof_code(&delivery_id, &code);
        (Some(code), Some(hash))
    } else {
        (None, None)
    };
    let now_iso = Utc::now().to_rfc3339();
    let inserted = fleet_deliveries::insert_delivery_in(
        tx,
        fleet_deliveries::NewDelivery {
            id: &delivery_id,
            establishment_id: &event.establishment_id,
            source: DeliverySource::Order.as_str(),
            order_id: Some(&event.aggregate_id),
            external_reference: "",
            recipient_label: "",
            dropoff_address: &address,
            notes: "",
            collect_centavos: total_centavos.max(0),
            proof_required: proof_mode.requires_proof(),
            proof_code_hash: proof_hash.as_deref(),
            now_iso: &now_iso,
        },
    )
    .await?;
    if inserted {
        if let Some(code) = proof_code.as_deref() {
            fleet_dispatch::insert_proof_code_in(
                tx,
                &event.establishment_id,
                &delivery_id,
                code,
                &now_iso,
            )
            .await?;
        }
        domain_events::append(
            tx,
            &NewEvent {
                event_type: EventType::DeliveryCreated,
                establishment_id: event.establishment_id.clone(),
                aggregate_id: delivery_id.clone(),
                correlation_id: Some(event.aggregate_id.clone()),
                causation_id: Some(event.event_id.clone()),
                payload: json!({
                    "delivery_id": delivery_id,
                    "order_id": event.aggregate_id,
                    "source": "order",
                }),
                dedupe_key: Some(format!("delivery:{delivery_id}:created")),
            },
        )
        .await?;
    }
    Ok(())
}

/// Outbox consumer: cancels `pending` and `assigned` deliveries when an order is cancelled.
pub async fn handle_order_cancelled(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let list = fleet_deliveries::list_cancellable_order_deliveries_in(
        tx,
        &event.establishment_id,
        &event.aggregate_id,
    )
    .await?;
    for delivery in list {
        cancel_as_system_in(tx, event, &delivery).await?;
    }
    Ok(())
}

/// Cancels one delivery because of `event`, withdraws its open offer and deletes its proof code.
pub(super) async fn cancel_as_system_in(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    delivery: &fleet_deliveries::FleetDeliveryRow,
) -> AppResult<()> {
    let now_dt = Utc::now();
    let now_iso = now_dt.to_rfc3339();
    let updated = fleet_deliveries::apply_delivery_update_in(
        tx,
        fleet_deliveries::DeliveryStateUpdate {
            establishment_id: &event.establishment_id,
            delivery_id: &delivery.id,
            expected_state: &delivery.state,
            expected_version: delivery.version,
            to_state: DeliveryState::Cancelled.as_str(),
            courier_id: delivery.courier_id.as_deref(),
            courier_fee_centavos: delivery.courier_fee_centavos,
            assignment_no: delivery.assignment_no,
            failure_attempt_no: delivery.failure_attempt_no,
            actor_role: Actor::System.as_str(),
            actor_account_id: None,
            idempotency_key: Some(&event.event_id),
            now_iso: &now_iso,
        },
    )
    .await?;
    if updated
        && delivery.state == DeliveryState::Assigned.as_str()
        && let Some(prev_courier_id) = delivery.courier_id.as_deref()
    {
        crate::application::notifications::feed::enqueue_courier_removed_in(
            tx,
            &event.establishment_id,
            &delivery.id,
            prev_courier_id,
            delivery.assignment_no,
            now_dt.timestamp(),
        )
        .await;
    }
    fleet_offers::withdraw_open_offers_for_delivery_in(
        tx,
        &event.establishment_id,
        &delivery.id,
        &now_iso,
    )
    .await?;
    fleet_dispatch::delete_proof_code_in(tx, &event.establishment_id, &delivery.id).await
}

/// Commerce Core outbox consumer: moves `ready -> completed` on `DeliveryCompleted`.
pub async fn handle_delivery_completed(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let payload: serde_json::Value = serde_json::from_str(&event.payload)
        .map_err(|_| AppError::Internal("invalid DeliveryCompleted payload".into()))?;
    let Some(order_id) = payload.get("order_id").and_then(|v| v.as_str()) else {
        return Ok(());
    };
    let Some(order) = orders::get(&mut **tx, &event.establishment_id, order_id).await? else {
        return Ok(());
    };
    if order.state != OrderState::Ready {
        return Ok(());
    }
    let _ = crate::application::commerce::order_transitions::transition_in(
        tx,
        &event.establishment_id,
        order_id,
        TransitionOrder {
            expected_state: OrderState::Ready,
            expected_version: order.version,
            action: OrderAction::Complete,
            actor: Actor::System,
            actor_account_id: None,
            event_context: Default::default(),
        },
        Utc::now(),
    )
    .await?;
    Ok(())
}
