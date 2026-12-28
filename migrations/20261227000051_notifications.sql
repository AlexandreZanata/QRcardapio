-- Expand-only general Web Push notifications (QR Core component `notifications`, ADR-035, ADR-010).
-- Additive, idempotent, STRICT, tenant-cascading tables. Existing `commerce_push_*` tables stay
-- untouched so the previous binary never sends new-order text for other notification kinds.

-- A device without endpoint and keys keeps only its choices: the push provider reported the
-- address as gone, and nothing is sent until the browser registers again.
CREATE TABLE IF NOT EXISTS notification_devices (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    surface TEXT NOT NULL,
    endpoint TEXT,
    p256dh TEXT,
    auth_secret TEXT,
    provider TEXT NOT NULL,
    browser TEXT NOT NULL,
    system TEXT NOT NULL,
    registered_at INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL,
    CHECK ((endpoint IS NULL) = (p256dh IS NULL) AND (endpoint IS NULL) = (auth_secret IS NULL)),
    UNIQUE (establishment_id, id),
    UNIQUE (establishment_id, endpoint)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_notification_devices_account
    ON notification_devices (establishment_id, account_id, last_used_at);

CREATE INDEX IF NOT EXISTS idx_notification_devices_endpoint
    ON notification_devices (endpoint);

CREATE TABLE IF NOT EXISTS notification_device_kinds (
    establishment_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    PRIMARY KEY (device_id, kind),
    FOREIGN KEY (establishment_id, device_id)
        REFERENCES notification_devices(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE IF NOT EXISTS notification_order_subscriptions (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    endpoint TEXT NOT NULL,
    p256dh TEXT NOT NULL,
    auth_secret TEXT NOT NULL,
    provider TEXT NOT NULL,
    locale TEXT NOT NULL,
    registered_at INTEGER NOT NULL,
    UNIQUE (establishment_id, id),
    UNIQUE (establishment_id, order_id, endpoint),
    FOREIGN KEY (establishment_id, order_id)
        REFERENCES orders(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_notification_order_subs_order
    ON notification_order_subscriptions (establishment_id, order_id, registered_at);

CREATE TABLE IF NOT EXISTS notification_queue (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    subject_key TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    assignment_no INTEGER,
    device_id TEXT,
    order_subscription_id TEXT,
    provider TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    available_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    lease_token TEXT,
    finished_at INTEGER,
    outcome TEXT,
    CHECK ((device_id IS NULL) <> (order_subscription_id IS NULL)),
    CHECK ((finished_at IS NULL) = (outcome IS NULL)),
    FOREIGN KEY (establishment_id, device_id)
        REFERENCES notification_devices(establishment_id, id) ON DELETE CASCADE,
    FOREIGN KEY (establishment_id, order_subscription_id)
        REFERENCES notification_order_subscriptions(establishment_id, id) ON DELETE CASCADE
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_notification_queue_device_subject
    ON notification_queue (device_id, subject_key)
    WHERE device_id IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_notification_queue_order_sub_subject
    ON notification_queue (order_subscription_id, subject_key)
    WHERE order_subscription_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_notification_queue_pending_expires
    ON notification_queue (expires_at)
    WHERE finished_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_notification_queue_pending_est_avail
    ON notification_queue (establishment_id, available_at)
    WHERE finished_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_notification_queue_pending_provider_avail
    ON notification_queue (provider, available_at, expires_at)
    WHERE finished_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_notification_queue_finished
    ON notification_queue (finished_at)
    WHERE finished_at IS NOT NULL;

-- LGPD erasure (ADR-035): fires before customer_privacy::erase deletes order_customers, so an
-- older binary erasing a customer also removes their order push subscriptions and queued rows.
CREATE TRIGGER IF NOT EXISTS notification_erase_customer
AFTER UPDATE OF erased_at ON customers
WHEN NEW.erased_at IS NOT NULL AND OLD.erased_at IS NULL
BEGIN
    DELETE FROM notification_order_subscriptions
    WHERE establishment_id = OLD.establishment_id
      AND order_id IN (
          SELECT order_id FROM order_customers
          WHERE establishment_id = OLD.establishment_id AND customer_id = OLD.id
      );
END;

DELETE FROM notification_order_subscriptions
WHERE EXISTS (
    SELECT 1 FROM order_delivery_details odd
    WHERE odd.establishment_id = notification_order_subscriptions.establishment_id
      AND odd.order_id = notification_order_subscriptions.order_id
      AND odd.erased_at IS NOT NULL
);
