# ADR-031 — Public menu profile, stored publication snapshots, audit log and usage limits

- **Status** Accepted
- **Date** 2026-12-28
- **Related** [ADR-008](ADR-008-entitlement-engine.md), [ADR-009](ADR-009-sqlite-transactional-outbox.md), [ADR-010](ADR-010-expand-contract-migrations.md), [Static Publishing](../architecture/PUBLISHING.md), [Event Contracts](../architecture/EVENT_CONTRACTS.md), [Database](../architecture/DATABASE.md), [Security](../security/SECURITY.md), [Runbook](../operations/RUNBOOK.md)

## Context

QR Core and QR Menu needed five cohesive operational improvements without introducing new paid capabilities, altering existing prices or changing the rendered bytes of menus that opt out:

1. Optional public menu profile (opening hours, service modes, postal address and custom hero/OG/JSON-LD cover photo) controlled from dashboard settings.
2. Safe republication of pending-draft menus during deploys via a stored snapshot of the last published menu and a preserved media vault, plus fault-isolated `republish-all` for both menus and Delivery storefronts.
3. Per-establishment owner-only audit history across dashboard, assistant (MCP), integration (Connect), kitchen screen and platform actions with 180-day retention.
4. Free-tier storage (`500 MiB`) and OCR (`60` scanned pages per UTC-3 month) quotas enforced without blocking editing, publishing, removal or applying existing imports.
5. Daily `SubscriptionExpired` v1 domain event emission on enforced deployments.

## Decision

1. **Additive schema (`migrations/20261227000047_menu_profile_snapshots_audit.sql`).**
   Three new `STRICT` tables, no `ALTER TABLE`, no backfill:
   - `public_menu_profiles`: absent row means every switch is off and default cover behavior applies. `cover_asset_id` uses a single FK `REFERENCES media_assets(id) ON DELETE SET NULL` intentionally because `media_assets` has no `UNIQUE (id, establishment_id)` and a composite `ON DELETE SET NULL` would also null the primary key `establishment_id`; ownership is verified inside the write transaction.
   - `menu_publication_snapshots`: holds only the latest published payload (`publication_version`, `schema_version = 1`, `payload_json`), updated in `record_publication_success` and deleted on unpublish.
   - `establishment_audit_entries`: append-only content enforced by a `BEFORE UPDATE` trigger listing content columns only (excluding `actor_account_id`) so `ON DELETE SET NULL` still runs when an account is deleted. No `DELETE` trigger, allowing 180-day retention pruning in batches of 5000 rows.

2. **Byte-identical opt-in public menu profile and shared media safety.**
   - New keys live under `menu_place.*` (never `public_menu.*`, which is embedded into every menu and storefront), and fixed strings in `templates/menu/place.html` use `data-pt`/`data-en`/`data-es`.
   - `templates/menu/public_menu.html` uses trimmed `{%- if let Some(place) = place %}` tags so menus without profile options stay byte-identical (verified by `tests/fixtures/menu_golden_{index,product}.html`, normalized for `?v=` and `/p/<hash>.html`).
   - `PublicHours` carries only `time_zone`, `weekly` and `exceptions` (capped at the latest 366 exceptions in `#qr-menu-hours` and 60 in JSON-LD `specialOpeningHoursSpecification`). Operational `pause`, minimum order and acceptance time never enter snapshots. Rendering never reads the wall clock.
   - Public CSS and JS stay inside `static/css/menu-catalog.css` and `static/js/menu.js` so pages survive rollbacks without broken links. `static/css/menu.css` (cached by the Delivery service worker) is untouched.
   - Custom cover images are stored as JPEG (`1600`/`800`, `{hash}_cover1600.jpg` / `_cover800.jpg`, DB kind `product_image`). `MenuSnapshot::menu_cover()` drives the menu hero, Open Graph and JSON-LD, while `cover_image()` remains unchanged for Delivery storefronts.
   - All media cleanup paths use `remove_files_if_unused` so files shared across products or between a product and the cover are only unlinked when no `media_assets` row of the establishment references either filename.
   - The establishment address is business location data, not customer PII, so `customer_privacy.rs` is intentionally unchanged.

