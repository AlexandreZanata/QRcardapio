-- Expand-only tables for QR POS operator quick-switch by PIN and offline sales queue (ADR-033).
-- No ALTER TABLE, no data copy. Every table is STRICT and cascades only from establishments
-- (or sessions/pos_sales). References to accounts, pos_operators and pos_cash_sessions never cascade.

CREATE TABLE IF NOT EXISTS pos_operator_pins (
    operator_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    pin_hash TEXT NOT NULL CHECK (pin_hash LIKE '$argon2id$%'),
    failed_attempts INTEGER NOT NULL DEFAULT 0 CHECK (failed_attempts BETWEEN 0 AND 5),
    first_failed_at TEXT,
    locked_until TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, operator_id)
        REFERENCES pos_operators(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_operator_pins_est
    ON pos_operator_pins (establishment_id);

-- Wrong PINs that one signed-in account typed for one operator on one day (UTC-03:00). The limit
-- outlives the 15 minute window and a right PIN typed by the operator. Earlier days are deleted.
CREATE TABLE IF NOT EXISTS pos_pin_daily_failures (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    operator_id TEXT NOT NULL,
    signed_in_account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    day TEXT NOT NULL,
    failures INTEGER NOT NULL CHECK (failures >= 1),
    PRIMARY KEY (establishment_id, operator_id, signed_in_account_id, day),
    FOREIGN KEY (establishment_id, operator_id)
        REFERENCES pos_operators(establishment_id, id)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS pos_active_operators (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    switch_id TEXT NOT NULL UNIQUE,
    operator_id TEXT NOT NULL,
    started_at TEXT NOT NULL,
    last_used_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, operator_id)
        REFERENCES pos_operators(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_active_operators_est
    ON pos_active_operators (establishment_id);

CREATE TABLE IF NOT EXISTS pos_pin_settings (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    idle_minutes INTEGER NOT NULL CHECK (idle_minutes BETWEEN 5 AND 60),
    updated_at TEXT NOT NULL
) STRICT;

-- Append-only audit of PIN setup, clearing, operator switches and lockouts.
CREATE TABLE IF NOT EXISTS pos_operator_events (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    operator_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('switched', 'blocked', 'pin_created', 'pin_cleared')),
    signed_in_account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    created_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, operator_id)
        REFERENCES pos_operators(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_operator_events_est
    ON pos_operator_events (establishment_id, created_at DESC, id DESC);

CREATE TRIGGER IF NOT EXISTS pos_operator_events_no_update
BEFORE UPDATE ON pos_operator_events
BEGIN SELECT RAISE(ABORT, 'pos operator events are append-only'); END;

CREATE TRIGGER IF NOT EXISTS pos_operator_events_no_delete
BEFORE DELETE ON pos_operator_events
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'pos operator events are append-only'); END;

-- Append-only record of queued offline sales explicitly discarded by staff.
CREATE TABLE IF NOT EXISTS pos_discarded_sales (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    idempotency_key TEXT NOT NULL CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 128),
    operator_id TEXT NOT NULL,
    cash_session_id TEXT NOT NULL,
    total_centavos INTEGER NOT NULL CHECK (total_centavos BETWEEN 0 AND 99999999),
    reason TEXT NOT NULL CHECK (reason IN ('not_paid', 'registered_again', 'typing_error', 'other')),
    sold_at TEXT,
    discarded_by_account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    discarded_at TEXT NOT NULL,
    UNIQUE (establishment_id, idempotency_key),
    FOREIGN KEY (establishment_id, operator_id)
        REFERENCES pos_operators(establishment_id, id),
    FOREIGN KEY (establishment_id, cash_session_id)
        REFERENCES pos_cash_sessions(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_discarded_sales_est
    ON pos_discarded_sales (establishment_id, discarded_at DESC, id DESC);

CREATE TRIGGER IF NOT EXISTS pos_discarded_sales_no_update
BEFORE UPDATE ON pos_discarded_sales
BEGIN SELECT RAISE(ABORT, 'pos discarded sales are append-only'); END;

CREATE TRIGGER IF NOT EXISTS pos_discarded_sales_no_delete
BEFORE DELETE ON pos_discarded_sales
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'pos discarded sales are append-only'); END;

-- Informational append-only record of sales originally registered offline (within 72h before arrival).
-- `sold_at` is browser-reported metadata only: never used for money, stock, business_date or session.
CREATE TABLE IF NOT EXISTS pos_offline_sales (
    order_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    operator_id TEXT NOT NULL,
    sold_at TEXT NOT NULL,
    received_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES pos_sales(establishment_id, order_id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, operator_id)
        REFERENCES pos_operators(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_offline_sales_est
    ON pos_offline_sales (establishment_id, received_at DESC, order_id DESC);

CREATE TRIGGER IF NOT EXISTS pos_offline_sales_no_update
BEFORE UPDATE ON pos_offline_sales
BEGIN SELECT RAISE(ABORT, 'pos offline sales are append-only'); END;

CREATE TRIGGER IF NOT EXISTS pos_offline_sales_no_delete
BEFORE DELETE ON pos_offline_sales
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'pos offline sales are append-only'); END;

-- End any active operator switch whenever the login session changes or loses its active unit.
CREATE TRIGGER IF NOT EXISTS pos_active_operators_unit_inserted
AFTER INSERT ON session_active_units
BEGIN
    DELETE FROM pos_active_operators
    WHERE session_id = NEW.session_id AND establishment_id <> NEW.establishment_id;
END;

CREATE TRIGGER IF NOT EXISTS pos_active_operators_unit_updated
AFTER UPDATE OF establishment_id ON session_active_units
BEGIN
    DELETE FROM pos_active_operators
    WHERE session_id = NEW.session_id AND establishment_id <> NEW.establishment_id;
END;

CREATE TRIGGER IF NOT EXISTS pos_active_operators_unit_deleted
AFTER DELETE ON session_active_units
BEGIN
    DELETE FROM pos_active_operators
    WHERE session_id = OLD.session_id;
END;
