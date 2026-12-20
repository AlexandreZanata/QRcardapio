//! Persistence for QR Tables configuration, tables, opaque QR tokens, and staff roles.

use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::domain::tables::{TableRecord, TableSettings, generate_opaque_token};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
struct SettingsRow {
    establishment_id: String,
    accept_cash: i64,
    accept_card_terminal: i64,
    accept_pix: i64,
    service_fee_bps: i64,
    updated_at: String,
}

impl From<SettingsRow> for TableSettings {
    fn from(r: SettingsRow) -> Self {
        Self {
            establishment_id: r.establishment_id,
            accept_cash: r.accept_cash != 0,
            accept_card_terminal: r.accept_card_terminal != 0,
            accept_pix: r.accept_pix != 0,
            service_fee_bps: r.service_fee_bps,
            updated_at: r.updated_at,
        }
    }
}

pub async fn get_settings_or_default(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<TableSettings> {
    let row: Option<SettingsRow> =
        sqlx::query_as("SELECT * FROM table_settings WHERE establishment_id = ?")
            .bind(establishment_id)
            .fetch_optional(pool)
            .await?;
    Ok(row
        .map(TableSettings::from)
        .unwrap_or_else(|| TableSettings::default_for(establishment_id)))
}

pub async fn save_settings(pool: &SqlitePool, settings: &TableSettings) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO table_settings (
            establishment_id, accept_cash, accept_card_terminal, accept_pix,
            service_fee_bps, updated_at
         ) VALUES (?, ?, ?, ?, ?, datetime('now'))
         ON CONFLICT(establishment_id) DO UPDATE SET
            accept_cash = excluded.accept_cash,
            accept_card_terminal = excluded.accept_card_terminal,
            accept_pix = excluded.accept_pix,
            service_fee_bps = excluded.service_fee_bps,
            updated_at = excluded.updated_at",
    )
    .bind(&settings.establishment_id)
    .bind(i64::from(settings.accept_cash))
    .bind(i64::from(settings.accept_card_terminal))
    .bind(i64::from(settings.accept_pix))
    .bind(settings.service_fee_bps)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_tables(pool: &SqlitePool, establishment_id: &str) -> AppResult<Vec<TableRecord>> {
    let rows = sqlx::query(
        "SELECT t.id, t.establishment_id, t.label, t.area, t.capacity, t.position, t.is_active,
                q.token AS qr_token
         FROM restaurant_tables t
         LEFT JOIN table_qr_tokens q
           ON q.table_id = t.id AND q.establishment_id = t.establishment_id AND q.revoked_at IS NULL
         WHERE t.establishment_id = ?
         ORDER BY t.position ASC, t.label ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| TableRecord {
            id: r.get("id"),
            establishment_id: r.get("establishment_id"),
            label: r.get("label"),
            area: r.get("area"),
            capacity: r.get("capacity"),
            position: r.get("position"),
            is_active: r.get::<i64, _>("is_active") != 0,
            qr_token: r.get("qr_token"),
        })
        .collect())
}

pub async fn get_table(
    pool: &SqlitePool,
    establishment_id: &str,
    table_id: &str,
) -> AppResult<Option<TableRecord>> {
    let row = sqlx::query(
        "SELECT t.id, t.establishment_id, t.label, t.area, t.capacity, t.position, t.is_active,
                q.token AS qr_token
         FROM restaurant_tables t
         LEFT JOIN table_qr_tokens q
           ON q.table_id = t.id AND q.establishment_id = t.establishment_id AND q.revoked_at IS NULL
         WHERE t.establishment_id = ? AND t.id = ?",
    )
    .bind(establishment_id)
    .bind(table_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| TableRecord {
        id: r.get("id"),
        establishment_id: r.get("establishment_id"),
        label: r.get("label"),
        area: r.get("area"),
        capacity: r.get("capacity"),
        position: r.get("position"),
        is_active: r.get::<i64, _>("is_active") != 0,
        qr_token: r.get("qr_token"),
    }))
}

