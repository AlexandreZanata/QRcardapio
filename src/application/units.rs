//! Multi-unit management use cases (ADR-019): switch, consolidated overview, add unit, copy menu.

use chrono::{Duration, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::establishments::CreateEstablishmentInput;
use crate::domain::establishment::{
    AccentColor, Establishment, Slug, sanitize_optional_text, validate_non_empty_name,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::session_units;
pub use crate::infrastructure::database::queries::session_units::ActiveUnit;
use crate::infrastructure::database::queries::units::{self as queries, UnitSummaryRow};
use crate::infrastructure::database::queries::units_copy::{MenuCopy, copy_menu_between_units};
use crate::infrastructure::security::generate_token_32;

/// Active unit of the session. When access to the recorded unit was lost, the record is dropped
/// and the CSRF token rotated, so the caller must send the browser to a fresh page.
pub async fn active_unit(
    pool: &SqlitePool,
    session_id: &str,
    account_id: &str,
) -> AppResult<ActiveUnit> {
    let now = Utc::now().to_rfc3339();
    let unit = session_units::find_active_unit(pool, session_id, account_id, &now).await?;
    if matches!(unit, ActiveUnit::Lost) {
        session_units::forget_lost_unit(pool, session_id, account_id, &generate_token_32()?)
            .await?;
    }
    Ok(unit)
}

pub async fn list_units(pool: &SqlitePool, account_id: &str) -> AppResult<Vec<UnitSummaryRow>> {
    queries::list_unit_summaries_for_account(pool, account_id).await
}

pub async fn switch_unit(
    pool: &SqlitePool,
    session_id: &str,
    account_id: &str,
    establishment_id: &str,
) -> AppResult<()> {
    let est_id = establishment_id.trim();
    if est_id.is_empty() {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let now = Utc::now().to_rfc3339();
    let csrf_token = generate_token_32()?;
    session_units::set_active_unit(pool, session_id, account_id, est_id, &csrf_token, &now)
        .await?
        .ok_or(AppError::Forbidden("error.permission_denied"))?;
    Ok(())
}

pub async fn add_unit(
    pool: &SqlitePool,
    session_id: &str,
    account_id: &str,
    input: CreateEstablishmentInput<'_>,
) -> AppResult<Establishment> {
    let name = validate_non_empty_name(input.name, 100)?;
    let automatic = input.slug.trim().is_empty();
    let slug = if automatic {
        Slug::from_name(&name)
    } else {
        Slug::from_input(input.slug)?
    };
    let alternatives = (0..if automatic { 8 } else { 0 }).map(|_| {
        let random = Uuid::new_v4().into_bytes();
        slug.with_short_code([random[0], random[1], random[2], random[3]])
            .into_string()
    });
    let color = AccentColor::parse(if input.accent_color.trim().is_empty() {
        AccentColor::DEFAULT_HEX
    } else {
        input.accent_color
    })?;
    let description = sanitize_optional_text(input.description, 280);
    let now = Utc::now().to_rfc3339();
    let est = Establishment {
        id: Uuid::now_v7().to_string(),
        slug: slug.as_str().to_string(),
        name,
        description,
        description_en: String::new(),
        description_es: String::new(),
        accent_color: color.as_str().to_string(),
        logo_asset_id: None,
        google_maps_url: None,
        google_review_url: None,
        is_published: false,
        published_version: 0,
        has_unpublished_changes: true,
        last_published_at: None,
        created_at: now.clone(),
        updated_at: now,
    };
    let csrf_token = generate_token_32()?;
    queries::create_additional_unit(pool, est, account_id, session_id, &csrf_token, alternatives)
        .await
}

/// Copies a menu once per rendered form: repeating the same submission succeeds without copying.
pub async fn copy_menu(
    pool: &SqlitePool,
    source_establishment_id: &str,
    target_establishment_id: &str,
    account_id: &str,
    idempotency_key: &str,
) -> AppResult<bool> {
    let key = Uuid::parse_str(idempotency_key.trim())
        .map_err(|_| AppError::Validation("error.invalid_csrf"))?
        .to_string();
    let now = Utc::now();
    copy_menu_between_units(
        pool,
        MenuCopy {
            source_est_id: source_establishment_id.trim(),
            target_est_id: target_establishment_id.trim(),
            account_id,
            idempotency_key: &key,
            now: &now.to_rfc3339(),
            keys_expired_before: &(now - Duration::days(1)).to_rfc3339(),
        },
    )
    .await
}
