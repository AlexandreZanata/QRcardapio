# Database Architecture & SQLite Design

## Engine Verification

SQLite is statically compiled from `libsqlite3-sys` (`sqlite-bundled` feature in `sqlx 0.9.1`). At startup (`init_pool`) and in `/readyz` + automated tests, the application executes `SELECT sqlite_version()` and asserts **SQLite 3.54.1** (rather than relying on older host OS libraries).

## Connection & PRAGMA Configuration

Configured in `src/infrastructure/database/mod.rs`:

| PRAGMA / Setting | Value | Rationale |
|---|---|---|
| `journal_mode` | `WAL` | Concurrent readers never block writers; short write transactions stay fast. |
| `foreign_keys` | `ON` | Enforces referential integrity across tenant cascades. |
| `busy_timeout` | `5000 ms` | Smoothly handles brief write contention without spurious `SQLITE_BUSY`. |
| `synchronous` | `FULL` (default) | Highest crash durability; `fsync` protects against power-loss corruption. |
| `auto_vacuum` | `INCREMENTAL` | Bounds disk bloat across deletions without full blocking `VACUUM`. Stored in the file and set only when it is created, because the pragma takes the write lock. |
| `cache_size` | `-8000` (8 MiB) | Keeps hot B-tree pages in memory while staying tiny on 1 GB RAM VPS. |
| `temp_store` | `MEMORY` | Fast temporary sort/index passes without temp disk churn. |
| Pool size | `max = 5`, `min = 1` | Matches SQLite's single-writer concurrency model with negligible memory overhead. |
| Write locking | `BEGIN IMMEDIATE` | `begin_immediate()` prevents snapshot upgrade `SQLITE_BUSY` errors under concurrent writers by honoring `busy_timeout`. |

The pool checks the process-local SQLite connection on release and completes pending rollbacks before reuse. Acquiring an idle connection skips a second worker ping. A single statement reads a tenant's commercial settings, weekly hours and exceptions together from the same SQLite snapshot.

### `synchronous=FULL` vs `synchronous=NORMAL`

In WAL mode, `NORMAL` avoids `fsync` on every transaction commit (flushing mainly on WAL checkpoints), whereas `FULL` calls `fsync` on commit. Because QR Cardápio serves public scans from static files and only writes to SQLite during infrequent owner dashboard edits, **write QPS is low and data integrity is paramount**; therefore `DB_SYNCHRONOUS=FULL` is the default. Operators on battery-backed NVMe may opt into `DB_SYNCHRONOUS=NORMAL` via environment variable.

**Critical Operational Rule:** Never place a WAL SQLite database on a network filesystem (NFS/SMB/EFS); POSIX locking and shared-memory WAL index require local block storage.

## Schema & Indexes (`migrations/20261123000001_initial_schema.sql`)

- `accounts`: Owner and admin credentials (`email` unique `COLLATE NOCASE`, Argon2id hash, `role`, `preferred_locale`).
- `sessions`: Server-side opaque session hashes (`token_hash` unique, `csrf_token`, `expires_at`), indexed by `account_id` and `expires_at`.
- `establishments`: Tenant root (`slug` unique, brand metadata, optional `description_{en,es}`, `accent_color`, `logo_asset_id`, `is_published`, `published_version`, `has_unpublished_changes`).
  Automatic addresses use the existing unique slug index. Initial creation checks membership and inserts the establishment and owner in one `BEGIN IMMEDIATE` transaction. A collision triggers another candidate only for automatic links.
- `20261123000003_google_maps_links.sql` adds nullable `google_maps_url` and `google_review_url` to the tenant root. Saving the profile validates HTTPS links against recognized Google Maps and Business Profile hosts. Omitted fields preserve the stored links and submitting a blank field clears that link.
- `establishment_members`: Join table linking `accounts` and `establishments` (`PK (establishment_id, account_id)`, indexed by `account_id`).
- `media_assets`: Content-addressed image variants (`kind`, `content_hash`, dimensions, `filename_large`, `filename_thumb`), indexed by `(establishment_id, kind)`.
- `categories`: Ordered tenant categories (`position`, `is_visible`, optional EN/ES fields), indexed by `(establishment_id, position, id)`.
- `products`: Ordered items (`price_centavos` integer >= 0, `is_available`, `is_visible`, optional EN/ES fields), indexed by `(establishment_id, category_id, position, id)` and `image_asset_id`.
- `publications`: Append-only publication audit log (`version`, `status` in `'published'|'unpublished'|'failed'`, `html_bytes`, `duration_ms`), indexed by `(establishment_id, published_at DESC)`.
- `password_reset_tokens`: Single-use hashed recovery tokens (`expires_at`, `used_at`).
- `ocr_imports` (`migrations/20261123000002_ocr_imports.sql`): Staged photo/PDF/text menu extractions (`source_kind`, `status` in `'review'|'applied'|'discarded'`, `engine_info`, `page_count`, `raw_text`, `parsed_json`, `warnings_json`, `items_detected`, `items_imported`), indexed by `(establishment_id, created_at DESC)`.

## Backups, Migrations & When to Outgrow SQLite

