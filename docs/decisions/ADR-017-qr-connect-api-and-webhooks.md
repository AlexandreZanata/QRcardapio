# ADR-017 — QR Connect API, Scopes, Credentials, and Outbound Webhooks

- **Status**: Accepted (`internal_preview` since 2026-12-26)
- **Date**: 2026-12-25
- **Scope**: Phase 11 — QR Connect (`docs/modules/CONNECT.md`, `contracts/modules/connect.json`)

## Context

QR Connect sells programmatic access to an establishment's data through a versioned REST API (`/api/v1/*`) and signed outbound webhooks while preserving the free MCP connector (`/mcp`) and internal app APIs unchanged. Before moving `connect` from `planned` to `development`, the open architectural decisions in `docs/modules/CONNECT.md` needed to be closed cleanly.

## Decisions

1. **Contracted Read Scopes (`contracts/connect/scopes.json`)**
   - MVP scopes are `catalog.read`, `orders.read`, and `payments.read`, checked for parity against `domain::connect::ConnectScope`.
   - None of these scopes expose consumer personal data (names, phones, emails, addresses, or notes). `orders.public_id` is left out because it opens the consumer's tracking page. All monetary amounts are integer `*_centavos`.
   - Only resources that exist today are exposed: establishment profile, catalog (categories, cursor-paginated products, variations, add-on groups/options), orders and items, and order payments.

2. **Credentials, Revocation, and Member Removal**
   - Secrets use format `qrc_<16 hex prefix>_<64 hex secret>` (64-bit lookup prefix, 256-bit CSPRNG secret).
   - Plaintext is displayed exactly once in a `Cache-Control: no-store` response to the issuing `POST` (never persisted, never logged, never placed in cookies or URLs).
   - SQLite stores only `prefix`, `secret_hash` (SHA-256 hex), and `last4`. Verification uses constant-time comparison (`subtle`).
   - Removing the creating member from `establishment_members` revokes all active credentials they created via an `AFTER DELETE` SQLite trigger and is additionally enforced at authentication time.

3. **Dashboard Read Access and Post-Expiry Webhook Disable/Delete**
   - Added `connect.integrations.view` (`owner`, `manager`, no capability, `after_expiry: allow`) for `GET /dashboard/integrations/credentials` and viewing request/delivery logs.
   - Added `connect.webhook.disable` (`owner`, no capability, `after_expiry: allow`) for disabling or deleting a webhook endpoint after expiry or during suspension.
   - Issuing/revoking credentials and configuring webhooks remain `owner`-only per `authorization-rules.json`.

4. **Recoverable Webhook Signing Secrets**
   - Optional environment variable `CONNECT_WEBHOOK_MASTER_KEY` (64 hex chars / 32 bytes) is loaded in `src/config/connect.rs` with redacted `Debug`. When unset, webhooks stay unavailable with an explicit dashboard message.
   - Endpoint secrets are derived deterministically as `whsec_<hex(HMAC-SHA256(master_key, "qrcardapio:connect:webhook:v1:" || establishment_id || ":" || endpoint_id || ":" || secret_version))>`, so no plaintext endpoint secret is stored in SQLite.
   - Rotating a secret bumps `secret_version` and keeps `previous_secret_version` valid for 24 hours. Headers carry `X-QRCardapio-Signature: t=<unix>,v1=<hex>[,v1=<prev_hex>]` over `"{t}.{raw_body}"`.
   - The rotation form sends the version it replaces, and the update applies only to that version. A repeated request during the overlap returns the secret already issued. A second rotation would drop the secret the receiver still uses, and an error would hide the new one from an owner who double-clicked.

5. **Outbox Enqueue vs. Async Delivery and SSRF Pinning**
   - The `connect.webhooks` consumer inside `application::commerce::worker::CONSUMERS` only writes idempotent `connect_webhook_deliveries` rows (`UNIQUE (endpoint_id, event_id)`) within the outbox transaction after re-checking `OperationalStatus::Active` and `connect.webhook.manage`.
   - A separate async sender handles HTTP delivery with bounded concurrency (8 in the process, 2 per establishment), DNS timeout 3 s, connect timeout 3 s, total timeout 10 s, HTTPS only, no redirects, `no_proxy`, response body capped at 1 KiB, and exponential backoff counted from each response (max 8 attempts / 24 h window).
   - Each send is its own task and frees its slot when it ends. A batch that waited for all its sends would let one slow endpoint delay every establishment. Later events of an aggregate wait while an earlier one is retried for the same endpoint.
   - An endpoint is disabled only when a delivery gives up and at least the last 5 attempts to the endpoint failed. Counting raw failures alone would disable it within seconds when several events are due during a short outage.
   - The consumer resolves `connect.webhook.manage` with the Entitlement Engine inside the outbox transaction. Outbox handlers are plain functions, so `worker::consumers(enforcement)` selects the handler for the billing mode of the deployment.
   - Request-log writes, retention and the dead-lettering of deliveries that never left within 24 h run in a separate maintenance task.
   - DNS resolution rejects loopback, private, link-local (including `169.254.169.254`), CGNAT, unspecified, multicast, documentation, benchmarking, reserved/broadcast, and all IPv4-mapped/embedded IPv6 addresses, and pins the validated `SocketAddr`s via `reqwest::ClientBuilder::resolve_to_addrs` to defeat DNS rebinding. Loopback HTTP is possible only via the test-only `WebhookSender::for_loopback_tests` constructor, never via environment variables.

6. **Idempotency Storage Deferred Until First Write Route**
   - All MVP `/api/v1/*` endpoints are read-only `GET` routes. To avoid shipping dead storage and middleware, `connect_idempotency_records` and `Idempotency-Key` enforcement are deferred until the first non-GET `/api/v1/*` route is introduced.

7. **API Isolation and OpenAPI Generation**
   - `/api/v1/openapi.json` is generated from the single `API_ROUTES` table that also mounts the Axum routes and selects the required scope, and is verified against the live router in `tests/connect.rs`.
   - `/api/v1/*` accepts `Authorization: Bearer` only, never reads or sets cookies, disables CORS, enforces per-credential (60/min) and per-establishment (120/min) GCRA rate limits (`429` + `Retry-After`) before authorization, logs metadata via a bounded batching channel, and returns `application/problem+json`. Calls answered `429` and calls with a revoked or expired credential spend no call limit, so each credential logs at most one of them a minute.
   - An IP address with 30 failed authentications in a minute is answered `429` before the credential lookup. Only failures count, so integrations that share an address are not slowed down by valid traffic. A revoked or expired key with the right secret is not a guess: it spends its own per-credential limit, so an old key still in use does not block the other integrations of a shared address.
   - `last_used_at` is written at most once a minute per credential, so API reads stay out of the SQLite write lock.
   - Existing MCP code (`src/**/mcp*`) and grants (`menu.read`, `menu.write`) remain untouched.

## Consequences

- Connect shipped in `development` (`GrantPolicy::Never`) and moved to `internal_preview` on 2026-12-26: an operator grants it to each establishment.
- No new crate dependencies were added.
- Write APIs and `IdempotencyRecord` remain cleanly scoped to future phases.
