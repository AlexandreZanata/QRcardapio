-- How each affiliate referral was attributed (expand phase, ADR-010).
-- Idempotent and additive: a side table keyed by referral, no ALTER TABLE. Referrals created
-- before this migration have no row and are read as attributed by the referral link cookie.
--   link  = `qr_ref` cookie set by /r/{code} or ?ref= at sign-up
--   code  = referral code typed in the optional sign-up field (no cookie)
--   admin = existing account attached manually by an administrator (audit: who and when)
CREATE TABLE IF NOT EXISTS affiliate_referral_attributions (
    referral_id TEXT PRIMARY KEY NOT NULL REFERENCES affiliate_referrals(id) ON DELETE CASCADE,
    source TEXT NOT NULL CHECK (source IN ('link', 'code', 'admin')),
    attributed_by_account_id TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL
) WITHOUT ROWID;
