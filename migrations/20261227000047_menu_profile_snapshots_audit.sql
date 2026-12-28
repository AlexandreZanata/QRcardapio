-- Expand-only migration: public menu profile/cover, last publication snapshot, and audit log (ADR-031).

CREATE TABLE IF NOT EXISTS public_menu_profiles (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    show_hours INTEGER NOT NULL DEFAULT 0 CHECK (show_hours IN (0, 1)),
    show_service_modes INTEGER NOT NULL DEFAULT 0 CHECK (show_service_modes IN (0, 1)),
    show_address INTEGER NOT NULL DEFAULT 0 CHECK (show_address IN (0, 1)),
    street TEXT NOT NULL DEFAULT '' CHECK (length(street) <= 120),
    street_number TEXT NOT NULL DEFAULT '' CHECK (length(street_number) <= 20),
    complement TEXT NOT NULL DEFAULT '' CHECK (length(complement) <= 80),
    neighborhood TEXT NOT NULL DEFAULT '' CHECK (length(neighborhood) <= 80),
    city TEXT NOT NULL DEFAULT '' CHECK (length(city) <= 80),
    uf TEXT NOT NULL DEFAULT '' CHECK (length(uf) <= 2),
    cep TEXT NOT NULL DEFAULT '' CHECK (length(cep) <= 8),
    -- Single-column FK intentionally: media_assets has no UNIQUE (id, establishment_id), and a
    -- composite ON DELETE SET NULL would also null establishment_id. The image row is inserted with
    -- the same establishment_id in the transaction that sets cover_asset_id.
    cover_asset_id TEXT REFERENCES media_assets(id) ON DELETE SET NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS menu_publication_snapshots (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    publication_version INTEGER NOT NULL CHECK (publication_version >= 1),
    schema_version INTEGER NOT NULL CHECK (schema_version >= 1),
    payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS establishment_audit_entries (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    actor_kind TEXT NOT NULL
        CHECK (actor_kind IN ('member', 'assistant', 'integration', 'kitchen_screen', 'platform')),
    actor_account_id TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    action TEXT NOT NULL CHECK (length(action) BETWEEN 1 AND 40),
    subject_kind TEXT,
    subject_id TEXT,
    subject_name TEXT CHECK (subject_name IS NULL OR length(subject_name) <= 100),
    old_centavos INTEGER,
    new_centavos INTEGER,
    quantity INTEGER,
    details_json TEXT CHECK (details_json IS NULL OR json_valid(details_json)),
    created_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_audit_entries_est_created
    ON establishment_audit_entries(establishment_id, created_at_ms DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_audit_entries_est_action_created
    ON establishment_audit_entries(establishment_id, action, created_at_ms DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_audit_entries_est_actor_created
    ON establishment_audit_entries(establishment_id, actor_account_id, created_at_ms DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_audit_entries_created
    ON establishment_audit_entries(created_at_ms);

-- actor_account_id is intentionally excluded so ON DELETE SET NULL keeps account deletion working.
-- No DELETE trigger is defined so establishment cascades and 180-day retention pruning work.
CREATE TRIGGER IF NOT EXISTS prevent_audit_entry_content_update
BEFORE UPDATE OF id, establishment_id, actor_kind, action, subject_kind, subject_id,
    subject_name, old_centavos, new_centavos, quantity, details_json, created_at_ms
ON establishment_audit_entries
BEGIN
    SELECT RAISE(ABORT, 'audit entries are immutable');
END;
