-- QR Kitchen devices (pairing, hashed tokens), and transition device attribution.
-- Strictly expand-only and idempotent (ADR-010, ADR-025).

CREATE TABLE IF NOT EXISTS kitchen_devices (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 40),
    mode TEXT NOT NULL CHECK (mode IN ('station', 'dispatch')),
    station_id TEXT,
    pairing_code_hash TEXT,
    pairing_code_expires_at TEXT,
    pairing_code_used_at TEXT,
    token_hash TEXT,
    token_expires_at TEXT,
    paired_at TEXT,
    last_seen_at TEXT,
    revoked_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    CHECK ((mode = 'station' AND station_id IS NOT NULL) OR (mode = 'dispatch' AND station_id IS NULL)),
    UNIQUE (id, establishment_id),
    FOREIGN KEY (station_id, establishment_id) REFERENCES kitchen_stations(id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_kitchen_devices_token_hash
    ON kitchen_devices (token_hash)
    WHERE token_hash IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_kitchen_devices_pairing_code_hash
    ON kitchen_devices (pairing_code_hash)
    WHERE pairing_code_hash IS NOT NULL AND pairing_code_used_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_kitchen_devices_est
    ON kitchen_devices (establishment_id, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_kitchen_devices_station
    ON kitchen_devices (establishment_id, station_id)
    WHERE station_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS kitchen_ticket_transition_devices (
    transition_id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL,
    device_name_snapshot TEXT NOT NULL CHECK (length(trim(device_name_snapshot)) BETWEEN 1 AND 40),
    created_at TEXT NOT NULL,
    FOREIGN KEY (transition_id) REFERENCES kitchen_ticket_transitions(id) ON DELETE CASCADE,
    FOREIGN KEY (device_id, establishment_id) REFERENCES kitchen_devices(id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_kitchen_transition_devices_est_device
    ON kitchen_ticket_transition_devices (establishment_id, device_id);
