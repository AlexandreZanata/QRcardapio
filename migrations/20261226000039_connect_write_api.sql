-- QR Connect Stage 2: write scopes, idempotency records, and external order metadata.
-- Expand-only and idempotent (ADR-010, ADR-023). connect_credential_scopes is untouched so
-- the previous binary continues authenticating read scopes safely.

CREATE TABLE IF NOT EXISTS connect_credential_write_scopes (
    credential_id TEXT NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK(scope IN ('catalog.write', 'catalog.publish', 'orders.write')),
    PRIMARY KEY (credential_id, scope),
    FOREIGN KEY (credential_id, establishment_id)
        REFERENCES connect_credentials(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_write_scopes_est
    ON connect_credential_write_scopes(establishment_id, credential_id);

CREATE TABLE IF NOT EXISTS connect_idempotency_records (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    credential_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL CHECK(length(idempotency_key) BETWEEN 1 AND 128),
    request_hash TEXT NOT NULL CHECK(length(request_hash) = 64),
    status_code INTEGER NOT NULL CHECK(status_code BETWEEN 200 AND 499),
    response_body TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    PRIMARY KEY (credential_id, idempotency_key),
    FOREIGN KEY (credential_id, establishment_id)
        REFERENCES connect_credentials(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_idempotency_est
    ON connect_idempotency_records(establishment_id, created_at_ms);

CREATE INDEX IF NOT EXISTS idx_connect_idempotency_expires
    ON connect_idempotency_records(expires_at_ms);

CREATE TABLE IF NOT EXISTS connect_external_orders (
    order_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    credential_id TEXT REFERENCES connect_credentials(id) ON DELETE SET NULL,
    external_reference TEXT NOT NULL CHECK(length(external_reference) BETWEEN 1 AND 64),
    label TEXT NOT NULL DEFAULT '' CHECK(length(label) <= 40),
    note TEXT NOT NULL DEFAULT '' CHECK(length(note) <= 280),
    created_at TEXT NOT NULL,
    UNIQUE (establishment_id, external_reference),
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES orders(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_external_orders_est_created
    ON connect_external_orders(establishment_id, created_at DESC);
