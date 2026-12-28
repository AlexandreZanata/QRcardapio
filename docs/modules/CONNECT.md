# QR Connect

> **Status: Internal preview — not sellable, lifecycle `internal_preview`.** Access needs an explicit operator grant. The six original MCP tools (`menu.read`, `menu.write`) are **not** part of Connect and stay available as described in [MCP.md](../architecture/MCP.md); the three optional read-only tools (`orders.read`, `reports.read`) require Connect. Decision records: [ADR-017](../decisions/ADR-017-qr-connect-api-and-webhooks.md), [ADR-023](../decisions/ADR-023-connect-write-api.md), [ADR-032](../decisions/ADR-032-connect-automations-import-and-mcp-tools.md).

| Field | Value |
|---|---|
| Module code | `connect` (commercial name "QR Connect") |
| Status | Internal preview — explicit operator grant, not sellable |
| Phase | 11 |
| Lifecycle | `internal_preview` (sale: `never`, grants: `explicit_grant_only`, per [module-lifecycle.json](../../contracts/commercial/module-lifecycle.json)) |
| Monthly price | R$ 24,90 (`monthly_price_centavos: 2490`, catalog version 1, effective 2026-11-24) |
| Bundles | `complete` (QR Complete) only |
| Affiliate eligible | Yes |
| Standalone | Yes (`requires_modules: []`) |
| Module contract | [contracts/modules/connect.json](../../contracts/modules/connect.json) |

Source of truth: [modules.json](../../contracts/commercial/modules.json), [capabilities.json](../../contracts/entitlements/capabilities.json), [authorization-rules.json](../../contracts/entitlements/authorization-rules.json), [registry.json](../../contracts/events/registry.json), [MCP tools](../../contracts/mcp/tools.json), [MCP clients](../../contracts/mcp/clients.json). See also [MODULE_CATALOG.md](../business/MODULE_CATALOG.md) and [EVENT_CONTRACTS.md](../architecture/EVENT_CONTRACTS.md). If this document and a contract disagree, the contract wins.

## 1. Commercial objective

Sell **commercial programmatic access** to an establishment's data and operations: a versioned REST API with scoped, revocable credentials, outbound webhooks, import/export, automations and advanced MCP features, documented by OpenAPI. Connect monetizes external integrations (ERPs, accounting, BI, marketing tools, in-house apps). It never monetizes the internal APIs QR Cardápio's own apps use, and never takes away the MCP connector current customers already use.

## 2. Target audience

| Audience | Need |
|---|---|
| Owners with an accountant, ERP or BI tool | Pull orders, payments and catalog automatically. |
| Multi-unit operators and agencies | Sync catalog and receive order events in their own systems. |
| Developers hired by an establishment | Stable, documented, versioned API with test-friendly idempotency. |

Not targeted: consumers, couriers, or owners who only use AI assistants through the existing MCP connector (no Connect needed).

## 3. Problems solved

| Problem | How Connect addresses it |
|---|---|
| Manual re-typing of sales into ERPs or spreadsheets. | Read API and webhooks for orders and payments. |
| Polling for changes. | Signed webhooks for the contracted events. |
| Shared passwords with third parties. | Per-integration credentials with scopes, expiry and instant revocation. |
| Duplicate writes on network retries. | Mandatory `Idempotency-Key` on writes. |
| No visibility into what an integration did. | Per-credential request logs and webhook delivery logs. |

## 4. MVP scope

1. Integration credentials per establishment: issue (`connect.credential.issue`, secret shown once), scope selection, optional expiry, revocation (`connect.credential.revoke`), last-used timestamp.
2. Versioned REST API under `/api/v1/` for the resources that exist: establishment, catalog (read, draft write, and full-draft publish), external orders (`channel = 'external'`), order reads, and payments.
3. Credential scopes enforced on every `connect.api.call` in addition to `connect.api.use` (`catalog.read`, `orders.read`, `payments.read`, `catalog.write`, `catalog.publish`, `orders.write`, and `analytics.read` stored in `connect_credential_analytics_scopes`).
4. Per-credential (60/min), per-establishment (120/min), and per-establishment publish (6/min) rate limits, plus a limit of failed authentications per IP address (30/min), with `429` and `Retry-After`.
5. Request logs (`ApiRequestLog`) visible to the owner.
6. Mandatory `Idempotency-Key` (1–128 visible ASCII chars) for every non-GET `/api/v1/*` call (`IdempotencyRecord`), stored per credential with SHA-256 request hash for 7 days and pruned by maintenance (ADR-023).
7. Outbound webhooks for the eight consumed events (section 15), configured through `connect.webhook.configure`, HMAC-signed, retried, with delivery logs.
8. `GET /api/v1/openapi.json` generated from implemented routes only (including request bodies, responses, and `Idempotency-Key`).
9. Dashboard pages `GET /dashboard/integrations/credentials` and `GET /dashboard/integrations/orders` in `pt-BR`, `en` and `es`.
10. Half-and-half external orders (ADR-029): `POST /api/v1/orders` accepts optional `half: { product_id, variation_id }` (documented in OpenAPI), and order reads expose `halves` when present (`position`, `product_id`, `name`, `whole_price_centavos`).
11. Automations (ADR-032): `/dashboard/integrations/automations` offers three fixed recipes (`accept_up_to`, `webhook_above`, `complete_pickup_on_payment`) with 7-day counters, last 10 runs (order number, amount of the event that started the run — for a partial refund, the refunded amount — and a link to the order center on the business date of the order, or to the external orders page while it still lists the order), loop protection (causation check, unique `(automation_id, event_id)`, 200 runs/hour auto-pause with `hourly_limit`, max 10 rules), and a 10-minute staleness cutoff.
12. Batch catalog import (ADR-032): `POST /api/v1/catalog/imports` creates or updates up to 200 draft products atomically (`1 MiB` limit, `Idempotency-Key`, per-line `422` errors, `published: false`). Creating requires `category_id`, `name` and `price_centavos` (without `id`); updating requires `id` plus at least one changed field (`visible` refused; `client_ref` does not count).
13. Period filters (ADR-032): optional inclusive `from`/`to` (`YYYY-MM-DD`, max 366 days) on `GET /api/v1/orders` and `GET /api/v1/payments`, filtering by stored `business_date`.
14. Read-only MCP module tools (ADR-032): `list_orders`, `get_order` (`orders.read`) and `get_sales_report` (`reports.read`, also requires `analytics.reports.advanced`) behind separate optional consent checkboxes without changing existing MCP grants.

