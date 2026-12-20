-- Expand-only QR Tables foundation (ADR-010: additive, idempotent, rollback-tolerant).
-- Never mutates immutable Commerce Core order_items: item transfers use an append-only ledger.

CREATE TABLE IF NOT EXISTS table_settings (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    accept_cash INTEGER NOT NULL DEFAULT 1 CHECK (accept_cash IN (0, 1)),
    accept_card_terminal INTEGER NOT NULL DEFAULT 1 CHECK (accept_card_terminal IN (0, 1)),
    accept_pix INTEGER NOT NULL DEFAULT 1 CHECK (accept_pix IN (0, 1)),
    service_fee_bps INTEGER NOT NULL DEFAULT 0 CHECK (service_fee_bps BETWEEN 0 AND 2000),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS restaurant_tables (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    label TEXT NOT NULL CHECK (length(trim(label)) BETWEEN 1 AND 40),
    area TEXT NOT NULL DEFAULT '' CHECK (length(area) <= 40),
    capacity INTEGER NOT NULL DEFAULT 4 CHECK (capacity BETWEEN 1 AND 60),
    position INTEGER NOT NULL DEFAULT 0 CHECK (position >= 0),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, label),
    UNIQUE (establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_restaurant_tables_est_pos
    ON restaurant_tables (establishment_id, position, label);

-- Opaque table QR Code tokens (separate from /c/{slug}). Only one active token per table.
CREATE TABLE IF NOT EXISTS table_qr_tokens (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    table_id TEXT NOT NULL,
    token TEXT NOT NULL UNIQUE CHECK (length(token) >= 24),
    created_at TEXT NOT NULL,
    revoked_at TEXT,
    FOREIGN KEY (establishment_id, table_id) REFERENCES restaurant_tables(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS uq_table_qr_tokens_active
    ON table_qr_tokens (table_id) WHERE revoked_at IS NULL;

-- Controlled table service sessions. Partial unique index prevents concurrent open sessions.
CREATE TABLE IF NOT EXISTS table_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    table_id TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'bill_requested', 'closed', 'voided')),
    version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    business_date TEXT NOT NULL,
    opened_by_account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    opened_at TEXT NOT NULL,
    bill_requested_at TEXT,
    closed_at TEXT,
    closed_by_account_id TEXT REFERENCES accounts(id) ON DELETE RESTRICT,
    close_override_reason TEXT,
    voided_at TEXT,
    void_reason TEXT,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, id),
    FOREIGN KEY (establishment_id, table_id) REFERENCES restaurant_tables(establishment_id, id) ON DELETE RESTRICT,
    CHECK ((state = 'closed') = (closed_at IS NOT NULL)),
    CHECK ((state = 'voided') = (voided_at IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS uq_table_sessions_open_per_table
    ON table_sessions (table_id) WHERE state IN ('open', 'bill_requested');

CREATE INDEX IF NOT EXISTS idx_table_sessions_est_state
    ON table_sessions (establishment_id, state, opened_at DESC);

-- Rotating session join codes. `code_display` is cleared when rotated or revoked.
CREATE TABLE IF NOT EXISTS table_session_join_codes (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    code_hash TEXT NOT NULL CHECK (length(code_hash) = 64),
    code_display TEXT,
    created_at TEXT NOT NULL,
    revoked_at TEXT,
    FOREIGN KEY (establishment_id, session_id) REFERENCES table_sessions(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS uq_table_session_join_codes_active
    ON table_session_join_codes (session_id) WHERE revoked_at IS NULL;

-- Consumer devices admitted to a single table session via the rotating join code.
CREATE TABLE IF NOT EXISTS table_session_participants (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE CHECK (length(token_hash) = 64),
    display_label TEXT NOT NULL DEFAULT '' CHECK (length(display_label) <= 40),
    admitted_at TEXT NOT NULL,
    revoked_at TEXT,
    FOREIGN KEY (establishment_id, session_id) REFERENCES table_sessions(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_table_session_participants_session
    ON table_session_participants (establishment_id, session_id);

-- Brute-force lockout tracking for wrong join codes.
CREATE TABLE IF NOT EXISTS table_join_failures (
    session_id TEXT NOT NULL,
    client_key TEXT NOT NULL,
    failed_count INTEGER NOT NULL CHECK (failed_count >= 0),
    window_started_at TEXT NOT NULL,
    locked_until TEXT,
    PRIMARY KEY (session_id, client_key)
) WITHOUT ROWID;

-- Tabs (comandas) within a session.
CREATE TABLE IF NOT EXISTS table_tabs (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    label TEXT NOT NULL CHECK (length(trim(label)) BETWEEN 1 AND 40),
    is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    created_at TEXT NOT NULL,
    UNIQUE (establishment_id, session_id, label),
    UNIQUE (establishment_id, session_id, id),
    FOREIGN KEY (establishment_id, session_id) REFERENCES table_sessions(establishment_id, id) ON DELETE CASCADE
) STRICT;

-- Links immutable Commerce Core orders to a table session and tab.
CREATE TABLE IF NOT EXISTS table_session_orders (
    order_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    tab_id TEXT NOT NULL,
    placed_by_participant_id TEXT,
    note TEXT NOT NULL DEFAULT '' CHECK (length(note) <= 240),
    created_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, order_id) REFERENCES orders(establishment_id, id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, session_id, tab_id) REFERENCES table_tabs(establishment_id, session_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX IF NOT EXISTS idx_table_session_orders_session
    ON table_session_orders (establishment_id, session_id, tab_id);

-- Immutable audit log of table session transitions.
CREATE TABLE IF NOT EXISTS table_session_transitions (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    from_state TEXT NOT NULL,
    to_state TEXT NOT NULL,
    version INTEGER NOT NULL CHECK (version >= 2),
    actor_role TEXT NOT NULL,
    actor_account_id TEXT,
    reason TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, session_id) REFERENCES table_sessions(establishment_id, id) ON DELETE CASCADE
) STRICT;

-- Waiter calls and bill requests raised from a table session.
CREATE TABLE IF NOT EXISTS table_waiter_calls (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    tab_id TEXT,
    participant_id TEXT,
    kind TEXT NOT NULL CHECK (kind IN ('call', 'help', 'bill')),
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'acknowledged', 'resolved')),
    created_at TEXT NOT NULL,
    acknowledged_at TEXT,
    acknowledged_by_account_id TEXT REFERENCES accounts(id) ON DELETE RESTRICT,
    resolved_at TEXT,
    resolved_by_account_id TEXT REFERENCES accounts(id) ON DELETE RESTRICT,
    FOREIGN KEY (establishment_id, session_id) REFERENCES table_sessions(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_table_waiter_calls_session
    ON table_waiter_calls (establishment_id, session_id, status, created_at DESC);

-- Audited bill splits (exact integer centavos summing to session total).
CREATE TABLE IF NOT EXISTS table_bill_splits (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    split_mode TEXT NOT NULL CHECK (split_mode IN ('equal', 'by_tab', 'by_item', 'custom')),
    total_centavos INTEGER NOT NULL CHECK (total_centavos >= 0),
    parts_json TEXT NOT NULL CHECK (json_valid(parts_json)),
    created_by_account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    created_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, session_id) REFERENCES table_sessions(establishment_id, id) ON DELETE CASCADE
) STRICT;

-- Append-only ledger of item/quantity transfers between tabs or open sessions.
-- Never mutates immutable Commerce Core order_items rows.
CREATE TABLE IF NOT EXISTS table_item_transfers (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    order_item_id TEXT NOT NULL,
    from_session_id TEXT NOT NULL,
    from_tab_id TEXT NOT NULL,
    to_session_id TEXT NOT NULL,
    to_tab_id TEXT NOT NULL,
    quantity_moved INTEGER NOT NULL CHECK (quantity_moved >= 1),
    moved_total_centavos INTEGER NOT NULL CHECK (moved_total_centavos >= 0),
    transferred_by_account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    reason TEXT NOT NULL DEFAULT '' CHECK (length(reason) <= 200),
    created_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, order_item_id) REFERENCES order_items(establishment_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (establishment_id, from_session_id, from_tab_id) REFERENCES table_tabs(establishment_id, session_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (establishment_id, to_session_id, to_tab_id) REFERENCES table_tabs(establishment_id, session_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX IF NOT EXISTS idx_table_item_transfers_item
    ON table_item_transfers (establishment_id, order_item_id);

CREATE INDEX IF NOT EXISTS idx_table_item_transfers_sessions
    ON table_item_transfers (establishment_id, from_session_id, to_session_id);

-- Idempotent order placement per table session.
CREATE TABLE IF NOT EXISTS table_session_idempotency (
    establishment_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    order_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (establishment_id, session_id, idempotency_key),
    FOREIGN KEY (establishment_id, session_id) REFERENCES table_sessions(establishment_id, id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, order_id) REFERENCES orders(establishment_id, id) ON DELETE CASCADE
) WITHOUT ROWID;
