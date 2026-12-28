# QR POS

> **Status: Internal preview (`internal_preview`) — not sellable.** Access needs an explicit operator grant. The endpoints, tables and flows below are implemented.

| Field | Value |
|---|---|
| Module code | `pos` (commercial name "QR POS") |
| Status | Internal preview — not sellable |
| Phase | 10 |
| Lifecycle | `internal_preview` (sale: `never`, grants: `explicit_grant_only`, per [module-lifecycle.json](../../contracts/commercial/module-lifecycle.json)) |
| Monthly price | R$ 69,90 (`monthly_price_centavos: 6990`, catalog version 1, effective 2026-11-24) |
| Bundles | `complete` (QR Complete) only |
| Affiliate eligible | Yes |
| Standalone | Yes (`requires_modules: []`) |
| Module contract | [contracts/modules/pos.json](../../contracts/modules/pos.json) |

Source of truth: [modules.json](../../contracts/commercial/modules.json), [capabilities.json](../../contracts/entitlements/capabilities.json), [authorization-rules.json](../../contracts/entitlements/authorization-rules.json), [registry.json](../../contracts/events/registry.json), [state-machines.json](../../contracts/commerce/state-machines.json). If this document and a contract disagree, the contract wins. Commercial context: [Module catalog](../business/MODULE_CATALOG.md). Event semantics: [Event contracts](../architecture/EVENT_CONTRACTS.md).

**Non-fiscal by design.** QR POS issues non-fiscal receipts only. It never issues, imitates or labels anything as NFC-e, SAT/CF-e, MFE or "cupom fiscal". Fiscal issuance is a separate future domain (section 5).

## 1. Commercial objective

Sell a browser-based front-counter module for registering counter sales, taking payments, running cash sessions with operational reconciliation, printing non-fiscal receipts and tickets, and keeping basic stock. It must run on any computer or tablet with a browser and a common thermal printer, with no local installation and no fiscal certificate.

## 2. Target audience

| Audience | Need |
|---|---|
| Snack bars, cafés, bakeries, ice cream and açaí shops | Fast counter sales with cash control. |
| Owners (`owner`) and managers (`manager`) | Open/close registers, approve discounts, cancellations and refunds, review differences. |
| Cashiers (`cashier`) | Register sales, take payments, record withdrawals and supplies, count the drawer. |
| Establishments with QR Tables | Settle table bills at the counter inside a cash session. |

Not targeted in this module: establishments that require fiscal documents at the counter until the fiscal domain exists; they must keep their fiscal system.

## 3. Problems solved

| Problem | How QR POS addresses it |
|---|---|
| Paper notes and calculator at the counter. | Product lookup from the shared catalog, integer-centavo totals, change calculation. |
| Cash drawer differences discovered days later. | Cash sessions with expected vs counted reconciliation at close. |
| Withdrawals and supplies untracked. | Immutable `CashMovement` records with operator and reason. |
| Counter sales invisible to other channels. | Sales are Commerce Core Orders (channel `counter`) visible to Kitchen, Loyalty, Analytics and Connect. |
| Stock-outs noticed only by customers. | Basic stock levels and movements with low-stock alerts. |

## 4. MVP scope

1. Operators bound to establishment members (`owner`, `manager`, `cashier`).
2. Cash registers and cash sessions: open with opening float (`pos.cash_register.open`), count and close with reconciliation (`pos.cash_register.close`, `cash_session` machine).
3. Counter sales as Commerce Core Orders with channel `counter` (`pos.sale.register`; no separate order engine).
4. Payments per sale: cash (with change), Pix and card on an external terminal confirmed manually by the operator, split across methods.
5. Withdrawals (sangria) and supplies (suprimento) while a session is `open` (`pos.cash_movement.register`).
6. Line and order discounts in integer centavos with a manager-approval threshold.
7. Cancellations (`pos.sale.cancel`) and refunds through the shared `order` and `order_payment` machines.
8. Non-fiscal receipts with per-establishment sequential numbers, reprint marking and cancellation receipt.
9. Ticket printing (pickup number or production ticket) through browser print CSS for 58 mm and 80 mm thermal printers.
10. Basic stock: stock items optionally linked to catalog products, append-only stock movements, low-stock alert.
11. Operational closing report per session (not a fiscal "Redução Z").
12. Half-and-half counter sales (ADR-029): `half_product_id` (`product:variation`) from the full catalog, `"pos.sale.v2"` replay hash only when a half is present (`"pos.sale.v1"` byte-identical otherwise), `pos.error.invalid_half`, and integer stock split (`q - q/2` first product, `q/2` second, zero skipped, merged by product).
13. Operator quick-switch by PIN (ADR-033): 4–6 digit personal PINs (no repeats/sequences), Argon2id hashing outside write transactions, 5-attempt / 15-minute cross-terminal lockout, 10 wrong PINs per signed-in account, operator and day, old terminals locked by a new or cleared PIN, idle lock (5–60 min, default 10), effective role capped at `lower_pos_role(signed_in, operator)`, bound `{csrf}.{switch_id}` POS form tokens, password approvals kept mandatory during switches, automatic switch clear on leaving POS / sign-out / unit change, and an append-only switch/lockout log in POS settings.
14. Offline counter sales queue (ADR-033): while the counter page stays open, sales without approver fields or discount reason persist in `localStorage` (`qrc:pos:1:{est}:{op}:{key}`, up to 200 per establishment), show an in-memory provisional receipt ("Comprovante provisório, não fiscal"), and replay sequentially via JSON `POST /dashboard/pos/sales` when connectivity returns (probing `GET /dashboard/pos/sales/context` only while sales wait or after an `offline` event). Refused sales enter "Vendas para resolver" with drawer reassignment, current-price re-registration, or audited discard (`POST /dashboard/pos/sales/discard`). Accepted offline timestamps (`<= 72h`, not future) are stored in `pos_offline_sales` as display metadata only.