## 5. Future scope

- Async bulk export jobs over the API (orders history CSV/JSON files).
- Third-party developer apps (OAuth authorization code for partners) and named external integrations; integrations Connect does not cover remain the `exclusive_integrations` add-on (custom quote).
- Additional MCP write tools or POS tools gated by Connect.
- Usage metering (`usage_metering`) counters for billing reconciliation.

## 6. Domain entities

| Entity | Purpose | Key fields (conceptual) |
|---|---|---|
| `IntegrationCredential` | Secret that authenticates one integration for one establishment. | `id`, `establishment_id`, label, `secret_hash`, `last4`, `expires_at`, `revoked_at`, `created_by` |
| `CredentialScope` | Scope granted to a credential. | `credential_id`, `establishment_id`, `scope` |
| `WebhookEndpoint` | HTTPS destination and subscribed events. | `id`, `establishment_id`, URL, event types, secret version, state, consecutive failures |
| `WebhookDelivery` | One attempt sequence for one event to one endpoint. | `endpoint_id`, `event_id`, attempt count, next attempt, last status code, outcome |
| `ApiRequestLog` | Metadata of one API call. | `credential_id`, method, route template, status, latency, request id, timestamp |
| `IdempotencyRecord` | Stored outcome of a write. | `(establishment_id, credential_id, idempotency_key)`, `request_hash`, `status_code`, `response_body`, `expires_at_ms` |
| `ExternalOrder` | Integration metadata for a Commerce Core `external` order. | `order_id`, `establishment_id`, `credential_id`, `external_reference`, `label`, `note` |
| `Automation` | Owner-configured fixed-recipe automation rule. | `id`, `establishment_id`, `recipe`, `trigger_event`, `amount_centavos`, `webhook_endpoint_id`, `enabled`, `disabled_reason`, `enabled_at_ms` |
| `AutomationRun` | Queued and executed run record for one automation and event (no amounts, no PII). | `id`, `establishment_id`, `automation_id`, `event_id`, `event_seq`, `event_type`, `order_id`, `status`, `reason_code`, `attempts`, `created_at_ms` |

## 7. Responsibilities

Connect **owns**: credentials, scopes, authentication of `/api/v1/*`, rate limiting, request logs, idempotency records, webhook endpoints and deliveries, OpenAPI generation, automations, and optional Connect MCP tools (`list_orders`, `get_order`, `get_sales_report`).

Connect **delegates**: every business operation to the owning module's application layer, which runs its own `authorize(...)`. Connect never bypasses another module's lifecycle, roles or capability (for example, publishing a menu through the API still requires `menu.publish`).

Connect **does not own**: the existing MCP connector, OAuth for AI clients, internal app APIs, or any business data.

### Internal APIs are not Connect

| Surface | Audience | Owner | Connect? |
|---|---|---|---|
| `/dashboard/*` (session + `_csrf`) | Members | Each module | No |
| `/mcp` and `/mcp/oauth/*` (`menu.read`, `menu.write`) | AI clients authorized by an owner | QR Menu / QR Core | No (the three optional `orders.read`/`reports.read` tools depend on Connect) |
| `/api/storefront/v1/*` | Consumers of the Delivery storefront | QR Delivery | No |
| `/api/tables/v1/*` | Consumers in a table session | QR Tables | No |
| `/api/tools/qr.svg`, `/api/tools/qr.png` | Public free tools | QR Core | No |
| `/api/v1/*` | `integration_credential` | QR Connect | Yes |

Internal APIs may change with app releases. Only `/api/v1/*` carries a public stability promise: additive changes within `v1`; breaking changes ship as `v2` with a published deprecation period.

### Existing MCP connector (preserved)

The six tools `get_account_settings`, `update_account_settings`, `get_menu_draft`, `apply_menu_changes`, `publish_menu` and `unpublish_menu`, with OAuth scopes `menu.read` and `menu.write`, remain available to current customers **without Connect**. Connect's lifecycle, purchase, expiry or cancellation never changes them. `publish_menu` continues to be gated only by `menu.publish`. Advanced MCP features are additive tools and scopes; they never move the six existing tools behind Connect.

## 8. Invariants

