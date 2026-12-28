# QR Analytics

> **Status: Internal preview — not sellable.** Available behind the `internal_preview` lifecycle gate via explicit operator grants only ([ADR-015](../decisions/ADR-015-analytics-aggregation-and-menu-views.md)).

| Field | Value |
|---|---|
| Module code | `analytics` (commercial name "QR Analytics") |
| Status | Internal preview — not sellable |
| Phase | 9 |
| Lifecycle | `internal_preview` (sale: `never`, grants: explicit grant only, per [module-lifecycle.json](../../contracts/commercial/module-lifecycle.json)) |
| Monthly price | R$ 19,90 (`monthly_price_centavos: 1990`, catalog version 1, effective 2026-11-24) |
| Bundles | `business` (QR Business) and `complete` (QR Complete) |
| Affiliate eligible | Yes |
| Standalone | Yes (`requires_modules: []`) |
| Module contract | [contracts/modules/analytics.json](../../contracts/modules/analytics.json) |
| Architecture decision | [ADR-015](../decisions/ADR-015-analytics-aggregation-and-menu-views.md), [ADR-030](../decisions/ADR-030-analytics-times-goals-and-reports-api.md) |

Source of truth: [modules.json](../../contracts/commercial/modules.json), [capabilities.json](../../contracts/entitlements/capabilities.json), [authorization-rules.json](../../contracts/entitlements/authorization-rules.json), [registry.json](../../contracts/events/registry.json). See also [MODULE_CATALOG.md](../business/MODULE_CATALOG.md) and [EVENT_CONTRACTS.md](../architecture/EVENT_CONTRACTS.md). If this document and a contract disagree, the contract wins and this document must be corrected.

## 1. Commercial objective

Sell **advanced, cross-channel analysis** as an independent add-on module: period comparisons, channel and payment mix, hourly patterns, product mix and a historical baseline imported from CSV. Analytics sells analysis only. It never sells access to information an establishment needs to operate another module; every module keeps its own basic operational reports regardless of Analytics.

## 2. Target audience

| Audience | Need |
|---|---|
| Owners (`owner`) | Decide prices, menu mix, opening hours and staffing from evidence across channels. |
| Managers (`manager`) | Compare shifts, weeks and channels; spot cancellation and refund trends. |
| Establishments migrating from another system | Load historical sales (CSV) so comparisons start on day one. |

Not targeted: consumers, couriers, cashiers, kitchen operators. External integrations receive read-only aggregated reports through QR Connect scope `analytics.read` (no courier, operator, register, cash session or customer data).

## 3. Problems solved

| Problem | How Analytics addresses it |
|---|---|
| Each module only shows its own operational list. | Aggregates delivery, table, counter, manual and external orders in one view. |
| No baseline when starting on QR Cardápio. | `analytics.import` loads historical sales from CSV, kept separate from live data. |
| Owners cannot tell which hours or products drive revenue. | Hourly and product aggregates with period-over-period comparison. |
| Cancellations and refunds are noticed too late. | Cancellation and refund rates per channel and period. |
| Menu reach is unknown without tracking customers. | Approximate in-process public menu view counts without cookies or personal data. |

## 4. MVP scope

1. Idempotent `analytics` outbox consumer (`src/application/analytics/consumer.rs`) processing nine implemented events (section 15) into incremental aggregates: `DailyAggregate`, `HourlyAggregate`, `ProductAggregate`, `ChannelAggregate`, plus `analytics_publications`. `PosSaleRegistered` is not consumed: counter sales count through the order and payment events. Scheduled orders count on the purchase `business_date` (`OrderCreated` day), not the scheduled delivery day.
2. Second idempotent outbox consumer `analytics.operations` (`src/application/analytics/operations.rs`) processing `KitchenTicketReady`, `OrderReady`, `OrderCompleted`, `DeliveryCompleted` and `CashRegisterClosed` into `DurationAggregate` (`ticket_prep`, `order_prep`, `order_delivery`, `courier_trip` with four fixed histogram bands) and `CashSessionAggregate`.
3. Advanced report page `GET /dashboard/analytics` (operation `analytics.report.advanced`): trailing presets (7, 30, 90, 365 days), custom date ranges up to 366 days, equal-length comparison (`previous`, `year`, `none`), explicit source filter (`live`, `import`, `all`), channel mix, payment-method mix, average ticket, weekday-by-hour heatmap, top 20 products ranking, cancellation/rejection/refund rates, loyalty points granted and reversed, latest 20 menu publications, approximate public menu views, monthly goals (`POST /dashboard/analytics/goals`, last 6 months history), and next-7-days weekday-average forecast (live only).
4. Times and closed cash sessions page `GET /dashboard/analytics/operations` (operation `analytics.report.advanced`) with minutes/hours formatting, sample counts ("poucos dados" below 5), histogram bands, weekday-by-hour heatmap, station table, dashboard-only courier table, closed POS cash sessions with difference totals and POS report links, and direct owner-only CSV download `GET /dashboard/analytics/operations.csv` (no stored file).
5. On-read dashboard overview alerts (at most three: weak sales, high rejections, slow kitchen), computed only when `analytics.report` is granted (zero extra queries otherwise).
6. Read-only QR Connect exposure via scope `analytics.read`, operation `analytics.report.read`, and `GET /api/v1/reports/{sales,channels,products,times}` with double authorization (Connect and Analytics) and no courier, operator, register or consumer data.
7. In-process public menu view counting (`MenuViews`) without cookies, IPs, stored user agents or SQLite queries on `/c/{slug}` (section 17, ADR-015).
8. CSV historical sales import (`GET`/`POST /dashboard/analytics/imports`, `GET /dashboard/analytics/imports/{id}`, `POST .../apply`, `POST .../revert`; operation `analytics.import.run`, capability `analytics.import`) with validation, preview, atomic apply and revert.
9. CSV export of advanced report results (`POST /dashboard/analytics/exports`, `GET /dashboard/analytics/exports/{id}`) while `analytics.reports.advanced` is active. Four kinds: `daily`, `hourly`, `channels`, `products`. The free owner-only `data.export` operation belongs to QR Core, not to Analytics.
10. Server-rendered inline SVG column charts and HTML heatmap (`src/rendering/analytics/charts.rs`) with collapsible accessible data tables, strict CSP, external progressive JS (`static/js/analytics.js`) for tooltips and live locale formatting, and full `pt-BR`/`en`/`es` parity.
11. Operator rebuild command `qrcardapio analytics rebuild` (resets both consumers and clears live sales, timing and cash session tables; preserves goals, imports and menu views) and hourly retention/cleanup job (`src/application/analytics/jobs.rs`).

