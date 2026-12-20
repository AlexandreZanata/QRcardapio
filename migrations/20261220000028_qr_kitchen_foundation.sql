-- QR Kitchen (Phase 6) expand-only foundation (ADR-010).
-- STRICT tables, composite tenant foreign keys, partial unique indexes for idempotent
-- order-to-ticket routing and a single default station per establishment.

CREATE TABLE IF NOT EXISTS kitchen_sectors (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 60),
    position INTEGER NOT NULL DEFAULT 0 CHECK (position >= 0),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, name),
    UNIQUE (id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_kitchen_sectors_est_pos
    ON kitchen_sectors (establishment_id, position, name);

CREATE TABLE IF NOT EXISTS kitchen_stations (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    sector_id TEXT,
    name TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 60),
    is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    delay_warn_minutes INTEGER NOT NULL DEFAULT 15 CHECK (delay_warn_minutes BETWEEN 1 AND 240),
    delay_critical_minutes INTEGER NOT NULL DEFAULT 25 CHECK (delay_critical_minutes > delay_warn_minutes AND delay_critical_minutes <= 360),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    position INTEGER NOT NULL DEFAULT 0 CHECK (position >= 0),
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, name),
    UNIQUE (id, establishment_id),
    FOREIGN KEY (sector_id, establishment_id) REFERENCES kitchen_sectors(id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_kitchen_stations_single_default
    ON kitchen_stations (establishment_id)
    WHERE is_default = 1;

CREATE INDEX IF NOT EXISTS idx_kitchen_stations_est_pos
    ON kitchen_stations (establishment_id, is_active, position, name);

CREATE TABLE IF NOT EXISTS kitchen_routing_rules (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    station_id TEXT NOT NULL,
    product_id TEXT,
    category_id TEXT,
    created_at TEXT NOT NULL,
    CHECK ((product_id IS NULL) != (category_id IS NULL)),
    FOREIGN KEY (station_id, establishment_id) REFERENCES kitchen_stations(id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_kitchen_routing_product
    ON kitchen_routing_rules (establishment_id, product_id)
    WHERE product_id IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_kitchen_routing_category
    ON kitchen_routing_rules (establishment_id, category_id)
    WHERE category_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS kitchen_tickets (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    station_id TEXT NOT NULL,
    order_id TEXT,
    order_number INTEGER,
    source TEXT NOT NULL CHECK (source IN ('order', 'manual')),
    label TEXT NOT NULL DEFAULT '' CHECK (length(label) <= 80),
    notes TEXT NOT NULL DEFAULT '' CHECK (length(notes) <= 300),
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'in_progress', 'ready', 'handed_off', 'cancelled')),
    priority INTEGER NOT NULL DEFAULT 0 CHECK (priority BETWEEN 0 AND 10),
    promised_at TEXT,
    version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    started_at TEXT,
    ready_at TEXT,
    handed_off_at TEXT,
    cancelled_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (id, establishment_id),
    FOREIGN KEY (station_id, establishment_id) REFERENCES kitchen_stations(id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_kitchen_tickets_order_station
    ON kitchen_tickets (establishment_id, order_id, station_id)
    WHERE order_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_kitchen_tickets_board
    ON kitchen_tickets (establishment_id, station_id, status, priority DESC, promised_at, created_at);

CREATE TABLE IF NOT EXISTS kitchen_ticket_items (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    ticket_id TEXT NOT NULL,
    order_item_id TEXT,
    product_id TEXT,
    item_name TEXT NOT NULL CHECK (length(trim(item_name)) BETWEEN 1 AND 120),
    quantity INTEGER NOT NULL CHECK (quantity BETWEEN 1 AND 99),
    notes TEXT NOT NULL DEFAULT '' CHECK (length(notes) <= 200),
    state TEXT NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'in_progress', 'ready', 'handed_off', 'cancelled')),
    version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    started_at TEXT,
    ready_at TEXT,
    handed_off_at TEXT,
    cancelled_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (id, establishment_id),
    FOREIGN KEY (ticket_id, establishment_id) REFERENCES kitchen_tickets(id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_kitchen_ticket_items_ticket
    ON kitchen_ticket_items (establishment_id, ticket_id);

CREATE TABLE IF NOT EXISTS kitchen_ticket_transitions (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    ticket_id TEXT NOT NULL,
    ticket_item_id TEXT NOT NULL,
    from_state TEXT NOT NULL,
    to_state TEXT NOT NULL,
    actor_role TEXT NOT NULL,
    actor_account_id TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY (ticket_id, establishment_id) REFERENCES kitchen_tickets(id, establishment_id),
    FOREIGN KEY (ticket_item_id, establishment_id) REFERENCES kitchen_ticket_items(id, establishment_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_kitchen_transitions_ticket
    ON kitchen_ticket_transitions (establishment_id, ticket_id, created_at);

CREATE TABLE IF NOT EXISTS kitchen_delay_alerts (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    ticket_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('warn', 'critical')),
    triggered_at TEXT NOT NULL,
    acknowledged_at TEXT,
    acknowledged_by TEXT,
    resolved_at TEXT,
    FOREIGN KEY (ticket_id, establishment_id) REFERENCES kitchen_tickets(id, establishment_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_kitchen_delay_alerts_active
    ON kitchen_delay_alerts (ticket_id, kind)
    WHERE resolved_at IS NULL;
