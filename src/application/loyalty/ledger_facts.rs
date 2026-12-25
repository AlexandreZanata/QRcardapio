//! Read port for modules that report on points.

use sqlx::{Sqlite, Transaction};

use crate::error::AppResult;
use crate::infrastructure::database::queries::loyalty_ledger;

/// Whether an entry granted points. Reversing any other entry gives points back to the
/// customer instead. `None` when the establishment has no such entry.
pub async fn is_credit_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    entry_id: &str,
) -> AppResult<Option<bool>> {
    let entry = loyalty_ledger::get_entry(&mut **tx, establishment_id, entry_id).await?;
    Ok(entry.map(|entry| entry.points > 0))
}
