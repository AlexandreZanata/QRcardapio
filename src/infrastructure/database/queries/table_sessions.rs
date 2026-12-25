//! Persistence for controlled table sessions, rotating join codes, participants,
//! lockout tracking, party transfer, and outbox events (`TableSessionOpened`, `TableBillClosed`).

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::json;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use super::domain_events;
use crate::domain::commerce::order::business_date;
use crate::domain::commerce::state_machine::{
    Actor, Machine, State, TableSessionState, transition,
};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::tables::{
    JOIN_LOCKOUT_MINUTES, JOIN_LOCKOUT_THRESHOLD, TableSession, generate_join_code, hash_secret,
    normalize_join_code, verify_join_code_hash,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

fn parse_session_row(r: &sqlx::sqlite::SqliteRow) -> AppResult<TableSession> {
    let state_raw: String = r.get("state");
    let state = state_raw
        .parse()
        .map_err(|_| AppError::Internal("invalid table_session state".into()))?;
    let opened_at_raw: String = r.get("opened_at");
    let opened_at = DateTime::parse_from_rfc3339(&opened_at_raw)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| AppError::Internal("invalid table_session opened_at".into()))?;
    let parse_opt = |col: &str| -> Option<DateTime<Utc>> {
        r.get::<Option<String>, _>(col)
            .and_then(|raw| DateTime::parse_from_rfc3339(&raw).ok())
            .map(|d| d.with_timezone(&Utc))
    };
    let bdate_raw: String = r.get("business_date");
    let bdate = NaiveDate::parse_from_str(&bdate_raw, "%Y-%m-%d")
        .map_err(|_| AppError::Internal("invalid table_session business_date".into()))?;
    Ok(TableSession {
        id: r.get("id"),
        establishment_id: r.get("establishment_id"),
        table_id: r.get("table_id"),
        state,
        version: r.get("version"),
        business_date: bdate,
        opened_by_account_id: r.get("opened_by_account_id"),
        opened_at,
        bill_requested_at: parse_opt("bill_requested_at"),
        closed_at: parse_opt("closed_at"),
        closed_by_account_id: r.get("closed_by_account_id"),
        close_override_reason: r.get("close_override_reason"),
        voided_at: parse_opt("voided_at"),
        void_reason: r.get("void_reason"),
    })
}

pub async fn get_session(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Option<TableSession>> {
    let row = sqlx::query("SELECT * FROM table_sessions WHERE establishment_id = ? AND id = ?")
        .bind(establishment_id)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(parse_session_row).transpose()
}

/// Account that settled a closed bill. `None` while the session is not closed.
pub async fn closed_by_account_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT closed_by_account_id FROM table_sessions
         WHERE establishment_id = ? AND id = ? AND state = 'closed'",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_optional(&mut **tx)
    .await?
    .flatten())
}

pub async fn get_open_session_for_table(
    pool: &SqlitePool,
    establishment_id: &str,
    table_id: &str,
) -> AppResult<Option<TableSession>> {
    let row = sqlx::query(
        "SELECT * FROM table_sessions
         WHERE establishment_id = ? AND table_id = ? AND state IN ('open', 'bill_requested')
         LIMIT 1",
    )
    .bind(establishment_id)
    .bind(table_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(parse_session_row).transpose()
}

#[derive(Debug, Clone)]
pub struct ActiveSessionSummary {
    pub session_id: String,
    pub table_id: String,
    pub state: String,
    pub opened_at: String,
    pub business_date: NaiveDate,
    pub join_code: Option<String>,
    pub open_calls: i64,
}

pub async fn list_active_sessions(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<ActiveSessionSummary>> {
    let rows = sqlx::query(
        "SELECT s.id AS session_id, s.table_id, s.state, s.opened_at, s.business_date,
                jc.code_display AS join_code,
                (SELECT COUNT(*) FROM table_waiter_calls wc
                 WHERE wc.establishment_id = s.establishment_id
                   AND wc.session_id = s.id AND wc.status <> 'resolved') AS open_calls
         FROM table_sessions s
         LEFT JOIN table_session_join_codes jc
           ON jc.establishment_id = s.establishment_id
          AND jc.session_id = s.id AND jc.revoked_at IS NULL
         WHERE s.establishment_id = ? AND s.state IN ('open', 'bill_requested')
         ORDER BY s.opened_at ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let bdate_raw: String = r.get("business_date");
            ActiveSessionSummary {
                session_id: r.get("session_id"),
                table_id: r.get("table_id"),
                state: r.get("state"),
                opened_at: r.get("opened_at"),
                business_date: NaiveDate::parse_from_str(&bdate_raw, "%Y-%m-%d")
                    .unwrap_or_else(|_| Utc::now().date_naive()),
                join_code: r.get("join_code"),
                open_calls: r.get("open_calls"),
            }
        })
        .collect())
}

