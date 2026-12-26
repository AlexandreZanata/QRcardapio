//! Persistence for cash sessions and append-only `cash_session` transitions.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosCashSession {
    pub id: String,
    pub establishment_id: String,
    pub cash_register_id: String,
    pub register_name: String,
    pub opened_by_operator_id: String,
    pub opened_by_code: String,
    pub closed_by_operator_id: Option<String>,
    pub state: String,
    pub version: i64,
    pub business_date: String,
    pub opening_float_centavos: i64,
    pub expected_cash_centavos: Option<i64>,
    pub counted_cash_centavos: Option<i64>,
    pub difference_cash_centavos: Option<i64>,
    pub expected_pix_centavos: Option<i64>,
    pub counted_pix_centavos: Option<i64>,
    pub difference_pix_centavos: Option<i64>,
    pub expected_card_centavos: Option<i64>,
    pub counted_card_centavos: Option<i64>,
    pub difference_card_centavos: Option<i64>,
    pub close_notes: String,
    pub opened_at: String,
    pub counting_started_at: Option<String>,
    pub closed_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosSessionTransitionRow {
    pub version: i64,
    pub from_state: String,
    pub to_state: String,
    pub actor_role: String,
    pub actor_account_id: String,
    pub reason: String,
    pub occurred_at: String,
}

macro_rules! select_session {
    () => {
        "SELECT s.id, s.establishment_id, s.cash_register_id, r.name AS register_name,
                s.opened_by_operator_id, o.display_code AS opened_by_code,
                s.closed_by_operator_id, s.state, s.version, s.business_date,
                s.opening_float_centavos,
                s.expected_cash_centavos, s.counted_cash_centavos, s.difference_cash_centavos,
                s.expected_pix_centavos, s.counted_pix_centavos, s.difference_pix_centavos,
                s.expected_card_centavos, s.counted_card_centavos, s.difference_card_centavos,
                s.close_notes, s.opened_at, s.counting_started_at, s.closed_at, s.updated_at
         FROM pos_cash_sessions s
         JOIN pos_cash_registers r ON r.establishment_id = s.establishment_id AND r.id = s.cash_register_id
         JOIN pos_operators o ON o.establishment_id = s.establishment_id AND o.id = s.opened_by_operator_id"
    };
}

pub async fn get<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    id: &str,
) -> AppResult<Option<PosCashSession>> {
    Ok(sqlx::query_as(concat!(
        select_session!(),
        " WHERE s.establishment_id = ? AND s.id = ?"
    ))
    .bind(establishment_id)
    .bind(id)
    .fetch_optional(executor)
    .await?)
}

/// Every session still to be closed, whatever its age, then the latest `closed_limit` closed.
pub async fn list_recent<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    closed_limit: i64,
) -> AppResult<Vec<PosCashSession>> {
    Ok(sqlx::query_as(concat!(
        select_session!(),
        " WHERE s.establishment_id = ?1
            AND (s.state <> 'closed' OR s.id IN (
                SELECT id FROM pos_cash_sessions
                WHERE establishment_id = ?1 AND state = 'closed'
                ORDER BY opened_at DESC LIMIT ?2
            ))
          ORDER BY CASE s.state WHEN 'open' THEN 0 WHEN 'counting' THEN 1 ELSE 2 END,
                   s.opened_at DESC"
    ))
    .bind(establishment_id)
    .bind(closed_limit)
    .fetch_all(executor)
    .await?)
}

pub async fn list_open<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosCashSession>> {
    Ok(sqlx::query_as(concat!(
        select_session!(),
        " WHERE s.establishment_id = ? AND s.state = 'open'
          ORDER BY s.opened_at ASC"
    ))
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

/// Whether the establishment has any POS history to finish or look up.
pub async fn has_any<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pos_cash_sessions WHERE establishment_id = ?)",
    )
    .bind(establishment_id)
    .fetch_one(executor)
    .await?)
}

/// Session this member opened that is still `open` and already existed at `as_of`. A drawer
/// being counted or closed takes no more movements, so it is not returned.
pub async fn find_open_for_account_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    account_id: &str,
    as_of: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT s.id FROM pos_cash_sessions s
         JOIN pos_operators o ON o.establishment_id = s.establishment_id AND o.id = s.opened_by_operator_id
         WHERE s.establishment_id = ? AND o.account_id = ? AND s.state = 'open'
           AND s.opened_at <= ?
         ORDER BY s.opened_at DESC LIMIT 1",
    )
    .bind(establishment_id)
    .bind(account_id)
    .bind(as_of)
    .fetch_optional(&mut **tx)
    .await?)
}

