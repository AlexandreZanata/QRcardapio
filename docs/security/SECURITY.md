# Security Architecture

## Threat Model & Core Mitigations

| Threat | Mitigation | Implementation |
|---|---|---|
| Weak or leaked passwords | Argon2id (`m=19456, t=2, p=1`) + constant timing on unknown email via dummy verify; bounded `Semaphore(2)` + `spawn_blocking`. | `src/infrastructure/security/mod.rs` |
| Session hijacking / fixation | 32-byte CSPRNG tokens (`getrandom`), SHA-256 hashed in SQLite; rotated on every login/register; `HttpOnly`, `SameSite=Lax`, `Secure` (prod); 7-day expiry + hourly prune. | `src/application/auth.rs`, `src/http/middleware/auth.rs` |
| CSRF on state-changing requests | Per-session random `_csrf` token verified in constant time (`subtle::ConstantTimeEq`) on every authenticated `POST`. | `verify_csrf` in `src/http/middleware/auth.rs` |
| Cross-tenant IDOR | `TenantContext` resolves `establishment_id` strictly from `establishment_members`; all SQL queries filter `AND establishment_id = ?`; `insert/update_product` verifies `category_id` belongs to the same tenant. | `src/infrastructure/database/queries/*.rs` |
| Brute-force & registration spam | IP-keyed `governor` GCRA limiters (`/login` 10/min, `/register` 5/min + hidden honeypot, `/reset-password` 5/min), per-account upload limit (20/min), and per-account OCR limit (10/min). | `src/infrastructure/security/rate_limit.rs` |
| XSS & script injection | Askama auto-escaping (`&#60;`/`&#62;`/`&#34;`/`&#39;`), JSON `</` escaping, strict CSP (`script-src 'self'; style-src 'self'`). | `src/http/middleware/security_headers.rs` |
| Malicious image/PDF uploads / SVG XSS / EXIF leaks | 2 MiB logo / 5 MiB product / 10 MiB OCR photo / 15 MiB OCR PDF caps; magic-byte checks (JPEG/PNG/WebP/%PDF-); dimension bounds; EXIF-stripping decode+re-encode; isolated `TempDir` + `Semaphore(1)` + timeouts + no-shell subprocess invocation for `tesseract`/`pdftotext`/`pdftoppm`. | `src/infrastructure/assets/mod.rs`, `src/infrastructure/ocr/` |
| Path traversal | `resolve_safe_subpath` rejects `..`, `/`, `\`, leading `.`, null bytes; `Slug::validate_existing` restricts slugs to `[a-z0-9-]`. | `src/infrastructure/storage/mod.rs` |

## Account Recovery (Pilot Phase)

No external SMTP dependency is required for the MVP. An operator with server CLI access issues a single-use 1-hour recovery token:
```bash
qrcardapio admin reset-token --email owner@example.com.br
```
Redeeming the token at `/reset-password` updates the password hash and revokes all active sessions atomically.

## LGPD Data Minimization

Only the owner's email, hashed password, preferred locale, and public business menu data are collected. Customers scanning public QR Codes never create accounts, submit personal data, or trigger tracking cookies or database writes.

## Pagamentos e publicação estática

O checkout do plano mensal fica no domínio Asaas. As ações do painel exigem `TenantContext`, papel de proprietário, `_csrf` e limite de seis ações por minuto por estabelecimento. Apenas o webhook autenticado ou uma conciliação feita no servidor associa a assinatura ao checkout. O webhook verifica um segredo separado em tempo constante, limita o corpo a 64 KiB e deduplica por identificador de evento e ambiente. Os dados de cartão e de cadastro do pagador ficam no Asaas. O Caddy bloqueia `/c/.tmp` e seus descendentes para preservar a visibilidade atômica dos arquivos de publicação.

A verificação de 23/11/2026 incluiu o RustSec atualizado, o Gitleaks com saída redigida, a configuração do proxy e 32 testes automatizados. O RustSec não reportou vulnerabilidades nas dependências auditadas e manteve avisos de falta de manutenção em `basic-toml 0.1.10` e `chrono 0.4.45`. Os dois alertas do histórico Git correspondem a senhas fictícias nos testes de cadastro. A suíte cobre autenticação, autorização, CSRF, isolamento multi-tenant, verificação de uploads e publicação, rejeição de webhook sem token e reentrega de eventos financeiros.

## MCP para aplicativos de IA

A autorização delega acesso de proprietário a um estabelecimento por vez. Identidades e callbacks oficiais são pré-cadastrados. O fluxo exige PKCE S256, código de uso único, consentimento com CSRF e tokens vinculados ao recurso. O endpoint aceita bearer no cabeçalho e limita corpo, taxa por origem de autenticação e taxa de ferramentas por estabelecimento. Os dados e as credenciais de cobrança ficam fora das ferramentas. As escritas MCP são limitadas ao rascunho e verificam a versão de cada item. Logs HTTP registram o caminho sem os parâmetros de consulta do OAuth.

## Identidade Google

O fluxo usa PKCE S256, estado de uso único vinculado ao cookie e nonce assinado. O servidor exige assinatura do Google e valida emissor, destinatário e validade antes de abrir uma sessão. Contas existentes só recebem um vínculo depois de autenticação local, verificação de CSRF e conferência do mesmo e-mail na sessão que iniciou o vínculo. A identidade persistida usa o `sub` estável. A recuperação assistida continua exigindo que o suporte verifique o titular.

[Controles do fluxo Google](../architecture/GOOGLE_AUTH.md)

## Provedores de cobrança (Asaas, Stripe, Inter)

- Webhooks: Asaas por token dedicado; Stripe por assinatura HMAC-SHA256 do corpo bruto com tolerância de 300 s e verificação de `livemode`; Inter por segredo no caminho e nova consulta de cada cobrança via mTLS antes de alterar a cobertura (o Inter não assina callbacks). O certificado de cliente do Inter pode ser exigido no Caddy ([runbook](../operations/RUNBOOK.md#banco-inter)).
- Credenciais: chaves e segredos apenas em variáveis de ambiente; certificado e chave do Inter em arquivos `0400` do usuário do serviço, validados na inicialização. Nada disso é registrado em log.
- Traces HTTP registram o padrão de rota do Axum e usam `<unmatched>` para rotas desconhecidas. O caminho e a consulta da requisição ficam fora do trace, preservando o segredo do callback do Inter.
- Valores: o navegador envia apenas oferta, ciclo e forma de pagamento; o total vem do contrato.
- LGPD: CPF/CNPJ e endereço do pagador (Pix/boleto) ficam em `billing_payer_profiles`, somente o proprietário altera, a tela mostra o documento mascarado, nunca entram em eventos ou logs, e o boleto em PDF é buscado sob demanda sem armazenamento.

## Commerce Core

Catalog options, published snapshots and order records are scoped by establishment. Composite foreign keys prevent cross-tenant links. The order engine uses IDs and quantities to resolve product names and prices from the current published snapshot. Order outbox payloads use strict schemas with enumerated reason codes and exclude personal data. Future channel entry points must resolve the tenant server-side and enforce the relevant commercial operation before using these internal services.

The public option preference uses `TenantContext`, CSRF and the existing `menu.draft.edit` authorization rule. Menu publication reads the preference and catalog under the same tenant scope. Askama escapes the names and translations before writing the static snapshot.

Increment 2 dashboard writes verify CSRF and apply the existing entitlement engine with tenant context. Customer and address data are scoped by composite keys and private dashboard paths. Customer export and erasure are owner-only operations, with responses served using `no-store`. Erasure removes address and personal delivery data in one write transaction while preserving amounts, items, states and the retained neighborhood label.

Checkout expects a UUID v4 idempotency key. The attempt table stores its SHA-256 and a keyed digest of the request instead of a second copy of customer input. Offline payment recording checks tenant membership and the payment machine, with immutable audit history and no payment provider credentials or online payment methods.

Checkout compares a submitted quote breakdown to amounts recomputed from the published snapshot and trusted channel inputs. The fingerprint binds the submitted confirmation fields. The expiry worker isolates each order's rejection and reports the order identifier and error key when another attempt is needed.

Web Push endpoints and key material are scoped to the opted-in staff member and excluded from event payloads and diagnostics. The sender restricts destinations to supported HTTPS push service domains, disables redirects and proxies, encrypts payloads, and signs VAPID requests with a separately configured private key file. Removing the membership also removes its subscriptions and pending deliveries. The platform outbox diagnostic route uses `AdminContext` and `Cache-Control: no-store`.

Outbox replay also requires `AdminContext` and a session-bound CSRF token. The request identifies the exact consumer, event and observed generation. The application verifies that the registered consumer still subscribes to that event type. The audit stores the admin account ID, event sequence, consumer, time and prior error key.

## QR Delivery

Storefront writes use same-origin JSON, bounded request bodies, IP rate limits, and a per-store phone limit for new checkout attempts. An idempotent replay returns the original result. Tracking requires the opaque order ID and returns no customer identity, contact or delivery address. Cancelling additionally requires the secret token issued in the receipt. Tracking and receipts send `Cache-Control: no-store`; the worker never caches API responses.

Staff routes scope reads and writes to authenticated establishment members and verify CSRF on every mutation. Payment and order permissions use Commerce Core’s state machines and Delivery operations. Push endpoints reuse Commerce Core’s restricted provider validation and send only order references. Tenant-scoped customer export and erasure cover checkout notes and the matching phone block. Erasure clears them in the same transaction as the customer link and personal address fields. The HTTP regression verifies that the same phone number and its block in another establishment are preserved. Retained order and payment events contain no personal details.

## QR Analytics

All `/dashboard/analytics/*` routes extract `TenantContext`, emit `Cache-Control: no-store`, and call `authorize_with_catalog(...)` (`analytics.report.advanced` or `analytics.import.run`). Every `POST` verifies `_csrf`. Account-keyed rate limiter `analytics_account` caps CSV import uploads and export generation at 10 requests per minute per account.

- **CSV imports**: 6 MiB multipart body limit, 5 MiB UTF-8 file cap, NUL-byte rejection, 50,000-row limit, strict column whitelist (unknown columns such as CPF or customer names are rejected), no formula evaluation, parsing on `spawn_blocking` behind `Semaphore(1)`, and 500,000 applied rows max per establishment.
- **CSV exports**: generated from pre-aggregated rows only, formula injection neutralized by `domain::csv::text_cell` (shared with Delivery CSV exports), stored outside public roots in `DATA_DIR/analytics-exports/{establishment_id}/{id}.csv` via `resolve_safe_subpath`, served only to authorized tenant members, capped at 20 active files per establishment, and swept after 7 days (orphan files removed after 1 hour). `GET /dashboard/analytics/operations.csv` streams directly in memory with `data.export` (`owner` only) plus `analytics.report.advanced`.
- **Operations privacy & Connect API double authorization**: aggregates store only opaque station, courier and register ids (no names, emails or PII). Courier breakdowns are restricted to owner/manager dashboard views and owner-only direct CSV downloads; `GET /api/v1/reports/{sales,channels,products,times}` enforces `connect.api.call` + scope `analytics.read` + `analytics.report.read` (`analytics.reports.advanced`) before query parsing and never exposes courier, operator, register, cash session or consumer data.
- **Privacy and event ingestion**: `consumer.rs` ignores `wallet_id` fields, logs only the event type on JSON parse failures, and stores no personal data. `MenuViews` stores no cookies, IP addresses or user agents; `User-Agent` is inspected in memory only and discarded.

## Phase 12 — Custom domains, multi-unit, and ephemeral courier location

- **Custom domains (`internal_preview`, ADR-018)**:
  - Hostnames are strictly normalized and checked against platform domains, reserved internal suffixes, IP literals, punycode (`xn--`), and brand lookalikes. Only verified rows are unique, so pending rows cannot squat a domain; proving control revokes the previous holder in the same transaction. Capped at 5 per establishment.
  - Ownership is proven by a DNS TXT record (`DnsTxtVerifier`) or a file on the current site (`WellKnownHttpVerifier`). The DNS lookup goes over HTTPS to one fixed public resolver (Cloudflare), which receives only the hostname; the answer is capped at 64 KiB and only records with the exact name count.
  - The file check tests every resolved IP with `is_public_routable_ip` (blocking loopback, private, link-local, CGNAT, multicast, doc, benchmarking, reserved, `0.0.0.0/8`, non-global or tunneled IPv6, unspecified, and IPv4-mapped non-public addresses), pins the validated `SocketAddr` against DNS rebinding, disables redirects/proxies, caps bodies at 256 bytes, uses short timeouts, and compares tokens in constant time.
  - `/internal/tls/ask` fails closed if `ConnectInfo` is missing, peer IP is non-loopback/non-private, or any forwarding header (`X-Forwarded-For`, `Forwarded`, `CF-Connecting-IP`) is present. It is rate limited (60/min) per verified hostname; all other names share one budget, so random names cannot block a verified domain.
  - Custom hosts serve only that establishment's static snapshot and `/static/*` from disk with zero SQLite queries and identical strict CSP; login, dashboard, admin, MCP, webhooks, internal endpoints, and other slugs return `404`. Requests that the proxy marks with `X-QR-Custom-Site` are `404` for any name that is not a verified domain, such as a removed domain whose certificate is still cached.
  - The canonical URL moves to the custom domain only after a request for it reached the platform, and moves back within about a minute after removal, takeover, suspension or expiry (menus with a pending draft: at the next publication).
  - `CustomDomainChanged` events carry only `domain_id` and `action` (no hostname, token, or PII).
- **Multi-unit management (ADR-019)**:
  - Active unit selection lives in server-side `session_active_units` and is re-validated against `establishment_members` / `establishment_member_roles` on every request. Every change of the active unit rotates the session CSRF token, so a page rendered for another unit cannot submit. A request whose unit was lost is not executed on another one: it answers `303` to `/dashboard/units`.
  - Adding an extra unit and copying a menu between units require explicit owner checks on the affected establishment(s) inside `BEGIN IMMEDIATE` and CSRF verification. Copied products clear `image_asset_id` so units never share media files.
  - Abuse limits: at most 20 owned units per account, at most 5 000 menu rows in the target after a copy, 10 creations or copies per minute per account, and a one-time key per copy form.
- **Courier location privacy (ADR-020)**:
  - Strictly opt-in per courier (`fleet_courier_location_consents`, off by default), foreground-only, accepted only while an active delivery (`assigned`/`picked_up`) belongs to that courier, integer microdegrees only, keeping only the last position. The server chooses the deliveries, never the browser. Positions are deleted immediately on delivery end, unassignment, opt-out, or after 300 s expiry.
  - Coordinates exist solely in a bounded in-memory `CourierLocationStore` (5 000 entries max). They never enter SQLite, WAL files, `VACUUM INTO` backups, exports, outbox events, or logs.
  - `Permissions-Policy` sets `geolocation=(self)` exclusively on exact path `/courier`; every other route emits `geolocation=()`. The shipped Caddy files overwrite it with `geolocation=()` on every path, so sharing does not work behind them until the runbook change is applied (fails closed).
  - The courier page stops reading the position when the server answers that no delivery is assigned, when consent or the session ended, or when permission is denied.
  - Visible to `owner` and `manager` of the same establishment (`Cache-Control: no-store`). Consumer tracking (`GET /api/storefront/v1/{slug}/orders/{order_id}`, now `Cache-Control: no-store`) never receives coordinates unless `customer_tracking_enabled = 1`, `order.state = 'ready'`, delivery is `picked_up`, the courier has BOTH base consent and separate `fleet_courier_customer_location_consents` matching their current `account_id`, all picked-up deliveries of the courier belong to one group (otherwise nobody receives coordinates), this delivery is the next stop, and at least 60 s passed since the previous stop ended (across any state including `returned` and courier-authored transitions); coordinates are rounded to 3 decimals (~110 m) and linked externally (no embedded map or distance). Tapping "Abrir no mapa" on `/courier` sends street, number, neighborhood, city, and state (no complement, reference, or recipient name) for order deliveries, or the address field exactly as staff typed it for manual and external deliveries, to Google Maps only on explicit user action (ADR-027).
  - Four-digit proof codes (for order, manual, and external deliveries) live in `fleet_delivery_proof_codes` solely until a terminal delivery state (when they are deleted), are shown only to staff on the board and (for orders) the order's customer on tracking, and are never returned to couriers.
  - Payout CSV exports (`data.export`, owner only) neutralize spreadsheet formulas with `csv::text_cell` while keeping `amount_centavos` as a raw signed integer.

## QR POS

All `/dashboard/pos/*` routes require `TenantContext`, `no-store`, `no-referrer`, `_csrf` on every `POST`, and `application::pos::access` (which denies every operation without a grant while the lifecycle is `internal_preview`). Manager approvals for above-threshold/100% discounts and above-threshold withdrawals re-authenticate an `owner` or `manager` of the same establishment server-side via Argon2id (`PasswordService`), never trusting client flags. Per-establishment and per-account GCRA limiters guard sale registration (120/min est, 60/min account) and cash movements (60/min est, 30/min account), and approval attempts at the counter, with or without a password, are limited to 5/min per signed-in account. An unknown approver costs the same Argon2id check as a wrong password. An `owner` or `manager` of the establishment without a password (Google sign-up) gets a message of its own; no other e-mail does, so the form tells nothing about accounts outside the establishment. Cash leaves a drawer (withdrawal, refund, or cancellation) only up to its expected amount and only through an active operator profile, and a refund never falls back to the register of another operator. No customer PII, CPF, PAN, CVV, or fiscal keys are accepted or stored. Receipts and reports carry non-fiscal labels in all three locales and `data.export` is owner-only.

## QR Connect (Internal preview)

- API credentials are `qrc_<16 hex>_<64 hex>` (256-bit CSPRNG secret), shown once on `POST` (`no-store`), stored only as SHA-256 hash + lookup prefix + `last4`, verified in constant time, and immediately revoked on member deletion (`trg_connect_revoke_on_member_delete`) or explicit revoke.
- `/api/v1/*` accepts `Authorization: Bearer` only (no session cookies, no query tokens, no `Set-Cookie`, CORS disabled), marks `Authorization` sensitive, exposes zero consumer PII and no consumer tracking id, isolates tenants strictly by credential `establishment_id`, and applies per-credential (60/min) and per-establishment (120/min) GCRA rate limits. After 30 failed authentications in a minute, an IP address gets `429` before its token reaches SQLite. A revoked or expired key with the right secret does not count as a failure of the address, which other establishments may share: it spends its own 60/min limit. The address comes from `X-Forwarded-For`, so the proxy must send the visitor's address there (see the runbook).
- Webhook signing secrets derive via HMAC-SHA256 from optional `CONNECT_WEBHOOK_MASTER_KEY` (never stored in plaintext) with 24-hour overlap on rotation.
- Outbound webhook SSRF defense rejects non-HTTPS, userinfo, non-443 ports, reserved hostnames, and loopback/private/link-local (`169.254.169.254`)/CGNAT/unspecified/multicast/documentation/benchmarking/IPv4-mapped/IPv4-embedded addresses, pinning resolved `SocketAddr`s via `resolve_to_addrs`, disabling redirects and proxies, limiting DNS to 3 s and the request to 10 s, capping response reads to 1 KiB, and bounding concurrency to 8 (2 per establishment).
- Webhook URLs may carry tokens. They are stored for delivery, shown whole only to the owner (a manager sees scheme and host) and never written to logs. Request logs keep the route template only.
- The use of a revoked or expired credential appears in the owner's request log. Those calls and calls answered `429` add at most one row a minute per credential, so a client that ignores the limits cannot fill the database.
- Write scopes (`catalog.write`, `catalog.publish`, `orders.write`) live in `connect_credential_write_scopes`, unchecked by default in the dashboard form; existing credentials gain none. Non-GET calls enforce `Idempotency-Key` (1–128 visible ASCII chars, SHA-256 request hash only, 7-day TTL), 64 KiB body cap (`413`), `application/json` check (`415`), object-only JSON parsing (top-level and nested), `deny_unknown_fields` and explicit `null` rejection (`400`), cross-tenant `404`, and `6/min` per-establishment rate limit on `POST /api/v1/catalog/publish` (which re-checks `menu.publish` rules and warns that it publishes the entire draft, including dashboard edits).
- External orders reject consumer personal data fields (`400`), price exclusively from the establishment's server catalog (`409 commerce.checkout_repriced` on mismatch), keep `external_reference`, `label`, `note`, and line `note` out of events and logs, and restrict the `integration` state-machine actor to `channel = 'external'` orders in both application code and SQL `UPDATE`. Integrators are instructed not to place personal data in `label`, `note`, or line `note`. Staff Web Push click targets are allowlisted in the service worker to `/dashboard/delivery/orders` and `/dashboard/integrations/orders`.

## QR Loyalty card links & Delivery checkout (internal preview, ADR-024)

- **No phone balance oracle**: balances are never returned for a typed phone number. Checkout opt-in returns the same receipt whether a wallet already existed or was newly opened. Tracking exposes only `estimated_loyalty_points` derived from the order amounts and active program rules, never reading customer wallets or balances.
- **Bearer card tokens**: `/f/{token}` uses 32 random bytes (`getrandom`), stored exclusively as SHA-256 hex in `loyalty_card_links`, shown once on `POST` with an inline QR SVG (`no-store`, `no-referrer`, `noindex, nofollow`). Revoked on rotation, manual revoke, wallet close, or LGPD erasure. Axum `MatchedPath` spans log `/f/{token}` and `<unmatched>`, never the raw token.
- **Page privacy & CSRF**: `/f/{token}` renders zero customer name, phone, or email, sends `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, and `X-Robots-Tag: noindex, nofollow`, and uses `/f/{token}/theme.css` to keep strict CSP. `POST /f/{token}/redeem` enforces same-origin (`Origin: null` from `no-referrer` is accepted only when `Sec-Fetch-Site` is `same-origin` or absent; `cross-site`, `same-site` and other values are refused), rechecks link revocation inside `BEGIN IMMEDIATE`, requires explicit form confirmation, a `form_key` (stored hashed in the ledger idempotency key and used as HMAC key to replay the derived code while unused), and at most 5 exchanges per wallet per local day. Delivery API keeps its strict `Origin` check.
- **Coupon secrecy & abuse limits**: raw loyalty coupon codes travel to `/s/{slug}/#cupom=...` only via URL fragment (stripped from the address bar by JS) and are never stored in `delivery_order_metadata`. Delivery refuses creating or renaming manual coupons to the 8-character loyalty alphabet (legacy rows remain editable). LGPD erasure voids pending redemptions and blocks coupons from closed wallets. `AppRateLimiters` enforces `loyalty_card_ip` (60/min/IP), `loyalty_card_redeem_ip` (10/min/IP), and `loyalty_coupon_guess_est` (`FailureLimiter`, 300/min/establishment on unmatched loyalty-format quotes, returning `coupon.status = "invalid"` instead of `429` without affecting Delivery coupons).

## QR Kitchen Devices & Sold-Out Controls (ADR-025)

- **Pairing codes**: 8 characters from `JOIN_CODE_ALPHABET` generated via rejection sampling, valid for 10 minutes, single-use (consumed atomically with `UPDATE ... WHERE pairing_code_hash = ? AND pairing_code_used_at IS NULL AND pairing_code_expires_at > ?`), shown once in the response body (never in URLs or logs), and stored only as a SHA-256 hash. Wrong, used, expired, and deactivated-station codes return the same `422` message. `POST /kitchen/pair` is rate limited at 10/min per IP and enforces same-origin checks.
- **Device cookie & isolation**: host-only `qr_kitchen_device` cookie (`Path=/kitchen; HttpOnly; SameSite=Strict; Max-Age=15552000`, `Secure` in prod) carrying 32 CSPRNG bytes stored only as a SHA-256 hash. Pairing again replaces the previous token; disconnecting or deactivating/deleting the station clears the token immediately. `/kitchen/screen/*` never reads `qr_session` and never exposes `/dashboard/*`, customer data, prices, or other stations (station-mode actions cross-check `station_id` and return `404` for foreign items/alerts).
- **Device authorization & CSRF**: every request authorizes via `authorize_with_catalog` as `MemberRole::KitchenOperator` (so lifecycle, suspension, and entitlement apply identically). Device POSTs require a constant-time-verified CSRF token derived from the device secret plus same-origin checks (`Sec-Fetch-Site` / `Origin`). `/kitchen/*` sends `Referrer-Policy: same-origin` (never `no-referrer`) so browsers send the real `Origin` on plain form POSTs; `Origin: null` is always rejected.
- **Sold-out safety**: `kitchen.product.availability` requires `owner`, `manager`, or `kitchen_operator` and `deny` enforcement. Publishing `/c/{slug}` automatically runs only when `Capability::MenuPublish` is allowed and while holding the publication lock and verifying `menu_draft_revisions.revision`, so unpublished draft edits from other staff are never published accidentally. Rebuilding the static storefront via `PublicationKind::Derived` runs only when `Capability::DeliveryStorefrontPublish` is allowed and reads only the current snapshot and committed presentation.

## Team invitations (QR Core, ADR-022)

- Invitation tokens contain 256 bits of CSPRNG randomness, are displayed once on creation (`POST /dashboard/team/invitations` with `no-store` and `no-referrer`), and are stored only as SHA-256 hex digests in `member_invitations`. Tokens expire after 7 days, are single-use, and can be revoked.
- Public `/invite/{token}` routes emit `no-store`, `no-referrer`, and `noindex, nofollow` (and `/invite/` is disallowed in `robots.txt`). Unknown, malformed, used, revoked, and expired tokens return the exact same neutral `404` page.
- Return flows on `/login`, `/register`, and `/auth/google/start` accept only strict 43-character base64url tokens (no arbitrary return URLs). Google OAuth keeps the raw token only in an `HttpOnly`, `SameSite=Lax`, 10-minute cookie scoped to `/auth/google` and binds it by SHA-256 hash in `google_oauth_flow_invitations`.
- `TraceLayer` logs route templates (`/invite/{token}`, `/invite/{token}/accept`, `<unmatched>`) without raw tokens or query strings (`tests/http_tracing.rs`).
- Role hierarchy, self-protection, active-unit CSRF rotation on accept, `suspended_security` checks, and `BEGIN IMMEDIATE` serialization ensure at most one membership row across both tables and one winner on concurrent accepts. Demoting or removing a `manager` deletes their `establishment_members` row, revoking QR Connect credentials and cascading MCP grants and codes.
- Limits: 30 pending invitations per establishment, 10 creations/min per establishment (`team_invite_create_est`), and 10 acceptance attempts/min per IP (`team_invite_accept_ip`). Legacy e-mail lookup forms in Tables, Kitchen, and Fleet were removed so forms no longer reveal whether an account exists.

## Scheduled orders and half-and-half items (ADR-026)

- Slot availability (`GET /api/storefront/v1/{slug}/slots`) sends `no-store`, checks `delivery.order.place`, and shares the `delivery_quote_ip` limiter (60/min/IP).
- Slot booking revalidates notice, day range, local interval alignment, opening hours, pauses, and slot capacity inside `BEGIN IMMEDIATE` (`commerce_writes::begin`) so concurrent checkouts cannot overbook a slot.
- Half-and-half pricing always uses server-side integer centavos from the immutable published storefront snapshot; client prices are never trusted. `order_item_halves` and `scheduled_orders` are protected by SQLite immutability triggers.
- Push notification payloads for scheduled orders carry only the order number and localized slot timestamp (no customer PII).
- `POST /dashboard/delivery/settings` authorizes `delivery.settings.update` before validating optional scheduling or half-and-half fields; `POST /dashboard/products/{id}/half-and-half` verifies CSRF and `menu.draft.edit` and filters `products` by `establishment_id`.

## Complete items and printable table tickets (ADR-029)

- Kitchen reads order notes (`delivery_order_metadata.order_note`, `table_session_orders.note`, `connect_external_orders.note`) and line notes (`delivery_order_item_notes`) at display time only, never copying them to `kitchen_tickets`/`kitchen_ticket_items`, logs, or outbox events. LGPD erasure (`delivery_erase_order_notes`) immediately removes erased notes from all kitchen views, and `customers::erase` refreshes kitchen board revisions so open screens do not stay on a stale `304`. No prices or customer PII are rendered.
- `POST /dashboard/tables/sessions/{session_id}/orders` checks `tables.order.place` before parsing form fields, and `POST /dashboard/menu/addons/half-and-half-pricing` checks CSRF and `menu.draft.edit` before validating the rule.
- `GET /dashboard/tables/tickets` and `GET /dashboard/tables/orders/{order_id}/ticket` emit `no-store`, show zero prices and zero customer PII, enforce `tables.order.progress` (`complete_existing`) and `establishment_id` scoping, and never write on `GET`.
- `POST /dashboard/tables/tickets/mark-printed` verifies CSRF and `tables.order.progress`, returns `404` for any foreign `order_id`, restricts `return_to` to the tickets list or a validated ticket path (with optional `width=58mm|80mm`), and writes append-only `table_order_prints` rows idempotently (`ON CONFLICT DO NOTHING`).
- Guest table ordering (`templates/tables/public_table.html`, `static/js/tables-consumer.js`) escapes embedded JSON against `</script>` breakout, renders all user/catalog strings via `textContent`, reuses server-side `assess_lines` pricing, and keeps `Idempotency-Key` stable across retries.
- POS keeps `"pos.sale.v1"` hashes byte-identical for non-half sales and uses `"pos.sale.v2"` when halves are present so differing halves under one key fail with `pos.error.idempotency_mismatch`. Bare `half` and `half_variation_id` remain rejected.

## Order ratings, coupon rules, loyalty tiers and birthday bonus (ADR-028)

- Null-capability operations `delivery.order.rate` and `delivery.rating.moderate` explicitly check that `delivery` lifecycle grants are not `GrantPolicy::Never`. Rating submission verifies establishment, storefront channel, `completed` state, 30-day window, and cancel-token hash in constant time, guarded by `delivery_rating_ip` (10/min/IP).
- `delivery_rating_audit` stores only `action` and `actor_account_id` — never comment or reply text. Customer text renders via `textContent` only in storefront JS and Askama escaping on server templates.
- Restricted coupons store `coupons.is_active = 0` so an older binary rolling back fails closed. Storefront quotes and orders evaluate time/schedule rules before phone-scoped rules, return the phone-independent quote when expected totals do not match, and keep `first_order_only` and `max_per_customer` failures generic.
- `loyalty_birthdays` collects day and month only (never birth year) with explicit consent (only while the program is active, module allowed, and bonus > 0), is never displayed on `/f/{token}` (only whether a date is saved, with removal always allowed), enforces a 30-day cooldown after date changes against bonus farming, and is deleted automatically on LGPD erasure by `growth_erase_customer_data` (which also blanks rating comments and replies). After erasure removes `order_customers`, `can_rate` becomes false and rating submission and staff replies are refused.
- All new dashboard POSTs authorize before validating input, verify `_csrf`, and scope SQL queries by `establishment_id`.