1. A credential belongs to exactly one `establishment_id`; it can never read or write another tenant.
2. Secrets are stored only as SHA-256 hashes of high-entropy random values (consistent with session and MCP tokens); the plaintext is shown once.
3. A revoked or expired credential fails authentication on the next request; there is no cache that outlives revocation.
4. Every call requires `connect.api.use`, the needed scope, and the target operation's own authorization; failing any one denies the call.
5. Every non-GET call without a valid `Idempotency-Key` (1–128 visible ASCII chars) is rejected (`400`); the same key with a different method, path or body returns `422`; the same key with the same hash replays the stored `2xx`/`409`/`422` response with `Idempotency-Replayed: true`. `400`/`401`/`403`/`404`/`413`/`415`/`429`/`5xx` are never stored. `POST /api/v1/catalog/publish` writes files outside SQLite; repeating it is harmless.
6. Webhook payloads contain only the event envelope; no PII, no secrets, no enrichment beyond the registry payload.
7. OpenAPI lists only implemented routes (release gate).
8. Existing MCP grants keep `menu.read` / `menu.write` regardless of Connect state (release gate).
9. Money in API payloads is integer centavos (`*_centavos`); no decimals or floats.

## 9. Business rules

| Topic | Rule |
|---|---|
| Credential issue | `connect.credential.issue`: owner only, requires `connect.api.use`; label required; at least one scope; optional expiry, valid until that day ends in Brasília (UTC-3). A form sent twice creates one credential, and the second answer does not show the key again. |
| Credential limit | Bounded number of active credentials per establishment (design default 10, not contracted). |
| Scopes | Naming follows the MCP convention `<resource>.read` / `<resource>.write`. Contracted in [contracts/connect/scopes.json](../../contracts/connect/scopes.json) with parity test against `domain::connect::ConnectScope`: read scopes `catalog.read`, `orders.read`, `payments.read` (in `connect_credential_scopes`), write scopes `catalog.write`, `catalog.publish`, `orders.write` (in `connect_credential_write_scopes`, unchecked by default in the form), and `analytics.read` (in `connect_credential_analytics_scopes`, unchecked by default, requires QR Analytics). None expose or accept consumer PII. `catalog.publish` publishes the entire draft, including changes made in the dashboard. |
| Revocation | `connect.credential.revoke`: owner only, no capability, `allow`; immediate; available after expiry and during suspension; revoking twice changes nothing. Removing the creating member from `establishment_members` automatically revokes credentials they created (SQLite trigger + auth check). |
| Webhook management | `connect.webhook.configure`: owner only, requires `connect.webhook.manage`. A creation form sent twice creates one endpoint and shows the same secret. |
| Rate limits | GCRA (`governor`) per credential (60/min), per establishment (120/min), and for `POST /api/v1/catalog/publish` (6/min per establishment), spent by refused calls too. After 30 failed authentications in a minute an IP address gets `429` before its token reaches SQLite; valid calls never count against it, nor do calls with a revoked or expired key, which spend that key's own limit. All answer `429` with `Retry-After`. `usage_metering` counters wait for that service. |
| Last use | `last_used_at` is written at most once a minute per credential, so reads do not take the SQLite write lock. |
| Idempotency | Mandatory `Idempotency-Key` (1–128 visible ASCII chars) on every non-GET call; SHA-256 request hash stored per credential in `connect_idempotency_records` for 7 days and pruned by maintenance. `2xx`, `409`, and `422` business outcomes are stored atomically with DB writes. |
| External orders | `fulfillment: "delivery"` means the external platform delivers (QR Fleet skips courier dispatch). Integrators must not place consumer personal data in `label`, `note`, or line `note` fields. `orders.write` may update any external order of the establishment, including orders created by other keys. |
| Webhooks | HTTPS only; at-least-once delivery; receivers dedupe by `event_id`; ordering guaranteed only per aggregate and endpoint (later events wait while an earlier one is retried); exponential backoff counted from each response, up to 8 attempts or 24 hours, then dead letter; a delivery that could not leave in 24 hours (endpoint disabled, Connect expired, establishment suspended) also ends as dead letter. |
| Endpoint disabling | An endpoint is disabled when one of its deliveries gives up and at least the last 5 attempts to that endpoint failed. The 8 attempts take about 5 hours, so a short outage never disables it, and one refused event does not while others are delivered. Destinations refused by the SSRF check give up at once. The dashboard shows the state and the reason; no other notice is sent. Events that occur while an endpoint is disabled are not queued: integrators reconcile through the API. |
| Webhook fairness | 8 sends at a time in the process and 2 per establishment. Each send frees its slot when it ends, so a slow endpoint does not delay other establishments. |
| Webhook signature | HMAC-SHA256 over timestamp and body with a per-endpoint secret; receivers reject timestamps older than 5 minutes; secret rotation keeps the previous secret valid for 24 hours. The rotation form carries the version it replaces: repeating it (double click, reload) during those 24 hours changes nothing and shows the same new secret, and an older page is refused. |
| Logs | Request logs and delivery logs retained 30 days (design default, not contracted); bodies never stored. Calls answered `429`, and calls with a revoked or expired credential, are logged at most once a minute per credential, because no limit bounds how many arrive. |
| Errors | JSON problem objects with a stable `code` mapped from the i18n error keys; `401` (auth), `403` (scope, permission or capability, distinguishable), `404` (other tenant or missing), `409`, `422`, `429`. |

## 10. State machines

