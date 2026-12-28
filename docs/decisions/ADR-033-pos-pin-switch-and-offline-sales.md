# ADR-033: QR POS Operator Quick-Switch by PIN and Offline Sales Queue

- **Status:** Accepted
- **Date:** 2026-12-28
- **Phase:** 10 (QR POS — amends [ADR-016](ADR-016-qr-pos-counter-sales-and-split-tenders.md) section 3)

## Context

Shared front-counter terminals need two operational capabilities without changing QR POS's modular boundaries, non-fiscal scope, or `pos.sale.v1`/`pos.sale.v2` replay hashes:

1. Multiple operators switching quickly at one terminal so sales, cash movements, openings, and closings record the active person.
2. Continuing to register counter sales in an already-open counter tab when the internet drops, then sending them once each when connectivity returns.

This ADR amends section 3 of ADR-016, which previously stated there was no PIN.

## Decisions

### 1. Operator quick-switch by PIN (never login, never raises permission)

- Each operator creates or replaces their own 4–6 ASCII digit PIN while signed in with their own account (never while a switch row is active on that login session). Repeated digits and ±1 sequences are refused. Owners and managers can only clear another operator's PIN (which also clears any lockout and locks active switches for that operator).
- PIN hashes use Argon2id (`PasswordService`, outside any SQLite write transaction) with a per-account rate limit (`pos_pin_account`, 20/min) checked before hashing. Five wrong attempts lock the operator across every terminal for 15 minutes; the failure counter and `blocked` event are committed before returning the error.
- Slow guessing never reaches that lock, so each signed-in account also has 10 wrong PINs per operator and day (UTC-03:00, `pos_pin_daily_failures`). The tenth writes a `blocked` event and refuses that pair until the next day, even with the right PIN. Neither time within the day nor a right PIN typed by the operator resets it; a new PIN does, because the guesses were about the previous one. Other accounts keep switching to that operator, so nobody can lock a colleague out of every terminal for a day. Owners and managers see the signed-in account next to each event.
- Creating, replacing or clearing a PIN and deactivating an operator lock every terminal switched to that operator, in the same transaction. The row gets a new `switch_id` and an expired `last_used_at`, so an open form returns `409`, and a PIN created later never opens the terminal by itself.
- `lower_pos_role(signed_in_role, operator_role)` computes the effective role for POS authorization (`Owner > Manager > Cashier`; any non-POS role yields that non-POS role so no POS operation is permitted).
- **Ledger role vs effective role:** the Commerce Core order and payment ledgers verify `has_member_role(est, account, actor)` against the database. `application::pos::access::ledger_actor_in` reads the active account's exact DB role after the order is found, while `authorize_op` keeps gating permissions with the lower effective role.
- **Password approvals remain mandatory when switched:** `password_approval: true` disables self-approval on `RegisterSaleInput` and `RegisterMovementInput`, so discounts above the threshold, 100% discounts, and withdrawals above the threshold still require owner/manager e-mail and password even when an owner or manager is operating by PIN. Staff who signed up with Google have no password and must approve from their own login.
- **Sensitive role-gated actions (supervisor decision):** cancel, refund, reopen, stock, and settings with an owner or manager signed in *and* an owner or manager active by PIN proceed with the PIN alone, because the signed-in account can already perform them without re-authentication. The settings UI advises signing in shared terminals with a cashier account.
- **Bound form tokens:** POS forms carry `{csrf}.{switch_id}` during a switch and `{csrf}` otherwise (the layout logout form keeps `csrf_token`). A wrong CSRF returns `403 error.invalid_csrf`; a valid CSRF with a stale or mismatched switch returns `409 pos.error.operator_changed`. Switching does not rotate the session CSRF token.
- **Leaving POS ends the switch:** `pos_leave_middleware` clears `pos_active_operators` on real `GET` navigations to `/dashboard`, `/account`, `/onboarding`, or `/admin` outside `/dashboard/pos` (excluding `/dashboard/theme.css`, prefetches, polls, and script-initiated reloads of `/dashboard/fleet`). Sign-out cascades from `sessions`, and SQLite triggers on `session_active_units` clear the switch on unit change. Leaving POS gives back the dashboard of the signed-in account (accepted and documented).
- **Idle lock:** configurable from 5 to 60 minutes (default 10), enforced server-side on every request. When locked (idle, deactivated operator, cleared PIN, or removed POS role), `PosTerminal` never falls back to the signed-in account while the switch row exists; `/dashboard/pos` shows only the unlock dialog (closable, with an exit link to `/dashboard`) and the offline queue. `POST /dashboard/pos/operator/switch` authorizes `Operation::PosCashRegisterClose` (same counter roles, allowed after expiry) so a locked terminal can still unlock to count and close an open drawer after module expiry; creating a PIN keeps `Operation::PosSaleRegister` and registering sales still authorizes `Operation::PosSaleRegister`.