- **Migrations**: Versioned SQL files under `migrations/` executed automatically at boot via `sqlx::migrate!()` and `qrcardapio db migrate`.
- **Online Backups**: Uses `VACUUM INTO ?` (`backup_sqlite_into`), followed by read-only `PRAGMA integrity_check;`. Never `cp` an active `-wal` database directly.
- **When SQLite stops being the right choice**: When sustained concurrent write throughput across many accounts exceeds ~50–100 write transactions/sec persistently, when horizontal multi-node active-active write instances are required, or when database size outgrows single-node SSD capacity. Migration path: extract a clean repository boundary behind `queries/` targeting PostgreSQL (`sqlx::PgPool`).

## SQLite e assinatura Asaas

A migração `20261123000004_asaas_billing.sql` cria `billing_checkouts` por estabelecimento, `billing_payments` por cobrança do provedor e `billing_webhook_events` para deduplicação. As chaves do provedor incluem o ambiente para isolar Sandbox e produção. Os eventos e as alterações de cobrança são confirmados na mesma transação de escrita. A publicação lê apenas a cobertura vigente vinculada ao estabelecimento. O snapshot público continua independente do SQLite.

A migração `20261123000006_billing_plan_cycles.sql` registra os meses e o preço em centavos de cada checkout. As cobranças confirmadas guardam o valor em centavos. A visão `billing_coverage` calcula o fim do período pelo vencimento, pelo ciclo armazenado e pela correspondência entre o valor confirmado e o preço do checkout. A migração mantém as cobranças anteriores no plano mensal.

## OAuth e operações MCP

A migração `20261123000005_mcp_oauth.sql` mantém solicitações de autorização com expiração, códigos de uso único, vínculos com hashes de acesso e renovação, e chaves de idempotência por conta e estabelecimento. Os vínculos referenciam o membro do estabelecimento. A transação de escrita valida o vínculo e aplica as mudanças em um único lote. A manutenção remove registros expirados por índice.

## Identidade Google

A migração `20261123000007_google_oidc.sql` cria `google_identities` e `google_oauth_flows`. A primeira tabela tem um `sub` único do Google por conta local. Cadastro e vínculo são transacionais. A segunda tabela registra o estado temporário por hash e o consome com `DELETE … RETURNING`, atrelado ao navegador, cliente e URI de retorno. A limpeza expira esses registros e as referências encerram fluxos ligados a sessões ou autorizações MCP excluídas. A migração `20261219000025_google_flow_referrals.sql` cria a tabela lateral `google_oauth_flow_referrals` (código de indicação digitado antes do Google, chave `state_hash`, `ON DELETE CASCADE`); o consumo lê o código e apaga o fluxo na mesma transação `BEGIN IMMEDIATE`.

Uma conta criada via Google tem senha local vazia até cadastrar uma pelo processo de recuperação. O login por senha faz a verificação Argon2 de referência para essas contas. Tokens Google de identidade, acesso e renovação são descartados após o callback.

## Programa de Afiliados

A migração `20261124000008_affiliate_program.sql` adiciona seis tabelas com integridade referencial estrita:
- `affiliate_program_settings` (linha única `id = 1`): controle de autoativação (`self_signup_enabled`), tipo/valor padrão de cota mensal (`fixed_monthly_centavos` ou `percent_bps`), carência padrão (`default_hold_days`) e janela do cookie (`cookie_ttl_days`).
- `affiliates`: vínculo `1:1` com `accounts(id)` (independente de possuir estabelecimento), `code` único, `status` (`active`|`paused`|`revoked`), cota individual, `hold_days`, `pix_key`, `notes` e `click_count`.
- `affiliate_referrals`: atribuição imutável (`UNIQUE(referred_account_id)` e `UNIQUE(referred_establishment_id)`), status (`signed_up`|`active`|`disqualified`) e carimbo do primeiro pagamento.
- `affiliate_commissions`: razão financeiro imutável isolado por `environment` (`sandbox`|`production`), com `UNIQUE(environment, payment_id, installment_index, entry_kind)` cobrindo parcelas mensais (`1..=12`) e estornos negativos (`clawback`), snapshot da cota aplicada e data determinística `available_on`.
- `affiliate_payouts`: registro de repasses manuais via PIX com `pix_key_snapshot`, comprovante (`reference`), `entries_count`, `paid_by_account_id` e liquidação atômica em `BEGIN IMMEDIATE`.
- `affiliate_evaluated_payments`: registro idempotente de pagamentos já avaliados na primeira confirmação válida para impedir concessão retroativa em eventos `PAYMENT_RECEIVED` tardios. Veja [Programa de Afiliados](AFFILIATES.md).

