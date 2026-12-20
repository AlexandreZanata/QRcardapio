//! Referral attribution: once, at sign-up (link cookie or typed code), or later by an
//! administrator for an existing account that has never paid.

use chrono::Utc;
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::domain::account::Email;
use crate::domain::affiliate::{AffiliateCode, AttributionSource, canonical_email_identity};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{
    affiliate_attributions::{self, AdminAttach, AttachOutcome},
    affiliates as queries, find_account_by_email,
};

/// Attributes a newly created account to an active affiliate from the referral link cookie
/// (once, immutably). Enforces anti-self-referral checks (same account ID or canonical email
/// identity). Unknown, inactive or malformed codes are ignored without an error.
pub async fn attribute_new_account(
    pool: &SqlitePool,
    raw_code: Option<&str>,
    new_account_id: &str,
    new_account_email: &str,
) -> AppResult<bool> {
    let code = raw_code.and_then(|raw| AffiliateCode::parse(raw).ok());
    attribute_code(
        pool,
        code,
        new_account_id,
        new_account_email,
        AttributionSource::Link,
    )
    .await
}

/// Sign-up attribution from both sources. The link cookie wins (last click); the code typed
/// in the optional sign-up field is used when there is no cookie, or when the cookie's code no
/// longer accepts referrals. Same rules and the same silence as [`attribute_new_account`]:
/// the caller never learns whether a typed code exists.
pub async fn attribute_signup(
    pool: &SqlitePool,
    cookie_code: Option<&str>,
    typed_code: Option<&str>,
    new_account_id: &str,
    new_account_email: &str,
) -> AppResult<bool> {
    if attribute_new_account(pool, cookie_code, new_account_id, new_account_email).await? {
        return Ok(true);
    }
    let typed = typed_code.and_then(|raw| AffiliateCode::parse_typed(raw).ok());
    attribute_code(
        pool,
        typed,
        new_account_id,
        new_account_email,
        AttributionSource::Code,
    )
    .await
}

async fn attribute_code(
    pool: &SqlitePool,
    code: Option<AffiliateCode>,
    new_account_id: &str,
    new_account_email: &str,
    source: AttributionSource,
) -> AppResult<bool> {
    let Some(code) = code else {
        return Ok(false);
    };
    let Some((aff, aff_email)) =
        queries::find_affiliate_with_email_by_code(pool, code.as_str()).await?
    else {
        return Ok(false);
    };
    if !aff.status.accepts_new_referrals() {
        return Ok(false);
    }
    if aff.account_id == new_account_id
        || canonical_email_identity(&aff_email) == canonical_email_identity(new_account_email)
    {
        return Ok(false);
    }
    let now = Utc::now().to_rfc3339();
    queries::insert_referral(
        pool,
        &Uuid::now_v7().to_string(),
        &aff.id,
        new_account_id,
        source,
        &now,
    )
    .await
}

/// Attaches an existing account, found by e-mail, to an active affiliate. Refused when the
/// account already has a referral, belongs to the affiliate (same account, canonical e-mail
/// identity or a shared establishment) or already has a confirmed payment: commissions are
/// never retroactive. Binds the account's first owned establishment when it has one.
/// Returns the bound establishment id.
pub async fn admin_attach_referral(
    pool: &SqlitePool,
    affiliate_id: &str,
    raw_email: &str,
    admin_account_id: &str,
) -> AppResult<Option<String>> {
    let email = Email::parse(raw_email)?;
    let Some((aff, aff_email)) =
        queries::find_affiliate_with_email_by_id(pool, affiliate_id).await?
    else {
        return Err(AppError::NotFound("error.not_found"));
    };
    let Some(account) = find_account_by_email(pool, email.as_str()).await? else {
        return Err(AppError::NotFound("error.affiliate_account_not_found"));
    };
    if !aff.status.accepts_new_referrals() {
        return Err(AppError::Conflict("error.affiliate_attach_inactive"));
    }
    if aff.account_id == account.id
        || canonical_email_identity(&aff_email) == canonical_email_identity(&account.email)
    {
        return Err(AppError::Conflict("error.affiliate_attach_self"));
    }
    let now = Utc::now().to_rfc3339();
    let referral_id = Uuid::now_v7().to_string();
    let outcome = affiliate_attributions::attach_existing_account(
        pool,
        AdminAttach {
            referral_id: &referral_id,
            affiliate_id: &aff.id,
            affiliate_account_id: &aff.account_id,
            referred_account_id: &account.id,
            admin_account_id,
            now: &now,
        },
    )
    .await?;
    match outcome {
        AttachOutcome::Attached { establishment_id } => Ok(establishment_id),
        AttachOutcome::AlreadyReferred => Err(AppError::Conflict(
            "error.affiliate_attach_already_referred",
        )),
        AttachOutcome::SharesEstablishment => {
            Err(AppError::Conflict("error.affiliate_attach_self"))
        }
        AttachOutcome::HasPayments => {
            Err(AppError::Conflict("error.affiliate_attach_has_payments"))
        }
    }
}
