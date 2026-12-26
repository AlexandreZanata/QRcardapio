# ADR-025: Kitchen Screens Without Login, Sold-Out Toggle, and Dispatch View

- **Status**: Accepted
- **Date**: 2026-12-26
- **Module**: QR Kitchen (`kitchen`, `internal_preview`)

## Context

Restaurants run shared tablets or wall TVs in the kitchen that should not hold a staff member's dashboard session. Staff also need a fast way to mark an ordered product sold out from the display without risking accidental publication of unrelated menu drafts, and expeditors (including waiters and couriers) need a single order-level dispatch view across stations.

## Decisions

1. **Unpaired screens (`kitchen_devices`) with single-use pairing codes**
   - Migration `20261226000041_kitchen_devices.sql` is strictly expand-only (`CREATE TABLE IF NOT EXISTS`, `STRICT`, composite tenant foreign keys, no `ALTER TABLE`).
   - Pairing codes are 8 characters from `domain::tables::JOIN_CODE_ALPHABET`, generated with rejection sampling (zero modulo bias), valid for 10 minutes, single-use, shown once in the HTTP response (never in URLs or cookies), and stored solely as a SHA-256 hash.
   - Successful pairing (`POST /kitchen/pair`, IP rate limited at 10/min, same-origin checked) atomically consumes the code, replaces any previous token of that screen, and issues a host-only cookie `qr_kitchen_device` (`Path=/kitchen; HttpOnly; SameSite=Strict; Max-Age=15552000`, plus `Secure` when `cookie_secure` is enabled) carrying 32 random bytes stored only as a SHA-256 hash.
   - Wrong, used, expired, and deactivated-station codes return the exact same `422` message (`kitchen.error.invalid_pairing_code`).
   - Devices act as `MemberRole::KitchenOperator` through `authorize_with_catalog(...)` on every request, keeping lifecycle, suspension, and entitlement checks identical to human members.
   - Device POSTs verify a CSRF token derived from the device secret (`SHA-256("qr_kitchen_device_csrf_v1\0" || token)`, compared in constant time) plus the same-origin check used by public POSTs. `/kitchen/*` sends `Referrer-Policy: same-origin` (keeping `no-store` and `noindex, nofollow`) so real browsers transmit the actual `Origin` header on plain HTML form POSTs; `Origin: null` is never accepted. Session cookies and session CSRF tokens are never accepted on `/kitchen/screen/*`.
   - `last_seen_at` is written only when null or at least 60 seconds old.
   - Limit: 20 non-revoked screens per establishment (`revoked_at IS NULL`); renewing a code on a revoked screen re-checks the limit and clears `revoked_at`. Deactivating a non-default station is refused while it has open tickets (`queued`, `in_progress`, `ready`) and disconnects its screens in the same transaction. Routing rules for inactive stations are ignored (orders fall back to the active default station), inactive stations cannot be made default or receive routing rules or manual tickets, and owners/managers can reactivate them via `POST /dashboard/kitchen/stations/{id}/activate`.
   - Native form POSTs on `/kitchen/screen/*` redirect back to `/kitchen/screen` with an error flash on `409`/`404`/`422`/entitlement denials and clear the cookie + redirect to `/kitchen/pair` when unpaired or disconnected, while keeping `401` for polling and `Accept: application/json` hand-off calls and `403` for origin/CSRF failures.

2. **Device attribution via a side table (`kitchen_ticket_transition_devices`)**
   - Instead of altering `kitchen_ticket_transitions`, transitions performed by a paired device insert a row into `kitchen_ticket_transition_devices` (`transition_id`, `establishment_id`, `device_id`, `device_name_snapshot`). `actor_account_id` stays `NULL` and `actor_role` is `kitchen_operator`.
   - This keeps the previous release binary fully compatible with the migrated database (ADR-010).

