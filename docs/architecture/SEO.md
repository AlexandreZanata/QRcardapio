# SEO & GEO Architecture

QR Cardápio implements a full technical SEO, international multilingual routing, and Generative Engine Optimization (GEO) stack compiled directly into the Rust binary with strict Content Security Policy compliance.

## 1. Crawl Control & Machine-Readable Endpoints

| Endpoint | Content Type | Purpose |
|---|---|---|
| `GET /robots.txt` | `text/plain; charset=utf-8` | Allows public landing, segments, tools, guides, and `/c/*` menus for `*`, `OAI-SearchBot`, `ChatGPT-User`, `GPTBot`, `ClaudeBot`, `Claude-SearchBot`, `PerplexityBot`, and `Google-Extended`. Disallows `/dashboard`, `/onboarding`, `/admin`, `/login`, `/register`, `/logout`, `/reset-password`, `/mcp`, `/webhooks/`, `/healthz`, `/readyz`, and `/api/tools/`. Advertises `Sitemap: {PUBLIC_BASE_URL}/sitemap.xml`. |
| `GET /sitemap.xml` | `application/xml; charset=utf-8` | Dynamic XML sitemap with strong `ETag` (`304 Not Modified`), full `xmlns:xhtml` bidirectional `hreflang` links (`pt-BR`, `en`, `es`, `x-default`) across all public routes, plus live published `/c/{slug}` menus queried from SQLite (`is_published = 1`). |
| `GET /llms.txt` | `text/plain; charset=utf-8` | Structured Markdown overview for language models and AI search assistants linking to localized landing pages, vertical blueprints, free utilities, and guides. |
| `GET /manifest.webmanifest` | `application/manifest+json; charset=utf-8` | Web App Manifest referencing `192x192`, `512x512`, and maskable PNG icons. |
| `GET /favicon.ico`, `GET /apple-touch-icon.png` | `image/x-icon`, `image/png` | Standard root icon endpoints served from `static/icons/`. |

## 2. Multilingual Clusters & Zero-Reload Navigation

- Canonical localized entry points: `/` (`pt-BR`), `/en` (`en`), and `/es` (`es`), with `301 Permanent Redirect` from `/en/` and `/es/`.
- `ExplicitRequestLocale` resolves `/` only from `?lang=` or the `qr_lang` cookie (never `Accept-Language`) so search crawlers consistently receive `pt-BR` on `/` while browser language selections remain preserved.
- `/?lang=en` or `/?lang=es` consolidates its `<link rel="canonical">` and Open Graph URLs to `/en` or `/es`.
- On the landing page, `static/js/i18n.js` updates the visible path via `history.replaceState` when switching languages without reloading, and updates `<meta name="description">`.
- All SEO subpages (`segments`, `tools`, `guides`, terms of use and privacy policy) form fully connected 3-language `RouteCluster` maps with self-referencing canonical URLs and bidirectional `hreflang` + `x-default`.

## 3. Structured Data (`JSON-LD @graph`)

All JSON-LD payloads are serialized through `src/seo/schema.rs` using `safe_json_ld`, escaping `<`, `>`, and `&` into `\u003c`, `\u003e`, and `\u0026` to uphold strict XSS hygiene inside `<script type="application/ld+json">`.

