# Programa de Afiliados

Arquitetura modular, regras financeiras e proteções de lógica de negócio do programa de afiliados do **QR Cardápio**.

## 1. Visão Geral

Qualquer conta autenticada no QR Cardápio — **mesmo sem estabelecimento cadastrado** — pode ativar seu perfil de afiliado em `/dashboard/affiliate` (quando a autoativação está habilitada) ou ser cadastrada manualmente pelo administrador em `/admin/affiliates`.

Cada afiliado recebe um link exclusivo (`https://qrcardapio.com.br/r/{codigo}` ou `/?ref={codigo}`), uma **cota mensal configurável individualmente pelo administrador** (valor fixo em `R$/mês` ou percentual `%` da assinatura) e acompanha cliques, indicações, extrato de comissões e histórico de repasses via PIX.

## 2. Estrutura Modular (Anti-King-File)

| Camada | Módulos | Responsabilidade |
|---|---|---|
| Domain | `src/domain/affiliate.rs`, `src/domain/affiliate_math.rs` | Enums, validação de códigos/chaves PIX, aritmética 100% inteira (centavos e basis points), parcelamento mensal, canonicalização anti-autoindicação e mascaramento LGPD de e-mail. |
| Infrastructure | `src/infrastructure/database/queries/{affiliates,affiliate_referrals,affiliate_attributions,affiliate_ledger,affiliate_payouts}.rs` | Persistência SQLite, sincronização idempotente dentro da transação de cobrança Asaas e baixa atômica de repasses via `BEGIN IMMEDIATE`. |
| Application | `src/application/{affiliates,affiliate_attribution,affiliate_operations}.rs`, hooks em `application/{billing,establishments}.rs` | Regras globais, autoativação, cadastro/edição admin, captura de cliques, atribuição imutável (cookie, código digitado ou vínculo manual), desqualificação e liquidação de PIX. |
| HTTP & Rendering | `src/http/handlers/{affiliates,admin_affiliates,admin_affiliate_detail,auth}.rs`, `src/rendering/affiliates.rs` | Captura `/r/{code}` e `/?ref=`, campo opcional "Código de indicação" em `/register`, portal `/dashboard/affiliate`, painel `/admin/affiliates` e detalhe `/admin/affiliates/{id}` (com vínculo manual). |
| Templates & CSS | `templates/dashboard/{affiliate,admin_affiliates,admin_affiliate_detail}.html`, `static/css/affiliates.css` | SSR Askama com CSP estrita (zero inline JS/CSS) e 100% de paridade i18n em `pt-BR`, `en` e `es`. |

## 3. Regras de Negócio e Proteções Contra Falhas Financeiras

1. **Aritmética inteira estrita (zero floats)**:
   - Cotas fixas armazenadas em centavos (`0..=MONTHLY_PRICE_CENTAVOS`) e percentuais em basis points (`0..=10000`, onde `2000 = 20%`).
   - Toda comissão é estritamente limitada ao valor líquido efetivamente pago (`commission_centavos <= confirmed_centavos`).
2. **Liberação mês a mês em ciclos multi-mês (`1`, `6`, `12` meses)**:
   - Plano mensal gera 1 parcela; semestral gera 6 parcelas mensais; anual gera 12 parcelas mensais, com distribuição exata de resto de centavos (soma das parcelas sempre igual ao total exato).
   - Cada parcela possui `available_on = add_months_floor(due_date, idx - 1) + hold_days` (padrão `15` dias contra arrependimento CDC/chargeback). A disponibilidade é avaliada deterministicamente por `available_on <= today` (fuso UTC-3 de cobrança), sem depender de cron.
3. **Snapshot imutável de cota**:
   - Alterar a cota mensal de um afiliado no painel admin afeta **apenas pagamentos futuros**. Lançamentos já gravados preservam `snapshot_commission_type` e `snapshot_commission_value`.
4. **Estorno, chargeback, exclusão e compensação (clawback)**:
   - Sincronizado **dentro da mesma transação `BEGIN IMMEDIATE`** do webhook Asaas (`application::billing::process_webhook`).
   - Parcelas ainda não pagas (`pending`/`available`) passam atomicamente para `voided`.
   - Parcelas já pagas em um repasse anterior (`paid`) geram um lançamento negativo idempotente (`entry_kind = 'clawback'`, `commission_centavos = -valor`) abatido automaticamente dos próximos repasses. Repasses com saldo líquido `<= 0` são bloqueados.
   - Disputa de chargeback vencida posteriormente (`PAYMENT_RECEIVED` mais recente) restaura parcelas anuladas de indicações ainda elegíveis.