## 5. Future scope

- **Fiscal domain (separate, not part of QR POS):** NFC-e, SAT/CF-e, MFE and any successor. It is subject to state (UF) legislation, SEFAZ homologation, A1 certificate custody, CSC tokens, contingency modes and specific integrations. It is not in `contracts/commercial/modules.json` and needs its own contract, ADR and legal review.
- Direct ESC/POS printing and cash drawer kick (requires a local agent).
- TEF / integrated card terminals and Pix with automatic confirmation (gateway webhooks).
- Recipes (ficha técnica), purchase orders, suppliers and stock costing (CMV). Full inventory remains out of scope per `AGENTS.md`.

## 6. Domain entities

| Entity | Owner | Purpose |
|---|---|---|
| `Operator` | POS | POS profile bound 1:1 to an `establishment_members` row; display code, active flag. No shared logins. |
| `CashRegister` | POS | A physical counter position (name, active flag). |
| `CashSession` | POS | One shift of one register: opening float, state, expected and counted totals, difference. |
| `CashMovement` | POS | Immutable drawer movement: opening float, withdrawal, supply, cash sale, cash refund. |
| `Sale (Order with channel counter)` | Commerce Core | The shared Order aggregate; POS links it to a session, operator and receipt. |
| `NonFiscalReceipt` | POS | Immutable receipt snapshot with sequential number and non-fiscal label. |
| `StockItem` | POS | Countable item, optional link to a catalog product of the same establishment. |
| `StockMovement` | POS | Append-only quantity change (entry, sale, sale reversal, adjustment, loss). |

## 7. Responsibilities

POS **owns**: operators, registers, cash sessions, cash movements, the sale-to-session link, receipts, stock items and stock movements, counter UI and printing layouts.

POS **delegates to Commerce Core**: order creation, order lines, order totals, order transitions, payments, refunds and their events. POS must not create its own order or payment ledger; `pos_sale_tenders` only details how the single Commerce Core payment was split.

POS **reads, never writes**: the QR Core catalog (categories, products, `price_centavos`, availability).

POS **never**: issues fiscal documents, stores card data, talks to card terminals in MVP, or changes the published menu.

## 8. Invariants

1. Money is `i64` integer centavos; totals, discounts, change and differences use checked integer arithmetic; percentage discounts are basis points rounded half-up per line.
2. Every POS row has `establishment_id`; `cash_register_id`, `operator_id`, `order_id`, `product_id` are cross-verified to the same `establishment_id`.
3. At most one non-`closed` cash session per register (partial unique index).
4. Cash movements are immutable and can be created only while the session is `open`; corrections are new compensating movements.
5. Expected cash = opening float + supplies − withdrawals + cash received − change given − cash refunds, all within the session.
6. A sale belongs to exactly one session and one operator; registering a sale requires an `open` session. A refund belongs to the session open where it was made, whatever the method, so the totals of a closed session never change.
7. Confirmed payments of a sale never exceed its total; `sum(refunds) <= confirmed amount` (order_payment invariant).
8. Receipt numbers are unique and monotonic per establishment; a receipt is never edited; reprints are marked as copies.
9. Every receipt and ticket carries the non-fiscal label in the active locale (`pt-BR`, `en`, `es`).
10. Stock balance equals the sum of its movements; the cached balance is updated in the same transaction as the movement.
11. No typed amount exceeds 99999999 centavos and no stock quantity exceeds 1000000 units (`domain::pos::amounts`, repeated by the checks of the migration), so the sums of a session never overflow and it can always be closed.

## 9. Business rules