A migração `20261219000024_affiliate_referral_attributions.sql` (expand, idempotente, sem `ALTER TABLE`) cria `affiliate_referral_attributions` (`referral_id` → origem `link`|`code`|`admin`, `attributed_by_account_id` do administrador e `created_at`). Indicações anteriores não têm linha e contam como `link`. Veja [Atribuição além do cookie](AFFILIATES.md#10-atribuição-além-do-cookie).

## Commercial Engine e Entitlement Engine

A migração `20261124000009_commercial_foundation.sql` é uma migração *expand* idempotente (somente `CREATE … IF NOT EXISTS` e `INSERT … ON CONFLICT DO NOTHING`, sem `ALTER TABLE`):

- `commercial_catalog_offers` / `commercial_catalog_versions`: registro do catálogo visto pelos binários; hash SHA-256 imutável de cada versão vendável e guarda de transição de ciclo de vida.
- `commercial_contracts`, `commercial_contract_items`, `commercial_contract_capabilities`: snapshot imutável de cada contratação (ciclo, desconto, preço, versão, capacidades, receita elegível a comissão). Chave estrangeira composta `(billing_reference, environment, establishment_id)` garante o mesmo tenant do checkout.
- `entitlement_grants`: concessões explícitas auditadas (experimentação, beta, prévia interna, cortesia), com no máximo uma experimentação por oferta.
- `establishment_operational_states`: suspensão administrativa ou de segurança (ausência de linha = ativo).
- `domain_events`: outbox transacional ([EVENT_CONTRACTS](EVENT_CONTRACTS.md)).
- Visão `commercial_entitlement_periods`: cobertura paga por capacidade, com a mesma regra de `billing_coverage`.
- Backfill: cada linha existente de `billing_checkouts` vira um contrato `legacy_plan` do QR Menu v1 preservando preço, ciclo e identificadores do Asaas.

`init_pool` executa as migrações com `ignore_missing = true` (binário antigo aceita banco migrado por versão mais nova; ver [ADR-010](../decisions/ADR-010-expand-contract-migrations.md)) e em seguida sincroniza o registro do catálogo, recusando a inicialização se uma versão vendida tiver mudado.

## Cobrança com vários provedores

A migração `20261124000010_multi_provider_billing.sql` (expand) adiciona `provider`, `payment_method` e `checkout_url` a `billing_checkouts`, `settled_centavos` a `billing_payments`, e cria `billing_payer_profiles` (CPF/CNPJ e endereço do pagador, dado pessoal) e `billing_inter_charges` (uma cobrança Inter por ciclo, reservada antes da chamada à API, com `UNIQUE (billing_reference, cycle_index)`). Identificadores da Stripe e do Inter são gravados como `stripe:<id>`/`inter:<id>` para manter as chaves únicas existentes globais.

A migração `20261218000023_stripe_invoice_payments.sql` (expand) cria `billing_stripe_invoice_payments` (`stripe:pi_…` → `stripe:in_…` por ambiente). Sem chave de API da Stripe, o evento `invoice_payment.paid` grava esse vínculo e os estornos e disputas, que só trazem o payment intent, chegam à fatura por ele. Fatos recebidos antes do vínculo esperam em `billing_pending_payment_changes` sob o payment intent.

`20261124000011_pending_billing_payment_changes.sql` guarda a última reversão ou restauração recebida antes da liquidação de uma cobrança, por ambiente e ID de pagamento. O pipeline consome esse fato na transação que grava a liquidação, antes de avaliar a ativação, a cobertura e as comissões. A reserva da primeira cobrança Inter acompanha a criação do checkout e do contrato, e o estado liquidado acompanha os efeitos financeiros na mesma transação.

## Perfil público do cardápio, snapshots publicados e auditoria (`migrations/20261227000047_menu_profile_snapshots_audit.sql`)

Três tabelas `STRICT` aditivas (sem `ALTER TABLE`, sem backfill, [ADR-031](../decisions/ADR-031-menu-profile-snapshots-and-audit.md)):

- `public_menu_profiles`: switches opt-in (`show_hours`, `show_service_modes`, `show_address`), endereço postal validado (sem `reference`) e `cover_asset_id` (`REFERENCES media_assets(id) ON DELETE SET NULL`, FK de coluna única porque `media_assets` não tem `UNIQUE (id, establishment_id)` e `SET NULL` composto zeraria `establishment_id`; a imagem é inserida com o mesmo `establishment_id` na transação que grava `cover_asset_id`). Ausência de linha = tudo desligado e capa automática.
- `menu_publication_snapshots`: última publicação de cada estabelecimento (`publication_version`, `schema_version`, `payload_json CHECK json_valid`). Gravada na transação de `record_publication_success`, atualizada por `record_stored_republish_success` sem tocar `has_unpublished_changes` nem `updated_at`, e removida em `record_unpublish`.
- `establishment_audit_entries`: log append-only por estabelecimento (retenção de 180 dias, limpeza horária em lotes de 5 000 linhas). `actor_kind` em `member | assistant | integration | kitchen_screen | platform`, `actor_account_id ON DELETE SET NULL`. Trigger `BEFORE UPDATE` protege apenas as colunas de conteúdo (não lista `actor_account_id`, permitindo excluir contas). Sem trigger `DELETE` para manter cascade e retenção. Índices em `(establishment_id, created_at_ms DESC, id DESC)`, `(establishment_id, action, created_at_ms DESC, id DESC)`, `(establishment_id, actor_account_id, created_at_ms DESC, id DESC)` e `(created_at_ms)`.

As cotas de armazenamento (500 MiB) e OCR mensal (60 páginas/mês em UTC−03:00) não exigem migração: reutilizam `idx_media_assets_establishment` (`byte_size` da variante grande) e `idx_ocr_imports_est_created`.

## Revisão de rascunhos do cardápio

`20261124000012_menu_draft_revisions.sql` acrescenta `menu_draft_revisions` e um gatilho para avançar a revisão ao marcar o rascunho como alterado. A publicação compara a revisão que capturou com a revisão atual ao registrar o sucesso.

## Commerce Core

- `20261125000011_commerce_catalog_options.sql` acrescenta `product_variations`, `addon_groups`, `addon_options`, `product_addon_groups` e `catalog_snapshots`. Chaves estrangeiras compostas restringem vínculos ao mesmo estabelecimento. Cada snapshot guarda os dados visíveis do canal publicado, o hash SHA-256 do conteúdo e a versão sequencial. Um índice parcial garante um snapshot atual por estabelecimento e canal.
- `20261125000012_commerce_orders.sql` acrescenta `orders`, `order_items`, `order_item_options` e `order_transitions`. Pedidos referenciam snapshots do mesmo estabelecimento e canal. O número é único por estabelecimento e data comercial. Os itens e adicionais preservam os nomes traduzidos, preços e quantidades da criação. O pedido valida a identidade do total e o teto em centavos. A atualização por estado e versão, o histórico e o outbox são atômicos.
- `tests/commerce_migrations.rs` executa `MIGRATOR.run_to` até a última versão da base, aplica e reaplica os scripts aditivos, e repete a inicialização com a lista de migrações do binário anterior. Veja [ADR-010](../decisions/ADR-010-expand-contract-migrations.md).

### Incremento 2

- `20261125000013_commerce_business_hours.sql` acrescenta `commercial_settings`, `business_hours` e `business_hour_exceptions`. As janelas são JSON validado e ordenado em minutos locais. Uma exceção com lista vazia fecha a data. Um único write transaction grava a semana completa.
- `20261125000014_commerce_customers.sql` acrescenta `customers`, `customer_addresses`, `order_customers` e `order_delivery_details`. O telefone normalizado é único entre clientes ativos do mesmo estabelecimento. O apagamento nulifica os campos pessoais, remove endereços e desfaz o vínculo do cliente, preservando pedidos e o bairro para relatórios.
- Ambas as migrações são aditivas e idempotentes. O checkout vincula o cliente e copia o endereço de entrega na transação que cria o pedido.

### Incremento 3

- `20261125000015_commerce_checkout.sql` acrescenta `checkout_attempts`. Cada tentativa bem-sucedida vincula um hash de chave e um HMAC do corpo ao pedido do mesmo estabelecimento. A chave expira após sete dias. O recibo original pode ser recuperado durante esse prazo mesmo após uma mudança no catálogo ou apagamento do cliente.
- A mesma migração separa o bairro informado na entrega em `order_delivery_neighborhoods`, apagado junto com os demais dados pessoais. O rótulo de zona retido em `order_delivery_details` é reservado a dados resolvidos pelo estabelecimento.
- `20261125000016_commerce_order_payments.sql` acrescenta `order_payments`, `payment_refunds` e `order_payment_transitions`. Há no máximo uma cobrança vigente por pedido, no valor do total. Estornos parciais são entradas imutáveis e o saldo a devolver é atualizado na mesma transação. Uma intenção cancelada sem recebimento pode ser substituída.
- `20261125000017_event_dispatch.sql` acrescenta checkpoints, recibos e a fila de falhas do outbox. `event_dispatch_publications` guarda o instante de publicação por `seq`. Uma trigger registra eventos novos na fila, inclusive durante rollback para o binário anterior.
- `20261125000018_commerce_notifications.sql` acrescenta o índice parcial de pedidos aguardando aceitação e as tabelas `commerce_push_subscriptions` e `commerce_push_deliveries`. As assinaturas referenciam o vínculo do membro. Cada entrega referencia o evento, pedido e assinatura do mesmo estabelecimento.

### Recuperação operacional do outbox

- `20261125000019_event_consumer_replays.sql` acrescenta a auditoria de reprocessamentos aceitos, com consumidor, sequência do evento, conta administradora, instante UTC em milissegundos e chave do erro anterior. O ID da solicitação de reprocessamento funciona como geração. Reenfileirar e auditar fazem parte da mesma transação. O binário anterior continua a consumir as falhas reenfileiradas como `parked`.

### Retentativa da expiração de pedidos

- `20261126000020_order_expiry_retries.sql` registra o próximo instante de tentativa em milissegundos UTC, com chave estrangeira composta para o pedido do estabelecimento. O worker mantém a alteração de estado, histórico e outbox no mesmo savepoint. Uma trigger remove o agendamento quando o pedido sai de `placed`.

### Exibição das opções no QR Menu

- `20261126000021_public_menu_options.sql` acrescenta `public_menu_option_preferences`. A presença de uma linha com o ID do estabelecimento habilita a exibição no próximo cardápio publicado. Gravar ou remover a preferência atualiza a revisão do rascunho na mesma transação. A captura usa essa revisão e as opções do mesmo estabelecimento.

## QR Delivery

Migration `20261126000022_delivery_foundation.sql` adds storefront state and presentation data, publication history, delivery zones, coupons and redemptions, customer phone blocks, order metadata and item notes. Commerce Core remains the source for orders, line items and the offline payment ledger. Order creation, coupon redemption, metadata, notes and outbox append commit together. Rejection and cancellation release a redemption in the same transaction, including automatic expiry.

Disclosure of order and item notes is limited to the staff center and customer LGPD export. Erasure clears these notes, detaches the customer's identity and removes any phone block for the same normalized number within the establishment. Amounts and state history are preserved. All reads and mutations in these tables are scoped to the establishment.

## QR Analytics

Migration `20261225000031_qr_analytics_foundation.sql` (expand-only, ADR-010, [ADR-015](../decisions/ADR-015-analytics-aggregation-and-menu-views.md)) adds derived, non-personal reporting tables with no `ALTER TABLE` statements:

- `analytics_daily_aggregates` (`PK (establishment_id, local_date, source)`), `analytics_hourly_aggregates` (`PK (establishment_id, local_date, hour, source)`), `analytics_channel_aggregates` (`PK (establishment_id, local_date, channel, payment_method, source)`) and `analytics_product_aggregates` (`PK (establishment_id, local_date, product_key, source)`), all `STRICT, WITHOUT ROWID`. `source` separates `'live'` and `'import'`. Order counters use `payment_method = 'none'`; imported rows without a channel use `'unknown'`.
- `analytics_publications` (`PK (establishment_id, channel, publication_version)`, indexed on `(establishment_id, local_date)`) and `analytics_menu_views` (`PK (establishment_id, local_date, hour)`), both `STRICT, WITHOUT ROWID`. Menu views are written only by the flush job, never by public requests.
- `analytics_import_jobs` (`STRICT`, partial unique index `uq_analytics_import_live_file` on `(establishment_id, file_sha256) WHERE status IN ('preview', 'applied')`) and `analytics_import_rows` (`STRICT, WITHOUT ROWID`, `PK (import_id, row_no)` with `establishment_id`). Staged rows are deleted on revert; unapplied `staging` jobs older than 1 hour and `preview` jobs older than 7 days are pruned hourly.
- `analytics_export_jobs` (`STRICT`, indexed on `(establishment_id, created_at DESC, id)` and `expires_at`). CSV files live outside SQLite under `DATA_DIR/analytics-exports/{establishment_id}/{id}.csv` and expire after 7 days.

Applied events are tracked by the shared dispatcher table `event_consumer_receipts` under consumers `analytics` and `analytics.operations`. Queries live under `src/infrastructure/database/queries/analytics_{aggregates,exports,goals,imports,menu_views,operations,reports}.rs`.

Migration `20261227000046_analytics_operations_goals.sql` (expand-only, idempotent, `STRICT`, tenant cascade, [ADR-030](../decisions/ADR-030-analytics-times-goals-and-reports-api.md)) adds:
- `analytics_duration_aggregates` (`PK (establishment_id, local_date, hour, kind, subject_id)`, `WITHOUT ROWID`): `ticket_prep`, `order_prep`, `order_delivery`, `courier_trip`, `samples`, `total_seconds`, `max_seconds`, and 4 histogram counters.
- `analytics_cash_sessions` (`PK (establishment_id, cash_session_id)`, `WITHOUT ROWID`, indexed on `(establishment_id, business_date DESC, closed_at DESC)`): closed POS reconciliation snapshot. `business_date` is the establishment's local opening day.
- `analytics_goals` (`PK (establishment_id, month, metric)`, `WITHOUT ROWID`): monthly `net_sales`/`orders` targets (`> 0`).
- `connect_credential_analytics_scopes` (`PK (credential_id, scope)`, composite FK to `connect_credentials(id, establishment_id)`): stores `analytics.read` separately from `connect_credential_scopes`.

## Phase 12 — Advanced expansion (additive, `STRICT`)

- `20261225000034_custom_domains.sql`: adds `custom_domains` (hostname unique per establishment, and globally only among `verified` rows; 32-byte random `verification_token`, `pending`/`verified`/`revoked` status, `served_at` for the first request that reached the platform, cascade on establishment delete) and `published_canonical_origins` (custom origin written into each live menu).
- `20261225000035_multi_unit.sql`: adds `session_active_units (session_id PRIMARY KEY, establishment_id, updated_at)` without altering `sessions`, cascading on session or establishment delete, and `unit_menu_copies` (one-time keys of the menu copy form, kept for one day).
- `20261225000036_courier_location.sql`: adds `fleet_courier_location_consents` (opt-in flag only, composite FK to `fleet_couriers`, `ON DELETE CASCADE`). No coordinates are stored in SQLite (ADR-020).
- `20261227000043_fleet_offers_trips_tracking.sql`: adds `fleet_dispatch_settings`, `fleet_delivery_offers` (partial unique open offer per delivery and per courier, due index), `idx_fleet_deliveries_courier_assigned`, `fleet_trips`, `fleet_trip_stops`, `fleet_courier_customer_location_consents` (bound to `account_id`), and `fleet_delivery_proof_codes` (deleted on terminal delivery states). On existing tables it adds the partial index `idx_fleet_transitions_ended` (recent ends of a delivery, read by customer tracking), `idx_fleet_proofs_delivery`, and the trigger `fleet_erase_customer_data`, which on LGPD erasure clears the address copy and the proof and incident notes; one-time updates do the same for customers erased earlier. Expand-only, idempotent, `STRICT`, composite tenant FKs (ADR-027).

## QR POS

Migration `20261225000032_qr_pos_foundation.sql` (expand-only, idempotent, `STRICT`, tenant cascade) adds `pos_settings`, `pos_operators`, `pos_cash_registers`, `pos_cash_sessions` (partial unique open/counting index per register, trigger blocking reopen from `closed`), `pos_cash_session_transitions`, `pos_cash_movements` (insert trigger requiring `open` session, immutable update/delete triggers, unique form key per establishment on supplies and withdrawals), `pos_sales` (links Commerce Core `orders` with `channel = 'counter'`), `pos_sale_line_discounts`, `pos_sale_tenders` (immutable split-tender breakdown subordinate to the single live `order_payments` row), `pos_sale_tender_refunds` (with the session open where the refund was made, or none), `pos_receipt_sequences`, `pos_receipts` (immutable except monotonic `+1` on `reprint_count`), `pos_stock_items`, `pos_stock_movements` (append-only), `pos_table_bill_attributions` (one row per table session, without a cash session when no drawer could take it), and `pos_table_bill_refunds` (one row per refund of an attributed bill, `in_bill = 1` when the attribution was already net of it). Typed amounts are limited to 99999999 centavos and stock quantities to 1000000 units.Consumer idempotency uses the shared `event_consumer_receipts`.

Migration `20261226000037_pos_sale_requests_and_bill_payments.sql` (expand-only, idempotent, no `ALTER TABLE`) adds `pos_sale_requests` (SHA-256 of the content each sale was registered with, so its key is refused for other content; a sale without a row is replayed as before) and `pos_table_bill_payments` (one row per confirmed payment of an attributed bill: `in_bill = 1` when the attribution counts it, `in_bill = 0` with the session that took it, or none, when it was confirmed later). The trigger `pos_table_bill_payments_in_bill` writes the `in_bill = 1` rows with the attribution itself, so bills attributed by an earlier binary after a rollback are marked too. The migration backfills the bills attributed before it.

Migration `20261227000049_pos_pin_and_offline_queue.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`) adds `pos_operator_pins` (Argon2id hash, 5-attempt lockout, no customer PII, excluded from export), `pos_pin_daily_failures` (wrong PINs per signed-in account, operator and day, excluded from export), `pos_active_operators` (per-session switch row cleared by `sessions` cascade and `session_active_units` triggers, excluded from export), `pos_pin_settings` (idle minutes 5–60, default 10), `pos_operator_events` (append-only audit of `switched`, `blocked`, `pin_created`, `pin_cleared`), `pos_discarded_sales` (append-only discarded offline sales keyed uniquely per establishment and `idempotency_key`), and `pos_offline_sales` (append-only informational `sold_at` and `received_at` timestamps for sales made offline). Delete rules follow migration 32 (`RESTRICT` on accounts, NO ACTION on operators and cash sessions, establishment-guarded append-only triggers). See [ADR-033](../decisions/ADR-033-pos-pin-switch-and-offline-sales.md).

