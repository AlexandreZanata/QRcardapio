-- QR Loyalty (Phase 8) expand-only foundation (ADR-010).
-- All tables are STRICT, tenant-scoped by establishment_id, integer points/centavos only,
-- and contain zero customer PII (only customer_id references).

CREATE TABLE IF NOT EXISTS loyalty_programs (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL UNIQUE REFERENCES establishments(id) ON DELETE CASCADE,
    rule_version INTEGER NOT NULL DEFAULT 1 CHECK (rule_version >= 1),
    points_per_real INTEGER NOT NULL DEFAULT 1 CHECK (points_per_real >= 0 AND points_per_real <= 1000),
    min_eligible_centavos INTEGER NOT NULL DEFAULT 0 CHECK (min_eligible_centavos >= 0),
    expiration_days INTEGER NOT NULL DEFAULT 180 CHECK (expiration_days >= 1 AND expiration_days <= 3650),
    daily_manual_cap_points INTEGER NOT NULL DEFAULT 10000 CHECK (daily_manual_cap_points >= 1 AND daily_manual_cap_points <= 100000),
    timezone TEXT NOT NULL DEFAULT 'America/Sao_Paulo',
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'paused')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS loyalty_program_versions (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    program_id TEXT NOT NULL REFERENCES loyalty_programs(id) ON DELETE CASCADE,
    rule_version INTEGER NOT NULL CHECK (rule_version >= 1),
    points_per_real INTEGER NOT NULL,
    min_eligible_centavos INTEGER NOT NULL,
    expiration_days INTEGER NOT NULL,
    daily_manual_cap_points INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('active', 'paused')),
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    UNIQUE (establishment_id, rule_version)
) STRICT;

CREATE TRIGGER IF NOT EXISTS trg_loyalty_program_versions_no_update
BEFORE UPDATE ON loyalty_program_versions
BEGIN
    SELECT RAISE(ABORT, 'loyalty_program_versions is append-only');
END;

CREATE TRIGGER IF NOT EXISTS trg_loyalty_program_versions_no_delete
BEFORE DELETE ON loyalty_program_versions
BEGIN
    SELECT RAISE(ABORT, 'loyalty_program_versions is append-only');
END;

