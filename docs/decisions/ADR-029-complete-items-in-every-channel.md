# ADR-029 — Complete items across kitchen, tables, counter, and Connect, and printable table tickets

- **Status:** Accepted
- **Date:** 2026-12-27
- **Modules:** QR Kitchen (`internal_preview`), QR Tables (`internal_preview`), QR POS (`internal_preview`), QR Connect (`internal_preview`), QR Core (menu add-ons pricing rule)

## Context

Three gaps prevented establishments from selling and preparing real-world orders (especially sized pizzas, add-ons, line notes, and half-and-half items) across every channel:

1. **Kitchen blind spots:** `kitchen_ticket_items` stored only product name and quantity, and `handle_order_accepted` wrote empty notes. Cooks never saw size/variation, add-ons with quantities, half-and-half flavors, table/tab labels, channel badges, or order/line notes.
2. **Incomplete table & channel ordering:** QR Tables listed products with variations and then rejected them, sent one guest API call per tap, lacked an idempotency key on the staff form, lacked a stale-catalog warning, and had no printable ticket flow for establishments without QR Kitchen. QR POS, QR Tables, and QR Connect external orders still refused `half` selections, and the half-and-half pricing rule was editable only inside Delivery settings.

## Decisions

1. **Read kitchen item & order details at display time (`kitchen_order_details.rs`):**
   - Kitchen continues writing `notes: ""` into `kitchen_tickets` and `kitchen_ticket_items`. On display (`display_view.rs`, `dispatch.rs`, and paired screens via `screen.html`), `kitchen_order_details::load_for_board` loads channel, table/tab labels, order notes (`delivery_order_metadata.order_note`, `table_session_orders.note`, `connect_external_orders.note`), localized names/variations, add-on options with quantities, halves, and full line notes (`delivery_order_item_notes`) via four bounded bulk `IN (...)` queries per board (chunked at 400 ids, zero N+1).
   - Preserves notes longer than `kitchen_ticket_items.notes`'s 200-character limit, supports `pt-BR`/`en`/`es`, exposes zero prices or customer PII, and ensures LGPD customer-note erasure (`delivery_erase_order_notes`) immediately removes notes from all kitchen views.
   - `KitchenRevisions` conditional `304` checks still execute before any SQLite query. Moving a party (`move_table_submit`), renaming a table (`update_table_submit`), and erasing a customer (`customers::erase`) call `refresh_boards_or_warn` so open kitchen screens never stay on a stale `304`.
   - Scheduled-order "upcoming" lists on both station and dispatch views format size and add-ons via `upcoming_item`, show the line note beside its own tagged label (so it follows the language switch), and display `order_note` (loading order details in one bulk query on station views). `UpcomingDispatchCardView` omits `table_label` because scheduled orders do not originate from tables.
   - Item and order notes are styled prominently (`.kds-note`) rather than muted hints and are never copied into logs or outbox events.

2. **One pricing rule across channels, editable from `/dashboard/menu/addons`:**
   - `POST /dashboard/menu/addons/half-and-half-pricing` (`menu.draft.edit`) writes `half_and_half_settings` via `set_pricing_rule_and_mark_dirty`, marking `establishments` and `storefronts` unpublished when changed. Delivery settings continues writing the same column.
   - `/dashboard/tables` and `/dashboard/tables/settings` compare the draft canonical hash against the current `table` snapshot (`catalog_snapshots::channel_status`). Table publication remains manual so unfinished edits are never pushed automatically; when outdated or missing, the board displays a plain warning with the publish button beside it for authorized staff.