`state_machines` is empty in the module contract. Connect drives no machine of [state-machines.json](../../contracts/commerce/state-machines.json) by itself; write APIs call Commerce Core as `integration` (for `channel = 'external'` orders), and the automation runner asks Commerce Core to execute `placed → accepted` and `ready → completed` as `system` (for owner-configured automations). Credential validity (active, expired, revoked), webhook endpoint health (enabled, disabled), and automation pause states are internal statuses, not contracted machines, and emit no events in contract version 1.

## 11. Permissions

| Operation | Roles | Capability | After expiry | Source |
|---|---|---|---|---|
| `connect.api.call` | `integration_credential` | `connect.api.use` | `deny` | authorization-rules.json |
| `connect.catalog.write` | `integration_credential` | `connect.api.use` | `deny` | authorization-rules.json |
| `connect.order.place` | `integration_credential` | `connect.api.use` | `deny` | authorization-rules.json |
| `connect.order.progress` | `owner`, `manager`, `cashier`, `waiter` | `connect.api.use` | `complete_existing` | authorization-rules.json |
| `connect.order.refund` | `owner`, `manager` | none | `allow` | authorization-rules.json |
| `connect.integrations.view` | `owner`, `manager` | none | `allow` | authorization-rules.json |
| `connect.credential.issue` | `owner` | `connect.api.use` | `deny` | authorization-rules.json |
| `connect.credential.revoke` | `owner` | none | `allow` | authorization-rules.json |
| `connect.webhook.configure` | `owner` | `connect.webhook.manage` | `deny` | authorization-rules.json |
| `connect.webhook.disable` | `owner` | none | `allow` | authorization-rules.json |
| `connect.automation.manage` | `owner` | `connect.api.use` | `deny` | authorization-rules.json |
| `connect.automation.disable` | `owner` | none | `allow` | authorization-rules.json |
| `connect.mcp.read` | `owner` | `connect.api.use` | `deny` | authorization-rules.json |

Open decisions closed (ADR-017): `owner` and `manager` may view `/dashboard/integrations/credentials` and logs via `connect.integrations.view`; disabling or deleting a webhook endpoint after expiry or during suspension uses `connect.webhook.disable` (`after_expiry: allow`).

`integration_credential` is implemented in `domain::entitlements::ActorRole`. Webhook delivery runs as the `system` role, re-checking `connect.webhook.manage` for the establishment. `authorize_with_catalog(...)` evaluates module lifecycle, establishment operational state, member permission (credential scopes take the place of member roles), deployment enforcement and commercial entitlement, in that order.

## 12. Commercial capabilities

| Capability | Summary (capabilities.json) |
|---|---|
| `connect.api.use` | Use the versioned commercial REST API with scoped credentials. |
| `connect.webhook.manage` | Manage outbound webhooks to external systems. |

Granted by `connect` version 1 (R$ 24,90, `2490` centavos) and the `complete` bundle. Cycle discounts come only from [billing-cycles.json](../../contracts/commercial/billing-cycles.json) through the Commercial Engine. Contracted after-expiry behavior: "Credentials stop authenticating and webhooks stop. Existing MCP connections granted before this module keep their menu.read and menu.write scopes."

## 13. Technical dependencies

| Dependency | Status | Why |
|---|---|---|
| `identity`, `establishments`, `members`, `tenancy` | Implemented | Owners manage credentials; tenant scoping. |
| `commercial`, `entitlements` | Implemented | Capabilities and `authorize(...)`. |
| `events` | Partial | Webhooks need the outbox dispatcher (Commerce Core, phase 3). |
| `usage_metering` | Planned | Per-establishment API and webhook counters; Connect cannot launch without it. |
| Optional modules (`menu`, `delivery`, `tables`, `kitchen`, `fleet`, `loyalty`, `analytics`, `pos`) | Only `menu` implemented | Resources exposed by the API grow with them. |
| `reqwest` (existing) | Implemented | Outbound webhook calls; no new HTTP client. |

No API gateway, no Redis, no message broker, no Node runtime. Webhooks are sent by an in-process worker reading the outbox.

## 14. Published events

None. `events.publishes` is empty in [connect.json](../../contracts/modules/connect.json). Writes made through the API emit the owning module's events (for example `CatalogPublished`, written by `core.publishing` for QR Menu), never Connect events.

## 15. Consumed events

These are the only event types available as webhooks in contract version 1.

| Event | Producer | Webhook use |
|---|---|---|
| `CatalogPublished` | `core.publishing` | Catalog changed (`channel`, `publication_version`); integrator re-reads the catalog. |
| `OrderCreated` | `commerce` | New order in any channel. |
| `OrderAccepted` | `commerce` | Order accepted with `promised_at`. |
| `OrderCompleted` | `commerce` | Order completed. |
| `OrderCancelled` | `commerce` | Order cancelled with `reason_code`. |
| `PaymentConfirmed` | `commerce.payments` | Payment confirmed (`amount_centavos`, `method`). |
| `PaymentRefunded` | `commerce.payments` | Refund registered. |
| `DeliveryCompleted` | `fleet` | Delivery finished; `order_id` is null for deliveries registered outside an order. |

The consumer is idempotent by `event_id`; each `(endpoint_id, event_id)` pair produces at most one `WebhookDelivery`. Events are delivered only to endpoints of the same `establishment_id` that subscribed to that type.

## 16. HTTP contracts

All routes are in `internal_preview` and need an operator grant. The OpenAPI 3.1 document, the router and the scope check all read `API_ROUTES`; its handlers are chosen by an exhaustive match.

