# Project State

Last updated: 2026-12-28

## QR Connect automations, batch import, period filters and MCP tools — Stage 6 (2026-12-28)

Implemented under [ADR-032](../decisions/ADR-032-connect-automations-import-and-mcp-tools.md):

- Expand-only migration `migrations/20261227000048_connect_automations_mcp_scopes.sql`: `connect_automations`, `connect_automation_runs`, `mcp_code_module_scopes`, and `mcp_grant_module_scopes` (trigger-cleaned, no FK to `mcp_grants`).
- **Automations (`/dashboard/integrations/automations`)**: three ready recipes (`accept_up_to`, `webhook_above`, `complete_pickup_on_payment`), `connect.automations` outbox consumer (10-minute staleness, causation check, 200 runs/hour cap auto-pause, max 10 rules), async runner (500 ms read-first poll, re-checks access and runs `system` transition on `placed → accepted` / `ready → completed`), operations `connect.automation.manage`, `connect.automation.disable`, `connect.mcp.read` (+3 to `Operation::ALL`).
- **Batch catalog import (`POST /api/v1/catalog/imports`)**: atomic, idempotent, 1–200 draft products, 1 MiB limit, strict parsing with per-line `422` errors, `MAX_MENU_ROWS_AFTER_COPY` enforced on creates only, kitchen board refresh after commit.
- **Period filters**: inclusive `from`/`to` (`business_date`, max 366 days) on `GET /api/v1/orders` and `GET /api/v1/payments` using index-friendly `BETWEEN` queries (two existing `business_date` rules documented).
- **MCP module tools**: optional unchecked consent checkboxes for `orders.read` (`list_orders`, `get_order`) and `reports.read` (`get_sales_report`, sharing `application::analytics::report_json` with `/api/v1/reports/sales`). Existing MCP grants, `clients.json`, and `tools.json` unchanged.

## QR POS PIN Quick-Switch & Offline Sales Queue — Stage 7 (2026-12-28)

Implemented under [ADR-033](../decisions/ADR-033-pos-pin-switch-and-offline-sales.md) (amends ADR-016 section 3):

- **PIN quick-switch** (`migrations/20261227000049_pos_pin_and_offline_queue.sql`): personal 4–6 digit Argon2id PINs (repeats and ±1 sequences refused), `pos_pin_account` (20/min) checked before hashing, cross-terminal 5-attempt / 15-minute lockout committed before error return, 10 wrong PINs per signed-in account, operator and day (`pos_pin_daily_failures`), terminals of an operator locked when the PIN changes or the operator is deactivated, idle lock (5–60 min, default 10), `lower_pos_role` effective-role capping with `ledger_actor_in` exact DB role checks for the order/payment ledger, mandatory password approvals during PIN switches (`password_approval: true`), bound `{csrf}.{switch_id}` POS form tokens, `pos_leave_middleware` and `session_active_units` triggers ending switches on leaving POS / sign-out / unit change, and an append-only audit log in POS settings.
- **Offline sales queue**: JSON branch of `POST /dashboard/pos/sales` (same `SaleForm` and `pos.sale.v1`/`pos.sale.v2` replay hash), `GET /dashboard/pos/sales/context` (no idle touch, probed only while sales wait or after an `offline` event), `POST /dashboard/pos/sales/discard` (append-only, idempotent), informational `pos_offline_sales` (72h window, excluded from replay hash), versioned `localStorage` queue (`qrc:pos:1:{est}:{op}:{key}`, max 200 per establishment, allow-listed fields only, unknown/corrupt records preserved), strict offline validation (`pos-money.js`, `pos-offline-validate.js`), in-memory provisional receipts ("Comprovante provisório, não fiscal"), "Vendas para resolver" workflow, and drawer close warning (`pos-session-guard.js`). No service worker for panel pages.
- **Export (`GET /dashboard/pos/export`)**: includes `pin_settings`, `operator_events`, `discarded_sales` (without `idempotency_key`), and `offline_sales`; excludes `pos_operator_pins`, `pos_pin_daily_failures` and `pos_active_operators`.

## Complete items across kitchen, tables, POS, Connect, and table paper tickets — Stage 3 (2026-12-27)

Implemented under [ADR-029](../decisions/ADR-029-complete-items-in-every-channel.md):

- **Kitchen item & order details**: station board, paired screen, dispatch view, and scheduled upcoming lists load localized item name/size, add-ons with quantity, halves, full line notes (> 200 chars), table/tab labels (active table orders only), channel badges, and order notes via bounded bulk queries (`kitchen_order_details.rs`) at display time, preserving zero prices/PII, immediate LGPD erasure, and zero-SQLite `304` polling (revisions refreshed on table move, table rename, and customer erasure).
- **Half-and-half pricing rule & staleness notice**: `POST /dashboard/menu/addons/half-and-half-pricing` (`menu.draft.edit`) manages `half_and_half_settings` outside Delivery settings; `/dashboard/tables` and `/dashboard/tables/settings` warn when the published `table` snapshot is missing or outdated relative to the draft hash, with the publish button beside the notice.
- **QR Tables complete items & guest cart**: guest page (`/t/{table_token}`) and staff form support variations, add-ons (min/max and quantities), line notes (`delivery_order_item_notes`, tabs normalized to spaces), and half-and-half items priced with `assess_lines` (shared `classify_selection_error` returns `422` for wrong add-ons/half and `409` for catalog changes). Guests build a local cart ("Seu pedido") reusing `static/js/storefront-cart.js` by import without editing it, migrate older catalog carts cleanly (keeping the idempotency key when unchanged), lock the cart while sending, and show post-reload order confirmation. Staff form verifies idempotency payload parity (`409 tables.error.idempotency_mismatch`), renews its key after an edit following submit, validates visible add-on groups, and retains no-JS support for simple products.
- **QR POS & QR Connect halves**: POS accepts `half_product_id` (`product:variation`) from the full catalog, switches replay hash to `"pos.sale.v2"` only when a half is present (`"pos.sale.v1"` byte-identical otherwise), maps bad halves to `pos.error.invalid_half`, and splits stock deduction in integers (`q - q/2` / `q/2`, zero skipped, merged by product). Connect `POST /api/v1/orders` accepts optional `half`, `GET /api/v1/orders/{id}` exposes `halves` when present, and OpenAPI documents `half`.
- **Table paper tickets**: expand-only migration `migrations/20261227000045_table_items_and_prints.sql` adds append-only `table_order_prints`; `GET /dashboard/tables/orders/{order_id}/ticket` (`80mm`/`58mm`, no prices, `"2ª via"` on copy ≥ 2, flash confirmation inside `.no-print`, width preserved, `GET` never writes), `GET /dashboard/tables/tickets` ("Imprimir pedidos" with ETag/`304` polling including `table_label`/`tab_label`, paused while printing and audio alert, `sessionStorage`-scoped "Marcar todos como impressos"), and idempotent `POST /dashboard/tables/tickets/mark-printed` reuse `tables.order.progress`.
- Out of scope: POS operator PIN switching and offline sales queue.

## Corrections before the release of the 2026-12-27 stages

- **QR Fleet and tracking**: an order completed by hand keeps the confirmation code on the customer page until the delivery ends (`delivery_in_progress`, polling continues) and accepts a rating only then; `fleet.deliveries.order_completed` cancels a delivery that still waits for a courier; the courier cooldown query reads only the last 10 minutes through `idx_fleet_transitions_ended`; LGPD erasure clears the address copy and the notes in Fleet (`fleet_erase_customer_data`, plus one-time updates for customers erased earlier). All in migration `20261227000043`, not released before.
- **QR Delivery**: `POST /orders` applies the per-phone limit, the phone block and the coupon phone rules only to an order that could be placed; ratings of erased customers no longer count as unanswered and say why a reply is not possible.
- **QR Loyalty**: the credit and the points shown use one helper (`application/loyalty/earning.rs`) with the establishment's time zone at the completion of the order; the birthday sweep (`application/loyalty/birthday_sweep.rs`) isolates each wallet.
- **QR Kitchen**: the note label of upcoming orders follows the language switch.
- **Forms in reais**: `collect` and `fee_per_delivery` (Fleet), `amount` (payout entries), `min_eligible` and `multiplier` (Loyalty) take values such as `25,90` and `1,50`. The older names in centavos and basis points (`collect_centavos`, `fee_per_delivery_centavos`, `min_eligible_centavos`, `multiplier_bps`) are still accepted for pages that were open during the update. A confirmation code never goes in a URL.
- **Pages**: add-on groups say how many to choose (`rendering/choice_rule.rs`, `templates/components/choice_rule.html`), forms that add an item stay closed once one exists, coupon messages appear beside the field, and the phone block form appears once in the delivery settings.

## Public menu profile, cover, safe republication, audit log and usage limits — Stage 5 (2026-12-27)

Implemented under [ADR-031](../decisions/ADR-031-menu-profile-snapshots-and-audit.md) (QR Core and QR Menu):

