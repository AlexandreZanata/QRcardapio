# Operations Runbook

## Local Development

```bash
cp .env.example .env
./scripts/dev.sh
```

System packages for local OCR & PDF menu pre-registration (pre-installed in `Dockerfile`):
```bash
sudo apt-get install -y tesseract-ocr tesseract-ocr-por tesseract-ocr-eng tesseract-ocr-spa poppler-utils
```

Useful CLI commands:
```bash
qrcardapio serve
qrcardapio db migrate
qrcardapio admin create --email ops@qrcardapio.com.br --password "<strong-password>"
qrcardapio admin reset-token --email owner@restaurant.com.br
qrcardapio seed
qrcardapio seed-public-demo
qrcardapio republish-all
```

## Production Deployment (Single 1-vCPU / 1-GB VPS)

1. Build or deploy on the target host with Docker Compose:
   ```bash
   DOMAIN=qrcardapio.com.br PUBLIC_BASE_URL=https://qrcardapio.com.br docker compose up -d --build
   ```
2. Bootstrap the initial operational admin account inside the container:
   ```bash
   docker compose exec app qrcardapio admin create --email admin@qrcardapio.com.br --password "<strong-password>"
   ```
3. Verify readiness:
   ```bash
   curl -fsS http://127.0.0.1/healthz
   curl -fsS http://127.0.0.1/readyz
   ```

## Online Backups (`scripts/backup.sh`)

Runs `qrcardapio db backup` (`VACUUM INTO` + read-only `PRAGMA integrity_check`), archives `DATA_DIR/media`, writes `SHA256SUMS`, and prunes snapshots older than `RETENTION_DAYS` (default 14 days). Safe while the application is running.

```bash
DATA_DIR=/var/lib/qrcardapio QRCARDAPIO_BIN=/usr/local/bin/qrcardapio ./scripts/backup.sh /var/backups/qrcardapio
```

Schedule via cron or systemd timer (recommended daily off-peak + off-site sync of the timestamped backup directory).

## Verified Restore (`scripts/restore.sh`)

**Always stop the `qrcardapio` service first** before replacing the SQLite file:

```bash
docker compose stop app
DATA_DIR=/var/lib/qrcardapio ./scripts/restore.sh /var/backups/qrcardapio/20261123T120000Z
docker compose start app
```

`restore.sh` validates `SHA256SUMS`, removes stale `-wal`/`-shm` sidecars, verifies `PRAGMA integrity_check`, restores `media/`, and executes `qrcardapio republish-all` to regenerate static public snapshots cleanly.

## Impressão de pedidos das mesas (sem ou com QR Kitchen)

1. Abra **Mesas → Imprimir pedidos** (`/dashboard/tables/tickets`) em um navegador conectado à impressora térmica (80 mm ou 58 mm).
2. Ative **Ativar som** uma vez para tocar alerta quando chegar pedido novo de mesa aberta. A página atualiza automaticamente por ETag e pausa enquanto a janela de impressão estiver aberta.
3. Clique em **Imprimir** (um pedido) ou **Imprimir todos**. Somente depois que o papel sair da impressora, clique em **Marcar como impresso** (ou **Marcar todos como impressos**).
4. Reimpressões exibem **2ª via** e podem ser abertas a partir da seção **Impressos recentemente** ou direto na comanda. Para impressão silenciosa em tablet/PC dedicado, use o modo quiosque do navegador.
5. Sempre que editar preços, tamanhos, adicionais ou regras de meio a meio no cardápio, clique em **Publicar cardápio** no aviso exibido em **Mesas** (`/dashboard/tables`) para atualizar o catálogo das mesas.

## Logging & Incident Recovery

- Production sets `LOG_FORMAT=json` (`stdout`). Docker's `json-file` log driver or `journald` should rotate logs (`max-size: 20m, max-file: 5`).
- If a snapshot file becomes corrupted or missing on disk without touching SQLite, run `qrcardapio republish-all` to rebuild all published static menus cleanly.
- Never copy an active `qrcardapio.sqlite` without `VACUUM INTO` or stopping the process; never mount `DATA_DIR/db` over NFS.

### Reprocessamento de eventos do outbox

1. Quando `/readyz` indicar `outbox_lag`, abra **Operação → Reprocessamento de eventos** com uma conta administradora. `/admin/outbox` fornece os contadores por consumidor e a idade do evento pendente mais antigo.
2. Localize a falha pelo consumidor, identificador do evento e chave do erro. Corrija a causa na aplicação ou no ambiente antes de solicitar o reprocessamento.
3. Use **Reprocessar** na linha do evento. O worker recebe um novo ciclo de tentativas para aquele consumidor e mantém os eventos posteriores do mesmo agregado em espera até o sucesso.
4. Consulte o diagnóstico novamente para confirmar a queda dos contadores de falhas e eventos em espera. Um `409` pede atualizar o diagnóstico antes de tentar novamente. Se o mesmo evento voltar a falhar, use os novos detalhes para investigar a causa. A tabela `event_consumer_replays` registra a operação aceita.

### Falha na expiração de um pedido

Se o log indicar que a expiração foi adiada, identifique o pedido pelo ID registrado e investigue a chave do erro. O pedido segue na fila com nova tentativa após 30 segundos. Os outros pedidos vencidos podem avançar. Após corrigir a causa, confirme que o pedido foi rejeitado e que `OrderRejected` entrou no outbox antes de verificar a compensação do pagamento.

## Habilitação do Asaas