| Method | Path | Audience | Status | Behavior |
|---|---|---|---|---|
| `GET` | `/api/v1/openapi.json` | `integration_credential` | Internal preview | OpenAPI 3.1 of implemented `/api/v1/*` routes only; `Authorization: Bearer` required. |
| `GET` | `/api/v1/establishment` | `integration_credential` | Internal preview | Establishment profile (`catalog.read`, no owner PII). |
| `GET` | `/api/v1/catalog` | `integration_credential` | Internal preview | Categories, cursor-paginated products, variations, add-ons (`catalog.read`). |
| `GET` | `/api/v1/orders` | `integration_credential` | Internal preview | Cursor-paginated orders (`orders.read`, optional `state`, `from`/`to` inclusive `business_date`, no consumer PII). |
| `GET` | `/api/v1/orders/{id}` | `integration_credential` | Internal preview | Single order and items (`orders.read`, no consumer PII and no consumer tracking id). |
| `GET` | `/api/v1/payments` | `integration_credential` | Internal preview | Cursor-paginated payments (`payments.read`, optional `order_id`, `from`/`to` inclusive order `business_date`, no consumer PII). |
| `GET` | `/api/v1/payments/{id}` | `integration_credential` | Internal preview | Single payment (`payments.read`, no consumer PII). |
| `POST` | `/api/v1/catalog/products` | `integration_credential` | Internal preview | Create draft product (`catalog.write`, `connect.catalog.write`, returns `published: false`). |
| `POST` | `/api/v1/catalog/imports` | `integration_credential` | Internal preview | Atomic batch create/update up to 200 draft products (`catalog.write`, 1 MiB limit, per-line `422` errors, `published: false`). Do not put personal data in `client_ref`. |
| `PATCH` | `/api/v1/catalog/products/{id}` | `integration_credential` | Internal preview | Partial update of draft product (`catalog.write`, `connect.catalog.write`, unknown/`null` fields `400`). |
| `DELETE` | `/api/v1/catalog/products/{id}` | `integration_credential` | Internal preview | Delete draft product (`catalog.write`, `connect.catalog.write`, historical order items untouched). |
| `POST` | `/api/v1/catalog/categories` | `integration_credential` | Internal preview | Create draft category (`catalog.write`, `connect.catalog.write`, returns `published: false`). |
| `PATCH` | `/api/v1/catalog/categories/{id}` | `integration_credential` | Internal preview | Partial update of draft category (`catalog.write`, `connect.catalog.write`, unknown/`null` fields `400`). |
| `PATCH` | `/api/v1/catalog/variations/{id}` | `integration_credential` | Internal preview | Update variation `price_centavos` / `available` only (`catalog.write`, `connect.catalog.write`). |
| `PATCH` | `/api/v1/catalog/options/{id}` | `integration_credential` | Internal preview | Update add-on option `price_centavos` / `available` only (`catalog.write`, `connect.catalog.write`). |
| `POST` | `/api/v1/catalog/publish` | `integration_credential` | Internal preview | Publish entire draft menu including dashboard edits (`catalog.publish`, `menu.publish` rules, 6/min per establishment). |
| `POST` | `/api/v1/orders` | `integration_credential` | Internal preview | Create server-priced `external` order (`orders.write`, `connect.order.place`; `delivery` means the external platform delivers; no consumer PII; do not put personal data in `label`, `note`, or line `note`). |
| `POST` | `/api/v1/orders/{id}/transitions` | `integration_credential` | Internal preview | Transition `external` order as `integration` actor (`orders.write`, any external order of the establishment, `placed → cancelled` allowed, `404` on non-external orders). |
| `GET` | `/dashboard/integrations/credentials` | `member` | Internal preview | Askama SSR credentials, webhooks, request and delivery logs (`connect.integrations.view`). |
| `GET` | `/dashboard/integrations/orders` | `member` | Internal preview | External orders from the last 7 days plus older orders with a refund due, active first (`connect.order.progress`). |
| `POST` | `/dashboard/integrations/orders/{id}/transition` | `member` | Internal preview | Accept, reject, prepare, mark ready, complete, or cancel an external order (`connect.order.progress`). |
| `POST` | `/dashboard/integrations/orders/{id}/payments/{payment_id}/confirm` | `member` | Internal preview | Confirm offline payment of an external order (`connect.order.progress`). |
| `POST` | `/dashboard/integrations/orders/{id}/payments/{payment_id}/refund` | `member` | Internal preview | Record refund of an external order payment (`connect.order.refund`, `owner`/`manager`, `allow`). |
| `GET` | `/api/v1/reports/{sales,channels,products,times}` | `integration_credential` | Internal preview | Read aggregated Analytics reports in integer centavos/seconds (scope `analytics.read`, double authorization with `analytics.report.read`). |
| `POST` | `/dashboard/integrations/credentials` | `member` | Internal preview | Issue credential (`connect.credential.issue`); secret shown once in `no-store` response. |
| `POST` | `/dashboard/integrations/credentials/{id}/revoke` | `member` | Internal preview | Revoke credential (`connect.credential.revoke`, `after_expiry: allow`). |
| `POST` | `/dashboard/integrations/webhooks` | `member` | Internal preview | Register HTTPS webhook (`connect.webhook.configure`); secret shown once. |
| `POST` | `/dashboard/integrations/webhooks/{id}/rotate` | `member` | Internal preview | Rotate the signing secret given as `secret_version`, with 24 h overlap (`connect.webhook.configure`). Safe to repeat. |
| `POST` | `/dashboard/integrations/webhooks/{id}/enable` | `member` | Internal preview | Re-validate and re-enable webhook (`connect.webhook.configure`). |
| `POST` | `/dashboard/integrations/webhooks/{id}/disable` | `member` | Internal preview | Disable webhook (`connect.webhook.disable`, `after_expiry: allow`). |
| `POST` | `/dashboard/integrations/webhooks/{id}/delete` | `member` | Internal preview | Delete webhook (`connect.webhook.disable`, `after_expiry: allow`). |
| `GET` | `/dashboard/integrations/automations` | `member` | Internal preview | Askama SSR automations page (`connect.integrations.view`; opens when Connect active or existing rules remain). |
| `POST` | `/dashboard/integrations/automations` | `member` | Internal preview | Create automation from a fixed recipe (`connect.automation.manage`; webhook recipe also checks `connect.webhook.configure`). |
| `POST` | `/dashboard/integrations/automations/{id}/enable` | `member` | Internal preview | Re-enable automation and reset `enabled_at_ms` (`connect.automation.manage`). |
| `POST` | `/dashboard/integrations/automations/{id}/disable` | `member` | Internal preview | Pause automation (`connect.automation.disable`, `after_expiry: allow`). |
| `POST` | `/dashboard/integrations/automations/{id}/delete` | `member` | Internal preview | Delete automation (`connect.automation.disable`, `after_expiry: allow`). |