- Expand-only migration `migrations/20261227000047_menu_profile_snapshots_audit.sql`: `public_menu_profiles`, `menu_publication_snapshots`, and `establishment_audit_entries` (append-only content trigger excluding `actor_account_id`, 180-day retention).
- Opt-in menu section ("O que aparece no cardápio") in `/dashboard/settings` (`POST /dashboard/settings/menu-info`): switches for hours, service modes, and postal address (all off by default; golden fixture verifies byte-identical output when off). Server renders the weekly table, `menu.js` computes live open/closed status from `#qr-menu-hours` matching `Schedule::service_at`, JSON-LD emits `PostalAddress`, `openingHoursSpecification` and `specialOpeningHoursSpecification`. Hours edits mark the draft and show publish notices only when relevant options are on and values changed.
- Custom menu cover (`POST /dashboard/settings/cover` and `/remove`, JPEG 1600/800, 5 MiB cap) for hero, Open Graph, and JSON-LD; Delivery storefront keeps `cover_image()`. Shared `remove_files_if_unused` protects duplicate content-hash files.
- Stored publication snapshot + hard-linked `media/{est}/menu-published` vault so `republish-all` upgrades pending-draft menus without exposing drafts or touching `has_unpublished_changes`/`updated_at`/draft revisions. Both menu and Delivery `republish_report` isolate errors per establishment, record a `failed` row and print counters. The command exits non-zero only when every menu it tried to render failed, or when every store failed and no menu was rendered, unchanged or skipped. Four menus run in parallel: 200 menus with 40 products took 6 to 39 s in a debug build, depending on the load of the disk (ADR-031). The production disk is not measured yet.
- Owner-only audit log (`GET /dashboard/audit`, `audit.view`, 50/page keyset pagination, `type`/`person` filters, 180-day hourly prune, linked from settings and team). Covers member, assistant (MCP), integration (Connect), kitchen screen, and platform operator actions without storing operator emails or free-text reasons.
- Fixed usage limits: 500 MiB photo storage (atomic `BEGIN IMMEDIATE` check; smaller replacements allowed even when over limit) and 60 OCR pages/month in UTC-03:00 (`image`/`pdf_ocr` only; text PDFs and pasted text free), shown in settings and OCR pages with 80% warning.
- Daily `SubscriptionExpired` v1 producer (enforced deployments only, 7-day window, renewing contracts wait `max(payment_grace_days, 1)` days, supersession/refund safe, no suspension or consumer yet).
- Tests: `tests/menu_profile.rs`, `tests/settings_page.rs`, `tests/menu_snapshots.rs`, `tests/audit_log.rs`, `tests/audit_history.rs`, `tests/usage_limits.rs`, `tests/ocr_import.rs`, `tests/browser_scripts/menu_hours.mjs`.

## Current Status — MVP Complete

All 5 implementation phases of the **QR Cardápio MVP** (including full native zero-reload `pt-BR` / `en` / `es` i18n across both owner panels and static published menus) are implemented, tested, benchmarked, and documented:

- **Phase 1 — Technical Foundation**: Complete & verified (`Cargo.toml`, `rust-toolchain.toml` pinned to `1.100.0`, Edition 2024, bundled SQLite `3.54.1` via `sqlx 0.9.1`, WAL + `synchronous=FULL`, migrations, structured logging, health/readiness endpoints).
- **Phase 2 — Domain, Security & Multi-Tenancy**: Complete & verified (Argon2id with bounded semaphore, CSPRNG SHA-256 hashed sessions with rotation, constant-time CSRF, IP & account rate limiting, `TenantContext` isolation, `BEGIN IMMEDIATE` write transactions, standardized per-entity submodules under `src/infrastructure/database/queries/`, EXIF-stripping image resizing).
- **Phase 3 — Premium Interface & Zero-Reload i18n**: Complete & verified (design tokens, responsive Askama templates, strict CSP with zero inline scripts/styles, `/static/i18n/{locale}.json` immutable endpoints, `static/js/i18n.js` + `static/js/menu.js` zero-reload switching).
- **Phase 4 — Static Publishing & QR Codes**: Complete & verified (atomic temp+fsync+rename publishing to `published/{slug}/`, content-addressed assets, failure rollback preserving previous live menu, unpublishing, zero-DB disk delivery, high-contrast SVG & >=1024px PNG QR generation, printable sheet).
- **Phase 5 — Operations, Benchmarks & AI-First Docs**: Complete & verified (`Dockerfile`, `compose.yaml`, `Caddyfile`, `scripts/{dev,backup,restore,bench_run}.sh`, full `AGENTS.md` + `docs/` + 6 ADRs, real benchmarks at 100..100k establishments).
- **Phase 6 — Local Hybrid OCR & PDF Menu Pre-Registration**: Complete & verified (`migrations/20261123000002_ocr_imports.sql`, pure-Rust menu parser under `src/domain/ocr_parser/`, hybrid `pdftotext` -> `pdftoppm` + pure-Rust image preprocessing + `tesseract` engine under `src/infrastructure/ocr/` with `Semaphore(1)` and timeouts, `ocr_imports` staging persistence, `/dashboard/ocr` upload/paste/review/bulk-apply/discard flow with full `pt-BR`/`en`/`es` i18n and strict multi-tenant + CSRF + rate-limit protection, ADR-006).

## QR Analytics times, cash sessions, goals, alerts, forecast and reports API — Stage 4 (2026-12-27)

Implemented under [ADR-030](../decisions/ADR-030-analytics-times-goals-and-reports-api.md):

- Expand-only migration `migrations/20261227000046_analytics_operations_goals.sql`: `analytics_duration_aggregates`, `analytics_cash_sessions`, `analytics_goals` and `connect_credential_analytics_scopes` (`analytics.read`).
- Second outbox consumer `analytics.operations` (`KitchenTicketReady`, `OrderReady`, `OrderCompleted`, `DeliveryCompleted`, `CashRegisterClosed`) reading through `order_facts::timing_in`, `kitchen::ticket_facts`, `fleet::delivery_facts` and `pos::session_facts`. `qrcardapio analytics rebuild` clears live sales, duration and cash-session tables and rewinds both consumers while preserving goals, imports and menu views.
- Dashboard `/dashboard/analytics/operations` (minutes/hours, 4 histogram bands, weekday×hour heatmap, station and courier tables, closed cash sessions with difference totals and POS links, owner-only direct CSV download `/dashboard/analytics/operations.csv`), monthly goals (`POST /dashboard/analytics/goals`, last 6 months history) and 7-day weekday-average forecast on `/dashboard/analytics`, and up to 3 on-read overview alerts (zero extra queries when Analytics is not granted).
- Connect API scope `analytics.read` (unchecked by default), operation `analytics.report.read`, and `GET /api/v1/reports/{sales,channels,products,times}` with double authorization and no courier, operator, register or consumer data.
- Tests: `tests/analytics_operations.rs`, `tests/analytics_goals.rs`, `tests/connect_reports.rs`, and `tests/browser_scripts/analytics_formats.mjs`.

## Scheduled orders and half-and-half items in QR Delivery — Stage 4 (2026-12-26)

Implemented under [ADR-026](../decisions/ADR-026-scheduled-orders-and-halves.md):

- Expand-only migration `migrations/20261226000042_scheduled_orders_and_halves.sql`: `delivery_schedule_settings`, immutable `scheduled_orders`, `kitchen_ticket_releases` (indexed by `(establishment_id, release_at)` and `(release_at)`), `product_half_and_half`, `half_and_half_settings`, and immutable `order_item_halves`.
- Scheduled orders: settings in `/dashboard/delivery/settings` (saved atomically with storefront and half-and-half rules in one `BEGIN IMMEDIATE`), `GET /api/storefront/v1/{slug}/slots?mode=` (`no-store`, `delivery_quote_ip` rate limit, returning `today` and `open_now`), storefront scheduling extracted to `static/js/storefront-schedule.js` (versioned in `STATIC_SHELL`), closed/bounded-pause storefront scheduling with `Schedule::business_date_at(now)` (local 04:00 cutoff), `BEGIN IMMEDIATE` capacity enforcement (`delivery.slot_unavailable`), acceptance deadline clamping, "Agendados" order-center group (newest 100 union up to 500 open scheduled orders; main list sorted by `min(release_at, preparing_at, ready_at, completed_at, rejected_at, cancelled_at)` for scheduled orders, `CROSS JOIN` release lookup), CSV `scheduled_for` column, scheduled push notification copy (no PII), tracking display + pre-acceptance cancel, Connect read API nullable `scheduled_for`, OpenAPI `contracts/openapi/delivery.v1.json` updated (5 consumer operations), and kitchen release-aware ETags with `max(scheduled_for - prep, now truncated to minute)`, `kitchen.tickets.started_early` consumer for `OrderPreparing`/`OrderReady` (listed in `contracts/modules/kitchen.json` and checked bidirectionally in `commercial_contracts`), `list_all_ticket_releases` filtered by `release_at > now` via `idx_kitchen_ticket_releases_at`, `COALESCE(promised_at, release_at, created_at)` active sort, scheduled badge with day/time, and "Mais tarde" list.
- Half-and-half items: `POST /dashboard/products/{id}/half-and-half` on `/dashboard/products/{id}/options`, copied by `copy_menu_between_units`, `highest`/`average` (integer half-up) snapshot rule, rollback-safe serde defaults, storefront options modal (`label.sf-field`, all-sold-out variation guard) + cart separation + localized bag count (`{count} item` / `{count} itens`), analytics keeping the first half's name via `order_item_halves` position 1, kitchen half-and-half sold-out chooser (exact `data-half-product-id` focus restore), and `half` accepted in QR Tables (guest + staff form), QR POS and Connect external orders since [ADR-029](../decisions/ADR-029-complete-items-in-every-channel.md) (they refused it in this stage).
- Tests: `tests/delivery_schedule.rs`, `tests/delivery_halves.rs`, and `tests/browser_scripts/storefront_checkout.mjs`.

