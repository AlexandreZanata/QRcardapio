# HTTP Routes & Contracts

All routes use Axum 0.8 `{param}` syntax and emit strict security headers via `security_headers_middleware`.

Browser errors without an HTML body use a localized illustrated response with the original status. Health and static asset responses retain their machine-readable behavior. Caddy serves existing public snapshots directly and forwards missing public paths for the localized response. Its own upstream failures use a static illustrated fallback.

## Public Routes

| Method | Path | Auth | Notes |
|---|---|---|---|
| `GET` | `/`, `/en`, `/es` | Optional | Commercial landing pages (`pt-BR`, `en`, `es`) with SSR, canonical/hreflang clusters, JSON-LD `@graph`, FAQ, and zero-reload i18n (`/en/` and `/es/` return `301`). |
| `GET` | `/robots.txt`, `/sitemap.xml`, `/llms.txt`, `/manifest.webmanifest` | None | Technical SEO, AI crawler guidance, and dynamic sitemap (`ETag` + `304`) including live `/c/{slug}` menus. |
| `GET` | `/favicon.ico`, `/apple-touch-icon.png` | None | Root icon assets served from `static/icons/`. |
| `GET` | `/solucoes`, `/en/solutions`, `/es/soluciones` | Optional | Business vertical solutions hub. |
| `GET` | `/cardapio-digital/{slug}`, `/en/digital-menu/{slug}`, `/es/menu-digital/{slug}` | Optional | Eight localized business vertical pages (restaurants, burger shops, cafés, snack bars, pizzerias, açaí shops, bakeries, bars). |
| `GET` | `/ferramentas`, `/en/tools`, `/es/herramientas` | Optional | Free hospitality tools hub. |
| `GET` | `/ferramentas/{slug}`, `/en/tools/{slug}`, `/es/herramientas/{slug}` | Optional | Menu QR generator, CMV food-cost calculator, and printable tabletop QR placard creator. |
| `GET` | `/api/tools/qr.svg`, `/api/tools/qr.png` | None | Rate-limited (60/min/IP) HTTP/HTTPS-validated SVG and 1024px PNG QR code endpoints. |
| `GET` | `/guias`, `/en/guides`, `/es/guias` | Optional | Practical hospitality guides hub. |
| `GET` | `/guias/{slug}`, `/en/guides/{slug}`, `/es/guias/{slug}` | Optional | Four localized deep-dive guides with Answer-First GEO summaries and `Article` JSON-LD. |
| `GET` | `/c/{slug}`, `/c/{slug}/` | None | Static published menu served from disk (**0 SQLite queries**); `ETag` + `304` + branded `404`. |
| `GET` | `/c/{slug}/p/{hash}.html` | None | Static detail page linked by the menu snapshot (**0 SQLite queries**). Uses the same HTML cache and 404 policy as the index. |
| `GET` | `/c/{slug}/{*file}` | None | Static published files, including content-addressed CSS and media with `immutable` caching. |
| `GET` | `/static/i18n/{file}` | None | Serves embedded `pt-BR.json`, `en.json`, `es.json` with `ETag`, `304`, and `immutable` caching. |
| `GET` | `/static/*` | None | Serves CSS, JS, OG images, and icon assets. |
| `GET` | `/healthz` | None | Liveness probe (`{"status":"ok"}`). |
| `GET` | `/readyz` | None | Readiness probe executing `SELECT sqlite_version()`. Optional `warnings` report delayed/dead-letter outbox events or unavailable diagnostics. |

A visita à home com o fragmento `#demonstracao` é encaminhada pelo navegador para o exemplo fixo `/c/bistro-da-praca`. A placa do QR também é um link direto. O destino usa a entrega estática de `/c/{slug}`.

## Authentication Routes