## 5. Future scope

- Scheduled report emails (depends on the planned `notifications` component).
- Stored CSV exports for times and cash sessions (requires a new table/folder outside `analytics_export_jobs`).
- Anonymized cross-establishment benchmarks (requires legal review and explicit opt-in).
- Statistical/ML forecasting, external holiday/weather inputs, and exact percentiles.
- XLSX export (only CSV in MVP to avoid new dependencies).

## 6. Domain entities

| Entity | Purpose | Key fields |
|---|---|---|
| `DailyAggregate` | Per-day totals per establishment and source. | `establishment_id`, `local_date`, `source` (`live`/`import`), order counts, `gross_centavos`, `refunded_centavos`, `points_granted`, `points_reversed` |
| `HourlyAggregate` | Per-hour distribution for heatmaps and exports. | `establishment_id`, `local_date`, `hour` (0–23), `source` (`live`/`import`), `orders_created`, `gross_centavos` |
| `ProductAggregate` | Product mix per day. | `establishment_id`, `local_date`, `product_key`, `source`, `product_label`, `quantity`, `gross_centavos` |
| `ChannelAggregate` | Channel and payment-method mix per day. | `establishment_id`, `local_date`, `channel`, `payment_method`, `source`, order counts, `gross_centavos`, `refunded_centavos` |
| `ImportJob` | One CSV historical import. | `id`, `establishment_id`, `file_sha256`, `kind` (`sales`/`products`), `status` (`staging`/`preview`/`applied`/`reverted`), `row_count`, `quantity`, `gross_centavos`, `first_date`, `last_date`, `created_by`, timestamps |
| `ExportJob` | One generated export file. | `id`, `establishment_id`, `kind` (`daily`/`hourly`/`channels`/`products`), `source` (`live`/`import`/`all`), `period_from`, `period_to`, `row_count`, `created_by`, `created_at`, `expires_at` |
| `DurationAggregate` | Preparation and delivery durations per hour, kind and opaque subject id. | `establishment_id`, `local_date`, `hour`, `kind`, `subject_id`, `samples`, `total_seconds`, `max_seconds`, 4 histogram counters |
| `CashSessionAggregate` | Snapshot of a closed POS cash session (never summed into daily sales). | `establishment_id`, `cash_session_id`, `business_date`, `cash_register_id`, `opened_at`, `closed_at`, expected/counted/difference per tender, sales/gross/discount/refunds |
| `Goal` | Monthly net-sales or order target. | `establishment_id`, `month`, `metric` (`net_sales`/`orders`), `target`, `updated_by`, `updated_at` |

Supporting technical records (not domain entities): `analytics_publications`, `analytics_menu_views`, `analytics_import_rows`, and the shared dispatcher tables `event_consumer_receipts`, `event_consumer_failures` and `event_consumer_checkpoints` (section 18).

## 7. Responsibilities

Analytics **owns**: aggregates, publication timeline rows, menu view counts, import jobs and staged rows, export jobs and files, metric definitions and the advanced report UI.

Analytics **does not own and never writes**: orders, order items, payments, catalog, cash sessions, loyalty ledgers, menu publications, entitlements. It reads other modules only through their events and through two read ports, `application::commerce::order_facts` (sold products, order channel, payment method) and `application::loyalty::ledger_facts` (whether a ledger entry granted points), never through direct SQL on their tables. It reads `commercial_settings.time_zone` and `establishments.slug` via read-only helper queries.

