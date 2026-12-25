use sqlx::{Sqlite, Transaction};

use crate::domain::analytics::Bucket;
use crate::error::AppResult;

/// Establishment and time zone behind a published slug.
pub async fn tenant_by_slug_in(
    tx: &mut Transaction<'_, Sqlite>,
    slug: &str,
) -> AppResult<Option<(String, Option<String>)>> {
    Ok(sqlx::query_as(
        "SELECT e.id, s.time_zone FROM establishments e
         LEFT JOIN commercial_settings s ON s.establishment_id = e.id
         WHERE e.slug = ?",
    )
    .bind(slug)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn add_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    bucket: Bucket,
    views: i64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_menu_views (establishment_id, local_date, hour, views)
         VALUES (?, ?, ?, ?)
         ON CONFLICT (establishment_id, local_date, hour) DO UPDATE SET
            views = views + excluded.views",
    )
    .bind(establishment_id)
    .bind(bucket.date)
    .bind(bucket.hour)
    .bind(views)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
