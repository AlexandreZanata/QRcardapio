-- Expand-only modular subscription changes (ADR-010: additive, idempotent, rollback-tolerant).
-- Keeps commercial_contracts, commercial_contract_items and billing_checkouts immutable:
-- each add/remove/replace/cycle change writes a NEW commercial_contracts snapshot linked via
-- commercial_contract_supersessions and tracked in commercial_contract_changes.

CREATE TABLE IF NOT EXISTS commercial_contract_supersessions (
    contract_id TEXT PRIMARY KEY NOT NULL REFERENCES commercial_contracts(id) ON DELETE CASCADE,
    supersedes_contract_id TEXT NOT NULL REFERENCES commercial_contracts(id) ON DELETE RESTRICT,
    created_at TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS commercial_contract_changes (
    id TEXT PRIMARY KEY NOT NULL,
    environment TEXT NOT NULL CHECK (environment IN ('sandbox', 'production')),
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    subscription_id TEXT NOT NULL,
    from_contract_id TEXT NOT NULL REFERENCES commercial_contracts(id) ON DELETE RESTRICT,
    to_contract_id TEXT NOT NULL UNIQUE REFERENCES commercial_contracts(id) ON DELETE RESTRICT,
    change_kind TEXT NOT NULL CHECK (
        change_kind IN ('add_modules', 'remove_modules', 'replace_selection', 'change_cycle')
    ),
    effective_mode TEXT NOT NULL CHECK (effective_mode IN ('next_renewal', 'immediate')),
    effective_on TEXT NOT NULL,
    old_total_centavos INTEGER NOT NULL CHECK (old_total_centavos > 0),
    new_total_centavos INTEGER NOT NULL CHECK (new_total_centavos > 0),
    prorated_delta_centavos INTEGER NOT NULL CHECK (prorated_delta_centavos >= 0),
    status TEXT NOT NULL CHECK (status IN ('scheduled', 'pending_payment', 'applied', 'cancelled')),
    provider TEXT NOT NULL CHECK (provider IN ('asaas', 'stripe', 'inter')),
    provider_ref TEXT,
    requested_by_account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    created_at TEXT NOT NULL,
    applied_at TEXT,
    cancelled_at TEXT,
    CHECK (
        (effective_mode = 'next_renewal' AND prorated_delta_centavos = 0)
        OR effective_mode = 'immediate'
    ),
    CHECK ((status = 'applied') = (applied_at IS NOT NULL)),
    CHECK ((status = 'cancelled') = (cancelled_at IS NOT NULL))
) STRICT;

CREATE INDEX IF NOT EXISTS idx_commercial_contract_changes_est
    ON commercial_contract_changes (environment, establishment_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_commercial_contract_changes_sub
    ON commercial_contract_changes (environment, subscription_id, status);

CREATE UNIQUE INDEX IF NOT EXISTS uq_commercial_contract_changes_active
    ON commercial_contract_changes (environment, establishment_id)
    WHERE status IN ('scheduled', 'pending_payment');

-- Binds a specific confirmed gateway payment to the contract snapshot it settles
-- (subsequent renewals at the new consolidated price, or an immediate proration invoice).
CREATE TABLE IF NOT EXISTS billing_payment_contracts (
    environment TEXT NOT NULL CHECK (environment IN ('sandbox', 'production')),
    payment_id TEXT NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    subscription_id TEXT NOT NULL,
    contract_id TEXT NOT NULL REFERENCES commercial_contracts(id) ON DELETE RESTRICT,
    change_id TEXT REFERENCES commercial_contract_changes(id) ON DELETE RESTRICT,
    expected_centavos INTEGER NOT NULL CHECK (expected_centavos > 0),
    plan_months INTEGER NOT NULL CHECK (plan_months IN (1, 6, 12)),
    starts_on TEXT NOT NULL,
    ends_on TEXT NOT NULL,
    is_proration INTEGER NOT NULL CHECK (is_proration IN (0, 1)),
    recorded_at TEXT NOT NULL,
    PRIMARY KEY (environment, payment_id),
    CHECK (ends_on > starts_on),
    CHECK (is_proration = 0 OR change_id IS NOT NULL)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS idx_billing_payment_contracts_est
    ON billing_payment_contracts (environment, establishment_id, ends_on DESC);

-- Effective coverage per capability: combines initial checkout coverage with renewals and
-- immediate upgrade prorations bound through billing_payment_contracts. Reversing a payment
-- sets billing_payments.confirmed_centavos = NULL and immediately revokes its period.
CREATE VIEW IF NOT EXISTS commercial_effective_entitlement_periods AS
SELECT environment, establishment_id, contract_id, offer_code, capability,
       payment_id, starts_on, ends_on, renewing
FROM commercial_entitlement_periods
UNION ALL
SELECT pc.environment, pc.establishment_id, pc.contract_id, cap.offer_code, cap.capability,
       pc.payment_id, pc.starts_on, pc.ends_on,
       CASE
           WHEN EXISTS (
               SELECT 1 FROM billing_checkouts c
               WHERE c.environment = pc.environment
                 AND c.establishment_id = pc.establishment_id
                 AND c.subscription_id = pc.subscription_id
                 AND c.subscription_status = 'active'
           ) THEN 1
           ELSE 0
       END AS renewing
FROM billing_payment_contracts pc
CROSS JOIN billing_payments p INDEXED BY idx_billing_payments_subscription
CROSS JOIN commercial_contracts k
CROSS JOIN commercial_contract_capabilities cap
LEFT JOIN commercial_contract_changes ch ON ch.id = pc.change_id
WHERE p.environment = pc.environment
  AND p.subscription_id = pc.subscription_id
  AND p.payment_id = pc.payment_id
  AND k.id = pc.contract_id
  AND k.environment = pc.environment
  AND k.establishment_id = pc.establishment_id
  AND cap.contract_id = k.id
  AND p.confirmed_centavos IS NOT NULL
  AND p.confirmed_centavos = pc.expected_centavos
  AND (
      (pc.is_proration = 0 AND pc.expected_centavos = k.total_centavos)
      OR (
          pc.is_proration = 1
          AND ch.id = pc.change_id
          AND ch.status = 'applied'
          AND pc.expected_centavos = ch.prorated_delta_centavos
      )
  );
