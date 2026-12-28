//! What the card says to who invites, what it sends to the friend, and the list of the panel.

use sqlx::AssertSqlSafe;

use super::*;

/// The text that the phone sends to the friend when the button of the card is used.
fn shared_text(card: &str) -> &str {
    let (_, rest) = card.split_once("data-share-text=\"").unwrap();
    rest.split_once('"').unwrap().0
}

#[tokio::test]
async fn the_card_speaks_to_the_inviter_and_the_shared_text_to_the_friend() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "ref-share", 0).await;
    grant_preview(&h, &shop).await;
    let owner = &shop.owner.account.id;
    grant_loyalty(&h.pool, &shop.id, owner, "+30 day").await;
    setup_program(&h.pool, &shop.id, owner, 1, 27, 13, 3_000, 5).await;
    let app = preview_router(&h).await;
    shop.publish(&app).await;
    let customer = create_customer(&h.pool, &shop.id, "Ana", "+5511955550001").await;
    let wallet = ledger::enroll_wallet(&h.pool, &shop.id, &customer, true)
        .await
        .unwrap();
    let link = card_app::create_card_link(&h.pool, &shop.id, &wallet.id, owner)
        .await
        .unwrap();
    let card = async |referrer: i64, referred: i64, min: i64, limit: i64, lang: &str| {
        referral_app::save_settings(&h.pool, &shop.id, referrer, referred, min, limit)
            .await
            .unwrap();
        let path = format!("/f/{}?lang={lang}", link.raw_token);
        let response = get_public(&app, &path, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        body(response).await
    };

    for (lang, minimum, opt_in, limit) in [
        (
            "pt-BR",
            "R$ 30,00",
            "participe do programa de pontos",
            "Você ganha pontos por até 5 indicações por mês.",
        ),
        (
            "en",
            "R$ 30.00",
            "join the points program",
            "You earn points for up to 5 referrals per month.",
        ),
        (
            "es",
            "R$ 30,00",
            "únete al programa de puntos",
            "Ganas puntos por hasta 5 invitaciones por mes.",
        ),
    ] {
        let page = card(27, 13, 3_000, 5, lang).await;
        let shared = shared_text(&page);
        assert!(
            shared.contains("13 pts") && !shared.contains("27"),
            "{shared}"
        );
        assert!(
            shared.contains(minimum) && shared.contains(opt_in),
            "{shared}"
        );
        assert!(shared.contains("Commercial Test"), "{shared}");
        assert!(page.contains(limit), "{lang}");
    }

    // No minimum. One invitation a month is said in the singular.
    let page = card(27, 13, 0, 1, "pt-BR").await;
    assert!(!shared_text(&page).contains("R$"));
    assert!(page.contains("Você ganha pontos por até 1 indicação por mês."));

    // Only the inviter earns: the friend is promised nothing.
    let page = card(27, 0, 0, 5, "pt-BR").await;
    let shared = shared_text(&page);
    assert!(
        !shared.contains("pts") && !shared.contains("ganh"),
        "{shared}"
    );

    // Only the friend earns: there is no limit to speak of.
    let page = card(0, 13, 0, 5, "pt-BR").await;
    assert!(shared_text(&page).contains("13 pts"));
    assert!(!page.contains("Você ganha pontos por até"));
}

#[tokio::test]
async fn the_list_explains_itself_with_and_without_invitations() {
    let h = harness(false).await;
    let shop = Shop::create(&h, "ref-list", 0).await;
    let owner = &shop.owner.account.id;
    grant_loyalty(&h.pool, &shop.id, owner, "+30 day").await;
    setup_program(&h.pool, &shop.id, owner, 0, 20, 10, 0, 5).await;
    let path = "/dashboard/loyalty/referrals";

    // The bonus is on, so the empty list does not ask to turn it on.
    let empty = body(get(&h.app, &shop.owner, path).await).await;
    assert!(empty.contains("Com o bônus ativo e a loja online publicada"));
    assert!(!empty.contains("Ative o bônus"));

    let referrer = create_customer(&h.pool, &shop.id, "Ana", "+5511955550001").await;
    let wallet = ledger::enroll_wallet(&h.pool, &shop.id, &referrer, true)
        .await
        .unwrap();
    let code = referral_app::ensure_code_for_card(&h.pool, &shop.id, &wallet.id)
        .await
        .unwrap();
    let friend = create_customer(&h.pool, &shop.id, "Beto", "+5511955550002").await;
    let now = Utc::now();
    let at = now.to_rfc3339();
    let order = insert_order(&h.pool, &shop.id, &friend, "placed", 5_000, 0, 0, &at).await;
    attach(&h.pool, &shop.id, &friend, &order, Some(&code), now).await;

    let list = body(get(&h.app, &shop.owner, path).await).await;
    assert!(list.contains("Aguardando 1º pedido ser concluído e pago"));
    assert!(list.contains("Aguardando: 1 · Premiadas: 0 · Encerradas: 0"));
    // The totals follow a language change without reload.
    let (_, totals) = list
        .split_once("data-i18n=\"loyalty.referral.totals\" data-i18n-args=\"")
        .unwrap();
    let args = totals.split_once('"').unwrap().0.replace("&#34;", "\"");
    let args: serde_json::Value = serde_json::from_str(&args).unwrap();
    assert_eq!(args, json!({ "pending": 1, "rewarded": 0, "closed": 0 }));
    // On a phone each row is a card, and every value has its label.
    for column in [
        "date",
        "referrer",
        "referred",
        "state",
        "points_referrer",
        "points_referred",
    ] {
        let label =
            format!("class=\"mobile-table-label\" data-i18n=\"loyalty.referral.col_{column}\"");
        assert_eq!(list.matches(&label).count(), 1, "{column}");
    }
    // The page title is not repeated as the title of its only card.
    assert_eq!(list.matches("Indicações do programa</h").count(), 1);
    assert!(list.contains("Lista de indicações</h2>"));

    // One invitation more than a page holds. The name of the pager follows a language change too.
    let numbers =
        "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 50)";
    for insert in [
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         SELECT 'c' || n, ?1, 'Amigo ' || n, '+55119000010' || (10 + n), ?2, ?2 FROM seq
         WHERE ?3 IS NOT NULL",
        "INSERT INTO loyalty_wallets (
            id, establishment_id, customer_id, consent_recorded_at, opened_at)
         SELECT 'w' || n, ?1, 'c' || n, ?2, ?2 FROM seq WHERE ?3 IS NOT NULL",
        "INSERT INTO loyalty_referrals (
            id, establishment_id, referrer_wallet_id, referred_wallet_id, state,
            referrer_points, referred_points, min_order_centavos, created_at)
         SELECT 'r' || n, ?1, ?3, 'w' || n, 'pending', 20, 10, 0, ?2 FROM seq",
    ] {
        sqlx::query(AssertSqlSafe(format!("{numbers} {insert}")))
            .bind(&shop.id)
            .bind(&at)
            .bind(&wallet.id)
            .execute(&h.pool)
            .await
            .unwrap();
    }
    let long = body(get(&h.app, &shop.owner, path).await).await;
    assert!(long.contains("Aguardando: 51 · Premiadas: 0 · Encerradas: 0"));
    let (_, pager) = long.split_once("<nav class=\"inline-actions").unwrap();
    let pager = pager.split_once('>').unwrap().0;
    assert!(pager.contains("data-i18n-aria=\"loyalty.referral.table_heading\""));
}
