# Event Contracts and Transactional Outbox

Status: outbox append, dispatch and internal Commerce Core consumers are implemented and tested. Decision record: [ADR-009](../decisions/ADR-009-sqlite-transactional-outbox.md). Registry: [`contracts/events/registry.json`](../../contracts/events/registry.json).

## Envelope (`domain_events`)

| Column | Meaning |
|---|---|
| `seq` | Monotonic rowid. Ordering is guaranteed per aggregate only. |
| `event_id` | UUIDv7, globally unique. Consumers deduplicate on it. |
| `event_type`, `event_version` | Registry name and integer version (≥ 1). |
| `establishment_id` | Tenant. Every event belongs to exactly one establishment. |
| `aggregate_type`, `aggregate_id` | The state machine instance that changed. |
| `correlation_id` | Flow identifier (for webhooks: the Asaas event id; otherwise the event's own id). |
| `causation_id` | Event that caused this one, when produced by a consumer. |
| `occurred_at` | RFC 3339 UTC. |
| `payload` | JSON validated by `json_valid`; schema per version under `contracts/events/schemas/`. |
| `dedupe_key` | Optional unique key that makes producers idempotent (`SubscriptionActivated:{contract}`, `CatalogPublished:menu:{establishment}:{version}`, `EntitlementGranted:{grant}`). |

Rules: append in the **same transaction** as the state change (`queries::domain_events::append`); payloads carry identifiers and integer amounts only, never emails, names, phones, addresses, card data, tokens or free text; a new incompatible payload means a new `event_version` and a new schema file, and producers may dual-write during migration.

## Implemented events

| Event | Producer | Emitted when |
|---|---|---|
| `SubscriptionActivated` v1 | `commercial_contracts::activate_for_subscription` | First confirmed payment at the exact contracted amount covers a contract (webhook or manual reconciliation). Once per contract. Legacy contracts backfilled by the migration emit nothing. |
| `EntitlementGranted` v1 / `EntitlementRevoked` v1 | `application::operator` | Explicit grant created / revoked by a platform admin. |
| `EstablishmentSuspended` v1 / `EstablishmentReinstated` v1 | `application::operator` | Operational status changed. Free-text reasons stay in the table, not in the event. |
| `SubscriptionExpired` v1 | `application::subscription_expiry` (daily) | A commercial contract's effective coverage (plus `max(payment_grace_days, 1)` days for renewing contracts, whose payment may be confirmed on the due day itself) ended within `(today - 7 days, today]` with no replacement period ending on the same day or later. Dedupe key `SubscriptionExpired:{contract_id}:{ended_on}`. No consumer or behavior change yet. |
| `CatalogPublished` v1 | `queries::publications::record_publication_success` | A static menu snapshot became live (`channel: "menu"`). |
| `OrderCreated` v1 | `commerce::order_creation` | An order and its items were persisted from the current channel snapshot. |
| `OrderAccepted` v1 / `OrderRejected` v1 | `commerce::order_transitions` | A placed order was accepted or rejected. |
| `OrderPreparing` v1 / `OrderReady` v1 / `OrderCompleted` v1 | `commerce::order_transitions` | The order entered preparation, became ready or was completed. |
| `OrderCancelled` v1 | `commerce::order_transitions` | An allowed cancellation committed with an enumerated reason and actor kind. |
| `PaymentConfirmed` v1 | `commerce::payments` | Authorized staff recorded collection of an offline order payment. |
| `PaymentRefunded` v1 | `commerce::payments` | Authorized staff recorded a partial or full offline refund. |
| `PosSaleRegistered` v1 | `pos` | Counter sale linked to a cash session (`order_id`, `cash_session_id`, `total_centavos`, and `tenders`: what each method settled, as `method` and `amount_centavos` with the method names of `PaymentConfirmed`, without change, adding up to the total). |
| `CashRegisterOpened` v1 | `pos` | Cash register session opened (`cash_session_id`, `opening_float_centavos`). |
| `CashRegisterClosed` v1 | `pos` | Cash session closed (`cash_session_id`, `expected_centavos`, `counted_centavos`). |
| `CustomDomainChanged` v1 | `core.custom_domains` | A custom domain was added, verified, revoked by a takeover, or removed (`domain_id` and `action` only; no hostname, token, or PII). |
| `MemberRoleChanged` v1 | `core.team` | A member joined via invitation, changed role, or was removed (`member_account_id`, `actor_account_id`, `action` in `joined\|changed\|removed`, `role`; no email, label, or token). |

`tests/commercial_contracts.rs` enforces that every Rust `EventType` is registered as implemented with a strict JSON Schema (no additional properties, no personal-data fields) and that every planned event has a version and payload description.

Order creation and every applied order transition append exactly one order event in the write transaction. All seven schemas require every declared key and reject additional keys. They carry the order UUID and typed fields for channel, amount, count, version, reason, fulfillment and timestamps. `OrderCreated` uses the random public order ID as its dedupe key.

## Planned events

`SubscriptionChanged` v1 (`contracts/events/schemas/SubscriptionChanged.v1.json`) and `SubscriptionExpired` v1 (`contracts/events/schemas/SubscriptionExpired.v1.json`) are both implemented.

## Dispatcher

See [Commerce Core §11](COMMERCE_CORE.md#11-dispatcher) for worker and notification behavior.

1. One in-process Tokio task polls `domain_events` by `seq`; no broker and no extra process.
2. Per-consumer checkpoints (`event_consumer_checkpoints`), receipts (`event_consumer_receipts`, PK `(consumer, event_id)`) and failures (`event_consumer_failures`). A handler's writes, its receipt and its checkpoint commit in one `BEGIN IMMEDIATE` transaction, so replays never duplicate effects.
3. Exponential backoff up to 10 attempts, then dead-letter per consumer; later events of the same aggregate are parked for that consumer to keep per-aggregate order, other aggregates continue.
4. The Commerce Core `system` consumers scope their work to the recorded tenant. Future module consumers must re-check their own capability before creating protected work; `connect.automations` only queues runs and its runner re-checks access before executing any action (ADR-032). The `analytics` consumer (`src/application/analytics/consumer.rs`) and `analytics.operations` consumer (`src/application/analytics/operations.rs`) are the documented exceptions ([ADR-015](../decisions/ADR-015-analytics-aggregation-and-menu-views.md), [ADR-030](../decisions/ADR-030-analytics-times-goals-and-reports-api.md)): they keep derived non-personal counters continuous without checking the Analytics entitlement. `analytics` consumes `CatalogPublished`, `OrderCreated`, `OrderRejected`, `OrderCompleted`, `OrderCancelled`, `PaymentConfirmed`, `PaymentRefunded`, `LoyaltyPointsGranted` and `LoyaltyPointsReversed` (`PosSaleRegistered` is not consumed, because the order and payment events already carry the counter sale). `analytics.operations` consumes `KitchenTicketReady`, `OrderReady`, `OrderCompleted`, `DeliveryCompleted` and `CashRegisterClosed` through read ports (`order_facts::timing_in`, `kitchen::ticket_facts`, `fleet::delivery_facts`, `pos::session_facts`). Missing referenced rows return a retryable error instead of guessing. QR POS has one consumer per event, `pos.table_bill_closed` (`TableBillClosed`), `pos.payment_confirmed` (`PaymentConfirmed`) and `pos.payment_refunded` (`PaymentRefunded`), which keep the cash sessions in step with QR Tables and give the same totals in any order ([ADR-016](../decisions/ADR-016-qr-pos-counter-sales-and-split-tenders.md)).
5. `event_dispatch_publications.published_at` and the partial pending index track publication independently of the source event. Acknowledgement requires a receipt from each subscribed consumer.
6. A platform admin can schedule a dead-letter replay from `/admin/outbox/recovery`. The audit row and the reset to `parked` commit together. The latest replay ID is the generation the admin observed, so an older submission cannot schedule a later dead-letter cycle. The dispatcher executes the existing event and records its receipt through the usual transaction.
7. Event archival remains planned. Financial and audit events follow the legal retention policy. `SubscriptionExpired` runs daily in the hourly loop (tick 0, every 24 ticks) when billing is enforced.

## QR Connect webhook consumer (`connect.webhooks`)

Subscribes to `CatalogPublished`, `OrderCreated`, `OrderAccepted`, `OrderCompleted`, `OrderCancelled`, `PaymentConfirmed`, `PaymentRefunded`, and `DeliveryCompleted`. Inside the outbox transaction it performs DB-only idempotent inserts into `connect_webhook_deliveries` after checking `connect.webhook.manage` under the billing mode of the deployment and `OperationalStatus::Active`. A separate async sender (`application::connect::dispatcher`) executes HTTPS calls with HMAC signatures (`X-QRCardapio-Signature`), retries, dead-lettering, and auto-disable. For each endpoint, later events of an aggregate wait until the earlier ones are delivered or dead-lettered. Events of a suspended or expired establishment, or for a disabled endpoint, are not queued.

## QR Connect automations consumer (`connect.automations`)

Subscribes to `OrderCreated`, `PaymentConfirmed`, and `PaymentRefunded` (reads `order_id` from the payment event payload, never `aggregate_id`). Inside the outbox transaction it ignores events older than 10 minutes or earlier than `enabled_at_ms`, checks causation loop protection (`causation_id` matching a prior run on the same order), evaluates the recipe threshold, enforces the 200 runs/hour cap (disabling the rule with `hourly_limit`), and enqueues `pending` rows into `connect_automation_runs` (`UNIQUE (automation_id, event_id)`). No network calls or entitlement checks happen in the consumer; the separate runner (`application::connect::automations::runner`) re-checks operational status, `connect.api.use` (and `connect.webhook.manage`), and owning-module authorization before executing.
