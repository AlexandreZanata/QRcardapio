-- QR Connect (Phase 11) expand-only foundation (ADR-010, ADR-017).
-- IdempotencyRecord table is intentionally deferred until the first non-GET /api/v1/* route.

CREATE TABLE IF NOT EXISTS connect_credentials (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    label TEXT NOT NULL CHECK(length(trim(label)) BETWEEN 1 AND 80),
    prefix TEXT NOT NULL UNIQUE CHECK(length(prefix) = 16),
    secret_hash TEXT NOT NULL UNIQUE CHECK(length(secret_hash) = 64),
    last4 TEXT NOT NULL CHECK(length(last4) = 4),
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    expires_at TEXT,
    revoked_at TEXT,
    revoked_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    last_used_at TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_credentials_est
    ON connect_credentials(establishment_id, created_at DESC);

CREATE TRIGGER IF NOT EXISTS trg_connect_revoke_on_member_delete
AFTER DELETE ON establishment_members
BEGIN
    UPDATE connect_credentials
    SET revoked_at = COALESCE(revoked_at, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
    WHERE establishment_id = OLD.establishment_id
      AND created_by = OLD.account_id
      AND revoked_at IS NULL;
END;

CREATE TABLE IF NOT EXISTS connect_credential_scopes (
    credential_id TEXT NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK(scope IN ('catalog.read', 'orders.read', 'payments.read')),
    PRIMARY KEY (credential_id, scope),
    FOREIGN KEY (credential_id, establishment_id)
        REFERENCES connect_credentials(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_scopes_est
    ON connect_credential_scopes(establishment_id, credential_id);

CREATE TABLE IF NOT EXISTS connect_webhook_endpoints (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    label TEXT NOT NULL CHECK(length(trim(label)) BETWEEN 1 AND 80),
    url TEXT NOT NULL CHECK(length(url) BETWEEN 9 AND 2048),
    event_types_json TEXT NOT NULL,
    secret_version INTEGER NOT NULL DEFAULT 1 CHECK(secret_version >= 1),
    previous_secret_version INTEGER,
    previous_secret_expires_at_ms INTEGER,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0, 1)),
    disabled_reason TEXT CHECK(disabled_reason IS NULL OR disabled_reason IN ('manual', 'repeated_failures')),
    consecutive_failures INTEGER NOT NULL DEFAULT 0 CHECK(consecutive_failures >= 0),
    last_delivery_at TEXT,
    last_status_code INTEGER,
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_webhooks_est
    ON connect_webhook_endpoints(establishment_id, created_at DESC);

CREATE TABLE IF NOT EXISTS connect_webhook_deliveries (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    endpoint_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    event_seq INTEGER NOT NULL,
    event_type TEXT NOT NULL,
    aggregate_type TEXT NOT NULL,
    aggregate_id TEXT NOT NULL,
    envelope_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK(status IN ('pending', 'in_flight', 'delivered', 'dead_letter')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    next_attempt_at_ms INTEGER NOT NULL,
    first_attempt_deadline_ms INTEGER NOT NULL,
    lease_token TEXT,
    lease_until_ms INTEGER,
    last_status_code INTEGER,
    last_error_code TEXT,
    delivered_at TEXT,
    created_at_ms INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (endpoint_id, event_id),
    FOREIGN KEY (endpoint_id, establishment_id)
        REFERENCES connect_webhook_endpoints(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_deliveries_due
    ON connect_webhook_deliveries(status, next_attempt_at_ms, event_seq);

CREATE INDEX IF NOT EXISTS idx_connect_deliveries_order
    ON connect_webhook_deliveries(endpoint_id, aggregate_type, aggregate_id, status, event_seq);

CREATE INDEX IF NOT EXISTS idx_connect_deliveries_est
    ON connect_webhook_deliveries(establishment_id, created_at_ms DESC);

CREATE INDEX IF NOT EXISTS idx_connect_deliveries_cleanup
    ON connect_webhook_deliveries(created_at_ms);

CREATE TABLE IF NOT EXISTS connect_request_logs (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    credential_id TEXT REFERENCES connect_credentials(id) ON DELETE SET NULL,
    method TEXT NOT NULL,
    route_template TEXT NOT NULL,
    status_code INTEGER NOT NULL,
    reason_code TEXT,
    latency_ms INTEGER NOT NULL CHECK(latency_ms >= 0),
    request_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    created_at TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_req_logs_est
    ON connect_request_logs(establishment_id, created_at_ms DESC);

CREATE INDEX IF NOT EXISTS idx_connect_req_logs_cleanup
    ON connect_request_logs(created_at_ms);