Analytics **never**: emits domain events, creates Orders from imports, produces fiscal figures, decides authorization, or hides a module's basic operational report.

## 8. Invariants

1. Money is `i64` integer centavos (`saturating_add`/`saturating_sub` on `Sales` totals). Ratios (basis points) and averages use `i128` intermediates with round-half-away-from-zero and checked conversion to `i64`; `change_bps` uses `checked_sub`. No floats anywhere in aggregation or rendering.
2. Every aggregate, job and staged-row table carries `establishment_id`; every query filters by it. Product aggregation reads `product_id` from the immutable `order_items` snapshot of the same `establishment_id` and `order_id`.
3. An event is applied at most once per consumer: the dispatcher commits each handler savepoint and the `event_consumer_receipts` row in the same `BEGIN IMMEDIATE` transaction (release gate "incremental aggregation idempotent by event_id").
4. Aggregates are derived data. Live aggregates can be rebuilt from `domain_events` via `qrcardapio analytics rebuild`; imported aggregates are rebuilt from `analytics_import_rows` on apply and revert. Menu views have no event source and stay across rebuilds.
5. Counter sales count once through `OrderCreated` (channel `counter`). A payment split over several methods is booked on each of them, read from `application::pos::tender_facts`; a refund is booked on the method that gave the money back. `PosSaleRegistered` is not consumed, because it would repeat the same money.
6. Imported rows are tagged `source = 'import'`, never mix silently with `live` data (default report filter is `live`), never create Orders and never emit events.
7. No personal data is stored: no names, emails, phones, addresses, IPs, stored user agents, `wallet_id` or customer identifiers.
8. Basic operational reports of other modules never depend on Analytics tables or capabilities.

## 9. Business rules

| Rule | Definition |
|---|---|
| Reporting day | Buckets use `commercial_settings.time_zone` (default `America/Sao_Paulo` when unset). Changing the time zone does not rewrite past rows. A later `qrcardapio analytics rebuild` buckets the whole live history in the current zone. |
| Orders | Counted on `OrderCreated` in the bucket of `occurred_at`, with `payment_method = 'none'`. |
| Completed orders | Counted on `OrderCompleted` using the channel of the order. |
| Cancelled orders | Counted on `OrderCancelled` using the channel of the order; excluded from completed counts. |
| Rejected orders | Counted on `OrderRejected` using the channel of the order; excluded from completed counts; feed the rejection rate per channel. |
| Product revenue | On `OrderCompleted`, sums `order_items.line_total_centavos` grouped by `product_id` from the immutable order snapshot (includes variations and add-ons, before order-level discounts and fees). Half-and-half items count, in units and revenue, for the first half and use its single-product name from `order_item_halves` (position 1). Newest label wins on conflict. |
| Gross sales | Sum of `PaymentConfirmed.amount_centavos`, attributed to the order's channel and collected payment method. |
| Refunds | Sum of `PaymentRefunded.amount_centavos`, booked on the refund's own local date with the original payment's channel and method, whatever its age. History of the sale day never changes. |
| Net sales | Gross sales minus refunds for the same period (can be negative when refunds exceed payments in the period). |
| Average ticket | Net sales divided by completed orders, integer division rounded half away from zero, shown as centavos. Missing (`—`) when completed orders are zero. |
| Loyalty | Sum of `LoyaltyPointsGranted.points` and of `LoyaltyPointsReversed.points` when the reversed entry granted points (positive magnitudes); net points = granted minus reversed. Undoing a debit or voiding a redemption gives points back to the customer and is not counted. Redemptions, debits and expirations are not consumed, so the report never shows balances or liability. No wallet identifiers kept. |
| Menu reach | Hourly count of eligible `GET /c/{slug}` (and `GET /c/{slug}/index.html`) responses, on the platform and on a verified custom domain (section 17). Labelled approximate because browser and proxy caches (`max-age=60, stale-while-revalidate=300`) serve repeat views and up to 60 s of in-memory counts can be lost on an ungraceful kill. |
| Comparisons | Equal-length ranges only, up to 366 days. Default period is 30 trailing days; presets are 7, 30, 90 and 365 days. `year` shifts by `max(364, period.days())` days so weekdays align and ranges never overlap. Periods over 62 days render weekly chart columns (up to 53). |
| Imports | UTF-8 CSV (optional BOM), comma or semicolon delimiter auto-detected, max 5 MiB (6 MiB multipart body), max 50,000 rows. Whitelisted columns only (case-insensitive): required `date`/`data`/`fecha`, `quantity`/`quantidade`/`cantidad`, `total`; optional `hour`/`hora`, `channel`/`canal`, `product`/`produto`/`producto`. Duplicate and unknown columns rejected. Dates in `YYYY-MM-DD` or `DD/MM/YYYY`, within the last 3,660 days and not in the future. Quantity `1..=1_000_000`; `total` parsed by `parse_price_centavos`; product label max 120 chars without control chars; hour `HH`, `HH:MM` or `HH:MM:SS` (`0..=23`); channel aliases mapped to `delivery`, `pickup`, `table`, `counter`, `manual` or `external` (blank stored as `unknown` in channel aggregates). Files cannot mix `sales` (no product) and `products` (all rows have product) rows, and applied imports of opposite kinds cannot overlap in date. One pending preview per establishment (a new upload replaces it; uploading the same pending file reuses its preview). Same SHA-256 as an applied import is refused; reverted files may be uploaded again. Max 500,000 applied rows per establishment. Preview and apply/revert are transactional; reverted applied imports drop their rows and rebuild the affected date range. |
| Exports | Four kinds (`daily`, `hourly`, `channels`, `products`; `products` capped at 50,000 rows). UTF-8 with BOM; `;` and decimal comma for `pt-BR`/`es`, `,` and decimal dot for `en`. Formula injection escaped via `domain::csv::text_cell`. Files kept 7 days in `DATA_DIR/analytics-exports`; max 20 active unexpired exports per establishment. |
| Upsell | The dashboard overview shows Analytics links only when the member has access. Module pages never replace operational data with a paywall. |

