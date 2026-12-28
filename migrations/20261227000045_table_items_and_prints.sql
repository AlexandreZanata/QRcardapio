-- Expand-only append-only print record for QR Tables paper order tickets (ADR-029, ADR-010).
-- Idempotent, STRICT, tenant-cascading table with composite foreign key to orders.

CREATE TABLE IF NOT EXISTS table_order_prints (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    order_id TEXT NOT NULL,
    copy_number INTEGER NOT NULL CHECK (copy_number >= 1),
    printed_by_account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    printed_at TEXT NOT NULL,
    UNIQUE (establishment_id, order_id, copy_number),
    FOREIGN KEY (establishment_id, order_id) REFERENCES orders(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_table_order_prints_order
    ON table_order_prints (establishment_id, order_id, copy_number DESC);

CREATE TRIGGER IF NOT EXISTS table_order_prints_append_only_update
BEFORE UPDATE ON table_order_prints
BEGIN SELECT RAISE(ABORT, 'table order prints are append-only'); END;

CREATE TRIGGER IF NOT EXISTS table_order_prints_append_only_delete
BEFORE DELETE ON table_order_prints
WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)
BEGIN SELECT RAISE(ABORT, 'table order prints are append-only'); END;
