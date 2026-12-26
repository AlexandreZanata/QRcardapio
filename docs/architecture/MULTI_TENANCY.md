# Multi-Tenancy, Roles and Isolation

Status: tenant isolation, owner/manager roles, platform admin and operational suspension are **implemented and tested**. Other roles are **planned** contracts.

## Tenant resolution

- `TenantContext` (`src/http/middleware/auth.rs`) loads the signed-in account's establishment **and its member role** from `establishment_members` in one query (`find_membership_for_account`). The browser never supplies a tenant id.
- Every tenant query filters `AND establishment_id = ?` and cross-checks foreign keys (`category_id`, `image_asset_id`) against the same establishment.
- New commercial tables carry `establishment_id` and, where a parent exists, a tenant-consistent composite foreign key: `commercial_contracts (billing_reference, environment, establishment_id) → billing_checkouts (reference, environment, establishment_id)`.
- MCP grants reference `(establishment_id, account_id)` in `establishment_members`; writes require an owner.

### Multiple establishments per account (implemented, ADR-019)

The active establishment is stored server-side in `session_active_units (session_id, establishment_id, updated_at)` and validated against `establishment_members` and `establishment_member_roles` on every request via `application::units::active_unit`. If unset, the first membership is used and recorded, so single-unit accounts work identically. If membership was revoked, the request is not executed and the browser goes to `/dashboard/units`. Every change of the active unit rotates the session CSRF token, so a page rendered for another unit cannot submit. Switching is a CSRF-protected `POST /dashboard/units/switch` that only accepts establishments where the account is a member. Creating additional units (`POST /dashboard/units`) and copying menus (`POST /dashboard/units/copy-menu`) require explicit owner checks on the affected establishments inside `BEGIN IMMEDIATE` and are capped and rate limited; copied products clear `image_asset_id`. URL or form parameters never select a tenant without server verification. Billing stays per establishment.

## Roles

| Role | Scope | Status | Notes |
|---|---|---|---|
| Platform admin | platform | Implemented | `accounts.role = 'admin'`; `/admin/*`, operator CLI. |
| Owner | establishment | Implemented | All establishment operations, billing management, MCP write, managing every role except `owner`. |
| Manager | establishment | Implemented | Menu editing and publishing, billing view, managing staff roles (`cashier`, `waiter`, `kitchen_operator`, `courier`); never billing management or managing owners/managers. |
| Cashier, waiter, kitchen operator, courier | establishment | Implemented | Stored in `establishment_member_roles` and joined via single-use invitation links ([ADR-022](../decisions/ADR-022-team-invitations.md)). |
| Consumer | storefront / table session | Planned | Guest by default; never a member. |
| Integration credential | establishment | Planned (QR Connect) | Hashed, scoped, revocable. |
| System | platform | Planned | Outbox consumers acting for one establishment. |

Role → operation mapping: `contracts/entitlements/authorization-rules.json` (implemented rows are enforced by `domain::entitlements::Operation`).

## Isolation guarantees and tests

| Threat | Control | Test |
|---|---|---|
| Cross-tenant reads/writes (IDOR) | `TenantContext`, `establishment_id` filters, composite FKs | `tests/auth_and_isolation.rs`, `tests/entitlements.rs` |
| Entitlement leakage | Coverage and grants filtered by establishment and environment | `tests/entitlements.rs` (`chargebacks_*`, `grants_*`) |
| Client price manipulation | Only offer codes and cycles are accepted; quotes are server-side | `tests/entitlements.rs` (`subscription_page_*`), `tests/commercial_engine.rs` |
| Privilege escalation | `Operation::roles`; manager cannot manage billing; non-admin cannot run operator commands | `tests/entitlements.rs` |
| Unauthenticated webhooks | Separate `asaas-access-token`, constant-time compare | `tests/billing.rs` |
| Financial data exposure | Billing page shows statuses and dates only; card and payer data stay at Asaas; events carry no personal data | `tests/commercial_contracts.rs` |

## LGPD

- Personal data today: account emails, Google subject, affiliate PIX keys, masked emails in the partner portal.
- Planned (Commerce Core): consumer records scoped to one establishment, export (JSON) and erasure that anonymizes personal fields while keeping orders, payments and fiscal-relevant records for their legal retention period.
- Never store raw card data; never store financial credentials in plain text (Asaas keys live in the environment; per-establishment commerce credentials will be encrypted at rest with a key outside the database).