Delete rules: `pos_operators.account_id` and the approver columns of `pos_cash_movements` and `pos_sales` are `RESTRICT`, and references to operators, registers, and sessions have no delete action, except that session transitions belong to their session. The append-only triggers refuse deletes while the establishment exists, so deleting an establishment is the only way to remove POS history. See [ADR-016](../decisions/ADR-016-qr-pos-counter-sales-and-split-tenders.md).

## QR Connect (internal preview)

Migration `20261225000033_qr_connect_foundation.sql` adds five `STRICT`, tenant-cascading tables: `connect_credentials` (with `AFTER DELETE ON establishment_members` trigger revoking credentials created by the removed member), `connect_credential_scopes`, `connect_webhook_endpoints`, `connect_webhook_deliveries` (`UNIQUE (endpoint_id, event_id)` and per-aggregate index), and `connect_request_logs`. The webhook sender checks for due rows with a read before it takes the write lock, leases them for 30 seconds and never holds a transaction during an HTTP call. `connect_credentials.last_used_at` is updated at most once a minute per credential. Cleanup deletes expired logs in batches of 1,000 until none is left, with a pause between batches for other writers.

Migration `20261226000039_connect_write_api.sql` (expand-only, idempotent, ADR-023) adds three `STRICT`, tenant-cascading tables without altering `connect_credential_scopes`: `connect_credential_write_scopes` (holds `catalog.write`, `catalog.publish`, `orders.write` so the previous binary keeps reading `connect_credential_scopes`), `connect_idempotency_records` (PK `(credential_id, idempotency_key)`, SHA-256 `request_hash`, final `2xx`/`409`/`422` response, 7-day expiry pruned by Connect maintenance), and `connect_external_orders` (PK `order_id`, composite FK to `orders(establishment_id, id)`, unique `(establishment_id, external_reference)`, `credential_id ON DELETE SET NULL`, optional `label` ≤ 40 and `note` ≤ 280).