| Topic | Rule |
|---|---|
| Amounts | Typed in reais (`12`, `12,50`, `1.250,00`) and in percent for discounts, and stored as integer centavos and basis points. Text that is not clearly an amount is refused. |
| Opening | `pos.cash_register.open`. Opening float ≥ 0 centavos; emits `CashRegisterOpened` at creation. |
| Sale | `pos.sale.register`. Lines from the catalog with price snapshot; total must be > 0 unless an approved 100% discount. Idempotency key per submission: the same content returns the first sale, and other content (session, lines, discounts, tenders, handover) is refused, as in movements and stock. The form ignores a second click for three seconds only, so it still works after a slow submission is stopped. A product is offered with its variations and add-ons, one unit of each chosen option; one whose required group has too few available options is not offered. |
| Discount | Cannot exceed the line or order total; above the establishment threshold requires `owner`/`manager` approval recorded on the order. |
| Approval | A `cashier` gives the e-mail and password of an `owner` or `manager` of the establishment. An approver who signed up with Google has no password: the answer says so, and they do the operation from their own login. Any other e-mail gets the answer of a wrong password. |
| Payment | Cash records tendered amount and change; Pix and external-card payments are confirmed by the operator (`pending → confirmed`, actors include `cashier`, `owner`, `manager`). Online gateway confirmation is not in MVP. |
| Withdrawal | `pos.cash_movement.register`. Cannot exceed the expected cash of the drawer, a limit shared with cash refunds and cancellations; reason required; above threshold requires `owner`/`manager`. Idempotency key per submission. |
| Supply | `pos.cash_movement.register`. Positive amount; reason required. Idempotency key per submission. |
| Cancellation | `pos.sale.cancel` (`owner`/`manager`). Uses the shared `order` machine; `accepted`/`preparing`/`ready` → `cancelled`, with the compensations contracted per source state (refund confirmed payments, cancel kitchen tickets, cancel pending deliveries). The refund is what the payment still holds, spread over the tenders, and follows the session rule of a refund. A `completed` order cannot be cancelled; it is refunded. |
| Refund | `pos.sale.refund` (`owner`/`manager`), only for a `completed` sale and up to the balance of its payment. It belongs to the named session, the open session of the sale, or the operator's own open session, never the register of someone else unless it was named. On the page of a session that is no longer open, the refund and cancel forms list the open sessions of the establishment to choose from. Cash requires one of them and never exceeds its expected cash, and creates a cash movement under the operator's own profile. A Pix or card refund with no open session is listed as unattributed in the next closing report. The form carries the payment version, so a repeated submission does not refund twice. |
| Counting | `open → counting` freezes sales and movements; counted amounts entered per method. The fields start blank and a blank one is refused. Pix and card totals are net of refunds and may be negative. |
| Closing | `pos.cash_register.close`. `counting → closed` stores expected, counted and difference; emits `CashRegisterClosed`. Differences are recorded, never auto-corrected. |
| Reopen | `counting → open` only by `owner`/`manager`. |
| Stock | Sale creates `sale` movements; cancellation creates `sale reversal`. Negative stock is allowed with a warning so the counter never stops. Stock never edits the menu automatically. |
| Receipt | Shows establishment, lines, discounts, payments, change, operator code, session (the last eight characters of its id, also on the session page and the closing report), add-ons, number, timestamp and "Documento sem valor fiscal" / "Non-fiscal document" / "Documento sin valor fiscal". No CPF field, no fiscal key, no SEFAZ QR Code. |
| Closing report | Per-method expected vs counted, movements, sales count and totals, unattributed bills, late payments and refunds; labelled operational, non-fiscal. A bill shows what it had received when it was attributed, and each payment the session took later has a line of its own, with its order and method. What is unattributed is listed in one report: from the previous closing of any register, or from the first session of the establishment, to this closing. Bills from before the first session, or from days between two periods on which the establishment did not hold the module, are kept and exported, and never listed. A sale cancelled in its own session counts neither as a sale nor as a refund, so sales less refunds add up to the methods. |
| Unfinished work | The session page offers every step that is still allowed, also after the module ended: advance a sale in progress, count, close, cancel and refund. The counter lists every session not closed yet and every closed one with a sale in progress, whatever their age, and the closed ones in pages of 12. |
| Setup | Settings, operators and registers, creating them included, belong to `owner`/`manager` and need the module, or a cash session in the history: someone who left can still be deactivated after the module ended. The panel follows the same rule. |

## 10. State machines

POS uses three machines from [state-machines.json](../../contracts/commerce/state-machines.json):

| Machine | States | POS usage |
|---|---|---|
| `cash_session` | `open`, `counting`, `closed` | Owned by POS. `open → counting` (`cashier`, `owner`, `manager`), `counting → open` (`owner`, `manager`), `counting → closed` (`cashier`, `owner`, `manager`, event `CashRegisterClosed`). `CashRegisterOpened` is emitted at creation. |
| `order` | `placed`, `accepted`, `rejected`, `preparing`, `ready`, `completed`, `cancelled` | Owned by Commerce Core. A counter sale is created `placed` and must reach `completed`. |
| `order_payment` | `pending`, `confirmed`, `failed`, `expired`, `cancelled`, `partially_refunded`, `refunded`, `chargeback_open`, `chargeback_lost` | Owned by Commerce Core. Counter payments go `pending → confirmed` by a staff actor (`cashier`, `owner`, `manager`) with the collected method. |

Counter path in the `order` machine: `placed → accepted` (owner, manager, cashier, waiter), then the contracted fast path `accepted → ready` (owner, manager, cashier, waiter; "for establishments without QR Kitchen, including counter (POS) sales"), then `ready → completed` (owner, manager, cashier, waiter, courier, system). When QR Kitchen routes the counter order, the order instead moves `accepted → preparing` on `KitchenTicketStarted` and `preparing → ready` when every ticket is ready, both as the `system` role. Cancellation (`accepted`/`preparing`/`ready → cancelled`) is limited to owner and manager. Transitions use the contracted optimistic concurrency (`... AND state = ? AND version = ?`, `409` on conflict).

## 11. Permissions

