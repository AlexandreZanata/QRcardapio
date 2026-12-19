use super::{LegalContent, LegalPageId, LegalSection};

pub fn get(id: LegalPageId) -> &'static LegalContent {
    match id {
        LegalPageId::Terms => &TERMS,
        LegalPageId::Privacy => &PRIVACY,
    }
}

const TERMS: LegalContent = LegalContent {
    id: LegalPageId::Terms,
    title: "QR Cardápio Terms of Use",
    meta_title: "QR Cardápio Terms of Use and Subscription | QR Cardápio",
    meta_description: "Read the QR Cardápio terms of use: QR Menu subscription, Stripe payments, cancellation, right of withdrawal and responsibilities of the establishment.",
    updated_label: "Last updated: 18 December 2026",
    intro: "These Terms of Use govern access to the QR Cardápio website and platform, including the QR Menu subscription. By creating an account or using the service, you agree to the conditions below.",
    sections: &[
        LegalSection {
            heading: "1. Who provides the service",
            paragraphs: &[
                "QR Cardápio is a service of Zaflas, a Brazilian company. Card charges appear on statements as ZAFLAS.",
                "The service allows food establishments to create, publish and update digital menus accessed through a QR Code.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "2. Account and establishment responsibilities",
            paragraphs: &[
                "By creating an account, you represent that you are authorized to act for the registered establishment. You are responsible for keeping your login credentials confidential and for all activity on the account.",
                "The establishment is responsible for the content it publishes, including prices, descriptions, allergen information and photos, and must ensure that this information is accurate, complete and compliant with applicable law.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "3. Subscription, renewal and prices",
            paragraphs: &[
                "The QR Menu subscription renews automatically every cycle chosen at purchase: monthly, semiannual or annual.",
                "Current prices are shown on the plans page before purchase. The contracted price is kept for the paid cycle.",
            ],
            bullets: &[
                "The monthly, semiannual or annual cycle is chosen at purchase.",
                "Current prices are shown on the plans page before subscribing.",
                "The contracted price does not change during the period already paid.",
            ],
        },
        LegalSection {
            heading: "4. Payment through Stripe",
            paragraphs: &[
                "Payments are processed by Stripe. Card data is sent directly to Stripe and never reaches QR Cardápio servers; we receive only payment identifiers and transaction status.",
                "Card charges appear on statements as ZAFLAS.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "5. Cancellation",
            paragraphs: &[
                "You may cancel the subscription at any time from the dashboard under Subscription → Manage subscription. This path opens Stripe's secure portal.",
                "After cancellation, access continues until the end of the paid period. There is no cancellation fee.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "6. Right of withdrawal",
            paragraphs: &[
                "Under article 49 of the Brazilian Consumer Defense Code, you may withdraw from the first purchase within 7 days of subscribing and request a full refund.",
                "A full refund may be requested through the support channel shown on the Stripe payment receipt.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "7. Failed payment",
            paragraphs: &[
                "When a charge fails, Stripe retries the payment. While the subscription remains unpaid, new menu publications are blocked.",
                "Menus already published stay online.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "8. Contact",
            paragraphs: &[
                "For questions about the subscription, cancellation, refunds or these terms, use the support email shown on the payment receipt sent by Stripe.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "9. Updates to these terms",
            paragraphs: &[
                "These terms may be updated to reflect changes to the service or to applicable law. The last updated date appears at the top of this page.",
            ],
            bullets: &[],
        },
    ],
};

const PRIVACY: LegalContent = LegalContent {
    id: LegalPageId::Privacy,
    title: "QR Cardápio Privacy Policy",
    meta_title: "Privacy Policy and LGPD Data Protection | QR Cardápio",
    meta_description: "Learn how QR Cardápio processes personal data under the LGPD: account, essential cookies, Stripe payments, data sharing and data subject rights.",
    updated_label: "Last updated: 18 December 2026",
    intro: "This Privacy Policy explains how QR Cardápio, a service of Zaflas, processes personal data in accordance with the Brazilian General Data Protection Law (LGPD).",
    sections: &[
        LegalSection {
            heading: "1. Who we are and scope",
            paragraphs: &[
                "QR Cardápio is a service of Zaflas, a Brazilian company. For the purposes of this policy, Zaflas acts as the controller of personal data collected on the platform, except in the ordering module cases described below.",
                "When an establishment uses ordering modules, the establishment is the controller of its customers' personal data and Zaflas acts as a processor.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "2. Data we collect",
            paragraphs: &[
                "We collect only the data needed to operate the account and publish the menu:",
            ],
            bullets: &[
                "Account data: name, email, password stored only as an Argon2id hash and, when optionally chosen, Google sign-in.",
                "Establishment and menu data: information entered by the owner, including categories, products, prices, descriptions and photos, which becomes public once the menu is published.",
                "Billing identifiers from Stripe: QR Cardápio receives only payment identifiers and transaction status, never card data.",
                "Technical logs: IP address used for security and rate limiting.",
            ],
        },
        LegalSection {
            heading: "3. Cookies",
            paragraphs: &[
                "We use only cookies strictly necessary for the service to work: session, CSRF protection and language preference.",
                "We do not use advertising or tracking cookies.",
                "Public menus set no cookies and collect no personal data from visitors viewing the menu through the QR Code.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "4. Purposes and legal bases",
            paragraphs: &[
                "We process personal data for the following purposes and legal bases under the LGPD:",
            ],
            bullets: &[
                "Performance of a contract: creating and maintaining the account, operating the menu, processing the subscription and providing support.",
                "Legal obligation: keeping financial and tax records required by law.",
                "Legitimate interest: protecting platform and account security, preventing abuse and applying rate limits.",
            ],
        },
        LegalSection {
            heading: "5. Payments",
            paragraphs: &[
                "Subscription payments are processed by Stripe. Card data never reaches QR Cardápio servers; we receive only payment identifiers and transaction status. Charges appear on card statements as ZAFLAS.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "6. Sharing and processors",
            paragraphs: &[
                "We share data only with providers necessary to deliver the service, which act as processors:",
            ],
            bullets: &[
                "Stripe: payment processing and subscription charges.",
                "Hosting and CDN providers (Cloudflare): hosting and delivery of the application and public pages.",
                "Google: only when the user chooses to sign in with Google.",
            ],
        },
        LegalSection {
            heading: "7. International transfers",
            paragraphs: &[
                "International data transfers may occur through the payment, hosting, CDN and sign-in providers listed above, when necessary to operate the service.",
            ],
            bullets: &[],
        },
        LegalSection {
            heading: "8. Data subject rights",
            paragraphs: &[
                "Under the LGPD, you may request the rights below at any time. To exercise them, contact us through the support channel shown on the Stripe payment receipt.",
            ],
            bullets: &[
                "Access to the personal data we hold about you.",
                "Correction of incomplete, inaccurate or outdated data.",
                "Deletion of data, subject to legal retention obligations.",
                "Portability of data, as provided by applicable law.",
                "Information about data sharing with third parties.",
            ],
        },
        LegalSection {
            heading: "9. Retention and contact",
            paragraphs: &[
                "Data is kept while the account is active. After the account is closed, it may be retained for as long as required to comply with legal obligations, especially financial records.",
                "For privacy questions or to exercise your rights, use the support email shown on the payment receipt sent by Stripe.",
            ],
            bullets: &[],
        },
    ],
};
