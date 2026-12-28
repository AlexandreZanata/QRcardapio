//! Which order settles an invitation, who is paid and what the state says.

use super::*;

pub(super) struct Scene {
    pub(super) h: support::Harness,
    pub(super) shop: Shop,
    pub(super) code: String,
    referrer: String,
    pub(super) referrer_wallet: String,
}

/// A program with these referral rules, no points per real, and one customer who invites.
pub(super) async fn scene(slug: &'static str, referrer: i64, referred: i64, limit: i64) -> Scene {
    let h = harness(false).await;
    let shop = Shop::create(&h, slug, 0).await;
    let owner = &shop.owner.account.id;
    grant_loyalty(&h.pool, &shop.id, owner, "+30 day").await;
    setup_program(&h.pool, &shop.id, owner, 0, referrer, referred, 0, limit).await;
    let customer = create_customer(&h.pool, &shop.id, "Quem Indica", "+5511900000001").await;
    let wallet = ledger::enroll_wallet(&h.pool, &shop.id, &customer, true)
        .await
        .unwrap();
    let code = referral_app::ensure_code_for_card(&h.pool, &shop.id, &wallet.id)
        .await
        .unwrap();
    Scene {
        h,
        shop,
        code,
        referrer: customer,
        referrer_wallet: wallet.id,
    }
}

impl Scene {
    pub(super) fn pool(&self) -> &sqlx::SqlitePool {
        &self.h.pool
    }

    /// A new customer whose completed and paid order came with the code, not settled yet.
    async fn friend(&self, number: i64, at: DateTime<Utc>) -> (String, String) {
        let phone = format!("+551190000010{number}");
        let customer = create_customer(self.pool(), &self.shop.id, "Amigo", &phone).await;
        let order = self.paid_order(&customer, &at.to_rfc3339()).await;
        let est = &self.shop.id;
        attach(self.pool(), est, &customer, &order, Some(&self.code), at).await;
        (customer, order)
    }

    async fn paid_order(&self, customer: &str, at: &str) -> String {
        let est = &self.shop.id;
        insert_order(self.pool(), est, customer, "completed", 5_000, 5_000, 0, at).await
    }

    async fn complete(&self, order: &str) {
        let at = Utc::now().to_rfc3339();
        run_credit(
            self.pool(),
            &event("OrderCompleted", &self.shop.id, order, &at),
        )
        .await;
    }

