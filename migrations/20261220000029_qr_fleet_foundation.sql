-- QR Fleet (Phase 7) expand-only foundation (ADR-010).
-- STRICT tables, composite tenant FKs, idempotent active-order deliveries,
-- and append-only payout ledger guarded by SQLite triggers.

CREATE TABLE IF NOT EXISTS fleet_settings (
    establishment_id TEXT PRIMARY KEY REFERENCES establishments(id) ON DELETE CASCADE,
    proof_mode TEXT NOT NULL DEFAULT 'none'
        CHECK (proof_mode IN ('none', 'code', 'photo', 'any')),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS fleet_couriers (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    account_id TEXT,
    display_name TEXT NOT NULL CHECK (length(trim(display_name)) BETWEEN 1 AND 60),
    phone TEXT NOT NULL DEFAULT '' CHECK (length(phone) <= 30),
    vehicle_kind TEXT NOT NULL DEFAULT 'motorcycle'
        CHECK (vehicle_kind IN ('motorcycle', 'bicycle', 'car', 'on_foot')),
    fee_per_delivery_centavos INTEGER NOT NULL DEFAULT 0 CHECK (fee_per_delivery_centavos >= 0),
    availability TEXT NOT NULL DEFAULT 'offline'
        CHECK (availability IN ('available', 'paused', 'offline')),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_fleet_couriers_account
    ON fleet_couriers (establishment_id, account_id)
    WHERE account_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_fleet_couriers_active
    ON fleet_couriers (establishment_id, is_active, availability, display_name);

CREATE TABLE IF NOT EXISTS fleet_courier_availability (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    courier_id TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('available', 'paused', 'offline')),
    started_at TEXT NOT NULL,
    set_by_account_id TEXT,
    FOREIGN KEY (courier_id, establishment_id) REFERENCES fleet_couriers(id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_fleet_availability_courier
    ON fleet_courier_availability (establishment_id, courier_id, started_at DESC);

CREATE TABLE IF NOT EXISTS fleet_deliveries (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    source TEXT NOT NULL CHECK (source IN ('order', 'manual', 'external')),
    order_id TEXT,
    external_reference TEXT NOT NULL DEFAULT '' CHECK (length(external_reference) <= 40),
    recipient_label TEXT NOT NULL DEFAULT '' CHECK (length(recipient_label) <= 40),
    dropoff_address TEXT NOT NULL CHECK (length(trim(dropoff_address)) BETWEEN 1 AND 240),
    notes TEXT NOT NULL DEFAULT '' CHECK (length(notes) <= 240),
    collect_centavos INTEGER NOT NULL DEFAULT 0 CHECK (collect_centavos >= 0),
    courier_id TEXT,
    courier_fee_centavos INTEGER NOT NULL DEFAULT 0 CHECK (courier_fee_centavos >= 0),
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'assigned', 'picked_up', 'delivered', 'failed', 'returned', 'cancelled')),
    proof_required INTEGER NOT NULL DEFAULT 0 CHECK (proof_required IN (0, 1)),
    proof_code_hash TEXT,
    proof_code_attempts INTEGER NOT NULL DEFAULT 0 CHECK (proof_code_attempts >= 0),
    assignment_no INTEGER NOT NULL DEFAULT 0 CHECK (assignment_no >= 0),
    failure_attempt_no INTEGER NOT NULL DEFAULT 0 CHECK (failure_attempt_no >= 0),
    assigned_at TEXT,
    picked_up_at TEXT,
    delivered_at TEXT,
    failed_at TEXT,
    returned_at TEXT,
    cancelled_at TEXT,
    version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (id, establishment_id),
    FOREIGN KEY (courier_id, establishment_id) REFERENCES fleet_couriers(id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_fleet_deliveries_active_order
    ON fleet_deliveries (establishment_id, order_id)
    WHERE order_id IS NOT NULL AND state NOT IN ('cancelled', 'returned');

CREATE INDEX IF NOT EXISTS idx_fleet_deliveries_board
    ON fleet_deliveries (establishment_id, state, created_at);

CREATE INDEX IF NOT EXISTS idx_fleet_deliveries_courier
    ON fleet_deliveries (establishment_id, courier_id, state);

CREATE TABLE IF NOT EXISTS fleet_delivery_transitions (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    delivery_id TEXT NOT NULL,
    from_state TEXT NOT NULL,
    to_state TEXT NOT NULL,
    actor_role TEXT NOT NULL,
    actor_account_id TEXT,
    idempotency_key TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY (delivery_id, establishment_id) REFERENCES fleet_deliveries(id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_fleet_transitions_idem
    ON fleet_delivery_transitions (delivery_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS fleet_delivery_proofs (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    delivery_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('code', 'photo', 'note')),
    media_asset_id TEXT,
    note TEXT NOT NULL DEFAULT '' CHECK (length(note) <= 240),
    code_verified INTEGER NOT NULL DEFAULT 0 CHECK (code_verified IN (0, 1)),
    captured_at TEXT NOT NULL,
    captured_by_account_id TEXT,
    FOREIGN KEY (delivery_id, establishment_id) REFERENCES fleet_deliveries(id, establishment_id)
) STRICT;

CREATE TABLE IF NOT EXISTS fleet_delivery_incidents (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    delivery_id TEXT NOT NULL,
    reason_code TEXT NOT NULL
        CHECK (reason_code IN ('customer_absent', 'wrong_address', 'refused', 'damaged', 'vehicle_problem', 'other')),
    note TEXT NOT NULL DEFAULT '' CHECK (length(note) <= 240),
    reported_by_account_id TEXT,
    reported_at TEXT NOT NULL,
    FOREIGN KEY (delivery_id, establishment_id) REFERENCES fleet_deliveries(id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_fleet_incidents_delivery
    ON fleet_delivery_incidents (establishment_id, delivery_id);

CREATE TABLE IF NOT EXISTS fleet_courier_payout_entries (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    courier_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('delivery_fee', 'adjustment', 'settlement', 'reversal')),
    amount_centavos INTEGER NOT NULL,
    delivery_id TEXT,
    reverses_entry_id TEXT,
    note TEXT NOT NULL DEFAULT '' CHECK (length(note) <= 200),
    created_by_account_id TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY (courier_id, establishment_id) REFERENCES fleet_couriers(id, establishment_id),
    FOREIGN KEY (delivery_id, establishment_id) REFERENCES fleet_deliveries(id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_fleet_payout_single_fee
    ON fleet_courier_payout_entries (delivery_id)
    WHERE kind = 'delivery_fee' AND delivery_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_fleet_payout_courier
    ON fleet_courier_payout_entries (establishment_id, courier_id, created_at);

CREATE TRIGGER IF NOT EXISTS trg_fleet_payout_no_update
BEFORE UPDATE ON fleet_courier_payout_entries
BEGIN
    SELECT RAISE(ABORT, 'fleet payout ledger is append-only');
END;

CREATE TRIGGER IF NOT EXISTS trg_fleet_payout_no_delete
BEFORE DELETE ON fleet_courier_payout_entries
BEGIN
    SELECT RAISE(ABORT, 'fleet payout ledger is append-only');
END;