| Operation | Roles | Capability | After expiry | Source |
|---|---|---|---|---|
| `pos.sale.register` | `owner`, `manager`, `cashier` | `pos.sale.create` | `deny` | authorization-rules.json |
| `pos.cash_register.open` | `owner`, `manager`, `cashier` | `pos.cash_register.manage` | `deny` | authorization-rules.json |
| `pos.cash_movement.register` | `owner`, `manager`, `cashier` | `pos.cash_register.manage` | `complete_existing` | authorization-rules.json (withdrawals and supplies on an open session) |
| `pos.cash_register.close` | `owner`, `manager`, `cashier` | none | `allow` | authorization-rules.json |
| `pos.sale.cancel` | `owner`, `manager` | none | `allow` | authorization-rules.json |
| `pos.sale.refund` | `owner`, `manager` | none | `allow` | authorization-rules.json (refund of completed counter sale; cash refunds require open session) |
| `pos.discount.approve` | `owner`, `manager` | none | `allow` | authorization-rules.json (discounts above establishment basis-point threshold or 100% discounts) |
| `pos.stock.adjust` | `owner`, `manager` | `pos.sale.create` | `deny` | authorization-rules.json (create stock items and manual entries, adjustments, losses) |
| `pos.cash_session.reopen` | `owner`, `manager` | none | `allow` | authorization-rules.json (`counting → open` only; closed sessions never reopen) |

All four formerly open decisions are closed in [ADR-016](../decisions/ADR-016-qr-pos-counter-sales-and-split-tenders.md), `contracts/entitlements/authorization-rules.json`, and `domain::entitlements::Operation`. Split tenders live in subordinate `pos_sale_tenders` rows linked to the single live Commerce Core `order_payments` row so ADR-010 expand-contract stays intact.

The `cashier` role is assigned through `establishment_member_roles`. All checks go through `application::pos::access`, which applies the lifecycle gate and then `application::entitlements::authorize_with_catalog(...)` (or `authorize_existing_with_catalog(...)` for cash movements) in the contracted order.

## 12. Commercial capabilities

| Capability | Summary (capabilities.json) |
|---|---|
| `pos.sale.create` | Register counter sales with non-fiscal receipts. Required by `pos.sale.register`. |
| `pos.cash_register.manage` | Open, reconcile and close cash register sessions. Required by `pos.cash_register.open` and `pos.cash_movement.register`; closing (`pos.cash_register.close`) needs no capability. |

Granted by `pos` version 1 (R$ 69,90, `6990` centavos) and the `complete` bundle. Cycle discounts come only from [billing-cycles.json](../../contracts/commercial/billing-cycles.json) through the Commercial Engine. Contracted after-expiry behavior: "No new sales. Open cash sessions can be counted and closed; refunds and history stay available."

## 13. Technical dependencies

| Dependency | Status | Why |
|---|---|---|
| `identity`, `establishments`, `members`, `tenancy`, `i18n` | Implemented | Login, `TenantContext`, roles, translations. |
| `catalog` | Implemented | Products, prices, variations and add-on groups, read as the sale captures them. |
| `commercial`, `entitlements` | Implemented | Catalog, contracts, `authorize(...)`. |
| `events` | Implemented | Outbox append and the dispatcher with its receipts per consumer. |
| `orders`, `order_payments` | Implemented (Commerce Core) | Every counter sale is one order with one payment. |
| Optional: `tables`, `kitchen`, `loyalty`, `analytics`, `connect` | See each module | Integrations in section 23. |

Printing uses `@media print` stylesheets under `static/css/`; no native drivers, no Node, no local agent in MVP.

## 14. Published events

| Event | Emitted by | When |
|---|---|---|
| `PosSaleRegistered` | POS (aggregate `order`) | Sale registered in a session; payload `order_id`, `cash_session_id`, `total_centavos`, `tenders` (`method`, `amount_centavos` per method settled, without change). |
| `CashRegisterOpened` | POS (aggregate `cash_session`) | Session created; `opening_float_centavos`. |
| `CashRegisterClosed` | POS (aggregate `cash_session`) | `counting → closed`; `expected_centavos`, `counted_centavos`. |
| `OrderCreated` | Commerce Core on POS request | Counter order created; `channel` = `counter`. |
| `OrderCompleted` | Commerce Core on POS request | Counter order `ready → completed`; `completed_at`. |
| `OrderCancelled` | Commerce Core on POS request | `pos.sale.cancel`; `reason_code`, `cancelled_by`. |
| `PaymentConfirmed` | Commerce Core on POS request | Counter payment confirmed; `method`, `amount_centavos`. |
| `PaymentRefunded` | Commerce Core on POS request | Refund registered at the counter. |

All are appended in the same transaction as the state change. `OrderCreated`, `OrderCompleted`, `OrderCancelled`, `PaymentConfirmed` and `PaymentRefunded` have producers `commerce` / `commerce.payments` in the registry; per the registry rule, module `publishes` lists include Commerce Core events written on the module's behalf. POS triggers them through Commerce Core use cases and never writes them directly. Cash movements, receipts and stock movements emit no events in contract version 1.

## 15. Consumed events

