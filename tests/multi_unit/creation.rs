//! Explicit creation of additional units: owner only, capped and rate limited.

use axum::http::StatusCode;

use qrcardapio::infrastructure::database::queries::units::{
    MAX_OWNED_UNITS, list_unit_summaries_for_account,
};

use super::support::*;
use super::{active_id, add_unit, body_text};

#[tokio::test]
async fn owner_adds_a_unit_and_the_overview_lists_only_own_units() {
    let h = harness(true).await;
    let (mut login, first) = owner(&h.pool, "unit-one").await;
    owner(&h.pool, "foreign-unit").await;
    let mgr = manager(&h.pool, &first, "mgr-units@example.test").await;

    let single = body_text(get(&h.app, &login, "/dashboard/units").await).await;
    assert!(single.contains("unit-one"));
    assert!(!single.contains("foreign-unit"));
    assert!(!single.contains("/dashboard/units/copy-menu"));

    let form = format!("_csrf={}&name=Filial+Hack", mgr.csrf_token);
    let refused = post_form(&h.app, &mgr, "/dashboard/units", form).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    let second = add_unit(&h, &mut login, "filial-centro").await;
    assert_ne!(first, second);
    assert_eq!(active_id(&h.pool, &mut login).await, second);
    let overview = body_text(get(&h.app, &login, "/dashboard/units").await).await;
    assert!(overview.contains("unit-one") && overview.contains("filial-centro"));
    assert!(!overview.contains("foreign-unit"));

    // The affiliate page shows the active unit like every other page.
    let affiliate = body_text(get(&h.app, &login, "/dashboard/affiliate").await).await;
    assert!(affiliate.contains("Filial filial-centro"));
    assert!(!affiliate.contains("Commercial Test"));
}

#[tokio::test]
async fn one_account_cannot_own_unlimited_units() {
    let h = harness(true).await;
    let (login, _first) = owner(&h.pool, "cap-unit").await;
    for idx in 1..MAX_OWNED_UNITS {
        let id = format!("cap-{idx}");
        sqlx::query(
            "INSERT INTO establishments (id, slug, name, created_at, updated_at)
             VALUES (?1, ?1, 'Filial', datetime('now'), datetime('now'))",
        )
        .bind(&id)
        .execute(&h.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO establishment_members
                (establishment_id, account_id, member_role, created_at)
             VALUES (?, ?, 'owner', datetime('now'))",
        )
        .bind(&id)
        .bind(&login.account.id)
        .execute(&h.pool)
        .await
        .unwrap();
    }
    let form = format!("_csrf={}&name=Mais+Uma&slug=mais-uma", login.csrf_token);
    let refused = post_form(&h.app, &login, "/dashboard/units", form).await;
    assert_eq!(refused.status(), StatusCode::SEE_OTHER);
    let flash = refused.headers()["set-cookie"].to_str().unwrap();
    assert!(flash.contains("units.error.limit_reached"));
    let units = list_unit_summaries_for_account(&h.pool, &login.account.id)
        .await
        .unwrap();
    assert_eq!(units.len() as i64, MAX_OWNED_UNITS);
}

#[tokio::test]
async fn creating_units_in_a_loop_is_rate_limited() {
    let h = harness(true).await;
    let (login, _first) = owner(&h.pool, "loop-unit").await;
    let mut limited = false;
    for _ in 0..15 {
        // An invalid name fails after the limiter, so the account keeps one unit.
        let form = format!("_csrf={}&name=", login.csrf_token);
        let response = post_form(&h.app, &login, "/dashboard/units", form).await;
        limited |= response.status() == StatusCode::TOO_MANY_REQUESTS;
    }
    assert!(limited);
}