pub async fn create_table(
    pool: &SqlitePool,
    establishment_id: &str,
    label: &str,
    area: &str,
    capacity: i64,
    position: i64,
) -> AppResult<TableRecord> {
    let id = Uuid::now_v7().to_string();
    let token_id = Uuid::now_v7().to_string();
    let token = generate_opaque_token().map_err(|e| AppError::Internal(e.to_owned()))?;
    let mut tx = begin_immediate(pool).await?;
    let res = sqlx::query(
        "INSERT INTO restaurant_tables (
            id, establishment_id, label, area, capacity, position, is_active, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, 1, datetime('now'), datetime('now'))",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(label)
    .bind(area)
    .bind(capacity)
    .bind(position)
    .execute(&mut *tx)
    .await;
    if let Err(err) = res {
        if err.to_string().contains("UNIQUE") {
            return Err(AppError::Conflict("error.tables_label_taken"));
        }
        return Err(err.into());
    }
    sqlx::query(
        "INSERT INTO table_qr_tokens (id, establishment_id, table_id, token, created_at)
         VALUES (?, ?, ?, ?, datetime('now'))",
    )
    .bind(&token_id)
    .bind(establishment_id)
    .bind(&id)
    .bind(&token)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(TableRecord {
        id,
        establishment_id: establishment_id.to_owned(),
        label: label.to_owned(),
        area: area.to_owned(),
        capacity,
        position,
        is_active: true,
        qr_token: Some(token),
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn update_table(
    pool: &SqlitePool,
    establishment_id: &str,
    table_id: &str,
    label: &str,
    area: &str,
    capacity: i64,
    position: i64,
    is_active: bool,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE restaurant_tables
         SET label = ?, area = ?, capacity = ?, position = ?, is_active = ?, updated_at = datetime('now')
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(label)
    .bind(area)
    .bind(capacity)
    .bind(position)
    .bind(i64::from(is_active))
    .bind(establishment_id)
    .bind(table_id)
    .execute(pool)
    .await;
    match res {
        Ok(done) => Ok(done.rows_affected() == 1),
        Err(err) if err.to_string().contains("UNIQUE") => {
            Err(AppError::Conflict("error.tables_label_taken"))
        }
        Err(err) => Err(err.into()),
    }
}

/// Revokes the active QR token of a table and issues a brand-new opaque token.
pub async fn reissue_qr_token(
    pool: &SqlitePool,
    establishment_id: &str,
    table_id: &str,
) -> AppResult<Option<String>> {
    let mut tx = begin_immediate(pool).await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM restaurant_tables WHERE establishment_id = ? AND id = ?)",
    )
    .bind(establishment_id)
    .bind(table_id)
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        tx.rollback().await?;
        return Ok(None);
    }
    sqlx::query(
        "UPDATE table_qr_tokens SET revoked_at = datetime('now')
         WHERE establishment_id = ? AND table_id = ? AND revoked_at IS NULL",
    )
    .bind(establishment_id)
    .bind(table_id)
    .execute(&mut *tx)
    .await?;
    let token_id = Uuid::now_v7().to_string();
    let token = generate_opaque_token().map_err(|e| AppError::Internal(e.to_owned()))?;
    sqlx::query(
        "INSERT INTO table_qr_tokens (id, establishment_id, table_id, token, created_at)
         VALUES (?, ?, ?, ?, datetime('now'))",
    )
    .bind(&token_id)
    .bind(establishment_id)
    .bind(table_id)
    .bind(&token)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(token))
}

#[derive(Debug, Clone)]
pub struct ResolvedTableToken {
    pub establishment_id: String,
    pub establishment_name: String,
    pub establishment_slug: String,
    pub is_menu_published: bool,
    pub table_id: String,
    pub table_label: String,
    pub is_active: bool,
}

/// Resolves an active public `/t/{table_token}` QR Code without leaking revoked tokens.
pub async fn resolve_active_token(
    pool: &SqlitePool,
    token: &str,
) -> AppResult<Option<ResolvedTableToken>> {
    let row = sqlx::query(
        "SELECT q.establishment_id, e.name AS est_name, e.slug AS est_slug,
                e.is_published, t.id AS table_id, t.label AS table_label, t.is_active
         FROM table_qr_tokens q
         JOIN restaurant_tables t ON t.id = q.table_id AND t.establishment_id = q.establishment_id
         JOIN establishments e ON e.id = q.establishment_id
         WHERE q.token = ? AND q.revoked_at IS NULL",
    )
    .bind(token)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| ResolvedTableToken {
        establishment_id: r.get("establishment_id"),
        establishment_name: r.get("est_name"),
        establishment_slug: r.get("est_slug"),
        is_menu_published: r.get::<i64, _>("is_published") != 0,
        table_id: r.get("table_id"),
        table_label: r.get("table_label"),
        is_active: r.get::<i64, _>("is_active") != 0,
    }))
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StaffMemberRow {
    pub account_id: String,
    pub email: String,
    pub member_role: String,
}

pub async fn list_staff(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<StaffMemberRow>> {
    Ok(sqlx::query_as(
        "SELECT r.account_id, a.email, r.member_role
         FROM establishment_member_roles r
         JOIN accounts a ON a.id = r.account_id
         WHERE r.establishment_id = ? AND r.member_role IN ('waiter', 'cashier')
         ORDER BY r.member_role, a.email",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn assign_staff_role(
    pool: &SqlitePool,
    establishment_id: &str,
    email: &str,
    role: &str,
) -> AppResult<bool> {
    if !matches!(role, "waiter" | "cashier") {
        return Err(AppError::Validation("error.tables_invalid_staff_role"));
    }
    let account_id: Option<String> =
        sqlx::query_scalar("SELECT id FROM accounts WHERE lower(email) = lower(?)")
            .bind(email.trim())
            .fetch_optional(pool)
            .await?;
    let Some(account_id) = account_id else {
        return Ok(false);
    };
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, ?, datetime('now'))
         ON CONFLICT(establishment_id, account_id) DO UPDATE SET member_role = excluded.member_role",
    )
    .bind(establishment_id)
    .bind(&account_id)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(true)
}

pub async fn remove_staff_role(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "DELETE FROM establishment_member_roles
         WHERE establishment_id = ? AND account_id = ? AND member_role IN ('waiter', 'cashier')",
    )
    .bind(establishment_id)
    .bind(account_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}