5. **Webhooks fora de ordem, duplicados e liquidação D+30**:
   - `UNIQUE (environment, payment_id, installment_index, entry_kind)` impede duplicação entre `PAYMENT_CONFIRMED` e `PAYMENT_RECEIVED`.
   - `sync_subscription_commissions` roda tanto em `Change::Payment` quanto ao vincular checkout em `Change::Subscription` e em `reconcile_subscription`, cobrindo webhooks fora de ordem.
   - `affiliate_evaluated_payments` registra pagamentos já avaliados na primeira confirmação válida, impedindo que um `PAYMENT_RECEIVED` 30 dias depois conceda comissão retroativa a um pagamento originalmente inelegível (ex.: afiliado revogado no dia da compra).
   - Pagamentos com valor divergente de `billing_checkouts.price_centavos` não geram comissão (mesma regra de `billing_coverage`).
6. **Prevenção de autoindicação e sequestro de atribuição**:
   - Atribuição gravada uma única vez com `UNIQUE (referred_account_id)`: na criação da conta (`/register` ou primeiro cadastro via Google OAuth) ou, depois, pelo vínculo manual do administrador (seção 10). Contas já atribuídas nunca são reatribuídas.
   - Bloqueia autoindicação por `account_id`, por identidade canônica de e-mail (`+alias` e pontos/equivalência `gmail.com`/`googlemail.com`) e novamente no webhook verificando `establishment_members`.
   - Links com `?ref=` redirecionam com `302` e `Cache-Control: no-store` para a URL canônica limpa, protegendo SEO e evitando cache de `Set-Cookie`. `/r/` está bloqueado em `robots.txt` e rejeita redirecionamentos abertos.
7. **Ciclo de vida de status (`active`, `paused`, `revoked`)**:
   - `paused`: bloqueia novos cliques/indicações, mantendo renovações de indicados antigos.
   - `revoked`: bloqueia novas indicações e interrompe novas comissões em renovações, preservando o histórico para auditoria.
8. **Isolamento de ambiente, privacidade LGPD e segurança**:
   - Comissões e repasses são isolados por `environment` (`sandbox` vs `production`).
   - O portal do afiliado mascara e-mails dos indicados (`ma***@dominio.com`); o painel admin exibe o e-mail completo e permite desqualificar indicações fraudulentas.
   - Todas as rotas `/admin/affiliates*` exigem `AdminContext`, confirmação explícita de baixa PIX e verificação `_csrf` em tempo constante.

## 9. Modelo modular (Commercial Engine)

- A base de cálculo é a receita SaaS **elegível** confirmada: `commercial_contracts.affiliate_eligible_centavos` (soma das linhas com `affiliate_eligible`), limitada ao valor confirmado. Contratos legados e o QR Menu são 100% elegíveis, portanto as comissões existentes não mudam. Complementos com custo repassado (por exemplo, domínio personalizado) não são elegíveis.
- A cota fixa continua por estabelecimento e por mês: como existe uma única assinatura consolidada por estabelecimento, ela nunca é multiplicada pela quantidade de módulos. O teto da cota fixa é o preço mensal do módulo de entrada (`max_fixed_monthly_centavos`, vindo do catálogo).
- Nunca entram na base: vendas de alimentos, taxas de entrega, valores repassados a restaurantes, valores estornados, créditos não pagos e receitas inelegíveis.
- Regras planejadas para alterações: upgrade ou adição de módulo gera comissão sobre o novo valor elegível somente a partir do próximo pagamento confirmado; downgrade reduz a base dos pagamentos seguintes; descontos reduzem a base porque ela é o valor efetivamente pago; troca de ciclo segue o parcelamento mensal existente (`1`, `6`, `12`); pacotes contam pelo preço do pacote, não pela soma dos módulos. Contratos e lançamentos já gravados nunca são recalculados.
- Teste: `tests/commercial_engine.rs` (`affiliate_commissions_use_eligible_saas_revenue_once_per_establishment`).

## 10. Atribuição além do cookie

O cookie `qr_ref` se perde quando o dono abre o link no navegador interno do WhatsApp e se cadastra em outro navegador, ou quando se cadastra em outro aparelho. Há três origens de atribuição, auditadas em `affiliate_referral_attributions` (`source` = `link`, `code` ou `admin`; indicações anteriores à tabela não têm linha e contam como `link`):

