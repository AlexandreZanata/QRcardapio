# ADR-018 — Custom domains (add-on `custom_domain`)

- **Status** Accepted (implementation in `development`, not sellable)
- **Date** 2026-12-25
- **Related contracts** [addons.json](../../contracts/commercial/addons.json), [capabilities.json](../../contracts/entitlements/capabilities.json), [authorization-rules.json](../../contracts/entitlements/authorization-rules.json), [registry.json](../../contracts/events/registry.json), [CustomDomainChanged.v1.json](../../contracts/events/schemas/CustomDomainChanged.v1.json)
- **Related docs** [WHITE_LABEL.md](../architecture/WHITE_LABEL.md)

## Context

Phase 12 introduces custom domains so an establishment can serve its published static menu from an owned hostname (for example `cardapio.restaurante.com.br`) while keeping login, dashboard, admin, MCP, and billing webhooks strictly on the platform origin. The add-on `custom_domain` (`branding.custom_domain`, operation `branding.custom_domain.configure`, owner only, `after_expiry: deny`, R$ 14,90/month in catalog version 1) moves one lifecycle step from `planned` to `development`.

Three technical constraints govern this repository:

1. No new dependencies may be added to `Cargo.toml` (there is no DNS client crate for TXT queries).
2. Public requests must serve published snapshots from disk with zero SQLite queries.
3. On-demand TLS (Caddy `ask`) must never become an unauthenticated certificate-issuance or SSRF vector.

## Decision

1. **Lifecycle gate**: `custom_domain` moves from `planned` to `development`. All dashboard routes (`/dashboard/domains*`) call `authorize_with_catalog(..., Operation::ConfigureCustomDomain, ...)` using `state.commercial_catalog`, so no establishment can use the feature while it remains in `development`.
2. **Hostname validation and ownership**:
   - Hostnames are normalized (ASCII lowercase, trailing dot stripped, 4–253 chars, valid LDH labels, must contain a dot).
   - Schemes, paths, ports, userinfo, IP literals, punycode (`xn--`), internal/reserved suffixes (`.localhost`, `.local`, `.internal`, `.arpa`, `.invalid`, `.home.arpa`), platform domains (`qrcardapio.com.br`, `qrcardapio.com`, `qrcardapio.net`, `qrcardapio.app`, and the host from `PUBLIC_BASE_URL`), and hyphen/confusable lookalikes containing `qrcardapio`, `qcardapio` or `qrcardapo` are rejected.
   - A hostname is exclusive only among `verified` rows (partial unique index), so a pending row cannot squat somebody else's domain; one establishment cannot list it twice. Whoever proves control takes it over: the previous verified row becomes `revoked` in the same transaction, with a `CustomDomainChanged` event for its owner. Each establishment is capped at 5 configured domains.
   - Each domain receives a 32-byte CSPRNG `verification_token` (URL-safe base64).
3. **Verification method (no DNS crate)**:
   - Verification sits behind the `DomainVerifier` trait on `AppState` so tests inject deterministic fakes without network access.
   - Because `Cargo.toml` has no DNS TXT lookup crate, production uses `WellKnownHttpVerifier` against `/.well-known/qrcardapio-domain-verification`.
   - It tries HTTPS (port 443) first and falls back to HTTP (port 80).
   - **Limitation: a hostname without its own web server cannot be verified.** The token must be published by the server that currently answers for the hostname. The platform deliberately does not serve it, otherwise anyone could verify a domain that merely points here. An owner who only has DNS (no website), or who already pointed the domain to the platform, is stuck until DNS TXT lookup exists. This is an open gate before `internal_preview`.
   - Hostile-target SSRF protections apply to every attempt: resolve via `tokio::net::lookup_host` (3 s timeout), reject if empty or if *any* returned IP is non-public (loopback, private, link-local, CGNAT, multicast, unspecified, documentation, benchmarking, reserved, `0.0.0.0/8`, anything outside IPv6 global unicast, 6to4, Teredo, or IPv4-mapped equivalents), pin the validated socket address in `reqwest` (preventing DNS rebinding), disable redirects and proxies, enforce 3 s connect / 5 s total timeouts, cap the body at 256 bytes, require HTTP `200`, and compare the trimmed body with `constant_time_eq`.
   - When a DNS resolver dependency is approved in a later phase, `_qrcardapio.{domain}` TXT verification can be added as another `DomainVerifier` strategy without changing the database schema or handlers.