    /// State, order that settled it and points of each side of the only invitation of a customer.
    pub(super) async fn invitation(&self, customer: &str) -> (String, Option<String>, bool, bool) {
        sqlx::query_as(
            "SELECT r.state, r.settled_order_id,
                    r.referrer_entry_id IS NOT NULL, r.referred_entry_id IS NOT NULL
             FROM loyalty_referrals r JOIN loyalty_wallets w ON w.id = r.referred_wallet_id
             WHERE r.establishment_id = ? AND w.customer_id = ?",
        )
        .bind(&self.shop.id)
        .bind(customer)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    pub(super) async fn state(&self, customer: &str) -> String {
        self.invitation(customer).await.0
    }

    async fn list(&self) -> String {
        body(
            get(
                &self.h.app,
                &self.shop.owner,
                "/dashboard/loyalty/referrals",
            )
            .await,
        )
        .await
    }
}

/// Only the friend has points in the rules: the invitation is rewarded, and it does not use the
/// monthly limit if the owner later gives points to the inviter too.
#[tokio::test]
async fn an_invitation_that_rewards_only_the_friend_is_rewarded_and_leaves_the_limit_free() {
    let s = scene("ref-only-friend", 0, 20, 1).await;
    for number in 1..=2 {
        let (friend, order) = s.friend(number, Utc::now()).await;
        s.complete(&order).await;
        assert_eq!(
            s.invitation(&friend).await,
            ("rewarded".to_owned(), Some(order), false, true)
        );
    }
    let count = loyalty_referral_lists::count_rewarded_for_referrer(
        s.pool(),
        &s.shop.id,
        &s.referrer_wallet,
    )
    .await
    .unwrap();
    assert_eq!(count, 2, "the card counts them");

    referral_app::save_settings(s.pool(), &s.shop.id, 30, 20, 0, 1)
        .await
        .unwrap();
    let (paid, order) = s.friend(3, Utc::now()).await;
    s.complete(&order).await;
    assert_eq!(s.state(&paid).await, "rewarded");
    assert_eq!(balance(s.pool(), &s.shop.id, &s.referrer_wallet).await, 30);
    let (over, order) = s.friend(4, Utc::now()).await;
    s.complete(&order).await;
    assert_eq!(s.state(&over).await, "referred_only");
}

/// Only the inviter has points in the rules: over the limit, or with the wallet closed, nobody is
/// paid and the list says so.
#[tokio::test]
async fn an_invitation_that_pays_nobody_does_not_say_that_the_friend_was_paid() {
    let s = scene("ref-only-inviter", 20, 0, 1).await;
    let (first, order) = s.friend(1, Utc::now()).await;
    s.complete(&order).await;
    assert_eq!(
        s.invitation(&first).await,
        ("rewarded".to_owned(), Some(order), true, false)
    );
    let (over, order) = s.friend(2, Utc::now()).await;
    s.complete(&order).await;
    let nobody = |order| ("unrewarded".to_owned(), Some(order), false, false);
    assert_eq!(s.invitation(&over).await, nobody(order));
    assert_eq!(balance(s.pool(), &s.shop.id, &s.referrer_wallet).await, 20);

    referral_app::save_settings(s.pool(), &s.shop.id, 20, 0, 0, 5)
        .await
        .unwrap();
    let (closed, order) = s.friend(3, Utc::now()).await;
    let now = Utc::now().to_rfc3339();
    customer_privacy::erase(s.pool(), &s.shop.id, &s.referrer, &now)
        .await
        .unwrap();
    s.complete(&order).await;
    assert_eq!(s.invitation(&closed).await, nobody(order));

    let list = s.list().await;
    let unpaid = "Sem pontos: limite do mês atingido ou carteira encerrada";
    assert_eq!(list.matches(unpaid).count(), 2);
    assert!(!list.contains("Só quem entrou ganhou"));
    assert!(list.contains("Aguardando: 0 · Premiadas: 1 · Encerradas: 2"));
}

/// The first order passed while nothing settled it (program paused, older version running). The
/// stored times have different formats, and as text the earlier one would be the greater.
#[tokio::test]
async fn an_earlier_valid_order_still_closes_the_invitation() {
    let s = scene("ref-not-first", 20, 10, 5).await;
    let second = (Utc::now() - Duration::hours(1)).format("%Y-%m-%dT%H:%M:%S");
    let customer = create_customer(s.pool(), &s.shop.id, "Amigo", "+5511900000101").await;
    let missed = s.paid_order(&customer, &format!("{second}Z")).await;
    let est = &s.shop.id;
    attach(s.pool(), est, &customer, &missed, Some(&s.code), Utc::now()).await;
    let next = s
        .paid_order(&customer, &format!("{second}.500+00:00"))
        .await;
    s.complete(&next).await;
    assert_eq!(
        s.invitation(&customer).await,
        ("not_first".to_owned(), Some(next), false, false)
    );
    assert_eq!(balance(s.pool(), est, &s.referrer_wallet).await, 0);
}

/// After a full refund nobody has points from the invitation: not in the list of the panel and
/// not in the data file of either customer.
#[tokio::test]
async fn a_reversed_invitation_shows_no_points() {
    let s = scene("ref-reversed", 27, 13, 5).await;
    let (friend, order) = s.friend(1, Utc::now()).await;
    s.complete(&order).await;
    let list = s.list().await;
    assert!(list.contains("+27 pts") && list.contains("+13 pts"));

    sqlx::query(
        "UPDATE order_payments SET refunded_centavos = 5000, state = 'refunded' WHERE order_id = ?",
    )
    .bind(&order)
    .execute(s.pool())
    .await
    .unwrap();
    let now = Utc::now().to_rfc3339();
    run_refund(
        s.pool(),
        &event("PaymentRefunded", &s.shop.id, &order, &now),
    )
    .await;

    let list = s.list().await;
    assert!(list.contains("Estornada"));
    assert!(!list.contains("+27 pts") && !list.contains("+13 pts"));
    for customer in [&s.referrer, &friend] {
        let file = customer_privacy::export(s.pool(), &s.shop.id, customer)
            .await
            .unwrap();
        let file = serde_json::to_value(file).unwrap();
        let invitation = &file["loyalty"]["referrals"][0];
        assert_eq!(invitation["state"], "reversed");
        assert_eq!(invitation["points"], 0);
    }
}
