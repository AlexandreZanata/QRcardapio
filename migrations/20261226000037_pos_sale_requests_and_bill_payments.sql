-- QR POS: content of each sale submission, and one row per payment of an attributed table bill.
-- Expand-only and idempotent (ADR-010, ADR-016): new tables and a trigger, no ALTER TABLE.

-- Hash of the content a sale was registered with, so the same key with other content is
-- refused. A sale without a row, stored by an earlier binary, is replayed as before.
CREATE TABLE IF NOT EXISTS pos_sale_requests (
    order_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    request_hash TEXT NOT NULL CHECK (length(request_hash) = 64),
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES pos_sales(establishment_id, order_id) ON DELETE CASCADE
) STRICT;

-- `in_bill = 1`: the attribution already counts the payment. `in_bill = 0`: it was confirmed
-- after the attribution, and `cash_session_id` is the drawer that took it, if any. Amounts are
-- net of the refunds made before the row, which `pos_table_bill_refunds` marks as `in_bill`.
CREATE TABLE IF NOT EXISTS pos_table_bill_payments (
    payment_id TEXT PRIMARY KEY NOT NULL REFERENCES order_payments(id) ON DELETE CASCADE,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    table_session_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    method TEXT NOT NULL CHECK (method IN ('cash', 'pix', 'card')),
    amount_centavos INTEGER NOT NULL CHECK (amount_centavos >= 0),
    in_bill INTEGER NOT NULL CHECK (in_bill IN (0, 1)),
    cash_session_id TEXT,
    confirmed_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    CHECK (in_bill = 0 OR cash_session_id IS NULL),
    FOREIGN KEY (establishment_id, table_session_id)
        REFERENCES pos_table_bill_attributions(establishment_id, table_session_id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, cash_session_id)
        REFERENCES pos_cash_sessions(establishment_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pos_table_bill_payments_session
    ON pos_table_bill_payments (establishment_id, cash_session_id, created_at)
    WHERE in_bill = 0;

-- Marks what an attribution counts in the same statement that writes it. In a trigger, the
-- bills attributed by an earlier binary after a rollback are marked too, and no payment of
-- theirs is taken for a late one later.
CREATE TRIGGER IF NOT EXISTS pos_table_bill_payments_in_bill
AFTER INSERT ON pos_table_bill_attributions
BEGIN
    INSERT OR IGNORE INTO pos_table_bill_payments (
        payment_id, establishment_id, table_session_id, order_id, method,
        amount_centavos, in_bill, cash_session_id, confirmed_at, created_at
    )
    SELECT p.id, p.establishment_id, NEW.table_session_id, p.order_id,
           CASE p.method WHEN 'cash' THEN 'cash' WHEN 'pix_on_delivery' THEN 'pix' ELSE 'card' END,
           p.amount_centavos - p.refunded_centavos, 1, NULL,
           COALESCE((
               SELECT t.occurred_at FROM order_payment_transitions t
               WHERE t.establishment_id = p.establishment_id AND t.payment_id = p.id
                 AND t.to_state = 'confirmed'
           ), NEW.attributed_at),
           NEW.attributed_at
    FROM table_session_orders o
    JOIN order_payments p ON p.establishment_id = o.establishment_id AND p.order_id = o.order_id
    WHERE o.establishment_id = NEW.establishment_id AND o.session_id = NEW.table_session_id
      AND p.state IN ('confirmed', 'partially_refunded', 'refunded');
END;

-- The same for the bills attributed before this migration.
INSERT OR IGNORE INTO pos_table_bill_payments (
    payment_id, establishment_id, table_session_id, order_id, method,
    amount_centavos, in_bill, cash_session_id, confirmed_at, created_at
)
SELECT p.id, p.establishment_id, b.table_session_id, p.order_id,
       CASE p.method WHEN 'cash' THEN 'cash' WHEN 'pix_on_delivery' THEN 'pix' ELSE 'card' END,
       p.amount_centavos - COALESCE((
           SELECT SUM(k.amount_centavos) FROM pos_table_bill_refunds k
           JOIN payment_refunds r ON r.id = k.payment_refund_id
           WHERE r.establishment_id = p.establishment_id AND r.payment_id = p.id AND k.in_bill = 1
       ), 0),
       1, NULL, t.occurred_at, b.attributed_at
FROM pos_table_bill_attributions b
JOIN table_session_orders o
    ON o.establishment_id = b.establishment_id AND o.session_id = b.table_session_id
JOIN order_payments p ON p.establishment_id = o.establishment_id AND p.order_id = o.order_id
JOIN order_payment_transitions t
    ON t.establishment_id = p.establishment_id AND t.payment_id = p.id AND t.to_state = 'confirmed'
WHERE t.occurred_at <= b.attributed_at;