| Method | Path | Protection | Notes |
|---|---|---|---|
| `GET`/`POST` | `/login` | IP rate limit (10/min) | Rotates session cookie (`qr_session`) on success. |
| `GET`/`POST` | `/register` | IP rate limit (5/min) + honeypot | Creates owner account, issues session cookie, redirects to `/onboarding`. Optional `referral_code` field (prefilled from `qr_ref`): used only without the cookie; unknown codes are ignored silently. See [Affiliates](AFFILIATES.md#10-atribuição-além-do-cookie). |
| `POST` | `/logout` | `AuthContext` + CSRF | Deletes session hash from SQLite and clears `qr_session`. |
| `GET`/`POST` | `/reset-password` | IP rate limit (5/min) | Redeems single-use CLI token, rotates hash, revokes all active sessions. |

## Owner Onboarding & Dashboard Routes (`AuthContext` / `TenantContext`)

All `POST` routes verify `_csrf` against the server session's `csrf_token` in constant time. Dynamic pages set `Cache-Control: no-store`.

| Method | Path | Purpose |
|---|---|---|
| `GET`/`POST` | `/onboarding` | Initial establishment setup. An omitted or blank slug assigns a compact address from the name with a short code on collision. Custom addresses are validated and return `409` on a collision. |
| `GET` | `/dashboard` | Overview: draft/published badge, counts, checklist, publish & unpublish triggers. |
| `GET` | `/dashboard/theme.css` | Tenant-specific brand CSS variables (`no-store`). |
| `GET` | `/dashboard/preview` | Live draft preview (includes unpublished changes and draft preview banner). |
| `GET` | `/dashboard/preview/produto/{id}` | Product detail from the authenticated tenant's draft. Uses private media and `no-store`. |
| `GET` | `/dashboard/media/{filename}` | Tenant-isolated private media preview (scoped to `establishment_id`). |
| `POST` | `/dashboard/publish` | Triggers atomic static snapshot build. |
| `POST` | `/dashboard/unpublish` | Removes published static files and reverts to draft. |
| `GET` | `/dashboard/menu?page=N` | Category and product management. Defaults to page 1 and displays up to 12 products or empty categories in menu order. |
| `GET`/`POST` | `/dashboard/categories/new`, `/dashboard/categories` | Create category with optional EN/ES translations. The editor dialog posts the same form with `Accept: application/json` and receives `204` on success or a localized JSON validation error. |
| `GET`/`POST` | `/dashboard/categories/{id}/edit`, `/dashboard/categories/{id}` | Edit category. |
| `POST` | `/dashboard/categories/{id}/delete`, `/move` | Delete or reorder category. |
| `GET` | `/dashboard/products/new` | Opens the product dialog in the editor. Accepts `category_id` and `page`. `standalone=true` renders the same fields as a page for browsers without dialog support. |
| `POST` | `/dashboard/products` | Creates a product (multipart max 6 MiB, upload rate limit 20/min). Dialog requests with `Accept: application/json` receive `204` on success or a localized JSON error. Standalone submissions redirect to the editor on success. |
| `GET`/`POST` | `/dashboard/products/{id}/edit`, `/dashboard/products/{id}` | Edit product, price, availability, photo, translations. |
| `POST` | `/dashboard/products/{id}/toggle`, `/delete`, `/move` | Toggle sold-out status, delete, or reorder within category. |
| `GET` | `/dashboard/ocr` | Menu OCR & PDF upload dropzone, manual text paste fallback, and recent import history. |
| `POST` | `/dashboard/ocr/extract`, `/dashboard/ocr/text` | Extract menu draft from JPG/PNG/WebP/PDF (multipart max 16 MiB, rate limit 10/min) or pasted text. |
| `GET`/`POST` | `/dashboard/ocr/{id}`, `/apply`, `/discard` | Staging review table, atomic bulk pre-registration into draft menu, or discard staging draft. |
| `GET`/`POST` | `/dashboard/settings` | Update profile, brand color, EN/ES description, and optional Google Maps and review links. The slug locks after publication. |
| `POST` | `/dashboard/settings/logo`, `/logo/remove` | Upload (max 2 MiB) or remove establishment logo. |
| `POST` | `/dashboard/settings/menu-info` | `menu.draft.edit` + CSRF. Save opt-in public menu switches (`show_hours`, `show_service_modes`, `show_address`) and postal address; invalid address returns `422` with the typed values, a message beside each wrong field (`aria-invalid`, `aria-describedby`) and the focus on the first one. Success redirects to `/dashboard/settings`, where the message is at the top. |
| `POST` | `/dashboard/settings/cover`, `/cover/remove` | `menu.draft.edit` + CSRF (6 MiB multipart limit, 5 MiB image cap, `upload_account` rate limit, 500 MiB storage quota). Upload/remove custom menu cover (`_cover1600.jpg`/`_cover800.jpg`); Delivery storefront keeps its own cover. Success and refusal redirect to `/dashboard/settings`, where the message is at the top. |
| `GET` | `/dashboard/audit` | `audit.view` (owner only, allowed after expiry). Change history of the last 180 days, 50 per page, keyset pagination (`before`), filters `type` and `person`. Unknown filter/cursor values are ignored. |
| `GET` | `/dashboard/qr`, `/qr/print`, `/qr.svg`, `/qr.png` | Preview, printable card sheet, SVG download, 1024px PNG download. |

## Operational Administration

| Method | Path | Protection | Purpose |
|---|---|---|---|
| `GET` | `/admin` | `AdminContext` (`role = 'admin'`) | Operational counts, SQLite version, recent establishments, recent publication metrics. |
| `GET` | `/admin/outbox` | `AdminContext` (`role = 'admin'`) | `no-store` JSON with pending age, per-consumer lag and dead letters, including `replay_generation`. Event payloads are omitted. |
| `GET` | `/admin/outbox/recovery` | `AdminContext` | `no-store` dead-letter recovery page with event and consumer identifiers. |
| `POST` | `/admin/outbox/replay` | `AdminContext` and CSRF | Form fields `consumer`, `event_id`, `generation` and `_csrf`. `303` after scheduling, `409` if the observed dead letter can no longer be scheduled. |

The [Commerce Core OpenAPI contract v1](../../contracts/openapi/commerce.v1.json) specifies the session cookie, replay form, diagnostics fields and response headers for these three outbox routes.

## Assinatura Asaas

- Com o Asaas configurado, o modal do plano encaminha pelo cadastro, login ou configuração do estabelecimento. `GET` e `POST` de `/register`, `/login` e `/onboarding` preservam `?plan=monthly`, `?plan=semiannual` ou `?plan=annual` nos formulários e encaminham a `/dashboard/billing` com o período escolhido após a configuração. Links antigos com `?plan=1` seguem para o mensal. Os destinos são rotas fixas do sistema.
- `GET /dashboard/billing` exibe o plano, o estado do checkout ou da assinatura, a cobertura paga e o catálogo de módulos (contratado, disponível, expirado, suspenso, em desenvolvimento). Módulos planejados aparecem sem preço e sem botão. O retorno do navegador para essa rota é somente leitura.
- `POST /dashboard/billing/checkout`, `POST /dashboard/billing/reconcile` e `POST /dashboard/billing/cancel` verificam sessão, vínculo de proprietário e `_csrf`. A criação do checkout recebe `plan` (ciclo) e `offer` (código do catálogo, padrão `menu`; `bundle:<code>` e `addon:<code>` são aceitos sintaticamente) e calcula o valor no servidor pelo Commercial Engine. Ofertas não comercializáveis retornam `422` antes de qualquer chamada ao Asaas; valores enviados pelo navegador são ignorados. O gerenciamento exige a permissão `billing.manage` (proprietário). As três ações retornam ao painel. O cancelamento exige confirmação e verifica o ID informado contra a assinatura corrente do estabelecimento. Com a Stripe em modo Payment Links (sem chave de API), o checkout grava o link do ciclo com `client_reference_id` e o painel encaminha para `buy.stripe.com`; `POST /dashboard/billing/checkout/discard` (mesmas verificações) fecha o link ainda não pago para escolher outro período; cancelamento e conciliação retornam `422` e o painel oferece o portal do cliente da Stripe. `GET /dashboard/billing?stripe=success` mostra um aviso de retorno e ignora `session_id`.
- `POST /webhooks/asaas` aceita JSON até 64 KiB e autentica `asaas-access-token` antes de interpretar o corpo. Retorna `200` após aplicar o evento de forma idempotente, `401` com token ausente ou inválido, `413` acima do limite e `404` quando a cobrança está desabilitada.
- Com Asaas habilitado, `POST /dashboard/publish` direciona o usuário ao painel de assinatura quando faltar cobertura paga. Nenhuma requisição pública ao cardápio consulta a cobrança.

## MCP e autenticação de aplicativos de IA

- `POST /mcp` transporta JSON-RPC com autenticação bearer, limite de 128 KiB e seis ferramentas: consulta/edição de conta e estabelecimento (`get_account_settings`, `update_account_settings`), consulta/edição/reordenação/exclusão no rascunho (`get_menu_draft`, `apply_menu_changes`) e publicação/despublicação (`publish_menu`, `unpublish_menu`, respeitando assinatura). `GET` e `DELETE /mcp` autenticados retornam `405 Allow: POST`; `OPTIONS` e CORS são restritos às origens oficiais dos conectores.
- Os documentos OAuth de descoberta estão em `/.well-known/oauth-protected-resource/mcp`, `/.well-known/oauth-protected-resource` e `/.well-known/oauth-authorization-server`.
- `GET /mcp/oauth/authorize` inicia a solicitação. `GET` e `POST /mcp/oauth/consent` apresentam e decidem o consentimento. `POST /mcp/oauth/login` autentica quando necessário. `POST /mcp/oauth/token` troca códigos PKCE ou renova tokens.
- `GET /dashboard/integrations` lista os vínculos do proprietário. `POST /dashboard/integrations/revoke` exige sessão, proprietário e `_csrf` para revogar um vínculo. Veja [Arquitetura MCP](MCP.md).

## Cadastro e login com o Google

- `GET /auth/google/start` inicia autorização Google. O parâmetro `plan` preserva a seleção de assinatura quando disponível. O parâmetro opcional `ref` (código de indicação digitado em `/register`, ou o link colado) acompanha só o fluxo de cadastro: a resposta é a mesma para qualquer valor, e o callback aplica a precedência do cookie `qr_ref`.
- `GET /auth/google/callback` valida e consome a solicitação do navegador e redireciona com uma sessão local ou mensagem traduzida.
- `GET /account/security` exibe o vínculo da conta autenticada. `POST /auth/google/link` e `POST /account/google/unlink` exigem CSRF e sessão local.
- `GET /mcp/oauth/google/start?flow=…` exige a solicitação MCP válida do mesmo navegador. A configuração inicial pode continuar por `/onboarding?mcp=…`, com nova validação da solicitação no consentimento.
- As rotas de identidade usam `Cache-Control: no-store` e `Referrer-Policy: no-referrer`.

[Fluxo e contratos de login](GOOGLE_AUTH.md)

## Programa de Afiliados

Todas as rotas abaixo aplicam `Cache-Control: no-store` e limite de corpo de 16 KiB; todas as mutações `POST` validam `_csrf`.

| Method | Path | Protection | Purpose |
|---|---|---|---|
| `GET` | `/r/{code}` | IP rate limit (60/min) | Valida afiliado ativo, incrementa cliques (sem inflar com cookie repetido), grava cookie `qr_ref` (`HttpOnly`, `SameSite=Lax`) e redireciona (`302`) para rota interna limpa (`Disallow: /r/` em `robots.txt`). |
| `GET` | `/`, `/en`, `/es`, `/register` (com `?ref=`) | IP rate limit | Captura o código de indicação e redireciona (`302 no-store`) para a URL canônica limpa sem `?ref=`. |
| `GET` | `/dashboard/affiliate` | `AuthContext` | Portal do afiliado (funciona com ou sem estabelecimento): autoativação, link de indicação, cota mensal, chave PIX, indicados (e-mail mascarado LGPD), extrato de comissões e histórico de repasses. |
| `POST` | `/dashboard/affiliate/activate`, `/pix` | `AuthContext` + CSRF | Autoativação com cota padrão global e atualização da chave PIX. |
| `GET` | `/admin/affiliates`, `/admin/affiliates/{id}` | `AdminContext` | Visão geral por ambiente (`production`/`sandbox`), regras padrão, cadastro manual, edição de cota mensal/status/carência, baixa manual PIX e auditoria de indicados/extrato. |
| `POST` | `/admin/affiliates/settings`, `/enroll`, `/{id}/update`, `/{id}/payout`, `/{id}/referrals/attach`, `/{id}/referrals/{referral_id}/disqualify` | `AdminContext` + CSRF | Mutação das regras padrão, cadastro/edição de afiliado, liquidação atômica de repasse PIX (exige `confirm=yes`), vínculo manual de conta existente sem indicação e sem pagamento (exige `confirm=yes`) e desqualificação de indicação com estorno das parcelas em aberto. |

[Arquitetura do Programa de Afiliados](AFFILIATES.md)

## Commerce Core

The catalog publication, order transitions, checkout, offline payment ledger and Web Push subscription management have internal Rust interfaces. Dispatcher diagnostics and replay scheduling are exposed only on the platform admin routes. A future authorized channel adapter can submit the full quoted breakdown for comparison. It will map `CheckoutOutcome::Repriced` to `409 commerce.checkout_repriced` with the current quote and `commerce.idempotency_mismatch` to `422`. See the [QR Delivery API specification](../modules/DELIVERY.md#16-http-contracts).

### Commerce Core dashboard (Increment 2)

`GET /dashboard/products/{id}/options` and `GET /dashboard/menu/addons` let owners and managers manage variations and reusable add-on groups. Tenant-scoped forms save, remove and link entities through POST actions. `GET /dashboard/hours` configures modalities, minimum, acceptance, pauses, weekly windows and date exceptions. `GET /dashboard/customers` and customer detail pages support customer and address management. Owner-only POST actions at `/dashboard/customers/{id}/export` and `/dashboard/customers/{id}/erase` require CSRF. The export is a JSON attachment with `Cache-Control: no-store`. It includes `delivery_phone_block` with `blocked`, `reason` and `blocked_at` for the customer within the establishment. The detail fields are null when the phone is unblocked. Erasure requires explicit form confirmation.

`POST /dashboard/menu/addons/public-options` requires `TenantContext`, CSRF and `menu.draft.edit`. Submit `enabled=1` to show the available options in the next publication, or omit the field to hide them. `/dashboard/preview/produto/{id}` uses the current draft preference. Public product pages under `/c/{slug}/p/` use the published preference.

## QR Delivery internal preview contract

The [Delivery route table](../modules/DELIVERY.md#16-http-contracts) describes the staff dashboard and static PWA. The [OpenAPI 3.1 contract](../../contracts/openapi/delivery.v1.json) describes the five consumer JSON operations under `/api/storefront/v1/{slug}`. Mutations require a same-origin JSON request and checkout requires an `Idempotency-Key` UUID. A `409` checkout price change returns a fresh quote for explicit reconfirmation. Tracking supports explicit conditional GET without storing the response.

The staff dashboard uses `TenantContext`, CSRF and the existing entitlement engine. The center polls `?fragment=1` with the previous ETag and uses the tenant’s order and payment revisions and customer link changes to detect updates. Pages and fragments use `Cache-Control: no-store`. The compiled internal preview lifecycle requires an audited grant before publishing or accepting new orders.

With Web Push configured, owners and managers with current Delivery order progression access can install the order center. They register their devices for notifications at `/dashboard/notifications`; the order center only turns off an older registration of the same browser. The order center links the authenticated `/dashboard/delivery/manifest.webmanifest` with `crossorigin="use-credentials"`. The localized manifest is scoped to `/dashboard/delivery/` and starts at `/dashboard/delivery/orders`. The browser fetches it with `Cache-Control: no-store`. The existing staff worker handles notification delivery and clicks. Private order data is retrieved through the authenticated dashboard over the network.

## QR Analytics (internal preview)

All routes are implemented behind the `internal_preview` lifecycle gate (`src/http/handlers/analytics/`) and emit `Cache-Control: no-store`. Every route extracts `TenantContext` and runs `authorize_with_catalog(...)`; every `POST` verifies `_csrf`.

| Method | Path | Operation | Notes |
|---|---|---|---|
| `GET` | `/dashboard/analytics` | `analytics.report.advanced` | SSR report with query `days`, `from`, `to`, `compare` (`previous`, `year`, `none`) and `source` (`live`, `import`, `all`). Max 366 days; default 30 trailing days. Includes monthly goals and 7-day weekday-average forecast. |
| `GET` | `/dashboard/analytics/operations` | `analytics.report.advanced` | Preparation/delivery timings (minutes/hours), histogram bands, weekday×hour heatmap (`kind`), station and courier tables, and closed POS cash sessions (when present). |
| `GET` | `/dashboard/analytics/operations.csv` | `data.export` + `analytics.report.advanced` | Direct owner-only in-memory CSV download of the times tables (no stored file, formula-escaped, `no-store`). |
| `POST` | `/dashboard/analytics/goals` | `analytics.report.advanced` | `_csrf` verified; saves or clears (blank) monthly `net_sales` and `orders` targets. |
| `GET` | `/api/v1/reports/{sales,channels,products,times}` | `connect.api.call` + `analytics.report.read` | Bearer API with scope `analytics.read`; optional `from`/`to`/`days` (default 30, invalid → `422`) and `source` (sales/channels/products). Integer centavos and seconds; no courier, operator, register or consumer data. |
| `GET` | `/dashboard/analytics/imports` | `analytics.import.run` | Upload form, format guide, sample CSV links and latest 50 imports. |
| `POST` | `/dashboard/analytics/imports` | `analytics.import.run` | Multipart UTF-8 CSV (6 MiB body limit, 5 MiB file limit, 50,000 rows), `analytics_account` rate limit (10/min). Redirects to preview or returns `422` with error key and line number. |
| `GET` | `/dashboard/analytics/imports/{id}` | `analytics.import.run` | Summary, first 20 staged rows and apply/discard/revert actions. |
| `POST` | `/dashboard/analytics/imports/{id}/apply` | `analytics.import.run` | Applies a pending preview (`409` conflict flash on overlap, non-pending status or 500,000 applied-row cap). |
| `POST` | `/dashboard/analytics/imports/{id}/revert` | `analytics.import.run` | Discards a pending preview or reverts an applied import and rebuilds its date range. |
| `POST` | `/dashboard/analytics/exports` | `analytics.report.advanced` | Generates a CSV export (`daily`, `hourly`, `channels`, `products`), `analytics_account` rate limit (10/min), max 20 active unexpired files per establishment. |
| `GET` | `/dashboard/analytics/exports/{id}` | `analytics.report.advanced` | Streams an unexpired tenant-owned CSV attachment (`text/csv; charset=utf-8`). |

Public `GET /c/{slug}` and `GET /c/{slug}/index.html` remain zero-SQLite responses; eligible reader requests only increment the in-memory `MenuViews` counter ([ADR-015](../decisions/ADR-015-analytics-aggregation-and-menu-views.md)).

## Phase 12 — Custom domains, multi-unit, and courier location

| Method | Path | Protection | Status / Notes |
|---|---|---|---|
| `GET`/`POST` | `/dashboard/domains` | `TenantContext` + `branding.custom_domain.configure` (+ CSRF on POST) | `internal_preview` (`403` without a grant) |
| `POST` | `/dashboard/domains/{id}/verify`, `/remove` | `TenantContext` + `branding.custom_domain.configure` + CSRF | `internal_preview`; `verify` reads a DNS TXT record, then the file of the current site; rate limited per establishment |
| `GET` | `/internal/tls/ask?domain={host}` | Loopback/private socket peer, no proxy headers, 60/min per verified hostname (all other names share one budget) | Caddy `on_demand_tls` gate (`200` / `403`, `no-store`) |
| `GET`/`POST` | `/dashboard/units` | `TenantContext` (+ owner, CSRF & 10/min limit on POST) | Consolidated read-only overview & explicit extra unit creation (at most 20 owned units) |
| `POST` | `/dashboard/units/switch` | `AuthContext` + CSRF + server membership check | Persists active unit in `session_active_units` and rotates the session CSRF token |
| `POST` | `/dashboard/units/copy-menu` | `TenantContext` + CSRF + owner on both units + 10/min limit | Copies menu without media files, once per `idempotency_key`, up to 5 000 menu rows in the target |
| `POST` | `/courier/location/consent` | `TenantContext` (`courier`) + CSRF | Opt-in/out toggle; opt-out deletes position |
| `POST` | `/courier/location` | `TenantContext` (`courier`) + CSRF + 30/min limit | Integer microdegrees (`latitude_e6`, `longitude_e6`, `accuracy_m`); requires opt-in and an assigned delivery; applies to every delivery the courier holds. `404` without one |
| `GET` | `/dashboard/fleet/locations` | `TenantContext` (`owner`/`manager`) + Fleet board access | JSON snapshot of non-expired opted-in positions (`no-store`) |
| `POST` | `/dashboard/fleet/settings` | `TenantContext` + `fleet.courier.manage` + CSRF | Proof mode, automatic dispatch settings, and customer tracking toggle |
| `POST` | `/dashboard/fleet/trips` | `TenantContext` + `fleet.delivery.assign` + CSRF | Creates a trip from 2–10 pending deliveries (all or nothing, `409` on conflict) |
| `POST` | `/dashboard/fleet/trips/{id}/stops` | `TenantContext` + `fleet.delivery.assign` + CSRF | Reorders valid stops with optimistic `trip.version` |
| `GET` | `/dashboard/fleet/payouts/export` | `TenantContext` + `data.export` (owner only) | Period/courier CSV export (`no-store`, max 10,000 rows, formula-guarded text cells) |
| `GET` | `/courier/offers` | `TenantContext` (`courier`) | Open offers JSON (fee + order neighborhood only, `server_now_unix`, `no-store`) |
| `POST` | `/courier/offers/{id}/accept`, `/decline` | `TenantContext` (`courier`) + CSRF (`fleet.offer.accept` on accept) | Idempotent offer response; accept assigns via `assign_in` and joins unstarted trip |
| `POST` | `/courier/trips/{id}/stops`, `/pickup` | `TenantContext` (`courier`) + CSRF | Reorder own trip stops or bulk-pick up all assigned stops with shared idempotency key |
| `POST` | `/courier/location/customer-consent` | `TenantContext` (`courier`) + CSRF | Separate opt-in/out for next-stop consumer approximate position link (bound to `account_id`) |

The application sends `Permissions-Policy` with `geolocation=(self)` solely on exact path `/courier`; all other paths keep `geolocation=()`. The shipped Caddy files still overwrite it with `geolocation=()` everywhere (open gate, see the [runbook](../operations/RUNBOOK.md)).

Any request with `TenantContext` answers `303` to `/dashboard/units` when the account left the session's active unit; nothing runs on another unit.

Matched custom-domain hosts serve only `GET`/`HEAD` requests for `/`, `/index.html`, `/static/*`, `/favicon.ico`, `/apple-touch-icon.png`, and that establishment's `/c/{slug}` assets/product pages directly from disk (zero SQLite queries), returning `404` for platform routes and other slugs. An inactive verified host (unpublished, unentitled or suspended) only redirects `/` and `/c/{slug}` to the platform menu. A request marked `X-QR-Custom-Site` by the proxy is `404` when its host is not a verified domain.

## QR POS (internal preview)

All routes under `/dashboard/pos/*` use `TenantContext` + `PosTerminal`/`PosContext`, `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, strict CSP, and bound `_csrf` (`{csrf}.{switch_id}` during a PIN switch, plain `{csrf}` otherwise) on every `POST`, and need an `internal_preview` grant for `pos`. Route list matches [contracts/modules/pos.json](../../contracts/modules/pos.json): counter (`GET /dashboard/pos`), PIN quick-switch (`POST /dashboard/pos/pin`, `/pin/settings`, `/operator/switch`, `/operators/{id}/pin/clear`), offline queue (`GET /dashboard/pos/sales/context`, `POST /dashboard/pos/sales/discard`), setup (`settings`, `operators`, `registers`), sessions (`sessions`, `sessions/{id}`, `movements`, `count`, `reopen`, `close`, `report`), sales (`sales` — HTML 303 or JSON when `Accept: application/json`, `sales/{id}/advance`, `cancel`, `refund`, `ticket`), receipts (`receipts/{id}`, `reprint`), basic stock (`stock`, `stock/{id}/movements`), and owner-only export (`GET /dashboard/pos/export`). Forms carry amounts in reais (`opening_float`, `amount`, `counted_cash`, `cash_amount`...) and discounts in reais or percent; `sales` and `movements` carry an `idempotency_key`, and `sales` repeats `product_id`, `quantity`, `line_discount_kind`, `line_discount_value` and `addon` per line in document order. `refund` and `cancel` accept `cash_session_id`, the open session that gives the money back. See [ADR-033](../decisions/ADR-033-pos-pin-switch-and-offline-sales.md).

## QR Connect API and dashboard (internal preview)

For establishments with an `internal_preview` grant, QR Connect serves `/api/v1/*` (`GET`/`HEAD` reads for `openapi.json`, `establishment`, `catalog`, `orders`, `orders/{id}`, `payments`, `payments/{id}`; non-GET writes for `POST`/`PATCH`/`DELETE /api/v1/catalog/products`, `POST`/`PATCH /api/v1/catalog/categories`, `PATCH /api/v1/catalog/variations/{id}`, `PATCH /api/v1/catalog/options/{id}`, `POST /api/v1/catalog/publish`, `POST /api/v1/orders`, `POST /api/v1/orders/{id}/transitions`). Conventions: JSON only (`415` for other content types, 64 KiB max with `413` `application/problem+json`), `Authorization: Bearer` only, no cookies or CORS, `Cache-Control: no-store`, `X-Request-Id`, `application/problem+json` on errors, mandatory `Idempotency-Key` (1–128 visible ASCII chars; `Idempotency-Replayed: true` on replays), per-credential 60/min, per-establishment 120/min, publish 6/min per establishment, and 30 failed authentications per IP address per minute (`429` with `Retry-After`). Dashboard routes cover `/dashboard/integrations/credentials` (plus credential revoke and webhook create/rotate/enable/disable/delete POSTs with CSRF) and `/dashboard/integrations/orders` (plus external order transition, payment confirmation, and refund POSTs with CSRF). See [CONNECT.md](../modules/CONNECT.md#16-http-contracts).

## QR Loyalty card links & Delivery checkout (internal preview)

| Method | Path | Protection | Notes |
|---|---|---|---|
| `POST` | `/dashboard/loyalty/wallets/{id}/card-link` | `TenantContext` + `loyalty.points.credit` + CSRF | Issues or rotates private `/f/{token}` link and inline QR SVG (shown once, `no-store`, `no-referrer`, `noindex, nofollow`). |
| `POST` | `/dashboard/loyalty/wallets/{id}/card-link/revoke` | `TenantContext` + `loyalty.points.credit` or `loyalty.points.reverse` + CSRF | Revokes the active private card link (stays available after expiry or suspension for owners/managers). |
| `GET` | `/f/{token}` | IP rate limit (60/min) | Private customer card (`no-store`, `no-referrer`, `noindex, nofollow`, zero customer name, phone, email, or birth date, three languages, works without JS). Unknown/revoked returns neutral `404`. |
| `GET` | `/f/{token}/theme.css` | IP rate limit (60/min) | Brand accent CSS variables for strict CSP (`no-store`, `no-referrer`, `noindex, nofollow`). |
| `POST` | `/f/{token}/redeem` | IP rate limit (10/min) + same-origin (`Origin: null` allowed with `Sec-Fetch-Site: same-origin` or absent) + `confirm` + `form_key` | Exchanges a coupon reward via `loyalty.reward.redeem` (`consumer` role), max 5/wallet/day, HMAC-derived code with `/s/{slug}/#cupom=...` when online ordering is available. `GET` redirects to `/f/{token}`. |
| `GET` | `/f/{token}/birthday` | none | Redirects (`303`) to `/f/{token}`, keeping a valid `lang`, so a reload after the form never shows an error. |
| `POST` | `/f/{token}/birthday` | IP rate limit (10/min) + same-origin | Saves birthday day/month (only when module is allowed, program active, and bonus > 0) or removes it; redirects (`303`) to `/f/{token}?notice=...`. The card shows only whether a date is saved, never the date itself. |

Storefront `/api/storefront/v1/{slug}/quotes` returns optional `loyalty_program_active` (omitted when false) and limits unmatched loyalty-format quote guesses at 300/min per establishment (`FailureLimiter`, returning normal quote with `coupon.status = "invalid"`, never `429`; Delivery coupons are unaffected). `POST /orders` accepts optional `loyalty_opt_in` (default `false`, omitted when serializing `false`). `GET /orders/{order_id}` returns optional `estimated_loyalty_points` (never a balance).

## QR Kitchen (internal preview)

All `/dashboard/kitchen/*` routes emit `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, and `X-Robots-Tag: noindex, nofollow`. All `/kitchen/*` routes emit `Cache-Control: no-store`, `Referrer-Policy: same-origin` (so browsers send the real `Origin` header on same-origin HTML form POSTs; `Origin: null` is never accepted), and `X-Robots-Tag: noindex, nofollow`. Both groups enforce a 16 KiB body limit. Route list matches [contracts/modules/kitchen.json](../../contracts/modules/kitchen.json):

- **Dashboard (`TenantContext`, session CSRF)**: board (`/dashboard/kitchen`), settings (`/dashboard/kitchen/settings`), display (`/dashboard/kitchen/display/{station_id}` and `/board`), dispatch (`/dashboard/kitchen/dispatch`, `/board`, `/handoff`), sold-out (`/dashboard/kitchen/products/{id}/availability` — `kitchen.product.availability`), screen management (`/dashboard/kitchen/devices`, `/{id}/rename`, `/{id}/new-code`, `/{id}/disconnect`), and station deactivation/reactivation/deletion (`/dashboard/kitchen/stations/{id}/deactivate`, `/{id}/activate`, `/{id}/delete`).
- **Unpaired screens (`/kitchen/*`)**: pairing (`GET`/`POST /kitchen/pair`, IP rate limit 10/min, same-origin check), standalone station or dispatch screen (`GET /kitchen/screen` redirects unpaired/revoked tablets to `/kitchen/pair`, `GET /kitchen/screen/board` returns `401` when unpaired/revoked and `ETag`/`304` with a random per-process boot prefix otherwise), and device POSTs (`/items/{id}/transition`, `/alerts/{id}/acknowledge`, `/products/{id}/availability`, `/dispatch/handoff`) authenticated solely by `qr_kitchen_device` (`Path=/kitchen; HttpOnly; SameSite=Strict`) with device-bound CSRF and same-origin verification. Native form POSTs redirect back to `/kitchen/screen` with an error flash on conflict/not-found/validation/entitlement denials and to `/kitchen/pair` when unpaired or disconnected (while polling and `Accept: application/json` hand-off calls keep `401` and JSON `409`). When the module or the permission ends, `GET /kitchen/screen` answers `403` with `Refresh: 60; url=/kitchen/screen`; a failed form action always returns `303` to `/kitchen/screen` with its message.

## Team and invitations (QR Core, ADR-022)

All routes emit `Cache-Control: no-store` and `Referrer-Policy: no-referrer`; public invite routes also emit `X-Robots-Tag: noindex, nofollow`. All authenticated `POST` routes verify `_csrf`.

| `GET` | `/dashboard/team` | `TenantContext` + `members.view` | Lists members (`establishment_members` + `establishment_member_roles`), pending invitations, and unlinked active courier profiles. Accepts optional `?role=` and `?courier_id=` to preselect the invite form. |
| `GET` | `/dashboard/team/invitations` | `TenantContext` + `members.view` | Redirects (`303`) to `/dashboard/team` so language-switch fallbacks never hit `405`. |
| `POST` | `/dashboard/team/invitations` | `TenantContext` + `members.manage` + CSRF + 10/min/est | Creates a single-use 7-day invitation (max 30 pending). Renders `201` with the raw link once, copy control, and `https://wa.me/?text=` share link; never stored raw or put in URLs. |
| `POST` | `/dashboard/team/invitations/{id}/revoke` | `TenantContext` + `members.manage` + CSRF | Revokes a pending invitation of a role the actor may manage (`404` cross-tenant, `403` for a role the actor may not manage, `303` with an error flash if already accepted). |
| `POST` | `/dashboard/team/members/{account_id}/role` | `TenantContext` + `members.manage` + CSRF | Changes role across membership tables with single-row invariant; demoting a `manager` deletes `establishment_members` (revoking Connect keys and cascading MCP grants). |
| `POST` | `/dashboard/team/members/{account_id}/remove` | `TenantContext` + `members.manage` + CSRF | Removes member, unlinks `fleet_couriers.account_id` while keeping profile/history, emits `MemberRoleChanged`. Takes effect on the next request. |
| `GET` | `/invite/{token}` | Public (`OptionalAuth`), `noindex`, `no-referrer` | Shows establishment name, role and description, or an identical neutral `404` for unknown/malformed/used/revoked/expired tokens. Signed-out buttons link to `/login?invite={token}` and `/register?invite={token}`. |
| `POST` | `/invite/{token}/accept` | Session + CSRF + 10/min/IP | Atomic `BEGIN IMMEDIATE`: checks token and `suspended_security`, blocks downgrades, links courier profile, switches active unit with CSRF rotation, appends `MemberRoleChanged` v1, redirects to role start page. |

Legacy staff e-mail routes (`POST /dashboard/tables/staff`, `POST /dashboard/tables/staff/{account_id}/remove`, `POST /dashboard/kitchen/staff`, `POST /dashboard/kitchen/staff/{account_id}/remove`) and the `email` field of QR Fleet courier creation were removed.

## Scheduled orders and half-and-half items (ADR-026)

| Method | Path | Auth & Guards | Behavior |
|---|---|---|---|
| `GET` | `/api/storefront/v1/{slug}/slots?mode=` | Public (`delivery.order.place`), `no-store`, `delivery_quote_ip` | Returns `time_zone`, `today` (local calendar `YYYY-MM-DD`), `open_now` (for `mode`), `scheduling_enabled`, and available future slots, omitting full slots and respecting pauses. |
| `POST` | `/dashboard/products/{id}/half-and-half` | `TenantContext` + `menu.draft.edit` + CSRF | Toggles `product_half_and_half` for the product and marks the draft as unpublished. |

`POST /api/storefront/v1/{slug}/quotes` and `POST /api/storefront/v1/{slug}/orders` accept optional `scheduled_for` (RFC 3339) and optional line `half` (`{product_id, variation_id}`). `GET /api/storefront/v1/{slug}/orders/{order_id}` and Connect `GET /api/v1/orders*` expose nullable `scheduled_for`. `GET /dashboard/delivery/orders.csv` appends `scheduled_for` as the last column.

## Complete items across channels and table paper tickets (ADR-029)

| Method | Path | Auth & Guards | Behavior |
|---|---|---|---|
| `POST` | `/dashboard/menu/addons/half-and-half-pricing` | `TenantContext` + `menu.draft.edit` + CSRF | Sets `half_and_half_settings.pricing_rule` (`highest` \| `average`) and marks draft/storefront unpublished when changed. |
| `GET` | `/dashboard/tables/tickets` | `TenantContext` + `tables.order.progress`, `no-store` | Lists open-session unprinted table orders (plus recent prints for reprints), ETag/`304` polling, audio alert, print all/one. |
| `POST` | `/dashboard/tables/tickets/mark-printed` | `TenantContext` + `tables.order.progress` + CSRF | Appends `(order_id, copy_number)` to `table_order_prints` (`ON CONFLICT DO NOTHING`); rejects foreign `order_id` with `404`. |
| `GET` | `/dashboard/tables/orders/{order_id}/ticket` | `TenantContext` + `tables.order.progress`, `no-store` | Thermal `80mm`/`58mm` ticket without prices (`"2ª via"` on copy ≥ 2). `GET` never writes. |

`POST /api/tables/v1/sessions/{session_id}/orders`, `POST /dashboard/tables/sessions/{session_id}/orders` (now with hidden `idempotency_key`), `POST /dashboard/pos/sales` (`half_product_id` with `product:variation`), and Connect `POST /api/v1/orders` accept half-and-half items. Connect `GET /api/v1/orders/{id}` exposes `halves` when present (omitted when empty).

## Order ratings, coupon rules, loyalty tiers and birthday bonus (ADR-028)

| Method | Path | Auth & Guards | Behavior |
|---|---|---|---|
| `POST` | `/api/storefront/v1/{slug}/orders/{order_id}/rating` | Public (`delivery.order.rate`), `delivery_rating_ip` (10/min/IP) | Submits 1–5 stars + optional 500-char comment once within 30 days of `completed` using cancel token. |
| `GET` | `/dashboard/delivery/ratings` | `TenantContext` + `delivery.rating.moderate` | Moderation inbox (30/90d averages, breakdown, filters `all`/`low`/`unanswered`/`hidden`, low-unanswered badge). |
| `POST` | `/dashboard/delivery/ratings/{order_id}/reply` | `TenantContext` + `delivery.rating.moderate` + CSRF | Saves or edits a reply (≤500 chars) and logs text-free audit row. |
| `POST` | `/dashboard/delivery/ratings/{order_id}/hide` | `TenantContext` + `delivery.rating.moderate` + CSRF | Hides or unhides a rating (hidden ratings still count toward averages) and logs text-free audit row. |
| `POST` | `/f/{token}/birthday` | IP limit + same-origin | Saves birthday day/month once with consent, or removes (`action=remove`). `GET` redirects to `/f/{token}`, keeping a valid `lang`. |
| `POST` | `/dashboard/loyalty/growth` | `TenantContext` + `loyalty.reward.configure` + CSRF | Saves rolling tier period (`90`/`180`/`365`) and birthday bonus points (`0` off). |
| `POST` | `/dashboard/loyalty/tiers`, `/tiers/{id}`, `/tiers/{id}/delete` | `TenantContext` + `loyalty.reward.configure` + CSRF | Manages up to 4 rolling tiers with localized names and multipliers. |
| `POST` | `/dashboard/loyalty/wallets/{id}/birthday` | `TenantContext` + CSRF | Staff set/correct/remove birthday day/month (removal allowed after expiry). |

`GET /api/storefront/v1/{slug}/orders/{order_id}` adds optional `can_rate` and `rating` and hashes rating state into its ETag. `POST /api/storefront/v1/{slug}/quotes` adds optional `free_delivery`, `first_order_only`, `reason`, and `schedule` fields inside `coupon`.

## QR Connect automations, batch import and period filters (ADR-032)

| Method | Path | Auth & Guards | Behavior |
|---|---|---|---|
| `GET` | `/dashboard/integrations/automations` | `TenantContext` + `connect.integrations.view` | Lists automations, 7-day counts, last 10 runs, and recipe forms (owner). |
| `POST` | `/dashboard/integrations/automations` | `TenantContext` + `connect.automation.manage` + CSRF | Creates an automation from a fixed recipe (`422` re-renders form preserving input). |
| `POST` | `/dashboard/integrations/automations/{id}/enable` | `TenantContext` + `connect.automation.manage` + CSRF | Re-enables a rule and resets `enabled_at_ms`. |
| `POST` | `/dashboard/integrations/automations/{id}/disable` | `TenantContext` + `connect.automation.disable` + CSRF | Pauses a rule (allowed after expiry/suspension). |
| `POST` | `/dashboard/integrations/automations/{id}/delete` | `TenantContext` + `connect.automation.disable` + CSRF | Removes a rule and cascades its runs. |
| `POST` | `/api/v1/catalog/imports` | `ApiGuard` (`catalog.write`, 1 MiB body limit) | Atomic idempotent batch create/update of 1–200 draft products (`published: false`, per-line `422` errors; create requires `category_id`, `name`, `price_centavos`; update requires `id` plus at least one changed field). |

`GET /api/v1/orders` and `GET /api/v1/payments` accept optional inclusive `from`/`to` (`YYYY-MM-DD`, max 366 days) over stored `business_date`.

## Customer referral bonuses and full data export (ADR-034)

| Method | Path | Auth & Guards | Behavior |
|---|---|---|---|
| `POST` | `/dashboard/loyalty/referral` | `TenantContext` + `loyalty.reward.configure` + CSRF | Saves referral points, minimum first order (reais), and monthly cap. |
| `GET` | `/dashboard/loyalty/referrals` | `TenantContext` + (`loyalty.reward.configure` or `loyalty.points.reverse`) | Paginated referral list (50/page); stays readable after expiry for owner and manager. |
| `GET` | `/dashboard/settings/data-export` | `TenantContext` + `data.export` (`no-store`) | Owner-only full export request page and recent job status list. |
| `POST` | `/dashboard/settings/data-export` | `TenantContext` + `data.export` + CSRF | Queues one background export (1 active, up to 2 counted per 24 h); repeated clicks return the active job. |
| `GET` | `/dashboard/settings/data-export/{id}` | `TenantContext` + `data.export` (`no-store`, `attachment`, `nosniff`) | Streams a `ready` unexpired JSON file from disk; redirects with flash if the file is missing. |

`POST /api/storefront/v1/{slug}/quotes` (and `409` repriced quotes from `POST /orders`) add phone- and code-independent optional `referral_active` and `referral_min_order_centavos`. `POST /orders` accepts optional `referral_code` (omitted when absent to preserve idempotency fingerprints).

## Phone Web Push notifications (QR Core, ADR-035)

| Method | Path | Auth & Guards | Behavior |
|---|---|---|---|
| `GET` | `/dashboard/notifications` | `TenantContext` + at least one offered kind (`403`), then VAPID key (`404`) | Team devices, per-device kind switches, test trigger, removal, and blocked/iPhone help. |
| `GET` | `/dashboard/notifications/manifest.webmanifest` | `TenantContext`, VAPID key (`404`), `no-store` | Authenticated manifest (`id` and `start_url` `/dashboard/notifications`, `scope` `/dashboard/`). |
| `GET` | `/dashboard/notifications/sw.js` | `TenantContext`, VAPID key (`404`), `no-store` | Shared `notify-worker.js` restricted to fixed team paths, no fetch/cache. |
| `POST` | `/dashboard/notifications/devices` | `TenantContext` + CSRF + offered kind (`403`) + VAPID key (`404`) | Registers or refreshes a team device (max 5/account/unit; replaces oldest; hands over matching endpoint+keys across units; `409` when the endpoint belongs to another account with other keys). Optional `device_id`: the id from the last registration; the same device then keeps its kinds when the endpoint changed or was reported gone by the provider, and an unknown id is ignored. |
| `POST` | `/dashboard/notifications/devices/{id}/kinds` | `TenantContext` + CSRF + offered kind (`403`) + VAPID key (`404`) | Saves enabled kinds intersected with what the live role may receive. |
| `POST` | `/dashboard/notifications/devices/{id}/test` | `TenantContext` + CSRF + offered kind (`403`) + VAPID key (`404`) | Queues one test notification to that device (one per 10 s; `404` for a device that is not the caller's). Redirects with a message that says whether it was queued or the queue of the establishment is full. |
| `POST` | `/dashboard/notifications/devices/{id}/revoke` | `TenantContext` + CSRF (`*`) | Removes the caller's own device (also after role change). |
| `GET` | `/courier/notifications/sw.js` | Courier context + VAPID key (`404`), `no-store` | Shared `notify-worker.js` restricted to `/courier`. |
| `POST` | `/courier/notifications` | Courier context + CSRF + `fleet.offer.accept` + VAPID key (`404`) | Registers or refreshes a courier device (`surface = courier`), with the same optional `device_id` and `409`. |
| `POST` | `/courier/notifications/others/revoke` | Courier context + CSRF | Removes the courier's other devices of this unit; the optional `device_id` names the one to keep (`204`). |
| `POST` | `/courier/notifications/{id}/revoke` | Courier context + CSRF | Removes the courier's own device (`204`). |
| `POST` | `/api/storefront/v1/{slug}/orders/{order_id}/notifications` | Public (`cancel_token`), same-origin, `delivery_notify_ip` (20/min) | Enables (`200`, max 2/order, requires key and open un-erased order) or disables (`204`, skips key/state checks) order alerts. |

`GET /api/storefront/v1/{slug}/orders/{order_id}` adds optional `notify_key` when a VAPID key is set and the order is still open, folding the first 8 hex characters of its SHA-256 hash into the `ETag`.
