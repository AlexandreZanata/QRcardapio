-- Expand-only order ratings, coupon rules, loyalty tiers and birthday bonus (ADR-028, ADR-010).
-- Additive, idempotent, STRICT, tenant-cascading tables with composite tenant foreign keys
-- where the parent allows it. No existing table is altered.

CREATE TABLE IF NOT EXISTS order_ratings (
    order_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    stars INTEGER NOT NULL CHECK (stars BETWEEN 1 AND 5),
    comment TEXT NOT NULL DEFAULT '' CHECK (length(comment) <= 500),
    reply TEXT NOT NULL DEFAULT '' CHECK (length(reply) <= 500),
    replied_at TEXT,
    replied_by_account_id TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    hidden_at TEXT,
    hidden_by_account_id TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, order_id) REFERENCES orders(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_order_ratings_est_created
    ON order_ratings (establishment_id, created_at DESC, order_id);

CREATE TABLE IF NOT EXISTS delivery_rating_settings (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    show_average INTEGER NOT NULL DEFAULT 0 CHECK (show_average IN (0, 1)),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS delivery_rating_audit (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('reply', 'edit_reply', 'hide', 'unhide')),
    actor_account_id TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY (establishment_id, order_id) REFERENCES orders(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_delivery_rating_audit_est_order
    ON delivery_rating_audit (establishment_id, order_id, created_at DESC);

-- Fail-closed rollback design: coupons with any row here are stored with coupons.is_active = 0
-- so the previous binary never applies a restricted coupon without checking its rules.
CREATE TABLE IF NOT EXISTS delivery_coupon_rules (
    coupon_id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    first_order_only INTEGER NOT NULL DEFAULT 0 CHECK (first_order_only IN (0, 1)),
    weekdays_mask INTEGER NOT NULL DEFAULT 127 CHECK (weekdays_mask BETWEEN 1 AND 127),
    start_minute INTEGER CHECK (start_minute IS NULL OR start_minute BETWEEN 0 AND 1439),
    end_minute INTEGER CHECK (end_minute IS NULL OR end_minute BETWEEN 0 AND 1439),
    free_delivery INTEGER NOT NULL DEFAULT 0 CHECK (free_delivery IN (0, 1)),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    updated_at TEXT NOT NULL,
    CHECK (
        (start_minute IS NULL AND end_minute IS NULL)
        OR (start_minute IS NOT NULL AND end_minute IS NOT NULL AND start_minute <> end_minute)
    ),
    FOREIGN KEY (establishment_id, coupon_id) REFERENCES coupons(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE IF NOT EXISTS loyalty_growth_settings (
    establishment_id TEXT PRIMARY KEY NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    tier_period_days INTEGER NOT NULL DEFAULT 365 CHECK (tier_period_days IN (90, 180, 365)),
    birthday_bonus_points INTEGER NOT NULL DEFAULT 0 CHECK (birthday_bonus_points BETWEEN 0 AND 10000),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS loyalty_tiers (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    name_pt TEXT NOT NULL CHECK (length(trim(name_pt)) BETWEEN 1 AND 40),
    name_en TEXT NOT NULL DEFAULT '' CHECK (length(name_en) <= 40),
    name_es TEXT NOT NULL DEFAULT '' CHECK (length(name_es) <= 40),
    min_points INTEGER NOT NULL CHECK (min_points >= 0 AND min_points <= 10000000),
    multiplier_bps INTEGER NOT NULL CHECK (multiplier_bps BETWEEN 10000 AND 50000),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (establishment_id, min_points)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_tiers_est_min
    ON loyalty_tiers (establishment_id, min_points ASC, id);

-- Side table for separate tier/birthday bonus ledger entries (uses existing order_credit kind
-- with NULL source_event_id and NULL source_order_id so the ledger stays rollback-compatible).
CREATE TABLE IF NOT EXISTS loyalty_bonus_entries (
    entry_id TEXT PRIMARY KEY NOT NULL REFERENCES loyalty_ledger_entries(id) ON DELETE RESTRICT,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    wallet_id TEXT NOT NULL REFERENCES loyalty_wallets(id) ON DELETE RESTRICT,
    bonus_kind TEXT NOT NULL CHECK (bonus_kind IN ('tier_bonus', 'birthday_bonus')),
    order_id TEXT,
    base_points INTEGER NOT NULL DEFAULT 0 CHECK (base_points >= 0),
    multiplier_bps INTEGER NOT NULL DEFAULT 10000 CHECK (multiplier_bps BETWEEN 10000 AND 50000),
    tier_id TEXT,
    tier_name_pt TEXT NOT NULL DEFAULT '',
    tier_name_en TEXT NOT NULL DEFAULT '',
    tier_name_es TEXT NOT NULL DEFAULT '',
    bonus_year INTEGER,
    created_at TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_bonus_entries_est_order
    ON loyalty_bonus_entries (establishment_id, order_id)
    WHERE order_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_loyalty_bonus_entries_est_wallet
    ON loyalty_bonus_entries (establishment_id, wallet_id);

CREATE TRIGGER IF NOT EXISTS trg_loyalty_bonus_entries_no_update
BEFORE UPDATE ON loyalty_bonus_entries
BEGIN
    SELECT RAISE(ABORT, 'loyalty_bonus_entries is append-only');
END;

CREATE TRIGGER IF NOT EXISTS trg_loyalty_bonus_entries_no_delete
BEFORE DELETE ON loyalty_bonus_entries
BEGIN
    SELECT RAISE(ABORT, 'loyalty_bonus_entries is append-only');
END;

CREATE TABLE IF NOT EXISTS loyalty_birthdays (
    wallet_id TEXT PRIMARY KEY NOT NULL REFERENCES loyalty_wallets(id) ON DELETE RESTRICT,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    birth_day INTEGER NOT NULL CHECK (birth_day BETWEEN 1 AND 31),
    birth_month INTEGER NOT NULL CHECK (birth_month BETWEEN 1 AND 12),
    consent_recorded_at TEXT NOT NULL,
    updated_by_source TEXT NOT NULL CHECK (updated_by_source IN ('customer', 'staff')),
    updated_by_account_id TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    updated_at TEXT NOT NULL,
    CHECK (
        (birth_month IN (1, 3, 5, 7, 8, 10, 12) AND birth_day <= 31)
        OR (birth_month IN (4, 6, 9, 11) AND birth_day <= 30)
        OR (birth_month = 2 AND birth_day <= 29)
    )
) STRICT;

CREATE INDEX IF NOT EXISTS idx_loyalty_birthdays_est_md
    ON loyalty_birthdays (establishment_id, birth_month, birth_day);

-- LGPD erasure fires before order_customers is deleted, so even an older binary
-- blanks rating comments/replies and deletes loyalty birth dates automatically.
CREATE TRIGGER IF NOT EXISTS growth_erase_customer_data
AFTER UPDATE OF erased_at ON customers
WHEN NEW.erased_at IS NOT NULL AND OLD.erased_at IS NULL
BEGIN
    UPDATE order_ratings
    SET comment = '', reply = '', updated_at = NEW.erased_at
    WHERE establishment_id = OLD.establishment_id
      AND order_id IN (
          SELECT order_id FROM order_customers
          WHERE establishment_id = OLD.establishment_id AND customer_id = OLD.id
      );
    DELETE FROM loyalty_birthdays
    WHERE establishment_id = OLD.establishment_id
      AND wallet_id IN (
          SELECT id FROM loyalty_wallets
          WHERE establishment_id = OLD.establishment_id AND customer_id = OLD.id
      );
END;
