use chrono::NaiveDate;
use serde_json::json;
use sqlx::types::Json;
use sqlx::{SqliteConnection, SqlitePool};

use super::audit;
use super::establishments::mark_menu_draft_changed;
use super::menu_profiles::show_hours_and_modes_in;
use crate::domain::audit::{AuditAction, AuditScope, NewAuditEntry};
use crate::domain::commerce::business_hours::{CommercialSettings, Schedule, Windows};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

pub async fn load(pool: &SqlitePool, establishment: &str) -> AppResult<Schedule> {
    let mut connection = pool.acquire().await?;
    load_in(&mut connection, establishment).await
}

#[derive(sqlx::FromRow)]
struct ScheduleRow {
    time_zone: Option<String>,
    delivery: Option<bool>,
    pickup: Option<bool>,
    minimum_centavos: Option<i64>,
    acceptance_minutes: Option<i64>,
    paused: Option<bool>,
    paused_until: Option<i64>,
    weekly: Json<Vec<(usize, String)>>,
    exceptions: Json<Vec<(NaiveDate, String)>>,
}

pub(crate) async fn load_in(
    conn: &mut SqliteConnection,
    establishment: &str,
) -> AppResult<Schedule> {
    // The tenant row keeps hours available even before the first settings save.
    let row: ScheduleRow = sqlx::query_as(
        "SELECT s.time_zone, s.delivery, s.pickup, s.minimum_centavos, s.acceptance_minutes,
                s.paused, s.paused_until,
                (SELECT json_group_array(json_array(weekday, windows_json))
                 FROM business_hours WHERE establishment_id = ?1) AS weekly,
                (SELECT json_group_array(json_array(local_date, windows_json))
                 FROM business_hour_exceptions WHERE establishment_id = ?1) AS exceptions
         FROM (SELECT ?1 AS establishment_id) tenant
         LEFT JOIN commercial_settings s USING (establishment_id)",
    )
    .bind(establishment)
    .fetch_one(conn)
    .await?;

    let mut schedule = Schedule::default();
    let settings = &mut schedule.settings;
    if let Some(time_zone) = row.time_zone {
        settings.time_zone = time_zone;
        settings.delivery = row.delivery.unwrap_or(settings.delivery);
        settings.pickup = row.pickup.unwrap_or(settings.pickup);
        settings.minimum_centavos = row.minimum_centavos.unwrap_or(settings.minimum_centavos);
        settings.acceptance_minutes = row
            .acceptance_minutes
            .unwrap_or(settings.acceptance_minutes);
        settings.paused = row.paused.unwrap_or(settings.paused);
        settings.paused_until = row.paused_until;
    }
    let decode = |raw: &str| {
        Windows::validated_from_json(raw)
            .map_err(|_| AppError::Internal("invalid persisted business hours".into()))
    };
    for (day, json) in row.weekly.0 {
        schedule.weekly[day] = decode(&json)?;
    }
    for (date, json) in row.exceptions.0 {
        schedule.exceptions.insert(date, decode(&json)?);
    }
    Ok(schedule)
}

pub async fn save_settings(
    pool: &SqlitePool,
    establishment: &str,
    settings: &CommercialSettings,
) -> AppResult<()> {
    let _ = save_settings_with_scope(pool, AuditScope::system(establishment), settings, "").await?;
    Ok(())
}

/// Saves commercial settings in a transaction. Marks the menu draft when `time_zone` changes with
/// `show_hours` on or when `delivery`/`pickup` changes with `show_service_modes` on.
/// Returns `true` when the menu draft was marked unpublished.
pub async fn save_settings_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    settings: &CommercialSettings,
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let old = load_in(&mut tx, scope.est_id).await?;
    let mut fields = Vec::new();
    if old.settings.time_zone != settings.time_zone {
        fields.push("time_zone");
    }
    if old.settings.delivery != settings.delivery {
        fields.push("delivery");
    }
    if old.settings.pickup != settings.pickup {
        fields.push("pickup");
    }
    if old.settings.minimum_centavos != settings.minimum_centavos {
        fields.push("minimum");
    }
    if old.settings.acceptance_minutes != settings.acceptance_minutes {
        fields.push("acceptance_minutes");
    }
    if fields.is_empty() {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        "INSERT INTO commercial_settings (establishment_id, time_zone, delivery, pickup, minimum_centavos, acceptance_minutes)
         VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(establishment_id) DO UPDATE SET time_zone = excluded.time_zone,
         delivery = excluded.delivery, pickup = excluded.pickup, minimum_centavos = excluded.minimum_centavos,
         acceptance_minutes = excluded.acceptance_minutes",
    )
    .bind(scope.est_id)
    .bind(&settings.time_zone)
    .bind(settings.delivery)
    .bind(settings.pickup)
    .bind(settings.minimum_centavos)
    .bind(settings.acceptance_minutes)
    .execute(&mut *tx)
    .await?;

    let (show_hours, show_modes) = show_hours_and_modes_in(&mut tx, scope.est_id).await?;
    let affects_menu = (show_hours && old.settings.time_zone != settings.time_zone)
        || (show_modes
            && (old.settings.delivery != settings.delivery
                || old.settings.pickup != settings.pickup));
    if affects_menu {
        let stamp = effective_now(now);
        mark_menu_draft_changed(&mut tx, scope.est_id, &stamp).await?;
    }
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::HoursChanged).details(json!({ "fields": fields })),
    )
    .await?;
    tx.commit().await?;
    Ok(affects_menu)
}

