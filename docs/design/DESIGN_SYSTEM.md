# Design System & Native i18n Frontend

## Visual Tokens (`static/css/tokens.css`)

- **Palette**: Warm off-white background (`#FAF7F2`), pure card surface (`#FFFFFF`), warm sand border (`#E7E0D5`), espresso charcoal ink (`#1C1917`), warm stone secondary ink (`#57534E`), default terracotta coral accent (`#D9532F`).
- **Brand Theming**: Published menus and owner previews load a generated external stylesheet (`theme-{hash8}.css` or `/dashboard/theme.css`) setting `--brand-accent`, `--brand-accent-hover`, `--brand-accent-ink` (computed via sRGB luminance for WCAG AA contrast), and `--brand-soft`.
- **Typography**: System UI sans-serif stack for instant first paint, zero external font requests, and crisp legibility on budget Android smartphones.
- **Touch Targets & Accessibility**: Interactive controls enforce `min-height: 44px`, keyboard `:focus-visible` outlines, skip links, semantic landmarks (`<header>`, `<main>`, `<nav>`, `<footer>`), and `aria-live="polite"` alerts.

## Landing Page and Dashboard

The landing page uses its own cream, blue, yellow, and pink palette. The device illustration uses real browser captures of the owner dashboard and public mobile menu for a fictional establishment. The enlarged WebP files are captured natively at 3840 × 2160 and 2160 × 3840 pixels. The landing selects smaller WebP derivatives through `srcset` and uses translated captions and alternative text. Keep personal information out of captures. The three original food photos under `static/images/` can be used to recreate the fictional menu.

Dashboard pages share a dark sidebar, a workspace header with a language switcher, and an active link marked with `aria-current="page"`. On narrow screens, `static/js/app.js` enables a collapsible sidebar with keyboard dismissal. The navigation remains visible without JavaScript. The operations page adds shortcuts to its establishment and publication tables.

The dashboard uses the original `static/icons/dashboard.svg` illustrations for navigation, metrics, and actions. The Guide button opens a keyboard-accessible dialog and highlights controls annotated by `components/guide_hint.html`. It scrolls each control into view, reveals collapsed fields for its explanation, and restores the previous view on close. The component reads translated instructions from the page catalog.

### Visão geral do cardápio

Os selos da visão geral usam `components/dashboard_status.html` com texto e ícones próprios para No ar, Atualizado, Alterações pendentes e Rascunho. Os três indicadores reutilizam o componente de métricas do painel. A folha `dashboard-overview.css` dá aos cartões da visão geral fundos em azul, rosa e amarelo, contornos escuros e ilustrações do sprite do painel. Em telas estreitas, os cartões se empilham e os selos quebram de linha.

### Dashboard forms

Use the Askama macros in `templates/components/form_fields.html` for labeled text and URL fields, textareas, lists, checkboxes, and file inputs. Settings and onboarding also share the permanent address and brand color controls. Use the compact control variants for editable table rows. Pass catalog keys for labels, placeholders, and help text, and attach tutorial hints through `guide_key`.

The field stylesheet defines control heights, focus states, hint placement, and responsive field pairs. Textareas with an explicit limit show a live count. Preset swatches update the native color input and its displayed hexadecimal value. The permanent address remains selectable when locked.

For screens with a file field, include `components/file_picker.html` once in the dashboard layout's `file_picker` block. Set the accepted formats and limits on the field to match its server endpoint. The dialog stages one file and previews images locally using a data URL allowed by CSP. Applying the selection populates the form's native file input for its usual multipart submission. The native input remains available when JavaScript or dialog support is unavailable. The modal uses `static/images/file-picker-chef.webp`, an original illustration of a chef holding a yellow frame with a pink burger.

Dashboard action links, submit buttons, icon tiles, section headings, and illustrated tips share `components/panel_controls.html`. The primary variant uses the landing's blue from `tokens.css`. Menu editing and the overview reuse the CSRF-protected form in `components/panel_publication.html`. The overview groups preview and live links below the publish action. Menu import uses the featured file field alongside a native disclosure for pasted text and a list of reading tips.

### Dashboard dialogs

`components/panel_dialog.html` provides a common heading, close control, and form actions. `panel-dialog.js` opens native dialogs, sets initial focus, and restores focus to the opener. Category creation uses the same fields as the standalone form, reports validation inside the dialog, and returns to the current editor page after saving. The editor link opens the standalone form when dialog support is unavailable.

