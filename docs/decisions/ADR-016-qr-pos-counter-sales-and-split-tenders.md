# ADR-016: QR POS Counter Sales, Split Tenders, and Open Decisions

- **Status:** Accepted
- **Date:** 2026-12-25
- **Phase:** 10 (QR POS)

## Context

QR POS registers front-counter sales as Commerce Core `orders` (`channel = 'counter'`, `fulfillment = 'in_venue'`), tracks drawer sessions and append-only movements, prints non-fiscal receipts and tickets, and manages basic stock.

Commerce Core's `order_payments` table enforces a unique live row per order (`uq_order_live_offline_payment`) with `CHECK (requested_method IN ('cash', 'card_on_delivery', 'pix_on_delivery'))`, immutable terms triggers, and a refund-sum trigger tied to `payment_refunds`. Existing modules (Delivery, Tables, Loyalty, payment compensation) rely on `order_payments::current()` returning a single live row per order.

`docs/modules/POS.md` also left four authorization decisions open: refunds of completed sales, discount approval above a threshold, stock adjustments, and reopening a counted session.

## Decisions

### 1. Split tenders via subordinate `pos_sale_tenders` (no `order_payments` rebuild)

We do **not** drop `uq_order_live_offline_payment` or rebuild `order_payments` / `PaymentConfirmed.v1.json`. Rebuilding a triggered SQLite table would weaken expand-contract rollback safety (ADR-010) and ripple across Delivery, Tables, Loyalty, and parallel module branches.

Instead:
- Every counter sale creates **one** Commerce Core `orders` row (`channel = 'counter'`) via `application::commerce::order_creation::insert_priced_order` and **one** Commerce Core `order_payments` row for `order.total_centavos` via `application::commerce::payments::create_pending_in`.
- Confirmation, cancellation, and refund transitions execute against `order_payments` and `payment_refunds`, emitting `PaymentConfirmed` and `PaymentRefunded` once per payment / refund through the shared `order_payment` state machine.
- For split tenders (cash with change, Pix, external card terminal), `pos_sale_tenders` records the immutable breakdown linked by composite FK to `order_payments(establishment_id, id)`. The server enforces `sum(tenders.amount_centavos) == order.total_centavos` inside the same `BEGIN IMMEDIATE` transaction (or zero tender rows for an approved 100% discount with `total_centavos == 0`).
- `pos_sale_tenders` has **no** state machine and **no** independent status: it is a tender breakdown subordinate to `order_payments`, not a second payment ledger.
- The single `order_payments` method uses the largest tender leg (ties broken `cash > pix > card`), mapped to `cash`, `pix_on_delivery`, or `card_on_delivery`.
- `pos_sale_tender_refunds` records the per-method allocation of each refund made at the counter, so a cash refund posts a `cash_refund` movement and Pix or card refunds never touch the drawer. A refund first uses tenders of its own method. The rest is stored without a tender, because money may go back by a method the sale did not receive.

### 2. Draft catalog snapshots for standalone operation

Counter sales use `catalog_channel = 'counter'` in `catalog_snapshots`. Inside `register_sale`, the server hashes the establishment's current **draft** menu (via `catalog_snapshots::ensure_current_in`) and inserts a new `'counter'` snapshot only when the hash changes. Published menus (`establishments.is_published`, `'storefront'`, `'table'`) are never touched, so QR POS works standalone without requiring menu publication while preserving immutable historical order lines.

### 3. Closed open authorization decisions

All four decisions are implemented in `domain::entitlements::Operation` and `contracts/entitlements/authorization-rules.json`:
- `pos.sale.refund`: roles `owner`, `manager`; capability `null`; `after_expiry: allow` (matches `delivery.order.refund`).
- `pos.discount.approve`: roles `owner`, `manager`; capability `null`; `after_expiry: allow`. Enforced against `pos_settings.discount_approval_threshold_bps` on the server. When a `cashier` exceeds the threshold (or makes a 100% discount), server-side Argon2id re-authentication of an `owner` or `manager` belonging to the same establishment is required. An approver who signed up with Google has no password to check. *(Amended by [ADR-033](ADR-033-pos-pin-switch-and-offline-sales.md): operators may quick-switch at the counter by 4–6 digit PIN, which never raises permission; approvals still require e-mail and password whenever operating by PIN, and Google-only approvers still act from their own login.)*
- `pos.stock.adjust`: roles `owner`, `manager`; capability `pos.sale.create`; `after_expiry: deny`.
- `pos.cash_session.reopen`: roles `owner`, `manager`; capability `null`; `after_expiry: allow`. Allowed only for `counting -> open`; a SQLite trigger also forbids leaving `closed`.

### 4. Non-fiscal receipts and closing reports

Receipts and closing reports are strictly non-fiscal across all locales (`"Documento sem valor fiscal"`, `"Non-fiscal document"`, `"Documento sin valor fiscal"`). No CPF field, fiscal key, SEFAZ QR code, or claim of fiscal issuance is stored or rendered.

### 5. Lifecycle and gating