## 10. State machines

`state_machines` is empty in the module contract. Analytics owns no machine in [state-machines.json](../../contracts/commerce/state-machines.json) and drives no transition of `order` or `order_payment`; it only observes their events. `ImportJob` uses an internal `status` (`staging`, `preview`, `applied`, `reverted`) guarded by compare-and-set updates; `ExportJob` has no status column (presence and `expires_at` determine availability). Neither emits events.

## 11. Permissions

| Operation | Roles | Capability | After expiry | Status | Source |
|---|---|---|---|---|---|
| `analytics.report.advanced` | `owner`, `manager` | `analytics.reports.advanced` | `deny` | `implemented` (`lifecycle: internal_preview`) | authorization-rules.json |
| `analytics.report.read` | `integration_credential` | `analytics.reports.advanced` | `deny` | `implemented` (`lifecycle: internal_preview`) | authorization-rules.json |
| `analytics.import.run` | `owner`, `manager` | `analytics.import` | `deny` | `implemented` (`lifecycle: internal_preview`) | authorization-rules.json |

`data.export` (`owner`, no capability, `allow`) is a QR Core operation for LGPD portability, never tied to a module lifecycle; it is not an Analytics operation and works whether or not Analytics is purchased.

All HTTP checks run through `application::entitlements::authorize_with_catalog(...)` in the contracted order: module lifecycle, establishment operational state, member permission, deployment enforcement, commercial entitlement. In `internal_preview`, only establishments with an explicit operator grant pass the last check.

Exception for ingestion (ADR-015, ADR-030): the `analytics` and `analytics.operations` outbox consumers run under the platform `system` role without checking the Analytics capability, because they write only derived, non-personal counters (`analytics.operations` also stores closed cash session snapshots with opaque ids). Access to reports, exports and imports is always gated by `authorize_with_catalog(...)`.

## 12. Commercial capabilities

| Capability | Status | Summary (capabilities.json) |
|---|---|---|
| `analytics.reports.advanced` | `internal_preview` | Advanced cross-channel reports and period comparisons. |
| `analytics.import` | `internal_preview` | Import historical sales from CSV. |

Both are granted by `analytics` version 1 (R$ 19,90, `1990` centavos) and by the `business` and `complete` bundles. Billing cycles and their discounts come only from [billing-cycles.json](../../contracts/commercial/billing-cycles.json); the Commercial Engine (`src/domain/commercial/`, `src/application/commercial.rs`) computes totals, never this module. Contracts snapshot the price and capabilities at signature (ADR-007). Explicit `entitlement_grants` (`trial`, `beta`, `internal_preview`, `courtesy`) can grant them only once the lifecycle allows grants (`internal_preview` or later).

Contracted after-expiry behavior: "Advanced reports and imports stop. Basic operational reports inside each module and the QR Core data.export operation remain."

## 13. Technical dependencies

| Dependency | Kind | Status today | Why |
|---|---|---|---|
| `identity`, `establishments`, `members`, `tenancy`, `i18n` | QR Core | Implemented | Sessions, `TenantContext`, roles, translations. |
| `commercial`, `entitlements` | QR Core | Implemented | Catalog, contracts, `authorize_with_catalog(...)`. |
| `events` | QR Core | Implemented | Outbox append, dispatcher, receipts, retries and dead letters. |
| `menu`, `delivery`, `tables`, `kitchen`, `fleet`, `loyalty`, `pos`, `connect` | Optional modules | `menu` available; the others in `internal_preview` | Event sources and future API exposure. |
| Commerce Core `orders`, `order_items`, `order_payments` | QR Core | Implemented | Producer of order/payment events and `order_facts` read port. |
| Reverse proxy forwarding `/c/{slug}` HTML to the app | Infrastructure | Configured (VPS proxies `/c/*`; Compose `Caddyfile` proxies `/c/*` HTML with disk fallback on `5xx`) | Allows `MenuViews` to observe public menu HTML reads without SQLite queries. |

No new runtime services: no Redis, no Kafka, no Node, no separate analytics database. Aggregates live in the same SQLite file, and export CSV files live under `DATA_DIR/analytics-exports`.