## QR Loyalty — Card Links & Delivery Checkout (Stage 3)

Migration `20261226000040_loyalty_delivery_checkout.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`, [ADR-024](../decisions/ADR-024-loyalty-in-delivery-checkout.md)) adds:

- `loyalty_card_links`: SHA-256 hash of each 32-byte private card link token (`UNIQUE (token_hash)`), partial unique active index `(wallet_id) WHERE revoked_at IS NULL`, `ON DELETE CASCADE` from `loyalty_wallets`. Revoked on rotate, manual revoke, wallet close, and LGPD erasure.
- `loyalty_redemption_snapshots`: append-only (`BEFORE UPDATE`/`DELETE` triggers) snapshot of reward kind, localized names, point cost, coupon value (`coupon_value_centavos` or `coupon_value_bps`), `source` (`staff`/`card`), and local `redeemed_on` date for the 5/day card limit. Legacy redemptions without a row fall back to `loyalty_rewards`.
- `loyalty_coupon_order_uses`: tracks loyalty coupons consumed by Delivery orders (`UNIQUE (order_id)`, partial unique `(redemption_id) WHERE status = 'consumed'`), preserving released history while preventing double use.

## QR Kitchen Devices (internal preview)

Migration `20261226000041_kitchen_devices.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`, [ADR-025](../decisions/ADR-025-kitchen-devices-and-dispatch.md)) adds:

