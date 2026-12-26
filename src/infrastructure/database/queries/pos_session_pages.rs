//! Pages of cash sessions for the counter.

use sqlx::SqlitePool;

use super::pos_sessions::{PosCashSession, select_session};
use crate::error::AppResult;

/// Closed sessions in one page.
const PAGE_SIZE: i64 = 12;

pub struct SessionPage {
    pub rows: Vec<PosCashSession>,
    pub current: i64,
    pub pages: i64,
}

/// Closed sessions, latest first. The first page starts with every one that still has something
/// to finish, whatever its age: the ones not closed, and the closed ones with a sale in progress.
pub async fn list_page(
    pool: &SqlitePool,
    establishment_id: &str,
    requested_page: i64,
) -> AppResult<SessionPage> {
    let mut tx = pool.begin().await?;
    let closed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pos_cash_sessions WHERE establishment_id = ? AND state = 'closed'",
    )
    .bind(establishment_id)
    .fetch_one(&mut *tx)
    .await?;
    let pages = (1 + closed.saturating_sub(1) / PAGE_SIZE).max(1);
    let current = requested_page.clamp(1, pages);
    let rows = sqlx::query_as(concat!(
        "WITH unfinished AS (
             SELECT ps.cash_session_id FROM orders o
             JOIN pos_sales ps ON ps.establishment_id = o.establishment_id AND ps.order_id = o.id
             WHERE o.establishment_id = ?1
               AND o.state IN ('placed', 'accepted', 'preparing', 'ready')
         ) ",
        select_session!(),
        " WHERE s.establishment_id = ?1
            AND (s.id IN (
                SELECT id FROM pos_cash_sessions
                WHERE establishment_id = ?1 AND state = 'closed'
                ORDER BY opened_at DESC, id DESC LIMIT ?2 OFFSET ?3
            ) OR (?3 = 0 AND (s.state <> 'closed' OR s.id IN unfinished)))
          ORDER BY CASE WHEN s.state = 'open' THEN 0 WHEN s.state = 'counting' THEN 1
                        WHEN ?3 = 0 AND s.id IN unfinished THEN 2 ELSE 3 END,
                   s.opened_at DESC, s.id DESC"
    ))
    .bind(establishment_id)
    .bind(PAGE_SIZE)
    .bind((current - 1) * PAGE_SIZE)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(SessionPage {
        rows,
        current,
        pages,
    })
}