## 14. Published events

None. `events.publishes` is empty in [analytics.json](../../contracts/modules/analytics.json). Analytics is a pure consumer and must not append to `domain_events`.

## 15. Consumed events

| Event | Status | Producer | Used for |
|---|---|---|---|
| `CatalogPublished` | Consumed | `core.publishing` (`menu`, `storefront`) | Publication timeline (`channel`, `publication_version`, `local_date`, `published_at`). |
| `OrderCreated` | Consumed | `commerce` | Order counts and hourly order count. |
| `OrderRejected` | Consumed | `commerce` | Rejection counts and rates (channel from `order_facts::channel_in`). |
| `OrderCompleted` | Consumed (`analytics`, `analytics.operations`) | `commerce` | Completed counts; `order_facts::sold_products_in` for `analytics_product_aggregates`; `order_delivery` duration for delivery orders. |
| `OrderCancelled` | Consumed | `commerce` | Cancellation counts and rates (channel from `order_facts::channel_in`). |
| `PaymentConfirmed` | Consumed | `commerce.payments` | Gross sales (daily, hourly, channel/method). |
| `PaymentRefunded` | Consumed | `commerce.payments` | Refund totals and rates on the refund date using channel and method from `order_facts::payment_origin_in`. |
| `LoyaltyPointsGranted` | Consumed | `loyalty` | Daily `points_granted` sum (no `wallet_id`). |
| `LoyaltyPointsReversed` | Consumed | `loyalty` | Daily `points_reversed` sum for reversed credits only (`ledger_facts::is_credit_in`, no `wallet_id`). |
| `KitchenTicketReady` | Consumed (`analytics.operations`) | `kitchen` | `ticket_prep` duration per station via `kitchen::ticket_facts::timing_in`. |
| `OrderReady` | Consumed (`analytics.operations`) | `commerce` | `order_prep` duration via `commerce::order_facts::timing_in` (counter orders count only when moved to `preparing` by the kitchen; counter sales advanced by hand and scheduled orders without `preparing_at` stay out). |
| `DeliveryCompleted` | Consumed (`analytics.operations`) | `fleet` | `courier_trip` duration per courier via `fleet::delivery_facts::timing_in` (last attempt). |
| `CashRegisterClosed` | Consumed (`analytics.operations`) | `pos` | Closed cash session reconciliation snapshot via `pos::session_facts::closed_session_in`. |
| `PosSaleRegistered` | Implemented by QR POS, not consumed | `pos` | Counter sales count through `OrderCreated` and `PaymentConfirmed`; consuming it would count them twice. |

Consumer rules: registered as consumer `analytics` in `src/application/commerce/worker.rs`; runs under the platform `system` role for every establishment without checking the Analytics entitlement (ADR-015); idempotent via `event_consumer_receipts`; no global ordering assumed. An event that refers to an order, payment or ledger entry its establishment does not have returns a retryable error instead of guessing a channel. Unsupported `event_version` values fail and retry until dead-lettered, never partially applied.

## 16. HTTP contracts

All routes below are implemented behind the `internal_preview` lifecycle gate (`src/http/handlers/analytics/` and `src/http/handlers/connect/api_reports.rs`) and listed in [contracts/modules/analytics.json](../../contracts/modules/analytics.json). All responses carry `Cache-Control: no-store`.

| Method | Path | Audience | Status | Behavior |
|---|---|---|---|---|
| `GET` | `/dashboard/analytics` | `member` | `internal_preview` | Askama SSR report; `TenantContext`; `authorize(analytics.report.advanced)`; query `days`, `from`, `to`, `compare`, `source`. Includes monthly goals and 7-day forecast. |
| `GET` | `/dashboard/analytics/operations` | `member` | `internal_preview` | Preparation/delivery durations, histogram bands, heatmap, station and courier tables, and closed cash sessions; `authorize(analytics.report.advanced)`. |
| `GET` | `/dashboard/analytics/operations.csv` | `member` | `internal_preview` | Direct in-memory CSV download of the times tables (no stored file); `authorize(data.export)` + `authorize(analytics.report.advanced)`. |
| `POST` | `/dashboard/analytics/goals` | `member` | `internal_preview` | `_csrf` verified; `authorize(analytics.report.advanced)`; saves or clears (blank) monthly `net_sales` and `orders` targets. |
| `GET` | `/api/v1/reports/{sales,channels,products,times}` | `integration_credential` | `internal_preview` | QR Connect API with scope `analytics.read` and double authorization (`connect.api.call` + `analytics.report.read`). Integer centavos and seconds; no courier, operator, register or customer data. |
| `GET` | `/dashboard/analytics/imports` | `member` | `internal_preview` | Upload form, CSV format guide, downloadable sample CSVs (`static/samples/analytics-{sales,products}.csv`) and latest 50 imports; `authorize(analytics.import.run)`. |
| `POST` | `/dashboard/analytics/imports` | `member` | `internal_preview` | Multipart CSV upload (6 MiB body limit); `_csrf` verified; `authorize(analytics.import.run)`; `analytics_account` rate limit (10/min); redirects to the preview page on success or returns `422` with error key and line number. |
| `GET` | `/dashboard/analytics/imports/{id}` | `member` | `internal_preview` | Import summary, first 20 staged rows (when still present) and apply/discard/revert actions; `authorize(analytics.import.run)`. |
| `POST` | `/dashboard/analytics/imports/{id}/apply` | `member` | `internal_preview` | `_csrf` verified; `authorize(analytics.import.run)`; atomically marks `applied`, checks overlap and 500,000-row cap, and rebuilds `source = 'import'` aggregates for the job's date range. |
| `POST` | `/dashboard/analytics/imports/{id}/revert` | `member` | `internal_preview` | `_csrf` verified; `authorize(analytics.import.run)`; deletes a `preview` job or marks an `applied` job `reverted`, rebuilds its date range and deletes its staged rows. |
| `POST` | `/dashboard/analytics/exports` | `member` | `internal_preview` | `_csrf` verified; `authorize(analytics.report.advanced)`; `analytics_account` rate limit (10/min); writes a private CSV (`daily`, `hourly`, `channels` or `products`) to `DATA_DIR/analytics-exports/{establishment_id}/{id}.csv` (max 20 active). |
| `GET` | `/dashboard/analytics/exports/{id}` | `member` | `internal_preview` | `authorize(analytics.report.advanced)`; streams the unexpired tenant-owned CSV as an attachment. |

