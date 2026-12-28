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
   - A `new_order` notice waits while an `accept_up_to` run of the same order has not had its first try, 30 s at most, without using an attempt. If the automation accepted the order, the text says so ("accepted automatically"); if the order still waits for a person, the usual text goes out; if a person already accepted it, the notice is skipped. The legacy sender waits in the same way and then skips an accepted order.
   - External orders cancelled by the integration notify the team only when `reason_code == "consumer_request"`.
   - Suspended establishments keep sending notices for open orders (operations with `CompleteExisting`/`Allow`), while `FleetOfferAccept` and `PosSaleRegister` (counter refunds) are blocked by `authorize_with_catalog`.
   - Customer order notices continue after module expiry for orders already placed.
3. **Separate bounded per-provider sender**: `src/application/notifications/send.rs` polls read-only (`has_due`) before touching the write lock, claims up to 16 in flight (max 4 per provider: Google, Mozilla, Apple, Windows; max 3 in flight per establishment; a place is free again when its task ends in any way, a panic too), checks live role/entitlement and subject truth after the commit, sends outside any transaction with `Urgency: high` for offer, manual assignment, trip, new order, and table call (`normal` for all other kinds), and clamps TTL to `0..=86_400`. The legacy sender keeps its `0..=60` clamp without an `Urgency` header.
4. **Device and subscription lifecycle**:
   - Enabled kinds are stored explicitly (`notification_device_kinds`); newly added modules do not ring unasked.
   - Limits: 5 devices per person per establishment and 2 subscriptions per order; exceeding replaces the least recently used (or oldest) row.
   - Registering an endpoint with identical `p256dh` and `auth_secret` under another account removes the previous account's rows across all establishments (proving the same browser changed user). Differing keys for another account in the same unit return `409`.
   - The page keeps the device id it received and sends it back as the optional `device_id`. When it names a device of the same person, unit and surface, that row receives the new endpoint and keys and keeps its kinds and `registered_at`, so a browser that changed its subscription neither turns switched-off kinds on nor leaves a dead device in the list.
   - When the provider answers `404` or `410`, the endpoint and keys of the device are erased and its row stays with its kinds. Such a row is not listed, tested, queued or sent to; the `device_id` of the next registration finds it and gives it the new address. It never costs a working device its place: at the limit of 5 rows, those without an address are deleted first.
   - The choices are lost, and a new activation starts with all offered kinds on, when the browser lost the stored id (site data cleared, or another person activated in it) or the row was deleted: the person removed the device, the limit replaced it, or the role ended.
   - When the notices are on, both pages send the registration again on load. A stop (courier) or removal (team) of this browser waits for the answer, so the server never handles the registration after the stop and turns the browser on again.
   - On `409` the page asks the browser for a new subscription and tries once more.
   - Signing out keeps the device (see [SECURITY](../security/SECURITY.md)). A new password by reset link erases the address of every device of the account and deletes its older Delivery alerts, so a browser that somebody opened with the previous password stops. The kinds stay. The browser of the person gives a new address when the alerts page or `/courier` of a unit opens after the new sign-in. The message after the reset asks to check the alerts page of each store; older Delivery alerts need a new activation.
   - Only a browser whose id the server still has (`data-known-ids`, with or without an address) sends its registration on its own. When the row has no address, because of a new password or of a `404`/`410`, the page first asks the browser for a new subscription, since the old one may be dead, and shows "on" only after the server confirms. A device that was removed, on the team page or with the button below, stays off until somebody turns the notices on in it.
   - A courier has no device list. When other phones of the courier receive notices, `/courier` shows "Turn off on my other phones" for the active unit (`POST /courier/notifications/others/revoke`), which also works on a phone where the notices are off or not supported.
   - Live role changes are enforced at send time via `team_access::member_role`; the minute sweep in `jobs::run_once` deletes roleless devices, finishes expired rows, prunes rows 7 days past completion, and removes order subscriptions 10 minutes after end (when nothing waits), 24 h after end, or 20 days after registration.
   - `notification_erase_customer` trigger deletes customer order subscriptions when `customers.erased_at` is set, including when an older binary erases a customer.
5. **Workers and courier manifest**:
   - One shared `static/js/notify-worker.js` serves `/dashboard/notifications/sw.js` and `/courier/notifications/sw.js` with prepended `PATHS` and `HOME`, no `fetch` handler, no cache, and default scopes. `/courier/sw.js` is intentionally left without `Service-Worker-Allowed` so its unversioned `/static/` cache is not activated.
   - `/courier/manifest.webmanifest` gains `crossorigin="use-credentials"`, `"id": "/courier"`, `"scope": "/courier"`, and the app icons so mobile browsers can install the PWA and receive push on iOS.
   - Storefront customer push lives in `static/js/storefront-notify.js`, lazy-loaded via `import()` from `storefront-tracking.js` only when `notify_key` is returned, `#sf-track-notify` exists, and `cancel_token` is present. Stopping one order deletes only that order's server row and never calls `unsubscribe()`.
   - **Known limit, several units**: one browser can be registered in several units of the same person, and a notice carries only a fixed path. A tap opens that page for the unit active in the session, which may not be the unit of the notice. The title of every notice is the store name, the team sidebar links to `/dashboard/units`, and `/courier` shows the same link when the person works in more than one unit. Opening the unit of the notice directly needs a unit id in the payload, a worker that compares the full address, and a return path in `POST /dashboard/units/switch`.
   - **Known limit, older Delivery alerts**: activating on the team page revokes the older alert of the same person and unit in that browser, and forgets its id only after the server confirmed. An older alert of another person on the same browser stays until that person turns it off in the order center. One whose local id was lost stays until the browser permission or the role ends.
6. **Tables and personal data** (for export/privacy review):
   - `notification_devices`: yes (browser push endpoint, encryption keys, coarse browser/system hint, account reference; excluded from customer/business export).
   - `notification_device_kinds`: no (device id and enabled kind codes only).
   - `notification_order_subscriptions`: yes (customer browser push endpoint, encryption keys, locale; deleted on LGPD erasure; excluded from export).
   - `notification_queue`: no (technical ids, timestamps, attempts, and outcomes only).
7. **Server key generation**: `qrcardapio push generate-key --output <path>` writes a P-256 PKCS#8 DER key atomically with mode `0600` (`create_new`), refusing to overwrite, and prints only `path=` and `public_key=`.
