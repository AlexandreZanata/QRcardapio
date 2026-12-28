-- Stage 6 (QR Connect): automations, automation run logs, and MCP module scopes.
-- Expand-only and idempotent (ADR-010, ADR-032). Existing MCP tables are untouched so the
-- previous binary keeps authenticating menu scopes without failing on foreign keys.

CREATE TABLE IF NOT EXISTS connect_automations (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    recipe TEXT NOT NULL,
    trigger_event TEXT NOT NULL,
    amount_centavos INTEGER CHECK(amount_centavos IS NULL OR amount_centavos BETWEEN 1 AND 1000000),
    webhook_endpoint_id TEXT,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0, 1)),
    disabled_reason TEXT,
    enabled_at_ms INTEGER NOT NULL,
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_automations_est
    ON connect_automations(establishment_id);

CREATE INDEX IF NOT EXISTS idx_connect_automations_est_trigger
    ON connect_automations(establishment_id, trigger_event)
    WHERE enabled = 1;

CREATE TABLE IF NOT EXISTS connect_automation_runs (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    automation_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    event_seq INTEGER NOT NULL,
    event_type TEXT NOT NULL,
    order_id TEXT NOT NULL,
    occurred_at_ms INTEGER NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending', 'succeeded', 'skipped', 'failed')),
    reason_code TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at_ms INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    finished_at TEXT,
    UNIQUE (automation_id, event_id),
    FOREIGN KEY (automation_id, establishment_id)
        REFERENCES connect_automations(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_automation_runs_due
    ON connect_automation_runs(next_attempt_at_ms, id)
    WHERE status = 'pending';

CREATE INDEX IF NOT EXISTS idx_connect_automation_runs_auto_created
    ON connect_automation_runs(automation_id, created_at_ms DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_connect_automation_runs_event
    ON connect_automation_runs(event_id);

CREATE INDEX IF NOT EXISTS idx_connect_automation_runs_order
    ON connect_automation_runs(establishment_id, order_id);

CREATE INDEX IF NOT EXISTS idx_connect_automation_runs_created
    ON connect_automation_runs(created_at_ms);

CREATE TABLE IF NOT EXISTS mcp_code_module_scopes (
    code_hash TEXT NOT NULL REFERENCES mcp_codes(code_hash) ON DELETE CASCADE,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    PRIMARY KEY (code_hash, scope)
) STRICT;

CREATE TABLE IF NOT EXISTS mcp_grant_module_scopes (
    grant_id TEXT NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    PRIMARY KEY (grant_id, scope)
) STRICT;

CREATE TRIGGER IF NOT EXISTS trg_mcp_grants_delete_module_scopes
AFTER DELETE ON mcp_grants
BEGIN
    DELETE FROM mcp_grant_module_scopes WHERE grant_id = OLD.id;
END;

CREATE TRIGGER IF NOT EXISTS trg_mcp_grants_update_id_module_scopes
AFTER UPDATE OF id ON mcp_grants
BEGIN
    DELETE FROM mcp_grant_module_scopes WHERE grant_id = OLD.id;
END;
