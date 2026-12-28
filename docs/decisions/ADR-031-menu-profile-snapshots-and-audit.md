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
   - `public_menu_profiles`: absent row means every switch is off and default cover behavior applies. `cover_asset_id` uses a single FK `REFERENCES media_assets(id) ON DELETE SET NULL` intentionally because `media_assets` has no `UNIQUE (id, establishment_id)` and a composite `ON DELETE SET NULL` would also null the primary key `establishment_id`. The cover always belongs to the same establishment because the image row is inserted with its `establishment_id` in the transaction that sets `cover_asset_id`.
   - `menu_publication_snapshots`: holds only the latest published payload (`publication_version`, `schema_version = 1`, `payload_json`), updated in `record_publication_success` and deleted on unpublish.
   - `establishment_audit_entries`: append-only content enforced by a `BEFORE UPDATE` trigger listing content columns only (excluding `actor_account_id`) so `ON DELETE SET NULL` still runs when an account is deleted. No `DELETE` trigger, allowing 180-day retention pruning in batches of 5000 rows.

2. **Byte-identical opt-in public menu profile and shared media safety.**
   - New keys live under `menu_place.*` (never `public_menu.*`, which is embedded into every menu and storefront), and fixed strings in `templates/menu/place.html` use `data-pt`/`data-en`/`data-es`.
   - `templates/menu/public_menu.html` uses trimmed `{%- if let Some(place) = place %}` tags so menus without profile options stay byte-identical (verified by `tests/fixtures/menu_golden_{index,product}.html`, normalized for `?v=` and `/p/<hash>.html`).
   - `PublicHours` carries only `time_zone`, `weekly` and `exceptions` (capped at the latest 366 exceptions in `#qr-menu-hours` and 60 in JSON-LD `specialOpeningHoursSpecification`). Operational `pause`, minimum order and acceptance time never enter snapshots. Rendering never reads the wall clock.
   - Public CSS and JS stay inside `static/css/menu-catalog.css` and `static/js/menu.js` so pages survive rollbacks without broken links. `static/css/menu.css` (cached by the Delivery service worker) is untouched.
   - Custom cover images are stored as JPEG (`1600`/`800`, `{hash}_cover1600.jpg` / `_cover800.jpg`, DB kind `product_image`). `MenuSnapshot::menu_cover()` drives the menu hero, Open Graph and JSON-LD, while `cover_image()` remains unchanged for Delivery storefronts.
   - Every write that replaces or removes an image does it in one `BEGIN IMMEDIATE` transaction: it reads the image that is there now, checks the storage quota, inserts the new row, deletes the old one and returns it. The files are unlinked after the commit (`application::images::remove_unused_files`), and only when no `media_assets` row of the establishment references either filename. Two replacements at the same time therefore leave one row and its two files, and a refused upload leaves nothing behind.
   - The status sentence next to "Opening hours" says until when the place is open, joins windows that touch (also across midnight), and names the next opening of the coming seven days with today, tomorrow or the weekday. `tests/fixtures/menu_hours_cases.json` holds the exact sentences and is read by the Rust test of `Schedule::service_at` and by the browser test of `menu.js`.
   - The establishment address is business location data, not customer PII, so `customer_privacy.rs` is intentionally unchanged.

3. **Stored publication snapshots, hard-linked media vault and fault-isolated `republish-all`.**
   - `record_publication_success` saves a serde DTO (`#[serde(default)]` on optional/newer fields) for the published menu. `load_menu_snapshot` never reads the new tables so tests against older schemas continue to pass; only `load_menu_display_snapshot_in` loads profile and cover.
   - `republish_report` runs at most four menus at the same time (`PARALLEL_MENUS`, below the five connections of the pool). Each takes its own publication lock, runs `publish_menu_locked(republishing = true)` first, and falls back to `republish_stored_locked` when the menu has a pending draft. Stored snapshots are reused only when `is_published = 1`, `has_unpublished_changes = 1`, `publication_version = published_version`, and `schema_version = 1`.
   - `record_stored_republish_success` intentionally omits `has_unpublished_changes` and `updated_at` so `track_menu_draft_edits` does not fire and kitchen draft revisions stay untouched. It keeps the origin from `published_canonical_origins` and never calls `set_published_origin`.
   - Pre-existing pending drafts created before the first deploy with snapshot persistence have no stored copy and remain skipped until the owner publishes once (no synthetic backfill).
   - Media referenced by published menus is preserved in `media/{est}/menu-published` (backed up automatically by `scripts/backup.sh`) using `std::fs::hard_link` with a copy fallback, pruned via `RetiredAssets` under folder `"menu-vault"`. Load order is `published/` → `media/{est}/` → `media/{est}/menu-published/`, for clean menus and for stored copies. Failures preserving the vault only log warnings so normal owner publishes never break.
   - **Benchmark (`measure_republish_all_200_menus`, debug build, development machine shared with other test suites):** 200 published menus with 40 products and one photo each, half of them with a pending draft, an empty `menu-published/` vault, and every product page stale, so that each of the 8,000 product pages is written again. The deploy agent stops the command after 60 s.

     | Menus at a time | Files at a time in a menu | Time for 200 menus |
     |---:|---:|---|
     | 1 | 1 | 232,928 ms |
     | 1 | 16 | 66,056 ms and 67,199 ms |
     | 4 | 16 (this decision) | 6,336 ms and 9,312 ms with little other load; 16,796 ms and 39,418 ms while other suites wrote to the same disk |

     Almost all of the time is the wait for the disk, because each file is still synced and renamed on its own (`storage::atomic_write_files`). The 60 s therefore hold up to about 1,300 menus of this size on a quiet disk and about 300 at the busiest measurement. The production disk was not measured: repeat the measurement there before the platform reaches 200 published menus. The order inside a menu is unchanged: product page references first, then the pages, then `index.html`.
   - Both menu `republish_report` and Delivery `delivery::publishing::republish_report` isolate errors per establishment, record failures (a `failed` row in `publications` for menus, including the stored-copy path, and a `failed` row of kind `derived` in `storefront_publications` for stores) and continue. The CLI prints one summary line with the counters, skipped menus and stores apart from unchanged ones.
   - The command ends with an error, which makes the deploy agent roll back, in two cases only (`republish_failed`): at least one menu failed and none was rendered or unchanged, or at least one store failed, none was rendered, and no menu was rendered, unchanged or skipped either. A single broken store never undoes a deploy whose menus work or were left alone on purpose, which is the state of every pending-draft menu on the first deploy with stored copies. Skipped menus do not count in the first case: if every menu that was tried failed, the release is undone. Because `deploy/vps/qrcardapio-deploy-agent.py` discards stdout/stderr on exit 0, operators check recent failures with the SQL queries documented in `RUNBOOK.md`.