Denials map to distinct i18n error keys (`error.module_unavailable`, `error.establishment_suspended`, `error.permission_denied`, `error.subscription_required`). Apply, revert and export endpoints are now closed in `contracts/modules/analytics.json`.

## 17. Integration contracts

- **Event consumer.** Registered in `src/application/commerce/worker.rs` as consumer `analytics` with its own checkpoint in `event_consumer_checkpoints`; processing follows section 15.
- **Commerce Core read port.** `application::commerce::order_facts` gives the products of a completed order, the channel of an order and the channel and method of a payment. Every query is scoped by `establishment_id` and exposes no customer data. `application::loyalty::ledger_facts` tells whether a ledger entry granted points.
- **In-process menu views (ADR-015).** `GET /c/{slug}` and `GET /c/{slug}/index.html` increment `MenuViews` in memory per UTC hour and published slug when the request is `GET` and `is_reader` accepts the headers (non-empty `User-Agent`, not matching automated/preview substrings, not `prefetch`). No cookie, IP or user agent is stored, and zero SQLite queries execute on the public path. The background job (`src/application/analytics/jobs.rs`) flushes totals to `analytics_menu_views` every 60 seconds in batches of 500 (restoring unwritten entries on failure) and again on graceful shutdown. At most 60 seconds of counts are lost on an ungraceful kill. The VPS Caddy config already proxies `/c/*` to the app; the Docker Compose `Caddyfile` proxies `/c/*` HTML to `app:8080`, serves `media/*` and `theme-*.css` directly from disk, and falls back to `/srv/published` with `200` on `5xx` errors.
- **QR Connect.** Read scope `analytics.read` (table `connect_credential_analytics_scopes`, unchecked by default) exposes `GET /api/v1/reports/{sales,channels,products,times}` over aggregates only, with double authorization (`connect.api.call` + `analytics.report.read`) and no courier, operator, register, cash session or consumer data ([ADR-030](../decisions/ADR-030-analytics-times-goals-and-reports-api.md)).
- **Other modules.** Analytics never calls them synchronously and never blocks their writes.

## 18. Conceptual persistence model

Migration: `migrations/20261225000031_qr_analytics_foundation.sql` (expand-only, ADR-010). All tables except `analytics_import_jobs` and `analytics_export_jobs` are `STRICT, WITHOUT ROWID`.

| Table | Primary key | Notes |
|---|---|---|
| `analytics_daily_aggregates` | `(establishment_id, local_date, source)` | Order counts, `gross_centavos`, `refunded_centavos`, `points_granted`, `points_reversed`. |
| `analytics_hourly_aggregates` | `(establishment_id, local_date, hour, source)` | `hour` 0–23; holds `live` and imported rows that include an hour. |
| `analytics_channel_aggregates` | `(establishment_id, local_date, channel, payment_method, source)` | Order counters use `payment_method = 'none'`; payments and refunds use the collected method; imports without channel use `channel = 'unknown'`. |
| `analytics_product_aggregates` | `(establishment_id, local_date, product_key, source)` | `product_key` is `product_id` (`live`) or normalized lowercase label (`import`). |
| `analytics_publications` | `(establishment_id, channel, publication_version)` | `local_date`, `published_at` (indexed on `(establishment_id, local_date)`). |
| `analytics_menu_views` | `(establishment_id, local_date, hour)` | Written only by the `MenuViews` flush job, never by a public request. |
| `analytics_import_jobs` | `id` | `file_sha256`, `kind`, `status`, totals and date range. Partial unique index `uq_analytics_import_live_file` prevents duplicate `(establishment_id, file_sha256)` while `preview` or `applied`. |
| `analytics_import_rows` | `(import_id, row_no)` | Includes `establishment_id`; kept while `preview`/`applied` to allow exact revert, deleted on revert. |
| `analytics_export_jobs` | `id` | `kind`, `source`, `period_from`, `period_to`, `row_count`, `created_by`, `created_at`, `expires_at`. CSV files live in `DATA_DIR/analytics-exports/{establishment_id}/{id}.csv` via `resolve_safe_subpath`. |
| `analytics_duration_aggregates` | `(establishment_id, local_date, hour, kind, subject_id)` | Migration `20261227000046`; `samples`, `total_seconds`, `max_seconds`, 4 histogram counters (`b_le_15m`, `b_15_30m`, `b_30_45m`, `b_gt_45m`). |
| `analytics_cash_sessions` | `(establishment_id, cash_session_id)` | Migration `20261227000046`; closing reconciliation snapshot (expected/counted/diff per tender, sales/gross/discount/refunds). `business_date` is the establishment's local opening day. Indexed on `(establishment_id, business_date DESC, closed_at DESC)`. |
| `analytics_goals` | `(establishment_id, month, metric)` | Migration `20261227000046`; monthly `net_sales` (centavos) or `orders` targets (`CHECK > 0`). Preserved on rebuild. |

