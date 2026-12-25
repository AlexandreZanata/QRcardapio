# ADR-021 — Deferred Phase 12 items requiring external dependencies

- **Status** Accepted (all five items remain **Planned**; no code implemented)
- **Date** 2026-12-25
- **Related docs** [MASTER_ROADMAP.md](../roadmap/MASTER_ROADMAP.md), [RELEASE_GATES.md](../roadmap/RELEASE_GATES.md), [MODULE_CATALOG.md](../business/MODULE_CATALOG.md), [WHITE_LABEL.md](../architecture/WHITE_LABEL.md)

## Context

Phase 12 of the Master Roadmap lists items that cannot be safely built inside this repository alone because each depends on external legal review, regulated certificates, partner contracts, app-store accounts, or traffic beyond a single VPS. Per AGENTS.md and phase discipline, no screens, buttons, stub endpoints, or mock integrations are created for these items.

## Decisions per item

### 1. Online consumer payments (dynamic Pix, card, reconciliation)

- **Status**: Planned.
- **What is missing**: Per-establishment merchant acquiring credentials, split/sub-account settlement flow, chargeback/dispute ownership rules, PCI-DSS scope review, and legal review ensuring QR Cardápio is not acting as an unlicensed payment institution.
- **Who must provide it**: Product owner, legal counsel, and each participating establishment (its own financial/gateway account).
- **Contract boundary**: Must live in a separate Commerce Payments adapter domain — never sharing credentials, webhooks, beneficiary accounts, state, or ledgers with SaaS billing (Stripe, Asaas, Inter). Consumer payments remain decoupled from `billing_*` and `commercial_*` tables.
- **Entry gate**: Signed legal memo on money flow, separate ADR defining the adapter trait and credential-encryption key custody outside SQLite, sandbox evidence from the chosen acquirer, and zero commission on food orders verified.

### 2. Fiscal issuance (NFC-e / NF-e / SAT / CF-e)

- **Status**: Planned.
- **What is missing**: Establishment digital certificates (A1/A3), CSC tokens, SEFAZ state-specific rules, NCM/CFOP/CSOSN tax classifications, contingency emission rules, and certified accounting validation for Brazil.
- **Who must provide it**: Licensed Brazilian accountant/tax advisor, fiscal provider contract (or direct SEFAZ accreditation), and each establishment's tax certificate and fiscal registration.
- **Contract boundary**: A separate fiscal domain consuming immutable finalized `OrderCompleted` / POS non-fiscal sale snapshots. Receipts issued by QR POS remain explicitly labeled non-fiscal. Certificates are never stored unencrypted in SQLite.
- **Entry gate**: Accounting sign-off on target states, fiscal-provider sandbox evidence covering emission, cancellation, and contingency, encrypted secret storage ADR, and explicit operator/legal release approval.

### 3. Exclusive native apps (`native_apps` add-on)

- **Status**: Planned (`custom_quote` in `contracts/commercial/addons.json`).
- **What is missing**: Apple Developer and Google Play developer accounts, store compliance/review ownership, signing keys, push notification credentials (APNs/FCM), and mobile build pipeline.
- **Who must provide it**: Product owner and contracting establishment (store account ownership or authorization agreement).
- **Contract boundary**: Must consume the exact same versioned public APIs and authorization rules as the PWA (WHITE_LABEL.md §4–5), parameterized from a single shared codebase (never per-restaurant source forks).
- **Entry gate**: Consumer PWA feature parity reached, versioned storefront API stabilized, signed `custom_quote` commercial agreement specifying store-account ownership, and dedicated mobile CI/CD ADR.

### 4. Logistics integrations (external delivery fleets / marketplaces)

- **Status**: Planned (`exclusive_integrations` / QR Connect).
- **What is missing**: Commercial partner contracts, API credentials, sandbox environments, SLA/cancellation/liability terms, and webhook signature specs from external delivery networks.
- **Who must provide it**: Business development / product owner and each logistics partner.
- **Contract boundary**: Adapter module consuming QR Fleet / Commerce Core domain events (`DeliveryCreated`, `DeliveryAssigned`, `OrderReady`) and reporting external status through an explicit connector interface without weakening `fleet` invariants or exposing consumer PII beyond contractual need.
- **Entry gate**: Signed partner contract, sandbox credentials, DPAs covering address sharing, partner adapter ADR, and failure-isolation/retry tests.

### 5. Horizontal scaling beyond one VPS

- **Status**: Planned.
- **What is missing**: Proven production traffic exceeding the single 1-vCPU / 1-GB VPS budget (for example sustained write contention, disk I/O saturation, or multi-region availability requirement). Current architecture and Phase 3/4 benchmarks confirm a single VPS handles the target load with SQLite WAL.
- **Who must provide it**: Operations telemetry and capacity review showing sustained budget breach on production hardware.
- **Contract boundary**: Preserve the modular monolith and repository boundaries (`queries/*`, `PublicHtmlCache`, `CustomDomainHostMap`, `CourierLocationStore`, transactional outbox) so moving from SQLite to a networked database or shared cache is a localized infrastructure swap without altering domain or HTTP contracts.
- **Entry gate**: Documented production benchmark breach in `docs/performance/PERFORMANCE.md`, ADR specifying replication/database migration strategy, automated restore/failover drill, and explicit cost approval.

## Consequences

- All five items stay `planned` across contracts, module catalog, roadmap, and documentation.
- Zero dead routes, stub UI controls, or speculative dependencies enter the codebase.
