# ADR-032 — QR Connect Automations, Batch Catalog Import, Period Filters, and Read-Only MCP Module Tools

- **Status**: Accepted (`internal_preview`)
- **Date**: 2026-12-28
- **Scope**: Phase 11 Stage 6 — QR Connect (`docs/modules/CONNECT.md`, `docs/architecture/MCP.md`, `contracts/modules/connect.json`)

## Context

Establishments using QR Connect requested four operational capabilities without adding new commercial prices or dependencies, without altering existing MCP grants, and while preserving rollback safety and consumer privacy:

1. Declarative, loop-safe automations managed from `/dashboard/integrations/automations`.
2. Atomic, idempotent batch catalog import through `POST /api/v1/catalog/imports`.
3. Inclusive `business_date` period filters on `GET /api/v1/orders` and `GET /api/v1/payments`.
4. Read-only MCP tools (`list_orders`, `get_order`, `get_sales_report`) behind separate owner consent scopes (`orders.read`, `reports.read`).

## Decisions

1. **Automations Schema and Fixed Recipes (`connect_automations`, `connect_automation_runs`)**
   - Uses typed columns instead of JSON conditions because there are three fixed recipes: `accept_up_to`, `webhook_above`, and `complete_pickup_on_payment`.
   - `recipe`, `disabled_reason`, and `reason_code` have no SQLite `CHECK` constraints so future recipes or reasons never require rebuilding tables; validation lives in Rust enums.
   - `webhook_endpoint_id` has no foreign key so deleting a webhook endpoint works even while a rule references it (including under the previous binary); the runner marks missing endpoints `skipped` (`endpoint_missing`).
   - Run rows hold ids, status, timestamps, and reason codes only — never consumer names, phones, addresses, notes, labels, or external references.

2. **`system` Actor on `placed -> accepted` and Runner Design**
   - Added `system` to `placed -> accepted` in `contracts/commerce/state-machines.json` exclusively for owner-configured QR Connect automations. Existing SQL (`orders::update_state`) and `validate_actor` already accept `system` with a `NULL` account id.
   - The `connect.automations` outbox consumer only queues `pending` runs inside the outbox transaction with no network calls and no entitlement check. Because a new consumer has no checkpoint, it starts at `seq = 0` and ignores events older than 10 minutes (do not seed the checkpoint, or older unpublished events would stay pending forever).
   - A separate async runner (`application::connect::automations::runner`) polls every 500 ms with a read-only query first, then re-checks operational status, `connect.api.use` (and `connect.webhook.manage` for the webhook recipe), and owning-module authorization (`DeliveryOrderProgress` or `ConnectOrderProgress` as `Owner`, using `order.business_date`) before opening `commerce_writes::begin`.
   - The runner reads its clock after acquiring `commerce_writes::begin` so `validate_preconditions` never fails on stale timestamps. Actions and run status updates share one transaction (no lease columns needed). `Conflict`/`NotFound` end as `skipped` (`order_changed`); database errors retry up to 5 times with backoff before ending `failed`.
   - `accept_up_to` accepts only storefront delivery/pickup and external orders (never table, counter, or manual), reuses `delivery::acceptance::acceptance_promise_in` for storefront orders (including scheduled orders and zone travel time) and `DEFAULT_PREP_MINUTES` for external orders, and runs unconditionally of `CONNECT_WEBHOOK_MASTER_KEY`.
   - `complete_pickup_on_payment` runs only on `PaymentConfirmed` (reading `order_id` from the payload, never `aggregate_id`), only for storefront/external pickup orders in `ready` with payment still `confirmed`, so Fleet deliveries are never closed early.
   - `webhook_above` reuses `consumers::envelope_json` and `connect_deliveries::enqueue_in`, and creation refuses an endpoint already subscribed to the chosen event.
   - Four loop-protection layers: (1) transition `causation_id` carries the trigger `event_id` and the consumer skips events caused by a prior run on the same order; (2) `UNIQUE (automation_id, event_id)`; (3) cap of **200 runs per hour per automation**, which counter sales neither count towards nor meet, because no integration can create them and a terminal sends its offline queue at once (disabling the rule with `disabled_reason = 'hourly_limit'` and surfacing a highlighted notice on the dashboard); (4) max **10 automations per establishment**.
   - Auto-accept UI explicitly warns before saving that customers can no longer cancel alone after acceptance, that immediate orders reach the kitchen at once while scheduled orders are released near their time, and that automatically accepted orders may arrive without sound or a notice on the panel screen, while the phone notice says that the order was already accepted (ADR-035).

3. **Operations**
   - Added `connect.automation.manage` (`owner`, `connect.api.use`, `deny`), `connect.automation.disable` (`owner`, no capability, `allow`, also used for deletion), and `connect.mcp.read` (`owner`, `connect.api.use`, `deny`, surface `mcp`).
   - Manager views `/dashboard/integrations/automations` via `connect.integrations.view`; owners can disable or delete rules after plan expiry or suspension.

