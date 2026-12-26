# ADR-023 — QR Connect Write API, Idempotency, and External Orders

- **Status**: Accepted (`internal_preview`)
- **Date**: 2026-12-26
- **Scope**: Phase 11 Stage 2 — QR Connect write API (`docs/modules/CONNECT.md`, `contracts/modules/connect.json`)

## Context

`/api/v1/*` shipped as a read-only API (ADR-017). Stage 2 adds scoped draft catalog writes, static menu publication, and external orders through Commerce Core without weakening tenant isolation, CSP, idempotency, consumer privacy, or compatibility with the previous binary.

## Decisions

1. **Separate Table for Write Scopes (`connect_credential_write_scopes`)**
   - Added `catalog.write`, `catalog.publish`, and `orders.write` to `contracts/connect/scopes.json` and `domain::connect::ConnectScope`.
   - `connect_credential_scopes` keeps its original read-only `CHECK` constraint untouched (SQLite cannot alter a `CHECK`). Write scopes live in `connect_credential_write_scopes` (migration `20261226000039_connect_write_api.sql`). Authentication and dashboard listing read both tables via `UNION ALL`.
   - The previous binary continues authenticating read scopes unchanged, and existing credentials gain no write scopes.
   - The dashboard credential form displays write scopes in a separate group, unchecked by default, with one plain sentence per scope.

2. **Idempotency (`connect_idempotency_records`)**
   - Every non-GET `/api/v1/*` route requires `Idempotency-Key` (1 to 128 visible ASCII bytes; missing or invalid returns `400`).
   - Requests are fingerprinted with SHA-256 over length-prefixed `(method, concrete_path, body_bytes)`. Reusing a key with a different fingerprint returns `422 connect.error.idempotency_mismatch`. Reusing a live key with the same fingerprint returns the stored status and body with `Idempotency-Replayed: true`.
   - Database writes run the idempotency check, business mutation (inside a savepoint), and record persistence in one `BEGIN IMMEDIATE` (or `commerce_writes::begin`) transaction, so concurrent identical requests produce one effect and one replay.
   - Only final business outcomes are stored: `2xx`, `409`, and `422` (never `400`, `401`, `403`, `404`, `413`, `415`, `429`, or `5xx`). Records expire after 7 days and are pruned by `application::connect::maintenance`.
   - `POST /api/v1/catalog/publish` writes static files outside SQLite, so its record cannot share a transaction with the file effect. An in-process per-`(credential_id, idempotency_key)` mutex serializes simultaneous publish duplicates, and the final save runs inside `BEGIN IMMEDIATE` with `check_in` so a concurrent call on another route with the same key returns `422` (or replays) instead of `500`. Publishing twice is harmless.

3. **Draft Catalog Writes and Publication**
   - Endpoints: `POST /api/v1/catalog/products`, `PATCH /api/v1/catalog/products/{id}`, `DELETE /api/v1/catalog/products/{id}`, `POST /api/v1/catalog/categories`, `PATCH /api/v1/catalog/categories/{id}`, `PATCH /api/v1/catalog/variations/{id}`, `PATCH /api/v1/catalog/options/{id}` (all gated by `connect.catalog.write` and scope `catalog.write`), and `POST /api/v1/catalog/publish` (`catalog.publish`).
   - Strict JSON parsing: top-level and nested JSON request objects reject arrays/non-objects with `400`; `#[serde(deny_unknown_fields)]` rejects unknown fields with `400`; `reject_null` rejects explicit `null` on non-nullable fields with `400`; bodies are capped at 64 KiB (`413` `application/problem+json`); non-JSON content types return `415`. Descriptions allow `\n`, `\r`, and `\t` to match dashboard `<textarea>` fields while refusing other control characters.
   - Variations and add-on options allow `price_centavos` and `available` only. Writes update the draft and set `has_unpublished_changes = 1`, returning the read API shape plus `published: false`. Deleting products follows dashboard rules and leaves immutable `order_items` intact; orphaned media files are removed after commit.
   - Cross-tenant `category_id` references and missing resources return `404` so existence is never leaked.
   - `POST /api/v1/catalog/publish` enforces `6/min` per establishment and authorizes `Operation::PublishMenu` as the establishment (`menu.publish` rules). It publishes the entire draft, including edits made in the dashboard.

4. **External Orders and `integration` Actor**
   - `POST /api/v1/orders` (`connect.order.place`, scope `orders.write`) creates a Commerce Core order with `channel = 'external'`, `catalog_channel = 'external'` (via `catalog_snapshots::ensure_current_in`, matching QR POS), server-side pricing, sequential business-day numbering, acceptance deadline from `business_hours`, and a pending offline `order_payments` row.
   - `fulfillment` accepts `pickup` or `delivery` (meaning the external platform delivers). `fleet_deliveries::order_delivery_view_in` excludes `channel = 'external'` so QR Fleet does not create courier deliveries for externally delivered orders.
   - Consumer personal data fields are absent and rejected with `400` (`deny_unknown_fields`). Line items accept optional `note` (at most 140 characters, no control characters), persisted in `delivery_order_item_notes`. Order metadata lives in `connect_external_orders` (`external_reference` unique per establishment, optional `label` ≤ 40 chars, `note` ≤ 280 chars). Repeating `external_reference` with another idempotency key returns `409` with `existing_order_id`. `external_reference`, `label`, `note`, and line notes never enter domain events or logs.
   - Price mismatch or invalid selection returns `409 commerce.checkout_repriced` with current pricing details and creates nothing.
   - Added `Actor::Integration` (`"integration"`) to `contracts/commerce/state-machines.json`, `contracts/events/schemas/OrderCancelled.v1.json`, and `domain::commerce::state_machine::Actor` on `placed -> accepted`, `placed -> cancelled`, `accepted -> preparing`, `preparing -> ready`, `accepted -> ready`, `ready -> completed`, and `{accepted, preparing, ready} -> cancelled`. `order_transitions::validate_actor` and `orders::update_state` restrict `integration` to `channel = 'external'` with `actor_account_id = NULL`.
   - `POST /api/v1/orders/{id}/transitions` (`orders.write`) returns `404` for non-external orders and applies to any external order of the establishment. Rejection remains unavailable to the `integration` actor (`409`).
   - Kitchen tickets, analytics, loyalty (safely no-ops without customer link), order expiry, and outbound webhooks handle `external` orders through the shared Commerce Core engine. Staff Web Push payloads include `path` (`/dashboard/integrations/orders` for `external`, `/dashboard/delivery/orders` otherwise), allowlisted by the service worker.

5. **Staff Dashboard for External Orders**
   - Added `/dashboard/integrations/orders` (plus transition, confirm-payment, and refund POSTs with CSRF) gated by `connect.order.progress` (`owner`, `manager`, `cashier`, `waiter`; `connect.api.use`; `after_expiry: complete_existing`) and `connect.order.refund` (`owner`, `manager`; no capability; `after_expiry: allow`). Shows orders from the last 7 days plus older orders with `refund_due_centavos > 0`, active orders first, with São Paulo local timestamps, item notes, cash change-for amounts, refund-due warnings, and refunded totals.

## Consequences

- Migration `20261226000039_connect_write_api.sql` is expand-only and rollback-safe (`ignore_missing = true`).
- No new dependencies were added.
- `API_ROUTES` remains the single source of truth for Axum routing (now merged per path), method-aware scope matching, and OpenAPI 3.1 generation (including `Idempotency-Key`, request schemas, and error responses).
