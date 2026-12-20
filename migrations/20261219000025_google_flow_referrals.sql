-- Referral code typed on /register before "Continue with Google" (expand phase, ADR-010).
-- Idempotent and additive: a side table keyed by the pending flow, no ALTER TABLE. The row
-- lives and dies with its `google_oauth_flows` row (single use, ten minutes). The code is only
-- normalized here; whether an affiliate owns it is checked at the callback, so starting the
-- flow never reveals whether a code exists.
CREATE TABLE IF NOT EXISTS google_oauth_flow_referrals (
    state_hash TEXT PRIMARY KEY NOT NULL REFERENCES google_oauth_flows(state_hash) ON DELETE CASCADE,
    referral_code TEXT NOT NULL CHECK (length(referral_code) BETWEEN 3 AND 32)
) WITHOUT ROWID;
