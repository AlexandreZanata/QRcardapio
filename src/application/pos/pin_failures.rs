//! Wrong PINs: the 15 minute lock of an operator and the daily limit of a signed-in account.

use chrono::{DateTime, Duration, Utc};
use sqlx::{Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::domain::billing::billing_date;
use crate::domain::pos::pin::{
    MAX_DAILY_PIN_FAILURES, MAX_PIN_ATTEMPTS, OperatorEventKind, PIN_LOCK_MINUTES,
    parse_utc_timestamp,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::pos_pin_daily_failures;
use crate::infrastructure::database::queries::pos_pins::{self, PosOperatorPin};

/// Who types the PIN of whom.
#[derive(Clone, Copy)]
pub(super) struct PinAttempt<'a> {
    pub establishment_id: &'a str,
    pub operator_id: &'a str,
    pub signed_in_account_id: &'a str,
}

impl PinAttempt<'_> {
    /// Slow guessing never reaches the 15 minute lock, so a day has a limit of its own. It holds for
    /// one signed-in account: nobody can lock an operator out of the other terminals with it.
    pub async fn ensure_below_daily_limit<'e>(
        &self,
        executor: impl SqliteExecutor<'e>,
        now: DateTime<Utc>,
    ) -> AppResult<()> {
        let failures = pos_pin_daily_failures::count(
            executor,
            self.establishment_id,
            self.operator_id,
            self.signed_in_account_id,
            &billing_date(now).to_string(),
        )
        .await?;
        if failures >= MAX_DAILY_PIN_FAILURES {
            return Err(AppError::Conflict("pos.error.pin_day_limit"));
        }
        Ok(())
    }

    /// Counts a wrong PIN and returns the error to show once the caller committed.
    pub async fn record_failure_in(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        pin: PosOperatorPin,
        now: DateTime<Utc>,
    ) -> AppResult<AppError> {
        let now_str = now.to_rfc3339();
        let window_is_over = pin.locked_until.is_some()
            || pin.failed_attempts >= MAX_PIN_ATTEMPTS
            || pin
                .first_failed_at
                .as_deref()
                .and_then(parse_utc_timestamp)
                .is_none_or(|first| {
                    now.signed_duration_since(first) >= Duration::minutes(PIN_LOCK_MINUTES)
                });
        let (attempts, first_failed_at) = if window_is_over {
            (1, now_str.clone())
        } else {
            (
                pin.failed_attempts + 1,
                pin.first_failed_at.unwrap_or_else(|| now_str.clone()),
            )
        };
        let locked_until = (attempts >= MAX_PIN_ATTEMPTS)
            .then(|| (now + Duration::minutes(PIN_LOCK_MINUTES)).to_rfc3339());
        pos_pins::update_failures_in(
            tx,
            self.establishment_id,
            self.operator_id,
            attempts,
            Some(&first_failed_at),
            locked_until.as_deref(),
            &now_str,
        )
        .await?;
        let today = pos_pin_daily_failures::add_in(
            tx,
            self.establishment_id,
            self.operator_id,
            self.signed_in_account_id,
            &billing_date(now).to_string(),
        )
        .await?;
        let day_is_over = today >= MAX_DAILY_PIN_FAILURES;
        if day_is_over || locked_until.is_some() {
            pos_pins::append_event_in(
                tx,
                &Uuid::now_v7().to_string(),
                self.establishment_id,
                self.operator_id,
                OperatorEventKind::Blocked.as_str(),
                self.signed_in_account_id,
                &now_str,
            )
            .await?;
        }
        Ok(if day_is_over {
            AppError::Conflict("pos.error.pin_day_limit")
        } else if locked_until.is_some() {
            AppError::Conflict("pos.error.pin_locked")
        } else {
            AppError::Validation("pos.error.pin_wrong")
        })
    }
}