## Order ratings, coupon rules, loyalty tiers and birthday bonus — Stage 2 (2026-12-27)

Implemented under [ADR-028](../decisions/ADR-028-ratings-coupon-rules-and-loyalty-tiers.md) (referral bonuses explicitly out of scope):

- Expand-only migration `migrations/20261227000044_ratings_coupons_loyalty_growth.sql`: `order_ratings`, `delivery_rating_settings`, `delivery_rating_audit`, `delivery_coupon_rules`, `loyalty_growth_settings`, `loyalty_tiers`, append-only `loyalty_bonus_entries`, `loyalty_birthdays`, and erasure trigger `growth_erase_customer_data`.
- Delivery ratings: `delivery.order.rate` and `delivery.rating.moderate` (with explicit lifecycle checks), `POST /api/storefront/v1/{slug}/orders/{order_id}/rating` (`delivery_rating_ip` 10/min/IP), `/dashboard/delivery/ratings` inbox (30/90d averages, breakdown, filters, reply/edit/hide with text-free audit, low-unanswered badge), opt-in public average (≥5 ratings, hidden included, never comments, daily batch refresh without bumping `published_version`), tracking ETag hashing rating state.
- Delivery coupon rules: first order only (rechecked inside `consume_in`), weekdays and start/end minute windows (overnight belonging to opening day, judged at `now`), free delivery (`amount_centavos = 1` placeholder, no pickup, no item discount), fail-closed `coupons.is_active = 0` when rules exist, schedule condition shown on storefront while first-order/per-customer stay generic.
- Loyalty growth & LGPD export: campaign weekday checkboxes, up to 4 rolling-period tiers (`90`/`180`/`365` days, computed from ledger excluding bonuses/reversals, non-stacking on campaigns, proportional refund reversal), day/month birthday bonus (consent, set-once/remove on `/f/{token}`, staff edit, 30-day cooldown, hourly sweep with 7-day catch-up and Feb 29→28), localized ledger/CSV labels from immutable snapshots, and `customer_privacy::export` updated with `ratings` and `loyalty`.
- Tests: `tests/delivery_ratings.rs`, `tests/delivery_coupon_rules.rs`, `tests/loyalty_tiers.rs`, and `tests/browser_scripts/storefront_growth.mjs`.

## Customer referral bonuses and full data export — Stage 8 (2026-12-28)

Implemented under [ADR-034](../decisions/ADR-034-referral-bonus-and-data-export.md) (supersedes the referral deferral in ADR-028):

- Expand-only migration `migrations/20261227000050_referrals_and_data_export.sql`: `loyalty_referral_settings`, `loyalty_referral_codes`, `loyalty_referrals`, `data_export_jobs`, and erasure trigger `referral_and_export_erase_customer_data`.
- QR Loyalty referrals: settings block on `/dashboard/loyalty/program`, paginated list at `/dashboard/loyalty/referrals` (readable after expiry for owner/manager), `/f/{token}` "Indique e ganhe" card with copy/share button (`static/js/loyalty-card.js`) and rewarded count only, `#indica=CODE` fragment handling in `storefront-memory.js`/`storefront-checkout.js`, phone- and code-independent `referral_active`/`referral_min_order_centavos` on quotes and repriced responses, silent checkout attachment only with opt-in, atomic settlement inside existing consumers (even when order points are 0), full-refund reversal (even after expiry), bonus recognition restricted to `kind = 'order_credit' AND reason = 'referral_bonus'`, and `customer_privacy::export` updated with own code/invitations only.
- Full establishment export (`data.export`, owner only, allowed after expiry): explicit column registry in `src/domain/data_export/` (128 exported, 61 excluded), constant-memory streaming JSON writer (`writer.rs`, 256 KiB buffer, single deferred read tx rolled back before chunked SHA-256 photo hashing, mode `0600`), background worker (`worker.rs`, 10 s poll, 1 active / 2 per day, 7-day retention, hourly sweep), `/dashboard/settings/data-export` and download route, owner-only settings link, and erasure warning in `customers.html` when a file is running or ready.
- Corrections after the review of the stage: shared text written to the friend, monthly limit on the card, state `unrewarded` and limit counted only for referrals that paid the referrer, first valid order decided by date, also when its event is handled after the event of a later order, code kept when the opt-in is ticked on a resend, export jobs recovered on every tick with a 30 s pause between attempts, sweep that skips what it cannot remove, and both lists readable on a phone.
- Tests: `tests/loyalty_referral.rs` (`pages`, `settlement`, `worker_order`), `tests/data_export.rs` (`content`, `page`, `recovery`, `sweep`), and referral cases in `tests/browser_scripts/storefront_checkout.mjs`.

## Modular Platform Foundation — Phases 0, 1 and technical part of 2 (2026-11-24)

QR Cardápio is now a free **QR Core** plus independently sold modules. Only **QR Menu** is sellable. Delivery, Tables, Kitchen, Fleet, Loyalty, Analytics, POS and Connect are in `internal_preview` with explicit operator grants.

