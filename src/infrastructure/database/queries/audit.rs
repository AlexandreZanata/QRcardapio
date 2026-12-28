//! SQLite queries for the per-establishment audit log (`establishment_audit_entries`).

use chrono::Utc;
use serde_json::json;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection, SqlitePool};
use uuid::Uuid;

use crate::domain::audit::{
    AUDIT_PAGE_SIZE, AUDIT_PRUNE_BATCH, AUDIT_RETENTION_DAYS, AuditAction, AuditCursor, AuditScope,
    NewAuditEntry,
};
use crate::error::AppResult;

/// Appends one audit entry inside the caller's transaction. Does nothing when `scope.actor` is `None`.
pub(crate) async fn append_in(
    conn: &mut SqliteConnection,
    scope: AuditScope<'_>,
    entry: NewAuditEntry<'_>,
) -> AppResult<()> {
    let Some(actor) = scope.actor else {
        return Ok(());
    };
    append_at_ms_in(
        conn,
        scope.est_id,
        actor.kind.as_str(),
        actor.account_id,
        entry,
        Utc::now().timestamp_millis(),
    )
    .await
}

/// Variant with an explicit timestamp in milliseconds (used by tests and callers capturing one `now`).
pub async fn append_at_ms_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    actor_kind: &str,
    actor_account_id: Option<&str>,
    entry: NewAuditEntry<'_>,
    created_at_ms: i64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO establishment_audit_entries (
            id, establishment_id, actor_kind, actor_account_id, action,
            subject_kind, subject_id, subject_name, old_centavos, new_centavos,
            quantity, details_json, created_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(actor_kind)
    .bind(actor_account_id)
    .bind(entry.action.as_str())
    .bind(entry.subject_kind)
    .bind(entry.subject_id)
    .bind(entry.subject_name)
    .bind(entry.old_centavos)
    .bind(entry.new_centavos)
    .bind(entry.quantity)
    .bind(entry.details_json)
    .bind(created_at_ms)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) struct ProductDiff<'a> {
    pub subject_kind: &'a str,
    pub subject_id: &'a str,
    pub old_price: i64,
    pub new_price: i64,
    pub old_available: bool,
    pub new_available: bool,
}