- `kitchen_devices`: screen name (1..=40 chars), `mode` (`station`/`dispatch`), nullable `station_id` (`CHECK` enforces station iff mode is `station`, composite FK to `kitchen_stations`), `pairing_code_hash` (partial unique while unused), `pairing_code_expires_at`, `pairing_code_used_at`, `token_hash` (partial unique when present), `token_expires_at`, `paired_at`, `last_seen_at`, and `revoked_at`.
- `kitchen_ticket_transition_devices`: side table linking `transition_id` (FK `kitchen_ticket_transitions`) to `(device_id, establishment_id)` and storing `device_name_snapshot` (1..=40 chars), keeping `actor_account_id` `NULL` and preserving compatibility with older binaries.

## Team invitations (QR Core, ADR-022)

Migration `20261226000038_member_invitations.sql` (expand-only, idempotent, `STRICT`) adds `member_invitations` (SHA-256 `token_hash` unique, `role` in `manager|cashier|waiter|kitchen_operator|courier`, optional `label` up to 60 chars, composite FK `(courier_id, establishment_id)` to `fleet_couriers` with `CHECK ((role = 'courier') = (courier_id IS NOT NULL))`, partial pending index, and cleanup index) and `google_oauth_flow_invitations` (`state_hash` PK cascading from `google_oauth_flows`, storing only `token_hash`). The hourly maintenance job deletes invitations accepted, revoked, or expired more than 30 days ago.