1. **Link (`link`)**: o cookie `qr_ref` gravado por `/r/{code}` ou `?ref=`.
2. **Código digitado (`code`)**: campo opcional "Código de indicação" em `/register`, preenchido com o código do cookie quando ele existe. Aceita o código ou o link colado inteiro (`…/r/{code}`, `…?ref={code}`). Precedência (`application::affiliates::attribute_signup`): o cookie vence (último clique); o código digitado só vale sem cookie ou quando o afiliado do cookie não aceita mais indicações. As mesmas regras de `attribute_new_account` se aplicam (afiliado `active`, sem autoindicação por conta ou e-mail canônico). Códigos desconhecidos, inativos ou malformados são ignorados em silêncio: a resposta é idêntica à de um código válido, então o formulário não revela se um código existe. Código digitado não conta como clique.
   - **Cadastro via Google**: o botão "Continuar com o Google" é um link simples, fora do formulário. O script progressivo `static/js/referral-google.js` (sem script inline) acrescenta `ref=<valor digitado>` ao link enquanto o campo tem valor e o remove quando ele fica vazio. `GET /auth/google/start?ref=…` normaliza o valor com `AffiliateCode::parse_typed` (no máximo 200 caracteres brutos, o `maxlength` do campo) e guarda só o código bem formado em `google_oauth_flow_referrals`, ligado ao fluxo Google de uso único (dez minutos, apagado em cascata com `google_oauth_flows`; migração `20261219000025`). A existência do código só é verificada no callback, então a resposta do início é idêntica para código válido, desconhecido ou malformado. O início não conta clique, não grava nem sobrescreve o cookie `qr_ref` e ignora `ref` para visitante já autenticado e para os fluxos de vínculo de conta e MCP.
   - No callback, a conta recém-criada passa por `attribute_signup` com o cookie e o código do fluxo: mesma precedência e mesmas regras do formulário (o cookie vence; o código digitado vale sem cookie ou com afiliado do cookie inativo; sem autoindicação). A origem gravada é `code` quando o código digitado vence e `link` quando o cookie vence. Sem JavaScript, o código digitado vale só para o cadastro pelo formulário; para quem perdeu o link, o administrador usa o vínculo manual.
3. **Vínculo manual (`admin`)**: em `/admin/affiliates/{id}`, o administrador informa o e-mail de uma conta existente (`POST /admin/affiliates/{id}/referrals/attach`, `AdminContext` + CSRF + `confirm=yes`). Recusado, cada caso com sua chave i18n, quando:
   - o afiliado não está `active` (`error.affiliate_attach_inactive`);
   - a conta é o próprio afiliado: mesmo `account_id`, mesma identidade canônica de e-mail, ou o afiliado é membro de um estabelecimento da conta (`error.affiliate_attach_self`);
   - a conta, ou o estabelecimento dela, já tem indicação (`error.affiliate_attach_already_referred`);
   - um estabelecimento de que a conta é dona tem pagamento confirmado, mesmo que estornado depois, ou já avaliado em `affiliate_evaluated_payments` (`error.affiliate_attach_has_payments`). Comissões nunca são retroativas: só pagamentos futuros geram comissão.
   - As verificações e a gravação acontecem na mesma transação `BEGIN IMMEDIATE` (`queries::affiliate_attributions::attach_existing_account`), serializada com os webhooks de cobrança. Se a conta já é dona de um estabelecimento, `referred_establishment_id` é vinculado ao primeiro deles (mesma regra do cadastro). Quem vinculou e quando ficam em `affiliate_referral_attributions.attributed_by_account_id` e `created_at`, e o painel mostra "Vínculo manual · e-mail do admin" na lista de indicados.

## 11. Indicados pagantes

`affiliate_referrals.status` é histórico: `active` significa que a indicação já gerou comissão e não volta atrás com estorno ou cancelamento (o razão financeiro nunca é reescrito). A estatística "Indicados pagantes" (visão geral do admin, lista de afiliados, detalhe e portal do parceiro) conta indicações não desqualificadas cujo estabelecimento tem **cobertura paga hoje** no ambiente exibido, pela mesma regra de `billing_coverage` usada no acesso (`due_date <= hoje < paid_through`): `domain::affiliate::is_paying_referral` e o predicado SQL `referral_covered!` em `queries/affiliate_referrals.rs`. Um estorno total remove a cobertura na hora; um cancelamento deixa de contar quando o período pago termina. O selo da indicação segue a mesma regra: "Assinante ativo" com cobertura, "Assinatura encerrada" para quem já pagou e não tem mais cobertura, "Cadastrado" para quem nunca pagou.

Testes: `tests/affiliate_attribution.rs` (código digitado, precedência do cookie, código desconhecido, autoindicação por código, vínculo manual e cada recusa, estatística após estorno e após o fim do período), `src/http/handlers/google/tests/referral.rs` (código digitado antes do Google: link colado, sem cookie, cookie vencendo, afiliado do cookie pausado, código desconhecido, malformado ou longo com resposta idêntica, autoindicação, visitante autenticado) e `tests/affiliate_stripe_e2e.rs` (jornada completa pelos Payment Links da Stripe, com a estatística antes e depois do estorno).