Period filter note: `business_date` is stored differently per channel — storefront orders use the establishment's time zone with a 04:00 cutoff (`Schedule::business_date_at`), whereas external, table, counter and manual orders use the São Paulo calendar date (`domain::commerce::order::business_date`). `/api/v1/reports/*` aggregates by the establishment's local calendar day, so totals near midnight can differ.

Conventions for `/api/v1/*`: JSON only (`application/problem+json` on errors), `Authorization: Bearer <credential>` header only (never query strings or session cookies), cursor pagination, invalid or oversized query parameters answered with `422`, `X-Request-Id` on every response, `Cache-Control: no-store`, no `Set-Cookie`, CORS disabled.

## 17. Integration contracts

- **Inbound API.** `ApiGuard` checks the failed-authentication limit of the IP address, authenticates the credential, resolves `establishment_id` from it, applies the credential and establishment limits, calls `authorize(connect.api.call)` and checks the scope of the matched route (`HEAD` maps to `GET` on read routes). Read handlers run tenant-scoped queries; write handlers enforce `Idempotency-Key`, reject non-object JSON bodies (including nested structs), and call the owning module's application function, which runs its own authorization.
- **Outbound webhooks.** The outbox consumer (`application::connect::consumers`) queues one delivery per endpoint, idempotent by `event_id`, under the same billing mode as the API and the sender (sandbox, production or not enforced). A separate sender (`application::connect::dispatcher`) leases and sends them; request-log writes and cleanup run in their own task (`application::connect::maintenance`). Headers carry delivery id, event type, timestamp and signature; body is the registry envelope (`event_id`, `event_type`, `event_version`, `establishment_id`, `aggregate_type`, `aggregate_id`, `correlation_id`, `causation_id`, `occurred_at`, `payload`). Receivers must answer `2xx` within 10 seconds.
- **MCP.** The existing connector keeps its own OAuth (`mcp_grants`, `menu.read` / `menu.write`). The `scope` columns of the original MCP tables only accept `menu.read` and `menu.read menu.write`, so the optional Connect scopes `orders.read` and `reports.read` live in the expand-only tables `mcp_code_module_scopes` and `mcp_grant_module_scopes` (migration `20261227000048`, ADR-010, ADR-032).
- **Analytics.** Exposed through scope `analytics.read` (table `connect_credential_analytics_scopes`) and `GET /api/v1/reports/{sales,channels,products,times}`, enforcing both `connect.api.call` and `analytics.report.read` (`analytics.reports.advanced`). Integer centavos and seconds only, with optional station breakdown and no courier, operator, register, cash session or consumer data ([ADR-030](../decisions/ADR-030-analytics-times-goals-and-reports-api.md)).
- **Usage metering.** Connect reports call and delivery counts; external costs, if any, follow the `external_usage` add-on policy.

## 18. Conceptual persistence model