CREATE TABLE IF NOT EXISTS loyalty_wallets (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    customer_id TEXT NOT NULL REFERENCES customers(id) ON DELETE RESTRICT,
    balance_points INTEGER NOT NULL DEFAULT 0,
    next_seq INTEGER NOT NULL DEFAULT 1 CHECK (next_seq >= 1),
    consent_recorded_at TEXT NOT NULL,
    opened_at TEXT NOT NULL,
    closed_at TEXT,
    UNIQUE (establishment_id, customer_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_wallets_est_opened
    ON loyalty_wallets (establishment_id, opened_at DESC, id);

CREATE TABLE IF NOT EXISTS loyalty_ledger_entries (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    wallet_id TEXT NOT NULL REFERENCES loyalty_wallets(id) ON DELETE RESTRICT,
    seq INTEGER NOT NULL CHECK (seq >= 1),
    kind TEXT NOT NULL CHECK (kind IN (
        'manual_credit',
        'order_credit',
        'manual_debit',
        'redemption',
        'reversal',
        'expiration',
        'forfeiture'
    )),
    points INTEGER NOT NULL CHECK (points <> 0),
    source_event_id TEXT,
    idempotency_key TEXT,
    source_order_id TEXT,
    reverses_entry_id TEXT REFERENCES loyalty_ledger_entries(id) ON DELETE RESTRICT,
    redemption_id TEXT,
    campaign_id TEXT,
    rule_version INTEGER,
    expires_on TEXT,
    reason TEXT NOT NULL DEFAULT '',
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    occurred_at TEXT NOT NULL,
    UNIQUE (establishment_id, wallet_id, seq)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_loyalty_ledger_source_event
    ON loyalty_ledger_entries (source_event_id)
    WHERE source_event_id IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_loyalty_ledger_order_credit
    ON loyalty_ledger_entries (establishment_id, source_order_id)
    WHERE kind = 'order_credit' AND source_order_id IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_loyalty_ledger_idempotency
    ON loyalty_ledger_entries (establishment_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_loyalty_ledger_expiration_lot
    ON loyalty_ledger_entries (reverses_entry_id)
    WHERE kind = 'expiration' AND reverses_entry_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_loyalty_ledger_expiry_sweep
    ON loyalty_ledger_entries (expires_on, establishment_id, wallet_id, seq)
    WHERE kind IN ('manual_credit', 'order_credit') AND expires_on IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_loyalty_ledger_reversals
    ON loyalty_ledger_entries (establishment_id, reverses_entry_id)
    WHERE reverses_entry_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_loyalty_ledger_est_recent
    ON loyalty_ledger_entries (establishment_id, occurred_at DESC, id DESC);

CREATE TRIGGER IF NOT EXISTS trg_loyalty_ledger_no_update
BEFORE UPDATE ON loyalty_ledger_entries
BEGIN
    SELECT RAISE(ABORT, 'loyalty_ledger_entries is append-only');
END;

CREATE TRIGGER IF NOT EXISTS trg_loyalty_ledger_no_delete
BEFORE DELETE ON loyalty_ledger_entries
BEGIN
    SELECT RAISE(ABORT, 'loyalty_ledger_entries is append-only');
END;

CREATE TABLE IF NOT EXISTS loyalty_lot_allocations (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    debit_entry_id TEXT NOT NULL REFERENCES loyalty_ledger_entries(id) ON DELETE RESTRICT,
    credit_entry_id TEXT NOT NULL REFERENCES loyalty_ledger_entries(id) ON DELETE RESTRICT,
    points INTEGER NOT NULL CHECK (points > 0),
    created_at TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_alloc_credit
    ON loyalty_lot_allocations (establishment_id, credit_entry_id);

CREATE TRIGGER IF NOT EXISTS trg_loyalty_alloc_no_update
BEFORE UPDATE ON loyalty_lot_allocations
BEGIN
    SELECT RAISE(ABORT, 'loyalty_lot_allocations is append-only');
END;

CREATE TRIGGER IF NOT EXISTS trg_loyalty_alloc_no_delete
BEFORE DELETE ON loyalty_lot_allocations
BEGIN
    SELECT RAISE(ABORT, 'loyalty_lot_allocations is append-only');
END;

CREATE TABLE IF NOT EXISTS loyalty_order_eligibility (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    order_id TEXT NOT NULL,
    ineligible_at TEXT NOT NULL,
    PRIMARY KEY (establishment_id, order_id)
) STRICT;

CREATE TABLE IF NOT EXISTS loyalty_rewards (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('product', 'coupon', 'custom')),
    name TEXT NOT NULL,
    name_en TEXT NOT NULL DEFAULT '',
    name_es TEXT NOT NULL DEFAULT '',
    cost_points INTEGER NOT NULL CHECK (cost_points > 0),
    product_id TEXT REFERENCES products(id) ON DELETE SET NULL,
    coupon_value_centavos INTEGER CHECK (coupon_value_centavos IS NULL OR coupon_value_centavos >= 0),
    coupon_value_bps INTEGER CHECK (coupon_value_bps IS NULL OR (coupon_value_bps >= 0 AND coupon_value_bps <= 10000)),
    coupon_valid_days INTEGER NOT NULL DEFAULT 30 CHECK (coupon_valid_days >= 1 AND coupon_valid_days <= 365),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_rewards_est
    ON loyalty_rewards (establishment_id, is_active DESC, cost_points ASC, id);

CREATE TABLE IF NOT EXISTS loyalty_redemptions (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    wallet_id TEXT NOT NULL REFERENCES loyalty_wallets(id) ON DELETE RESTRICT,
    reward_id TEXT NOT NULL REFERENCES loyalty_rewards(id) ON DELETE RESTRICT,
    entry_id TEXT NOT NULL REFERENCES loyalty_ledger_entries(id) ON DELETE RESTRICT,
    code_hash TEXT,
    code_expires_on TEXT,
    fulfilled_at TEXT,
    voided_at TEXT,
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    CHECK (NOT (fulfilled_at IS NOT NULL AND voided_at IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_loyalty_redemptions_code_hash
    ON loyalty_redemptions (establishment_id, code_hash)
    WHERE code_hash IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_loyalty_redemptions_wallet
    ON loyalty_redemptions (establishment_id, wallet_id, created_at DESC, id);

CREATE TABLE IF NOT EXISTS loyalty_campaigns (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('multiplier', 'fixed_bonus')),
    multiplier_bps INTEGER CHECK (multiplier_bps IS NULL OR (multiplier_bps >= 10000 AND multiplier_bps <= 100000)),
    bonus_points INTEGER CHECK (bonus_points IS NULL OR (bonus_points >= 1 AND bonus_points <= 10000)),
    starts_on TEXT NOT NULL,
    ends_on TEXT NOT NULL,
    weekdays_mask INTEGER NOT NULL DEFAULT 127 CHECK (weekdays_mask >= 0 AND weekdays_mask <= 127),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_campaigns_est_dates
    ON loyalty_campaigns (establishment_id, is_active, starts_on, ends_on);