| Event | Producer | Handling |
|---|---|---|
| `TableBillClosed` | `tables` | Attributes counter-confirmed payments of the closed bill (`session_id`, `total_centavos`) to the open cash session of the operator who settled it, when that session already existed; if none is open, or the drawer is already being counted, the bill is listed as unattributed in the next closing report. Idempotent by the dispatcher receipt of the consumer and by one attribution per table session. |
| `PaymentConfirmed` | `commerce.payments` | A payment confirmed after its bill was attributed (a bill closed with a pending balance) enters the open session of whoever confirmed it, in the method collected; with no such session, or while it is being counted, it is listed as unattributed. Recorded once per payment, net of the refunds made meanwhile. Payments the attribution already counts, counter sales and other orders are ignored. |
| `PaymentRefunded` | `commerce.payments` | A refund of an attributed bill leaves the session that took the payment while it is open, or the open session of whoever refunded. Cash also needs that person's operator profile and enough expected cash; otherwise the refund is listed as unattributed. A refund made before the attribution, or before a late payment was recorded, is already in the net amounts and is not counted again. Refunds of other orders are ignored. |

## 16. HTTP contracts

All routes below are in `internal_preview` (gated by `application::pos::access`; they need an operator grant). No OpenAPI document is published.

| Method | Path | Audience | Status | Behavior |
|---|---|---|---|---|
| `GET` | `/dashboard/pos` | `member` | `internal_preview` | Counter screen (Askama SSR + progressive `static/js/pos.js`, `pos-operator.js`, `pos-offline.js` with shared side-effect-free `pos-tokens.js` and `pos-offline-*.js` helpers); renders only the unlock dialog and offline queue when locked; `no-store`. |
| `POST` | `/dashboard/pos/pin` | `member` | `internal_preview` | Creates or replaces the signed-in member's own 4–6 digit operator PIN (`pos.sale.register`, refused during an active switch). |
| `POST` | `/dashboard/pos/pin/settings` | `member` | `internal_preview` | Saves the idle lock timeout (5 to 60 minutes; `pos.discount.approve`). |
| `POST` | `/dashboard/pos/operator/switch` | `member` | `internal_preview` | Verifies PIN (rate-limited, lockout-checked; `pos.cash_register.close`, so unlocking stays allowed after module expiry to close open drawers) and switches or unlocks the active operator (303 or JSON `{operator_id, token}`). |
| `POST` | `/dashboard/pos/operators/{id}/pin/clear` | `member` | `internal_preview` | Clears an operator's PIN and lockout (`pos.discount.approve`). |
| `GET` | `/dashboard/pos/sales/context` | `member` | `internal_preview` | JSON context probe (token, unit, operator, lock state, open drawers) without updating idle time. |
| `POST` | `/dashboard/pos/sales/discard` | `member` | `internal_preview` | Records an explicitly discarded offline sale idempotently (JSON). |
| `POST` | `/dashboard/pos/settings` | `member` | `internal_preview` | Updates discount/withdrawal thresholds and printer width (`pos.discount.approve`). |
| `POST` | `/dashboard/pos/operators` | `member` | `internal_preview` | Binds establishment member (`owner`/`manager`/`cashier`) to a POS operator code. |
| `POST` | `/dashboard/pos/operators/{id}/toggle` | `member` | `internal_preview` | Activates or deactivates an operator. |
| `POST` | `/dashboard/pos/registers` | `member` | `internal_preview` | Creates a cash register (`owner`/`manager`). |
| `POST` | `/dashboard/pos/registers/{id}/toggle` | `member` | `internal_preview` | Activates or deactivates a register. |
| `POST` | `/dashboard/pos/sessions` | `member` | `internal_preview` | Opens a cash session (`pos.cash_register.open`); `_csrf`. |
| `GET` | `/dashboard/pos/sessions/{id}` | `member` | `internal_preview` | Session detail, reconciliation, movements, sales with their next steps, and unattributed table bills, late payments and refunds. |
| `POST` | `/dashboard/pos/sessions/{id}/movements` | `member` | `internal_preview` | Registers supply or withdrawal (`pos.cash_movement.register`; idempotent; manager re-auth above threshold). |
| `POST` | `/dashboard/pos/sessions/{id}/count` | `member` | `internal_preview` | Moves `open → counting` (freezes sales and movements). |
| `POST` | `/dashboard/pos/sessions/{id}/reopen` | `member` | `internal_preview` | Moves `counting → open` (`pos.cash_session.reopen`; `owner`/`manager`). |
| `POST` | `/dashboard/pos/sessions/{id}/close` | `member` | `internal_preview` | Closes `counting → closed` with counted totals (`pos.cash_register.close`). |
| `GET` | `/dashboard/pos/sessions/{id}/report` | `member` | `internal_preview` | Printable operational closing report (`58mm`/`80mm`, non-fiscal). |
| `POST` | `/dashboard/pos/sales` | `member` | `internal_preview` | Registers counter sale (`pos.sale.register`; idempotent, other content under the same key is refused; draft `'counter'` catalog snapshot). |
| `POST` | `/dashboard/pos/sales/{id}/advance` | `member` | `internal_preview` | Advances counter order (`placed → accepted → ready → completed`). |
| `POST` | `/dashboard/pos/sales/{id}/cancel` | `member` | `internal_preview` | Cancels non-completed sale (`pos.sale.cancel`), refunds payment, reverses stock, issues cancellation receipt; optional `cash_session_id`, checked as in a refund. |
| `POST` | `/dashboard/pos/sales/{id}/refund` | `member` | `internal_preview` | Refunds a completed sale up to the balance of its payment (`pos.sale.refund`; `expected_payment_version`; optional `cash_session_id` of this establishment; cash requires an open session that holds the amount). |
| `GET` | `/dashboard/pos/sales/{id}/ticket` | `member` | `internal_preview` | Printable non-fiscal pickup/production ticket (`58mm`/`80mm`). |
| `GET` | `/dashboard/pos/receipts/{id}` | `member` | `internal_preview` | Printable non-fiscal receipt (`58mm`/`80mm`). |
| `POST` | `/dashboard/pos/receipts/{id}/reprint` | `member` | `internal_preview` | Increments monotonic `reprint_count` and redirects to copy view. |
| `GET` | `/dashboard/pos/stock` | `member` | `internal_preview` | Basic stock dashboard and movement history. |
| `POST` | `/dashboard/pos/stock` | `member` | `internal_preview` | Creates stock item (`pos.stock.adjust`). |
| `POST` | `/dashboard/pos/stock/{id}/movements` | `member` | `internal_preview` | Records `entry`, `adjustment`, or `loss` (`pos.stock.adjust`; idempotent). |
| `GET` | `/dashboard/pos/export` | `member` | `internal_preview` | Owner-only JSON export (`data.export`; no PII). |

