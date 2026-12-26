-- Expand-only member invitations and Google OAuth invitation binding (ADR-022, ADR-010).
-- Raw invitation tokens are never persisted; only SHA-256 hex digests are stored.

CREATE TABLE IF NOT EXISTS member_invitations (
    id TEXT PRIMARY KEY,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE CHECK (length(token_hash) = 64),
    role TEXT NOT NULL
        CHECK (role IN ('manager', 'cashier', 'waiter', 'kitchen_operator', 'courier')),
    label TEXT NOT NULL DEFAULT '' CHECK (length(label) <= 60),
    courier_id TEXT,
    created_by_account_id TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    accepted_by_account_id TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    accepted_at TEXT,
    revoked_at TEXT,
    CHECK ((role = 'courier') = (courier_id IS NOT NULL)),
    FOREIGN KEY (courier_id, establishment_id)
        REFERENCES fleet_couriers(id, establishment_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_member_invitations_est_pending
    ON member_invitations (establishment_id, expires_at)
    WHERE accepted_at IS NULL AND revoked_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_member_invitations_cleanup
    ON member_invitations (accepted_at, revoked_at, expires_at);

-- Side table binding a pending Google OAuth flow to an invitation hash without ALTER TABLE
-- or storing raw tokens in SQLite. The browser holds the raw token in an HttpOnly cookie.
CREATE TABLE IF NOT EXISTS google_oauth_flow_invitations (
    state_hash TEXT PRIMARY KEY NOT NULL REFERENCES google_oauth_flows(state_hash) ON DELETE CASCADE,
    token_hash TEXT NOT NULL CHECK (length(token_hash) = 64)
) WITHOUT ROWID;

-- Free courier profiles whose account does not work as a courier here: it has no `courier` role, or
-- it owns or manages the establishment. The next person linked must choose location sharing again.
UPDATE fleet_courier_location_consents
SET opted_in = 0
WHERE opted_in = 1
  AND EXISTS (
      SELECT 1 FROM fleet_couriers c
      WHERE c.establishment_id = fleet_courier_location_consents.establishment_id
        AND c.id = fleet_courier_location_consents.courier_id
        AND c.account_id IS NOT NULL
        AND (
            NOT EXISTS (
                SELECT 1 FROM establishment_member_roles r
                WHERE r.establishment_id = c.establishment_id
                  AND r.account_id = c.account_id
                  AND r.member_role = 'courier'
            )
            OR EXISTS (
                SELECT 1 FROM establishment_members m
                WHERE m.establishment_id = c.establishment_id
                  AND m.account_id = c.account_id
            )
        )
  );

UPDATE fleet_couriers
SET account_id = NULL
WHERE account_id IS NOT NULL
  AND (
      NOT EXISTS (
          SELECT 1 FROM establishment_member_roles r
          WHERE r.establishment_id = fleet_couriers.establishment_id
            AND r.account_id = fleet_couriers.account_id
            AND r.member_role = 'courier'
      )
      OR EXISTS (
          SELECT 1 FROM establishment_members m
          WHERE m.establishment_id = fleet_couriers.establishment_id
            AND m.account_id = fleet_couriers.account_id
      )
  );
