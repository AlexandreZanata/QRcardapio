-- QR POS (Phase 10) expand-only foundation (ADR-010, ADR-016).
-- Non-fiscal by design: no CPF, fiscal keys or SEFAZ columns.
-- Counter sales are Commerce Core `orders` (channel = 'counter'); split tenders
-- live in `pos_sale_tenders` subordinate to the unique live `order_payments` row.
--
-- Deleting the establishment removes every POS row. Nothing else does: accounts with
-- POS history are RESTRICT, and references to operators, registers and sessions have no
-- ON DELETE action, so SQLite checks them at the end of the statement. The append-only
-- triggers apply for as long as the establishment exists.
--
-- 99999999 is the largest amount typed at the counter (domain::pos::amounts), so the sums
-- of a cash session never overflow and the session can always be closed.

CREATE TABLE IF NOT EXISTS pos_settings (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    discount_approval_threshold_bps INTEGER NOT NULL DEFAULT 1000
        CHECK (discount_approval_threshold_bps BETWEEN 0 AND 10000),
    withdrawal_approval_threshold_centavos INTEGER NOT NULL DEFAULT 50000
        CHECK (withdrawal_approval_threshold_centavos BETWEEN 0 AND 99999999),
    default_printer_width TEXT NOT NULL DEFAULT '80mm'
        CHECK (default_printer_width IN ('58mm', '80mm')),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS pos_operators (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    display_code TEXT NOT NULL CHECK (length(trim(display_code)) BETWEEN 1 AND 24),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, account_id),
    UNIQUE (establishment_id, display_code),
    UNIQUE (establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_operators_est_active
    ON pos_operators (establishment_id, is_active, display_code);

CREATE TABLE IF NOT EXISTS pos_cash_registers (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 60),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, name),
    UNIQUE (establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_cash_registers_est_active
    ON pos_cash_registers (establishment_id, is_active, name);

CREATE TABLE IF NOT EXISTS pos_cash_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    cash_register_id TEXT NOT NULL,
    opened_by_operator_id TEXT NOT NULL,
    closed_by_operator_id TEXT,
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'counting', 'closed')),
    version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    business_date TEXT NOT NULL,
    opening_float_centavos INTEGER NOT NULL CHECK (opening_float_centavos BETWEEN 0 AND 99999999),
    expected_cash_centavos INTEGER,
    counted_cash_centavos INTEGER,
    difference_cash_centavos INTEGER,
    expected_pix_centavos INTEGER,
    counted_pix_centavos INTEGER,
    difference_pix_centavos INTEGER,
    expected_card_centavos INTEGER,
    counted_card_centavos INTEGER,
    difference_card_centavos INTEGER,
    close_notes TEXT NOT NULL DEFAULT '' CHECK (length(close_notes) <= 300),
    opened_at TEXT NOT NULL,
    counting_started_at TEXT,
    closed_at TEXT,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, id),
    FOREIGN KEY (establishment_id, cash_register_id)
        REFERENCES pos_cash_registers(establishment_id, id),
    FOREIGN KEY (establishment_id, opened_by_operator_id)
        REFERENCES pos_operators(establishment_id, id),
    FOREIGN KEY (establishment_id, closed_by_operator_id)
        REFERENCES pos_operators(establishment_id, id),
    CHECK ((state = 'closed') = (closed_at IS NOT NULL)),
    -- A shift that only gave money back has a negative Pix or card total. Cash never does.
    CHECK (
        state <> 'closed'
        OR (
            expected_cash_centavos IS NOT NULL
            AND counted_cash_centavos IS NOT NULL
            AND counted_cash_centavos BETWEEN 0 AND 99999999
            AND difference_cash_centavos = counted_cash_centavos - expected_cash_centavos
            AND expected_pix_centavos IS NOT NULL
            AND counted_pix_centavos IS NOT NULL
            AND counted_pix_centavos BETWEEN -99999999 AND 99999999
            AND difference_pix_centavos = counted_pix_centavos - expected_pix_centavos
            AND expected_card_centavos IS NOT NULL
            AND counted_card_centavos IS NOT NULL
            AND counted_card_centavos BETWEEN -99999999 AND 99999999
            AND difference_card_centavos = counted_card_centavos - expected_card_centavos
        )
    )
) STRICT;