| Table (proposed) | Key / constraints | Notes |
|---|---|---|
| `connect_credentials` | `id`; unique `prefix`, unique `secret_hash` | `establishment_id`, label, `last4`, `expires_at`, `revoked_at`, `last_used_at`, delete trigger on `establishment_members`. |
| `connect_credential_scopes` | `(credential_id, scope)` | `establishment_id` composite FK to `connect_credentials(id, establishment_id)`. |
| `connect_webhook_endpoints` | `id`; unique `(id, establishment_id)` | URL, subscribed types JSON, `secret_version`, `previous_secret_version`, `previous_secret_expires_at_ms`, enabled flag, `disabled_reason`, failure counter. |
| `connect_webhook_deliveries` | unique `(endpoint_id, event_id)` | `aggregate_type`, `aggregate_id`, `envelope_json`, status, attempts, `next_attempt_at_ms`, `first_attempt_deadline_ms`, lease token/expiry, last status/error. |
| `connect_request_logs` | `id`; index `(establishment_id, created_at_ms)` | Metadata only; batched insert via bounded channel; pruned after 30 days. |
| `connect_credential_write_scopes` | `(credential_id, scope)` | Write scopes (`catalog.write`, `catalog.publish`, `orders.write`), composite FK to `connect_credentials(id, establishment_id)`. |
| `connect_credential_analytics_scopes` | `(credential_id, scope)` | Analytics read scope (`analytics.read`, migration `20261227000046`), composite FK to `connect_credentials(id, establishment_id)`. |
| `connect_idempotency_records` | `(credential_id, idempotency_key)` | `establishment_id`, SHA-256 `request_hash`, `status_code`, `response_body`, `expires_at_ms` (7 days). |
| `connect_external_orders` | `order_id`; unique `(establishment_id, external_reference)` | `credential_id` (`ON DELETE SET NULL`), optional `label` (≤ 40) and `note` (≤ 280), composite FK to `orders(establishment_id, id)`. |
| `connect_automations` | `id`; unique `(id, establishment_id)` | `recipe`, `trigger_event`, optional `amount_centavos` (`1..=1000000`), optional `webhook_endpoint_id` (no FK), `enabled`, `disabled_reason`, `enabled_at_ms`. |
| `connect_automation_runs` | `id`; unique `(automation_id, event_id)` | Composite FK to `connect_automations(id, establishment_id)` `ON DELETE CASCADE`; holds ids, status, reason codes, attempts and timestamps only (no amounts or PII). |
| `mcp_code_module_scopes` | `(code_hash, scope)` | `establishment_id`; FK `code_hash` → `mcp_codes(code_hash)` `ON DELETE CASCADE`. |
| `mcp_grant_module_scopes` | `(grant_id, scope)` | `establishment_id`; no FK to `mcp_grants`, cleaned by `AFTER DELETE` and `AFTER UPDATE OF id` triggers. |

Webhook secrets are derived via HMAC-SHA256 from optional `CONNECT_WEBHOOK_MASTER_KEY` (`src/config/connect.rs`), establishment id, endpoint id, and `secret_version` so no plaintext secret is stored. The version starts at the creation time in milliseconds, so an endpoint created again with the id of a deleted one never repeats its secret. Migrations: `migrations/20261225000033_qr_connect_foundation.sql`, `migrations/20261226000039_connect_write_api.sql`, `migrations/20261227000046_analytics_times_goals_and_reports_api.sql` and `migrations/20261227000048_connect_automations_mcp_scopes.sql`. Queries live in `src/infrastructure/database/queries/connect_*.rs`.

## 19. Security requirements

- Credentials: 32-byte CSPRNG secrets with a non-secret prefix for lookup; hash comparison in constant time (`subtle`); never logged; `Authorization` treated as a sensitive header by `tower-http`.
- Credentials hashed at rest and revocable; per-credential rate limits (release gates).
- SSRF defense for webhooks: HTTPS only, resolve DNS and reject loopback, private, link-local, CGNAT and metadata ranges (IPv4 and IPv6), pin the resolved address, no redirects, DNS (3 s), connect (3 s) and total (10 s) timeouts, all inside the 30-second lease, response body discarded beyond 1 KiB, bounded concurrency.
- Request body size limits; strict JSON schemas; unknown fields rejected on writes.
- Dashboard pages: `TenantContext`, `_csrf` on every `POST`, strict CSP.
- Logs record route templates, never query strings, bodies or secrets. A webhook URL may carry a token, so it is stored for delivery, shown whole only to the owner (a manager sees scheme and host) and never written to a log.
- Every denial of a known credential reaches the owner's audit view with the credential and a reason code, including the use of a revoked or expired one, within the row limit of section 9. A token that matches no credential has no owner to show it to and is not logged.

## 20. Privacy requirements

- Webhooks carry only registry payloads, which exclude PII by contract.
- Future API resources that include personal data (customers, addresses) require explicit scopes, LGPD review and minimization; they are not in MVP.
- Request logs store no IP beyond rate-limit memory and no bodies.
- Deleting an establishment deletes credentials, endpoints, deliveries, logs and idempotency records.

## 21. Performance requirements

- Authentication + authorization overhead p95 under 5 ms per call on the reference VPS.
- Catalog read p95 under 50 ms for 1,000 products.
- Webhook worker: bounded concurrency, never blocks request handlers or the SQLite writer; backlog drained in `seq` order per aggregate.
- Request logging batched to avoid one extra write transaction per call.
- No effect on `/c/{slug}` static delivery or on `/mcp` latency.

## 22. Behavior without other modules

Connect works standalone on QR Core: credentials, scopes, revocation, logs, rate limits and OpenAPI work with no other module. Exposed resources cover establishment profile, draft catalog read/write, and external orders/payments through Commerce Core. Webhooks are configurable but receive only events produced by modules the establishment actually uses; with none, the dashboard says so explicitly.

## 23. Behavior integrated with other modules

| Module | Effect |
|---|---|
| QR Menu | `CatalogPublished` webhook; catalog read API; publishing through API still requires `menu.publish`. |
| QR Delivery / QR Tables / QR POS | Order and payment webhooks and read APIs through Commerce Core. |
| QR Fleet | `DeliveryCompleted` webhook. |
| QR Kitchen / QR Loyalty | No consumed events in contract version 1. |
| QR Analytics | Scope `analytics.read` (`connect_credential_analytics_scopes`) and `GET /api/v1/reports/{sales,channels,products,times}` with double authorization (`connect.api.call` + `analytics.report.read`). |