## 17. Integration contracts

- **Commerce Core port.** POS calls application functions to create a counter order (lines with catalog price snapshot, discounts), add payments, confirm, cancel and refund. Every call passes `establishment_id` from `TenantContext` and an idempotency key.
- **Catalog port.** Read-only lookup of visible and available products by name or code, scoped to the establishment.
- **Kitchen.** Kitchen reacts to `OrderAccepted` of counter orders (tickets created by the `system` role); `KitchenTicketStarted` and `KitchenTicketReady` move the order through `preparing` and `ready`. POS does not call Kitchen.
- **Tables.** Through `TableBillClosed` and the `PaymentConfirmed` and `PaymentRefunded` of its orders only.
- **Printing.** Receipt and ticket templates are Askama pages with print CSS; the browser print dialog is the only printer interface.
- **Fiscal domain (future).** Will consume completed counter orders through events; POS data keeps line-level price, quantity and discount so a future fiscal module can operate without changing POS records.

## 18. Conceptual persistence model

| Table | Key / constraints | Notes |
|---|---|---|
| `pos_settings` | `establishment_id` PK | Approval thresholds and printer width. |
| `pos_operators` | `id`; unique `(establishment_id, account_id)` | Account `RESTRICT`; the role is checked when the profile is saved. |
| `pos_cash_registers` | `id`; unique `(establishment_id, name)` | |
| `pos_cash_sessions` | `id`; partial unique `(establishment_id, cash_register_id) WHERE state <> 'closed'` | `state`, `version`, float, expected, counted, difference. |
| `pos_cash_session_transitions` | `(establishment_id, cash_session_id, version)` | Append-only state history. |
| `pos_cash_movements` | `id`; `(establishment_id, cash_session_id)` | Kind, `amount_centavos`, reason, operator; form key unique per establishment on supplies and withdrawals; no UPDATE/DELETE. |
| `pos_sales` | `order_id` PK; unique `(establishment_id, idempotency_key)` | Links Commerce Core order to session, operator, receipt. |
| `pos_sale_requests` | `order_id` PK | Hash of the content the sale was registered with. |
| `pos_sale_line_discounts` | `(establishment_id, order_item_id)` | Gross, discount and net of each line. |
| `pos_sale_tenders` / `pos_sale_tender_refunds` | `id`; `(establishment_id, order_id)` | How the payment was split and given back; immutable. |
| `pos_receipts` | `id`; unique `(establishment_id, receipt_number)` | Immutable rendered snapshot, copy counter. |
| `pos_receipt_sequences` | `establishment_id` PK | Incremented inside the sale transaction. |
| `pos_stock_items` / `pos_stock_movements` | `id`; `(establishment_id, stock_item_id)`; movements unique `(establishment_id, idempotency_key)` | Integer quantities in base units; movements append-only. |
| `pos_table_bill_attributions` | `id`; unique `(establishment_id, table_session_id)` | Closed table bills and the drawer that took them, if any. |
| `pos_table_bill_payments` | `payment_id` PK | Payments of attributed bills, whether the attribution counts them, and the drawer that took each late one, if any. |
| `pos_table_bill_refunds` | `payment_refund_id` PK | Refunds of attributed bills, whether the bill was already net of them, and the drawer that took each, if any. |
| `pos_operator_pins` | `operator_id` PK; `(establishment_id, operator_id)` | No customer personal data; secret Argon2id PIN hash and lockout counter (excluded from export). |
| `pos_pin_daily_failures` | `(establishment_id, operator_id, signed_in_account_id, day)` PK | No customer personal data; wrong PINs of the day (excluded from export). |
| `pos_active_operators` | `session_id` PK; unique `switch_id` | No customer personal data; ephemeral login-session switch state (excluded from export). |
| `pos_pin_settings` | `establishment_id` PK | No personal data; idle lock minutes (5–60, default 10; exported). |
| `pos_operator_events` | `id` PK; `(establishment_id, created_at DESC, id DESC)` | No customer personal data; append-only switches, lockouts, PIN creations and clears (exported by operator code, with the signed-in account when it differs). |
| `pos_discarded_sales` | `id` PK; unique `(establishment_id, idempotency_key)` | No customer personal data; append-only discarded offline sales (exported without `idempotency_key`). |
| `pos_offline_sales` | `order_id` PK | No customer personal data; append-only informational `sold_at` (≤ 72h, not future) and `received_at` (exported). |

