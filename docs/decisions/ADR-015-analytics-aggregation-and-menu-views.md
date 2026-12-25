# ADR-015 — Analytics aggregation and in-process menu view counting

- **Status** Accepted
- **Date** 2026-12-25
- **Related** [ADR-003](ADR-003-static-atomic-menu-publishing.md), [ADR-008](ADR-008-entitlement-engine.md), [ADR-009](ADR-009-sqlite-transactional-outbox.md), [ADR-010](ADR-010-expand-contract-migrations.md), [QR Analytics](../modules/ANALYTICS.md)

## Context

QR Analytics (Phase 9) needs cross-channel sales, payment, loyalty and publication totals without scanning operational tables at report time, and approximate public menu reach without cookies, personal data or SQLite queries on `/c/{slug}`. It also defines historical CSV imports alongside live event data and must answer whether aggregation runs for establishments that have not contracted the module.

Two design choices needed explicit decisions:

1. How to count public menu views: parse Caddy access logs or count requests inside the Axum process.
2. Whether the `analytics` outbox consumer re-checks commercial entitlements like operational module consumers do.

## Decision

1. **Outbox-fed incremental aggregates.** The in-process `analytics` consumer (`src/application/analytics/consumer.rs`) subscribes to nine implemented events in `domain_events`: `CatalogPublished`, `OrderCreated`, `OrderRejected`, `OrderCompleted`, `OrderCancelled`, `PaymentConfirmed`, `PaymentRefunded`, `LoyaltyPointsGranted` and `LoyaltyPointsReversed`. `PosSaleRegistered` is not consumed: counter sales already count through `OrderCreated` and `PaymentConfirmed`, and `application::pos::tender_facts` gives the split of a payment by method. Aggregate increments and the dispatcher receipt in `event_consumer_receipts` commit in the same `BEGIN IMMEDIATE` transaction, so each event counts once. On `OrderCompleted`, product revenue comes from the order snapshot via `application::commerce::order_facts::sold_products_in` (variations and add-ons included, before order-level discounts and fees). Refunds are booked on the refund date using the original payment's channel and method. Channels and methods are read from Commerce Core through the same read port, because they never change and orders are never deleted. The order of delivery between `OrderCreated` and `PaymentConfirmed` therefore does not matter, and a refund of any age finds its payment. A missing order or payment returns a retryable error instead of guessing a channel. `LoyaltyPointsReversed` counts only when the reversed entry granted points (`application::loyalty::ledger_facts::is_credit_in`); undoing a debit or a redemption gives points back and is not a reversal of granted points. Reporting days use `commercial_settings.time_zone` (default `America/Sao_Paulo`); changing the zone does not rewrite past rows, but a later rebuild uses the current zone for the whole history. `qrcardapio analytics rebuild` clears live aggregates, publications and consumer state so the running server replays the outbox while keeping imports and menu views.

2. **In-process menu view counting.** `MenuViews` (`src/application/analytics/menu_views.rs`) counts eligible `GET /c/{slug}` and `GET /c/{slug}/index.html` responses in memory per UTC hour and published slug. A background job flushes totals to `analytics_menu_views` every 60 seconds (converting each hour to the establishment's time zone) and again on graceful shutdown. No cookie, IP address or user agent is stored; the `User-Agent` header is inspected only in memory to skip automated clients, link previews, prefetch requests and requests without a user agent, and `HEAD` requests are skipped. The public route runs zero SQLite queries.

   Why not access logs: no log parser, log rotation coupling or IP/user-agent scrubbing pipeline is required, and the same code path runs wherever `/c/{slug}` reaches the app. The VPS Caddy config already proxies `/c/*` to the app. The Docker Compose `Caddyfile` now proxies `/c/*` HTML pages to `app:8080`, serves `media/*` and `theme-*.css` directly from disk, and falls back to `/srv/published` with `200` on `5xx` errors so published menus stay online when the app is down.

   Cost: counts are approximate. At most 60 seconds of counts are lost on an ungraceful kill, and browser and proxy caches (`public, max-age=60, stale-while-revalidate=300`) serve repeat views without reaching the app.

3. **Aggregation continues without a contract.** The `analytics` consumer updates derived, non-personal counters for every establishment even when QR Analytics is not contracted, expired or suspended. This is the documented exception to the `system` role rule in `contracts/entitlements/authorization-rules.json`. History is therefore continuous on activation or renewal. Commercial capabilities (`analytics.reports.advanced` and `analytics.import`) gate reading reports, exports and imports.

4. **Separate `live` and `import` sources.** Aggregate tables key rows by `source` (`live` or `import`). Historical CSV imports never write `live` rows, never create orders and never emit events. Reports default to `live` and combine both sources only when the caller explicitly selects `source=all`.

## Consequences

- Report reads scan only pre-aggregated tenant-scoped rows and never join `orders`, `order_items` or `order_payments`.
- Turning on QR Analytics shows prior activity immediately without a backfill job.
- Analytics keeps no copy of orders or payments, so nothing can diverge from Commerce Core or needs its own retention.
- Live aggregates can be rebuilt from `domain_events` via `qrcardapio analytics rebuild` without losing imported history or menu view counts.
- Menu view accuracy is explicitly labelled approximate; repeat views served from browser or proxy caches are not counted.
