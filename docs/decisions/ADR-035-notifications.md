# ADR-035 — General Phone Web Push Notifications

- **Status**: Accepted (QR Core `notifications` component; used by QR Delivery, QR Fleet, and QR Tables in `internal_preview`)
- **Date**: 2026-12-28
- **Migration**: `migrations/20261227000051_notifications.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`)

## Context

Previously only owners and managers received Web Push alerts, and only for new storefront orders (`OrderCreated`). The legacy tables (`commerce_push_subscriptions`, `commerce_push_deliveries`) tie foreign keys directly to `establishment_members` and `orders`, and their sender claims only `placed` orders and sends new-order copy. Waiters, cashiers, couriers, and storefront customers could not opt in, and no alerts existed for offers, manual assignments, trips, removals, cancellations, refunds, low ratings, table calls, or customer order updates.

## Decisions

1. **Leave legacy tables and consumer untouched (safe rollback)**: `commerce_push_subscriptions`, `commerce_push_deliveries`, and consumer `commerce.notifications` stay intact. The previous binary ignores the new `notification_*` tables and never sends misleading new-order text for other subjects.
2. **One general queue fed two ways**:
   - Outbox consumer `commerce.phone_notifications` (placed after `fleet.deliveries.order_completed`) queues `OrderCreated`, `OrderAccepted`, `OrderRejected`, `OrderReady`, `OrderCancelled`, and `PaymentRefunded`. No new event types or operations are added.
   - Direct savepoint-isolated inserts enqueue `courier_offer`, `courier_assigned`, `courier_trip`, `courier_removed`, `low_rating`, `table_call`, and `customer_on_the_way` so an enqueue failure never aborts the underlying operation.
   - First-start replay safety drops events older than their kind's lifetime and requires `registered_at <= occurred_at`.
   - Automatic acceptance moves an order out of `placed`, so `new_order` is skipped at send time (same behavior as the legacy sender).
   - External orders cancelled by the integration notify the team only when `reason_code == "consumer_request"`.
   - Suspended establishments keep sending notices for open orders (operations with `CompleteExisting`/`Allow`), while `FleetOfferAccept` and `PosSaleRegister` (counter refunds) are blocked by `authorize_with_catalog`.
   - Customer order notices continue after module expiry for orders already placed.
3. **Separate bounded per-provider sender**: `src/application/notifications/send.rs` polls read-only (`has_due`) before touching the write lock, claims up to 16 in flight (max 4 per provider: Google, Mozilla, Apple, Windows; max 3 in flight per establishment), checks live role/entitlement and subject truth after the commit, sends outside any transaction with `Urgency: high` for offer, manual assignment, trip, new order, and table call (`normal` for all other kinds), and clamps TTL to `0..=86_400`. The legacy sender keeps its `0..=60` clamp without an `Urgency` header.
4. **Device and subscription lifecycle**:
   - Enabled kinds are stored explicitly (`notification_device_kinds`); newly added modules do not ring unasked.
   - Limits: 5 devices per person per establishment and 2 subscriptions per order; exceeding replaces the least recently used (or oldest) row.
   - Registering an endpoint with identical `p256dh` and `auth_secret` under another account removes the previous account's rows across all establishments (proving the same browser changed user). Differing keys for another account in the same unit return `409`.
   - Live role changes are enforced at send time via `team_access::member_role`; the minute sweep in `jobs::run_once` deletes roleless devices, finishes expired rows, prunes rows 7 days past completion, and removes order subscriptions 10 minutes after end (when nothing waits), 24 h after end, or 20 days after registration.
   - `notification_erase_customer` trigger deletes customer order subscriptions when `customers.erased_at` is set, including when an older binary erases a customer.
5. **Workers and courier manifest**:
   - One shared `static/js/notify-worker.js` serves `/dashboard/notifications/sw.js` and `/courier/notifications/sw.js` with prepended `PATHS` and `HOME`, no `fetch` handler, no cache, and default scopes. `/courier/sw.js` is intentionally left without `Service-Worker-Allowed` so its unversioned `/static/` cache is not activated.
   - `/courier/manifest.webmanifest` gains `crossorigin="use-credentials"`, `"id": "/courier"`, `"scope": "/courier"`, and the app icons so mobile browsers can install the PWA and receive push on iOS.
   - Storefront customer push lives in `static/js/storefront-notify.js`, lazy-loaded via `import()` from `storefront-tracking.js` only when `notify_key` is returned, `#sf-track-notify` exists, and `cancel_token` is present. Stopping one order deletes only that order's server row and never calls `unsubscribe()`.
6. **Tables and personal data** (for export/privacy review):
   - `notification_devices`: yes (browser push endpoint, encryption keys, coarse browser/system hint, account reference; excluded from customer/business export).
   - `notification_device_kinds`: no (device id and enabled kind codes only).
   - `notification_order_subscriptions`: yes (customer browser push endpoint, encryption keys, locale; deleted on LGPD erasure; excluded from export).
   - `notification_queue`: no (technical ids, timestamps, attempts, and outcomes only).
7. **Server key generation**: `qrcardapio push generate-key --output <path>` writes a P-256 PKCS#8 DER key atomically with mode `0600` (`create_new`), refusing to overwrite, and prints only `path=` and `public_key=`.
