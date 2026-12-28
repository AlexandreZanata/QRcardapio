# ADR-020 — Ephemeral courier location (QR Fleet option)

- **Status** Accepted (option of QR Fleet, `internal_preview`)
- **Date** 2026-12-25
- **Related contracts** [fleet.json](../../contracts/modules/fleet.json)
- **Related docs** [FLEET.md](../modules/FLEET.md), [SECURITY.md](../security/SECURITY.md)

## Context

Phase 12 defines an optional, privacy-minimized location sharing feature for QR Fleet couriers. Unlike third-party live GPS tracking platforms, QR Cardápio must enforce strict LGPD data minimization:

- Opt-in per courier (off by default).
- Foreground only, only while a delivery is actively assigned (`assigned` or `picked_up`) to that courier.
- Only the last position (no trail/history).
- Deleted when the delivery ends or after a short expiry.
- Never enters events, logs, exports, or backups on purpose.
- Browser `Permissions-Policy` allows `geolocation` only on `/courier`.
- Visible only to `owner` and `manager` of the same establishment.
- Coordinates represented as integer microdegrees, never floats.

## Decision

1. **Consent in SQLite, coordinates strictly in memory**:
   - Migration `20261225000036_courier_location.sql` creates only `fleet_courier_location_consents (establishment_id, courier_id, opted_in, updated_at)` (`STRICT`, composite FK to `fleet_couriers`, `ON DELETE CASCADE`). No coordinate column exists in SQLite.
   - Ephemeral coordinates live solely in a bounded in-memory `CourierLocationStore` on `AppState` (capped at 5 000 entries, 300 s TTL).
   - Keeping coordinates out of SQLite guarantees they never enter WAL files, `VACUUM INTO` backups (`scripts/backup.sh` / `qrcardapio db backup`), `domain_events`, `customer_privacy::export`, `delivery_exports`, or structured logs. A server restart clears all in-memory positions naturally.
2. **Integer microdegrees domain type**:
   - `CourierCoordinates` stores `latitude_e6: i32` (`-90_000_000..=90_000_000`), `longitude_e6: i32` (`-180_000_000..=180_000_000`), and `accuracy_m: u32` (`0..=50_000`).
   - Handlers accept integer fields (`latitude_e6`, `longitude_e6`, `accuracy_m`). The browser script (`static/js/fleet-courier.js`) converts the Geolocation API reading with `Math.round(deg * 1_000_000)` only while `document.visibilityState === "visible"` and pauses when hidden. It stops reading the position until the page is reloaded when the server answers `404` (no assigned delivery) or `403`, when the session ended, or when the browser denies permission, and says so on the page.
3. **Strict lifecycle and cleanup**:
   - `POST /courier/location` requires `MemberRole::Courier`, CSRF, rate limit (30/min per account), `opted_in = 1`, and at least one delivery currently assigned to that courier in `assigned` or `picked_up` state inside the same establishment. The browser does not name a delivery: the server stores the position for every delivery the courier holds now, so a page left open by a previous courier cannot touch the entry of the new one.
   - Transitioning a delivery to `pending`, `delivered`, `failed`, `returned`, or `cancelled` via `board` or `courier` handlers immediately removes the entry from `CourierLocationStore`.
   - Opting out via `POST /courier/location/consent` immediately removes all cached positions for that courier.
   - Reads (`GET /dashboard/fleet`, `GET /dashboard/fleet/locations`) prune expired entries and cross-check active assigned deliveries and opt-in flags in SQLite so background cancellations (such as `OrderCancelled`) evict stale entries immediately.
   - A sweep every 60 s removes expired entries and those whose delivery ended, whose courier opted out or was deactivated, including changes made by outbox consumers, without anybody reading the board.
4. **Scoped `Permissions-Policy`**:
   - `security_headers_middleware` emits `camera=(), microphone=(), geolocation=(self)` exclusively for exact path `/courier`; every other route (including `/dashboard/fleet`, `/c/{slug}`, and `/courier/manifest.webmanifest`) keeps `geolocation=()`.
   - **The reverse proxy must not overwrite this header.** `Caddyfile` and `deploy/vps/qrcardapio.caddy.example` set `geolocation=()` for every path except `/courier`, and production does the same since 2026-12-28. A host with an older file blocks the feature until the change in the runbook is applied (fails closed).
5. **Visibility**:
   - Visible only to `owner` and `manager` of the establishment via `/dashboard/fleet` and `GET /dashboard/fleet/locations` (both `Cache-Control: no-store`). No consumer-facing tracking link exposes courier coordinates.

## Release gates

- `tests/courier_location.rs` passes: opt-in required, integer microdegree bounds, refused when no active assigned delivery or wrong courier or foreign tenant, cleared on delivery completion/unassign/opt-out, TTL expiry, CSRF, `permissions-policy` allows geolocation only on `/courier`, visible to owner/manager and denied to courier/foreign tenant, zero events emitted, and SQLite schema/backup contains zero coordinate columns or rows.
- `docs/modules/FLEET.md` and `docs/security/SECURITY.md` privacy sections updated.

## Open gate

- Apply and check the proxy change of the runbook (section "Ephemeral courier location"). Until then the courier page reports that the location could not be read, and no position is sent.

## Consequences

- Zero risk of leaking location history into database backups, WAL segments, exports, or outbox logs.
- Single-VPS in-memory state matches the architecture constraint (horizontal scaling is deferred under ADR-021).
- If the establishment requires historical route audits in the future, that must be designed as a separate, legally reviewed feature.
