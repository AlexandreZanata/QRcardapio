# ADR-026 — Scheduled orders and half-and-half items in QR Delivery

- **Status:** Accepted
- **Date:** 2026-12-26
- **Modules:** QR Delivery (`internal_preview`), Commerce Core, QR Kitchen (`internal_preview`), QR Menu (draft editor flag), QR Connect (read API)

## Context

Establishments using QR Delivery need two common operational features without changing existing core tables (`orders`, `order_items`, `products`, `kitchen_tickets`, `storefronts`) or breaking rollback compatibility for published catalog snapshots:

1. **Scheduled orders:** accepting orders for a future date and time window (including when the establishment is currently closed or temporarily paused with an end time), with per-slot capacity limits, deferred kitchen board visibility, and fair acceptance deadlines.
2. **Half-and-half items:** letting customers combine two marked products of the same category and size (e.g., pizzas) priced by either the higher half (default) or the rounded half-up integer average, without altering QR Menu's static `/c/{slug}` output.

## Decision

1. **Expand-only schema (`migrations/20261226000042_scheduled_orders_and_halves.sql`):**
   - `delivery_schedule_settings`: per-establishment scheduling flag (default off), `min_notice_minutes` (30..=1440, default 60), `days_ahead` (0..=14, default 2), `slot_interval_minutes` (15 | 30 | 60, default 30), and nullable `max_orders_per_slot` (1..=1000).
   - `scheduled_orders`: immutable `(order_id, establishment_id, scheduled_for)` in normalized UTC (`YYYY-MM-DDTHH:MM:00Z`) with composite tenant FK and `BEFORE UPDATE` abort trigger.
   - `kitchen_ticket_releases`: `(ticket_id, establishment_id, release_at)` in UTC storing `scheduled_for - lead_minutes`, where `lead_minutes = default_prep_minutes + zone.eta_max_minutes` for delivery orders (0 extra for pickup or when no zone / a removed zone applies), computed by `domain::delivery::schedule::scheduled_lead_minutes`.
   - `product_half_and_half`: `(establishment_id, product_id)` opt-in flag; copied between units by `copy_menu_between_units`.
   - `half_and_half_settings`: per-establishment `pricing_rule` (`highest` default | `average`).
   - `order_item_halves`: immutable two-row snapshot per half-and-half `order_item` (position 1/2, product id, copied `pt`/`en`/`es` names, whole-product price in centavos) with `BEFORE UPDATE` and `BEFORE DELETE` abort triggers.
2. **Snapshot rollback compatibility:**
   - `CatalogContent.half_and_half_pricing`, `CatalogProduct.half_and_half`, `StorefrontCatalogJson.half_and_half_pricing`, `StorefrontProductJson.half_and_half`, and scheduling fields on `StorefrontScheduleJson` all use `#[serde(default, skip_serializing_if = ...)]`. Neither `CatalogContent` nor `StorefrontCatalogJson` uses `deny_unknown_fields`, so old snapshots preserve their hashes and the previous binary can decode new snapshots.
3. **Slot validation, business date, and concurrency:**
   - `GET /api/storefront/v1/{slug}/slots?mode=` computes open, unpaused, aligned slots in the establishment time zone (`no-store`, rate-limited by `delivery_quote_ip`), returning `open_now` (for the requested mode, matching the quote rule), `today` (local calendar date `YYYY-MM-DD`, independent of business cutoff), `scheduling_enabled`, and `slots` (omitting full slots).
   - Storefront scheduling logic lives in `static/js/storefront-schedule.js` (loaded and versioned via `STATIC_SHELL`). Day labels use server-supplied `today` and `Intl.DateTimeFormat` weekday in the page locale; user changes made while `/slots` is in flight win over pre-request state; unconfirmed sends keep their slot selectable without overriding a newer user choice; automatic first slots are not treated as manual choices; and closed stores in delivery mode without a zone still auto-switch to "Agendar" when `/slots` reports `open_now: false` with at least one slot.
   - Quote and checkout revalidate `scheduled_for` against settings, local alignment, `Schedule::service_at(slot, mode)` (indefinite pause blocks all; bounded pause blocks only instants before `paused_until`), notice, days ahead, and capacity inside `BEGIN IMMEDIATE` (`commerce_writes::begin`). Two customers racing for the last place serialize; the loser receives `422 delivery.slot_unavailable`.
   - `orders.business_date` and `orders.order_number` stay those of the purchase moment computed in the establishment's time zone via `Schedule::business_date_at(now)` (local 04:00 cutoff, whether open, closed, or paused). Analytics therefore attributes scheduled orders to the day of purchase. `domain::commerce::order::business_date` remains for the other modules.
   - Changing `default_prep_minutes` applies only to orders accepted afterwards. Once accepted, the order center uses the earliest stored kitchen ticket release (`MIN(r.release_at)`) rather than recomputing from the current preparation time, keeping the order center and kitchen aligned.
   - Acceptance deadline is `min(scheduled_for - 1s, max(now + acceptance_minutes, scheduled_for - lead_minutes))`, where `lead_minutes = default_prep_minutes + zone.eta_max_minutes` for delivery orders and `default_prep_minutes` for pickup (or a delivery order with no/removed zone); accepting promises `scheduled_for` by default unless staff supply `prep_minutes`.
   - The order center loads the 100 newest orders UNION up to 500 open scheduled orders (`placed`, `accepted`, `preparing`, `ready`) ordered by `scheduled_for`, using the exact same set for `ETag` computation. It renders three groups in order (hiding empty groups): active orders (with heading only when another group is present), "Agendados", and finished orders ("Finalizados"). Scheduled dates render as `DD Mon HH:MM` in English (`DD/MM HH:MM` in Portuguese and Spanish). Main-list items sort by effective moment (`placed_at` for immediate orders; for scheduled orders, the earliest of `release_at`, `preparing_at`, `ready_at`, `completed_at`, `rejected_at`, and `cancelled_at` so cancelled, rejected, or fast-forwarded scheduled orders never stay pinned above newer orders).
   - The `center_etag_summary` and `map_ticket_releases_for_orders` release lookups use `FROM kitchen_tickets t CROSS JOIN kitchen_ticket_releases r` so SQLite searches `idx_kitchen_tickets_order_station` and `kitchen_ticket_releases` by primary key. The `CENTER_ETAG_SQL` fallback before acceptance also subtracts the zone's `eta_max_minutes` for delivery orders using `delivery_order_metadata` and `delivery_zones` via primary/unique keys. The worker's `list_all_ticket_releases` filters `r.release_at > ?` using `idx_kitchen_ticket_releases_at` and joins `kitchen_tickets` by primary key via `CROSS JOIN`.