pub async fn active_join_code(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT code_display FROM table_session_join_codes
         WHERE establishment_id = ? AND session_id = ? AND revoked_at IS NULL",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_optional(pool)
    .await?
    .flatten())
}

/// Opens a new controlled session with a default tab and rotating join code.
/// Enforces at most one open session per table (`409` on concurrent open) and emits `TableSessionOpened`.
pub async fn open_session(
    pool: &SqlitePool,
    establishment_id: &str,
    table_id: &str,
    opened_by_account_id: &str,
    default_tab_label: &str,
    now: DateTime<Utc>,
) -> AppResult<(TableSession, String)> {
    let bdate = business_date(now).ok_or(AppError::Validation("commerce.invalid_order_date"))?;
    let session_id = Uuid::now_v7().to_string();
    let tab_id = Uuid::now_v7().to_string();
    let join_code_id = Uuid::now_v7().to_string();
    let join_code = generate_join_code().map_err(|e| AppError::Internal(e.to_owned()))?;
    let code_hash = hash_secret(&join_code);
    let now_str = now.to_rfc3339();

    let mut tx = begin_immediate(pool).await?;
    let active_table: Option<i64> = sqlx::query_scalar(
        "SELECT is_active FROM restaurant_tables WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(table_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(is_active) = active_table else {
        tx.rollback().await?;
        return Err(AppError::NotFound("error.not_found"));
    };
    if is_active == 0 {
        tx.rollback().await?;
        return Err(AppError::Conflict("error.tables_inactive"));
    }

    let insert = sqlx::query(
        "INSERT INTO table_sessions (
            id, establishment_id, table_id, state, version, business_date,
            opened_by_account_id, opened_at, updated_at
         ) VALUES (?, ?, ?, 'open', 1, ?, ?, ?, ?)",
    )
    .bind(&session_id)
    .bind(establishment_id)
    .bind(table_id)
    .bind(bdate.to_string())
    .bind(opened_by_account_id)
    .bind(&now_str)
    .bind(&now_str)
    .execute(&mut *tx)
    .await;
    if let Err(err) = insert {
        if err.to_string().contains("UNIQUE") {
            return Err(AppError::Conflict("error.tables_session_already_open"));
        }
        return Err(err.into());
    }

    sqlx::query(
        "INSERT INTO table_session_join_codes (
            id, establishment_id, session_id, code_hash, code_display, created_at
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&join_code_id)
    .bind(establishment_id)
    .bind(&session_id)
    .bind(&code_hash)
    .bind(&join_code)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO table_tabs (id, establishment_id, session_id, label, is_default, created_at)
         VALUES (?, ?, ?, ?, 1, ?)",
    )
    .bind(&tab_id)
    .bind(establishment_id)
    .bind(&session_id)
    .bind(default_tab_label)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;

    let event = NewEvent::new(
        EventType::TableSessionOpened,
        establishment_id,
        &session_id,
        json!({
            "session_id": session_id,
            "table_id": table_id,
        }),
    )
    .deduplicated(format!("TableSessionOpened:{session_id}"));
    domain_events::append(&mut tx, &event).await?;
    tx.commit().await?;

    let session = TableSession {
        id: session_id,
        establishment_id: establishment_id.to_owned(),
        table_id: table_id.to_owned(),
        state: TableSessionState::Open,
        version: 1,
        business_date: bdate,
        opened_by_account_id: opened_by_account_id.to_owned(),
        opened_at: now,
        bill_requested_at: None,
        closed_at: None,
        closed_by_account_id: None,
        close_override_reason: None,
        voided_at: None,
        void_reason: None,
    };
    Ok((session, join_code))
}

