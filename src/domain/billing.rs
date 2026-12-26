use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, Utc};

/// Billing cycle of a SaaS subscription. Kept under its historical name for the
/// checkout, onboarding and Google sign-in flows (`?plan=monthly|semiannual|annual`).
/// Prices and discounts come exclusively from the commercial catalog.
pub use crate::domain::commercial::BillingCycle as BillingPlan;

pub const CHECKOUT_MINUTES: u32 = 30;

/// Undiscounted monthly price of the entry offer (QR Menu), from the commercial catalog.
pub fn entry_monthly_price_centavos() -> i64 {
    BillingPlan::Monthly.full_price()
}

pub fn billing_now() -> DateTime<FixedOffset> {
    in_billing_offset(Utc::now())
}

/// Calendar day of `at` in the billing offset, the day coverage periods are written in.
pub fn billing_date(at: DateTime<Utc>) -> NaiveDate {
    in_billing_offset(at).date_naive()
}

/// Last second of `day` in the billing offset, or `None` beyond the dates that can be stored.
pub fn end_of_billing_day(day: NaiveDate) -> Option<DateTime<Utc>> {
    let last_second = NaiveTime::from_hms_opt(23, 59, 59).expect("valid time of day");
    let end = day
        .and_time(last_second)
        .checked_add_signed(Duration::hours(3))?;
    Some(end.and_utc())
}

fn in_billing_offset(at: DateTime<Utc>) -> DateTime<FixedOffset> {
    let offset = FixedOffset::west_opt(3 * 3600).expect("valid billing UTC offset");
    at.with_timezone(&offset)
}