O Asaas é opcional desde 19/12/2026, porque a produção vende pela [Stripe](#stripe). Siga estes passos só se for ativá-lo. A homologação abaixo é obrigatória antes de usá-lo em produção ([ADR-014](../decisions/ADR-014-stripe-replaces-asaas-gate.md)).

1. Separe a implantação de homologação da produção, inclusive banco, domínio HTTPS e chave de API. Configure `PUBLIC_BASE_URL` com a origem pública HTTPS e `COOKIE_SECURE=true`.
2. Configure `ASAAS_ENV=sandbox`, `ASAAS_API_KEY` com a credencial do Sandbox e `ASAAS_WEBHOOK_TOKEN` com um segredo diferente de pelo menos 32 caracteres. O Compose injeta essas variáveis no serviço `app`. Se usar um arquivo de ambiente, coloque o valor da chave entre aspas simples para preservar o caractere `$`. Proteja o arquivo e mantenha-o fora do Git. Com as três variáveis vazias, o sistema opera sem cobrança.
3. Na conta correspondente do Asaas, cadastre `https://<domínio>/webhooks/asaas` com o valor de `ASAAS_WEBHOOK_TOKEN` como token de autenticação, API v3 e entrega sequencial. Habilite `CHECKOUT_CREATED`, `CHECKOUT_PAID`, `CHECKOUT_CANCELED`, `CHECKOUT_EXPIRED`, `SUBSCRIPTION_CREATED`, `SUBSCRIPTION_UPDATED`, `SUBSCRIPTION_INACTIVATED`, `SUBSCRIPTION_DELETED`, `PAYMENT_CONFIRMED`, `PAYMENT_RECEIVED`, `PAYMENT_REFUNDED`, `PAYMENT_CHARGEBACK_REQUESTED`, `PAYMENT_CHARGEBACK_DISPUTE`, `PAYMENT_AWAITING_CHARGEBACK_REVERSAL` e `PAYMENT_DELETED`.
4. No Sandbox, valide criação e expiração do checkout, retorno ao painel, primeira cobrança e renovação, reentrega de evento, estorno e cancelamento. Confirme que o período pago habilita a publicação e que a URL pública abre sem sessão. Ao mudar para `ASAAS_ENV=production`, use a chave e o webhook da conta de produção.

Se o retorno do checkout ocorrer antes da confirmação, o painel exibe o estado pendente. Se a cobrança confirmar e o vínculo da assinatura ainda faltar, use **Conciliar com o Asaas**. Se um checkout conhecido permanecer aberto após o vencimento, confira seu status no Asaas e reenvie o evento de cancelamento ou expiração antes de abrir outro. Se uma assinatura ou cobrança estiver ausente após rollback ou restauração, reenvie os webhooks correspondentes e confirme a ativação antes de novas contratações. Use a referência local e o ID do checkout para localizar a operação. Evite repetir cobranças ou editar o SQLite manualmente.

Desabilitar a integração local interrompe o recebimento de eventos e remove a exigência de cobrança no painel. Assinaturas vigentes devem ser encerradas no Asaas se a operação comercial for interrompida. Antes de um rollback ou troca de ambiente, preserve o banco e os eventos recebidos.

[Sandbox Asaas](https://docs.asaas.com/docs/sandbox) · [Configurar o webhook](https://docs.asaas.com/docs/receba-eventos-do-asaas-no-seu-endpoint-de-webhook)

## QR Connect: automações pausadas e rollback de escopos MCP (ADR-032)

- **Automação pausada por limite de 200 execuções/hora**: o painel `/dashboard/integrations/automations` exibe o aviso destacado acima do botão **Religar**. Antes de religar, confira em **Credenciais e integrações** se algum sistema externo está criando pedidos em ciclo e revise os registros de entrega de webhook. Ao religar, eventos anteriores à reativação são ignorados.
- **Rollback com conexões MCP que usam `orders.read` ou `reports.read`**: o binário anterior ignora `mcp_grant_module_scopes` (sem FK para `mcp_grants`), e o trigger `AFTER UPDATE OF id` limpa os escopos extras caso o proprietário reconecte. Porém, um cliente de IA que reenviar `orders.read` ou `reports.read` no refresh ou na autorização receberá `invalid_scope` do binário anterior. Saída operacional: orientar o proprietário a remover e conectar o aplicativo novamente usando apenas os escopos de menu. Conexões sem essas caixas marcadas não são afetadas.

## Integrar ChatGPT, Claude e Antigravity

1. Implante a versão que inclui a migração `20261123000005_mcp_oauth.sql`. Configure `MCP_ENABLED=true`, `PUBLIC_BASE_URL` com a origem HTTPS pública e `COOKIE_SECURE=true`. O Compose encaminha a flag ao serviço `app`. Garanta que `/mcp`, `/mcp/oauth/*` e `/.well-known/oauth-*` cheguem ao Axum por HTTPS e sejam acessíveis aos clientes externos. A configuração de Caddy do repositório encaminha essas rotas pelo proxy geral.
2. Entre no painel com uma conta proprietária que já tem estabelecimento. Abra **Configurações → Integrações de IA** e copie o endereço MCP. Para o domínio principal, use `https://qrcardapio.com.br/mcp`.
3. No ChatGPT, abra **Plugins → Adicionar servidor MCP personalizado**, cole o endereço e escolha **OAuth** com **CIMD**. Instale o plugin criado e autorize o vínculo no QR Cardápio. A disponibilidade de conectores e ações de escrita depende do cliente e das permissões do workspace. [Adicionar servidor MCP personalizado no ChatGPT](https://developers.openai.com/api/docs/guides/custom-mcp-server) · [OAuth no ChatGPT](https://developers.openai.com/plugins/build/auth)
4. No Claude, abra **Customize → Connectors → Add custom connector**, informe o endereço MCP e escolha a identidade publicada do Claude para o OAuth. Conecte e autorize o vínculo. O servidor precisa estar acessível à infraestrutura do Claude. [Conectores personalizados no Claude](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp) · [Autenticação do Claude](https://claude.com/docs/connectors/building/authentication)
5. No Google Antigravity, use **Customizations → Installed MCP Servers** ou **MCP Servers → Manage MCP Servers** na IDE, conforme a superfície. Adicione a configuração abaixo e selecione **Authenticate**. Use uma versão da IDE com suporte a CIMD, conforme a documentação oficial. [MCP no Antigravity](https://antigravity.google/docs/mcp)

```json
{
  "mcpServers": {
    "qr-cardapio": {
      "serverUrl": "https://qrcardapio.com.br/mcp"
    }
  }
}
```

Depois de autorizar, volte ao cliente pelo link na tela de confirmação. Na homologação, peça para consultar a conta (`get_account_settings`) e o rascunho (`get_menu_draft`), ajustar a descrição/cor do estabelecimento ou criar/reordenar/editar itens no rascunho e, quando desejar, publicar ao vivo (`publish_menu`) e validar `/c/{slug}`. Revogue a conexão nas **Integrações de IA** e verifique que a sessão do cliente deixa de acessar a conta.

Para diagnosticar descoberta, consulte `/.well-known/oauth-protected-resource/mcp` e `/.well-known/oauth-authorization-server` na origem pública. Uma chamada sem credencial a `/mcp` deve retornar `401` com `WWW-Authenticate`. Se um cliente mostrar erro no callback, confira se usa a identidade publicada e a opção de autenticação OAuth indicada acima. O OAuth vincula credenciais à origem configurada. Alterações de domínio exigem nova conexão.

## Habilitação do login com o Google

1. No [Google Auth Platform](https://console.cloud.google.com/auth/overview), configure **Branding** com o nome QR Cardápio, e-mail de suporte, domínio autorizado, página inicial e política de privacidade pública do serviço. Em **Audience**, use a opção externa para atender estabelecimentos de qualquer organização. Durante os testes, inclua as contas piloto em **Test users**.
2. Em **Clients**, crie um cliente **Web application**. Cadastre `https://qrcardapio.com.br/auth/google/callback` como URI de redirecionamento autorizada em produção. Ela deve corresponder exatamente a `PUBLIC_BASE_URL` mais `/auth/google/callback`. Use um cliente separado para desenvolvimento, com o retorno na origem local, como `http://localhost:3000/auth/google/callback`.
3. No `.env` do servidor, preencha `GOOGLE_CLIENT_ID` e `GOOGLE_CLIENT_SECRET`. Em produção use `PUBLIC_BASE_URL=https://qrcardapio.com.br` e `COOKIE_SECURE=true`. Para HTTP em loopback no desenvolvimento, use `COOKIE_SECURE=false`. Mantenha o segredo no ambiente do servidor.
4. Valide a configuração e recrie o aplicativo com a nova imagem. A migração é aplicada na inicialização. Com as duas credenciais vazias, as telas seguem com login por senha.

```bash
docker compose config --quiet
docker compose up -d --build app
```

Em homologação, crie uma conta Google nova, termine o cadastro do estabelecimento, saia e volte a entrar. Teste também o vínculo usando uma conta existente com senha. Verifique a navegação do plano pago se o Asaas estiver habilitado e repita o login na tela de consentimento de cada conector MCP. Para abrir ao público, conclua as etapas de publicação, verificação de marca e domínio solicitadas pelo console.

[Configuração OAuth para web](https://developers.google.com/identity/protocols/oauth2/web-server) · [Políticas de autenticação](https://developers.google.com/identity/verification/authentication-policy-compliance)

## Autodeploy seguro na VPS (pull com atestação Sigstore)

O autodeploy de produção usa arquitetura **pull** sem chaves SSH, IPs ou segredos de VPS armazenados no GitHub:

1. **Empacotamento e assinatura no CI (`.github/workflows/deploy-bundle.yml`)**:
   - Acionado apenas em `push` para `main` (após merge via PR).
   - Executa `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --locked`, `python3 -m unittest discover -s deploy/vps -p 'test_*.py' -v` e `cargo audit`.
   - Compila o binário release em `ubuntu-24.04`, empacota `bin/qrcardapio`, `static/` e `release.json` em `qrcardapio-<sha12>-linux-amd64.tar.gz`, gera atestação criptográfica de proveniência (`actions/attest-build-provenance`) com bundle Sigstore offline e publica na release `deploy-main` enviando `manifest.json` por último.
2. **Agente pull na VPS (`deploy/vps/qrcardapio-deploy-agent.py`)**:
   - Executado a cada 60 segundos por `qrcardapio-deploy.timer` (com `flock` e trava de segurança `ConditionPathExists=/etc/qrcardapio/auto-deploy.enabled`).
   - Consulta a release pública `deploy-main` usando `ETag` (`304 Not Modified` não consome limite de API).
   - Valida que `manifest.json` aponta para o HEAD atual de `refs/heads/main`, verifica SHA-256 exato e valida a assinatura offline com `gh attestation verify --bundle ... --signer-workflow ... --source-ref refs/heads/main --source-digest <sha> --deny-self-hosted-runners`.
   - Extrai o pacote com proteção contra path traversal e symlinks para `/opt/qrcardapio/releases/<sha12>`, testa `--help`, gera backup online do SQLite (`db backup` via `VACUUM INTO` em `/var/backups/qrcardapio/`), troca atomicamente o symlink `/opt/qrcardapio/current`, reinicia apenas `qrcardapio.service` (sem tocar no Caddy ou em outros projetos), valida `/healthz`, `/readyz`, páginas SEO e descoberta MCP, e executa `republish-all`.
   - **Rollback automático**: se o reinício ou qualquer verificação falhar, o agente restaura imediatamente o symlink `/opt/qrcardapio/current` para a release anterior, reinicia `qrcardapio.service`, confirma recuperação e grava o SHA com falha para evitar loop de reinício. Se a falha ocorrer depois do início do `republish-all`, o binário anterior escreve as páginas de novo, pois as novas apontam para arquivos estáticos que saíram junto com a release (`rollback_pages_restored` ou `rollback_republish_failed` no log). Um comando que passa de 60 s termina com todos os processos que iniciou.
   - **Atualização do próprio agente**: o deploy não altera `/opt/qrcardapio/agent/` nem as units. Quando `deploy/vps/` mudar, copie `qrcardapio-deploy-agent.py` e `qrcardapio-deploy.service` para o servidor e execute `systemctl daemon-reload`. A produção usa a versão de 2026-12-28 dos dois arquivos; a anterior está em `/root/qrcardapio-deploy-agent-before-20261228/`.

### Cardápio público de demonstração

O comando `serve` prepara o exemplo antes de abrir a porta HTTP. O pacote assinado já leva o catálogo e as fotos otimizadas dentro do binário, prontas para publicação. O passo de prontidão do agente só passa depois de o cardápio estar gravado em `DATA_DIR/published/bistro-da-praca/`. A rotina usa o mesmo formato estático dos cardápios comuns e pode executar de novo sem criar contas, estabelecimentos ou cobranças. `seed-public-demo` reconstitui o exemplo pela CLI, usando o mesmo ambiente do serviço.

O QR da arte já imprime `https://qrcardapio.com.br/#demonstracao`. A home encaminha esse fragmento pelo navegador para `/c/bistro-da-praca` e a placa também abre o cardápio por clique. A imagem SVG deve permanecer a mesma. A reserva recusa novos endereços personalizados com esse slug. Se uma base antiga já contém um estabelecimento com esse endereço, a rotina interrompe a inicialização antes de escrever no diretório publicado. O agente preserva a release anterior via rollback.

### Controles operacionais na VPS

- **Pausar autodeploy (kill-switch)**: `rm -f /etc/qrcardapio/auto-deploy.enabled`
- **Reativar autodeploy**: `touch /etc/qrcardapio/auto-deploy.enabled`
- **Executar imediatamente**: `systemctl start qrcardapio-deploy.service && journalctl -u qrcardapio-deploy.service -n 50 --no-pager`
- **Rollback manual instantâneo**: `ln -sfn /opt/qrcardapio/releases/<sha-anterior> /opt/qrcardapio/current && systemctl restart qrcardapio.service`. Em seguida, execute `/opt/qrcardapio/current/bin/qrcardapio republish-all` com o usuário e o ambiente do serviço, para que as páginas públicas voltem a usar os arquivos estáticos dessa release. Uma release anterior à ADR-031 pula cardápios com rascunho pendente: essas páginas mudam quando o proprietário publicar.

## Commercial operations

All commands require an existing platform admin (`qrcardapio admin create`) and append an audit event to `domain_events` in the same transaction.

```bash
# Explicit grant of a module or recurring add-on (trial <= 31 days, one per offer; courtesy/beta/internal_preview <= 366 days)
qrcardapio operator grant --operator admin@example.com --slug bar-k7m2 --offer menu --kind courtesy --days 30 --reason "pilot"
# Revoke (other sources of the same capability, such as a paid contract, stay active)
qrcardapio operator revoke --operator admin@example.com --slug bar-k7m2 --grant-id <uuid>
# Suspend new protected operations (publishing); published menu, data, unpublish and billing stay available
qrcardapio operator suspend --operator admin@example.com --slug bar-k7m2 --kind security --reason "phishing report"
qrcardapio operator reinstate --operator admin@example.com --slug bar-k7m2 --reason "resolved"
```

The lifecycle controls which grants operators can issue. For QR Delivery in `internal_preview`, an operator can issue only an `internal_preview` grant. Launching a module or changing a price is a code change in `contracts/commercial/` ([MODULE_CATALOG](../business/MODULE_CATALOG.md#changing-the-catalog)). The binary refuses to start if a sold version was edited or a lifecycle moved illegally. Fix the contract rather than the registry tables.

Useful read-only checks:

```bash
sqlite3 /data/db/qrcardapio.sqlite "SELECT id, origin, cycle_code, total_centavos, activated_at FROM commercial_contracts WHERE establishment_id = '<id>' ORDER BY created_at DESC;"
sqlite3 /data/db/qrcardapio.sqlite "SELECT seq, event_type, aggregate_id, occurred_at FROM domain_events WHERE establishment_id = '<id>' ORDER BY seq;"
```

`republish-all` (run by the deploy agent) updates clean published menus from the draft and pending-draft menus from `menu_publication_snapshots` (when `publication_version = published_version` and `schema_version` matches), using media from `published/`, `media/{establishment_id}/`, or `media/{establishment_id}/menu-published/` (hard-linked). Menus whose pending draft existed before snapshot storage was added remain skipped until the owner publishes once. Errors are isolated per establishment for both menus and Delivery storefronts: the command prints one summary line with republished, unchanged, skipped (pending draft without a usable stored copy) and failed counters. It exits non-zero, and the deploy is rolled back, only when every menu it tried to render failed, or when every store failed and no menu was rendered, unchanged or skipped. Because the deploy agent discards stdout/stderr on exit 0, inspect partial failures after a deploy with:

```sql
SELECT establishment_id, version, error_message, published_at
FROM publications
WHERE status = 'failed'
  AND published_at >= strftime('%Y-%m-%dT%H:%M:%S+00:00', 'now', '-1 hour')
ORDER BY published_at DESC;

SELECT establishment_id, version, error_message, published_at
FROM storefront_publications
WHERE status = 'failed'
  AND published_at >= strftime('%Y-%m-%dT%H:%M:%S+00:00', 'now', '-1 hour')
ORDER BY published_at DESC;
```

Dashboard publication and `republish-all` share per-establishment lock files in `DATA_DIR/published/.tmp/publish-locks/`. The filesystem releases the locks when a process exits. Preserve that directory while the service or a publication command is running.

## Rollback of the commercial foundation release

Releases from this one on run migrations with `ignore_missing = true`, so later rollbacks to them are a symlink switch. Binaries released **before** it reject the new migration `20261124000009` (`VersionMissing`) and will not start after an automatic rollback. The new tables are additive, so the safe manual procedure is:

1. Stop the service and take a backup: `qrcardapio db backup --output /var/backups/qrcardapio/pre-rollback.sqlite`.
2. Remove only the migration bookkeeping row: `sqlite3 /data/db/qrcardapio.sqlite "DELETE FROM _sqlx_migrations WHERE version = 20261124000009;"`. Do not drop the new tables.
3. Point `/opt/qrcardapio/current` to the previous release and start it. It ignores the commercial tables; checkouts it creates have no contract yet.
4. On roll-forward the idempotent migration runs again and backfills contracts for any checkout created meanwhile (as `legacy_plan`, QR Menu v1, original price).

Alternative: restore the pre-deploy backup taken by the deploy agent (`/var/backups/qrcardapio/pre-<sha>-*.sqlite`), accepting the loss of writes made after the deploy, then replay missed Asaas webhooks from the Asaas dashboard.

## Payment providers (Stripe and Banco Inter)

Asaas, Stripe and Inter can be active at the same time ([ADR-011](../decisions/ADR-011-multi-provider-saas-billing.md), [providers](../architecture/payments/README.md)). All of them must use the same environment (`sandbox` or `production`). With Asaas and Stripe both configured, set `BILLING_CARD_PROVIDER=asaas|stripe`. Every provider requires an HTTPS `PUBLIC_BASE_URL` and `COOKIE_SECURE=true`. Variables are listed in `.env.example`.

### Stripe

**Production (Payment Links, no API key).** See [Stripe](../architecture/payments/STRIPE.md#payment-links-mode-no-api-key).

1. With the Stripe CLI logged in to the account (`stripe switch <acct> --live` for production), run `deploy/stripe/stripe_setup.sh live https://<domain>` (or `sandbox http://127.0.0.1:8080`). It is idempotent: existing objects are reused by lookup key or metadata. Commit the regenerated `deploy/stripe/stripe.<mode>.json`; never commit the secret file.
2. Copy `~/.config/qrcardapio/stripe-webhook-secret.live` to `/etc/qrcardapio/stripe-webhook-secret` (owner root, group of the service user, mode `0640`), then add to `/etc/qrcardapio/server.env`: `STRIPE_LINKS=live` and `STRIPE_WEBHOOK_SECRET_FILE=/etc/qrcardapio/stripe-webhook-secret`. Leave `STRIPE_SECRET_KEY` unset. Restart `qrcardapio`. The server refuses to start if a link amount differs from the commercial catalog.
3. Check: the landing shows the plans; `POST /webhooks/stripe` without a signature returns `400` (not `404`); `/dashboard/billing` → Card redirects to `buy.stripe.com` with `client_reference_id`; Stripe Dashboard → Webhooks shows `200` deliveries (events of the other product on the account are acknowledged and ignored).
4. Homologation (owner): buy the monthly plan with a real card, confirm coverage and publishing on `/dashboard/billing`, open **Gerenciar assinatura** (portal login by e-mail), cancel the renewal, then refund the charge in the Stripe Dashboard and confirm publishing is blocked.
5. Duplicate purchase (`warn` "paid Stripe session for a discarded checkout while another checkout is paid" or "duplicate paid Stripe checkout session"): refund that session's payment and cancel its subscription in the Stripe Dashboard.
6. Disable: remove `STRIPE_LINKS` and `STRIPE_WEBHOOK_SECRET_FILE`, restart, and disable the endpoint in the Stripe Dashboard. Active subscriptions keep renewing at Stripe until cancelled there.

**API-key mode** (kept for accounts with a restricted key):

1. Dashboard (Sandbox first) → Developers → API keys: create a **restricted key** (`rk_test_…`) with write access to Checkout Sessions and Subscriptions and read access to Invoices/Invoice Payments; set `STRIPE_SECRET_KEY`.
2. Workbench → Webhooks → add endpoint `https://<domain>/webhooks/stripe`, payload **snapshot**, API version **2026-11-18.endive**, events: `checkout.session.completed`, `checkout.session.expired`, `checkout.session.async_payment_succeeded`, `customer.subscription.created`, `customer.subscription.updated`, `customer.subscription.deleted`, `invoice.paid`, `charge.refunded`, `charge.dispute.created`, `charge.dispute.closed`. Copy the signing secret into `STRIPE_WEBHOOK_SECRET`.
3. Sandbox homologation: subscribe with card `4242 4242 4242 4242`; confirm the session, subscription and `invoice.paid` events (HTTP 200), coverage on `/dashboard/billing`, `SubscriptionActivated` in `domain_events`; cancel renewal (Stripe shows "cancels at period end"); refund the charge from the Dashboard and confirm publishing is blocked; resend an event from the Dashboard and confirm nothing changes.
4. Production: repeat with `rk_live_…`/`sk_live_…` and a live-mode endpoint (its own `whsec_`). Upgrading the API version means a new endpoint plus a code change of `stripe::API_VERSION`.

### Banco Inter

1. Sandbox: create an integration at developers.inter.co (community account), download certificate and key, note `client_id`/`client_secret`. Production: Internet Banking PJ → Integrar → Nova integração with scopes `boleto-cobranca.read` and `boleto-cobranca.write` (analysis required); the certificate lasts 1 year (sandbox: 30 days) and is renewed 90 days before expiry with the same client id and secret.
2. Store the files readable only by the service user (for example `/etc/qrcardapio/inter.crt`, `/etc/qrcardapio/inter.key`, mode `0400`) and set `INTER_ENV`, `INTER_CLIENT_ID`, `INTER_CLIENT_SECRET`, `INTER_CERT_PATH`, `INTER_KEY_PATH`, `INTER_WEBHOOK_TOKEN` (32+ letters/digits) and, only for multi-account integrations, `INTER_ACCOUNT`. The server refuses to start if the PEM pair is invalid.
3. Use a **static egress IP** (Inter blocks some dynamic cloud ranges with an empty 406).
4. Register the callback once: `qrcardapio billing register-inter-webhook` (uses `PUBLIC_BASE_URL`; pass `--base https://<host>` for the dedicated mTLS host below).
5. Optional hardening: verify Inter's client certificate (Internet Banking → Minhas integrações → "Certificado Webhook", file `ca.crt`) on a dedicated host so browsers are never asked for a certificate, then register it with `--base`:

   ```caddyfile
   pagamentos.qrcardapio.com.br {
       tls {
           client_auth {
               mode require_and_verify
               trust_pool file /etc/caddy/inter-ca.crt
           }
       }
       handle /webhooks/inter/* {
           reverse_proxy app:8080
       }
       respond 404
   }
   ```

6. The server runs the Inter pass hourly (issue renewals 10 days ahead, reconcile open charges). Run it on demand with `qrcardapio billing run-inter-cycle`.
7. Sandbox homologation: save payer data, subscribe with "Pix ou boleto", confirm the charge appears in Inter and on `/dashboard/billing` (Pix QR, digitable line, PDF); simulate payment with `POST /cobranca/v3/cobrancas/{codigoSolicitacao}/pagar` (`{"pagarCom":"PIX"}`, sandbox only, mTLS); confirm the callback (or the next pass) grants coverage; cancel renewal and confirm pending charges become `CANCELADO`.

Refunds of Inter charges are manual (boleto has no refund API; Pix refunds need the end-to-end id). They are not reflected automatically — record the decision and keep the coverage consistent manually until the planned operator command exists.

## QR Delivery preview and recovery

The compiled catalog ships with Delivery in `internal_preview`. Sales remain disabled. The operator grants access to the selected establishment after the signed release is healthy. Preview and production lifecycle changes follow [the Delivery release gates](../modules/DELIVERY.md#27-commercial-launch-requirements).

Before the first preview release, check the deployment database in read-only mode. Expect zero rows from both queries. The first detects a grant that would take effect immediately or later. The second detects a storefront whose history would preserve staff access.

```sql
SELECT establishment_id, offer_kind, starts_on, ends_on
FROM entitlement_grants
WHERE offer_code = 'delivery'
  AND grant_kind = 'internal_preview'
  AND revoked_at IS NULL
  AND ends_on > date('now', '-3 hours');

SELECT establishment_id, published_version
FROM storefronts
WHERE published_version > 0;
```

If either query returns rows, reconcile the affected establishment and verify scope before enabling the preview. The billing day rolls over at UTC−03:00. After deployment, confirm the selected establishment and issue its grant through the operator CLI.

```bash
qrcardapio operator grant --operator <platform-admin-email> --slug <approved-slug> \
  --offer delivery --kind internal_preview --days <pilot-days> --reason "<approved pilot reason>"
```

Verify `EntitlementGranted` in the transactional outbox and confirm that Delivery settings and publishing are available to the approved establishment. Check that an ungranted establishment cannot access those settings or publish. Publishing the storefront makes its public URL accessible to customers. If the pilot needs to stop, take the storefront offline and revoke the grant through the operator CLI. Existing orders retain the documented cancellation, refund and history access. The previous `development` binary can be restored by symlink without a schema rollback.

- Keep `DATA_DIR/storefronts` on a persistent filesystem together with SQLite and original media. Compose mounts the storefront volume read-only in Caddy and blocks the `.tmp` directory. The native service serves the same files on the Axum fallback without SQLite.
- If the storefront files are lost after a restore, run `qrcardapio republish-all`. It can reconstruct eligible published storefronts from the committed presentation and media. Preserve the publication lock directory while commands are running.
- Staff sound works with the foreground order center. Owners and managers with current Delivery order progression access can register for browser push. Push uses the existing `COMMERCE_VAPID_PRIVATE_KEY_FILE` and `COMMERCE_VAPID_CONTACT` settings and requires permission on each device. Keep the private key available only to the app.
- During an order-center network outage, keep the last list visible and verify the current order state after reconnecting before taking action. Use the Commerce Core operator commands for expired orders and the outbox dead-letter queue.

### QR Delivery HTTP and restore qualification

Run the functional smoke test on Linux with Bash, `tar` and `sha256sum` available. It starts the candidate binary on loopback and uses two synthetic establishments, temporary data directories and an isolated child environment. It exercises storefront publication and the order API over HTTP, creates an online backup with `scripts/backup.sh` and starts the app with a fresh volume restored by `scripts/restore.sh`.

```bash
cargo test --locked --test delivery live::serves_and_recovers_delivery_preview_over_http -- --ignored --nocapture
```

To include Caddy, set an absolute path to its executable and choose the native example or Compose topology. The smoke binds both listeners to loopback over HTTP. Use both modes when qualifying both deployments.

```bash
QR_DELIVERY_SMOKE_CADDY=/usr/bin/caddy QR_DELIVERY_SMOKE_PROXY_MODE=native \
  cargo test --locked --test delivery live::serves_and_recovers_delivery_preview_over_http -- --ignored --nocapture

QR_DELIVERY_SMOKE_CADDY=/usr/bin/caddy QR_DELIVERY_SMOKE_PROXY_MODE=compose \
  cargo test --locked --test delivery live::serves_and_recovers_delivery_preview_over_http -- --ignored --nocapture
```

The Compose runtime initializes the storefront volume with the app user's ownership on a fresh install. For a pre-existing volume, verify that the app user's UID and GID `10001` can create entries in `/data/storefronts` before publishing a pilot storefront. Preserve existing snapshots during any ownership repair.

Record the candidate commit, selected topology and result. Target-environment qualification still includes its TLS and CDN path, the sustained capacity run and a rollback drill with the preceding release binary.

### QR Delivery browser qualification

Use Python 3 with Playwright and a local Chromium executable, or install Chromium with `python3 -m playwright install chromium`. The smoke test starts the application on loopback with two synthetic establishments and runs headless Chromium in a 390 × 844 touch viewport with keyboard interaction. It verifies storefront-scoped workers and carts after reopening both storefronts offline. It republishes one storefront and checks that only its offline cache is replaced. The checkout requires a connection, retries an interrupted submission with the same idempotency key and displays staff acceptance on the customer tracking screen. The test also checks that the browser cache excludes API requests.

```bash
QR_DELIVERY_SMOKE_CHROMIUM=/usr/bin/chromium \
  cargo test --locked --test delivery live::browser::qualifies_delivery_in_chromium -- --ignored --nocapture

QR_DELIVERY_SMOKE_CHROMIUM=/usr/bin/chromium \
  QR_DELIVERY_SMOKE_CADDY=/usr/bin/caddy QR_DELIVERY_SMOKE_PROXY_MODE=compose \
  cargo test --locked --test delivery live::browser::qualifies_delivery_in_chromium -- --ignored --nocapture
```

Set `QR_DELIVERY_SMOKE_CHROMIUM` to the absolute path of a local Chromium-based browser. Omit it to use the Playwright-installed Chromium. Set the proxy mode to `native` to include the native Caddy configuration. Record the candidate commit, browser version and proxy mode. Physical installation and staff Web Push use the device procedure below.

### QR Delivery physical-device qualification

Use a staging HTTPS deployment with Web Push configured, two granted test establishments and synthetic orders. Record the release commit, device, OS and browser versions, test time, outcome and any notification delivery delay. Keep customer and subscription data out of the record.

1. Install a test storefront from Chrome on Android and from Safari on iOS. Open each from its home screen icon and verify that it launches at the assigned `/s/{slug}/`. Add items to each of the two test storefronts and confirm that reopening either storefront restores only its own cart. Test offline browsing after a connected visit and verify that order submission requires a connection.
2. Sign in as an owner or manager with current Delivery order progression access and open `/dashboard/delivery/orders`. Install the order center from the browser menu. In Safari, use **Add to Home Screen** and enable **Open as Web App** if offered. Open the installed order center and check that it can reach the staff page with the current session. iOS 17.2 and iPadOS 17.2 introduced copying the browser login cookies during installation. [WebKit login cookie behavior](https://webkit.org/blog/14787/webkit-features-in-safari-17-2/#web-apps)
3. Open `/dashboard/notifications` (**Alerts** in the settings), install that page in the same way as in step 2, open it from the home screen, select **Turn on alerts on this device** and grant permission. The order center itself can only turn off an older alert. Put the app in the background, place a test pickup order from a separate browser and wait for its alert before the acceptance deadline. Check the alert displays the order number and omits the customer’s details. Tap it and verify that it opens the authenticated order center. WebKit supports this push flow from a Home Screen web app and requires a direct user action to request permission. [WebKit Web Push](https://webkit.org/blog/13878/web-push-for-web-apps-on-ios-and-ipados/)
4. Turn off the alerts of the device on the installed alerts page and submit another test order. Verify that the alert stops, reconnect a fresh order-center page after a network interruption, and confirm that it loads the current authenticated orders. On a shared device, turn the alerts off before handing it to another member.

## QR Analytics operations (internal preview)

QR Analytics is in `internal_preview` (sales disabled; access only through an explicit operator grant). Its outbox consumer (`analytics`) runs continuously inside the server process for every establishment ([ADR-015](../decisions/ADR-015-analytics-aggregation-and-menu-views.md)).

- **Rebuild live aggregates:** clears `source = 'live'` rows from `analytics_{daily,hourly,channel,product}_aggregates`, clears `analytics_publications`, `analytics_duration_aggregates` and `analytics_cash_sessions`, and deletes `analytics` and `analytics.operations` rows from `event_consumer_receipts`, `event_consumer_failures` and `event_consumer_checkpoints`. The running server then replays `domain_events` and rebuilds live aggregates using the current `commercial_settings.time_zone`, so an establishment that changed its zone gets its whole live history in the new one. Monthly goals (`analytics_goals`), imported history (`source = 'import'`, `analytics_import_jobs`, `analytics_import_rows`) and `analytics_menu_views` are kept. Because `pos_tenders::session_totals` inspects current order state in `cancelled_here`, a session's gross/refund totals after rebuild can differ from the closing moment while its stored `expected`, `counted` and `difference` stay unchanged.

  ```bash
  qrcardapio analytics rebuild
  ```

- **Check the consumers:** inspect `/admin/outbox` (or `/readyz` warnings) for lag or dead letters on consumers `analytics` and `analytics.operations`, or query SQLite read-only:

  ```bash
  sqlite3 /data/db/qrcardapio.sqlite "SELECT consumer, last_seq FROM event_consumer_checkpoints WHERE consumer IN ('analytics', 'analytics.operations');"
  sqlite3 /data/db/qrcardapio.sqlite "SELECT consumer, event_seq, status, attempts, error_key, next_attempt_at FROM event_consumer_failures WHERE consumer IN ('analytics', 'analytics.operations') ORDER BY event_seq;"
  ```

  `the event refers to a missing order` (or `payment`, `ledger entry`) means the record does not exist for that establishment. Inspect the dead letter via `/admin/outbox/recovery`.

- **Exports directory:** CSV exports are stored outside `static/` and `published/` in `DATA_DIR/analytics-exports/{establishment_id}/{id}.csv` (staging in `DATA_DIR/analytics-exports/.tmp/`). Ensure the service user can write to `DATA_DIR/analytics-exports`. An hourly job deletes expired `analytics_export_jobs` rows (7-day TTL) and removes orphan files older than 1 hour.
- **Retention and cleanup:** the same hourly job prunes unfinished `staging` import jobs older than 1 hour and unapplied `preview` imports older than 7 days.
- **Menu views:** `MenuViews` flushes every 60 seconds and on graceful shutdown (`SIGTERM`/`SIGINT`). An ungraceful kill loses at most 60 seconds of counts. The VPS Caddy config already proxies `/c/*` to the app; the Docker Compose `Caddyfile` proxies `/c/*` HTML to `app:8080`, serves `media/*` and `theme-*.css` from disk, and falls back to `/srv/published` with `200` on `5xx` errors when the app is down.

## Phase 12 — Custom domains, multi-unit, and courier location

### Custom domains (`internal_preview`, ADR-018)

The add-on `custom_domain` is sold to nobody yet: access needs `qrcardapio operator grant ... --offer custom_domain --kind internal_preview`. To serve a real domain, an operator does two things once. Both were done in production on 2026-12-26:

1. Install the on-demand block below in the host Caddy (shared with other sites: `caddy validate` first, then reload). `deploy/vps/qrcardapio.caddy.example` and `Caddyfile` do not include it.
2. Set `CUSTOM_DOMAIN_IPV4` to the public IPv4 of the server in the server environment (`.env` with Docker Compose) and restart. Ports 80 and 443 must accept connections that do not come from Cloudflare.

In production the site block is `/etc/caddy/qrcardapio-domains.caddy`, imported by the last line of `/etc/caddy/Caddyfile`, and `on_demand_tls` is in the global options of that file. To undo it, delete the import line and the `on_demand_tls` block, then validate and reload. Before any change to this block, compare `caddy adapt` of the current and the new files: the other sites must keep their own automation policy without `on_demand`, because the application refuses their names and their certificates would not renew.

What the owner does at `/dashboard/domains`:

1. Adds the domain and creates the TXT record shown (`_qrcardapio.{hostname}`, value `qrcardapio-verification={token}`), or publishes the token as a file on the current site.
2. Presses verify. The platform asks Cloudflare's public resolver (DNS over HTTPS), so the server needs outbound HTTPS to `cloudflare-dns.com`. A new record can take a few minutes to appear.
3. Creates the A record shown, with `CUSTOM_DOMAIN_IPV4`, and deletes other A, AAAA or CNAME records of the same name. A CNAME to `qrcardapio.com.br` does not work: that name is behind the Cloudflare proxy, which does not know the customer's name. For the same reason, an owner who uses Cloudflare leaves the proxy off for this record.

A hostname held by the wrong establishment is recovered by its real owner: they add it, publish their token and verify. This revokes the previous row and changes its token, so records and files published for the previous holder stop working.

Caddy `on_demand_tls` block (also block `/internal/*` on the platform site):

```caddyfile
{
	on_demand_tls {
		ask http://127.0.0.1:8090/internal/tls/ask
	}
}

https:// {
	tls {
		on_demand
	}
	encode zstd gzip
	respond /internal/* 404
	reverse_proxy 127.0.0.1:8090 {
		header_up X-Forwarded-For {client_ip}
		# Never set this on the platform site: it turns every unverified name into 404.
		header_up X-QR-Custom-Site 1
	}
}
```

Operational notes:
- `/internal/tls/ask` rejects forwarding headers (`X-Forwarded-For`, `Forwarded`, `CF-Connecting-IP`) and non-loopback/non-private socket peers.
- The in-memory `CustomDomainHostMap` refreshes on verification/removal and every 60 seconds; expired or suspended domains stop serving the menu and only redirect to `/c/{slug}`.
- A menu keeps the platform canonical URL until the first request for the domain reaches the application. Then, and after removal, takeover, suspension or expiry, the live menu is re-rendered within about a minute (log: `canonical URLs of live menus updated`). Menus with a pending draft change at the owner's next publication.
- To disable immediately for an abusive host, suspend the establishment (`qrcardapio operator suspend --kind security ...`); renewal stops immediately and routing evicts on the next refresh cycle (≤ 60 s).

### Multi-unit management (ADR-019)

- Active unit state lives in `session_active_units` and expires/cascades with `sessions` and `establishments`. No operator intervention is required on membership revocation: the member's next request goes to `/dashboard/units` and nothing runs on another unit.
- Limits: 20 owned units per account, 5 000 menu rows in the target of a copy, 10 creations or copies per minute per account. The limits are constants (`MAX_OWNED_UNITS`, `MAX_MENU_ROWS_AFTER_COPY`).
- Each unit maintains its own subscription and entitlements; no cross-unit billing consolidation exists.

### Ephemeral courier location (ADR-020)

**Proxy rule.** `Caddyfile` and `deploy/vps/qrcardapio.caddy.example` leave `Permissions-Policy` out of the site-level `header` block. That block also deletes a header (`-Server`), so Caddy applies it when the response is written and would replace the value the application sends for `/courier`. The policy is in its own block, for every other path:

```caddyfile
	# /courier sends its own policy, which allows geolocation there only.
	@not_courier not path /courier
	header @not_courier {
		Permissions-Policy "camera=(), microphone=(), geolocation=()"
		defer
	}
```

The deploy agent does not touch Caddy, so a host with an older file needs the change by hand. Production has it since 2026-12-28 (`/etc/caddy/qrcardapio.com.br.caddy`, previous file in `/root/qrcardapio.com.br.caddy.before-geolocation-20261228`).

Validate with `sudo -u caddy caddy validate --config /etc/caddy/Caddyfile`, compare `caddy adapt` with `http://127.0.0.1:2019/config/` (the host is shared with other sites), reload, then check both values:

```bash
curl -sI https://qrcardapio.com.br/ | grep -i permissions-policy        # geolocation=()
curl -sI https://qrcardapio.com.br/courier | grep -i permissions-policy  # geolocation=(self)
```

- Consent flags live in `fleet_courier_location_consents`. Coordinates live solely in RAM (`CourierLocationStore`, 300 s TTL) and are never included in `scripts/backup.sh`, exports, events, or logs.
- Restarting the service clears all cached positions immediately; couriers continue sharing only while opted in with `/courier` visible and an active assigned delivery.
- Automatic offers, trips, and customer tracking toggles live on `/dashboard/fleet/couriers` (off by default). Payout period filtering and owner-only CSV export live on `/dashboard/fleet/payouts` (max 10,000 rows per download; narrow the date range if `422` is returned).
- Revoking a courier's consumer-location consent on `/courier` takes effect on the next tracking request. Unlinking a courier clears both location consents and withdraws any open offer immediately.

## QR POS (internal preview)

QR POS is in `internal_preview` (sales disabled; access only through an explicit operator grant). Without a grant, every `/dashboard/pos/*` route is denied (ADR-010, ADR-016).

- Open a pilot:

  ```bash
  qrcardapio operator grant --operator <platform-admin-email> --slug <approved-slug> \
    --offer pos --kind internal_preview --days <pilot-days> --reason "<approved pilot reason>"
  ```

  The owner then creates an operator profile and a register at `/dashboard/pos` before the first sale. Receipts have no fiscal value: the establishment keeps issuing its fiscal documents elsewhere.
- Close a pilot: close the open cash sessions first, then revoke the grant. Owners keep the closing, cancellation and refund operations that `after_expiry: allow` covers. A session left open can still be counted and closed from its page.

- Rollback: migrations `20261225000032_qr_pos_foundation.sql`, `20261226000037_pos_sale_requests_and_bill_payments.sql`, and `20261227000049_pos_pin_and_offline_queue.sql` are expand-only and idempotent; rolling back to a previous binary is a symlink switch (`ignore_missing = true`). After a rollback, any open tab with a bound `{csrf}.{switch_id}` token receives `403` until reloaded, and queued offline sales stay stored until the newer binary returns.
- Shared terminal PINs & lockouts: sign shared counter devices in with a `cashier` account (leaving POS returns the panel of the signed-in account). If an operator locks their PIN after 5 wrong attempts (15 minutes across all terminals), wait 15 minutes or have an owner/manager click **Limpar PIN** in `/dashboard/pos`; the operator then sets a new PIN from their own login.
- Offline sales recovery: the counter tab must stay open before connectivity fails. If a browser still holds waiting sales, do not close the tab or clear site data; reconnect and resolve any entries under **Vendas para resolver** before closing the drawer.
- Reconciliation check (read-only): `SELECT cash_session_id, SUM(CASE WHEN kind IN ('opening_float','supply') THEN amount_centavos WHEN kind = 'cash_sale' THEN gross_centavos - change_centavos ELSE -amount_centavos END) AS expected_cash FROM pos_cash_movements WHERE establishment_id = '<id>' GROUP BY cash_session_id;`.
- Incident recovery: if `TableBillClosed`, `PaymentConfirmed` or `PaymentRefunded` events fail, inspect `/admin/outbox` for consumers `pos.table_bill_closed`, `pos.payment_confirmed` and `pos.payment_refunded` and schedule replay after fixing the root cause. A drawer that is being counted when the event arrives is not a failure: the bill is stored as unattributed. Unattributed bills (`cash_session_id IS NULL` in `pos_table_bill_attributions`), late payments (the same column of `pos_table_bill_payments`, with `in_bill = 0`) and refunds (of `pos_sale_tender_refunds` and, with `in_bill = 0`, of `pos_table_bill_refunds`) appear in the next closing report automatically, except those from before the first cash session of the establishment and those from days without the module between two grants or contracts.
- Removing a person: an account with POS history cannot be deleted (`RESTRICT`). Remove the member role and deactivate the operator at `/dashboard/pos` instead.

## QR Connect (internal preview)

QR Connect is in `internal_preview` (sales disabled; access only through an explicit operator grant, `--offer connect --kind internal_preview`). Without a grant, nothing can be created, and `/dashboard/integrations/credentials` is denied to establishments that have no integration. Former holders keep the page while a credential or webhook exists, to revoke, disable or delete it. Webhooks also need the signing master key below; the API works without it.

- **Address of the caller**: the limit of failed authentications is per address, read from `X-Forwarded-For`. Behind Cloudflare, the global options of Caddy need `servers { trusted_proxies static <Cloudflare ranges>; trusted_proxies_strict; client_ip_headers CF-Connecting-IP }`; otherwise every caller shares the address of a Cloudflare server and one client can block the others. The production Caddy has these options (checked on 2026-12-26).
- **Optional signing master key**: set `CONNECT_WEBHOOK_MASTER_KEY` to 64 hexadecimal characters (32 random bytes, e.g. `openssl rand -hex 32`) in the server environment (`.env` with Docker Compose) to enable webhook creation, rotation, re-enabling, and outbound delivery. Production has had a key since 2026-12-26. It exists only in the server environment, so keep a copy in a safe place: with another key, every webhook secret changes. When unset, webhooks remain unavailable with a dashboard notice; credential management stays unaffected once Connect is active.
- **Rotation and revocation**: rotating `CONNECT_WEBHOOK_MASTER_KEY` invalidates previously derived endpoint signing secrets (owners must rotate individual endpoints afterwards). Removing an owner from `establishment_members` immediately revokes all active API credentials they created.
- **Incident response**: suspend an affected establishment with `qrcardapio operator suspend` to pause API calls and webhook deliveries immediately; owners can still revoke credentials and disable or delete webhooks while suspended or expired.
- **Retention**: `connect_request_logs` and finished (`delivered`/`dead_letter`) `connect_webhook_deliveries` are pruned automatically after 30 days. Expired `connect_idempotency_records` are pruned automatically after 7 days. A delivery that could not leave within 24 hours becomes `dead_letter` with `connect.webhook.window_expired`.
- **Disabled endpoint**: a receiver that fails for about 5 hours is disabled (`repeated_failures`). The owner enables it again in the dashboard. Deliveries still inside their 24 hours are then sent; events that occurred while it was disabled are not, so the integrator reads them from the API.
- **Write API and rollback**: migration `20261226000039_connect_write_api.sql` is expand-only and leaves `connect_credential_scopes` unchanged, so rolling back to the previous binary keeps read-only credentials working (`ignore_missing = true`). Warn owners before granting `catalog.publish` that it publishes the entire draft menu, including unpublished edits made in the dashboard, and before granting `orders.write` that it can update any external order of the establishment. External orders remain manageable at `/dashboard/integrations/orders` (including finishing open orders after Connect expires via `connect.order.progress`, and recording refunds via `connect.order.refund` — orders with a refund due stay listed regardless of age until settled).

## QR Loyalty card links & Delivery checkout (internal preview, ADR-024)

- **Issuing or replacing a customer card link**: on `/dashboard/loyalty/wallets/{id}`, staff with `loyalty.points.credit` (`owner`, `manager`, `cashier`) click **Gerar link do cartão** (or **Gerar novo link**). The `/f/{token}` link and inline QR Code appear once (`no-store`, `no-referrer`, `noindex`). Creating a new link immediately revokes the previous one.
- **Revoking a leaked link**: click **Revogar link** on the wallet page (allowed with `loyalty.points.credit` or `loyalty.points.reverse`, so owners and managers can still revoke after module expiry or suspension). The old link returns `404` immediately. Closing the wallet or running LGPD erasure revokes any active link and voids pending redemptions automatically.
- **Required proxy change (Caddy)**: `Caddyfile` and `deploy/vps/qrcardapio.caddy.example` now include `/f/*` in `@private_oauth` so Caddy preserves `Cache-Control: no-store` and `Referrer-Policy: no-referrer` instead of overwriting them with the site-level header block. Apply this change by hand on the VPS Caddy configuration, validate with `caddy validate`, and reload, because the deploy agent does not touch Caddy.
- **Coupons used in Delivery orders**: redemptions consumed by a Delivery order show `Usado no pedido #N · YYYY-MM-DD` linking to `/dashboard/delivery/orders?date=YYYY-MM-DD`, and cannot be fulfilled or voided by hand. Rejected, expired, or pre-acceptance cancelled orders release the coupon automatically (extending an already-passed expiration date by 3 days, or voiding it when the wallet is closed).
- **Rate limits & troubleshooting**: card view is capped at 60/min/IP, card exchange at 10/min/IP and 5/wallet/local day, and unmatched loyalty-format storefront quote guesses at 300/min/establishment (`FailureLimiter`, returning normal quotes with `coupon.status = "invalid"` rather than `429`; ordinary Delivery coupons are unaffected). Confirm an `internal_preview` grant covers both `loyalty` and `delivery` when testing integrated checkout.
- **Rollback**: migration `20261226000040_loyalty_delivery_checkout.sql` is expand-only and idempotent (no `ALTER TABLE`); rolling back to a previous binary is a symlink switch (`ignore_missing = true`).

## QR Kitchen Devices & Dispatch (internal preview)

- **Pairing a tablet**: in `/dashboard/kitchen/settings`, add a screen (name up to 40 characters, one station or dispatch view) to generate a one-time 8-character code valid for 10 minutes. On the tablet, open `/kitchen/pair` and submit the code.
- **Re-pairing or disconnecting**: click "New code" to replace an expired/unused code (pairing again automatically revokes the tablet's previous cookie, and reviving a disconnected screen checks the 20 active-screen limit), or "Disconnect" to revoke the tablet immediately (its next poll gets `401` and reloads to `/kitchen/pair`). Deactivating a non-default station is refused while it has open tickets and disconnects all of its screens; routing rules targeting an inactive station are ignored until it is reactivated with "Reactivate". Deleting a station without tickets also disconnects its screens.
- **Rollback**: migration `20261226000041_kitchen_devices.sql` is expand-only and adds two standalone tables (`kitchen_devices`, `kitchen_ticket_transition_devices`); rolling back to the previous binary requires no schema changes (`ignore_missing = true`).

## Team invitations (QR Core, ADR-022)

- Owners and managers invite staff from `/dashboard/team` (couriers require an existing unlinked active profile in `/dashboard/fleet/couriers`). Each generated link is shown once; if lost before sending, revoke the pending invitation and generate a new one.
- No e-mail sender is used: copy the link or click **Share on WhatsApp** to send it through any channel.
- Removing a member takes effect on their next request (active unit reset with CSRF rotation). Removing a courier unlinks `fleet_couriers.account_id` and keeps delivery and payout history; removing a cashier keeps POS history.
- The hourly maintenance task deletes invitations that were accepted, revoked, or expired more than 30 days ago. Rollback of `20261226000038_member_invitations.sql` is a symlink switch (`ignore_missing = true`).
- **Open Caddy gate (manual)**: add `/invite/* /login /register` to the `@private_oauth` matcher in production Caddy (matching `Caddyfile` and `deploy/vps/qrcardapio.caddy.example`) because the deploy agent does not edit Caddy. Otherwise Caddy's deferred `Referrer-Policy` header overrides the app's `no-referrer` on invitation and auth pages. Verify after reload:

  ```bash
  curl -sI https://<host>/invite/x | grep -i referrer-policy  # no-referrer
  ```

## Scheduled orders and half-and-half items (ADR-026)

- **Enable scheduling**: in `/dashboard/delivery/settings`, check "Aceitar pedidos agendados", configure minimum notice (`30..=1440` min), days ahead (`0..=14`), interval (`15`, `30`, or `60` min), and optional max orders per slot (blank = unlimited). Saving rebuilds a derived storefront snapshot when published.
- **Enable half-and-half**: in `/dashboard/delivery/settings`, choose `highest` (default) or `average` pricing. On each product's options page (`/dashboard/products/{id}/options`), check "Pode ser meio a meio" and republish the storefront. Static `/c/{slug}` menus stay unchanged for menus without the mark.
- **Rollback**: migration `20261226000042_scheduled_orders_and_halves.sql` is expand-only (`ignore_missing = true`). Snapshot JSON fields use `#[serde(default, skip_serializing_if = ...)]` with no `deny_unknown_fields`, so rolling back the binary leaves existing snapshots decodable and preserves legacy snapshot hashes.
- **Rolling back to a release older than ADR-026 after stores have enabled scheduling or half-and-half**:
  1. Before switching the binary, list open scheduled orders whose slot is still in the future:

     ```sql
     SELECT e.slug, o.order_number, o.state, o.fulfillment, s.scheduled_for
     FROM scheduled_orders s
     INNER JOIN orders o
       ON o.establishment_id = s.establishment_id AND o.id = s.order_id
     INNER JOIN establishments e
       ON e.id = s.establishment_id
     WHERE o.state IN ('placed', 'accepted', 'preparing')
       AND s.scheduled_for > strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
     ORDER BY s.scheduled_for ASC;
     ```

  2. Warn those stores that the previous release ignores `kitchen_ticket_releases` and `scheduled_orders`, so those orders appear immediately on active kitchen boards and in the order center without a scheduled time (and accepting a waiting scheduled order promises `now + prep + eta`).
  3. After switching the symlink and restarting the service, run `republish-all` with the previous binary so published store pages revert to the old scripts and catalog JSON.
  4. Republishing does not clear carts saved in visitors' `localStorage`. The previous checkout sends `cart.lines` unchanged without rejecting the unknown `half` field, so any half-and-half line still in a customer's cart is charged and prepared as the whole first product.

## Order ratings, coupon rules, loyalty tiers and birthday bonus (ADR-028)

- **Storefront rating average refresh**: runs on publish, when toggling "Mostrar a nota na loja" in `/dashboard/delivery/settings`, and in a bounded daily batch (`refresh_storefront_ratings_batch`, limit 100, every 24 hourly maintenance ticks) without creating a new `catalog_snapshots` version or repricing open carts.
- **Birthday bonus sweep**: runs hourly inside the commerce worker (`grant_due_birthdays`) with a 7-day catch-up window, Feb 29 → Feb 28 mapping in non-leap years, and a 30-day cooldown after `loyalty_birthdays.updated_at`.
- **Rollback**: migration `20261227000044_ratings_coupons_loyalty_growth.sql` is expand-only (`ignore_missing = true`). Coupons with rules keep `coupons.is_active = 0`, so rolling back to an older binary fails closed instead of applying unrestricted discounts. Bonus ledger rows use existing `order_credit` with `NULL` `source_event_id` and `source_order_id`. Refunds processed by the previous binary reverse only the main order credit and leave the separate tier bonus entry intact; the owner can reverse that entry manually on the wallet page. Trigger `growth_erase_customer_data` keeps working during rollback.

## Customer referral bonuses and full data export (ADR-034)

- **Storage and backups**: full establishment exports are written to `DATA_DIR/data-exports` (mode `0600`) and kept for 7 days. Do not add `data-exports` to `compose.yaml` volumes or `scripts/backup.sh`; if a container is recreated or a backup is restored, download links whose files are missing prompt the owner to generate a new export.
- **Worker and sweep**: `data_export::worker::run` polls every 10 s (one job at a time). Before each claim it queues again any job left in `running` (restart, or a result that could not be saved), up to 3 attempts, so no restart is needed; a failed or recovered job waits 30 s before its next attempt; shutdown aborts and awaits it before closing SQLite. The hourly maintenance loop runs `data_export::sweep` to expire overdue jobs, delete files for `expired`/`discarded`/`failed` jobs, and clean orphan files older than 1 hour. A file that cannot be removed is logged (`Data export file not removed`) with the job and establishment ids, and tried again in the next hour.
- **`Data export failed` in the log**: read `cause`. `io StorageFull` means that the disk of `DATA_DIR` is full: free space, then ask the owner to generate the file again (a failed job does not count in the daily limit). `io PermissionDenied` means that `DATA_DIR/data-exports` or a folder inside it belongs to another user, usually after a restore or copy as root: give it back to the user of the service. `sqlite code …` points to the database: check its integrity and free space.
- **Rollback**: migration `20261227000050_referrals_and_data_export.sql` is expand-only. Under an older binary, referral entries stay valid in wallet balances, count as normal points in the tier window, display raw reason `referral_bonus`, are not reversed on refunds, and leave pending invitations open (later closed as `not_first` after upgrading again). Trigger `referral_and_export_erase_customer_data` keeps working. Because an older binary does not sweep expired export files, remove `DATA_DIR/data-exports` manually if rolling back permanently so expired personal data is not kept on disk.

## Phone Web Push VAPID key (ADR-035)

1. Generate the private key as root, because `/etc/qrcardapio` belongs to root, and give the file to the service user. The command creates mode `0600`, which `chown` keeps, and refuses to overwrite an existing file. The last command prints nothing and exits with `0` when the service can read the key:

   ```bash
   sudo /opt/qrcardapio/current/bin/qrcardapio push generate-key --output /etc/qrcardapio/vapid.der
   sudo chown qrcardapio:qrcardapio /etc/qrcardapio/vapid.der
   sudo -u qrcardapio test -r /etc/qrcardapio/vapid.der
   ```

2. Record only the printed `path=` and `public_key=` in your deployment notes and keep an encrypted offline backup of `/etc/qrcardapio/vapid.der`. Generating a new key invalidates every existing browser subscription until users re-enable alerts.
3. Configure both environment variables and restart the server:

   ```bash
   COMMERCE_VAPID_PRIVATE_KEY_FILE=/etc/qrcardapio/vapid.der
   COMMERCE_VAPID_CONTACT=https://qrcardapio.com.br
   ```

   The contact goes to the push services of Google, Apple and Mozilla with every notice. Use an `https:` address of the site or a `mailto:` address that receives mail; the domain has no mail server.

4. Published storefronts need one `republish-all` with the new release to receive the updated `sw.js` and tracking block. The automatic deploy runs it after each release. After a manual deploy, run `/opt/qrcardapio/current/bin/qrcardapio republish-all` as the service user with the variables of `/etc/qrcardapio/server.env`.
5. **Rollback**: migration `20261227000051_notifications.sql` is expand-only. The previous binary ignores all `notification_*` tables while keeping `commerce_push_*` active for legacy owner/manager new-order alerts.
6. **Production**: the key exists since 2026-12-28 (public key `BMXxOm4IykoQW5a2SyCRnCyQOzedW-U2K_alaKtWLnW9GxoH_AtBitzI4isdFzHBXKrav-0Gqphm3cu_sASLx40`), and the previous settings are in `/etc/qrcardapio/server.env.bak-20261228-vapid`. Delivery to a real phone is still to be confirmed.
