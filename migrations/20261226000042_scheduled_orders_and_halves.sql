-- Expand-only scheduled orders and half-and-half items (ADR-026, ADR-010).
-- Additive, idempotent, STRICT, tenant-cascading tables with composite tenant foreign keys.
-- Existing tables (orders, order_items, products, kitchen_tickets, storefronts) are untouched.

CREATE TABLE IF NOT EXISTS delivery_schedule_settings (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    scheduling_enabled INTEGER NOT NULL DEFAULT 0 CHECK (scheduling_enabled IN (0, 1)),
    min_notice_minutes INTEGER NOT NULL DEFAULT 60 CHECK (min_notice_minutes BETWEEN 30 AND 1440),
    days_ahead INTEGER NOT NULL DEFAULT 2 CHECK (days_ahead BETWEEN 0 AND 14),
    slot_interval_minutes INTEGER NOT NULL DEFAULT 30 CHECK (slot_interval_minutes IN (15, 30, 60)),
    max_orders_per_slot INTEGER CHECK (max_orders_per_slot IS NULL OR max_orders_per_slot BETWEEN 1 AND 1000),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS scheduled_orders (
    order_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    scheduled_for TEXT NOT NULL CHECK (length(scheduled_for) = 20 AND scheduled_for LIKE '____-__-__T__:__:00Z'),
    FOREIGN KEY (establishment_id, order_id) REFERENCES orders(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_scheduled_orders_est_time
    ON scheduled_orders(establishment_id, scheduled_for);

CREATE TRIGGER IF NOT EXISTS scheduled_orders_immutable_update
BEFORE UPDATE ON scheduled_orders
BEGIN SELECT RAISE(ABORT, 'scheduled order timestamp is immutable'); END;

CREATE TABLE IF NOT EXISTS kitchen_ticket_releases (
    ticket_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    release_at TEXT NOT NULL CHECK (length(release_at) = 20 AND release_at LIKE '____-__-__T__:__:00Z'),
    FOREIGN KEY (ticket_id, establishment_id) REFERENCES kitchen_tickets(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_kitchen_ticket_releases_est_at
    ON kitchen_ticket_releases(establishment_id, release_at);

CREATE INDEX IF NOT EXISTS idx_kitchen_ticket_releases_at
    ON kitchen_ticket_releases(release_at);

CREATE TABLE IF NOT EXISTS product_half_and_half (
    establishment_id TEXT NOT NULL,
    product_id TEXT NOT NULL,
    PRIMARY KEY (establishment_id, product_id),
    FOREIGN KEY (establishment_id, product_id) REFERENCES products(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE IF NOT EXISTS half_and_half_settings (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    pricing_rule TEXT NOT NULL DEFAULT 'highest' CHECK (pricing_rule IN ('highest', 'average')),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS order_item_halves (
    establishment_id TEXT NOT NULL,
    order_item_id TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position IN (1, 2)),
    product_id TEXT NOT NULL,
    name TEXT NOT NULL,
    name_en TEXT NOT NULL,
    name_es TEXT NOT NULL,
    whole_price_centavos INTEGER NOT NULL CHECK (whole_price_centavos >= 0),
    PRIMARY KEY (establishment_id, order_item_id, position),
    FOREIGN KEY (establishment_id, order_item_id) REFERENCES order_items(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE TRIGGER IF NOT EXISTS order_item_halves_immutable_update
BEFORE UPDATE ON order_item_halves
BEGIN SELECT RAISE(ABORT, 'order item half snapshots are immutable'); END;

CREATE TRIGGER IF NOT EXISTS order_item_halves_immutable_delete
BEFORE DELETE ON order_item_halves
WHEN EXISTS (SELECT 1 FROM order_items WHERE id = OLD.order_item_id AND establishment_id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'order item half snapshots are immutable'); END;
