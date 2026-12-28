-- Expand-only referral bonuses (QR Loyalty) and full establishment data export jobs (QR Core).
-- Additive, idempotent, STRICT, tenant-cascading tables with no ALTER TABLE (ADR-010, ADR-034).

CREATE TABLE IF NOT EXISTS loyalty_referral_settings (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    referrer_points INTEGER NOT NULL DEFAULT 0 CHECK (referrer_points BETWEEN 0 AND 10000),
    referred_points INTEGER NOT NULL DEFAULT 0 CHECK (referred_points BETWEEN 0 AND 10000),
    min_order_centavos INTEGER NOT NULL DEFAULT 0 CHECK (min_order_centavos BETWEEN 0 AND 100000000),
    monthly_limit INTEGER NOT NULL DEFAULT 5 CHECK (monthly_limit BETWEEN 1 AND 100),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS loyalty_referral_codes (
    wallet_id TEXT PRIMARY KEY NOT NULL REFERENCES loyalty_wallets(id) ON DELETE CASCADE,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    code TEXT NOT NULL CHECK (length(code) = 10),
    created_at TEXT NOT NULL,
    UNIQUE (establishment_id, code)
) STRICT;

CREATE TABLE IF NOT EXISTS loyalty_referrals (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    referrer_wallet_id TEXT NOT NULL REFERENCES loyalty_wallets(id) ON DELETE RESTRICT,
    referred_wallet_id TEXT NOT NULL UNIQUE REFERENCES loyalty_wallets(id) ON DELETE RESTRICT,
    attached_order_id TEXT,
    state TEXT NOT NULL CHECK (
        state IN (
            'pending',
            'rewarded',
            'referred_only',
            'unrewarded',
            'below_minimum',
            'not_first',
            'reversed',
            'cancelled'
        )
    ),
    referrer_points INTEGER NOT NULL CHECK (referrer_points BETWEEN 0 AND 10000),
    referred_points INTEGER NOT NULL CHECK (referred_points BETWEEN 0 AND 10000),
    min_order_centavos INTEGER NOT NULL CHECK (min_order_centavos BETWEEN 0 AND 100000000),
    settled_order_id TEXT,
    settled_month TEXT CHECK (settled_month IS NULL OR length(settled_month) = 7),
    referrer_entry_id TEXT REFERENCES loyalty_ledger_entries(id) ON DELETE RESTRICT,
    referred_entry_id TEXT REFERENCES loyalty_ledger_entries(id) ON DELETE RESTRICT,
    created_at TEXT NOT NULL,
    closed_at TEXT,
    CHECK (referrer_wallet_id <> referred_wallet_id),
    CHECK (referrer_points + referred_points > 0)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_referrals_est_created
    ON loyalty_referrals (establishment_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_loyalty_referrals_referrer_month
    ON loyalty_referrals (establishment_id, referrer_wallet_id, state, settled_month);

CREATE UNIQUE INDEX IF NOT EXISTS idx_loyalty_referrals_settled_order
    ON loyalty_referrals (establishment_id, settled_order_id)
    WHERE settled_order_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS data_export_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    requested_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    state TEXT NOT NULL CHECK (
        state IN ('queued', 'running', 'ready', 'failed', 'discarded', 'expired')
    ),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    requested_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER,
    expires_at INTEGER,
    byte_size INTEGER CHECK (byte_size IS NULL OR byte_size >= 0),
    sha256 TEXT CHECK (sha256 IS NULL OR length(sha256) = 64)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_data_export_jobs_est_req
    ON data_export_jobs (establishment_id, requested_at DESC, id);

CREATE INDEX IF NOT EXISTS idx_data_export_jobs_state_req
    ON data_export_jobs (state, requested_at, id);

CREATE UNIQUE INDEX IF NOT EXISTS idx_data_export_jobs_one_active
    ON data_export_jobs (establishment_id)
    WHERE state IN ('queued', 'running');

-- LGPD erasure trigger: keeps rollback to older binaries safe by deleting the erased customer's
-- referral code, cancelling any pending invitation, and discarding running/ready export files
-- that may still contain the erased personal data.
CREATE TRIGGER IF NOT EXISTS referral_and_export_erase_customer_data
AFTER UPDATE OF erased_at ON customers
WHEN NEW.erased_at IS NOT NULL AND OLD.erased_at IS NULL
BEGIN
    DELETE FROM loyalty_referral_codes
    WHERE establishment_id = OLD.establishment_id
      AND wallet_id IN (
          SELECT id FROM loyalty_wallets
          WHERE establishment_id = OLD.establishment_id AND customer_id = OLD.id
      );
    UPDATE loyalty_referrals
    SET state = 'cancelled', closed_at = NEW.erased_at
    WHERE establishment_id = OLD.establishment_id
      AND state = 'pending'
      AND referred_wallet_id IN (
          SELECT id FROM loyalty_wallets
          WHERE establishment_id = OLD.establishment_id AND customer_id = OLD.id
      );
    UPDATE data_export_jobs
    SET state = 'discarded'
    WHERE establishment_id = OLD.establishment_id
      AND state IN ('running', 'ready');
END;