4. **Owner-only audit log (`audit.view`).**
   - Separate table rather than merging with `domain_events` because the outbox lacks a per-type index, actor attribution and exact keyset pagination/filtering.
   - Actor display names use the accepted invitation `label` when still present and non-empty, falling back to the member's `email` (no new account name field was added). Operator emails and internal suspension/grant reasons are never stored or shown.
   - New operation `Operation::ViewAudit` (`audit.view`, `OWNER_ONLY`, no capability, `AfterExpiry::Allow`) is kept separate from `data.export` so future changes to export permissions cannot inadvertently expose audit history.
   - The name of a removed member stays readable: the account is joined without the membership, so the row shows the e-mail until the account itself is deleted, and "Deleted account" after that.
   - Write paths emit audit rows inside the same `BEGIN IMMEDIATE` transaction via `AuditScope`, only for values that changed: the assistant and the option editors compare the stored row with the new one, and taking a menu offline twice leaves one row. The switches of the menu options, `show_address` included, are fields of `settings.changed`; `address.changed` means that the address text changed. MCP and Connect emit once after replay checks; OCR apply and unit copy emit one bulk row with `quantity`.
   - `GET /dashboard/audit` enforces 180-day windowing, 50 rows per page via `(created_at_ms, id)` keyset cursor, unknown-parameter tolerance, HTML escaping, and `<span data-price-centavos>` nodes for prices.
   - A row reads: a mark for the type, the change as the main text, the person and the time below. `rendering::audit::parts` splits each translated sentence at its placeholders, so that words, names and prices are nodes of their own and the page changes its language without a reload. The price of a variation names its product, the price of an extra names its group.

5. **Free-tier usage quotas.**
   - Storage quota (`500 MiB` per establishment) sums `media_assets.byte_size` (counting the **large** file only, matching the existing column contract — thumbnails are excluded). `ensure_storage_left` refuses before the image is processed when nothing is left, and `media::insert_replacement_in` checks the exact size inside the transaction that stores the image (`BEGIN IMMEDIATE`). Replacements with `new <= replaced` stay allowed even when already above the limit.
   - OCR quota (`60` pages per UTC-3 month across `image` and `pdf_ocr` imports). The limit is checked, the file is read and the import is stored during one turn of the OCR engine, which reads one file at a time, so uploads that wait see the pages of the one before them. A photo is refused at the limit without waiting. A PDF is opened even at the limit, because a PDF with text is free; only its scanned pages are refused. The page count of a scanned PDF is known after reading it (at most 8 pages), so the last scan may pass the limit by at most 7 pages. Text comparison on `ocr_imports.created_at` is valid solely because that column has a single writer formatting UTC RFC 3339 timestamps.
   - `/dashboard/settings` shows both meters and `/dashboard/ocr` shows the OCR meter inside the upload card, using native `<progress>` elements (strict CSP, zero inline styles) with warnings from 80%.

6. **`SubscriptionExpired` producer (documented exception).**
   - Emitted once daily on `Enforcement::Enforced { environment }` deployments inside the hourly server loop (`tick_count.is_multiple_of(24)`), one `BEGIN IMMEDIATE` transaction per contract, after a read-only pool pre-check.
   - Considers contracts whose effective coverage (plus `max(payment_grace_days, 1)` days for `renewing` periods) ended within the last 7 days, skipping contracts superseded by another contract ending on the same day or later and skipping contracts that already have a `SubscriptionExpired` event at or after `ended_on` (preventing duplicate events after refunds move end dates backward).
   - A renewing contract waits at least one day because its coverage ends on the day of the next payment, and that payment may be confirmed during the day. With a grace of 0 the event would be written for customers who pay on time. Access rules do not change, only the event waits.
   - **Documented exception:** unlike the general rule against emitting events without consumers, `SubscriptionExpired` v1 is intentionally implemented now with no consumer, suspension or message yet, as requested for this stage.

## Consequences

- Menus with no profile options keep identical HTML bytes across releases.
- Deploys can restyle pending-draft menus and recover missing `published/` files from `menu-published/` without leaking drafts or rolling back when a single menu or Delivery storefront is corrupted.
- The first deploy after enabling snapshots still leaves previously pending drafts skipped until their owners publish once.
- One Connect batch import (`POST /api/v1/catalog/imports`) writes one `product.created` row with the number of new products, and one row for each price or availability that changed. A full data export (ADR-034) writes one `data.exported` row.
- Future modules extending `Operation::ALL` (69), `EventType::ALL` (36) or full-database export tests should include `audit.view`, `SubscriptionExpired` and the three new tables (`public_menu_profiles`, `menu_publication_snapshots`, `establishment_audit_entries`).