-- At most one non-closed session per register.
CREATE UNIQUE INDEX IF NOT EXISTS uq_pos_cash_sessions_open_per_register
    ON pos_cash_sessions (establishment_id, cash_register_id)
    WHERE state <> 'closed';

CREATE INDEX IF NOT EXISTS idx_pos_cash_sessions_est_state
    ON pos_cash_sessions (establishment_id, state, opened_at DESC);

CREATE TRIGGER IF NOT EXISTS pos_cash_sessions_no_reopen_closed
BEFORE UPDATE OF state ON pos_cash_sessions
WHEN OLD.state = 'closed'
BEGIN SELECT RAISE(ABORT, 'closed cash session cannot be reopened'); END;

CREATE TABLE IF NOT EXISTS pos_cash_session_transitions (
    establishment_id TEXT NOT NULL,
    cash_session_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK (version >= 2),
    from_state TEXT NOT NULL,
    to_state TEXT NOT NULL,
    actor_role TEXT NOT NULL,
    actor_account_id TEXT NOT NULL,
    reason TEXT NOT NULL DEFAULT '' CHECK (length(reason) <= 300),
    occurred_at TEXT NOT NULL,
    PRIMARY KEY (establishment_id, cash_session_id, version),
    FOREIGN KEY (establishment_id, cash_session_id)
        REFERENCES pos_cash_sessions(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE TRIGGER IF NOT EXISTS pos_cash_session_transitions_no_update
BEFORE UPDATE ON pos_cash_session_transitions
BEGIN SELECT RAISE(ABORT, 'cash session transitions are append-only'); END;

CREATE TRIGGER IF NOT EXISTS pos_cash_session_transitions_no_delete
BEFORE DELETE ON pos_cash_session_transitions
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'cash session transitions are append-only'); END;

-- Immutable drawer cash movements; expected cash reconciles strictly from these rows.
CREATE TABLE IF NOT EXISTS pos_cash_movements (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    cash_session_id TEXT NOT NULL,
    operator_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('opening_float', 'supply', 'withdrawal', 'cash_sale', 'cash_refund')),
    amount_centavos INTEGER NOT NULL CHECK (amount_centavos >= 0),
    gross_centavos INTEGER NOT NULL CHECK (gross_centavos >= amount_centavos),
    change_centavos INTEGER NOT NULL DEFAULT 0 CHECK (change_centavos >= 0),
    reason TEXT NOT NULL DEFAULT '' CHECK (length(reason) <= 200),
    approved_by_account_id TEXT REFERENCES accounts(id) ON DELETE RESTRICT,
    reference_kind TEXT CHECK (reference_kind IS NULL OR reference_kind IN ('order', 'order_refund', 'table_bill')),
    reference_id TEXT,
    idempotency_key TEXT CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 128),
    created_at TEXT NOT NULL,
    UNIQUE (establishment_id, idempotency_key),
    CHECK (kind = 'opening_float' OR amount_centavos > 0),
    -- What a person typed is capped, and only a supply or withdrawal carries a form key.
    CHECK (kind IN ('cash_sale', 'cash_refund') OR amount_centavos <= 99999999),
    CHECK ((kind IN ('supply', 'withdrawal')) = (idempotency_key IS NOT NULL)),
    CHECK (amount_centavos = gross_centavos - change_centavos),
    CHECK (kind = 'cash_sale' OR change_centavos = 0),
    FOREIGN KEY (establishment_id, cash_session_id)
        REFERENCES pos_cash_sessions(establishment_id, id),
    FOREIGN KEY (establishment_id, operator_id)
        REFERENCES pos_operators(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_cash_movements_session
    ON pos_cash_movements (establishment_id, cash_session_id, created_at, id);

CREATE TRIGGER IF NOT EXISTS pos_cash_movements_require_open_session
BEFORE INSERT ON pos_cash_movements
WHEN NOT EXISTS (
    SELECT 1 FROM pos_cash_sessions
    WHERE id = NEW.cash_session_id
      AND establishment_id = NEW.establishment_id
      AND state = 'open'
)
BEGIN SELECT RAISE(ABORT, 'cash movements require an open session'); END;

CREATE TRIGGER IF NOT EXISTS pos_cash_movements_no_update
BEFORE UPDATE ON pos_cash_movements
BEGIN SELECT RAISE(ABORT, 'cash movements are immutable'); END;

CREATE TRIGGER IF NOT EXISTS pos_cash_movements_no_delete
BEFORE DELETE ON pos_cash_movements
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'cash movements are immutable'); END;