Queries go in `src/infrastructure/database/queries/pos_*.rs`, one file per entity. Writes use `BEGIN IMMEDIATE`. Migrations follow ADR-010.

## 19. Security requirements

- `TenantContext` on every route; no browser-supplied tenant ids; all FKs cross-verified.
- `_csrf` on every `POST`; `authorize(...)` on every operation; manager approvals re-authenticated server-side, never trusted from the client.
- Per-establishment and per-account rate limits on sale registration and movements, and a per-account limit on approval attempts.
- No card data, no PAN, no CVV ever entered or stored; external terminals are confirmed by method only.
- Receipts and reports are tenant-private; printing pages carry `no-store`.
- Audit: every movement, discount approval, cancellation and refund stores actor and timestamp; outbox rows double as audit trail.
- Strict CSP: counter JS is a static module under `static/js/`; no inline scripts or styles.

## 20. Privacy requirements

- POS stores no customer personal data in MVP: no names, CPF, phones or emails on sales or receipts.
- Operator data is the member link only; event payloads carry identifiers and amounts only.
- Deleting an establishment deletes POS data; `data.export` includes sessions with the three methods and notes, movements, sales, tenders and their refunds, receipts with their content, table bills with their payments and refunds, and stock. An account with POS history cannot be deleted while the establishment exists.

## 21. Performance requirements

- Sale registration (order, lines, payments, sale link, receipt, stock movements, outbox events) in one transaction, p95 under 100 ms on the 1 vCPU reference VPS.
- Product lookup p95 under 50 ms for catalogs of 1,000 products.
- Closing report computed from session rows only, under 200 ms for 2,000 sales per session.
- No polling loops on an idle counter screen (`GET /dashboard/pos/sales/context` is probed only while an offline sale waits or after an `offline` event); no impact on `/c/{slug}` static delivery.
- Shared terminal note: keep the browser signed in as a `cashier` account. Leaving `/dashboard/pos/*` for another panel page ends the switch and returns the panel of the signed-in account. Table bills attribute to the open drawer of the *signed-in account* that settled the bill, not a PIN-switched operator. Offline sales require the counter page to stay open before connectivity drops (no service worker for panel pages).

## 22. Behavior without other modules

QR POS works standalone on top of QR Core and Commerce Core: it uses the free draft catalog (no published menu required), creates counter orders, takes payments, runs cash sessions, prints receipts and tracks stock. Without QR Menu, Delivery, Tables, Kitchen, Loyalty, Analytics or Connect, no feature of the counter is missing; its own operational closing report and sales history are always available and never depend on Analytics.

## 23. Behavior integrated with other modules

| Module | Effect |
|---|---|
| QR Tables | Table bills settled at the counter enter the session via `TableBillClosed`, what is paid after that via `PaymentConfirmed`, and later refunds leave it via `PaymentRefunded`. |
| QR Kitchen | Counter orders produce kitchen tickets from `OrderAccepted`; printed tickets become optional; the order follows the Kitchen-driven `preparing → ready` path instead of the counter fast path. |
| QR Loyalty | Loyalty credits points from `OrderCompleted` / `PaymentConfirmed`; reversals on refunds (`PaymentRefunded`). |
| QR Analytics | Counts counter sales through the order and payment events, reads the split of each payment and refund by method from `application::pos::tender_facts`, and consumes `CashRegisterClosed` via `analytics.operations` using `application::pos::session_facts` ([ADR-030](../decisions/ADR-030-analytics-times-goals-and-reports-api.md)). |
| QR Connect | Webhooks for `OrderCreated`, `OrderCompleted`, `OrderCancelled`, `PaymentConfirmed`, `PaymentRefunded`; cash events are not in Connect's v1 consumed list. |
| QR Delivery | Independent channel; delivery orders never enter cash sessions unless paid at the counter. |

## 24. Behavior after suspension or cancellation

- **Expiry or cancellation of POS**: no new sales (`pos.sale.register` is `deny`) and no new sessions (`pos.cash_register.open` is `deny`); withdrawals and supplies in a session opened before expiry stay possible (`pos.cash_movement.register` is `complete_existing`); open sessions can be counted and closed (`pos.cash_register.close` is `allow`); sales can be cancelled (`pos.sale.cancel` is `allow`); refunds and history stay available.
- **Payment grace**: `payment_grace_days` is `0`.
- **Administrative or security suspension**: per the `suspension` rule of `authorization-rules.json`, the operational-state check blocks only `deny` operations (`pos.sale.register`, `pos.cash_register.open`). `pos.cash_movement.register`, `pos.cash_register.close` and `pos.sale.cancel` stay available, so open sessions can be counted and closed during a suspension.
- **Module retirement**: `retired` grants nothing, so every open session must be closed before the transition.

## 25. Acceptance criteria