4. **Batch Catalog Import (`POST /api/v1/catalog/imports`)**
   - Synchronous atomic batch of 1 to 200 draft products (`catalog.write`), body limit 1 MiB only on this route (inner layer overrides the 64 KiB router limit) with its own 413 message.
   - Strict JSON parsing refuses non-objects, unknown fields, duplicate keys, and explicit `null` on non-nullable fields; on structural mismatch with a valid `{"items": [...]}` array, falls back to item-by-item parsing solely to report line numbers (`422` with `errors: [{line, client_ref, code}]`, never writing from `serde_json::Value`).
   - The change history (ADR-031) gets one row for all new products and one row per price or availability that changed, by the actor `integration`.
   - All items are validated before the first write. Updates (items with `id`) refuse `visible` and require at least one changed field; creates check `MAX_MENU_ROWS_AFTER_COPY` (5,000 rows), while update-only imports bypass it so oversized menus can still be repriced.
   - A 1 MiB body fits hundreds of thousands of empty items, so the parser keeps at most 201 and skips the rest, and one import at a time is parsed and written per server; the others wait with their body only.
   - Runs in one `BEGIN IMMEDIATE` transaction with a savepoint so `2xx` and `422` outcomes are persisted in `connect_idempotency_records`, together with the history rows, which carry the actor `integration` and no credential id. Marks `has_unpublished_changes = 1` once, returns `published: false`, and refreshes kitchen boards after commit.
   - Documented warning: `client_ref` (max 64 chars) must not carry consumer personal data.

5. **Period Filters on Orders and Payments**
   - Added optional inclusive `from` and `to` (`YYYY-MM-DD`, `from <= to`, at most 366 days when both are supplied) to `GET /api/v1/orders` and `GET /api/v1/payments`.
   - When a period is supplied, dedicated SQL queries filter with `o.business_date BETWEEN ? AND ?` (starting payments from `orders o CROSS JOIN order_payments p`) so SQLite uses `UNIQUE (establishment_id, business_date, order_number)`.
   - Existing `business_date` rules stay unchanged and are documented: storefront orders use the establishment time zone with a 04:00 cutoff (`Schedule::business_date_at`), while external, table, counter, and manual orders use the São Paulo calendar date (`domain::commerce::order::business_date`). `/api/v1/reports/*` uses the establishment's local calendar day, so totals near midnight can differ.

6. **MCP Module Scopes and Read-Only Tools**
   - Added `orders.read` and `reports.read` in new tables `mcp_code_module_scopes` (FK to `mcp_codes` `ON DELETE CASCADE`) and `mcp_grant_module_scopes` (no FK to `mcp_grants`, cleaned by `AFTER DELETE` and `AFTER UPDATE OF id` triggers on `mcp_grants`).
   - `contracts/mcp/clients.json`, `contracts/mcp/tools.json`, `scopes_supported`, and `WWW-Authenticate` challenges stay unchanged so existing grants and clients are unaffected. New module tools live in `contracts/mcp/connect-tools.json`.
   - `normalize_scope` ignores known module scopes when evaluating menu scopes, still rejects unknown scopes, and refuses requests containing only module scopes with no menu scope (`invalid_scope`).
   - Consent renders separate optional unchecked checkboxes (`orders_read`, `reports_read`) gated by active Connect (and Analytics for reports), re-checked at submit against the active unit of the session.
   - Calling a module tool without its scope or after plan expiry returns HTTP `200` with `isError: true` and a structured error code (never a `403` menu challenge). `get_sales_report` authorizes both `Operation::ConnectMcpRead` and `Operation::AnalyticsReportAdvanced` as `Owner`, sharing period parsing and JSON output with `/api/v1/reports/sales` via `application::analytics::report_json`.
   - All three tools return zero consumer personal data, free notes, labels, external references, or order `public_id` values.

## Rollback and Known Trade-Offs

- **Old binary and `system` acceptance**: the previous binary never re-validates past transitions, so orders accepted by an automation remain readable.
- **Old binary and automations**: the previous binary ignores the new tables and consumer; on roll-forward, missed events older than 10 minutes are ignored.
- **Old binary and MCP module connections**: because `mcp_grant_module_scopes` has no FK to `mcp_grants`, reconnecting in the previous binary succeeds and the `AFTER UPDATE OF id` trigger clears the module scopes cleanly. However, an AI client that replays the full granted scope including `orders.read` or `reports.read` will receive `invalid_scope` from the previous binary on refresh or authorization until the owner reconnects with menu scopes only. Connections created without those checkboxes are unaffected. Accepted trade-off; documented in `docs/operations/RUNBOOK.md`.
- **Auto-accept and notices**: automatically accepted orders change state before the 5 s order-center poll, so the panel may stay silent. Both push senders wait for the first try of a pending `accept_up_to` run (30 s at most). Then the notice of ADR-035 says "accepted automatically", and the older push skips the order.

## Consequences

- Migration `20261227000048_connect_automations_mcp_scopes.sql` is expand-only.
- No new crate dependencies were added.
- Data export classification: `connect_automations` is exportable configuration; `connect_automation_runs`, `mcp_code_module_scopes`, and `mcp_grant_module_scopes` are excluded.
