# ADR-019 — Multi-unit management

- **Status** Accepted (implementation in QR Core)
- **Date** 2026-12-25
- **Related docs** [MULTI_TENANCY.md](../architecture/MULTI_TENANCY.md), [DATABASE.md](../architecture/DATABASE.md), [HTTP.md](../architecture/HTTP.md)

## Context

Restaurant groups and owners operating more than one branch previously had only a single effective establishment per account because `find_membership_for_account` always returned the first membership. Phase 12 enables one account that belongs to multiple establishments to switch units, view a consolidated read-only overview, explicitly add another unit, and explicitly copy a menu from one owned unit to another.

No new commercial offer, bundle, or price is introduced: subscriptions and entitlements remain strictly per establishment.

## Decision

1. **Server-side active unit in SQLite**:
   - Migration `20261225000035_multi_unit.sql` adds the idempotent `STRICT` table `session_active_units (session_id PRIMARY KEY, establishment_id, updated_at)` with `ON DELETE CASCADE` to both `sessions` and `establishments`.
   - Using a dedicated table avoids non-idempotent `ALTER TABLE sessions` changes and remains fully rollback-tolerant (ADR-010).
   - `TenantContext` calls `application::units::active_unit`, which validates the session's selected unit against `establishment_members` and `establishment_member_roles` on every request.
   - If the session has no active unit, `find_membership_for_account` picks the first membership, as before, and the session records it. Single-unit accounts and existing sessions keep working identically.
   - **Pages of another unit cannot submit.** Forms carry no tenant id, so a tab opened on unit A would otherwise write to unit B after a switch. Every change of the active unit (switch, creation, lost membership) rotates `sessions.csrf_token` in the same transaction: forms rendered before it answer `403`.
   - If the account left the recorded unit, the request does not run on another unit. The record is dropped, the token is rotated and the browser goes to `/dashboard/units` with a message (`303`).
   - The MCP consent page and the affiliate page name the active unit; the MCP grant goes to that unit.
   - Browser-supplied tenant IDs are never trusted outside `POST /dashboard/units/switch`, which verifies membership inside `BEGIN IMMEDIATE` and rejects non-members with `403`.
2. **Consolidated read-only overview (`GET /dashboard/units`)**:
   - Lists only establishments where the signed-in account holds a membership, showing role, publish status, version, category count, and product count.
   - No cross-tenant edits or billing aggregations happen on this screen.
3. **Explicit creation of additional units (`POST /dashboard/units`)**:
   - `create_establishment_with_member` keeps the session token of a first sign-up so `/onboarding` remains idempotent for single-unit accounts.
   - Creating an additional unit requires the account to already hold an `owner` membership on at least one establishment (checked inside `BEGIN IMMEDIATE`), preventing managers or operational staff from creating owner units.
   - An account owns at most 20 units (counted in the same transaction): there is no unit deletion and every unit keeps a globally unique slug. Creation and menu copy share a limit of 10 requests per minute per account.
   - Billing and affiliate attribution are not copied onto the new unit; each establishment subscribes independently.
4. **Explicit menu copy (`POST /dashboard/units/copy-menu`)**:
   - Runs inside a single `BEGIN IMMEDIATE` transaction.
   - Rejects identical source/target IDs (`422`) and verifies `is_establishment_owner` on *both* source and target establishments (`403` otherwise).
   - Copies categories, products, product variations, add-on groups, add-on options, and product-group links with freshly generated UUIDs and appends them after existing target positions (non-destructive).
   - Sets `image_asset_id = NULL` on copied products so two establishments never share `media_assets` rows or filesystem paths (preserving WHITE_LABEL.md §7 isolation).
   - Refused (`units.error.copy_too_large`) when the target would hold more than 5 000 menu rows (categories, products, variations, add-on groups, options and links). A copy appends, so repeated copies would otherwise grow exponentially and hold the only SQLite write lock for seconds.
   - The form carries a one-time key, stored in `unit_menu_copies` for one day in the copy transaction. Submitting the same form twice copies once and reports success both times.
   - Sets `has_unpublished_changes = 1` on the target unit and never copies orders, customers, media files, billing records, or published snapshots.

## Release gates

- `tests/multi_unit.rs` passes: single-unit parity, multi-unit switching via server session, refusal of forms rendered for another unit, lost membership, rejection of switching to a foreign establishment, explicit additional-unit creation (refused for managers, capped, rate limited), menu copy with fresh IDs and `image_asset_id = NULL` (refused if owner lacks ownership of either side, bounded, once per form), consolidated read-only overview isolation, and CSRF enforcement on all POST endpoints.
- Existing `tests/auth_and_isolation.rs` and `tests/e2e_flow.rs` remain green.

## Consequences

- Single-unit accounts experience zero behavioral change.
- Multi-unit accounts get safe server-validated switching, clear visibility across branches, and isolated menu duplication without sharing assets or billing state.
