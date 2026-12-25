-- Expand-only custom domains table (ADR-018, ADR-010).
-- A hostname is exclusive only once verified, so a pending row can never squat somebody else's
-- domain. Tokens are 32-byte CSPRNG values.

CREATE TABLE IF NOT EXISTS custom_domains (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    hostname TEXT NOT NULL CHECK (length(hostname) BETWEEN 4 AND 253),
    verification_token TEXT NOT NULL CHECK (length(verification_token) >= 32),
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'verified', 'revoked')),
    last_check_error TEXT,
    last_checked_at TEXT,
    verified_at TEXT,
    -- First time this platform answered a request for the hostname; required for the canonical URL.
    served_at TEXT,
    revoked_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, hostname)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_custom_domains_verified_hostname
    ON custom_domains (hostname) WHERE status = 'verified';

CREATE INDEX IF NOT EXISTS idx_custom_domains_est
    ON custom_domains (establishment_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_custom_domains_status
    ON custom_domains (status, establishment_id);

-- Custom origin written into the live menu, so a job can correct it when the domain changes.
CREATE TABLE IF NOT EXISTS published_canonical_origins (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    origin TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;
