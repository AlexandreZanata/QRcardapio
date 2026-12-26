//! `counting -> closed` with per-method reconciliation, and the operational closing report.

use chrono::Utc;
use serde_json::json;
use sqlx::SqlitePool;

use super::access::{authorize_op, member_to_actor, require_operator};
use super::unattributed;
use crate::application::entitlements::Enforcement;
use crate::domain::commerce::state_machine::{CashSessionState, Machine, can_transition};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::pos::amounts::{check_amount, check_signed_amount};
use crate::domain::pos::{CashSummary, count_difference};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    domain_events, pos_bill_payments, pos_movements, pos_sales, pos_sessions, pos_table_bills,
    pos_tenders, pos_unattributed,
};
use crate::infrastructure::events::dispatcher::notify_committed;

pub struct CloseSessionInput<'a> {
    pub establishment_id: &'a str,
    pub session_id: &'a str,
    pub expected_version: i64,
    pub actor_account_id: &'a str,
    pub actor_role: MemberRole,
    pub counted_cash_centavos: i64,
    pub counted_pix_centavos: i64,
    pub counted_card_centavos: i64,
    pub close_notes: &'a str,
}

pub async fn close_session(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    input: CloseSessionInput<'_>,
) -> AppResult<pos_sessions::PosCashSession> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        input.establishment_id,
        input.actor_role,
        Operation::PosCashRegisterClose,
    )
    .await?;
    let actor = member_to_actor(input.actor_role);
    if !can_transition(
        Machine::CashSession,
        CashSessionState::Counting.into(),
        CashSessionState::Closed.into(),
        actor,
    ) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    check_amount(input.counted_cash_centavos)
        .and_then(|()| check_signed_amount(input.counted_pix_centavos))
        .and_then(|()| check_signed_amount(input.counted_card_centavos))
        .map_err(AppError::Validation)?;
    let notes = input.close_notes.trim();
    if notes.chars().count() > 300 {
        return Err(AppError::Validation("pos.error.invalid_notes"));
    }

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let now_str = Utc::now().to_rfc3339();
    let existing = pos_sessions::get(&mut *tx, input.establishment_id, input.session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if existing.state != CashSessionState::Counting.as_str()
        || existing.version != input.expected_version
    {
        return Err(AppError::Conflict("pos.error.session_state_conflict"));
    }
    let operator =
        require_operator(&mut *tx, input.establishment_id, input.actor_account_id).await?;

    let summary =
        pos_movements::summarize_session(&mut *tx, input.establishment_id, input.session_id)
            .await?;
    let expected_cash = summary
        .expected_cash_centavos()
        .map_err(AppError::Validation)?;
    let methods =
        pos_tenders::session_totals(&mut *tx, input.establishment_id, input.session_id).await?;
    let diff_cash = count_difference(input.counted_cash_centavos, expected_cash)
        .map_err(AppError::Validation)?;
    let diff_pix = count_difference(input.counted_pix_centavos, methods.pix_net_centavos)
        .map_err(AppError::Validation)?;
    let diff_card = count_difference(input.counted_card_centavos, methods.card_net_centavos)
        .map_err(AppError::Validation)?;

    let new_ver = pos_sessions::close_in(
        &mut tx,
        input.establishment_id,
        input.session_id,
        input.expected_version,
        &operator.id,
        pos_sessions::CloseAmounts {
            expected_cash,
            counted_cash: input.counted_cash_centavos,
            diff_cash,
            expected_pix: methods.pix_net_centavos,
            counted_pix: input.counted_pix_centavos,
            diff_pix,
            expected_card: methods.card_net_centavos,
            counted_card: input.counted_card_centavos,
            diff_card,
        },
        notes,
        &now_str,
    )
    .await?
    .ok_or(AppError::Conflict("pos.error.session_state_conflict"))?;

    pos_sessions::append_transition_in(
        &mut tx,
        input.establishment_id,
        input.session_id,
        new_ver,
        CashSessionState::Counting.as_str(),
        CashSessionState::Closed.as_str(),
        actor.as_str(),
        input.actor_account_id,
        notes,
        &now_str,
    )
    .await?;

    let event = NewEvent::new(
        EventType::CashRegisterClosed,
        input.establishment_id,
        input.session_id,
        json!({
            "cash_session_id": input.session_id,
            "expected_centavos": expected_cash,
            "counted_centavos": input.counted_cash_centavos,
        }),
    )
    .deduplicated(format!("CashRegisterClosed:{}", input.session_id));
    domain_events::append(&mut tx, &event).await?;

    let closed = pos_sessions::get(&mut *tx, input.establishment_id, input.session_id)
        .await?
        .ok_or(AppError::Internal("closed cash session missing".into()))?;
    tx.commit().await?;
    notify_committed();
    Ok(closed)
}