| Area | Status | Where |
|---|---|---|
| Versioned commercial catalog (9 modules, 3 bundles, 5 add-ons, 3 cycles) compiled from JSON | Implemented and tested | `contracts/commercial/`, `src/domain/commercial/`, [MODULE_CATALOG](../business/MODULE_CATALOG.md) |
| Catalog validation + start-up registry (sold versions immutable, lifecycle transitions guarded) | Implemented and tested | `validation.rs`, `queries/commercial_catalog.rs`, ADR-007 |
| Backend-only quotes, integer round-half-up per line, immutable contract snapshots | Implemented and tested | `quote.rs`, `cycle.rs`, `commercial_contracts`, [COMMERCIAL_ENGINE](../architecture/COMMERCIAL_ENGINE.md) |
| Entitlement Engine: capabilities from paid contracts and audited grants; five-dimension `authorize` | Implemented and tested | `src/domain/entitlements/`, `src/application/entitlements.rs`, ADR-008 |
| QR Menu integrated (dashboard + MCP publish through `authorize`; billing page module catalog) | Implemented and tested | `handlers/{dashboard,billing}.rs`, `application/mcp/account.rs` |
| Legacy "Plano Essencial" → QR Menu v1 contracts (no new charges, same prices/periods/ids) | Implemented and tested | migration `20261124000009`, `tests/commercial_migration.rs` |
| Asaas payload from the contract quote; webhook activation event | Implemented, tested with simulated webhooks; optional provider, homologation not required ([ADR-014](../decisions/ADR-014-stripe-replaces-asaas-gate.md)) | `infrastructure/asaas.rs`, `application/billing.rs` |
| Affiliate commissions on eligible SaaS revenue | Implemented and tested | `affiliate_ledger.rs`, [AFFILIATES](../architecture/AFFILIATES.md) |
| Transactional outbox (commercial, publication, orders, offline payments) | Append, dispatcher, receipts, retries, per-aggregate parking and platform-admin diagnostics | `domain_events`, ADR-009, [EVENT_CONTRACTS](../architecture/EVENT_CONTRACTS.md) |
| Operator CLI (grants, suspension) | Implemented and tested | `qrcardapio operator …`, [RUNBOOK](../operations/RUNBOOK.md#commercial-operations) |
| Rollback-tolerant migrator, idempotent expand migration | Implemented and tested | ADR-010, [RUNBOOK](../operations/RUNBOOK.md#rollback-of-the-commercial-foundation-release) |
| `republish-all` no longer publishes pending drafts after deploys | Fixed | `application/publishing.rs` |
| Subscription changes (add/remove modules, cycle change, proration, credits) | **Implemented and tested** (`tests/modular_billing.rs`, Stripe API mock; live API-key mode required for automated updates). Credits remain planned | [SUBSCRIPTION_RULES](../business/SUBSCRIPTION_RULES.md) |
| Commerce Core, Delivery and later modules | Commerce Core consolidated. Delivery, QR Tables (`tests/tables.rs`), QR Kitchen (`tests/kitchen.rs`, `tests/kitchen_devices.rs`, `tests/kitchen_dispatch.rs`, [ADR-025](../decisions/ADR-025-kitchen-devices-and-dispatch.md); outbox worker now refreshes in-memory `KitchenRevisions` after committing batches, fixing station displays that previously stayed on `304` when new orders arrived until touched), QR Fleet (`tests/fleet.rs`), QR Loyalty (`tests/loyalty.rs`) and QR Analytics (`tests/analytics.rs`, [ADR-015](../decisions/ADR-015-analytics-aggregation-and-menu-views.md)), QR POS (`tests/pos.rs`, [ADR-016](../decisions/ADR-016-qr-pos-counter-sales-and-split-tenders.md)) and QR Connect (`tests/connect.rs`, `tests/connect_webhooks.rs`, [ADR-017](../decisions/ADR-017-qr-connect-api-and-webhooks.md)) in `internal_preview` | [Commerce Core](../architecture/COMMERCE_CORE.md), [MASTER_ROADMAP](../roadmap/MASTER_ROADMAP.md) |

Contract drift is enforced by `tests/commercial_contracts.rs` (catalog, capabilities, lifecycle, authorization rules, events and schemas, module contracts, state machines, module docs, catalog doc).

### Verification (2026-11-24)

- `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`: passed.
- `cargo test --locked`: passed — 112 tests (49 unit, 63 integration), including the new `commercial_contracts` (10), `commercial_engine` (8), `entitlements` (6) and `commercial_migration` (2).
- `cargo audit`: 0 vulnerabilities (same 2 unmaintained notices); no dependency changes.
- `cargo build --release --locked`: passed. Benchmarks: [PERFORMANCE](../performance/PERFORMANCE.md#commercial-foundation-verification--24112026).
- Not run: Asaas sandbox homologation, live HTTPS smoke test, physical QR scans.

### Known risks and pending items

1. **First live Stripe purchase** by the account owner — required before declaring the billing flow homologated. Asaas homologation is no longer required ([ADR-014](../decisions/ADR-014-stripe-replaces-asaas-gate.md)).
2. **Rollback of this specific release** to a pre-existing binary requires the manual runbook procedure (older binaries reject the new migration).
3. Closed by [ADR-031](../decisions/ADR-031-menu-profile-snapshots-and-audit.md): `republish-all` now upgrades pending-draft menus from `menu_publication_snapshots` and `media/{est}/menu-published` without exposing drafts. Only drafts that predated the first deploy with snapshot persistence stay skipped until the owner publishes once.
4. Retired theme and media files now survive the 360 s HTML cache window. Expired files are pruned by subsequent publications. Explicit unpublish still removes the entire public snapshot immediately.
5. The landing page still names the offer "Plano Essencial" (marketing copy); billing and contracts call it QR Menu.
6. `establishment_members.member_role` and MCP `scope` CHECK constraints need expand migrations before new roles/scopes.

## SaaS Billing Providers: Asaas, Stripe and Banco Inter (2026-11-24)

The three providers can be active at the same time; the owner chooses the payment method and each subscription stays with its provider ([ADR-011](../decisions/ADR-011-multi-provider-saas-billing.md), [providers](../architecture/payments/README.md)).

| Area | Status |
|---|---|
| Provider-neutral `GatewayEvent` pipeline shared by all providers | Implemented and tested |
| Stripe card subscriptions (hosted Checkout, API `2026-11-18.endive`, HMAC webhooks, refunds and disputes via `invoice_payments`, cancel at period end) | Implemented, tested with signed events and an API mock; **not homologated** |
| Stripe Payment Links mode (no API key; one link per cycle, `client_reference_id`, portal for cancel and card update, shared-account event filter, refunds and disputes through `invoice_payment.paid`) | Implemented and tested with real sandbox events (2026-12-18); production provider; first live purchase pending |
| Banco Inter Pix/boleto (Cobrança v3 per cycle, mTLS + cached OAuth, payer data, secret-path webhook with re-fetch, hourly renewal and reconciliation, cancel) | Implemented, tested with an API mock; **not homologated** |
| Asaas | Unchanged behavior; optional, and homologation is required only before it is enabled in production ([ADR-014](../decisions/ADR-014-stripe-replaces-asaas-gate.md)) |
| Refunds of Inter charges, Pix Automático, Stripe Pix/Boleto | Planned |

Verification on this branch: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --locked` (all suites, including `tests/payment_providers.rs`).

## Commerce Core — Phase 3 (2026-11-25)

The product owner authorized Phase 3 production work in writing on 2026-11-25 while Phase 2 Asaas Sandbox homologation remains pending, under the [Master Roadmap decision rule](../roadmap/MASTER_ROADMAP.md#phase-2--qr-menu-consolidation). The authorization preserved the homologation gate for `beta` and `available` for all modules other than QR Menu. On 2026-12-19 the product owner removed the Asaas requirement. That gate now needs the first live Stripe purchase and Stripe sandbox evidence for the offer ([ADR-014](../decisions/ADR-014-stripe-replaces-asaas-gate.md)). QR Delivery development builds on the Phase 3 consolidation.

- Baseline stop-the-line fixes cover Inter callback token redaction, an early Stripe reversal recorded before settlement, atomic Inter settlement and first-charge reservation, concurrent edits during QR Menu publication, cross-process serialization of publish and unpublish, and asset retention for cached HTML.
- Increment 1 delivers all six typed machine definitions, checked integer pricing, catalog option persistence, canonical published channel snapshots, and orders with immutable items, per-day numbering and atomic transitions and events.
- [ADR-012](../decisions/ADR-012-commerce-core-increment-1.md) records the price cap and commercial date, the internal publication boundary, and the interpretation of option quantities.
- Increment 2 adds dashboard editing for variations and add-ons, hours and service settings, and tenant-scoped customers, addresses and privacy operations. The landing highlights the demo in a wide card directly above the three-step section. The public demo displays removable ingredients and optional extras.
- Item 5 in Commerce Core §15 supports an opt-in display of available variations and linked add-ons on QR Menu product pages. Owners and managers save the preference in their draft. Publication captures the options and the draft revision together. The integration test follows the menu link to a product page after closing the SQLite pool. [Static publication](../architecture/PUBLISHING.md)
- Increment 3 implements idempotent checkout against the published snapshot, exact offline payment and refund records, dispatcher, timeout rejection and compensation, and optional staff Web Push. Public checkout and notification subscription surfaces belong to QR Delivery. See [Commerce Core §15](../architecture/COMMERCE_CORE.md#15-ordered-task-list-to-start-commerce-core) and the [validation evidence](../performance/PERFORMANCE.md#commerce-core-increment-3).
- Both Increment 2 and Increment 3 release binaries started on the migrated SQLite database. The local durable checkout and full-size outbox benchmarks missed the throughput gates in Increment 3.
- The capacity pass uses a tenant-scoped read for committed checkout replays and rechecks misses inside the write transaction. The dispatcher commits bounded scans and grouped receipts in one transaction per pass. In the isolated VPS environment, 185 tests passed, and the candidate met the measured checkout, mixed traffic, outbox and Web Push thresholds. [VPS evidence](../performance/PERFORMANCE.md#vps-capacity-validation)
- The platform admin panel exposes dead-letter replay with CSRF, generation checks and an audit record. The worker preserves receipts and aggregate order when it processes the original event. The replay candidate passed 187 functional tests and an HTTP recovery and binary rollback check on the VPS. [Recovery runbook](../operations/RUNBOOK.md#reprocessamento-de-eventos-do-outbox) · [VPS replay validation](../performance/PERFORMANCE.md#vps-replay-validation)
- The versioned Commerce Core OpenAPI contract covers diagnostics and replay through the existing platform admin routes. It passed validation against the official OpenAPI 3.1 schema on the VPS, along with 189 functional tests. Two router tests check the documented JSON, form and response behavior. [OpenAPI v1](../../contracts/openapi/commerce.v1.json)
- The combined readiness increment extends published availability revisions to variations and add-ons, compares a full quoted breakdown during checkout, and isolates acceptance expiration failures with durable per-order retries. On the VPS, 193 tests passed, both previous binaries started on the migrated database, and the mixed benchmark sustained 83.51 orders/s with full quote confirmation. [Commerce Core](../architecture/COMMERCE_CORE.md#implementation-sequence) · [VPS validation](../performance/PERFORMANCE.md#vps-catalog-checkout-and-expiry-validation)

## QR Delivery — Phase 4

The internal preview provides a white-label storefront, tenant-scoped cart, delivery and pickup, neighborhood fees, coupon redemption, checkout revalidation, private tracking and cancellation, and a staff order center with offline payment confirmation, refunds and CSV export. Access requires an audited, establishment-specific operator grant. Sales remain disabled. The request and response contract lives in [Delivery OpenAPI v1](../../contracts/openapi/delivery.v1.json).

The HTTP suite exercises the compiled preview lifecycle and the operator grant. It checks tenant isolation, disk-only public delivery, quotes, idempotency, concurrent coupon use, expiry, tracking and staff permissions. The first production grant is managed separately from deployment. The suite now checks 100 concurrent checkout attempts against a coupon with ten redemptions and reconciles the ten successful orders, payments and events. The customer privacy regression covers three orders, a partial refund, phone-block export and erasure, and another establishment with the same phone number.

The [sustained local capacity run](../performance/PERFORMANCE.md#sustained-local-run-on-2026-11-27) reconciled 9,795 orders and met the quote and checkout latency budgets. It fell short of the completed orders/s and mixed static read targets. Capacity qualification on the VPS, real-device PWA installation and staff Web Push, and the broader pilot remain release gates.

The capacity follow-up reuses the authorized order version during staff transitions, checks membership and order version in the same write transaction, and reads preparation and delivery estimates together. The static Axum paths group disk operations in a single blocking task. With Web Push configured, owners and managers can install the staff order center from its authenticated manifest. [Physical-device qualification procedure](../operations/RUNBOOK.md#qr-delivery-physical-device-qualification)

The follow-up local benchmark reconciled 7,972 orders and all 31,888 order events. Quote and checkout latency passed, and throughput and both static p95 ratios remained outside their budgets. [Sustained local follow-up](../performance/PERFORMANCE.md#sustained-local-follow-up-on-2026-11-28)

The isolated local retest passed all six capacity checks in 600 seconds after reducing checkout and staff database round trips and caching the public HTML indexes with a file identity check on each hit. It completed 45.24 orders/s with static p95 ratios of 0.991× for the menu and 1.006× for the storefront. All 27,229 orders and 108,916 events reconciled. The module remains in internal preview and target VPS qualification is pending. [Isolated local capacity retest](../performance/PERFORMANCE.md#isolated-local-capacity-retest-on-2026-11-28)

The next qualification increment passed over direct HTTP and Caddy 2.10.2 in native and Compose modes on loopback. With two synthetic establishments, the test published a storefront, checked its PWA resources, placed and accepted an order, verified tenant isolation and restored the accepted order and catalog from an online backup into a fresh volume. The restored checkout returned the original receipt for its idempotency key and excluded the order placed after backup. Compose now redirects bare storefront links into the PWA scope and sets the manifest type and catalog and icon cache policies. The rebuilt Docker image reported ready on SQLite 3.54.1 and its app user `10001:10001` wrote to a fresh storefront volume. [HTTP and restore qualification](../operations/RUNBOOK.md#qr-delivery-http-and-restore-qualification)

The browser qualification passed in Chrome 158.0.8127.36 on loopback, with direct HTTP and with Caddy 2.10.2 in native and Compose modes. With a mobile touch viewport and keyboard navigation, it verifies that republishing replaces only the selected storefront’s offline cache, retains both carts, and allows checkout retry with the same idempotency key. The customer can see staff acceptance on the private tracking screen. The storefront now installs an offline shell whose HTML matches its service worker, restores checkout focus after failed submissions and pauses tracking requests in background tabs. [Browser qualification](../operations/RUNBOOK.md#qr-delivery-browser-qualification)

The target VPS qualified candidate `16184d1` on 2026-12-14 in an isolated checkout, with CPU 3 pinned, a 1 GiB cap without swap and SQLite WAL/FULL on ext4. Formatting, strict Clippy, 212 tests, the release build and the HTTP smoke passed. The smoke ran with direct HTTP and with the host Caddy 2.11.2. The deployed release `0739217` and the candidate both started on the same database in the rollback drill. The 600-second run completed 51.90 orders/s with checkout p95 and p99 of 20.258 ms and 36.780 ms. Static p95 ratios were 0.810× for the menu and 0.760× for the storefront. All 31,230 orders and 124,920 events reconciled. Latency through TLS and the CDN, physical-device checks and the pilot remain open. [Target VPS qualification](../performance/PERFORMANCE.md#target-vps-qualification-on-2026-12-14)

## Landing and Panel Refresh

The homepage includes native 4K browser captures of the owner dashboard and public mobile menu, with responsive WebP variants on the landing. The owner dashboard and operational administration share responsive side navigation. Operational tables include translated statuses and empty states.

The three how-it-works cards use custom storefront, menu book, and QR printer illustrations in the same style as the feature icons.

The public menu uses a branded cover, sticky search and categories, and responsive product cards. The shared CSS updates published snapshots in place. A photo cover is staged during publication when the visible menu has an available product photo.

The business hours and customers pages use the same card layout as settings, with a side column, icon headings, blue primary actions and tutorial hints. Special dates show a localized date.

The landing, dashboard, and public menu share an illustrated disclosure that shows the active language and opens the PT, EN, and ES choices. Previously-published menus gain the picker through their existing menu script.

The dashboard uses original icons and a contextual tutorial on the owner and platform workflows. Empty collections and browser error pages use coordinated illustrations. Owners can save a Google Maps profile or direct review link and publish an optional review invitation in their menu. The landing comparison uses public Maps profile fields and labeled synthetic review data for the fictional Brasa 128 hamburger restaurant. The landing style has a transferable implementation guide under `docs/design/`.

The Google Maps landing section combines the fictional business profile and ratings in one panel, with the mobile review invitation and a food photograph in the overlapping phone. Its example link navigates to the responsive demonstration. The simulated comparison uses light gray for the before card and the landing's cobalt blue for the after card.

The Google Maps phone uses responsive 4K frame artwork with translated HTML content. The complete Portuguese mockup is available as a transparent 2160 × 3840 WebP. The homepage hero displays its responsive device images and their demo caption.

Settings groups business details, Google Maps links, and the current logo. Dashboard forms share translated Askama field components for settings, onboarding, categories, products, and menu import and review. Logo, product photo, and menu imports share an illustrated file picker with image preview, local format and size checks, and a native input fallback.

Menu import separates file upload, pasted text, and illustrated tips. The menu editor and overview share the blue publication action, with the preview and live menu links grouped in the overview.

A visão geral usa selos ilustrados de publicação e cartões em azul, rosa e amarelo para categorias, produtos e versão publicada. Os selos distinguem o cardápio no ar, o estado atualizado, as alterações pendentes e o rascunho. Os cartões se empilham em telas estreitas.

A jornada de assinatura (cadastro, login, configuração do estabelecimento e pagamento) usa o estilo da landing. Ela mostra a barra de etapas, o plano escolhido com troca de período, a prévia ao vivo do cardápio e a etapa de pagamento com os três períodos. Ver [Design System](../design/DESIGN_SYSTEM.md#jornada-de-assinatura).

The category creation dialog shares its fields with the standalone category form and shows validation without leaving the editor. The overview uses an illustrated, keyboard-accessible confirmation for taking a menu offline.

The product dialog opens from the editor, a category row, or the product creation URL. It shares the standard fields and photo picker with the standalone form and edit page. Localized validation stays in the dialog, and a successful save returns to the same editor page.

The menu editor uses tenant-scoped pagination with 12 product or empty-category rows per page. The editor retains the active page through inline actions and edit forms. Mobile layouts preserve the landing Maps mockup composition, adapt dashboard tables into labeled rows, and scale the QR print preview to the screen.

O cadastro atribui links compactos a partir do nome do estabelecimento. Um código de quatro caracteres distingue nomes repetidos. Endereços personalizados continuam disponíveis no rascunho e o caminho publicado é protegido contra renomeação concorrente.

## Verification Snapshot

- `cargo fmt --check`: Passed
- `cargo clippy --all-targets --all-features -- -D warnings`: Passed (0 warnings)
- `cargo test --locked`: Passed (20 unit tests + 22 integration tests across 13 integration suites, including `tests/mcp.rs`, `tests/seo.rs`, and `tests/seo_contracts.rs`)
- `cargo audit`: Passed (0 vulnerabilities; 2 unmaintained advisory notices: `basic-toml 0.1.10` transitive, `chrono 0.4.45`)
- `cargo build --release --locked`: Passed
- Live smoke test (`admin create`, `seed`, `backup.sh`, `restore.sh`, HTTP SSR + static `/c/cafe-da-praca`, `/dashboard/ocr`): Passed

## Arquitetura de SEO e Crescimento Orgânico (GEO)

Implementada em `src/seo/`, `src/http/handlers/seo/` e detalhada em [SEO Architecture](../architecture/SEO.md):
- `robots.txt` (incluindo crawlers de busca por IA), `sitemap.xml` dinâmico com `hreflang` bidirecional (`pt-BR`, `en`, `es`, `x-default`) e cardápios publicados (`/c/{slug}`), `llms.txt`, `manifest.webmanifest`, `favicon.ico`, `apple-touch-icon.png` e cards sociais `og-{pt-BR,en,es}.png` 1200×630.
- Rotas multilíngues `/`, `/en`, `/es` (com `301` de `/en/` e `/es/`), `JSON-LD @graph` (`Organization`, `WebSite`, `SoftwareApplication`, `HowTo`, `FAQPage`, `WebApplication`, `Article`, `BreadcrumbList`, além de `FoodEstablishment` + `Menu` nos cardápios publicados e `noindex` em rotas privadas/prévia).
- Oito páginas programáticas por segmento gastronômico, três ferramentas gratuitas sem cadastro (Gerador QR SVG/PNG, Calculadora de CMV com aritmética em centavos e Criador de Placa QR imprimível) e quatro guias práticos com blocos Answer-First para motores de resposta e IA.
- Contratos automatizados de SEO em `tests/seo_contracts.rs` validando reciprocidade `hreflang`, unicidade/tamanho de `title` e `meta description`, `JSON-LD`, integridade de links (`llms.txt` e rodapé), dimensões dos ícones/OG e `noindex` em rotas privadas.
- Política de nomeação de branches em [BRANCH_POLICY.md](BRANCH_POLICY.md) e gates de PR no GitHub Actions (`branch-policy`, `seo-contracts`, `quality`) protegendo `main`.

## Next Recommended Actions (Pilot Validation)

1. Provision a 1 vCPU / 1 GB Linux VPS with DNS pointing `qrcardapio.com.br` and run `compose.yaml` + `Caddyfile` over HTTPS.
2. Run Lighthouse audits on a live HTTPS deployment (`/` and `/c/{slug}`) and verify physical smartphone QR scanning on iOS and Android cameras.
3. Onboard the first 5–10 pilot restaurants and collect real feedback before evaluating out-of-scope features (e.g., WhatsApp ordering or custom domains).

## Assinatura Asaas

O Plano Essencial usa o preço da integração na landing. O modal mantém a escolha do visitante ao criar uma conta ou entrar e leva o proprietário à assinatura após a configuração do estabelecimento. A prévia local exibe o cartão e o modal quando o Asaas está desabilitado.

Os selos semestral e anual reservam espaço no canto dos cartões e exibem os percentuais centralizados.

O seletor de planos pode ser fechado pelo fundo da página, pelo botão de fechar ou por Escape.

A cobrança pode ser habilitada por ambiente. O modal compara os ciclos mensal, semestral com 5% e anual com 10%. O checkout e a cobertura usam o ciclo e o preço contratados. O proprietário contrata pelo checkout hospedado do Asaas, acompanha a cobrança no painel e pode cancelar a renovação. Webhooks autenticados e idempotentes sincronizam o acesso à publicação. Cardápios já publicados mantêm a entrega estática. A configuração e a homologação estão no [runbook](../operations/RUNBOOK.md#habilitação-do-asaas). A suíte local validou o ciclo financeiro com webhooks simulados. A validação na conta Sandbox do Asaas está pendente. Os [resultados de carga](../performance/PERFORMANCE.md#verificação-local-após-a-integração-asaas--23112026) incluem o proxy Caddy e a reentrega de webhooks a 1 vCPU.

Em 18/12/2026, antes da Stripe, a produção não tinha nenhum provedor de cobrança configurado. As variáveis do Asaas estavam vazias e não havia Stripe nem Inter. Por isso, a cobrança estava desativada: a landing ocultava os planos, `/dashboard/billing` e os webhooks respondiam 404 e a publicação não exigia assinatura. O banco tinha zero checkouts, pagamentos e contratos. A venda passou a usar a Stripe, descrita abaixo.

### Venda pela Stripe (Payment Links)

A partir de 18/12/2026, o QR Menu é vendido pela Stripe na conta da Zaflas, em BRL, sem chave de API no servidor. O modo segue o mesmo desenho da outra loja que usa a conta. `deploy/stripe/stripe_setup.sh` criou o produto, os preços e um Payment Link por ciclo: mensal R$ 29,90, semestral R$ 170,43 e anual R$ 322,92, todos vindos do catálogo comercial. O script também criou o portal do cliente e o webhook `https://qrcardapio.com.br/webhooks/stripe`. O servidor lê `STRIPE_LINKS=live` e o segredo do webhook por arquivo. Na partida, confere cada valor contra o catálogo.

O checkout reserva o contrato e encaminha ao link do ciclo com a referência. O webhook ignora eventos da outra loja e libera a publicação só com a fatura paga no valor exato do contrato. Estornos e disputas revogam a cobertura. O proprietário cancela, troca o cartão e baixa recibos pelo portal da Stripe. O período ainda não pago pode ser trocado. Os testes reproduzem eventos reais do sandbox: compra, estorno, disputa ganha, cartão recusado e cancelamento. A primeira compra real em produção deve ser feita pelo dono da conta. Em 19/12/2026, a homologação do Asaas deixou de ser requisito. O gate de cobrança passou a ser a Stripe ([ADR-014](../decisions/ADR-014-stripe-replaces-asaas-gate.md)). [Stripe](../architecture/payments/STRIPE.md#payment-links-mode-no-api-key) · [Runbook](../operations/RUNBOOK.md#stripe)

## Integrações de IA

A landing apresenta o conector MCP, as marcas dos três clientes e a etapa de revisão e publicação. A seção mostra o endereço de conexão e aponta para o guia de ativação e a implementação.

O bloco de ativação separa pré-requisitos, autorização e endereço. A faixa de tipos de comércio tem nove ícones, animação contínua com pausa ao passar o mouse e uma versão estática para a preferência por movimento reduzido.

O endpoint MCP remoto usa OAuth 2.1 com PKCE, descoberta RFC 9728/8414, `WWW-Authenticate` RFC 6750 e CORS restrito às origens confiáveis para vincular ChatGPT, Claude e Google Antigravity ao estabelecimento autorizado pelo proprietário. As seis ferramentas (`get_account_settings`, `update_account_settings`, `get_menu_draft`, `apply_menu_changes`, `publish_menu` e `unpublish_menu`) permitem consultar e editar configurações da conta/estabelecimento (respeitando trava de slug pós-publicação), gerenciar categorias e produtos no rascunho (criar, editar, traduzir, mover, reordenar e excluir com limpeza de mídia órfã, idempotência e trava otimista) e publicar/despublicar o cardápio estático respeitando as regras de assinatura. A integração é configurada com `MCP_ENABLED=true` e HTTPS. Veja [Arquitetura MCP](../architecture/MCP.md) e [configuração dos clientes](../operations/RUNBOOK.md#integrar-chatgpt-claude-e-antigravity).

## Navegação da landing

A landing agrupa links secundários no menu Explorar, ao lado das ações da conta no desktop, e mantém o seletor de idioma na mesma linha da marca. O menu tem um ícone próprio de três traços e reúne as ações de conta em telas estreitas. Os oito segmentos têm cards ilustrados, e cada pergunta frequente tem uma arte própria. O sprite inclui a seta dos segmentos, os controles da FAQ e o selo da arte do Google Maps. O rodapé compartilhado organiza os links em Produto, Para seu negócio, Ferramentas e Guias, e inclui os links localizados de Termos de Uso e Política de Privacidade.

## Login com o Google e contratos MCP

O cadastro, o login e o consentimento MCP aceitam Google quando as credenciais OAuth estão configuradas. Contas antigas vinculam a identidade na área de segurança. Os testes de contrato cobrem o fluxo OpenID Connect com tokens assinados, cadastro, sessão, vínculo, escolha de plano e retomada do MCP. Os contratos MCP exercitam descoberta, OAuth e ferramentas para ChatGPT, Claude e Google Antigravity.

[Ativação e homologação](../operations/RUNBOOK.md#habilitação-do-login-com-o-google) · [Contrato Google](../architecture/GOOGLE_AUTH.md) · [Contratos MCP](../architecture/MCP.md#contratos-e-homologação)

## Páginas de segmentos

As oito páginas de segmentos combinam uma arte exclusiva, cores por tema, benefícios em cards, um exemplo de cardápio, dicas operacionais, perguntas frequentes e links relacionados. Soluções, ferramentas e guias compartilham o breadcrumb com destaque para a página atual. O layout serve os mesmos textos e caminhos em português, inglês e espanhol.

A galeria de ferramentas gratuitas destaca o gerador de QR Code, a calculadora de CMV e o criador de placas com uma arte vetorial por ferramenta e cartões responsivos em português, inglês e espanhol.

## Páginas legais

Termos de Uso (`/termos`, `/en/terms`, `/es/terminos`) e Política de Privacidade (`/privacidade`, `/en/privacy`, `/es/privacidad`) seguem o layout público multilíngue compartilhado, com canonical, `hreflang` recíproco, JSON-LD `WebPage` + `BreadcrumbList`, entradas no `sitemap.xml` e links no rodapé compartilhado. O conteúdo cobre assinatura QR Menu, pagamento via Stripe, cancelamento, arrependimento, falha de pagamento, responsabilidades do estabelecimento e tratamento de dados conforme a LGPD.

As páginas das ferramentas reutilizam as artes da galeria e têm uma área de trabalho com formulário, prévia ou resultado, instruções e perguntas frequentes. O gerador oferece SVG e PNG de pelo menos 1024 pixels, a calculadora destaca o preço sugerido e o criador de placas imprime o resultado em uma folha A5.

A galeria de Soluções reutiliza as oito ilustrações e paletas das páginas individuais. Cada card abre o modelo do segmento no idioma selecionado.

## Guias práticos

A galeria e os quatro guias têm artes vetoriais e paletas próprias. Nas páginas individuais, a capa oferece um atalho ao primeiro capítulo e separa o resumo do texto da introdução. As seções de leitura têm índice, perguntas frequentes e links para guias, soluções e ferramentas no idioma selecionado.

## Cardápio público de demonstração

A vitrine pública abre fichas estáticas de produto com foto maior, descrição e opções disponíveis. A navegação usa filtros no topo em telas pequenas e categorias na lateral em telas largas. O painel abre as fichas do rascunho pela prévia autenticada. A publicação prepara as fichas e suas mídias antes de substituir o índice que o QR Code abre.

O QR original da home encaminha para o Bistrô da Praça em `/c/bistro-da-praca`. O seed executado antes da prontidão do servidor publica cinco categorias e nove produtos com fotos, preços e conteúdo em português, inglês e espanhol. O catálogo é fictício, tem endereço reservado e usa os arquivos estáticos de publicação.

## Autodeploy na VPS (Pull + Sigstore)

Implementado em `.github/workflows/deploy-bundle.yml` e `deploy/vps/` sem armazenar chaves SSH, IPs ou segredos de servidor no GitHub:
- Todo merge em `main` valida fmt, clippy, suíte completa Rust, testes unitários Python do agente e `cargo audit`, empacota `qrcardapio-<sha12>-linux-amd64.tar.gz`, gera atestação criptográfica Sigstore (`actions/attest-build-provenance`) e publica na release `deploy-main`.
- Na VPS, `qrcardapio-deploy.timer` executa `deploy/vps/qrcardapio-deploy-agent.py` a cada 60s (com `ETag`, `flock`, verificação de `refs/heads/main`, SHA-256, `gh attestation verify --bundle`, backup online SQLite via `VACUUM INTO`, cutover atômico via symlink `/opt/qrcardapio/current`, smoke checks de saúde/SEO/MCP, `republish-all` e rollback automático em caso de falha). Veja [Runbook](../operations/RUNBOOK.md#autodeploy-seguro-na-vps-pull-com-atestação-sigstore).

## Programa de Afiliados

Implementado de forma modular em `migrations/20261124000008_affiliate_program.sql`, `src/domain/{affiliate,affiliate_math}.rs`, `src/infrastructure/database/queries/{affiliates,affiliate_referrals,affiliate_ledger,affiliate_payouts}.rs`, `src/application/{affiliates,affiliate_operations}.rs`, `src/http/handlers/{affiliates,admin_affiliates,admin_affiliate_detail}.rs` e `src/rendering/affiliates.rs`:
- Autoativação aberta para qualquer conta autenticada (mesmo sem restaurante) em `/dashboard/affiliate` usando cota padrão configurável pelo admin, além de cadastro e personalização individual de cota mensal (`R$/mês` ou `%` da assinatura), carência (padrão 15 dias) e status (`active`/`paused`/`revoked`) em `/admin/affiliates`.
- Captura de indicação via `/r/{code}` e `/?ref={code}` (com redirecionamento `302 no-store` para URL canônica limpa e `Disallow: /r/`), atribuição imutável no cadastro (`/register` e primeiro login via Google OAuth), bloqueio de autoindicação (`account_id`, e-mail canônico `+alias`/Gmail e `establishment_members`) e mascaramento LGPD de e-mails no portal do parceiro.
- Sincronização atômica na mesma transação `BEGIN IMMEDIATE` dos webhooks Asaas e reconciliação: parcelamento mês a mês (`1x`, `6x`, `12x`) em centavos inteiros com snapshot imutável da cota, estorno automático de parcelas não pagas, geração de clawback negativo para parcelas já repassadas com compensação em repasses futuros, proteção contra eventos D+30 retroativos e baixa manual de PIX atômica isolada por ambiente (`sandbox`/`production`). Validado com 7 suítes de testes de integração em `tests/affiliates.rs` + 6 testes unitários de domínio (70 testes totais passando). Veja [Programa de Afiliados](../architecture/AFFILIATES.md).
- Atribuição além do cookie (2026-12-19): campo opcional "Código de indicação" em `/register` (o cookie vence; código desconhecido é ignorado em silêncio; aceita o link colado), vínculo manual de conta existente em `/admin/affiliates/{id}` (só sem indicação, sem ser o próprio afiliado e sem pagamento confirmado; auditoria em `affiliate_referral_attributions`, migração `20261219000024`) e "Indicados pagantes" derivado da cobertura paga de hoje, não do `status` histórico (estorno e fim do período deixam de contar). Testes: `tests/affiliate_attribution.rs` e `tests/affiliate_stripe_e2e.rs`.
- Código de indicação no cadastro via Google (2026-12-19): `static/js/referral-google.js` acrescenta `ref=` ao botão "Continuar com o Google" de `/register`; `/auth/google/start` guarda o código normalizado com o fluxo de uso único (`google_oauth_flow_referrals`, migração `20261219000025`, tabela lateral sem `ALTER TABLE`) e o callback aplica `attribute_signup` (cookie vence; origem `code` quando o código digitado vence). Resposta idêntica para qualquer código, sem contar clique nem gravar `qr_ref`. Testes: `src/http/handlers/google/tests/referral.rs`. Veja [Programa de Afiliados](../architecture/AFFILIATES.md#10-atribuição-além-do-cookie).

## Phase 12 — Advanced expansion (2026-12-25)

- **Custom domains (`internal_preview` since 2026-12-26, ADR-018)**: add-on `custom_domain`, capability `branding.custom_domain`, operation `branding.custom_domain.configure` (owner only, `after_expiry: deny`), migration `20261225000034_custom_domains.sql`, event `CustomDomainChanged` v1, proof by DNS TXT record (`DnsTxtVerifier`, DNS over HTTPS) or by file (`WellKnownHttpVerifier`, SSRF-hardened) behind the `DomainVerifier` trait, bounded in-memory `CustomDomainHostMap` (zero SQLite per public request), loopback-only `/internal/tls/ask`, `/dashboard/domains`, canonical URL that follows the domain that really serves the menu (`src/jobs.rs`, every 60 s). O bloco `on_demand_tls` está no Caddy da VPS e `CUSTOM_DOMAIN_IPV4` está definido desde 2026-12-26 (ver o runbook). Antes de `beta`: piloto com domínio real e Stripe sandbox.
- **Multi-unit management (ADR-019)**: migration `20261225000035_multi_unit.sql` (`session_active_units`), `TenantContext` via `application::units::active_unit`, CSRF rotation on every change of the active unit, `/dashboard/units` consolidated read-only overview, switching, explicit unit creation (owner only, at most 20), and explicit menu copy (owner on both units, clears `image_asset_id`, once per form, at most 5 000 menu rows in the target). Billing remains per establishment.
- **Ephemeral courier location (QR Fleet `internal_preview` option, ADR-020)**: migration `20261225000036_courier_location.sql` (opt-in consent flag only), integer microdegrees stored strictly in RAM (`CourierLocationStore`, 300 s TTL, never in SQLite/WAL/backups/exports/events/logs), `Permissions-Policy` allows `geolocation=(self)` only on `/courier`, visible only to owner and manager via `/dashboard/fleet` and `GET /dashboard/fleet/locations`. The shipped Caddy files keep that value, and production does since 2026-12-28; sharing from a real phone is still to be confirmed.
- **QR Fleet Stage 1 — Automatic offers, trips, consumer tracking, and payout export (`internal_preview`, ADR-027)**: migration `20261227000043_fleet_offers_trips_tracking.sql`; fair sequential offers (`fleet.offer.accept`, 1 s worker timer with read-only pre-check, `static/js/fleet-offers.js` polling + Web Audio chime + countdown, pause/manual/rollback withdrawal); multi-stop trips (2–10 deliveries, derived state, reorder, atomic bulk pickup, accepted offer joins unstarted trip); JOINed order details + one-tap external map link; real 4-digit proof codes for storefront orders (`fleet_delivery_proof_codes`, deleted on finish, never sent to couriers, no note bypass); separate `account_id`-bound consumer location consent (next stop only, 60 s cooldown, ~110 m integer rounding, ETag + `no-store`); double-reversal guard and owner-only timezone-aware payout CSV export (`data.export`, 10,000-row cap). Tests: `tests/fleet_offers.rs`, `tests/fleet_trips.rs`, `tests/fleet_tracking.rs`, `tests/browser_scripts/fleet_offers_and_tracking.mjs`.
- **Deferred external items (ADR-021)**: online consumer payments, fiscal issuance, exclusive native apps, logistics integrations, and horizontal scaling remain **Planned** with no code, screens, or stubs.

## QR POS — Preview readiness (2026-12-26)

Fixes before the first real establishments, with the rules in [POS.md](../modules/POS.md) and [ADR-016](../decisions/ADR-016-qr-pos-counter-sales-and-split-tenders.md):

- Migration `20261226000037_pos_sale_requests_and_bill_payments.sql`: content hash of each sale (`pos_sale_requests`) and one row per payment of an attributed table bill (`pos_table_bill_payments`, with a trigger and a backfill).
- Consumer `pos.payment_confirmed`: a table payment confirmed after its bill was attributed enters one session, or the unattributed list of the next closing report. That report starts at the first session of the establishment and leaves out the days between two periods of the module. The payments a session took late have their own lines in its page and report.
- The counter page lists every session still open or with a sale in progress, and pages the closed ones by 12 (`pos_session_pages`).
- Known limits: the days of a pause of the module are whole days, as coverage periods are. An approver who signs in with Google and has no password does the operation from their own login.
- Tests: `tests/pos/{screens,approval,sale_replay,late_payments,closing_report}.rs`.

## QR Connect — Phase 11 (2026-12-25)

QR Connect is in `internal_preview` since 2026-12-26 (access only through an explicit operator grant, sales disabled). Implemented behind [ADR-017](../decisions/ADR-017-qr-connect-api-and-webhooks.md) with zero new dependencies:

- Contracts: `contracts/connect/scopes.json` (`catalog.read`, `orders.read`, `payments.read`), `contracts/modules/connect.json`, `contracts/entitlements/authorization-rules.json` (`integration_credential` role + `connect.integrations.view` + `connect.webhook.disable`).
- Persistence: `migrations/20261225000033_qr_connect_foundation.sql` (5 `STRICT` tenant-cascading tables + member-removal revocation trigger; `connect_idempotency_records` deferred until the first non-GET `/api/v1/*` route).
- Runtime: 256-bit CSPRNG SHA-256 credentials shown once, PII-free read-only `/api/v1/*` (`openapi.json`, `establishment`, `catalog`, `orders`, `orders/{id}`, `payments`, `payments/{id}`), OpenAPI generated from `API_ROUTES`, per-credential/establishment GCRA rate limits, a per-IP limit of failed authentications, batched request logging, optional `CONNECT_WEBHOOK_MASTER_KEY` HMAC-SHA256 secret derivation with 24 h rotation overlap, DB-only `connect.webhooks` outbox consumer + separate SSRF-pinned async HTTP sender (2 sends per establishment, 8 in total), dashboard `/dashboard/integrations/credentials` in `pt-BR`/`en`/`es`.
- Tests: `tests/connect.rs` + `tests/connect/`, `tests/connect_webhooks.rs` + `tests/connect_webhooks/`, SSRF unit tests in `src/infrastructure/connect/ssrf.rs`. Existing MCP connector (`src/**/mcp*`) untouched.
- Shared code: `commerce::worker::run` takes the deployment's `Enforcement`, because the webhook consumer follows its billing mode; `resolve_capability_with_catalog` also runs inside a transaction; opening a SQLite connection no longer takes the write lock. The QR Loyalty consumers still assume the `production` billing environment, which has no effect while the module depends on internal preview grants.

## QR Connect — Stage 2 Write API (2026-12-26)

Implemented behind [ADR-023](../decisions/ADR-023-connect-write-api.md) (remains `internal_preview`, no new dependencies):

- Migration `migrations/20261226000039_connect_write_api.sql`: adds `connect_credential_write_scopes`, `connect_idempotency_records`, and `connect_external_orders` (leaves `connect_credential_scopes` untouched).
- Contracts: `contracts/connect/scopes.json` (+ `catalog.write`, `catalog.publish`, `orders.write`), `contracts/commerce/state-machines.json` (+ `integration` actor on `order` transitions including `placed -> cancelled`), `contracts/events/schemas/OrderCancelled.v1.json` (+ `integration`), `contracts/entitlements/authorization-rules.json` (+ `connect.catalog.write`, `connect.order.place`, `connect.order.progress`, `connect.order.refund`), `contracts/modules/connect.json`.
- API & staff UI: idempotent `/api/v1/catalog/*` draft CRUD (object-only JSON, multi-line descriptions), full-draft `POST /api/v1/catalog/publish` (`menu.publish` rules, 6/min/est, transactional final idempotency re-check), PII-free server-priced `POST /api/v1/orders` (`channel = 'external'`, line `note` in `delivery_order_item_notes`, skipped by QR Fleet) and `POST /api/v1/orders/{id}/transitions` (`HEAD` mapped to `GET` on read routes), push notification `path` routing, OpenAPI schemas generated from `API_ROUTES`, write-scope group unchecked on `/dashboard/integrations/credentials`, and `/dashboard/integrations/orders` (last 7 days plus older orders with refund due, active first, São Paulo local time, refund action).
- Tests: `tests/connect_write.rs` (`tests/connect_write/`), `tests/connect_external_orders.rs` (`tests/connect_external_orders/`), plus `HEAD` check in `tests/connect.rs` and external-order push path test in `src/application/commerce/notifications/tests.rs`.

## QR Loyalty inside QR Delivery checkout — Stage 3 (2026-12-26)

Implemented under `internal_preview` behind [ADR-024](../decisions/ADR-024-loyalty-in-delivery-checkout.md):

- Migration `20261226000040_loyalty_delivery_checkout.sql`: `loyalty_card_links`, append-only `loyalty_redemption_snapshots`, and `loyalty_coupon_order_uses` (expand-only, `STRICT`, no `ALTER TABLE`).
- Staff create/rotate/revoke private `/f/{token}` links (32 random bytes, SHA-256 stored, shown once with inline QR SVG) from `/dashboard/loyalty/wallets/{id}`; wallet close and LGPD erasure revoke them automatically.
- Public `/f/{token}` card page (`no-store`, `noindex, nofollow`, `no-referrer`, zero customer PII, `/f/{token}/theme.css` for strict CSP, three languages, works without JS) shows balance, next expiry, last 20 entries, active rewards, and valid coupons; `POST /f/{token}/redeem` extends `loyalty.reward.redeem` to `consumer` with shared `redeem_reward_as`, confirmation checkbox, hashed `form_key` idempotency, same-origin check, max 5/wallet/day, and `/s/{slug}/#cupom=...` fragment link.
- Delivery checkout calls `application::loyalty::checkout::evaluate_or_consume_coupon_in`, reserves the 8-char loyalty coupon format (Delivery always wins on collision), applies immutable reward snapshots (legacy fallback preserved), releases coupons only on reject/expiry/pre-acceptance cancel (extending passed expiry by 3 days), blocks manual fulfill/void of used coupons, shows `#order_number` on the panel, offers an unchecked opt-in box when active, and exposes order-only `estimated_loyalty_points` on tracking.
- Rate limits added: `loyalty_card_ip` (60/min/IP), `loyalty_card_redeem_ip` (10/min/IP), `loyalty_coupon_guess_est` (`FailureLimiter<String>`, 300/min/establishment on unmatched loyalty-format quote attempts, returning `coupon.status = "invalid"` instead of `429`; Delivery coupons untouched). Loyalty consumers remain on `production` billing environment as before.
- Second-pass fixes: `Origin: null` accepted on card POST with `Sec-Fetch-Site: same-origin` or absent; HMAC-derived replayable card coupon codes; link revocation rechecked in `BEGIN IMMEDIATE` and allowed with `loyalty.points.reverse` after expiry/suspension; legacy Delivery coupons editable while creation/rename to reserved format refused; closed-wallet erasure voids pending redemptions and blocks checkout; `sessionStorage` + catalog banner for `#cupom=...` and online-ordering check for store button; unconfirmed order attempt retained across retries; `loyalty_opt_in` omitted when false in serialization; tracking estimate uses program calendar date; card page uses localized program-TZ dates, `seo_picker` and `GET /f/{token}/redeem` redirect; copy button uses `<code>` + `app.js` handler; wallet order link includes `business_date`; `delivery.v1.json` updated; `/f/*` added to `@private_oauth` in Caddy configs.
- Tests: `tests/loyalty_card.rs` and `tests/loyalty_delivery.rs`.

## Team page and invitations by link — Stage 1 (2026-12-26)

Implemented in QR Core behind [ADR-022](../decisions/ADR-022-team-invitations.md):

- Migration `20261226000038_member_invitations.sql`: `member_invitations` (256-bit random tokens stored as SHA-256 hex, 7-day expiry, single use, 30 pending cap, 30-day hourly cleanup) and `google_oauth_flow_invitations` (hash-only side table for Google OAuth return).
- Operations `members.view` and `members.manage` (QR Core, `owner`/`manager`, `after_expiry: allow`) and audit event `MemberRoleChanged` v1 (`joined`/`changed`/`removed`, ids only).
- Routes: `/dashboard/team`, `/dashboard/team/invitations`, `/dashboard/team/invitations/{id}/revoke`, `/dashboard/team/members/{account_id}/role`, `/dashboard/team/members/{account_id}/remove`, `/invite/{token}`, and `/invite/{token}/accept` (`no-store`, `no-referrer`, `noindex`, `robots.txt` disallow, template-only access logs).
- Auth return: `/login?invite=`, `/register?invite=`, and `/auth/google/start?invite=` accept only strict 43-char base64url tokens, skip `/onboarding` for new invitees, and return directly to `/invite/{token}`.
- Removed the legacy e-mail forms/routes/queries from QR Tables, QR Kitchen, and QR Fleet courier creation, replacing them with links/actions to `/dashboard/team`.
- Every dashboard route states the operation that opens it in `tests/team/dashboard_routes.txt`; `tests/team/route_matrix.rs` sends each route as the four staff roles and fails when a declared route has no row.
- Integration tests: `tests/team.rs` + `tests/team/{invitations,permissions,auth_and_integrations,role_gates,second_pass}.rs`, `src/http/handlers/google/tests/invite.rs`, `tests/http_tracing.rs`, and shared helper `assign_role_via_invite` in `tests/commercial/support.rs`.

## Phone Web Push notifications — Stage 9 (2026-12-28)

Implemented in QR Core component `notifications` (used by QR Delivery, QR Fleet, and QR Tables in `internal_preview`) behind [ADR-035](../decisions/ADR-035-notifications.md). Production has a VAPID key since 2026-12-28. Real delivery through Google was checked with Chrome on a computer and a local shop; a real phone is still to be confirmed:

- Migration `20261227000051_notifications.sql`: `notification_devices`, `notification_device_kinds`, `notification_order_subscriptions`, `notification_queue`, and trigger `notification_erase_customer`. Legacy `commerce_push_*` tables and `commerce.notifications` remain untouched for safe rollback.
- Outbox consumer `commerce.phone_notifications` (after `fleet.deliveries.order_completed`) plus savepoint-isolated direct inserts for courier offers, manual assignments, trips, removals, low ratings, table calls, and courier pickups.
- Bounded per-provider sender (`src/application/notifications/send.rs`: 16 total, 4 per provider, 3 per establishment, read-only `has_due`, send-time role/entitlement/subject rechecks, `Urgency: high|normal`, TTL `0..=86_400`; legacy sender unchanged).
- Team UI `/dashboard/notifications` (with links from Delivery orders, Tables board, Connect orders, and Settings when a VAPID key is set), courier opt-in on `/courier` (plus fixed `/courier/manifest.webmanifest` with `crossorigin="use-credentials"`, `id`, `scope`, and icons), lazy-loaded `static/js/storefront-notify.js` on the tracking page, and `qrcardapio push generate-key --output <path>`.
- Minute sweep in `jobs::run_once` runs with or without a VAPID key. All four `notification_*` tables are excluded from export.
- Code map: `application/notifications/prepare.rs` with `prepare/{team,courier,customer}.rs` (live checks and text at send time), and queries in `notification_{devices,device_registration,orders,queue,claims,subjects}.rs`. `static/js/notify-device.js` holds the browser part shared by `notify-page.js` and `notify-courier.js`.
- A browser that changed its subscription keeps its row and choices through the optional `device_id`, also after the provider reported the old address as gone (`404`/`410` erases the address and keys and keeps the row; an address given or used in the last 60 s is kept and tried again). The choices are lost when the browser lost the id or the row was deleted. Known limits (a tap opens the active unit, older Delivery alerts of another person, signing out keeps the notices) are in ADR-035 and SECURITY.
- Tests: `tests/notifications.rs` (`tests/notifications/`) and the browser scripts `tests/browser_scripts/{notify_page,notify_courier,storefront_notify}.mjs`.