## 24. Behavior after suspension or cancellation

- **Expiry or cancellation of Connect**: credentials stop authenticating and webhooks stop (contracted `after_expiry`). Events that occur while expired are not queued for later delivery; integrators reconcile through the API after renewal. `connect.credential.revoke`, `connect.webhook.disable`, `connect.order.refund` (`allow`) and log viewing remain available, and external orders created while Connect was active can still be finished through `connect.order.progress` (`complete_existing`); `connect.api.call`, `connect.catalog.write`, `connect.order.place`, `connect.credential.issue` and `connect.webhook.configure` are denied.
- **Existing MCP**: connections granted before this module keep their `menu.read` and `menu.write` scopes; MCP is unaffected by Connect state.
- **Payment grace**: `payment_grace_days` is `0`.
- **Administrative or security suspension**: the contract `suspension` rule blocks only `after_expiry: deny` operations (`OperationalStatus::blocks`): `connect.api.call`, `connect.catalog.write`, `connect.order.place`, `connect.credential.issue` and `connect.webhook.configure` are refused; `connect.credential.revoke`, `connect.webhook.disable` and `connect.order.refund` stay available, and open external orders created earlier can still be finished through `connect.order.progress` (`complete_existing`). Webhook deliveries pause while suspended (design choice, not contracted).
- **Module retirement**: announced deprecation period for `/api/v1/*`; credentials stop at `retired`.

## 25. Acceptance criteria

1. The six existing MCP tools and their scopes work identically with and without Connect (release gate "existing MCP grants unaffected").
2. Credentials are hashed at rest and revocable; a revoked credential fails on the next request.
3. Per-credential rate limits return `429` with `Retry-After`.
4. OpenAPI lists exactly the implemented routes; a test diffs it against the router.
5. Replayed writes with the same `Idempotency-Key` return the original response with `Idempotency-Replayed: true` and create nothing.
6. Webhook signatures verify with the documented algorithm; private-network URLs are rejected.
7. No cross-tenant data via API or webhooks.
8. Only the owner can issue credentials, revoke them and configure webhooks; revocation works after expiry and during suspension.
9. i18n parity; `cargo fmt`, `clippy -D warnings`, `cargo test --locked` pass.

## 26. Test scenarios

| ID | Scenario | Expected |
|---|---|---|
| CN-01 | MCP `publish_menu` for an establishment without Connect | Works; gated only by `menu.publish`. |
| CN-02 | Credential of A requests resource of B | `404`. |
| CN-03 | Credential without the needed scope | `403` with scope code. |
| CN-04 | Valid credential, Connect expired | `403` with "not purchased" code. |
| CN-05 | Revoke then call | `401`. |
| CN-06 | Same `Idempotency-Key`, different body | `422 connect.error.idempotency_mismatch`; no side effect. |
| CN-07 | Webhook URL resolving to `127.0.0.1` or `169.254.169.254` | Rejected at save and at send. |
| CN-08 | `OrderCreated` dispatched twice | One delivery per endpoint. |
| CN-09 | Receiver returns `500` repeatedly | Backoff, dead letter after 8 attempts, endpoint disabled and visible. |
| CN-10 | Burst above credential limit | `429`; other credentials unaffected. |
| CN-11 | Module still `planned` | Every `/api/v1/*` call denied by the lifecycle check. |
| CN-12 | `manager` tries `connect.credential.issue` or `connect.webhook.configure` | `403` "not permitted". |
| CN-13 | Suspended establishment | API calls, issue and webhook configuration refused; owner revocation succeeds. |
| CN-14 | Connect expired, owner revokes a credential | Allowed; credential gone. |
| CN-15 | `DeliveryCompleted` with null `order_id` | Webhook delivered with the registry payload unchanged. |
| CN-16 | 30 invalid tokens in a minute from one IP address | `429` with `Retry-After`, without a database lookup; other addresses unaffected. |
| CN-17 | An endpoint answers slowly while another establishment has events | The other establishment is delivered at once. |
| CN-18 | An event of an aggregate waits for a retry | Later events of that aggregate wait; other aggregates are delivered. |
| CN-19 | A receiver is down for a moment while many events are due | Endpoint stays enabled; every event is delivered when it returns. |
| CN-20 | The rotation form is sent twice | One rotation; the same new secret is shown; the previous one stays valid for 24 hours. |
| CN-21 | A client ignores `429`, or keeps using a revoked credential | One log row a minute for that credential. |
| CN-22 | Connect available on a deployment without billing | Events are queued and sent. |

## 27. Commercial launch requirements

1. Contracted release gates: "credentials hashed at rest and revocable", "per-credential rate limits", "OpenAPI published only for implemented endpoints", "existing MCP grants unaffected".
2. Commerce Core dispatcher and `usage_metering` in production.
3. Open decisions closed in the contracts: a contracted scope list; management and resource routes in `connect.json`; read access roles for the credentials page; webhook endpoint removal after expiry.
4. Published API versioning and deprecation policy; developer documentation in `pt-BR`, `en`, `es`.
5. Security review of SSRF defenses and secret derivation; `cargo audit` if any dependency is added.
6. Lifecycle `planned → development → internal_preview → beta → available`; immutable version content from `beta` (ADR-007); landing copy states that the AI connector does not require Connect.