1. Receipts are labeled non-fiscal in all three locales (release gate).
2. Cash session totals reconcile to the centavo (release gate).
3. Fiscal issuance stays a separate future domain (release gate); no fiscal terms appear in POS UI or receipts.
4. Every counter sale is a Commerce Core Order with channel `counter`; there is no POS order table.
5. A double-submitted sale creates one order, and a double-submitted supply, withdrawal or stock form one movement (idempotency key).
6. Cross-tenant access to sessions, sales and receipts is impossible.
7. After expiry, sales and new sessions are denied while movements, counting and closing of an already open session succeed.
8. During an administrative or security suspension, sales and session openings are refused while closing and cancellation succeed.
9. A counter sale without QR Kitchen reaches `completed` through `placed → accepted → ready → completed` performed by a `cashier`.
10. Roles, capabilities and after-expiry behavior of the nine POS operations match `authorization-rules.json` (parity test).
11. i18n parity and strict CSP hold; `cargo fmt`, `clippy -D warnings` and `cargo test --locked` pass.

## 26. Test scenarios

| ID | Scenario | Expected |
|---|---|---|
| POS-01 | Open session, 3 cash sales, 1 supply, 1 withdrawal, close with exact count | Difference 0; `CashRegisterOpened` and `CashRegisterClosed` emitted once. |
| POS-02 | Counted cash 500 centavos short | Difference −500 recorded; no auto-adjustment. |
| POS-03 | Second session on the same register | Rejected by the partial unique constraint. |
| POS-04 | Withdrawal after `open → counting` | Rejected. |
| POS-05 | Sale split 1000 cash + 990 Pix on a 1990 total | One confirmed payment of 1990 with two tenders; change computed in integers; `PosSaleRegistered` carries both amounts. |
| POS-06 | `cashier` cancels an accepted order | Denied (`pos.sale.cancel` roles and state-machine actors). |
| POS-07 | `manager` refunds a cash payment with no open session | Rejected; refund by another method allowed. |
| POS-08 | Same sale submitted twice | One order, one receipt number. With other content under the same key, refused. |
| POS-09 | Session of establishment A accessed by member of B | `404`, no data leak. |
| POS-10 | Capability expired with session open | Sale and new session denied; withdrawal, count and close succeed. |
| POS-11 | `TableBillClosed` redelivered | Attributed once. |
| POS-12 | Stock reaches −1 | Sale succeeds; low-stock warning shown; menu unchanged. |
| POS-13 | `cashier` registers a sale without QR Kitchen and completes it | `placed → accepted → ready → completed`; `OrderCreated`, `PosSaleRegistered`, `PaymentConfirmed`, `OrderCompleted` emitted once each. |
| POS-14 | Establishment suspended with a session open | Sale and new session refused; count, close and `pos.sale.cancel` succeed. |
| POS-15 | `manager` cancels a ready counter order with a confirmed cash payment | `OrderCancelled` and `PaymentRefunded`; cash refund movement in the open session. |
| POS-16 | Same supply or withdrawal form submitted twice | One movement, even when the drawer no longer holds the amount or is being counted. |
| POS-17 | Pix refund today of a sale from a closed session | Lowers the Pix of today's session; the closed report does not change. |
| POS-18 | Table bill refunded before, after, and long after its attribution | Leaves a drawer once, or is listed as unattributed; never both. |
| POS-19 | Count form submitted with a blank method | Refused; the session stays in `counting`. |
| POS-20 | Establishment that never had the module | No panel, no pages and no setup. |
| POS-21 | Same stock entry, adjustment or loss form submitted twice | One movement; the balance changes once. |
| POS-22 | Grant revoked with a session open | The session page has no movement form, and still counts and closes. |
| POS-23 | Cash refund or cancellation of a sale from a closed session, with the only register in use by someone else | Leaves the open session chosen on the page; a closed, foreign or short drawer is refused. |
| POS-24 | Sale left in progress behind 20 newer sales | Completed from its session page. |
| POS-25 | `cashier` creates a register | Denied; the form is not shown. |
| POS-26 | Approval by an `owner` or `manager` who signed up with Google | Refused with its own message, under the same attempt limit; the e-mail of anyone else keeps the usual answer. |
| POS-27 | Table bills closed before the establishment opened its first session | In no closing report. |
| POS-28 | Bill closed with a pending balance and paid later in cash, Pix or card, with the three consumers in any order | Enters the drawer of whoever confirmed it once, with a line in its session page and report, or is listed as unattributed; its later refund balances. |
| POS-29 | Table bills, late payments and refunds recorded between a preview that ended and a later grant | In no closing report; a refund made after the new grant still leaves the drawer. |
| POS-30 | Sale left in progress in a session with 12 newer closings | Its session is on the counter until the sale ends, and later in the pages of closed ones. |

## 27. Commercial launch requirements

1. Contracted release gates: "receipts are labeled non-fiscal", "cash session totals reconcile to the centavo", "fiscal issuance stays a separate future domain".
2. Commerce Core (`orders`, `order_payments`, dispatcher) in production.
3. Remaining product work: more than one unit of the same add-on option in one line (use another line meanwhile).
4. Legal review of receipt wording and of marketing copy (no claim of fiscal compliance).
5. Lifecycle `planned → development → internal_preview → beta → available`; immutable version content from `beta` (ADR-007).
6. Tested on 58 mm and 80 mm thermal printers in Chrome and Firefox; i18n parity; HTTP, database and `PROJECT_STATE.md` docs updated.
