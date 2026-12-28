-- QR Analytics Stage 4: duration aggregates, closed cash sessions, monthly goals, and the
-- QR Connect `analytics.read` credential scope (ADR-010, ADR-030).
-- Expand-only and idempotent. Existing tables and previous binaries remain untouched: the older
-- binary ignores these tables and never authenticates `analytics.read` (fails closed).

CREATE TABLE IF NOT EXISTS analytics_duration_aggregates (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    local_date TEXT NOT NULL,
    hour INTEGER NOT NULL CHECK (hour BETWEEN 0 AND 23),
    kind TEXT NOT NULL CHECK (kind IN ('ticket_prep', 'order_prep', 'courier_trip', 'order_delivery')),
    subject_id TEXT NOT NULL,
    samples INTEGER NOT NULL DEFAULT 0 CHECK (samples >= 0),
    total_seconds INTEGER NOT NULL DEFAULT 0 CHECK (total_seconds >= 0),
    max_seconds INTEGER NOT NULL DEFAULT 0 CHECK (max_seconds >= 0),
    b_le_15m INTEGER NOT NULL DEFAULT 0 CHECK (b_le_15m >= 0),
    b_15_30m INTEGER NOT NULL DEFAULT 0 CHECK (b_15_30m >= 0),
    b_30_45m INTEGER NOT NULL DEFAULT 0 CHECK (b_30_45m >= 0),
    b_gt_45m INTEGER NOT NULL DEFAULT 0 CHECK (b_gt_45m >= 0),
    PRIMARY KEY (establishment_id, local_date, hour, kind, subject_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS analytics_cash_sessions (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    cash_session_id TEXT NOT NULL,
    business_date TEXT NOT NULL,
    cash_register_id TEXT NOT NULL,
    opened_at TEXT NOT NULL,
    closed_at TEXT NOT NULL,
    expected_cash_centavos INTEGER NOT NULL,
    counted_cash_centavos INTEGER NOT NULL,
    difference_cash_centavos INTEGER NOT NULL,
    expected_pix_centavos INTEGER NOT NULL,
    counted_pix_centavos INTEGER NOT NULL,
    difference_pix_centavos INTEGER NOT NULL,
    expected_card_centavos INTEGER NOT NULL,
    counted_card_centavos INTEGER NOT NULL,
    difference_card_centavos INTEGER NOT NULL,
    sales_count INTEGER NOT NULL CHECK (sales_count >= 0),
    gross_sales_centavos INTEGER NOT NULL CHECK (gross_sales_centavos >= 0),
    discount_total_centavos INTEGER NOT NULL CHECK (discount_total_centavos >= 0),
    refunds_total_centavos INTEGER NOT NULL CHECK (refunds_total_centavos >= 0),
    PRIMARY KEY (establishment_id, cash_session_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS idx_analytics_cash_sessions_date
    ON analytics_cash_sessions (establishment_id, business_date DESC, closed_at DESC);

CREATE TABLE IF NOT EXISTS analytics_goals (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    month TEXT NOT NULL CHECK (length(month) = 7 AND month LIKE '____-__'),
    metric TEXT NOT NULL CHECK (metric IN ('net_sales', 'orders')),
    target INTEGER NOT NULL CHECK (target > 0),
    updated_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (establishment_id, month, metric)
) STRICT, WITHOUT ROWID;

-- Separate table because SQLite cannot alter the CHECK constraint on connect_credential_scopes.
CREATE TABLE IF NOT EXISTS connect_credential_analytics_scopes (
    credential_id TEXT NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK (scope IN ('analytics.read')),
    PRIMARY KEY (credential_id, scope),
    FOREIGN KEY (credential_id, establishment_id)
        REFERENCES connect_credentials(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_connect_analytics_scopes_est
    ON connect_credential_analytics_scopes (establishment_id, credential_id);