QR POS shipped in `development` and moved to `internal_preview` on 2026-12-26. `application::pos::access` denies all POS operations (including `after_expiry: allow` helpers) whenever `Capability::PosSaleCreate` has `GrantPolicy::Never`.

### 6. Refunds, cancellation, and which drawer pays

- The payment sets the limit, not the tenders. A cancellation returns `amount_centavos - refunded_centavos` of the payment, spread over the tenders in the order they were taken, so an earlier refund by another method is never paid twice.
- Only a `completed` sale is refunded. A sale in progress is cancelled, which also reverses stock and issues the cancellation receipt. The refund form sends the payment version it displayed, so a repeated submission conflicts instead of refunding again.
- A refund belongs to the session the operator named, or the session of the sale while it is `open`, or the operator's own `open` session. There is no fallback to the register of someone else: when the session of the sale is no longer open, the refund and cancel forms list the open sessions of the establishment and the server checks the one that was named (same establishment, `open`, holds the amount). The rule is the same for every method and every part of a cancellation: the shift that gave the money back shows it, and the totals of a closed session never change.
- Cash requires such a session and an active POS profile of the operator, which the movement carries. Pix and card need neither; without a session they are listed as unattributed in the next closing report, as table bills are. Their total in a session can be negative, and so can their count.
- A sale cancelled in its own session is neither a sale nor a refund of the closing report, so sales less refunds always add up to the net of the methods.
- Withdrawals, refunds, and cancellations share one check under the write lock: cash leaving a drawer never exceeds its expected amount. A drawer that cannot pay receives a supply first, or the refund uses another method.

### 7. `PosSaleRegistered` carries the split

The event has `tenders`, a list of `method` and `amount_centavos` with the method names of `PaymentConfirmed`. It holds what each method settled, without the cash handed over or the change, and adds up to `total_centavos`. A free sale has an empty list. Consumers can split a sale by method without reading POS tables. No version 1 event was emitted in production before this field, so the version stays at 1.

### 8. Table bills and event receipts

`pos.table_bill_closed` attributes a closed table bill to the `open` session of whoever settled it, if that session already existed when the bill was closed. A drawer in `counting` or `closed` takes no movement, so the bill ends as unattributed and appears in the next closing report instead of failing until it becomes a dead letter. Every bill is attributed once the module can be granted, also where only QR Tables is used, so that late payments and refunds find it. The first report of an establishment therefore starts at its first session and lists nothing older. For the same reason, what was recorded before a session opened is listed only for the days on which the establishment held the module, so a report after a pause does not list the pause. The days come from the coverage periods, with a revoked grant counted until the day it was revoked. Idempotency comes from the dispatcher receipts (`event_consumer_receipts`) and from one attribution per table session. POS has no receipt table of its own.

`pos.payment_refunded` takes later refunds of those bills out of a drawer, with the rule of section 6. The consumers advance independently, so any of them may see an event first: the attribution stores the net amounts and marks the refunds already inside them in `pos_table_bill_refunds`, and the refund consumer skips a refund that is marked or whose bill is not attributed yet. The money is already with the customer when the event arrives, so a refund that no drawer can take is recorded without one instead of failing.

`pos.payment_confirmed` takes the payments confirmed after the attribution, when a bill was closed with a pending balance. The money is in the drawer of whoever confirmed it, so it enters the session that person had open at the time, or none, and then the next closing report lists it. `pos_table_bill_payments` has one row per payment: a trigger writes the ones an attribution counts together with the attribution, and the consumer writes the others, so each payment counts once in any order of events. The trigger also covers bills attributed by an earlier binary after a rollback, and the migration marks those attributed before it, because a new consumer reads the event history from the start. A late payment is recorded net of the refunds made until then, and the refund consumer skips a refund whose payment is not recorded yet.

### 9. History survives people

`pos_operators.account_id` and both approver columns are `ON DELETE RESTRICT`. References to operators, registers, and sessions have no delete action, except that session transitions belong to their session. The append-only triggers refuse deletes while the establishment exists, so only deleting the establishment removes POS data.

### 10. Typed values

Forms take reais and percentages, parsed once at the edge into integer centavos and basis points. Every typed amount is limited to 99999999 centavos, the limit of a product price, and every stock quantity to 1000000 units; the migration repeats both. Amounts that events bring are not limited by those checks, because refusing them would turn a valid bill into a dead letter. Supplies, withdrawals and typed stock movements carry an idempotency key like sales. A key answers only for the content it was first used with: other content is refused instead of returning the first result, so nobody takes an item added later for recorded. A sale keeps a hash of its request for that, without who approved it, because a retry may come without the password.

## Consequences

- Zero destructive migrations; all existing Commerce Core, Delivery, Tables, Kitchen, Fleet, and Loyalty invariants remain untouched.
- Cash drawer reconciliation derives strictly from immutable `pos_cash_movements` rows (`opening_float + supplies - withdrawals + cash_gross - cash_change - cash_refunds`), guarded by SQLite triggers requiring an `open` session.
- A future fiscal domain can consume `OrderCreated` / `OrderCompleted` / `PosSaleRegistered` and line-level discounts in `pos_sale_line_discounts` without changing POS tables.
