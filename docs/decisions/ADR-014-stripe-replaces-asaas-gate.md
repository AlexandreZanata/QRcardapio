# ADR-014 — Stripe replaces the Asaas homologation gate

- **Status** Accepted
- **Date** 2026-12-19
- **Supersedes** the Asaas Sandbox requirement in the [Master Roadmap](../roadmap/MASTER_ROADMAP.md#phase-2--qr-menu-consolidation) and [Release Gates](../roadmap/RELEASE_GATES.md), and the written acceptance of 2026-11-25 that kept it open

## Context

The roadmap required Asaas Sandbox homologation to complete Phase 2. It also blocked every module other than QR Menu from reaching `beta` or `available` until that homologation passed. No Asaas Sandbox credentials were ever available. Production has sold QR Menu through Stripe Payment Links since 2026-12-18 ([Stripe](../architecture/payments/STRIPE.md#payment-links-mode-no-api-key)). The Payment Links flow passed real Stripe sandbox events for purchase, refund, dispute won, failed card and cancellation (`tests/stripe_payment_links*.rs`).

## Decision

The product owner made this decision on 2026-12-19:

1. Asaas homologation is no longer required for any phase, lifecycle transition or module launch.
2. The platform's billing gate is the provider that sells in production, which is Stripe. The gate has two parts:
   - Stripe sandbox evidence for the offer being sold. QR Menu passed on 2026-12-18.
   - The first live purchase, which must activate coverage at the exact contract amount. The account owner makes this purchase, and it is still pending.
3. The Asaas and Banco Inter adapters stay in the code as optional providers ([ADR-011](ADR-011-multi-provider-saas-billing.md)). Each one needs its own sandbox homologation before it is enabled in production.
4. Payment Links sell only the entry offer. Another offer, such as QR Delivery or QR Start, needs new links or the Stripe API-key mode. That flow needs Stripe sandbox evidence before the offer reaches `beta`.

## Consequences

- Phase 2 is no longer blocked by Asaas. Its open items are the first live Stripe purchase with one renewal, the live smoke test and benchmarks on production hardware.
- The `internal_preview → beta` transition depends on the first live Stripe purchase and Stripe sandbox evidence for the module's offer.
- The code is unchanged. Providers, coverage, entitlements and contracts behave as before.
