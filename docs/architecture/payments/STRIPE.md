# Stripe (card subscriptions)

Status: implemented in two modes. **Payment Links mode (no API key)** is the production mode since 2026-12-18; it is tested with real sandbox events (purchase, refund, dispute won, failed card, cancellation) replayed as signed webhooks (`tests/stripe_payment_links*.rs`). API-key mode keeps its loopback API mock test (`tests/payment_providers.rs`). Live homologation needs one real purchase by the account owner.

Code: `src/infrastructure/stripe/{mod,links,signature,webhook}.rs`, `deploy/stripe/` (setup script and link catalogs), `src/application/billing_events.rs` (`process_stripe_event`), `src/http/handlers/billing_webhooks.rs`.

## API version

Requests send `Stripe-Version: 2026-11-18.endive` (`stripe::API_VERSION`). The webhook endpoint must be created with the same API version and **snapshot** payloads; Stripe renders event payloads with the endpoint's version, and it cannot be changed after creation (create a new endpoint to upgrade). Since the 2025-03-31 "basil" release the integration relies on:

- `invoice.parent.subscription_details.subscription` (not `invoice.subscription`);
- invoice line `period.start` as the service period (not `invoice.period_start`);
- `/v1/invoice_payments?payment[type]=payment_intent&payment[payment_intent]=…` to map refunds and disputes to the invoice (charges no longer carry the invoice);
- `allowed_payment_method_types[]=card` (the old `payment_method_types` returns 400 since 2026-09-30).

## Flow

1. `POST /v1/checkout/sessions` (`mode=subscription`, one line with inline `price_data`: `currency=brl`, `unit_amount` = contract total in centavos, `recurring[interval]=month`, `recurring[interval_count]` = 1/6/12), `client_reference_id` and metadata = our reference, `expires_at` = now + 35 min, `locale=pt-BR`, `Idempotency-Key: checkout-<reference>`. The session id (`stripe:cs_…`) and `url` are stored on `billing_checkouts`.
2. `checkout.session.completed` → checkout paid + subscription linked (`stripe:sub_…`).
3. `invoice.paid` (status `paid`, currency `brl`, `amount_remaining = 0`) → payment `stripe:in_…` with due date = line period start in UTC−03:00.
4. `customer.subscription.updated/deleted`: `active`/`trialing` → active; `past_due`/`unpaid`/`paused` → inactive; `canceled`, `incomplete_expired` or `cancel_at_period_end=true` → renewal cancelled.
5. Full `charge.refunded` and `charge.dispute.created` revoke the invoice's coverage; `charge.dispute.closed` with `won`/`warning_closed` restores it; partial refunds keep coverage (same policy as Asaas).

If a refund or dispute arrives before `invoice.paid`, the webhook transaction saves the newest fact with its deduplication record. Settlement applies that fact before granting coverage, calculating affiliate commissions, or emitting `SubscriptionActivated`. Reversals take precedence when timestamps tie.
6. Cancel renewal: `POST /v1/subscriptions/{id}` with `cancel_at_period_end=true` (paid period kept).
7. Reconcile: `GET /v1/checkout/sessions/{id}` returns the subscription when its event was missed.

## Payment Links mode (no API key)

The Stripe account (Zaflas, Brazil, BRL) is shared with another product and is operated without a secret API key on the server, like that product. The server knows only the Payment Links, the customer portal login page and the webhook signing secret.

