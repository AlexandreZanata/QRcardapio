-- Stage 3: QR Loyalty private customer card links, immutable redemption snapshots,
-- and Delivery checkout coupon consumption tracking.
-- Expand-only and idempotent (ADR-010, ADR-024): new STRICT tables only, no ALTER TABLE.

CREATE TABLE IF NOT EXISTS loyalty_card_links (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    wallet_id TEXT NOT NULL REFERENCES loyalty_wallets(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL CHECK (length(token_hash) = 64),
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    revoked_at TEXT,
    UNIQUE (token_hash)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_loyalty_card_links_active_wallet
    ON loyalty_card_links (wallet_id)
    WHERE revoked_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_loyalty_card_links_est_wallet
    ON loyalty_card_links (establishment_id, wallet_id, created_at DESC);

CREATE TABLE IF NOT EXISTS loyalty_redemption_snapshots (
    redemption_id TEXT PRIMARY KEY REFERENCES loyalty_redemptions(id) ON DELETE RESTRICT,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    wallet_id TEXT NOT NULL REFERENCES loyalty_wallets(id) ON DELETE RESTRICT,
    reward_kind TEXT NOT NULL CHECK (reward_kind IN ('product', 'coupon', 'custom')),
    reward_name TEXT NOT NULL,
    reward_name_en TEXT NOT NULL DEFAULT '',
    reward_name_es TEXT NOT NULL DEFAULT '',
    cost_points INTEGER NOT NULL CHECK (cost_points > 0),
    coupon_value_centavos INTEGER CHECK (coupon_value_centavos IS NULL OR coupon_value_centavos >= 0),
    coupon_value_bps INTEGER CHECK (coupon_value_bps IS NULL OR (coupon_value_bps >= 0 AND coupon_value_bps <= 10000)),
    source TEXT NOT NULL CHECK (source IN ('staff', 'card')),
    redeemed_on TEXT NOT NULL,
    created_at TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_redemption_snapshots_card_day
    ON loyalty_redemption_snapshots (establishment_id, wallet_id, source, redeemed_on);

CREATE TRIGGER IF NOT EXISTS trg_loyalty_redemption_snapshots_no_update
BEFORE UPDATE ON loyalty_redemption_snapshots
BEGIN
    SELECT RAISE(ABORT, 'loyalty_redemption_snapshots is append-only');
END;

CREATE TRIGGER IF NOT EXISTS trg_loyalty_redemption_snapshots_no_delete
BEFORE DELETE ON loyalty_redemption_snapshots
BEGIN
    SELECT RAISE(ABORT, 'loyalty_redemption_snapshots is append-only');
END;

CREATE TABLE IF NOT EXISTS loyalty_coupon_order_uses (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    redemption_id TEXT NOT NULL REFERENCES loyalty_redemptions(id) ON DELETE RESTRICT,
    order_id TEXT NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    status TEXT NOT NULL CHECK (status IN ('consumed', 'released')),
    consumed_at TEXT NOT NULL,
    released_at TEXT,
    UNIQUE (order_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_loyalty_coupon_order_uses_active_redemption
    ON loyalty_coupon_order_uses (redemption_id)
    WHERE status = 'consumed';

CREATE INDEX IF NOT EXISTS idx_loyalty_coupon_order_uses_est_redemption
    ON loyalty_coupon_order_uses (establishment_id, redemption_id, status);
