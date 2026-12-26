# ADR-022 — Team page and invitations by link

- **Status** Accepted (QR Core)
- **Date** 2026-12-26
- **Related docs** [MULTI_TENANCY.md](../architecture/MULTI_TENANCY.md), [ENTITLEMENT_ENGINE.md](../architecture/ENTITLEMENT_ENGINE.md), [EVENT_CONTRACTS.md](../architecture/EVENT_CONTRACTS.md), [DATABASE.md](../architecture/DATABASE.md), [HTTP.md](../architecture/HTTP.md), [SECURITY.md](../security/SECURITY.md)

## Context

Previously, owners added waiters, cashiers, kitchen operators, and couriers by typing the e-mail of an existing account on module-specific forms (`/dashboard/tables/staff`, `/dashboard/kitchen/staff`, and the courier creation form in QR Fleet). That leaked whether an e-mail had an account, gave the invited person no consent step, prevented inviting managers, and split team administration across three pages. The project has no outbound e-mail sender.

## Decision

1. **One team page in QR Core (`/dashboard/team`)**:
   - Lists `owner` and `manager` rows from `establishment_members` and `cashier`, `waiter`, `kitchen_operator`, and `courier` rows from `establishment_member_roles` (with role, since-when, and linked courier profile when present), plus pending invitations.
   - Guarded by two new QR Core operations in `domain::entitlements::Operation` and `contracts/entitlements/authorization-rules.json`: `members.view` and `members.manage` (roles: `owner`, `manager`; no capability; `after_expiry: allow`).
   - Owners manage every role except `owner`. Managers invite, change, and remove only `cashier`, `waiter`, `kitchen_operator`, and `courier`. Nobody modifies or removes their own membership or an `owner`. There is no invitation for `owner`.
   - Navigation link in `templates/layouts/dashboard.html` next to `/dashboard/units`, shown when `page.can_manage_team` is set (`owner` and `manager` only).