## Scheduled orders and half-and-half items (QR Delivery, ADR-026)

Migration `20261226000042_scheduled_orders_and_halves.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`) adds six side tables without modifying `orders`, `order_items`, `products`, `kitchen_tickets`, or `storefronts`:

- `delivery_schedule_settings`: per-establishment scheduling flag (`scheduling_enabled`, default `0`), `min_notice_minutes` (`30..=1440`, default `60`), `days_ahead` (`0..=14`, default `2`), `slot_interval_minutes` (`15|30|60`, default `30`), and nullable `max_orders_per_slot` (`1..=1000`).
- `scheduled_orders`: `(order_id, establishment_id, scheduled_for)` in normalized UTC (`YYYY-MM-DDTHH:MM:00Z`), composite FK to `orders`, immutable via `BEFORE UPDATE` trigger.
- `kitchen_ticket_releases`: `(ticket_id, establishment_id, release_at)` in UTC (`scheduled_for - lead_minutes`, never before the acceptance minute; `lead_minutes` is `default_prep_minutes` plus the zone's `eta_max_minutes` for delivery orders), indexed by `(establishment_id, release_at)`, composite FK to `kitchen_tickets`.
- `product_half_and_half`: `(establishment_id, product_id)` opt-in flag, composite FK to `products`; copied by `copy_menu_between_units`.
- `half_and_half_settings`: `(establishment_id, pricing_rule)` (`highest` default | `average`).
- `order_item_halves`: immutable two-row snapshot per half-and-half order item (`position IN (1, 2)`, `product_id`, copied `name`/`name_en`/`name_es`, `whole_price_centavos`), composite FK to `order_items`, immutable via `BEFORE UPDATE` and `BEFORE DELETE` triggers.

## Table items and append-only paper ticket prints (ADR-029)

Migration `20261227000045_table_items_and_prints.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`) adds:

- `table_order_prints`: `(id, establishment_id, order_id, copy_number, printed_by_account_id, printed_at)`, `UNIQUE (establishment_id, order_id, copy_number)`, composite FK to `orders(establishment_id, id) ON DELETE CASCADE`, `printed_by_account_id REFERENCES accounts(id) ON DELETE RESTRICT`, establishment cascade, index `(establishment_id, order_id, copy_number DESC)`, and append-only `BEFORE UPDATE`/`DELETE` triggers (delete trigger guarded by `WHEN EXISTS (SELECT 1 FROM establishments WHERE id = OLD.establishment_id)`).

Table order item notes reuse `delivery_order_item_notes` (≤ 140 chars, composite FK to `order_items`). Kitchen reads item details, halves, add-ons, channel, table/tab labels, and notes directly from the order tables at display time (`kitchen_order_details.rs`).

## Order ratings, coupon rules, loyalty tiers and birthday bonus (ADR-028)

Migration `20261227000044_ratings_coupons_loyalty_growth.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`) adds eight side tables and one erasure trigger:

- `order_ratings`: `(order_id, establishment_id, stars, comment, reply, replied_at, replied_by_account_id, hidden_at, hidden_by_account_id, created_at, updated_at)`, composite FK to `orders`.
- `delivery_rating_settings`: opt-in `show_average` (`0`/`1`, default `0`).
- `delivery_rating_audit`: append-only moderation log (`reply`, `edit_reply`, `hide`, `unhide`) without storing comment or reply text.
- `delivery_coupon_rules`: `(coupon_id, establishment_id, first_order_only, weekdays_mask, start_minute, end_minute, free_delivery, is_active, updated_at)`, composite FK to `coupons`. Restricted coupons keep `coupons.is_active = 0` for fail-closed rollback.
- `loyalty_growth_settings`: `tier_period_days` (`90|180|365`, default `365`) and `birthday_bonus_points` (`0..=10000`, default `0`).
- `loyalty_tiers`: up to 4 per establishment (`name_pt/en/es`, `min_points` unique per establishment, `multiplier_bps` in `10000..=50000`).
- `loyalty_bonus_entries`: append-only (`BEFORE UPDATE`/`DELETE` triggers) snapshot for separate `order_credit` bonus entries (`bonus_kind` in `'tier_bonus'|'birthday_bonus'`, `source_event_id = NULL`, `source_order_id = NULL`).
- `loyalty_birthdays`: opt-in day/month only (`birth_day`, `birth_month`, `consent_recorded_at`, `updated_by_source`, `updated_by_account_id`, `updated_at`).
- Trigger `growth_erase_customer_data`: fires on `customers.erased_at` transition from `NULL` to non-`NULL`, blanking rating comments/replies and deleting `loyalty_birthdays` in the same transaction.