3. **QR Tables complete items, guest cart, and staff form idempotency:**
   - `table_orders::place_order` removes the `half` refusal guard, validates optional `item_notes` (≤ 140 chars on one line; pasted tabs normalized to spaces, other control chars refused; stored in `delivery_order_item_notes` to reuse the existing schema and erasure trigger), and prices with `assess_lines` over the published `table` snapshot. Selection failures reuse `domain::commerce::order::classify_selection_error` (shared with POS): unavailable product/variation returns `409 commerce.checkout_repriced`, while wrong add-ons or second half return `422` (`tables.error.invalid_addons`, `tables.error.invalid_half`).
   - Replaying an `idempotency_key` compares `tab_id`, order note, and every line (product, variation, quantity, sorted add-ons, half product/variation against the stored order's `catalog_version` snapshot, and line note) via `queries::table_idempotency`; mismatches return `409 tables.error.idempotency_mismatch`.
   - `ConsumerItemInput` accepts `half` (`{product_id, variation_id}`, `deny_unknown_fields`) and `note`.
   - `templates/tables/public_table.html` embeds the sanitized published table catalog JSON (retaining unavailable variations so `validHalfCandidates` matches `lines.rs`) and `static/js/tables-consumer.js` imports `combineHalfPrice`, `showProductOptions`, and `validHalfCandidates` from `./storefront-cart.js` without editing `storefront-cart.js`. Guests build a local list ("Seu pedido") with preview prices, migrate older `qrc:table-cart:{session}:v*` entries across catalog updates (keeping the key if every line survives, renewing and notifying if any line is dropped), lock the cart while sending, preserve the order-sent confirmation across reload via `sessionStorage`, and keep a stable `Idempotency-Key` across network/5xx retries.
   - The staff table order form (`catalog_view.rs`, `static/js/tables-staff.js`) supports variations (`product:variation`), add-ons (including `max_quantity > 1`, validated per visible group on submit), halves, line/order notes, live price preview, and a server-generated hidden `idempotency_key` (renewed only when edited after a submit), while continuing to work without JavaScript for products without options. Permission (`tables.order.place`) is checked before form parsing so refused roles always receive `403`.

4. **QR POS halves, hash compatibility, and integer stock splitting:**
   - `sale_form.rs` accepts `half_product_id` using the existing `product:variation` encoding (blank = whole item), belonging to the preceding `product_id` row, while continuing to reject bare `half` and `half_variation_id`.
   - `sale_pricing.rs` returns `pos.error.invalid_half` when the first product/variation is sellable but the second half violates half-and-half rules.
   - `sale_replay.rs` keeps the `"pos.sale.v1"` tuple byte-identical whenever no line has a half, switching to `"pos.sale.v2"` (including each line's `half`) only when at least one line carries a half. Existing pre-deploy sales keep replaying cleanly; differing halves under the same key return `pos.error.idempotency_mismatch`.
   - Stock deduction for a half line of integer quantity `q` deducts `q - q/2` units from the first product and `q/2` units from the second, skipping zero movements and merging by product before `stock::apply_sale_in`. Total deducted equals `q`; `reverse_sale_in` reverses stored movements unchanged.
   - `catalog_options.rs` derives half candidates and `#pos-catalog-data` from the full draft catalog so search filtering never hides valid second halves.

5. **QR Connect external orders halves:**
   - `ExternalOrderLineInput` accepts optional `half: { product_id, variation_id }` (`deny_unknown_fields`, `reject_null`).
   - `ApiOrderItem` exposes `halves` (`position`, `product_id`, `name`, `whole_price_centavos`, omitted when empty) from `order_item_halves`.
   - OpenAPI schema (`openapi_schemas.rs`) documents `half`.

6. **Printable table order tickets and append-only print ledger:**
   - Expand-only migration `migrations/20261227000045_table_items_and_prints.sql` creates `table_order_prints` (`STRICT`, `UNIQUE (establishment_id, order_id, copy_number)`, composite FK to `orders`, `accounts` `ON DELETE RESTRICT`, append-only `BEFORE UPDATE`/`DELETE` triggers matching `pos_cash_movements`).
   - Reuses `Operation::TablesOrderProgress` (no new operation, no new event).
   - `GET /dashboard/tables/orders/{order_id}/ticket?width=80mm|58mm` renders the thermal layout (`pos-print.css`) with table, tab, order number, localized time, items (size, halves, add-ons with qty, line note), order note, `"2ª via"` when `print_count >= 1`, flash confirmation inside `.no-print`, and `"Marcar 2ª via como impressa"` on reprints. Zero prices, zero fiscal terms, `GET` never writes.
   - `GET /dashboard/tables/tickets` lists orders of `open`/`bill_requested` sessions (excluding `rejected`/`cancelled`/`completed`) that have no print row yet, plus a recent reprint section, with ETag/`304` polling (hashing `table_label` and `tab_label` with length prefixes so moved or renamed tables invalidate `304`), paused while printing or interacting with a form, and the `AudioContext` chime from `delivery-order-center.js`. Printed `order_entry` values are tracked in `sessionStorage` (via print buttons and `beforeprint`) so "Marcar todos como impressos" submits only orders actually printed before any subsequent poll and preserves paper width (`width=58mm|80mm`) across redirects.
   - `POST /dashboard/tables/tickets/mark-printed` verifies CSRF and `tables.order.progress`, rejects any foreign `order_id` with `404`, validates `return_to` strictly (`width=58mm|80mm` only), and inserts `(order_id, copy_number)` with `ON CONFLICT DO NOTHING` so double clicks and replays never create duplicate print rows.

## Consequences

- Existing published menus, storefronts, snapshots, and `pos.sale.v1` hashes stay intact on upgrade and rollback.
- Previous binaries safely ignore `table_order_prints` and still read `order_item_halves` and `delivery_order_item_notes`.
- Zero new dependencies; `static/js/storefront-cart.js` was not modified.
- Out of scope for this stage: POS operator PIN switching and offline sales queue.
