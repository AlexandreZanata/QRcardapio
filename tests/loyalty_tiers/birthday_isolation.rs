//! One broken establishment must not keep the birthday bonus from the others.

use super::*;

/// An establishment with an active program, a bonus of 50 points and one customer born on
/// 27 December. Returns `(establishment, wallet)`.
async fn birthday_shop(h: &support::Harness, slug: &str) -> (String, String) {
    let (login, est) = owner(&h.pool, slug).await;
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'loyalty', 'internal_preview',
                   '2026-12-01', '2027-01-31', 'birthday test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&login.account.id)
    .execute(&h.pool)
    .await
    .unwrap();
    programs::save_program(
        &h.pool,
        SaveProgramInput {
            establishment_id: &est,
            points_per_real: 1,
            min_eligible_centavos: 0,
            expiration_days: 180,
            daily_manual_cap_points: 100_000,
            status: "active",
            actor_account_id: Some(&login.account.id),
        },
    )
    .await
    .unwrap();
    growth_app::save_growth_settings(&h.pool, &est, 365, 50)
        .await
        .unwrap();
    let customer = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Aniversariante', '+5511999990027', datetime('now'), datetime('now'))",
    )
    .bind(&customer)
    .bind(&est)
    .execute(&h.pool)
    .await
    .unwrap();
    let wallet = ledger::enroll_wallet(&h.pool, &est, &customer, true)
        .await
        .unwrap();
    growth_app::save_birthday_by_staff(
        &h.pool,
        &est,
        &wallet.id,
        27,
        12,
        true,
        &login.account.id,
        "2026-11-01T12:00:00Z".parse().unwrap(),
    )
    .await
    .unwrap();
    (est, wallet.id)
}

#[tokio::test]
async fn a_failing_establishment_does_not_stop_the_birthday_sweep() {
    let h = harness(false).await;
    let cat = catalog().clone();
    commercial_catalog::sync_registry(&h.pool, &cat)
        .await
        .unwrap();
    let (broken, broken_wallet) = birthday_shop(&h, "loyalty-bday-broken").await;
    let (healthy, healthy_wallet) = birthday_shop(&h, "loyalty-bday-healthy").await;
    // The sweep visits wallets by establishment: the broken one has to be first.
    assert!(broken < healthy);
    sqlx::query("UPDATE entitlement_grants SET starts_on = 'not-a-date', ends_on = 'zzzz' WHERE establishment_id = ?")
        .bind(&broken)
        .execute(&h.pool)
        .await
        .unwrap();

    let noon: DateTime<Utc> = "2026-12-27T15:00:00Z".parse().unwrap();
    for granted in [1, 0] {
        assert_eq!(
            birthday_sweep::grant_due_birthdays(&h.pool, &cat, Some("production"), noon)
                .await
                .unwrap(),
            granted
        );
    }
    for (est, wallet, points) in [
        (&broken, &broken_wallet, 0),
        (&healthy, &healthy_wallet, 50),
    ] {
        let balance = loyalty_wallets::get_wallet(&h.pool, est, wallet)
            .await
            .unwrap()
            .unwrap()
            .balance_points;
        assert_eq!(balance, points);
    }
}