/// Expected, counted and difference of one payment method. The last two exist after closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodReconciliation {
    pub expected_centavos: i64,
    pub counted_centavos: Option<i64>,
    pub difference_centavos: Option<i64>,
}

pub struct ClosingReport {
    pub session: pos_sessions::PosCashSession,
    pub cash_summary: CashSummary,
    pub cash: MethodReconciliation,
    pub pix: MethodReconciliation,
    pub card: MethodReconciliation,
    pub totals: pos_tenders::MethodTotals,
    pub movements: Vec<pos_movements::PosCashMovement>,
    pub sales: Vec<pos_sales::PosSaleRow>,
    pub transitions: Vec<pos_sessions::PosSessionTransitionRow>,
    pub attributed_bills: Vec<pos_table_bills::TableBillAttribution>,
    /// Table payments this session took after their bill was attributed.
    pub late_payments: Vec<pos_unattributed::OrderAmount>,
    pub unattributed_bills: Vec<pos_table_bills::TableBillAttribution>,
    pub unattributed_payments: Vec<pos_unattributed::OrderAmount>,
    pub unattributed_refunds: Vec<pos_unattributed::OrderAmount>,
}

pub async fn load_closing_report(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<ClosingReport> {
    let session = pos_sessions::get(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let cash_summary = pos_movements::summarize_session(pool, establishment_id, session_id).await?;
    let live_cash = cash_summary
        .expected_cash_centavos()
        .map_err(AppError::Validation)?;
    let totals = pos_tenders::session_totals(pool, establishment_id, session_id).await?;
    // Refunds and table bills only enter an open session, so the live totals stop changing
    // here. The report still shows the stored amounts the count was compared with.
    let cash = MethodReconciliation {
        expected_centavos: session.expected_cash_centavos.unwrap_or(live_cash),
        counted_centavos: session.counted_cash_centavos,
        difference_centavos: session.difference_cash_centavos,
    };
    let pix = MethodReconciliation {
        expected_centavos: session
            .expected_pix_centavos
            .unwrap_or(totals.pix_net_centavos),
        counted_centavos: session.counted_pix_centavos,
        difference_centavos: session.difference_pix_centavos,
    };
    let card = MethodReconciliation {
        expected_centavos: session
            .expected_card_centavos
            .unwrap_or(totals.card_net_centavos),
        counted_centavos: session.counted_card_centavos,
        difference_centavos: session.difference_card_centavos,
    };
    let unattributed = unattributed::load(pool, catalog, enforcement, &session).await?;
    Ok(ClosingReport {
        cash_summary,
        cash,
        pix,
        card,
        totals,
        movements: pos_movements::list_for_session(pool, establishment_id, session_id).await?,
        sales: pos_sales::list_for_session(pool, establishment_id, session_id).await?,
        transitions: pos_sessions::list_transitions(pool, establishment_id, session_id).await?,
        attributed_bills: pos_table_bills::list_for_session(pool, establishment_id, session_id)
            .await?,
        late_payments: pos_bill_payments::list_late_for_session(pool, establishment_id, session_id)
            .await?,
        unattributed_bills: unattributed.bills,
        unattributed_payments: unattributed.payments,
        unattributed_refunds: unattributed.refunds,
        session,
    })
}