Product creation uses the same dialog controls. `components/product_fields.html` shares the fields with the standalone form and product edit page. The category action preselects its category, and the standard file picker stages the photo within the product dialog. The dialog keeps save and cancel in the footer while the fields scroll. Validation keeps the user's inputs and photo in the form.

`components/panel_confirmation.html` uses the same dialog controls for actions that need explicit confirmation. The unpublish confirmation focuses Cancel by default and explains how republishing restores the same link and QR code. Its trigger exposes a confirmation disclosure when dialog support is unavailable.

The unpublish artwork is saved in `static/images/unpublish-chef.webp`. It was generated with the built-in ImageGen tool and resized to a transparent 384 × 288 WebP.

> Use case: stylized-concept. Original transparent sticker illustration for the QR Cardápio dashboard confirmation to temporarily unpublish a digital restaurant menu. A friendly young chef in a white toque and deep cobalt-blue apron calmly flips a small yellow storefront sign that shows a bold pause symbol (two bars, no text). Include a small intact black and cream QR menu placard nearby, clearly still usable after reopening. Single compact composition, centered, clearly legible at 180px. Match the brand's cream #fff9ee, cobalt #263be8, yellow #ffdc38, strawberry pink #ff5596 and bold dark navy #161721 outlines. Clean playful editorial sticker style, flat fills and subtle hand-drawn character warmth, similar to a contemporary Brazilian food SaaS landing page. Make the mood temporary and calm, not alarming. No lettering, words, brand symbols, drop shadows beyond the sticker, border, or background. Genuine alpha outside the sticker.

### Responsive dashboard tables

The menu editor shows a single table with category headers separating product rows. Desktop aligns the product, price, availability, and actions in columns. Narrow layouts put the product and price on one line and the availability and actions below. Icon actions use translated accessible labels and tooltips. The page groups at most 12 products or empty categories, and keeps the current page through editor actions.

Operational records, OCR history, and OCR review use the mobile table labels in `dashboard-tables.css`. Narrow screens show each row with its field labels so values and inputs can be read without horizontal scrolling. The QR sheet scales its symbol within the available screen width and keeps a separate print layout.

### Card pages: business hours and customers

The business hours and customers pages follow the settings layout through `static/css/panel-pages.css`. Each page has a heading with a yellow icon tile and a subtitle, a main column and a side column, and cards with icon section headings. The side column stacks below the main column under 62rem. Primary actions sit in a card footer and use the blue variant from `components/panel_controls.html`.

`commerce-hours.css` shows delivery and pickup as selectable cards and the standard week as one row per day. An empty day shows the translated "Closed" placeholder. The service status in the heading is green when open, yellow when paused and gray when closed. Special dates appear with a localized date in the side column, next to the pause control.

`commerce-customers.css` lists customers in a table with the mobile labels from `dashboard-tables.css`, with the new customer form in the side column. The customer page groups the profile and addresses in the main column and puts export and erasure in a privacy card. Both pages attach contextual tutorial hints. The add-on catalog and delivery screens still use `dashboard-commerce.css`.

### Landing page assets