3. **Sold-out operation (`kitchen.product.availability`)**
   - Added to `Operation` and `contracts/entitlements/authorization-rules.json` for `owner`, `manager`, and `kitchen_operator`, requiring `kitchen.ticket.manage` with `after_expiry = "deny"` (also blocked during suspension).
   - Updates `products.is_available`, all published ordering channel snapshots (`storefront`, `table`, `counter`) via `catalog_snapshots::publish_product_availability_in`, and all station revisions inside a single `commerce_writes::begin` transaction. The channel loop runs even when the draft row already matches the requested state so drift between draft and published channels can always be fixed.
   - When the `storefront` snapshot changes (or is out of sync with the committed presentation) and the storefront is published, `publish_storefront_locked(..., PublicationKind::Derived)` rebuilds the static storefront bundle from the current snapshot and committed presentation without reading drafts (gated only on `Capability::DeliveryStorefrontPublish`). This keeps the embedded `catalog_version` aligned with the current snapshot so shoppers do not see spurious `commerce.checkout_repriced` notices.
   - Holds the per-establishment publication lock across the update and checks `Capability::MenuPublish` and `menu_draft_revisions.revision` before auto-republishing `/c/{slug}`. If the menu was published with no prior unpublished edits, `menu.publish` is allowed, and no concurrent draft edit moved the revision, `/c/{slug}` republishes automatically; otherwise it is left dirty and staff see `kitchen.flash.availability_menu_pending`.
   - On displays and dispatch, the "Esgotado" button stays visible while the draft or any current ordering snapshot still sells the product, and "Esgotados agora" lists every product unavailable in the draft or any current ordering snapshot. Dashboard and MCP product mutations refresh station revisions via `availability::refresh_boards`.
   - Confirmation uses progressive HTML `<details><summary>` (strict CSP, zero inline JS).

4. **Dispatch view and courier access**
   - `courier` is added to `kitchen.ticket.progress` (in `authorization.rs` and `authorization-rules.json`) to match the `preparation` state machine, which already allows `courier` on `ready -> handed_off` only.
   - `GET /dashboard/kitchen/dispatch` aggregates open orders across all stations into one card (showing order number, channel, promised time, and each station's state and items, with no customer data or prices), plus manual tickets as individual cards. Cards where every item is `ready` or final sort first, then by `promised_at`, then `created_at`.
   - "Entregar tudo" is offered only when every item of the order is `ready` or final (`handed_off`/`cancelled`) and at least one item is `ready`. Partial hand-off per station is available whenever that station has a ready item.
   - Hand-off runs in a single `BEGIN IMMEDIATE` transaction through `transitions::apply_item_transition_in` verifying every submitted `item_id:version`; any drift returns `409` with no partial writes. It never mutates Commerce Core `orders.state`.
   - `KitchenRevisions` uses a random per-process boot prefix in ETags (`krev-<boot>-<rev>`, `kdrev-<boot>-<rev>`), never advances memory without SQL (alert acknowledgements bump `kitchen_stations.revision` in the same `BEGIN IMMEDIATE` transaction), and is refreshed by the Commerce outbox worker after every batch that commits progress. `ETag`/`304` polling skips SQLite ticket queries when nothing changed.

5. **Offline, session expiry, and form handling in `static/js/kitchen-display.js`**
   - Polls use an in-flight guard and `AbortSignal.timeout(5000)`, track `lastSuccessAt` (reset on `visibilitychange` to visible), hide the live label while the sticky offline banner is visible, redirect/reload on `401` or `resp.redirected` (covering expired member sessions too), track open sold-out `<details>` panels by unique item ID with focus restoration, prevent duplicate form submissions, and auto-hide the hand-off conflict banner after 8 seconds.

## Consequences

- Existing `display.rs` and `tickets.rs` do not grow (`display.rs` delegates rendering to `display_view.rs`; new transition/device/dispatch/availability code lives in dedicated modules).
- No new dependencies were added.
- Previous binaries start unchanged on the migrated database because all schema additions are new `CREATE TABLE IF NOT EXISTS` tables.