## QR Connect automations and MCP module scopes (`20261227000048`, ADR-032)

- `connect_automations` (`STRICT`, `UNIQUE (id, establishment_id)`, partial index `(establishment_id, trigger_event) WHERE enabled = 1`, `amount_centavos` checked `1..=1000000`, no FK on `webhook_endpoint_id` so endpoints can be deleted independently).
- `connect_automation_runs` (`STRICT`, composite FK to `connect_automations` `ON DELETE CASCADE`, `UNIQUE (automation_id, event_id)`, partial index `(next_attempt_at_ms, id) WHERE status = 'pending'`, pruned after 30 days).
- `mcp_code_module_scopes` (FK `code_hash` → `mcp_codes` `ON DELETE CASCADE`) and `mcp_grant_module_scopes` (no FK to `mcp_grants`, cleaned by triggers `trg_mcp_grants_delete_module_scopes` and `trg_mcp_grants_update_id_module_scopes`).
- Period filters on `orders` and `order_payments` use `o.business_date BETWEEN ? AND ?` against existing `UNIQUE (establishment_id, business_date, order_number)`.

## Customer referral bonuses and full data export (ADR-034)

Migration `20261227000050_referrals_and_data_export.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`) adds four tables and one erasure trigger:

- `loyalty_referral_settings`: `(establishment_id, referrer_points, referred_points, min_order_centavos, monthly_limit, updated_at)`. Defaults: `0`, `0`, `0`, `5`.
- `loyalty_referral_codes`: `(wallet_id, establishment_id, code, created_at)`, 10-character code, `UNIQUE (establishment_id, code)`.
- `loyalty_referrals`: `(id, establishment_id, referrer_wallet_id, referred_wallet_id, attached_order_id, state, referrer_points, referred_points, min_order_centavos, settled_order_id, settled_month, referrer_entry_id, referred_entry_id, created_at, closed_at)`, `UNIQUE (referred_wallet_id)`, partial unique `(establishment_id, settled_order_id) WHERE settled_order_id IS NOT NULL`. States: `pending`, `rewarded`, `referred_only` (only the friend was paid), `unrewarded` (nobody was paid), `below_minimum`, `not_first`, `reversed`, `cancelled`.
- `data_export_jobs`: `(id, establishment_id, requested_by, state, attempts, requested_at, started_at, finished_at, expires_at, byte_size, sha256)`, partial unique `(establishment_id) WHERE state IN ('queued', 'running')`. In a `queued` row, `finished_at` is the moment when the last attempt failed or was found interrupted; the next one waits 30 s from it.
- Trigger `referral_and_export_erase_customer_data`: deletes the erased customer's `loyalty_referral_codes`, marks their `pending` incoming referral `cancelled`, and marks any `running` or `ready` `data_export_jobs` row of that establishment `discarded`.

## Phone Web Push notifications (QR Core, ADR-035)

Migration `20261227000051_notifications.sql` (expand-only, idempotent, `STRICT`, no `ALTER TABLE`) adds four tables and one erasure trigger alongside the untouched legacy `commerce_push_*` tables:

- `notification_devices`: team and courier Web Push endpoints (`establishment_id`, `account_id`, `surface`, `endpoint`, `p256dh`, `auth_secret`, `provider`, coarse `browser`/`system`, `registered_at`, `last_used_at`). `endpoint`, `p256dh` and `auth_secret` are `NULL` together after the provider reported the address as gone; the row then only keeps the kinds for the next registration of that browser. Contains personal data (push endpoint and keys); no membership FK because roles span two tables. Excluded from business/customer export.
- `notification_device_kinds`: enabled notification kind codes per device (`device_id`, `kind`), composite FK to `notification_devices`. No personal data; excluded from export.
- `notification_order_subscriptions`: customer per-order push endpoints (`establishment_id`, `order_id`, `endpoint`, `p256dh`, `auth_secret`, `provider`, `locale`, `registered_at`), composite FK to `orders`. Contains personal data (push endpoint and keys); deleted on LGPD erasure and excluded from export.
- `notification_queue`: durable delivery queue with partial unique indexes `(device_id, subject_key)` and `(order_subscription_id, subject_key)`, partial pending indexes for `expires_at`, `(establishment_id, available_at)`, and `(provider, available_at, expires_at)`, and lease/attempt tracking. No personal data; excluded from export.
- Trigger `notification_erase_customer`: deletes `notification_order_subscriptions` (cascading queued rows) when `customers.erased_at` transitions from `NULL` to non-`NULL`, including under an older binary.