pub async fn set_pause(
    pool: &SqlitePool,
    establishment: &str,
    paused: bool,
    until: Option<i64>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO commercial_settings (establishment_id, paused, paused_until) VALUES (?, ?, ?)
         ON CONFLICT(establishment_id) DO UPDATE SET paused = excluded.paused, paused_until = excluded.paused_until",
    ).bind(establishment).bind(paused).bind(until).execute(pool).await?;
    Ok(())
}

pub async fn save_weekly(
    pool: &SqlitePool,
    establishment: &str,
    week: &[Windows; 7],
) -> AppResult<()> {
    let _ = save_weekly_with_scope(pool, AuditScope::system(establishment), week, "").await?;
    Ok(())
}

pub async fn save_weekly_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    week: &[Windows; 7],
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let old = load_in(&mut tx, scope.est_id).await?;
    if old.weekly == *week {
        tx.commit().await?;
        return Ok(false);
    }
    for (weekday, windows) in week.iter().enumerate() {
        let json = encode(windows)?;
        sqlx::query(
            "INSERT INTO business_hours (establishment_id, weekday, windows_json) VALUES (?, ?, ?)
             ON CONFLICT(establishment_id, weekday) DO UPDATE SET windows_json = excluded.windows_json",
        )
        .bind(scope.est_id)
        .bind(weekday as i64)
        .bind(json)
        .execute(&mut *tx)
        .await?;
    }
    let (show_hours, _) = show_hours_and_modes_in(&mut tx, scope.est_id).await?;
    if show_hours {
        let stamp = effective_now(now);
        mark_menu_draft_changed(&mut tx, scope.est_id, &stamp).await?;
    }
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::HoursChanged).details(json!({ "part": "weekly" })),
    )
    .await?;
    tx.commit().await?;
    Ok(show_hours)
}

pub async fn save_exception(
    pool: &SqlitePool,
    establishment: &str,
    date: NaiveDate,
    windows: &Windows,
) -> AppResult<()> {
    let _ = save_exception_with_scope(pool, AuditScope::system(establishment), date, windows, "")
        .await?;
    Ok(())
}

pub async fn save_exception_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    date: NaiveDate,
    windows: &Windows,
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let old = load_in(&mut tx, scope.est_id).await?;
    if old.exceptions.get(&date) == Some(windows) {
        tx.commit().await?;
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO business_hour_exceptions (establishment_id, local_date, windows_json) VALUES (?, ?, ?)
         ON CONFLICT(establishment_id, local_date) DO UPDATE SET windows_json = excluded.windows_json",
    )
    .bind(scope.est_id)
    .bind(date)
    .bind(encode(windows)?)
    .execute(&mut *tx)
    .await?;
    let (show_hours, _) = show_hours_and_modes_in(&mut tx, scope.est_id).await?;
    if show_hours {
        let stamp = effective_now(now);
        mark_menu_draft_changed(&mut tx, scope.est_id, &stamp).await?;
    }
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::HoursChanged).details(json!({ "part": "exception" })),
    )
    .await?;
    tx.commit().await?;
    Ok(show_hours)
}

pub async fn delete_exception(
    pool: &SqlitePool,
    establishment: &str,
    date: NaiveDate,
) -> AppResult<()> {
    let _ = delete_exception_with_scope(pool, AuditScope::system(establishment), date, "").await?;
    Ok(())
}

pub async fn delete_exception_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    date: NaiveDate,
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let res = sqlx::query(
        "DELETE FROM business_hour_exceptions WHERE local_date = ? AND establishment_id = ?",
    )
    .bind(date)
    .bind(scope.est_id)
    .execute(&mut *tx)
    .await?;
    if res.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }
    let (show_hours, _) = show_hours_and_modes_in(&mut tx, scope.est_id).await?;
    if show_hours {
        let stamp = effective_now(now);
        mark_menu_draft_changed(&mut tx, scope.est_id, &stamp).await?;
    }
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::HoursChanged)
            .details(json!({ "part": "exception_removed" })),
    )
    .await?;
    tx.commit().await?;
    Ok(show_hours)
}

fn effective_now(raw: &str) -> std::borrow::Cow<'_, str> {
    if raw.is_empty() {
        std::borrow::Cow::Owned(chrono::Utc::now().to_rfc3339())
    } else {
        std::borrow::Cow::Borrowed(raw)
    }
}

fn encode(windows: &Windows) -> AppResult<String> {
    serde_json::to_string(windows).map_err(|error| AppError::Internal(error.to_string()))
}
