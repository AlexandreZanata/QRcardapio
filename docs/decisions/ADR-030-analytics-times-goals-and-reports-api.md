# ADR-030 — Analytics times, cash sessions, goals, alerts, forecast and reports API

- **Status** Accepted
- **Date** 2026-12-27
- **Related** [ADR-008](ADR-008-entitlement-engine.md), [ADR-009](ADR-009-sqlite-transactional-outbox.md), [ADR-010](ADR-010-expand-contract-migrations.md), [ADR-015](ADR-015-analytics-aggregation-and-menu-views.md), [ADR-023](ADR-023-connect-write-api.md), [QR Analytics](../modules/ANALYTICS.md), [QR Connect](../modules/CONNECT.md)

## Context

QR Analytics Stage 4 adds five operational capabilities on top of the Phase 9 foundation without changing any commercial capability, price, offer version or existing event schema:

1. Preparation and delivery duration reports (`ticket_prep`, `order_prep`, `order_delivery`, `courier_trip`) with histogram bands, weekday-by-hour heatmaps, station breakdown and dashboard-only courier breakdown.
2. Closed POS cash session listings and difference totals inside Analytics, linking to the POS closing report.
3. Monthly net-sales and order goals with progress, remaining amount, needed average per remaining day and 6-month history.
4. On-read dashboard overview alerts and a 7-day weekday-average forecast.
5. Read-only Connect API exposure (`analytics.read` and `GET /api/v1/reports/{sales,channels,products,times}`).

## Decision

1. **Second outbox consumer (`analytics.operations`).** Adding event types to the existing `analytics` consumer would skip historical events before its checkpoint and risk losing data after a rollback. A separate consumer `analytics.operations` (`src/application/analytics/operations.rs`) subscribes to `KitchenTicketReady`, `OrderReady`, `OrderCompleted`, `DeliveryCompleted` and `CashRegisterClosed`. Without a checkpoint it backfills from sequence `0`, and `qrcardapio analytics rebuild` clears `analytics_duration_aggregates`, `analytics_cash_sessions` and both consumers' checkpoints/receipts/failures while preserving `analytics_goals`, imports and menu views.

2. **Read ports instead of extra event payload fields or cross-module SQL.** Existing event schemas stay unchanged. The consumer reads timing and session data through `application::commerce::order_facts::timing_in`, `application::kitchen::ticket_facts::timing_in`, `application::fleet::delivery_facts::timing_in` and `application::pos::session_facts::closed_session_in`. Missing referenced rows return a retryable error rather than guessing. Names of stations, couriers and registers are never stored in aggregates; they are looked up on render (including inactive rows) through the read ports.

3. **Time definitions, bucketing and integer math.**
   - `ticket_prep`: `kitchen_tickets.started_at` to `ready_at` (per station).
   - `order_prep`: `orders.preparing_at` (else `accepted_at`) to `ready_at`; counter orders count only when the kitchen moved them to `preparing` (same-instant counter sales and those advanced by hand without `preparing_at` stay out), and scheduled orders without `preparing_at` are skipped.
   - `order_delivery`: `orders.ready_at` to `completed_at` for `fulfillment = 'delivery'` (works with or without Fleet).
   - `courier_trip`: last `fleet_deliveries.picked_up_at` to `delivered_at` (per courier).
   - Bucketed by the END instant in `commercial_settings.time_zone`. Negative durations and durations above 12 hours (`43_200 s`) are discarded. Four mutually exclusive histogram bands (`<= 15 min`, `15–30 min`, `30–45 min`, `> 45 min`) avoid storing raw samples. Averages use `div_round_half_up(SUM(total_seconds), SUM(samples))`. Samples below `5` are flagged as low data.

4. **Cash sessions stay separate from daily sales.** `analytics_cash_sessions` stores the closing snapshot (`expected`, `counted`, `difference` per tender, plus `sales_count`, `gross_sales_centavos`, `discount_total_centavos`, `refunds_total_centavos`) and is never summed into daily sales. Because `pos_tenders::session_totals` checks current order state in `cancelled_here`, gross and refund counts after a rebuild can differ from the original close while stored `expected`/`counted`/`difference` values stay immutable.

5. **Goals, alerts and forecast.**
   - Goals live in `analytics_goals` (`(establishment_id, month, metric)`), managed by `owner`/`manager` under `analytics.report.advanced`; blank removes a goal. Progress tracks live actuals only, clamps `<progress>` to `0..=target`, shows the unclamped percentage in text, and uses integer ceiling for needed average per remaining day so remaining `> 0` never displays `0`.
   - Alerts are computed on read only when `analytics.report` is granted (zero extra queries otherwise), capped at 3: weak sales (yesterday `< 50%` of the average of the previous 8 same weekdays with at least 4 weeks of sales), high rejections (yesterday `>= 10` orders, `>= 3` rejected and `>= 15%`), and slow kitchen (yesterday station average, rounded to whole minutes, above `delay_warn_minutes` with at least 5 samples).
   - Forecast covers the next 7 local days using the integer average of the previous 8 same weekdays strictly from `source = 'live'`, excluding today and days before the first live activity, showing low data below 3 samples.

6. **Third scope table and double authorization for `/api/v1/reports/*`.** SQLite cannot alter the `CHECK` constraint on `connect_credential_scopes`, so migration `20261227000046_analytics_operations_goals.sql` adds `connect_credential_analytics_scopes` holding `analytics.read` (previous binaries ignore it and fail closed). New operation `analytics.report.read` (`integration_credential`, capability `analytics.reports.advanced`, `after_expiry: deny`) runs inside each report handler before query parsing, complementing `ApiGuard`'s `connect.api.call` and `analytics.read` checks. Responses expose integer centavos and seconds, optional station breakdown, and no courier, operator, register, cash session or consumer data.

7. **Direct owner-only CSV download.** Because `analytics_export_jobs.kind` has a fixed `CHECK` constraint and the orphan sweep deletes unknown files, new reports are not written to `DATA_DIR/analytics-exports`. Instead, `GET /dashboard/analytics/operations.csv` streams the times table directly in memory with `data.export` (`owner` only) plus `analytics.report.advanced` checks, `Cache-Control: no-store`, and formula neutralization via `domain::csv::text_cell`.

## Consequences

- Historical kitchen, order, delivery and cash-session events backfill automatically when the server starts after migration.
- Adding a consumer avoids moving the existing `analytics` checkpoint across new event types and preserves rollback safety.
- Courier breakdowns remain restricted to owner/manager dashboard views and owner-only direct exports; Connect API integrations never see personal staff performance data.
- Rebuilding Analytics resets sales, timing and cash session tables together while leaving goals, CSV imports and menu views intact.