3. **Stored publication snapshots, hard-linked media vault and fault-isolated `republish-all`.**
   - `record_publication_success` saves a serde DTO (`#[serde(default)]` on optional/newer fields) for the published menu. `load_menu_snapshot` never reads the new tables so tests against older schemas continue to pass; only `load_menu_display_snapshot_in` loads profile and cover.
   - `republish_report` takes one lock per menu, runs `publish_menu_locked(republishing = true)` first, and falls back to `republish_stored_locked` when the menu has a pending draft. Stored snapshots are reused only when `is_published = 1`, `has_unpublished_changes = 1`, `publication_version = published_version`, and `schema_version = 1`.
   - `record_stored_republish_success` intentionally omits `has_unpublished_changes` and `updated_at` so `track_menu_draft_edits` does not fire and kitchen draft revisions stay untouched. It keeps the origin from `published_canonical_origins` and never calls `set_published_origin`.
   - Pre-existing pending drafts created before the first deploy with snapshot persistence have no stored copy and remain skipped until the owner publishes once (no synthetic backfill).
   - Media referenced by published menus is preserved in `media/{est}/menu-published` (backed up automatically by `scripts/backup.sh`) using `std::fs::hard_link` with a copy fallback, pruned via `RetiredAssets` under folder `"menu-vault"`. Load order is `published/` → `media/{est}/` → `media/{est}/menu-published/`. Failures preserving the vault only log warnings so normal owner publishes never break.
   - **Benchmark (`measure_republish_all_200_menus`, debug build, cold vault):** republishing 200 published menus with photos, cold `menu-published/` hard-link creation, and full HTML re-rendering completed in **8,965 ms** (~8.97 s), well within the deploy agent's 60 s command timeout while avoiding duplicate disk usage.
   - Both menu `republish_report` and Delivery `delivery::publishing::republish_report` isolate errors per establishment, record failures (`publications.status = 'failed'` for menus, including the stored-copy failure path), and continue. The CLI prints one summary line with the counters and exits non-zero only when `failed > 0` and nothing succeeded or remained unchanged (`is_fatal()`). Because `deploy/vps/qrcardapio-deploy-agent.py` discards stdout/stderr on exit 0, operators check recent failures with the SQL query documented in `RUNBOOK.md`.

4. **Owner-only audit log (`audit.view`).**
   - Separate table rather than merging with `domain_events` because the outbox lacks a per-type index, actor attribution and exact keyset pagination/filtering.
   - Actor display names use the accepted invitation `label` when still present and non-empty, falling back to the member's `email` (no new account name field was added). Operator emails and internal suspension/grant reasons are never stored or shown.
   - New operation `Operation::ViewAudit` (`audit.view`, `OWNER_ONLY`, no capability, `AfterExpiry::Allow`) is kept separate from `data.export` so future changes to export permissions cannot inadvertently expose audit history.
   - Write paths emit audit rows inside the same `BEGIN IMMEDIATE` transaction via `AuditScope`. MCP and Connect emit once after replay checks; OCR apply and unit copy emit one bulk row with `quantity`.
   - `GET /dashboard/audit` enforces 180-day windowing, 50 rows per page via `(created_at_ms, id)` keyset cursor, unknown-parameter tolerance, HTML escaping, and `<span data-price-centavos>` nodes for prices.

5. **Free-tier usage quotas.**
   - Storage quota (`500 MiB` per establishment) sums `media_assets.byte_size` (counting the **large** file only, matching the existing column contract — thumbnails are excluded). Checked before processing and enforced atomically inside `insert_media_asset_within_limit` (`BEGIN IMMEDIATE`). Replacements with `new <= replaced` stay allowed even when already above the limit.
   - OCR quota (`60` pages per UTC-3 month across `image` and `pdf_ocr` imports) checks `ocr_pages_used_in_month` before running extraction. Because page count is only known after reading a scanned PDF (capped at 8 pages), the final upload may overrun the limit by at most 7 pages. Text comparison on `ocr_imports.created_at` is valid solely because that column has a single writer formatting UTC RFC 3339 timestamps. Pasted text and text-layer PDFs remain free.
   - Both meters appear on `/dashboard/settings` and `/dashboard/ocr` using native `<progress>` elements (strict CSP, zero inline styles) with warnings from 80%.

6. **`SubscriptionExpired` producer (documented exception).**
   - Emitted once daily on `Enforcement::Enforced { environment }` deployments inside the hourly server loop (`tick_count.is_multiple_of(24)`), one `BEGIN IMMEDIATE` transaction per contract, after a read-only pool pre-check.
   - Considers contracts whose effective coverage (plus `payment_grace_days` for `renewing` periods) ended within the last 7 days, skipping contracts superseded by another contract ending on the same day or later and skipping contracts that already have a `SubscriptionExpired` event at or after `ended_on` (preventing duplicate events after refunds move end dates backward).
   - **Documented exception:** unlike the general rule against emitting events without consumers, `SubscriptionExpired` v1 is intentionally implemented now with no consumer, suspension or message yet, as requested for this stage.

## Consequences

- Menus with no profile options keep identical HTML bytes across releases.
- Deploys can restyle pending-draft menus and recover missing `published/` files from `menu-published/` without leaking drafts or rolling back when a single menu or Delivery storefront is corrupted.
- The first deploy after enabling snapshots still leaves previously pending drafts skipped until their owners publish once.
- Connect catalog batch imports calling `connect_catalog_writes` write one audit row per item until consolidated with Connect Stage 6 batching.
- Future modules extending `Operation::ALL` (66), `EventType::ALL` (36) or full-database export tests should include `audit.view`, `SubscriptionExpired` and the three new tables (`public_menu_profiles`, `menu_publication_snapshots`, `establishment_audit_entries`).