/// Records price and/or availability changes for a product when either value actually changed.
pub(super) async fn append_product_diff_in(
    conn: &mut SqliteConnection,
    scope: AuditScope<'_>,
    diff: ProductDiff<'_>,
) -> AppResult<()> {
    if scope.actor.is_none() {
        return Ok(());
    }
    if diff.old_price != diff.new_price {
        append_in(
            conn,
            scope,
            NewAuditEntry::new(AuditAction::ProductPrice)
                .subject(diff.subject_kind, diff.subject_id)
                .prices(diff.old_price, diff.new_price),
        )
        .await?;
    }
    if diff.old_available != diff.new_available {
        append_in(
            conn,
            scope,
            NewAuditEntry::new(AuditAction::ProductAvailability)
                .subject(diff.subject_kind, diff.subject_id)
                .details(json!({ "available": diff.new_available })),
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn append_created_in(
    conn: &mut SqliteConnection,
    scope: AuditScope<'_>,
    subject_kind: &str,
    subject_id: &str,
) -> AppResult<()> {
    let action = if subject_kind == "category" {
        AuditAction::CategoryCreated
    } else {
        AuditAction::ProductCreated
    };
    append_in(
        conn,
        scope,
        NewAuditEntry::new(action).subject(subject_kind, subject_id),
    )
    .await
}

pub(super) async fn append_removed_in(
    conn: &mut SqliteConnection,
    scope: AuditScope<'_>,
    subject_kind: &str,
    subject_id: &str,
    name: &str,
    quantity: Option<i64>,
) -> AppResult<()> {
    let action = if subject_kind == "category" {
        AuditAction::CategoryRemoved
    } else {
        AuditAction::ProductRemoved
    };
    let mut entry = NewAuditEntry::new(action)
        .subject(subject_kind, subject_id)
        .removed_name(name);
    if let Some(qty) = quantity {
        entry = entry.quantity(qty);
    }
    append_in(conn, scope, entry).await
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuditEntryRow {
    pub id: String,
    pub actor_kind: String,
    pub actor_account_id: Option<String>,
    pub actor_email: Option<String>,
    pub actor_label: Option<String>,
    pub action: String,
    pub subject_kind: Option<String>,
    pub subject_id: Option<String>,
    pub subject_name: Option<String>,
    pub resolved_product_name: Option<String>,
    pub resolved_category_name: Option<String>,
    pub resolved_variation_name: Option<String>,
    pub resolved_group_name: Option<String>,
    pub resolved_option_name: Option<String>,
    pub resolved_member_email: Option<String>,
    pub resolved_member_label: Option<String>,
    pub old_centavos: Option<i64>,
    pub new_centavos: Option<i64>,
    pub quantity: Option<i64>,
    pub details_json: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuditActorOption {
    pub account_id: String,
    pub email: String,
    pub label: Option<String>,
}

pub struct AuditQuery<'a> {
    pub action: Option<AuditAction>,
    pub actor_account_id: Option<&'a str>,
    pub cursor: Option<&'a AuditCursor>,
    pub cutoff_ms: i64,
}

/// One page of the history. The accounts are joined without asking for a membership of today: the
/// rows belong to this establishment, and a person who left keeps the name that the owner knows.
pub async fn list_page(
    pool: &SqlitePool,
    est_id: &str,
    query: &AuditQuery<'_>,
) -> AppResult<(Vec<AuditEntryRow>, Option<AuditCursor>)> {
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT e.id, e.actor_kind, e.actor_account_id,
                a.email AS actor_email,
                (SELECT NULLIF(TRIM(i.label), '') FROM member_invitations i
                 WHERE i.establishment_id = e.establishment_id
                   AND i.accepted_by_account_id = e.actor_account_id
                   AND i.accepted_at IS NOT NULL
                 ORDER BY i.accepted_at DESC LIMIT 1) AS actor_label,
                e.action, e.subject_kind, e.subject_id, e.subject_name,
                COALESCE(p.name, vp.name) AS resolved_product_name,
                c.name AS resolved_category_name,
                v.name AS resolved_variation_name,
                g.name AS resolved_group_name,
                o.name AS resolved_option_name,
                ma.email AS resolved_member_email,
                (SELECT NULLIF(TRIM(mi.label), '') FROM member_invitations mi
                 WHERE mi.establishment_id = e.establishment_id
                   AND mi.accepted_by_account_id = e.subject_id
                   AND mi.accepted_at IS NOT NULL
                 ORDER BY mi.accepted_at DESC LIMIT 1) AS resolved_member_label,
                e.old_centavos, e.new_centavos, e.quantity, e.details_json, e.created_at_ms
         FROM establishment_audit_entries e
         LEFT JOIN accounts a ON a.id = e.actor_account_id
         LEFT JOIN products p
           ON e.subject_kind = 'product' AND p.id = e.subject_id AND p.establishment_id = e.establishment_id
         LEFT JOIN categories c
           ON e.subject_kind = 'category' AND c.id = e.subject_id AND c.establishment_id = e.establishment_id
         LEFT JOIN product_variations v
           ON e.subject_kind = 'variation' AND v.id = e.subject_id AND v.establishment_id = e.establishment_id
         LEFT JOIN products vp
           ON vp.id = v.product_id AND vp.establishment_id = v.establishment_id
         LEFT JOIN addon_options o
           ON e.subject_kind = 'addon_option' AND o.id = e.subject_id AND o.establishment_id = e.establishment_id
         LEFT JOIN addon_groups g
           ON g.id = o.group_id AND g.establishment_id = o.establishment_id
         LEFT JOIN accounts ma
           ON e.subject_kind = 'member' AND ma.id = e.subject_id
         WHERE e.establishment_id = ",
    );
    qb.push_bind(est_id);
    qb.push(" AND e.created_at_ms >= ");
    qb.push_bind(query.cutoff_ms);
    if let Some(action) = query.action {
        qb.push(" AND e.action = ");
        qb.push_bind(action.as_str());
    }
    if let Some(actor_id) = query.actor_account_id {
        qb.push(" AND e.actor_account_id = ");
        qb.push_bind(actor_id);
    }
    if let Some(cursor) = query.cursor {
        qb.push(" AND (e.created_at_ms < ");
        qb.push_bind(cursor.created_at_ms);
        qb.push(" OR (e.created_at_ms = ");
        qb.push_bind(cursor.created_at_ms);
        qb.push(" AND e.id < ");
        qb.push_bind(cursor.id.as_str());
        qb.push("))");
    }
    qb.push(" ORDER BY e.created_at_ms DESC, e.id DESC LIMIT ");
    qb.push_bind((AUDIT_PAGE_SIZE + 1) as i64);

    let mut rows: Vec<AuditEntryRow> = qb.build_query_as().fetch_all(pool).await?;
    let next_cursor = if rows.len() > AUDIT_PAGE_SIZE {
        rows.truncate(AUDIT_PAGE_SIZE);
        rows.last().map(|last| AuditCursor {
            created_at_ms: last.created_at_ms,
            id: last.id.clone(),
        })
    } else {
        None
    };
    Ok((rows, next_cursor))
}

/// Accounts that have appeared in this establishment's recent audit log (for the person filter).
/// Strictly scoped to `est_id`.
pub async fn list_actors(
    pool: &SqlitePool,
    est_id: &str,
    cutoff_ms: i64,
) -> AppResult<Vec<AuditActorOption>> {
    Ok(sqlx::query_as(
        "SELECT DISTINCT a.id AS account_id, a.email,
                (SELECT NULLIF(TRIM(i.label), '') FROM member_invitations i
                 WHERE i.establishment_id = ?1
                   AND i.accepted_by_account_id = a.id
                   AND i.accepted_at IS NOT NULL
                 ORDER BY i.accepted_at DESC LIMIT 1) AS label
         FROM establishment_audit_entries e
         INNER JOIN accounts a ON a.id = e.actor_account_id
         WHERE e.establishment_id = ?1
           AND e.created_at_ms >= ?2
           AND e.actor_account_id IS NOT NULL
         ORDER BY a.email ASC",
    )
    .bind(est_id)
    .bind(cutoff_ms)
    .fetch_all(pool)
    .await?)
}

/// Returns whether `account_id` has any recent audit entry in `est_id`.
pub async fn actor_exists_for_est(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    cutoff_ms: i64,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM establishment_audit_entries
             WHERE establishment_id = ?1 AND actor_account_id = ?2 AND created_at_ms >= ?3
         )",
    )
    .bind(est_id)
    .bind(account_id)
    .bind(cutoff_ms)
    .fetch_one(pool)
    .await?)
}

pub fn retention_cutoff_ms(now_ms: i64) -> i64 {
    now_ms.saturating_sub(AUDIT_RETENTION_DAYS * 86_400 * 1000)
}

/// Deletes up to `AUDIT_PRUNE_BATCH` entries older than 180 days.
pub async fn prune_expired(pool: &SqlitePool, now_ms: i64) -> AppResult<u64> {
    let cutoff = retention_cutoff_ms(now_ms);
    let res = sqlx::query(
        "DELETE FROM establishment_audit_entries
         WHERE id IN (
             SELECT id FROM establishment_audit_entries
             WHERE created_at_ms < ?1
             ORDER BY created_at_ms ASC
             LIMIT ?2
         )",
    )
    .bind(cutoff)
    .bind(AUDIT_PRUNE_BATCH)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
