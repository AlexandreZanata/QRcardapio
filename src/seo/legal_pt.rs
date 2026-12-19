use super::{LegalContent, LegalPageId, LegalSection};

pub fn get(id: LegalPageId) -> &'static LegalContent {
    match id {
        LegalPageId::Terms => &TERMS,
        LegalPageId::Privacy => &PRIVACY,
    }
}

const TERMS: LegalContent = LegalContent {
    id: LegalPageId::Terms,
    title: "Termos de Uso do QR Cardápio",
    meta_title: "Termos de Uso do QR Cardápio e Assinatura | QR Cardápio",
    meta_description: "Leia os termos de uso do QR Cardápio: assinatura do QR Menu, pagamento via Stripe, cancelamento, direito de arrependimento e responsabilidades do estabelecimento.",
    updated_label: "Última atualização: 18 de dezembro de 2026",
    intro: "Estes Termos de Uso regem o acesso ao site e à plataforma QR Cardápio, incluindo a contratação da assinatura do módulo QR Menu. Ao criar uma conta ou usar o serviço, você concorda com as condições abaixo.",
    sections: &[
        LegalSection {
            heading: "1. Quem oferece o serviço",
            paragraphs: &[
                "O QR Cardápio é um serviço da Zaflas, uma empresa brasileira. As cobranças feitas no cartão aparecem na fatura como ZAFLAS.",
                "O serviço permite que estabelecimentos de alimentação criem, publiquem e atualizem cardápios digitais acessados por QR Code.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "2. Conta e responsabilidades do estabelecimento",
            paragraphs: &[
                "Ao criar uma conta, você declara ter autorização para representar o estabelecimento cadastrado. Você é responsável por manter suas credenciais de acesso em sigilo e por todas as atividades realizadas na conta.",
                "O estabelecimento é responsável pelo conteúdo que publica, incluindo preços, descrições, informações sobre alergênicos e fotos, e deve garantir que esses dados sejam verdadeiros, completos e estejam em conformidade com a legislação aplicável.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "3. Assinatura, renovação e preços",
            paragraphs: &[
                "A assinatura do QR Menu é renovada automaticamente a cada ciclo escolhido na contratação: mensal, semestral ou anual.",
                "Os preços vigentes são exibidos na página de planos antes da compra. O preço contratado é mantido durante o ciclo pago.",
            ],
            bullets: &[
                "Ciclo mensal, semestral ou anual definido no momento da compra.",
                "Os valores atuais ficam visíveis na página de planos antes da contratação.",
                "O valor contratado não muda durante o período já pago.",
            ],
        },
        LegalSection {
            heading: "4. Pagamentos pela Stripe",
            paragraphs: &[
                "Os pagamentos são processados pela Stripe. Os dados do cartão são enviados diretamente à Stripe e nunca chegam aos servidores do QR Cardápio; recebemos apenas identificadores de pagamento e o status da transação.",
                "As cobranças no cartão aparecem na fatura como ZAFLAS.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "5. Cancelamento",
            paragraphs: &[
                "Você pode cancelar a assinatura a qualquer momento pelo painel, em Assinatura → Gerenciar assinatura. Esse caminho abre o portal seguro da Stripe.",
                "Após o cancelamento, o acesso continua disponível até o fim do período já pago. Não há taxa de cancelamento.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "6. Direito de arrependimento",
            paragraphs: &[
                "Nos termos do artigo 49 do Código de Defesa do Consumidor, você pode desistir da primeira compra em até 7 dias após a contratação e solicitar o reembolso integral.",
                "O reembolso integral pode ser solicitado pelo canal de suporte indicado no recibo de pagamento da Stripe.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "7. Falha de pagamento",
            paragraphs: &[
                "Quando uma cobrança falha, a Stripe realiza novas tentativas de cobrança. Enquanto a assinatura estiver pendente de pagamento, novas publicações de cardápio ficam bloqueadas.",
                "Cardápios já publicados permanecem no ar.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "8. Contato",
            paragraphs: &[
                "Para dúvidas sobre a assinatura, cancelamento, reembolso ou estes termos, use o endereço de suporte exibido no recibo de pagamento enviado pela Stripe.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "9. Atualizações destes termos",
            paragraphs: &[
                "Estes termos podem ser atualizados para refletir mudanças no serviço ou na legislação. A data de última atualização aparece no início desta página.",
            ],
            bullets: &[],
        },
    ],
};

const PRIVACY: LegalContent = LegalContent {
    id: LegalPageId::Privacy,
    title: "Política de Privacidade do QR Cardápio",
    meta_title: "Política de Privacidade e LGPD do QR Cardápio | QR Cardápio",
    meta_description: "Saiba como o QR Cardápio trata dados pessoais conforme a LGPD: conta, cookies necessários, pagamentos via Stripe, compartilhamento e direitos do titular.",
    updated_label: "Última atualização: 18 de dezembro de 2026",
    intro: "Esta Política de Privacidade explica como o QR Cardápio, serviço da Zaflas, trata dados pessoais em conformidade com a Lei Geral de Proteção de Dados (LGPD).",
    sections: &[
        LegalSection {
            heading: "1. Quem somos e escopo",
            paragraphs: &[
                "O QR Cardápio é um serviço da Zaflas, uma empresa brasileira. Para as finalidades desta política, a Zaflas atua como controladora dos dados pessoais coletados na plataforma, exceto nos casos de módulos de pedidos descritos abaixo.",
                "Quando um estabelecimento utiliza módulos de pedidos, o estabelecimento é o controlador dos dados pessoais de seus clientes e a Zaflas atua como operadora.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "2. Dados coletados",
            paragraphs: &[
                "Coletamos apenas os dados necessários para operar a conta e publicar o cardápio:",
            ],
            bullets: &[
                "Dados da conta: nome, e-mail, senha armazenada somente como hash Argon2id e, quando opcionalmente escolhido, login com o Google.",
                "Dados do estabelecimento e do cardápio: informações cadastradas pelo proprietário, incluindo categorias, produtos, preços, descrições e fotos, que se tornam públicas após a publicação do cardápio.",
                "Identificadores de cobrança da Stripe: o QR Cardápio recebe apenas identificadores de pagamento e status da transação, nunca os dados do cartão.",
                "Logs técnicos: endereço IP utilizado para segurança e limitação de taxa de requisições.",
            ],
        },
        LegalSection {
            heading: "3. Cookies",
            paragraphs: &[
                "Usamos apenas cookies estritamente necessários para o funcionamento do serviço: sessão, proteção CSRF e preferência de idioma.",
                "Não utilizamos cookies de publicidade nem de rastreamento.",
                "Cardápios públicos não definem cookies e não coletam dados pessoais dos visitantes que consultam o menu pelo QR Code.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "4. Finalidades e bases legais",
            paragraphs: &[
                "Tratamos dados pessoais com base nas seguintes finalidades e bases legais previstas na LGPD:",
            ],
            bullets: &[
                "Execução de contrato: criar e manter a conta, operar o cardápio, processar a assinatura e prestar suporte.",
                "Obrigação legal: manter registros financeiros e fiscais exigidos pela legislação.",
                "Legítimo interesse: proteger a segurança da plataforma e das contas, prevenir abusos e aplicar limites de taxa.",
            ],
        },
        LegalSection {
            heading: "5. Pagamentos",
            paragraphs: &[
                "Os pagamentos da assinatura são processados pela Stripe. Os dados do cartão nunca chegam aos servidores do QR Cardápio; recebemos apenas identificadores de pagamento e o status da transação. As cobranças aparecem na fatura do cartão como ZAFLAS.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "6. Compartilhamento e operadores",
            paragraphs: &[
                "Compartilhamos dados somente com prestadores necessários à prestação do serviço, que atuam como operadores:",
            ],
            bullets: &[
                "Stripe: processamento de pagamentos e cobranças da assinatura.",
                "Provedores de hospedagem e CDN (Cloudflare): hospedagem e entrega da aplicação e das páginas públicas.",
                "Google: somente quando o usuário opta por entrar com o Google.",
            ],
        },
        LegalSection {
            heading: "7. Transferências internacionais",
            paragraphs: &[
                "Transferências internacionais de dados podem ocorrer em razão dos provedores de pagamento, hospedagem, CDN e login indicados acima, quando necessário para a operação do serviço.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "8. Direitos do titular",
            paragraphs: &[
                "Nos termos da LGPD, você pode solicitar a qualquer momento os direitos abaixo. Para exercê-los, entre em contato pelo canal de suporte indicado no recibo de pagamento da Stripe.",
            ],
            bullets: &[
                "Acesso aos dados pessoais que mantemos sobre você.",
                "Correção de dados incompletos, inexatos ou desatualizados.",
                "Exclusão dos dados, observadas as obrigações legais de retenção.",
                "Portabilidade dos dados, nos termos da legislação aplicável.",
                "Informações sobre o compartilhamento de dados com terceiros.",
            ],
        },
        LegalSection {
            heading: "9. Retenção e contato",
            paragraphs: &[
                "Os dados são mantidos enquanto a conta estiver ativa. Após o encerramento, podem ser conservados pelo prazo necessário ao cumprimento de obrigações legais, em especial os registros financeiros.",
                "Para dúvidas sobre privacidade ou para exercer seus direitos, use o endereço de suporte exibido no recibo de pagamento enviado pela Stripe.",
            ],
            bullets: &[],
        },
    ],
};