- **Landing (`/`, `/en`, `/es`)**: `Organization`, `WebSite`, `SoftwareApplication` (including multi-cycle `Offer` entries across `BillingPlan::ALL` — Monthly, Semiannual, and Annual — when plans are shown), `WebPage`, `HowTo`, and `FAQPage` (synced to the 8 visible `<details>` items in `#faq`).
- **Solutions by Vertical**: `Organization`, `WebSite`, `WebPage`, `BreadcrumbList`, `FAQPage`.
- **Free Tools**: `Organization`, `WebSite`, `WebApplication` (`isAccessibleForFree: true`, `price: "0"`), `BreadcrumbList`, `FAQPage`.
- **Guides**: `Organization`, `WebSite`, `Article`, `BreadcrumbList`, `FAQPage`.
- **Terms and Privacy**: `Organization`, `WebSite`, `WebPage`, `BreadcrumbList` on `/termos`, `/en/terms`, `/es/terminos`, `/privacidade`, `/en/privacy`, and `/es/privacidad`.
- **Published Static Menus (`/c/{slug}`)**: `FoodEstablishment` + `Menu` (`MenuSection` -> `MenuItem` -> `Offer` formatted via exact integer centavos math). When opted in via `public_menu_profiles`, `FoodEstablishment` also emits `PostalAddress` (`addressCountry: "BR"`, never `reference`), `openingHoursSpecification` (`24:00` mapped to `23:59`; overnight windows keep their closing time), and `specialOpeningHoursSpecification` (60 latest exceptions; closed days as `00:00`–`00:00`). An uploaded cover becomes the hero, Open Graph (`og:image`), Twitter Card, and JSON-LD `image`. Draft previews (`/dashboard/preview`) emit `noindex, nofollow` and omit canonical/JSON-LD.

## 4. Programmatic SEO (pSEO), Free Tools & GEO Content

- **8 Business Vertical Pages** (`src/seo/segments_{pt,en,es}.rs`): Restaurants, Burger Shops, Coffee Shops, Snack Bars, Pizzerias, Açaí & Ice Cream Shops, Bakeries, and Bars & Pubs — each with Answer-First GEO summaries, tailored pain points, sample category blueprints, tabletop tips, and FAQs.
- **3 Free Zero-Signup Tools** (`src/seo/tools.rs`, `src/http/handlers/seo/tools.rs`, `static/js/seo-tools.js`):
  1. Menu QR Code Generator (live preview + vector SVG and 1024 px PNG downloads via rate-limited `/api/tools/qr.{svg,png}`).
  2. Food Cost & Menu Pricing Calculator (integer centavos math in the browser with target CMV presets).
  3. Printable Tabletop QR Tent Generator (with dedicated `@media print` sheet).
- **4 Operational Guides** (`src/seo/guides_{pt,en,es}.rs`): Creation guide, PDF vs. Digital Menu comparison table, Google Maps reviews playbook, and Menu Engineering & QR printing standards.

## 5. Social Previews, Icons & Core Web Vitals

- Localized 1200×630 PNG social cards (`static/images/og-{pt-BR,en,es}.png`) power `og:image` and `twitter:card` (`summary_large_image`).
- `templates/landing/index.html` preloads the responsive hero LCP dashboard WebP image (`<link rel="preload" as="image" imagesrcset=...>`).
- Zero inline `<script>` execution and zero `style="..."` attributes preserve strict `script-src 'self'; style-src 'self'` CSP compliance across all SEO pages.

## 6. Automated SEO Contracts & CI Protection

- [tests/seo.rs](../../tests/seo.rs) and [tests/seo_contracts.rs](../../tests/seo_contracts.rs) validate every URL emitted by `/sitemap.xml` (63 static multilingual pages + dynamic `/c/{slug}` menus): `200 OK`, strict CSP, zero inline styles/scripts, single `<h1>`, unique titles (`30..=68` chars) and descriptions (`110..=165` chars), HTML/XML `hreflang` parity and full bidirectional reciprocity, valid `@graph` JSON-LD without fabricated `aggregateRating`/`Review` nodes, exact OG/icon PNG dimensions, live `llms.txt` and footer link integrity, and `noindex, nofollow` on auth/error/preview routes.
- GitHub Actions runs `branch-policy` (enforcing [BRANCH_POLICY.md](../agents/BRANCH_POLICY.md)), `seo-contracts`, and `quality` as required PR checks before merging into protected `main`.

## QR Delivery storefront discovery

The development storefront at `/s/{slug}/` is separate from the indexed menu at `/c/{slug}`. The storefront points to its own canonical URL and uses `noindex`. No storefront entries are added to the public sitemap during development. The private tracking panel shares the storefront route and its data is only retrieved using a high-entropy order ID.
