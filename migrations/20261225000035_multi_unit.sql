-- Expand-only server-side active unit per session (ADR-019, ADR-010).
-- Avoids ALTER TABLE on sessions; cascades automatically on session or establishment delete.

CREATE TABLE IF NOT EXISTS session_active_units (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    updated_at TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_session_active_units_est
    ON session_active_units (establishment_id);

-- One-time keys of the menu copy form: resubmitting the same copy must not duplicate the menu.
CREATE TABLE IF NOT EXISTS unit_menu_copies (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    idempotency_key TEXT NOT NULL CHECK (length(idempotency_key) = 36),
    source_establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    target_establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    PRIMARY KEY (account_id, idempotency_key, source_establishment_id, target_establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_unit_menu_copies_source
    ON unit_menu_copies (source_establishment_id);

CREATE INDEX IF NOT EXISTS idx_unit_menu_copies_target
    ON unit_menu_copies (target_establishment_id);