pub struct NewCashSession<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub cash_register_id: &'a str,
    pub opened_by_operator_id: &'a str,
    pub business_date: &'a str,
    pub opening_float_centavos: i64,
    pub opened_at: &'a str,
}

pub async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewCashSession<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_cash_sessions (
            id, establishment_id, cash_register_id, opened_by_operator_id,
            state, version, business_date, opening_float_centavos,
            opened_at, updated_at
         ) VALUES (?, ?, ?, ?, 'open', 1, ?, ?, ?, ?)",
    )
    .bind(input.id)
    .bind(input.establishment_id)
    .bind(input.cash_register_id)
    .bind(input.opened_by_operator_id)
    .bind(input.business_date)
    .bind(input.opening_float_centavos)
    .bind(input.opened_at)
    .bind(input.opened_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn transition_state_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    id: &str,
    expected_state: &str,
    expected_version: i64,
    to_state: &str,
    now: &str,
) -> AppResult<Option<i64>> {
    Ok(sqlx::query_scalar(
        "UPDATE pos_cash_sessions
         SET state = ?1,
             version = version + 1,
             counting_started_at = CASE WHEN ?1 = 'counting' THEN ?2 ELSE counting_started_at END,
             updated_at = ?2
         WHERE establishment_id = ?3 AND id = ?4 AND state = ?5 AND version = ?6
         RETURNING version",
    )
    .bind(to_state)
    .bind(now)
    .bind(establishment_id)
    .bind(id)
    .bind(expected_state)
    .bind(expected_version)
    .fetch_optional(&mut **tx)
    .await?)
}

pub struct CloseAmounts {
    pub expected_cash: i64,
    pub counted_cash: i64,
    pub diff_cash: i64,
    pub expected_pix: i64,
    pub counted_pix: i64,
    pub diff_pix: i64,
    pub expected_card: i64,
    pub counted_card: i64,
    pub diff_card: i64,
}

#[allow(clippy::too_many_arguments)]
pub async fn close_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    id: &str,
    expected_version: i64,
    closed_by_operator_id: &str,
    amounts: CloseAmounts,
    close_notes: &str,
    now: &str,
) -> AppResult<Option<i64>> {
    Ok(sqlx::query_scalar(
        "UPDATE pos_cash_sessions
         SET state = 'closed',
             version = version + 1,
             closed_by_operator_id = ?,
             expected_cash_centavos = ?, counted_cash_centavos = ?, difference_cash_centavos = ?,
             expected_pix_centavos = ?, counted_pix_centavos = ?, difference_pix_centavos = ?,
             expected_card_centavos = ?, counted_card_centavos = ?, difference_card_centavos = ?,
             close_notes = ?,
             closed_at = ?,
             updated_at = ?
         WHERE establishment_id = ? AND id = ? AND state = 'counting' AND version = ?
         RETURNING version",
    )
    .bind(closed_by_operator_id)
    .bind(amounts.expected_cash)
    .bind(amounts.counted_cash)
    .bind(amounts.diff_cash)
    .bind(amounts.expected_pix)
    .bind(amounts.counted_pix)
    .bind(amounts.diff_pix)
    .bind(amounts.expected_card)
    .bind(amounts.counted_card)
    .bind(amounts.diff_card)
    .bind(close_notes)
    .bind(now)
    .bind(now)
    .bind(establishment_id)
    .bind(id)
    .bind(expected_version)
    .fetch_optional(&mut **tx)
    .await?)
}

#[allow(clippy::too_many_arguments)]
pub async fn append_transition_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
    version: i64,
    from_state: &str,
    to_state: &str,
    actor_role: &str,
    actor_account_id: &str,
    reason: &str,
    occurred_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO pos_cash_session_transitions (
            establishment_id, cash_session_id, version, from_state, to_state,
            actor_role, actor_account_id, reason, occurred_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(establishment_id)
    .bind(session_id)
    .bind(version)
    .bind(from_state)
    .bind(to_state)
    .bind(actor_role)
    .bind(actor_account_id)
    .bind(reason)
    .bind(occurred_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_transitions<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Vec<PosSessionTransitionRow>> {
    Ok(sqlx::query_as(
        "SELECT version, from_state, to_state, actor_role, actor_account_id, reason, occurred_at
         FROM pos_cash_session_transitions
         WHERE establishment_id = ? AND cash_session_id = ?
         ORDER BY version ASC",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_all(executor)
    .await?)
}

pub async fn list_all_for_export<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosCashSession>> {
    Ok(sqlx::query_as(concat!(
        select_session!(),
        " WHERE s.establishment_id = ? ORDER BY s.opened_at ASC"
    ))
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}