The Google Maps section pairs the landing's highlighted headline and buttons with two HTML mockups. The profile shows Brasa 128, a fictional hamburger restaurant with a cream façade, cobalt frames, and a yellow awning. The phone illustrates the review invitation shown in a published menu. The profile panel combines the storefront, business details, and a labeled comparison of simulated averages, totals, and 1–5 star distributions. The before card uses light gray and the after card uses the landing's cobalt blue with white text and yellow rating bars. The overlapping phone shows the invitation above a burger photograph. Narrow screens place the rating comparison below the overlap inside the profile panel. Profile views are an owner performance metric and sit outside the public profile demonstration. [Google Business Profile performance documentation](https://support.google.com/business/answer/9918094?hl=pt-BR)

The review phone uses `landing-review-frame.svg` as the artwork source. Its transparent WebP exports are 540, 1080, and 2160 pixels wide, and the browser selects the frame through `srcset`. The screen renders its translated text and SVG icons in HTML. The complete Portuguese mockup is exported to `landing-review-4k.webp` at 2160 × 3840 pixels by capturing the straight phone at 270 × 480 CSS pixels and a device scale of eight.

See the [guide to applying the landing style](GUIA_ESTILO_LANDING.md) for the visual tokens, page structure, and reusable examples for this repository and other projects.

The brand mark and icon sprites live under `static/icons/`. The landing's features and how-it-works sections share the illustrated SVG sprite, with bold outlines and fills from the landing palette. Keep decorative icons hidden from assistive technology when the adjacent text already names the action. Landing assets are served from `static/images/` and CSS stays scoped to the landing and dashboard layouts.

### Cardápio demonstrativo do Bistrô da Praça

Preserve `static/images/landing-demo-qr.svg`. A placa é um link para o cardápio de exemplo, e o endereço já codificado usa o fragmento `#demonstracao` para chegar ao mesmo destino. O catálogo usa o tema azul cobalto do painel e as fotos do hambúrguer da casa e das fritas da landing. As sete novas fotos foram geradas com o ImageGen e ficam em `src/application/demo_menu/images/`.

O conjunto de prompts usou uma fotografia comercial quadrada por item, com luz lateral quente, mesa de madeira caramelizada e composição central a 45 graus. Os temas foram duplo smash com bacon, hambúrguer de grão-de-bico, combo com fritas e cola, anéis de cebola, limonada, milkshake de morango e brownie com sorvete. Cada composição pediu ingredientes nítidos, fundo desfocado e ausência de texto, marcas e marcas-d'água.

### Integrações de IA na landing

A seção `#integracoes-ia` explica as operações no rascunho, a revisão do proprietário e a ativação por MCP. Os cartões usam SVGs originais como identificação dos clientes. O Gemini aparece como opção de modelo dentro do Google Antigravity. O atalho para o painel depende de `MCP_ENABLED` e a área de ativação mostra o endereço do conector, o runbook e o estado da homologação.

- O cartão do ChatGPT usa o Blossom preto do [pacote oficial da OpenAI](https://cdn.openai.com/brand/openai-logos.zip), com cor fixa para o fundo claro. [Guia da marca OpenAI](https://openai.com/brand/)
- [Ícone oficial do Claude](https://platform.claude.com/docs/en/manage-claude/oauth-apps/branding-samples#download-the-logo).
- [Kit do Google Antigravity](https://antigravity.google/press) e [SVG do Gemini](https://www.gstatic.com/lamda/images/gemini_sparkle_aurora_33f86dc0c0257da337c63.svg).

O bloco de ativação organiza as etapas de configuração e autorização ao lado do endereço MCP. O botão de copiar usa o controle do painel quando a API de área de transferência está disponível. O endereço permanece selecionável. O guia abre pelo botão amarelo e a validação técnica fica em uma seção expansível.

A faixa branca abaixo das integrações usa ilustrações próprias do sprite da landing para nove tipos de comércio. Duas cópias visuais da lista formam o ciclo contínuo, e a segunda fica oculta para leitores de tela. O movimento pausa quando o mouse entra na faixa. A preferência por movimento reduzido exibe a lista completa, parada e com quebra de linha.

A ilustração foi criada com o ImageGen integrado e exportada como WebP transparente em 620 e 1240 pixels de largura, em `static/images/landing-ai-menu-620.webp` e `static/images/landing-ai-menu-1240.webp`.

> Use case: illustration-story. Asset type: original transparent hero illustration for the QR Cardápio landing section about MCP integrations. Draw a friendly Brazilian restaurant owner with a white chef hat, creamy shirt and cobalt-blue apron reviewing a digital menu draft on a tablet at a small counter. On the tablet, show a clean food photo thumbnail of a burger and abstract short rows with one pink edit accent. Beside it, show a clear printed yellow restaurant QR tabletop sign with a decorative QR-like pattern, plus a small separate cream review card with a bold blue check. The owner is actively reviewing the tablet before publishing. Medium shot, composition contained entirely in the center, generous clear silhouette, landscape 4:3, readable at 350 pixels wide. Match QR Cardápio's modern Brazilian editorial sticker illustration style: bold almost-black navy outlines #161721, warm cream #fff9ee, ultramarine #263be8, golden yellow #ffdc38, strawberry pink #ff5596. Flat filled shapes, a little screen-printed texture, subtle depth and white sticker highlights. Transparent outer background with true alpha, crisp edges. No letters, numbers, text, wordmarks, third-party logos, watermarks, or drawn interface from an existing app. Do not depict automatic publication.

## Public Menu

The public menu uses the establishment's brand color, logo and cover. The catalog keeps search and category navigation close to the list on touch screens. On desktop, navigation sits alongside a grid. Each product card is a link with a thumbnail, name, price and availability. A product page shows the larger photo, description and any published ingredients or extras, with a return link to its category. Language switching applies in place to both views. Links remain usable with JavaScript disabled. Use `menu-catalog.css` for the catalog and `menu-product.css` for product layouts. Legacy snapshots continue to use `menu.css`.

## Illustrated States

Menu editing, import history, and operations show an illustrated empty state when there are no records. The error page uses the same chef character and the artwork for missing pages, restricted access, or service failures. The status code remains visible and the text is translated through the existing catalog.

## Zero Inline Scripts or Styles (Strict CSP)

`Content-Security-Policy` sets `script-src 'self'; style-src 'self'`. Consequently:
- No `style="..."` attributes exist in any HTML template (palette swatches use `.swatch-*` CSS classes).
- No executable inline `<script>` tags exist anywhere (only inert `<script type="application/json" id="qr-menu-i18n">` in static menus).

## Full Native Zero-Reload Multilingual i18n (`pt-BR`, `en`, `es`)

1. **Server-Side Resolution (`src/http/middleware/locale.rs`)**: `?lang=` query > `qr_lang` cookie > `Accept-Language` quality header > `pt-BR` default. Every page renders SSR in the active locale with zero flash of untranslated text.
2. **Dynamic Pages (`static/js/i18n.js`)**:
   - The illustrated language picker shows the active language in a native disclosure. Choosing an option fetches `/static/i18n/{locale}.json?v={hash}` once and updates page text, prices, the document language, and the active icon in place. It preserves unsaved form inputs and stores the choice in the `qr_lang` cookie and local storage.
   - Without JS, links still resolve cleanly via `?lang={locale}`.
3. **Static Public Menus (`/c/{slug}`, `static/js/menu.js`)**:
   - Published HTML embeds ~1.6 KB `#qr-menu-i18n` JSON for chrome strings and `data-pt` / `data-en` / `data-es` attributes for owner-provided translations.
   - Switching `PT | EN | ES` updates the interface, formatted BRL prices, and translated dishes in place from the embedded catalog.
   - Existing snapshots adopt the same compact picker when `static/js/menu.js` enhances their previous language controls.

### Assinatura

A seção do Plano Essencial usa a mesma faixa de fundo de `.landing-how`. O cartão combina a cor creme, os contornos escuros, a coroa amarela e as formas de fundo azul e rosa da landing. O botão abre um `<dialog>` com os controles de foco e fechamento de `panel-dialog.js`. O modal mostra três cards, com artes próprias no canto feitas no sprite da landing. O mensal usa azul, o semestral usa rosa com a etiqueta de 5% e o anual usa amarelo com a estrela de 10%. Os cards ficam lado a lado em telas largas e empilhados em telas estreitas. Cada card exibe o total e o intervalo de cobrança. A periodicidade e as ações usam os catálogos PT, EN e ES.

Cada selo tem uma coluna própria no cartão e mantém o percentual centralizado sobre a forma. Os contornos ficam nas bordas da arte para preservar a leitura do número.

O modal de preços fecha pelo botão de fechar, pela tecla Escape ou por um clique no fundo escuro. O atributo `data-panel-dialog-backdrop-close` habilita o clique no fundo, e o foco volta ao botão que abriu o modal.

O painel agrupa preço, situação da assinatura e ações. O proprietário inicia o checkout pelo formulário local do painel e segue por um link para o Asaas, preservando a diretiva `form-action 'self'`.

### Jornada de assinatura

Cadastro, login, redefinição de senha e configuração do estabelecimento usam o layout `layouts/journey.html`. O layout tem cabeçalho e rodapé próprios, com os links de Termos e Privacidade no idioma da página. Os estilos seguem a landing: fundo creme, contornos escuros, sombras deslocadas, destaques amarelo e rosa e formas azul e rosa ao fundo. `journey-shared.css` guarda as variáveis, a barra de etapas e os selos de confiança. `journey.css` cuida do cartão do formulário, `journey-plan.css` do plano escolhido e da arte de boas-vindas, e `journey-onboarding.css` da prévia do cardápio.

Quem chega com `?plan=` vê três etapas: conta, estabelecimento e pagamento. Sem plano, vê as quatro etapas do primeiro cardápio. A coluna lateral mostra o plano escolhido, com preço, desconto, benefícios e troca de período por links `?plan=`. Em telas estreitas, uma faixa amarela no topo do cartão resume o plano. Sem plano, a coluna lateral mostra o título da landing, o celular do cardápio demonstrativo e os três passos. O celular aparece só quando a coluna tem largura para ele (container query).

A configuração do estabelecimento mostra uma prévia ao vivo do topo do cardápio. `static/js/onboarding-preview.js` atualiza nome, inicial, descrição, endereço e cor da marca enquanto o proprietário digita. A cor entra por `style.setProperty`, que a CSP permite. O texto padrão da prévia usa `data-i18n` e troca de idioma sem recarregar.

Na página de assinatura, o proprietário sem assinatura vê a etapa de pagamento no mesmo estilo. São três cartões de período, o botão de pagar com o total e os selos de confiança. Depois de iniciar o checkout, a etapa mostra o período escolhido, o link para a página de pagamento e a opção de trocar o período. Na volta do pagamento, mostra a mensagem de confirmação. O formulário continua local e o pagamento segue por link, preservando a diretiva `form-action 'self'`.

### Link do cardápio no cadastro

O campo de endereço inicial mostra o prefixo `/c/` e explica a geração automática quando o campo está vazio. O endereço atribuído pode receber um código curto para nomes repetidos. Antes de publicar, o proprietário pode escolher um endereço personalizado. Após publicar, o painel exibe o endereço como somente leitura.

### Integrações de IA

Configurações oferece acesso a **Integrações de IA** quando o MCP está habilitado. A página reaproveita os controles de copiar endereço e os cards do painel. As telas de autorização reutilizam o layout de login e exibem o aplicativo, o estabelecimento e o acesso solicitado nos três idiomas do produto.

### Páginas de SEO, FAQ e utilitários gratuitos

A navegação da landing usa um cabeçalho de uma linha. No desktop, o menu Explorar fica ao lado das ações da conta. Seu ícone de três traços usa o sprite da landing. Em telas estreitas, o menu reúne os links de navegação e as ações da conta. O controle usa `<details>` e os links permanecem operáveis sem JavaScript.

Os cards de segmentos reutilizam o sprite da landing para as ilustrações e a seta de navegação. O selo do perfil no Maps usa um alfinete ilustrado e uma marca de conexão do mesmo sprite. As perguntas frequentes (`#faq`) usam `<details>` com ícones próprios de expansão e recolhimento e uma ilustração por tema em `static/icons/landing-faq.svg`. A cor do hover é aplicada ao próprio cartão para respeitar seu contorno. A grade passa de duas para uma coluna em telas estreitas. O rodapé escuro compartilhado em `templates/landing/footer.html` destaca a marca e os idiomas acima dos quatro grupos de links.

As páginas de segmentos (`/solucoes`, `/cardapio-digital/{slug}`), ferramentas gratuitas (`/ferramentas`, `/ferramentas/{slug}`), guias (`/guias/{slug}`) e páginas legais (`/termos`, `/privacidade` e versões em inglês e espanhol) compartilham a base visual de `static/css/seo-pages.css`; as páginas legais usam `static/css/legal-page.css` para o documento em cards. Os cartões sociais `og-{pt-BR,en,es}.png` (1200×630) e ícones (`icon-192.png`, `icon-512.png`, `icon-maskable-512.png`, `apple-touch-icon.png`, `favicon.ico`) seguem a paleta creme, azul cobalto, amarelo e contorno escuro da marca.

Cada página individual reutiliza a arte e o tema da galeria. `tool-detail.css` cuida do cabeçalho, das perguntas e da navegação entre ferramentas. `tool-workspace.css` organiza formulário e resultado em duas colunas no desktop e em uma coluna no celular. Os formulários de QR Code e da placa preservam a opção de enviar os dados por GET e têm prévia interativa com `static/js/seo-tools.js`. A impressão da placa usa uma página A5 e mostra só o nome, o QR Code, a chamada e o link do estabelecimento.

O componente `seo/breadcrumb.html` usa rótulos traduzidos, separadores decorativos e um marcador amarelo com `aria-current="page"`. Os itens quebram para a linha seguinte quando o espaço diminui. Soluções, ferramentas e guias também usam o cabeçalho compacto da landing para manter a navegação de caminho abaixo de uma única linha de controles no celular.

A galeria de ferramentas em `seo/tools_hub.html` usa um cartão inteiro como link e adapta a grade para celulares. `tool-visuals.css` define o tema de cada ferramenta em amarelo, rosa ou azul, e `seo/tool_art.html` monta as três ilustrações vetoriais de `static/icons/tool-scenes.svg`. As artes são decorativas. O nome e a descrição de cada ferramenta ficam em texto.

As páginas de cada segmento usam uma cena própria de `static/icons/segment-scenes.svg` e uma combinação de cores definida em `static/css/segment-visuals.css`. A estrutura é compartilhada e inclui benefícios em cards, exemplos em formato de cardápio com os preços alinhados, dicas, perguntas com `<details>` e segmentos relacionados. A arte é decorativa. O título, o resumo, os itens e as respostas continuam disponíveis como texto.

A galeria de Soluções reutiliza as cenas e as paletas das páginas individuais. Cada card é um link para o modelo daquele segmento e usa título, descrição e ação visível. Em telas estreitas, a ilustração fica ao lado do texto em uma única coluna de cards.

A galeria de Guias usa cartões com título, descrição e tempo estimado de leitura. O tema de cada guia é definido em `guide-visuals.css` e sua ilustração vem de `guide-scenes.svg` por meio de `seo/guide_art.html`. A mesma arte aparece na galeria, na capa do artigo e na navegação entre guias. `guide-hero.css` organiza a capa ilustrada, o resumo e a ação que leva ao primeiro capítulo. `guide-detail.css` organiza o índice, os capítulos, a tabela comparativa e as perguntas frequentes. A navegação por âncoras e os controles de expansão funcionam com HTML nativo.

### Login com o Google

A ação **Continuar com o Google** reaproveita um componente Askama nas telas de login, cadastro e consentimento MCP. O botão usa a marca oficial servida localmente e os três catálogos do projeto. O painel de segurança permite vincular ou desvincular o provedor conforme as opções de entrada da conta.

[Diretrizes de marca do Google](https://developers.google.com/identity/branding-guidelines)

## Landing demonstration and Commerce Core dashboard

The landing's demo card spans the content width immediately before the three-step section. A full-bleed food photo sits behind the yellow action and the landing’s outlined card. The page loads a panoramic WebP on desktop and a separately framed WebP on narrow screens. The QR and the highlighted action both open the same demonstration. The public demo uses native `details` disclosures to list removable ingredients and priced extras, localized through the embedded public-menu bundle. Shared dashboard commerce fields and cards use the existing panel tokens and work in one column on narrow screens.

## QR Delivery

The storefront uses a dedicated responsive layout for product browsing, variation and add-on selection, checkout and tracking. Brand color comes from a generated theme stylesheet. The staff center and Delivery settings reuse the dashboard shell and Commerce form components. Translatable labels come from the three shared catalogs, and storefront and order-center scripts are external to respect the site CSP.

## QR Tables & QR Kitchen

Both modules share the cream/cobalt/yellow/pink bold-outline sticker language via `static/icons/kitchen-scenes.svg` (`kitchen-pass`, `kitchen-bell`, `kitchen-flame`, `kitchen-ticket`, `tables-scene`), `static/css/tables.css`, and `static/css/kitchen.css`. Animations (steam wisp drift, live indicator pulse, ticket entrance, ready bell wiggle, and critical-delay / pending-call pulses) are strictly gated behind `@media (prefers-reduced-motion: no-preference)`. The KDS display uses `static/js/kitchen-display.js` for client-side elapsed timers and conditional `ETag`/`304` polling (`< 2 s` refresh without SQLite read storms), and `static/js/tables-consumer.js` reads translated feedback strings from `data-msg-*` attributes. All strings exist in `pt-BR`, `en`, and `es`.

## QR Fleet & Admin Console

QR Fleet reuses the bold-outline cream/cobalt/yellow/pink sticker style through `static/icons/fleet-scenes.svg` (`fleet-scooter`, `fleet-helmet`, `fleet-coin`, `fleet-pin`, `admin-console`) and `static/css/fleet.css`. Dashboard pages (`/dashboard/fleet`, `/dashboard/fleet/couriers`, `/dashboard/fleet/payouts`) and the mobile-first courier view (`/courier`) share accessible 44px touch targets and `prefers-reduced-motion`-gated animations (scooter cruise, live pin pulse, and card arrival). `static/js/fleet-courier.js` registers the tenant-scoped `/courier/sw.js` service worker and attaches client `idempotency_key` values to pickup/delivery transitions while remaining functional without JavaScript. Admin views (`/admin`, `/admin/outbox`, `/admin/affiliates`) use `.admin-hero-banner` with the matching `admin-console` SVG art and fully translated `pt-BR`/`en`/`es` labels.

## QR Loyalty

QR Loyalty reuses the cream/cobalt/yellow/pink bold-outline sticker system through `static/icons/loyalty-scenes.svg` (`loyalty-card`, `loyalty-gift`, `loyalty-star`, `loyalty-trophy`) and `static/css/loyalty.css`. Animations (floating punch card, twinkling reward stars, and card arrival) are strictly gated behind `@media (prefers-reduced-motion: no-preference)`. External module `static/js/loyalty.js` injects client `idempotency_key` values on manual entry submissions and updates the live earning-rule preview without inline scripts. `/admin/affiliates/{id}` now also shares `.admin-hero-banner` with `admin-console` art and translated environment controls, completing consistent branding across all four admin pages.

## QR Analytics

QR Analytics (in `internal_preview`) uses the same cream/cobalt/yellow/pink bold-outline cards through `static/icons/analytics-scenes.svg` (`analytics-hero`, `analytics-import`, `analytics-coins`, `analytics-receipt`, `analytics-clock`, `analytics-trophy`, `analytics-star`, `analytics-qr`) and `static/css/analytics.css`. Data visuals use a single cobalt data colour (`#263be8`), a neutral grey comparison line (`#8b8794`) and a five-step cobalt heatmap ramp (`.analytics-heat-1` to `.analytics-heat-5`). Column charts render server-side as inline SVG paired with collapsible HTML data tables (`<details>`). The bar-rise animation in `analytics-hero` is gated behind `@media (prefers-reduced-motion: no-preference)`. External module `static/js/analytics.js` handles pointer/keyboard tooltips and live `qr:langchange` formatting for `data-analytics-date`, `data-analytics-day` and `data-bps` values without inline scripts or template `style` attributes. All strings live in `pt-BR`, `en` and `es`.

## Phase 12 — Custom Domains, Multi-Unit, and Courier Location

Custom domains (`/dashboard/domains`, `templates/dashboard/domains.html`) and multi-unit management (`/dashboard/units`, `templates/dashboard/units.html`) share `static/css/domains.css` using the cream (`#fff9ee`), ink (`#161721`), cobalt (`#263be8`), yellow (`#ffdc38`), and pink (`#ff5596`) bold-outline card system with offset shadows, responsive grids from 360 px, `>= 44 px` touch targets, visible focus rings, and `prefers-reduced-motion: no-preference` transitions. Each domain is one full-width card: name and state, three numbered steps (added, prove, point), and only the step to do now on a white panel. DNS values sit in a `dl.domain-record` with one row per field and a copy button (`data-copy-target`, message from `data-copied-key`), and long values break anywhere so they never overflow. A configured domain shows one line, a link, and a closed disclosure with the DNS values when the platform address is configured. The optional courier location opt-in card in `templates/fleet/courier_pwa.html` reuses `fleet.css` and updates only in the foreground via `static/js/fleet-courier.js` with zero inline scripts or styles. All UI strings exist in `pt-BR`, `en`, and `es`.

## QR POS

QR POS uses `static/icons/pos-scenes.svg` (`pos-terminal`, `pos-drawer`, `pos-receipt`, `pos-stock`), `static/css/pos.css` (cream/ink/cobalt/yellow/pink bold outlines, responsive down to 360 px, 44 px `.pos-touch` targets, `:focus-visible` outlines, animations gated by `prefers-reduced-motion: no-preference`), `static/css/pos-print.css` (`@media print` layouts for 58 mm and 80 mm thermal printers), and progressive `static/js/pos.js` (extra sale lines, the add-ons of the chosen product, and a live integer-centavo preview of total and change; the server prices the sale again). All views remain usable without JavaScript and carry non-fiscal labels in `pt-BR`, `en`, and `es`.

## QR Connect

`static/css/connect.css` uses the brand palette (cream, ink, cobalt, yellow and pink), thick outlines, offset shadows, 44 px touch targets, visible focus outlines and stacking below 860 px. Animations require `prefers-reduced-motion: no-preference`. The page works without JavaScript. The one-time secret appears in a highlighted banner under the confirmation message.