2. **Single-use hashed invitation links (`member_invitations`)**:
   - Migration `20261226000038_member_invitations.sql` adds the idempotent `STRICT` table `member_invitations` (cascading on establishment delete, composite FK `(courier_id, establishment_id)` to `fleet_couriers`, `CHECK ((role = 'courier') = (courier_id IS NOT NULL))`).
   - Each invitation carries a 32-byte CSPRNG URL-safe token (`generate_token_32`). Only its SHA-256 hex digest is stored. It expires in 7 days, works once, and can be revoked (`POST /dashboard/team/invitations/{id}/revoke`).
   - On creation (`POST /dashboard/team/invitations`), the response renders the link once with a copy button and a WhatsApp share URL (`https://wa.me/?text=`, opened only by the owner's click). Refreshing `GET /dashboard/team` never shows the raw token again; it is never placed in URLs, flash cookies, logs, or events.
   - Limits: at most 30 pending invitations per establishment (checked inside `BEGIN IMMEDIATE`), 10 creations/min per establishment (`team_invite_create_est`), and 10 acceptance attempts/min per IP (`team_invite_accept_ip`).
   - Invitations accepted, revoked, or expired for more than 30 days are purged by the hourly maintenance task in `src/main.rs`.

3. **Public invitation page and safe auth return (`/invite/{token}`)**:
   - Sends `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, `X-Robots-Tag: noindex, nofollow`, and `<meta name="robots" content="noindex, nofollow">`. `/invite/` is disallowed in `robots.txt`.
   - Unknown, malformed, used, revoked, and expired tokens return the exact same neutral `404` page without revealing why.
   - Signed-out visitors see buttons to `/login?invite={token}` and `/register?invite={token}`. Only strict 43-character base64url tokens are accepted (never arbitrary return URLs). A new account coming from an invitation returns directly to `/invite/{token}` and is not sent to `/onboarding`.
   - For Google OAuth (`/auth/google/start?invite={token}`), the raw token lives only in an `HttpOnly`, `SameSite=Lax`, 10-minute cookie scoped to `/auth/google`, while the side table `google_oauth_flow_invitations` stores only its SHA-256 hash (`ON DELETE CASCADE` on `google_oauth_flows`).

4. **Atomic acceptance, role changes, and side effects**:
   - `POST /invite/{token}/accept` requires a session and CSRF token. Inside a single `BEGIN IMMEDIATE` transaction it re-checks that the invitation is unused, unrevoked, and unexpired; verifies the establishment is not `suspended_security`; enforces role downgrade rules (`owner` and `manager` cannot accept a lower role and leave the invitation usable; staff changing role emits `changed` and sees a warning before clicking; staff accepting `manager` deletes their `establishment_member_roles` row); links `fleet_couriers.account_id` for `courier` invitations (refusing if inactive or already linked); marks the invitation accepted; activates the establishment in `session_active_units` with CSRF rotation via `session_units::activate`; and appends `MemberRoleChanged` v1.
   - After accepting, the user redirects to the role's start page (`owner`/`manager`: `/dashboard`; `waiter`: `/dashboard/tables` if accessible; `cashier`: `/dashboard/pos` or `/dashboard/tables` if accessible; `kitchen_operator`: `/dashboard/kitchen` if accessible; `courier`: `/courier` if accessible; `/dashboard` otherwise, with no redirect loop).
   - Every write enforces at most one row per `(establishment_id, account_id)` across `establishment_members` and `establishment_member_roles`.
   - Removing a `manager` or changing a `manager` to a staff role deletes the `establishment_members` row, keeping `trg_connect_revoke_on_member_delete` (QR Connect credentials revoked) and the `ON DELETE CASCADE` foreign keys on `mcp_grants` and `mcp_codes`.
   - Removing a `courier` or changing them to a non-courier role sets `fleet_couriers.account_id = NULL` while preserving the courier profile, deliveries, and payout ledger. POS operator history stays intact.
   - `MemberRoleChanged` v1 carries `member_account_id`, `actor_account_id`, `action` (`joined`, `changed`, `removed`), and `role` (ids only, no email, label, or token).

5. **Removal of legacy e-mail forms**:
   - Removed `POST /dashboard/tables/staff`, `POST /dashboard/tables/staff/{account_id}/remove`, `POST /dashboard/kitchen/staff`, `POST /dashboard/kitchen/staff/{account_id}/remove`, their handlers/queries, and the `email` field of QR Fleet courier creation. Those pages now link to `/dashboard/team` (with the relevant role preselected, or an inline invite form for unlinked courier profiles).
   - Integration tests seed staff roles through the shared `assign_role_via_invite` helper in `tests/commercial/support.rs`.

6. **Access-log redaction**:
   - `TraceLayer` in `src/app.rs` logs `MatchedPath::as_str()` (`/invite/{token}`, `/invite/{token}/accept`, or `<unmatched>`), never raw tokens or query strings. Covered by `tests/http_tracing.rs`.

## Second-pass decisions (review fixes)

- **Role gates on QR Core routes**: every editor, category, product, settings/logo, OCR, menu preview, tenant media, and QR download route enforces `menu.draft.edit` (`owner`/`manager`, `after_expiry: allow`); billing read endpoints (`page`, `quote`, `pix.svg`, `boleto.pdf`) enforce `billing.view` (`owner`/`manager`, `after_expiry: allow`); tables board/session pages enforce `tables` board access. Multipart handlers check the role before reading the body. Staff roles receive `403` with the branded error page. Sidebar links and overview actions are filtered to what the role can open; `/dashboard` remains open to every role as the start-page fallback.
- **Actor re-check and invitation revocation**: `create_invitation`, `revoke_invitation`, `change_member_role`, and `remove_member` re-read the actor's live role inside `BEGIN IMMEDIATE`. Removing any member or demoting a `manager` revokes all pending invitations they created in the same transaction.
- **Courier unlink and `picked_up -> failed`**: `unlink_couriers_in` resets `fleet_courier_location_consents.opted_in = 0` before clearing `account_id`, so the next linked account must opt in again. `contracts/commerce/state-machines.json` allows `owner` and `manager` on `picked_up -> failed` (with required `incident_reason`) so deliveries left by a removed courier can be failed and returned/reassigned without crediting a fee. Migration `20261226000038` also clears legacy orphaned `fleet_couriers.account_id` links.
- **Onboarding and Google login**: `onboarding_page`, `create_establishment`, and `create_establishment_with_member` check `find_owned_establishment_for_account` (`member_role = 'owner'`), so manager-only and staff-only accounts can still create their own restaurant. The new unit becomes the active one inside the creation transaction, with a new CSRF token, only when the session could be showing another unit. A first sign-up keeps its token, so a repeated submit of the form is answered like the first one. The Google callback uses `find_membership_for_account` so returning staff are sent to `/dashboard`.
- **Invite UX and headers**: invite forms default to `waiter`, preserve validated `role` and `courier_id` on redirect after error, reject `courier_id` with non-courier roles, show the signed-in e-mail with a CSRF-protected `/logout` switch-account form, render `team.flash.registered` on invite sign-up, format dates in UTC-3 (supporting legacy SQLite timestamps), hide the copy button until clipboard support is detected, serve `GET /dashboard/team/invitations` as a redirect to `/dashboard/team`, and replace the missing `nav.home` key with `seo.home`.

## Consequences

- No e-mail delivery dependency is introduced; owners share one-time links by any channel.
- Account-existence probing via staff/courier forms is eliminated.
- Concurrent acceptance of the same invitation is serialized by `BEGIN IMMEDIATE`: only one account joins.
- Existing tests that used the deleted e-mail routes (`tests/tables.rs`, `tests/fleet.rs`) use `assign_role_via_invite`.