Applied events are tracked by the shared dispatcher table `event_consumer_receipts` (`(consumer, event_id)`), not a separate Analytics table. Queries live in `src/infrastructure/database/queries/analytics_{aggregates,exports,goals,import_aggregates,imports,menu_views,operations,reports}.rs`.

## 19. Security requirements

- `TenantContext` on every route; `establishment_id` never taken from the browser.
- `authorize_with_catalog(...)` before every report, import and export action; denial keys distinguish lifecycle, suspension, permission and missing capability.
- `_csrf` verified on every `POST`; per-account `analytics_account` rate limit (10/min) on import uploads and export creation.
- CSV upload: 6 MiB multipart body limit, 5 MiB CSV byte cap, UTF-8 and NUL-byte check, 50,000-row cap, header whitelist, no formula evaluation, parsing on `spawn_blocking` serialized by `Semaphore(1)`.
- CSV export: `domain::csv::text_cell` quotes free text and prefixes `'` when starting with `\t`, `\r`, `\n` or (after leading spaces) `=`, `+`, `-`, `@`.
- Export files live outside `static/` and `published/` in `DATA_DIR/analytics-exports`, resolved via `resolve_safe_subpath`, served only to authorized tenant members, and swept hourly after 7 days (orphan files deleted after a 1-hour grace).
- JSON parser error messages in `consumer.rs` report only the event type so payload values are not leaked. Logs never include file contents, customer data or session tokens.

## 20. Privacy requirements

- Aggregates contain no personal data (LGPD data minimization); event payloads already exclude PII (ADR-009).
- `LoyaltyPointsGranted.wallet_id` and `LoyaltyPointsReversed.wallet_id` are never deserialized or persisted by Analytics.
- Menu view counting uses no cookies, no fingerprinting, and no IP or user-agent storage; `User-Agent` is checked in memory and discarded.
- Import columns outside the whitelist (for example customer names or CPF) are rejected, not stored.
- Deleting an establishment cascades its aggregates, publications, menu views, import jobs/rows and export job rows (`ON DELETE CASCADE`). Export files without a job row are deleted by the hourly orphan sweep after 1 hour.
- The QR Core `data.export` operation exports the establishment's own data for portability and does not depend on Analytics being purchased.

## 21. Performance requirements

Target budgets (not yet measured on the 1 vCPU / 1 GB reference VPS; see [PERFORMANCE.md](../performance/PERFORMANCE.md)):

- Report page reads only pre-aggregated rows in a single read transaction; target p95 under 150 ms for 366 days on the reference VPS.
- Event application is O(1) per event: at most one primary-key read of the order, payment or ledger entry plus bounded upserts inside the dispatcher's `BEGIN IMMEDIATE` transaction (plus one `order_items` read on `OrderCompleted`).
- Upload parsing holds at most one file in memory (`Semaphore(1)`, 5 MiB / 50,000 rows as `Vec<ImportRow>`) and stages rows in 5,000-row transactions so orders and payments interleave cleanly.
- Zero SQLite queries on `/c/{slug}`; menu view flush runs every 60 s in batches of 500.
- Primary keys start with `establishment_id`; target storage under 2 KiB per establishment per day.

## 22. Behavior without other modules

Analytics works standalone. With no other commercial module, the establishment can import historical sales and use every advanced report on the imported baseline. Data sources that are not active (no orders, no menu publications, no loyalty events) show explicit empty states naming the source, not errors. When live data is absent and applied imports exist, the report surfaces a hint linking to `source=import`.

## 23. Behavior integrated with other modules