- **Setup**: `deploy/stripe/stripe_setup.sh <sandbox|live> <site>` creates, through the Stripe CLI and idempotently, the product, one recurring BRL price and one Payment Link per cycle (`metadata.app=qrcardapio`, also copied to the subscription), the portal configuration (cancel at period end, card update, invoice history, terms and privacy URLs) and, for HTTPS sites, the webhook endpoint pinned to `2026-11-18.endive`. Ids and URLs go to `deploy/stripe/stripe.<mode>.json`; the signing secret goes to `~/.config/qrcardapio/stripe-webhook-secret.<mode>` (mode 600) and is never printed. Amounts come from the commercial catalog; after a price change, create new prices and links (a new catalog version) and commit the regenerated JSON.
- **Configuration**: `STRIPE_LINKS=live|sandbox` selects the embedded catalog (`include_str!`), and `STRIPE_WEBHOOK_SECRET_FILE` (or `STRIPE_WEBHOOK_SECRET`) holds the secret. At start-up every link amount is compared with `catalog().entry_quote(cycle)`, the currency must be `brl`, sandbox URLs must be `test_` URLs and live URLs must not; any mismatch stops the server. `STRIPE_SECRET_KEY` is optional and, when present, must match the environment. A binary older than this mode ignores these variables, so a rollback disables Stripe instead of failing to start.
- **Checkout**: only the entry offer (QR Menu) is sold through links. The contract is reserved exactly as in API mode, then `billing_checkouts.checkout_url` = link URL + `?client_reference_id=<reference>` with `checkout_id` empty. The browser still sends only `offer` and `plan`. While the link is unpaid, the owner can choose another period (`POST /dashboard/billing/checkout/discard` closes the unpaid link).
- **Webhook**: events that are not ours are acknowledged with `200` and ignored: a checkout session, subscription or invoice is ours when its metadata (for invoices `parent.subscription_details.metadata`) has `app=qrcardapio` or a UUID `reference`. `checkout.session.completed` matches the reserved row by `client_reference_id`. If that link had been discarded and nothing else is paid, the paid link wins: the unpaid replacement closes and the paid reference reopens. If another checkout is already paid, the session is logged (`warn`, session id only) for a manual refund and cancellation in the Stripe Dashboard. Coverage still requires `invoice.paid` with exactly the contract amount.
- **Refunds and disputes** without the API: `invoice_payment.paid` stores `stripe:pi_… → stripe:in_…` in `billing_stripe_invoice_payments`. `charge.refunded` and `charge.dispute.*` use that mapping. A fact that arrives first waits in `billing_pending_payment_changes` under the payment intent and is applied when the mapping arrives. Charge and invoice-payment events of the other product cannot be told apart; their rows are inert.
- **Owner actions**: cancel, card update and receipts happen in the Stripe customer portal (`billing.manage_stripe` button, login by e-mail). The in-app cancel and reconcile actions answer `422 error.billing_manage_with_provider`. After payment, Stripe redirects to `/dashboard/billing?stripe=success&session_id=…`; the page shows a notice and ignores the session id (the webhook is the only source of truth).

## Webhook

Endpoint `POST /webhooks/stripe`. Verification: split `Stripe-Signature` on commas, take `t` and every `v1`, compute HMAC-SHA256 of `"{t}.{raw body}"` with the endpoint secret, compare in constant time, reject when `|now − t| > 300 s`. Events whose `livemode` differs from the configured environment are rejected. Deduplication key: `stripe:<evt_id>`. Subscribe to: `checkout.session.completed`, `checkout.session.expired`, `checkout.session.async_payment_succeeded`, `customer.subscription.created`, `customer.subscription.updated`, `customer.subscription.deleted`, `invoice.paid`, `invoice_payment.paid` (required without an API key), `charge.refunded`, `charge.dispute.created`, `charge.dispute.closed`. The setup script also subscribes `checkout.session.async_payment_failed` and `invoice.payment_failed`, which are acknowledged and ignored (the subscription status carries the consequence).

## Brazil notes

BRL has two decimals and a minimum charge of R$ 0,50. Brazilian accounts accept Visa and Mastercard cards; payouts are automatic and daily. Stripe Pix (Pix Automático for subscriptions) is invite-only for Brazilian accounts and Boleto has no refunds or chargebacks; neither is enabled here.

## Open items (not verified in Stripe's documentation)

- Whether the signing key is the full `whsec_…` string (official SDKs use it as-is; we do too).
- HTTP status returned with `idempotency_error`.

References: [API versioning](https://docs.stripe.com/api/versioning) · [Checkout Sessions](https://docs.stripe.com/api/checkout/sessions/create) · [Subscriptions](https://docs.stripe.com/api/subscriptions/object) · [Invoices](https://docs.stripe.com/api/invoices/object) · [Invoice payments](https://docs.stripe.com/api/invoice-payment/list) · [Webhook signatures](https://docs.stripe.com/webhooks#verify-manually) · [Event types](https://docs.stripe.com/api/events/types) · [Billing webhooks](https://docs.stripe.com/billing/subscriptions/webhooks)
