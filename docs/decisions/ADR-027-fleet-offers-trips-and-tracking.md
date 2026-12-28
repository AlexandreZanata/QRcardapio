# ADR-027 — Automatic offers, trips, consumer tracking, and payout export (QR Fleet stage 1)

- **Status** Accepted (`internal_preview`)
- **Date** 2026-12-27
- **Supersedes in part** [ADR-020](ADR-020-courier-location.md) (visibility clause only: approximate position may now be shown to the next stop's customer behind a separate, revocable opt-in consent)
- **Related contracts** [fleet.json](../../contracts/modules/fleet.json), [state-machines.json](../../contracts/commerce/state-machines.json), [authorization-rules.json](../../contracts/entitlements/authorization-rules.json), [delivery.v1.json](../../contracts/openapi/delivery.v1.json)
- **Related docs** [FLEET.md](../modules/FLEET.md), [DELIVERY.md](../modules/DELIVERY.md), [SECURITY.md](../security/SECURITY.md)

## Context

QR Fleet already supports manual dispatch, courier availability, proofs, incidents, append-only payout ledgers, and ephemeral panel-only courier location (ADR-020). Stage 1 removes the manual bottlenecks for establishments with one to fifteen couriers while preserving strict LGPD minimization, tenant isolation, rollback safety, and zero new dependencies:

1. Sequential automatic delivery offers with fair courier selection and timeout.
2. Multi-stop trips grouped on the board and courier page without adding a second state machine.
3. Richer order context, one-tap map navigation for couriers, and real 4-digit confirmation codes for storefront orders.
4. Consumer tracking progress, first name, and optional approximate position link behind a separate courier consent.
5. Period filtering, per-courier totals, double-reversal protection, and spreadsheet-safe CSV export for the payout ledger.

## Decision

1. **Expand-only schema (`migrations/20261227000043_fleet_offers_trips_tracking.sql`)**:
   - Adds `fleet_dispatch_settings` (kept separate from `fleet_settings`, zero `ALTER TABLE`), `fleet_delivery_offers`, `fleet_trips`, `fleet_trip_stops`, `fleet_courier_customer_location_consents`, and `fleet_delivery_proof_codes`, plus `idx_fleet_deliveries_courier_assigned`.
   - All tables are `STRICT`, idempotent (`IF NOT EXISTS`), tenant-scoped, and cascade on establishment delete with composite foreign keys.

2. **Automatic sequential offers**:
   - One courier per offer and one open offer per courier/delivery (`fleet_delivery_offers` partial unique indexes).
   - Default off (`auto_assign_enabled = 0`); timeout `30..=600 s` (default `90`); max active assigned deliveries per courier `1..=10` (default `3`).
   - Turning auto-assign on records `auto_assign_since` so pre-existing pending deliveries are never swept in; turning it off withdraws open offers.
   - Eligible deliveries: `state = 'pending'`, `assignment_no = 0`, `created_at >= auto_assign_since`, age `<= 6 h`. Restricting to `assignment_no = 0` ensures unassigning or declining never causes endless re-offers and respects `after_expiry: deny` on first assignments.
   - Eligible couriers: active, `availability = 'available'`, linked `account_id`, no open offer, never offered this delivery, no `picked_up` delivery, `assigned` count `< max_active_per_courier`. Ordered by `assigned_count ASC`, parsed `last_assigned_at ASC` (never-assigned first), then `courier_id ASC`.
   - Timer (`application::fleet::offers::run_due`) runs on the 1 s deadlines tick in `application::commerce::worker`. A cheap read-only check verifies due offers or entitled active `(delivery, courier)` pairs (using `resolve_capability_with_catalog` and `OperationalStatus::Active`) before opening `commerce_writes::begin`, so idle, suspended, or expired establishments never open write transactions.
   - Stale open offers (delivery left `pending`, version changed, courier paused/offline/unlinked, or auto-assign turned off) are withdrawn automatically for rollback safety.
   - Operation `fleet.offer.accept` (`courier`, capability `fleet.delivery.assign`, `after_expiry: deny`) gates offer acceptance. `courier` is added to `pending -> assigned` in `contracts/commerce/state-machines.json`, while `transition_delivery` and `POST /courier/deliveries/{id}/transition` still refuse `to = assigned` from couriers directly so no delivery can be claimed without an offer.
   - Shared `assign_in` helper is used by manual assign, offer accept, and trip creation. Before acceptance, offers expose only the courier's current fee and (for `source = 'order'`) the neighborhood label; manual/external offers expose no address.
   - Courier PWA polls `GET /courier/offers` every 10 s while visible via `static/js/fleet-offers.js` (leaving `fleet-courier.js` untouched), with progressive-enhancement no-JS forms, countdown synced from `server_now_unix`, and an explicit-toggle Web Audio chime matching the order center. Push notifications for closed/locked phones are deferred to a later stage, and the page tells couriers to keep it open.

3. **Trips without a second state machine**:
   - `fleet_trips` groups 2 to 10 pending deliveries assigned atomically (all or nothing, `409` on any stale version or non-pending state).
   - A stop in `fleet_trip_stops` is valid only when `delivery.courier_id = trip.courier_id AND delivery.assignment_no = stop.assignment_no`. Trip state is derived strictly from its valid deliveries, so unassigning or reassigning by any path (including a rolled-back binary) drops the stop cleanly with zero cleanup.
   - Reordering (`POST /dashboard/fleet/trips/{id}/stops` and `POST /courier/trips/{id}/stops`) uses optimistic `trip.version` (`409` on mismatch). Bulk pickup (`POST /courier/trips/{id}/pickup`) moves all `assigned` valid stops to `picked_up` in one transaction reusing the client idempotency key (unique per delivery). An accepted offer joins the courier's latest unstarted trip that still has room.
   - Deliveries from orders show `#order_number`, street/number/complement/reference/neighborhood, scheduled slot, and collection amount via JOIN — never copied onto `fleet_deliveries`.
   - No trip fee or distance bonus is introduced; each delivery retains its own fee snapshot and single `delivery_fee` payout entry.

4. **One-tap external map disclosure (courier)**:
   - Each delivery on `/courier` includes an "Abrir no mapa" link to `https://www.google.com/maps/search/?api=1&query=...` (`target="_blank"`, `rel="noopener noreferrer"`). The query omits complement, reference, and recipient name and is sent to Google Maps **only when the courier taps the link**.

5. **Storefront order proof codes**:
   - When `proof_mode` is `code` or `any`, `handle_order_ready` generates a random 4-digit code, stores its salted SHA-256 hash in `fleet_deliveries.proof_code_hash`, and persists the code in `fleet_delivery_proof_codes` solely so staff (on the board) and the customer (on tracking while `order.state = 'ready'` and delivery is `assigned`, `picked_up`, or `failed`) can see it.
   - Couriers never receive the code from any query, view, or endpoint. When `proof_mode = 'code'` and `proof_code_hash` is present, a note can no longer bypass code verification; legacy deliveries without a hash continue accepting a note. Terminal transitions (`delivered`, `returned`, `cancelled`) delete the row from `fleet_delivery_proof_codes`. Attempts remain capped at 5.

6. **Consumer tracking and separate location consent (partial ADR-020 update)**:
   - `StorefrontTrackingView` adds optional `proof_code` and `courier` (`status`, `first_name`, `stops_before`, `location`). `courier` is returned only when `customer_tracking_enabled = 1` (off by default), `fulfillment = 'delivery'`, and `order.state = 'ready'` (preventing exposure if staff complete an order manually while Fleet is still active).
   - Consumer location sharing requires a **new, separate** consent (`fleet_courier_customer_location_consents`), keyed to `(establishment_id, courier_id)` and storing `account_id`. It counts only when `opted_in = 1`, `account_id = fleet_couriers.account_id`, base consent (`fleet_courier_location_consents`) is also on, the courier is active, the delivery is `picked_up`, `stops_before == 0` (next stop only), the reading is non-expired via read-only `CourierLocationStore::peek` (never evicting other deliveries), and at least 60 s have passed since the previous stop ended.
   - Coordinates are rounded with integer math to 3 decimals (~110 m) and rendered strictly as a map link with approximate age — no embedded map, no distance, no location history, and `Permissions-Policy: geolocation=()` stays unchanged on storefronts.
   - Tracking ETag hashes `proof_code`, delivery state/version, courier first name, `stops_before`, and rounded location timestamp. `GET /api/storefront/v1/{slug}/orders/{order_id}` now sends `Cache-Control: no-store`.
   - `storefront-tracking.js` renders elements inside `#sf-track-body` using `storefront.*` keys and hides them when absent, so old published storefronts never show `error.internal`.
   - Unlinking a courier clears both consent rows and withdraws open offers.

7. **Payout export and double-reversal guard**:
   - `record_payout_entry` refuses a second `reversal` referencing the same `reverses_entry_id` inside `BEGIN IMMEDIATE` (`409 fleet.error.payout_already_reversed`), avoiding a unique index that could fail on existing rows.
   - `GET /dashboard/fleet/payouts` adds local-day period filtering (using `business_hours::load` time zone converted to a half-open UTC range) and per-courier totals.
   - `GET /dashboard/fleet/payouts/export` is owner-only (`Operation::ExportData`, `after_expiry: allow`, available during suspension), capped at 10,000 rows (`422`), `no-store`, with signed integer `amount_centavos` and `csv::text_cell` formula neutralization for free-text columns.

## Consequences

- Establishments behind the unmodified Caddy configuration still block browser geolocation on `/courier` (existing ADR-020 open gate); status, first name, offers, trips, proof codes, and payout export all work regardless.
- No new outbox events are registered; `DeliveryAssigned` continues recording every assignment.
- Previous binaries running on the migrated database ignore the new tables and keep working safely; upon return, the offer timer withdraws any stale open offers.