4. **Kitchen release-aware ETags without DB polling:**
   - On `OrderAccepted`, Kitchen stores `release_at = max(scheduled_for - lead_minutes, now truncated down to the minute)` (with `lead_minutes = default_prep_minutes + zone.eta_max_minutes` for delivery, `default_prep_minutes` for pickup or no/removed zone), so a ticket accepted after its nominal release appears immediately with zero elapsed time and no delay alerts.
   - The `kitchen.tickets.started_early` outbox consumer handles `OrderPreparing` and `OrderReady` by bringing any future `release_at` of that order's tickets forward to the current minute (truncated down) and bumping each affected station's revision (idempotent no-op when there is no future release).
   - Active station and dispatch boards sort by `COALESCE(promised_at, release_at, created_at)` while "Mais tarde" stays ordered by `release_at`. Scheduled tickets display a localized badge with day and time next to the ticket number on station, dispatch, and "Mais tarde" views.
   - `KitchenRevisions` tracks upcoming transition timestamps (`release_at - 6h` for "Mais tarde" and `release_at` for active board release) with a monotonic watermark per station and per establishment dispatch board.
   - Conditional `304` responses stay strictly in memory with zero SQLite queries, and ETags flip immediately once `now` reaches a transition timestamp. Board timers and delay alerts count from `release_at` (falling back to `created_at` for immediate tickets).
5. **Half-and-half pricing, names, and module boundaries:**
   - Integer centavos only: `highest = max(a, b)`, `average = ((a as i128 + b as i128) + 1) / 2` (half-up).
   - Valid second half: both marked, same category, both visible & available, distinct product IDs, same size (both having zero variations at all—products whose variations are all sold out do not match variationless products—or trimmed Unicode-lowercase Portuguese variation name match), and no required add-on group (`min_select > 0`) missing from the first product. Add-ons come from the first product; `order_items.variation_*` stores the first product's variation.
   - Combined names follow `"½ {first} + ½ {second}"` in `pt-BR`, `en`, and `es`, bounded to `120` Unicode characters so `kitchen_ticket_items.item_name` fits verbatim.
   - Analytics (`sold_products_in`) LEFT JOINs `order_item_halves` at position 1 so a half-and-half item counts units and revenue for the first half under its single-product name rather than overwriting the product label.
   - Kitchen sold-out confirmation for a half-and-half item lists the available halves with `data-half-product-id` so staff choose which product ran out and polling preserves focus on that exact button (falling back to `summary` if gone).
   - QR Tables (both guest `ConsumerItemInput` with `deny_unknown_fields` and staff `StaffOrderForm` rejected in `table_orders::place_order`), QR POS (`SaleForm` rejects `half`, `half_product_id`, `half_variation_id`), and QR Connect external orders (`#[serde(deny_unknown_fields)]` on `ExternalOrderLineInput`) explicitly refuse `half` until those modules adopt it. **Superseded by [ADR-029](ADR-029-complete-items-in-every-channel.md):** the three channels now accept `half`.
   - `contracts/openapi/delivery.v1.json` documents all five consumer JSON endpoints including `GET /api/storefront/v1/{slug}/slots`, `half`, `scheduled_for`, `scheduled_local`, and `scheduling_enabled`.

## Consequences

- Zero changes to existing tables, zero new dependencies, and byte-identical `/c/{slug}` output for menus without half-and-half marks.
- `order_item_halves` and `scheduled_orders` preserve historical immutability under LGPD erasure and future price changes.
- Scheduled orders can be placed during closed hours or bounded pauses without changing regular ASAP checkout rules.
- Because `kitchen_revisions` keeps release watermarks monotonic, a cancelled future ticket may trigger one harmless `200` refresh without ever suppressing a newly released ticket.
