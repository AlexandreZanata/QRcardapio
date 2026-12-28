-- Expand-only QR Fleet stage 1: automatic offers, trips, customer tracking
-- consent, and order delivery proof codes (ADR-027, ADR-010).
-- Additive, idempotent, STRICT, tenant-cascading tables with composite tenant FKs.
-- Existing Fleet tables are untouched.

CREATE TABLE IF NOT EXISTS fleet_dispatch_settings (
    establishment_id TEXT PRIMARY KEY REFERENCES establishments(id) ON DELETE CASCADE,
    auto_assign_enabled INTEGER NOT NULL DEFAULT 0 CHECK (auto_assign_enabled IN (0, 1)),
    auto_assign_since TEXT,
    offer_timeout_seconds INTEGER NOT NULL DEFAULT 90
        CHECK (offer_timeout_seconds BETWEEN 30 AND 600),
    max_active_per_courier INTEGER NOT NULL DEFAULT 3
        CHECK (max_active_per_courier BETWEEN 1 AND 10),
    customer_tracking_enabled INTEGER NOT NULL DEFAULT 0
        CHECK (customer_tracking_enabled IN (0, 1)),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS fleet_delivery_offers (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    delivery_id TEXT NOT NULL,
    courier_id TEXT NOT NULL,
    delivery_version INTEGER NOT NULL CHECK (delivery_version >= 1),
    state TEXT NOT NULL
        CHECK (state IN ('open', 'accepted', 'declined', 'expired', 'withdrawn')),
    offered_at TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    responded_at TEXT,
    UNIQUE (delivery_id, courier_id),
    FOREIGN KEY (delivery_id, establishment_id)
        REFERENCES fleet_deliveries(id, establishment_id) ON DELETE CASCADE,
    FOREIGN KEY (courier_id, establishment_id)
        REFERENCES fleet_couriers(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_fleet_offers_open_delivery
    ON fleet_delivery_offers (delivery_id)
    WHERE state = 'open';

CREATE UNIQUE INDEX IF NOT EXISTS idx_fleet_offers_open_courier
    ON fleet_delivery_offers (establishment_id, courier_id)
    WHERE state = 'open';

CREATE INDEX IF NOT EXISTS idx_fleet_offers_due
    ON fleet_delivery_offers (expires_at)
    WHERE state = 'open';

CREATE INDEX IF NOT EXISTS idx_fleet_offers_delivery_est
    ON fleet_delivery_offers (establishment_id, delivery_id);

CREATE INDEX IF NOT EXISTS idx_fleet_deliveries_courier_assigned
    ON fleet_deliveries (establishment_id, courier_id, assigned_at);

CREATE TABLE IF NOT EXISTS fleet_trips (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    courier_id TEXT NOT NULL,
    created_by_account_id TEXT,
    version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (id, establishment_id),
    FOREIGN KEY (courier_id, establishment_id)
        REFERENCES fleet_couriers(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_fleet_trips_courier
    ON fleet_trips (establishment_id, courier_id, created_at DESC);

CREATE TABLE IF NOT EXISTS fleet_trip_stops (
    trip_id TEXT NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    delivery_id TEXT NOT NULL,
    assignment_no INTEGER NOT NULL CHECK (assignment_no >= 1),
    position INTEGER NOT NULL CHECK (position >= 1),
    PRIMARY KEY (trip_id, delivery_id),
    UNIQUE (delivery_id, assignment_no),
    FOREIGN KEY (trip_id, establishment_id)
        REFERENCES fleet_trips(id, establishment_id) ON DELETE CASCADE,
    FOREIGN KEY (delivery_id, establishment_id)
        REFERENCES fleet_deliveries(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_fleet_trip_stops_delivery
    ON fleet_trip_stops (establishment_id, delivery_id);

CREATE TABLE IF NOT EXISTS fleet_courier_customer_location_consents (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    courier_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    opted_in INTEGER NOT NULL DEFAULT 0 CHECK (opted_in IN (0, 1)),
    updated_at TEXT NOT NULL,
    PRIMARY KEY (establishment_id, courier_id),
    FOREIGN KEY (courier_id, establishment_id)
        REFERENCES fleet_couriers(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE TABLE IF NOT EXISTS fleet_delivery_proof_codes (
    delivery_id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    proof_code TEXT NOT NULL
        CHECK (length(proof_code) = 4 AND proof_code GLOB '[0-9][0-9][0-9][0-9]'),
    created_at TEXT NOT NULL,
    FOREIGN KEY (delivery_id, establishment_id)
        REFERENCES fleet_deliveries(id, establishment_id) ON DELETE CASCADE
) STRICT;