/// Rotates the join code mid-session. Clears old `code_display` while keeping admitted participants.
pub async fn rotate_join_code(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    now: DateTime<Utc>,
) -> AppResult<String> {
    let mut tx = begin_immediate(pool).await?;
    let state: Option<String> = sqlx::query_scalar(
        "SELECT state FROM table_sessions WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;
    match state.as_deref() {
        Some("open" | "bill_requested") => {}
        Some(_) => return Err(AppError::Conflict("error.tables_session_not_open")),
        None => return Err(AppError::NotFound("error.not_found")),
    }
    let now_str = now.to_rfc3339();
    sqlx::query(
        "UPDATE table_session_join_codes
         SET revoked_at = ?, code_display = NULL
         WHERE establishment_id = ? AND session_id = ? AND revoked_at IS NULL",
    )
    .bind(&now_str)
    .bind(establishment_id)
    .bind(session_id)
    .execute(&mut *tx)
    .await?;
    let new_code = generate_join_code().map_err(|e| AppError::Internal(e.to_owned()))?;
    let code_hash = hash_secret(&new_code);
    sqlx::query(
        "INSERT INTO table_session_join_codes (
            id, establishment_id, session_id, code_hash, code_display, created_at
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(establishment_id)
    .bind(session_id)
    .bind(&code_hash)
    .bind(&new_code)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(new_code)
}

/// Verifies a rotating join code in constant time with per-client lockout, and admits the device.
/// Returns `Ok(raw_participant_token)` on match.
pub async fn verify_and_admit_participant(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    client_key: &str,
    submitted_code: &str,
    display_label: &str,
    now: DateTime<Utc>,
) -> AppResult<String> {
    let normalized = normalize_join_code(submitted_code);
    if normalized.is_empty() {
        return Err(AppError::Forbidden("error.tables_invalid_join_code"));
    }
    let mut tx = begin_immediate(pool).await?;
    let now_str = now.to_rfc3339();

    let locked_until: Option<String> = sqlx::query_scalar(
        "SELECT locked_until FROM table_join_failures WHERE session_id = ? AND client_key = ?",
    )
    .bind(session_id)
    .bind(client_key)
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    if let Some(until_raw) = locked_until
        && let Ok(until) = DateTime::parse_from_rfc3339(&until_raw)
        && until.with_timezone(&Utc) > now
    {
        tx.rollback().await?;
        return Err(AppError::RateLimited);
    }

    let expected_hash: Option<String> = sqlx::query_scalar(
        "SELECT jc.code_hash
         FROM table_session_join_codes jc
         JOIN table_sessions s ON s.id = jc.session_id AND s.establishment_id = jc.establishment_id
         WHERE jc.establishment_id = ? AND jc.session_id = ?
           AND jc.revoked_at IS NULL AND s.state IN ('open', 'bill_requested')",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;

    let matched = expected_hash
        .as_deref()
        .is_some_and(|hash| verify_join_code_hash(&normalized, hash));
    if !matched {
        record_failure(&mut tx, session_id, client_key, now).await?;
        tx.commit().await?;
        return Err(AppError::Forbidden("error.tables_invalid_join_code"));
    }

    sqlx::query("DELETE FROM table_join_failures WHERE session_id = ? AND client_key = ?")
        .bind(session_id)
        .bind(client_key)
        .execute(&mut *tx)
        .await?;

    let mut raw_token = [0u8; 24];
    getrandom::fill(&mut raw_token).map_err(|_| AppError::Internal("rng failed".into()))?;
    let raw_hex = hex::encode(raw_token);
    let token_hash = hash_secret(&raw_hex);
    let label: String = display_label.trim().chars().take(40).collect();

    sqlx::query(
        "INSERT INTO table_session_participants (
            id, establishment_id, session_id, token_hash, display_label, admitted_at
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(establishment_id)
    .bind(session_id)
    .bind(&token_hash)
    .bind(label)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(raw_hex)
}

async fn record_failure(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    session_id: &str,
    client_key: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let existing: Option<(i64, String)> = sqlx::query_as(
        "SELECT failed_count, window_started_at FROM table_join_failures
         WHERE session_id = ? AND client_key = ?",
    )
    .bind(session_id)
    .bind(client_key)
    .fetch_optional(&mut **tx)
    .await?;
    let (count, window_start) = match existing {
        Some((count, start_raw)) => {
            let expired = DateTime::parse_from_rfc3339(&start_raw)
                .map(|d| (now - d.with_timezone(&Utc)).num_minutes() >= JOIN_LOCKOUT_MINUTES)
                .unwrap_or(true);
            if expired {
                (1, now.to_rfc3339())
            } else {
                (count + 1, start_raw)
            }
        }
        None => (1, now.to_rfc3339()),
    };
    let locked_until = (count >= JOIN_LOCKOUT_THRESHOLD)
        .then(|| (now + chrono::Duration::minutes(JOIN_LOCKOUT_MINUTES)).to_rfc3339());
    sqlx::query(
        "INSERT INTO table_join_failures (session_id, client_key, failed_count, window_started_at, locked_until)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(session_id, client_key) DO UPDATE SET
            failed_count = excluded.failed_count,
            window_started_at = excluded.window_started_at,
            locked_until = excluded.locked_until",
    )
    .bind(session_id)
    .bind(client_key)
    .bind(count)
    .bind(&window_start)
    .bind(locked_until)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn find_admitted_participant(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    raw_token: &str,
) -> AppResult<Option<String>> {
    let token_hash = hash_secret(raw_token);
    Ok(sqlx::query_scalar(
        "SELECT id FROM table_session_participants
         WHERE establishment_id = ? AND session_id = ? AND token_hash = ? AND revoked_at IS NULL",
    )
    .bind(establishment_id)
    .bind(session_id)
    .bind(&token_hash)
    .fetch_optional(pool)
    .await?)
}

/// Moves an open session (party) to another active free table atomically.
pub async fn move_party_to_table(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    target_table_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let active_target: Option<i64> = sqlx::query_scalar(
        "SELECT is_active FROM restaurant_tables WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(target_table_id)
    .fetch_optional(&mut *tx)
    .await?;
    if active_target != Some(1) {
        tx.rollback().await?;
        return Err(AppError::Conflict("error.tables_inactive"));
    }
    let res = sqlx::query(
        "UPDATE table_sessions
         SET table_id = ?, version = version + 1, updated_at = ?
         WHERE establishment_id = ? AND id = ? AND state IN ('open', 'bill_requested')",
    )
    .bind(target_table_id)
    .bind(now.to_rfc3339())
    .bind(establishment_id)
    .bind(session_id)
    .execute(&mut *tx)
    .await;
    match res {
        Ok(done) if done.rows_affected() == 1 => {
            tx.commit().await?;
            Ok(())
        }
        Ok(_) => Err(AppError::Conflict("error.tables_session_not_open")),
        Err(err) if err.to_string().contains("UNIQUE") => {
            Err(AppError::Conflict("error.tables_session_already_open"))
        }
        Err(err) => Err(err.into()),
    }
}

pub struct TransitionParams<'a> {
    pub establishment_id: &'a str,
    pub session_id: &'a str,
    pub to_state: TableSessionState,
    pub actor: Actor,
    pub actor_account_id: Option<&'a str>,
    pub reason: &'a str,
    pub bill_total_centavos: i64,
    pub now: DateTime<Utc>,
}

/// Executes a state-machine-checked `table_session` transition atomically with audit log,
/// join-code revocation on terminal states, and `TableBillClosed` outbox event.
pub async fn transition_session(
    pool: &SqlitePool,
    params: TransitionParams<'_>,
) -> AppResult<TableSession> {
    let mut tx = begin_immediate(pool).await?;
    let row = sqlx::query("SELECT * FROM table_sessions WHERE establishment_id = ? AND id = ?")
        .bind(params.establishment_id)
        .bind(params.session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let current = parse_session_row(&row)?;
    let rule = transition(
        Machine::TableSession,
        State::TableSession(current.state),
        State::TableSession(params.to_state),
        params.actor,
    )
    .ok_or(AppError::Conflict("error.tables_invalid_transition"))?;

    let now_str = params.now.to_rfc3339();
    let new_version = current.version + 1;
    let override_reason = (params.to_state == TableSessionState::Closed
        && !params.reason.is_empty())
    .then_some(params.reason);
    let void_reason = (params.to_state == TableSessionState::Voided).then_some(params.reason);

    let updated = sqlx::query(
        "UPDATE table_sessions
         SET state = ?, version = ?, updated_at = ?,
             bill_requested_at = CASE WHEN ? = 'bill_requested' THEN ? ELSE bill_requested_at END,
             closed_at = CASE WHEN ? = 'closed' THEN ? ELSE closed_at END,
             closed_by_account_id = CASE WHEN ? = 'closed' THEN ? ELSE closed_by_account_id END,
             close_override_reason = CASE WHEN ? = 'closed' THEN ? ELSE close_override_reason END,
             voided_at = CASE WHEN ? = 'voided' THEN ? ELSE voided_at END,
             void_reason = CASE WHEN ? = 'voided' THEN ? ELSE void_reason END
         WHERE establishment_id = ? AND id = ? AND version = ?",
    )
    .bind(params.to_state.as_str())
    .bind(new_version)
    .bind(&now_str)
    .bind(params.to_state.as_str())
    .bind(&now_str)
    .bind(params.to_state.as_str())
    .bind(&now_str)
    .bind(params.to_state.as_str())
    .bind(params.actor_account_id)
    .bind(params.to_state.as_str())
    .bind(override_reason)
    .bind(params.to_state.as_str())
    .bind(&now_str)
    .bind(params.to_state.as_str())
    .bind(void_reason)
    .bind(params.establishment_id)
    .bind(params.session_id)
    .bind(current.version)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        tx.rollback().await?;
        return Err(AppError::Conflict("error.tables_invalid_transition"));
    }

    sqlx::query(
        "INSERT INTO table_session_transitions (
            id, establishment_id, session_id, from_state, to_state, version,
            actor_role, actor_account_id, reason, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(params.establishment_id)
    .bind(params.session_id)
    .bind(current.state.as_str())
    .bind(params.to_state.as_str())
    .bind(new_version)
    .bind(params.actor.as_str())
    .bind(params.actor_account_id)
    .bind(params.reason)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;

    if matches!(
        params.to_state,
        TableSessionState::Closed | TableSessionState::Voided
    ) {
        sqlx::query(
            "UPDATE table_session_join_codes SET revoked_at = ?, code_display = NULL
             WHERE establishment_id = ? AND session_id = ? AND revoked_at IS NULL",
        )
        .bind(&now_str)
        .bind(params.establishment_id)
        .bind(params.session_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE table_session_participants SET revoked_at = ?
             WHERE establishment_id = ? AND session_id = ? AND revoked_at IS NULL",
        )
        .bind(&now_str)
        .bind(params.establishment_id)
        .bind(params.session_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE table_waiter_calls SET status = 'resolved', resolved_at = ?
             WHERE establishment_id = ? AND session_id = ? AND status <> 'resolved'",
        )
        .bind(&now_str)
        .bind(params.establishment_id)
        .bind(params.session_id)
        .execute(&mut *tx)
        .await?;
    }

    if rule
        .event
        .and_then(|e| e.implemented())
        .is_some_and(|ev| ev == EventType::TableBillClosed)
    {
        let event = NewEvent::new(
            EventType::TableBillClosed,
            params.establishment_id,
            params.session_id,
            json!({
                "session_id": params.session_id,
                "total_centavos": params.bill_total_centavos,
            }),
        )
        .deduplicated(format!("TableBillClosed:{}", params.session_id));
        domain_events::append(&mut tx, &event).await?;
    }

    let reloaded =
        sqlx::query("SELECT * FROM table_sessions WHERE establishment_id = ? AND id = ?")
            .bind(params.establishment_id)
            .bind(params.session_id)
            .fetch_one(&mut *tx)
            .await?;
    let next = parse_session_row(&reloaded)?;
    tx.commit().await?;
    Ok(next)
}