4. **Zero-DB host-based routing**:
   - A bounded in-memory `CustomDomainHostMap` (capped at 10 000 entries) maps every verified hostname to its establishment slug and marks the entitled, published and operationally active ones.
   - The map is refreshed on domain verification/removal and every 60 s by `src/jobs.rs`, so expiry or suspension evicts routes automatically.
   - A verified host that is unpublished, unentitled or suspended stays in the map as inactive: `/` and `/c/{slug}` answer `307` to the platform `/c/{slug}` and everything else is `404`, so platform pages never appear on it. A removed domain leaves the map. Its certificate can stay cached in Caddy for weeks, so the on-demand site must mark its requests with `X-QR-Custom-Site: 1` (see the runbook): a marked request for a name outside the map is always `404`. Unmarked requests for unknown names are platform requests and behave as before.
   - A middleware serves matched hosts solely for `GET`/`HEAD` requests to `/`, `/index.html`, `/static/*`, `/favicon.ico`, `/apple-touch-icon.png`, and that establishment's own `/c/{slug}` assets/product pages, returning `404` for `/login`, `/dashboard`, `/admin`, `/mcp`, `/webhooks`, `/internal`, and any other slug. Responses carry the exact same strict CSP headers. The "QR Cardápio" link in the menu footer is absolute (`PUBLIC_BASE_URL`), because `/` on a custom host is the menu itself.
5. **Internal Caddy `ask` endpoint**:
   - `GET /internal/tls/ask?domain={hostname}` rejects any request that is missing `ConnectInfo`, arrives from a non-loopback/non-private socket peer, or carries `X-Forwarded-For`, `Forwarded`, or `CF-Connecting-IP`. The peer is always Caddy, so the limit (60/min) is keyed by hostname for verified domains and shared by all other names: random names cannot use up the budget of a verified domain.
   - It returns `200` only when the domain is normalized, exists with `status = 'verified'`, its establishment holds `branding.custom_domain`, and `operational_status = 'active'`; otherwise it returns `403` with `Cache-Control: no-store`.
   - `deploy/vps/qrcardapio.caddy.example` and `Caddyfile` are left unchanged; the on-demand TLS Caddy configuration is documented in `docs/operations/RUNBOOK.md`.
6. **Outbox audit**:
   - Adding, verifying, revoking (takeover) and removing domains append `CustomDomainChanged` (v1) in the same transaction, carrying only `domain_id` and `action` (no hostname, token, or PII).
7. **Canonical URLs**:
   - A domain is verified on the owner's old server, before DNS points here. The canonical URL and JSON-LD therefore use `https://{hostname}` only when the domain is verified, entitled, active **and** has reached the platform at least once (`custom_domains.served_at`). The host middleware notes the first request in memory and the 60 s job persists it, so public requests still make no SQLite query. A new verification clears `served_at`.
   - The same rule applies to dashboard, MCP and `republish-all` publications; a failed lookup fails the publication. `/c/{slug}` continues serving permanently for printed QR Codes.
   - `published_canonical_origins` records the custom origin written into each live menu. The 60 s job re-renders a live menu when that origin is no longer the right one (first visit through the domain, removal, takeover, suspension, expiry). A menu with a pending draft is skipped, because re-rendering would publish the draft: its canonical changes at the owner's next publication.
   - Accepted limit: a forged `Host` header can set `served_at` early, but only for a hostname whose control was already proven by its owner.

## Release gates (before moving past `development`)

- DNS TXT verification exists (see the limitation above). Required before `internal_preview`.
- `tests/custom_domains.rs` passes: hostname normalization, platform/lookalike refusal, uniqueness, token generation, fake verifier success/failure, SSRF IP classifier, lifecycle denial in `development`, manager/expiry/suspension denials, CSRF, cross-tenant `404`, internal `ask` reachability, gating and per-name budget, host-based snapshot serving with SQLite closed, platform-surface blocking on custom hosts, canonical URL following the domain that really serves the menu, and outbox event privacy.
- `tests/commercial_contracts.rs` and `tests/i18n.rs` pass.
- Caddy `on_demand_tls` block reviewed on staging with `/internal/*` unreachable from the internet and `X-QR-Custom-Site` set on the on-demand site only.
- Manual pilot verifying real domain onboarding, HTTP/HTTPS well-known verification, ACME rate limits, and renewal revocation after expiry/suspension.
- Stripe billing flow for `addon:custom_domain` validated in sandbox before `beta` (ADR-014).

## Consequences

- No new crates or runtime processes are required.
- Public menu serving stays zero-DB on custom domains as well as `/c/{slug}`.
- DNS TXT verification remains deferred until a DNS crate is approved; HTTP/HTTPS well-known verification is secure against SSRF and rebinding.