### 2. Offline counter sales queue (browser-open, no service worker)

- Reuses `POST /dashboard/pos/sales` with `Accept: application/json` (same `SaleForm`, rate limits, and `pos.sale.v1`/`pos.sale.v2` request hash). No second sale endpoint or parser is added.
- Fresh tokens, lock state, and open drawers come from `GET /dashboard/pos/sales/context`, which never touches `last_used_at` and is polled only while a sale waits or after an `offline` event.
- Browser storage uses one `localStorage` key per sale: `qrc:pos:1:{establishment_id}:{operator_id}:{idempotency_key}` (max 200 per establishment, ordered by monotonic `n` then `sold_at`). Unknown versions or corrupt entries are counted, warned about, and never deleted. Only an allow-list of field pairs in document order, integer total, and ISO timestamp are stored—never `_csrf`, approver credentials, `discount_reason`, names, documents, or e-mails.
- Sales with approver credentials, a discount reason, or self-approved above-threshold/100% discounts are never stored offline and require connectivity. Offline, above-threshold and 100% discounts are blocked for every role, as are refunds, cancellations, cash movements, opening, closing, and operator switching.
- While offline, the idle lock does not close the open tab (no PIN verifier is stored in the browser); on reconnection, the server returns `pos.error.pin_required` before flushing.
- Provisional receipts are built in memory only ("Comprovante provisório, não fiscal", no final number) and cannot be reprinted after closing the tab.
- Refused queued sales move to "Vendas para resolver" with options to resend to another open drawer (only after `pos.error.session_not_open`), reload into the form with the current price and empty tender fields (same idempotency key), or discard with a reason code and confirmation (`POST /dashboard/pos/sales/discard`, append-only).
- The server never accepts a discarded key again (`409 pos.error.sale_discarded`). The browser therefore gives the open form a new key and keeps what was typed, and a sale registered again without internet under a discarded key is sent under a new key instead of being dropped.
- Only a page rendered locked reloads by itself after an unlock. An unlocked page of a signed-in person without an operator profile also has an empty operator id and stays as it is.
- No service worker is registered for POS panel pages; the counter page must be open before connectivity fails.

### 3. Informational offline sale timestamps (`pos_offline_sales`)

Per supervisor decision, `pos_offline_sales` records `order_id`, `establishment_id`, `operator_id`, browser-reported `sold_at`, and server `received_at`. `sold_at` is informational only: it is excluded from `request_hash` and never affects money, stock, business date, or cash session. Values in the future or older than 72 hours before arrival are silently skipped without failing the sale. Receipts and session rows display "Vendida sem internet às HH:MM" in the establishment's time zone.

### 4. New tables, personal data, and export classification

Migration `migrations/20261227000049_pos_pin_and_offline_queue.sql` (expand-only, `STRICT`, no `ALTER TABLE`):

| Table | Personal data | `data.export` policy |
|---|---|---|
| `pos_operator_pins` | No customer data (staff PIN Argon2id secret hash and lockout counter) | **Excluded** (secret verifier) |
| `pos_pin_daily_failures` | No customer data (wrong PINs per signed-in account, operator and day; earlier days are deleted) | **Excluded** (security counter) |
| `pos_active_operators` | No customer data (ephemeral login session switch state) | **Excluded** (session state) |
| `pos_pin_settings` | No personal data (idle timeout setting in minutes) | **Exported** (`pin_settings`) |
| `pos_operator_events` | No customer data (staff operator id/code, account id `RESTRICT`, event kind, timestamp) | **Exported** (`operator_events`, operator code only) |
| `pos_discarded_sales` | No customer data (staff operator id/code, account id `RESTRICT`, drawer, total, reason code, timestamp) | **Exported** (`discarded_sales`, without `idempotency_key`) |
| `pos_offline_sales` | No customer data (order id, staff operator id/code, `sold_at`, `received_at`) | **Exported** (`offline_sales`) |

### 5. Known limits

- Table bills (`pos_table_bill_attributions`) still attach to the open drawer of the *signed-in account* that settled the bill (`pos_sessions::find_open_for_account_in`), not a PIN-switched operator.
- Rolling back to the previous binary ignores the new tables; bound `{csrf}.{switch_id}` tokens are refused with `403` until reload, and `opaqueredirect` responses keep queued sales intact for replay under the same idempotency key.
- No new operations, capabilities, prices, lifecycles, or domain events are added.
