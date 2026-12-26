# ADR-018 — Custom domains (add-on `custom_domain`)

- **Status** Accepted (`internal_preview` since 2026-12-26, not sellable; access only through an operator grant)
- **Date** 2026-12-25
- **Related contracts** [addons.json](../../contracts/commercial/addons.json), [capabilities.json](../../contracts/entitlements/capabilities.json), [authorization-rules.json](../../contracts/entitlements/authorization-rules.json), [registry.json](../../contracts/events/registry.json), [CustomDomainChanged.v1.json](../../contracts/events/schemas/CustomDomainChanged.v1.json)
- **Related docs** [WHITE_LABEL.md](../architecture/WHITE_LABEL.md)

## Context

Phase 12 introduces custom domains so an establishment can serve its published static menu from an owned hostname (for example `cardapio.restaurante.com.br`) while keeping login, dashboard, admin, MCP, and billing webhooks strictly on the platform origin. The add-on `custom_domain` (`branding.custom_domain`, operation `branding.custom_domain.configure`, owner only, `after_expiry: deny`, R$ 14,90/month in catalog version 1) moves one lifecycle step from `planned` to `development`, and on 2026-12-26 one more to `internal_preview`, after DNS verification was added.

Three technical constraints govern this repository:

1. No new dependencies may be added to `Cargo.toml` (there is no DNS client crate for TXT queries, so TXT records are read over HTTPS with the existing HTTP client).
2. Public requests must serve published snapshots from disk with zero SQLite queries.
3. On-demand TLS (Caddy `ask`) must never become an unauthenticated certificate-issuance or SSRF vector.

## Decision

1. **Lifecycle gate**: all dashboard routes (`/dashboard/domains*`) call `authorize_with_catalog(..., Operation::ConfigureCustomDomain, ...)` using `state.commercial_catalog`, so an establishment needs an explicit grant while the add-on is in `internal_preview`.
2. **Hostname validation and ownership**:
   - Hostnames are normalized (ASCII lowercase, trailing dot stripped, 4–253 chars, valid LDH labels, must contain a dot).
   - Schemes, paths, ports, userinfo, IP literals, punycode (`xn--`), internal/reserved suffixes (`.localhost`, `.local`, `.internal`, `.arpa`, `.invalid`, `.home.arpa`), platform domains (`qrcardapio.com.br`, `qrcardapio.com`, `qrcardapio.net`, `qrcardapio.app`, and the host from `PUBLIC_BASE_URL`), and hyphen/confusable lookalikes containing `qrcardapio`, `qcardapio` or `qrcardapo` are rejected.
   - A hostname is exclusive only among `verified` rows (partial unique index), so a pending row cannot squat somebody else's domain; one establishment cannot list it twice. Whoever proves control takes it over: the previous verified row becomes `revoked` in the same transaction, with a `CustomDomainChanged` event for its owner. Every other row of that hostname also gets a new token, because TXT records coexist and an old record would let the previous holder take the domain back. Each establishment is capped at 5 configured domains.
   - Each domain receives a 32-byte CSPRNG `verification_token` (URL-safe base64).
3. **Verification methods (no DNS crate)**:
   - Verification sits behind the `DomainVerifier` trait on `AppState` so tests inject deterministic fakes without network access.
   - Production uses `OwnershipVerifier`, which accepts either proof and tries DNS first.
   - **DNS (recommended)**: `DnsTxtVerifier` looks for a TXT record named `_qrcardapio.{hostname}` with the value `qrcardapio-verification={token}`. It asks Cloudflare's public resolver over HTTPS (`https://cloudflare-dns.com/dns-query`, JSON answer), accepts only TXT records whose own name matches (a CNAME of that name is not followed), caps the answer at 64 KiB, disables redirects and proxies, uses 3 s connect / 5 s total timeouts and compares in constant time. The resolver receives the hostname and nothing about the establishment.
   - **File**: `WellKnownHttpVerifier` reads the token from `/.well-known/qrcardapio-domain-verification` on the server that currently answers for the hostname. It tries HTTPS (port 443) first and falls back to HTTP (port 80).
   - The platform deliberately does not serve the file, otherwise anyone could verify a domain that merely points here. An owner without a website, or who already pointed the domain to the platform, uses the DNS record.
   - Hostile-target SSRF protections apply to every file attempt: resolve via `tokio::net::lookup_host` (3 s timeout), reject if empty or if *any* returned IP is non-public (loopback, private, link-local, CGNAT, multicast, unspecified, documentation, benchmarking, reserved, `0.0.0.0/8`, anything outside IPv6 global unicast, 6to4, Teredo, or IPv4-mapped equivalents), pin the validated socket address in `reqwest` (preventing DNS rebinding), disable redirects and proxies, enforce 3 s connect / 5 s total timeouts, cap the body at 256 bytes, require HTTP `200`, and compare the trimmed body with `constant_time_eq`.
   - After verification the page shows the A record to create, with the address of `CUSTOM_DOMAIN_IPV4`, until the first visit arrives, and keeps those values inside a closed disclosure afterwards (reminding owners to publish the menu before testing while it is unpublished). The platform hostname is behind the Cloudflare proxy, which does not know customers' names, so a CNAME to it cannot work: the record must reach the origin server directly, and this reveals its address to the owners of the add-on. When the variable is unset, the page tells the owner to ask support.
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

## Release gates

Met for `internal_preview`:

- DNS TXT verification exists.
- `tests/custom_domains.rs` passes: hostname normalization, platform/lookalike refusal, uniqueness, token generation, fake verifier success/failure, SSRF IP classifier, lifecycle denial in `development`, manager/expiry/suspension denials, CSRF, cross-tenant `404`, internal `ask` reachability, gating and per-name budget, host-based snapshot serving with SQLite closed, platform-surface blocking on custom hosts, canonical URL following the domain that really serves the menu, and outbox event privacy.
- `tests/commercial_contracts.rs` and `tests/i18n.rs` pass.
- The Caddy `on_demand_tls` block of the runbook was rehearsed on 2026-12-26 with the real binary and a Caddy v2.10.2 container with an internal certificate authority: a certificate only for the verified name, the menu served, platform routes and `/internal/*` answered `404`, the canonical URL moved after the first visit and returned after the grant was revoked, and a removed name with a cached certificate answered `404`.
- The block has been on the production Caddy (v2.11.2), which other sites share, since 2026-12-26, and `CUSTOM_DOMAIN_IPV4` is set. All 17 names of the other blocks kept their answers and certificates, and a name that nobody proved gets no certificate.

Open, required before `beta`:

- Manual pilot with a real domain and public certificates: onboarding by DNS and by file, ACME rate limits, and refused renewal after expiry or suspension.
- Stripe billing flow for `addon:custom_domain` validated in sandbox (ADR-014).

## Consequences

- No new crates or runtime processes are required.
- Public menu serving stays zero-DB on custom domains as well as `/c/{slug}`.
- DNS verification depends on a public resolver outside the platform. When it does not answer, the owner sees that reason and tries again, or uses the file.