| Module | Effect |
|---|---|
| QR Menu | Publication timeline (`CatalogPublished`) and approximate menu view counts (`MenuViews`). |
| QR Delivery | Delivery and pickup orders, payments, refunds, rejections, cancellations. |
| QR Tables | Table orders and their payments through Commerce Core events. |
| QR Kitchen / QR Fleet | `analytics.operations` consumes `KitchenTicketReady` and `DeliveryCompleted`, reading timestamps and labels via `ticket_facts` and `delivery_facts` (no personal names stored; courier breakdown stays on dashboard only). |
| QR Loyalty | Points granted and reversed per period. |
| QR POS | Counter sales count through order/payment events (`tender_facts` split by method). `analytics.operations` also consumes `CashRegisterClosed` via `session_facts`. |
| QR Connect | Read-only exposure via `analytics.read` and `GET /api/v1/reports/{sales,channels,products,times}` with double authorization (`connect.api.call` + `analytics.report.read`). |

## 24. Behavior after suspension or cancellation

- **Expiry or cancellation of Analytics**: advanced reports, exports and imports stop; basic operational reports inside each module and the QR Core `data.export` operation remain (contracted `after_expiry`).
- **Aggregation continues without a contract (ADR-015, ADR-030)**: the `analytics` and `analytics.operations` consumers keep updating derived non-personal counters (and closed cash session snapshots with opaque ids) for every establishment regardless of contract status, expiry or suspension, so history is complete on activation or renewal. This exception is recorded in `contracts/entitlements/authorization-rules.json` under the `system` role.
- **Payment grace**: `payment_grace_days` is `0`; access ends on the first uncovered day.
- **Administrative or security suspension**: the contract `suspension` rule blocks only `after_expiry: deny` operations (`OperationalStatus::blocks`), so `analytics.report.advanced` and `analytics.import.run` are refused while `data.export` (`allow`) stays available.
- **Module retirement**: `retired` grants nothing; exports of aggregates must be offered before retirement.

## 25. Acceptance criteria

1. Every consumed event in section 15 is applied at most once even when redelivered; `qrcardapio analytics rebuild` replays the outbox to identical live aggregates (while the time zone is unchanged) and preserves imports and menu views.
2. A counter sale is counted once in order totals via `OrderCreated`.
3. Gross, refunds and net reconcile to the centavo against Commerce Core payments for the same period.
4. `/c/{slug}` keeps zero SQLite queries with `MenuViews` enabled.
5. Users without `analytics.reports.advanced` keep every module's basic operational report.
6. Imports never create Orders or events, and revert removes their contribution exactly.
7. All UI strings exist in `pt-BR`, `en` and `es`; no inline executable scripts or `style="..."` attributes in templates.
8. `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings` and `cargo test --locked` pass.

## 26. Test scenarios

| ID | Scenario | Expected |
|---|---|---|
| AN-01 | Same `PaymentConfirmed` delivered twice | One increment. |
| AN-02 | `PaymentConfirmed` before its `OrderCreated` | Counted at once in the channel of the order. |
| AN-03 | Establishment A requests report while event belongs to B | No cross-tenant rows read or written. |
| AN-04 | `manager` opens `/dashboard/analytics` without capability | Denied with the "not purchased" key; module reports unaffected. |
| AN-05 | `cashier` opens `/dashboard/analytics` | Denied with the "not permitted" key. |
| AN-06 | Module in `development` (or `planned`) with a grant | Denied by the lifecycle check. |
| AN-07 | CSV with `=cmd` cell and CPF column | CPF column rejected; exported cell escaped. |
| AN-08 | Import applied then reverted | Aggregates return to pre-import values. |
| AN-09 | Counter sale paid with cash, Pix and card, then partly refunded in cash | Sale counted once, with each amount on its own method (`tests/pos/analytics.rs`). |
| AN-10 | Refund on a later day | Booked on refund date; earlier day unchanged. |
| AN-11 | Load 10,000 public menu hits | No SQLite queries on the request path; hourly counts flushed by job. |
| AN-12 | Suspended establishment with an active Analytics contract | Report and import denied with the "suspended" key; owner `data.export` allowed. |
| AN-13 | `OrderRejected` for a delivery order | Counted in rejections; absent from completed counts. |
| AN-14 | `LoyaltyPointsGranted` 100 then `LoyaltyPointsReversed` 40 | Granted 100, reversed 40, net 60. |
| AN-15 | `manager` runs a CSV import without `analytics.import` | Denied with the "not purchased" key. |

## 27. Commercial launch requirements

1. Contracted release gates pass: "incremental aggregation idempotent by event_id" and "public menu access counting without cookies or PII".
2. Counter sales of QR POS count once, split by method (AN-09).
3. Lifecycle follows `development → internal_preview → beta → available`; from `beta` onward the version content hash is immutable (ADR-007) and the first live Stripe purchase plus Stripe sandbox evidence for the offer are required ([ADR-014](../decisions/ADR-014-stripe-replaces-asaas-gate.md)).
4. Integration tests covering AN-01 through AN-15, i18n parity, `docs/agents/PROJECT_STATE.md`, HTTP, database, security and runbook docs verified.
5. Benchmark on the reference VPS meets section 21 (including 366-day report latency, 50,000-row import duration, rebuild replay throughput and storage per establishment per day).