-- Counter sale link to Commerce Core `orders` (channel = 'counter').
CREATE TABLE IF NOT EXISTS pos_sales (
    order_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    cash_session_id TEXT NOT NULL,
    operator_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 128),
    line_discount_total_centavos INTEGER NOT NULL DEFAULT 0 CHECK (line_discount_total_centavos >= 0),
    order_discount_centavos INTEGER NOT NULL DEFAULT 0 CHECK (order_discount_centavos >= 0),
    discount_reason TEXT NOT NULL DEFAULT '' CHECK (length(discount_reason) <= 160),
    discount_approved_by_account_id TEXT REFERENCES accounts(id) ON DELETE RESTRICT,
    total_change_centavos INTEGER NOT NULL DEFAULT 0 CHECK (total_change_centavos >= 0),
    created_at TEXT NOT NULL,
    UNIQUE (establishment_id, idempotency_key),
    UNIQUE (establishment_id, order_id),
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES orders(establishment_id, id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, cash_session_id)
        REFERENCES pos_cash_sessions(establishment_id, id),
    FOREIGN KEY (establishment_id, operator_id)
        REFERENCES pos_operators(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_sales_session
    ON pos_sales (establishment_id, cash_session_id, created_at DESC);

-- Per-line discount snapshot (for receipts and future fiscal domain consumption).
CREATE TABLE IF NOT EXISTS pos_sale_line_discounts (
    establishment_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    order_item_id TEXT NOT NULL,
    gross_line_centavos INTEGER NOT NULL CHECK (gross_line_centavos >= 0),
    discount_kind TEXT NOT NULL CHECK (discount_kind IN ('none', 'fixed', 'bps')),
    discount_value INTEGER NOT NULL CHECK (discount_value >= 0),
    discount_centavos INTEGER NOT NULL CHECK (discount_centavos BETWEEN 0 AND gross_line_centavos),
    net_line_centavos INTEGER NOT NULL CHECK (net_line_centavos = gross_line_centavos - discount_centavos),
    PRIMARY KEY (establishment_id, order_item_id),
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES pos_sales(establishment_id, order_id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, order_item_id)
        REFERENCES order_items(establishment_id, id) ON DELETE CASCADE
) STRICT;

-- Split tender breakdown subordinate to the unique live Commerce Core `order_payments` row.
CREATE TABLE IF NOT EXISTS pos_sale_tenders (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    payment_id TEXT NOT NULL,
    method TEXT NOT NULL CHECK (method IN ('cash', 'pix', 'card')),
    amount_centavos INTEGER NOT NULL CHECK (amount_centavos > 0),
    tendered_centavos INTEGER NOT NULL CHECK (tendered_centavos BETWEEN amount_centavos AND 99999999),
    change_centavos INTEGER NOT NULL CHECK (change_centavos = tendered_centavos - amount_centavos),
    created_at TEXT NOT NULL,
    CHECK (method = 'cash' OR change_centavos = 0),
    UNIQUE (establishment_id, id),
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES pos_sales(establishment_id, order_id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, payment_id)
        REFERENCES order_payments(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_sale_tenders_order
    ON pos_sale_tenders (establishment_id, order_id, created_at, id);

CREATE TRIGGER IF NOT EXISTS pos_sale_tenders_no_update
BEFORE UPDATE ON pos_sale_tenders
BEGIN SELECT RAISE(ABORT, 'pos sale tenders are immutable'); END;

CREATE TRIGGER IF NOT EXISTS pos_sale_tenders_no_delete
BEFORE DELETE ON pos_sale_tenders
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'pos sale tenders are immutable'); END;

-- Per-method refund allocation linked to Commerce Core `payment_refunds`. The session is the
-- one open where the refund was made, whatever the method, or NULL when there was none.
CREATE TABLE IF NOT EXISTS pos_sale_tender_refunds (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    payment_refund_id TEXT NOT NULL,
    tender_id TEXT,
    method TEXT NOT NULL CHECK (method IN ('cash', 'pix', 'card')),
    amount_centavos INTEGER NOT NULL CHECK (amount_centavos > 0),
    cash_session_id TEXT,
    actor_account_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES pos_sales(establishment_id, order_id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, tender_id)
        REFERENCES pos_sale_tenders(establishment_id, id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, cash_session_id)
        REFERENCES pos_cash_sessions(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_sale_tender_refunds_order
    ON pos_sale_tender_refunds (establishment_id, order_id, created_at, id);

CREATE INDEX IF NOT EXISTS idx_pos_sale_tender_refunds_session
    ON pos_sale_tender_refunds (establishment_id, cash_session_id, created_at);

CREATE TRIGGER IF NOT EXISTS pos_sale_tender_refunds_no_update
BEFORE UPDATE ON pos_sale_tender_refunds
BEGIN SELECT RAISE(ABORT, 'pos tender refunds are immutable'); END;

CREATE TRIGGER IF NOT EXISTS pos_sale_tender_refunds_no_delete
BEFORE DELETE ON pos_sale_tender_refunds
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'pos tender refunds are immutable'); END;

-- Monotonic per-establishment receipt counter.
CREATE TABLE IF NOT EXISTS pos_receipt_sequences (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    last_number INTEGER NOT NULL CHECK (last_number >= 1)
) STRICT;

-- Immutable non-fiscal receipt snapshot (only `reprint_count` may advance by +1).
CREATE TABLE IF NOT EXISTS pos_receipts (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    order_id TEXT NOT NULL,
    receipt_number INTEGER NOT NULL CHECK (receipt_number >= 1),
    kind TEXT NOT NULL CHECK (kind IN ('sale', 'cancellation')),
    locale TEXT NOT NULL CHECK (locale IN ('pt-BR', 'en', 'es')),
    non_fiscal_label TEXT NOT NULL CHECK (length(trim(non_fiscal_label)) BETWEEN 1 AND 80),
    snapshot_json TEXT NOT NULL CHECK (json_valid(snapshot_json)),
    reprint_count INTEGER NOT NULL DEFAULT 0 CHECK (reprint_count >= 0),
    issued_at TEXT NOT NULL,
    UNIQUE (establishment_id, receipt_number),
    UNIQUE (establishment_id, order_id, kind),
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES pos_sales(establishment_id, order_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_receipts_order
    ON pos_receipts (establishment_id, order_id);

CREATE TRIGGER IF NOT EXISTS pos_receipts_immutable_fields
BEFORE UPDATE OF id, establishment_id, order_id, receipt_number, kind,
    locale, non_fiscal_label, snapshot_json, issued_at ON pos_receipts
BEGIN SELECT RAISE(ABORT, 'pos receipts are immutable'); END;

CREATE TRIGGER IF NOT EXISTS pos_receipts_monotonic_reprint
BEFORE UPDATE OF reprint_count ON pos_receipts
WHEN NEW.reprint_count <> OLD.reprint_count + 1
BEGIN SELECT RAISE(ABORT, 'receipt reprint count may only increment by 1'); END;

CREATE TRIGGER IF NOT EXISTS pos_receipts_no_delete
BEFORE DELETE ON pos_receipts
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'pos receipts are immutable'); END;

-- Basic stock control (negative balances allowed with low-stock warning).
CREATE TABLE IF NOT EXISTS pos_stock_items (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    product_id TEXT,
    name TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 80),
    unit TEXT NOT NULL DEFAULT 'un' CHECK (length(trim(unit)) BETWEEN 1 AND 16),
    balance_units INTEGER NOT NULL DEFAULT 0,
    low_stock_threshold INTEGER NOT NULL DEFAULT 5 CHECK (low_stock_threshold BETWEEN 0 AND 1000000),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, name),
    UNIQUE (establishment_id, id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS uq_pos_stock_items_product
    ON pos_stock_items (establishment_id, product_id)
    WHERE product_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS pos_stock_movements (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    stock_item_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('entry', 'sale', 'sale_reversal', 'adjustment', 'loss')),
    delta_units INTEGER NOT NULL CHECK (delta_units <> 0 AND delta_units BETWEEN -1000000 AND 1000000),
    reason TEXT NOT NULL DEFAULT '' CHECK (length(reason) <= 160),
    reference_order_id TEXT,
    actor_account_id TEXT NOT NULL,
    idempotency_key TEXT CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 128),
    created_at TEXT NOT NULL,
    UNIQUE (establishment_id, idempotency_key),
    -- A movement typed in a form carries its key. The first entry of an item comes with the item.
    CHECK (kind NOT IN ('adjustment', 'loss') OR idempotency_key IS NOT NULL),
    CHECK (kind NOT IN ('sale', 'sale_reversal') OR idempotency_key IS NULL),
    FOREIGN KEY (establishment_id, stock_item_id)
        REFERENCES pos_stock_items(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_stock_movements_item
    ON pos_stock_movements (establishment_id, stock_item_id, created_at DESC, id);

CREATE TRIGGER IF NOT EXISTS pos_stock_movements_no_update
BEFORE UPDATE ON pos_stock_movements
BEGIN SELECT RAISE(ABORT, 'stock movements are append-only'); END;

CREATE TRIGGER IF NOT EXISTS pos_stock_movements_no_delete
BEFORE DELETE ON pos_stock_movements
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'stock movements are append-only'); END;

-- Table bills settled via `TableBillClosed` (unattributed if settling operator had no open session).
CREATE TABLE IF NOT EXISTS pos_table_bill_attributions (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    table_session_id TEXT NOT NULL,
    cash_session_id TEXT,
    settled_by_account_id TEXT,
    total_centavos INTEGER NOT NULL CHECK (total_centavos >= 0),
    cash_centavos INTEGER NOT NULL CHECK (cash_centavos >= 0),
    pix_centavos INTEGER NOT NULL CHECK (pix_centavos >= 0),
    card_centavos INTEGER NOT NULL CHECK (card_centavos >= 0),
    attributed_at TEXT NOT NULL,
    UNIQUE (establishment_id, table_session_id),
    FOREIGN KEY (establishment_id, cash_session_id)
        REFERENCES pos_cash_sessions(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_table_bill_unattributed
    ON pos_table_bill_attributions (establishment_id, cash_session_id)
    WHERE cash_session_id IS NULL;

-- Refunds of table payments whose bill was attributed. The amounts of the attribution are
-- already net of the ones made before it (`in_bill = 1`), so each refund counts once.
CREATE TABLE IF NOT EXISTS pos_table_bill_refunds (
    payment_refund_id TEXT PRIMARY KEY NOT NULL REFERENCES payment_refunds(id) ON DELETE CASCADE,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    table_session_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    method TEXT NOT NULL CHECK (method IN ('cash', 'pix', 'card')),
    amount_centavos INTEGER NOT NULL CHECK (amount_centavos > 0),
    in_bill INTEGER NOT NULL CHECK (in_bill IN (0, 1)),
    cash_session_id TEXT,
    refunded_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    CHECK (in_bill = 0 OR cash_session_id IS NULL),
    FOREIGN KEY (establishment_id, table_session_id)
        REFERENCES pos_table_bill_attributions(establishment_id, table_session_id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, cash_session_id)
        REFERENCES pos_cash_sessions(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_table_bill_refunds_session
    ON pos_table_bill_refunds (establishment_id, cash_session_id, created_at)
    WHERE in_bill = 0;
