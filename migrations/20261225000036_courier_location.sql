-- Expand-only opt-in consent metadata for ephemeral courier location sharing (ADR-020).
-- Coordinates are intentionally NEVER stored in SQLite so they cannot enter WAL files,
-- database backups, exports, or outbox events.

CREATE TABLE IF NOT EXISTS fleet_courier_location_consents (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    courier_id TEXT NOT NULL,
    opted_in INTEGER NOT NULL DEFAULT 0 CHECK (opted_in IN (0, 1)),
    updated_at TEXT NOT NULL,
    PRIMARY KEY (establishment_id, courier_id),
    FOREIGN KEY (courier_id, establishment_id) REFERENCES fleet_couriers(id, establishment_id) ON DELETE CASCADE
) STRICT;
