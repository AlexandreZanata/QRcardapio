//! Loyalty forms as people use them: amounts in reais, multiplier as "1,50", birthday month by
//! name, and "add" forms that stay folded once there is something in the list.

#[path = "commercial/support.rs"]
mod support;

use http_body_util::BodyExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::domain::commercial::catalog;
use qrcardapio::infrastructure::database::queries::commercial_catalog;
use support::{config, get, harness, location, owner, post_form};

#[tokio::test]
async fn program_and_campaign_accept_human_values() {
    let h = harness(false).await;
    commercial_catalog::sync_registry(&h.pool, catalog())
        .await
        .unwrap();
    let app = build_router(AppState::new(config(&h.dir, false), h.pool.clone()));
    let (login, est) = owner(&h.pool, "loyalty-forms").await;
    sqlx::query(
        "INSERT INTO entitlement_grants (id, establishment_id, offer_kind, offer_code, grant_kind,
            starts_on, ends_on, reason, granted_by_account_id, created_at)
         VALUES (?, ?, 'module', 'loyalty', 'internal_preview', date('now', '-1 day'),
            date('now', '+30 day'), 'forms test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&login.account.id)
    .execute(&h.pool)
    .await
    .unwrap();

    let send = async |path: &str, fields: &str| {
        let form = format!("_csrf={}&{fields}", login.csrf_token);
        let response = post_form(&app, &login, path, form).await;
        (response.status(), location(&response))
    };
    let program = "points_per_real=1&expiration_days=90&daily_manual_cap_points=100&status=active";
    let path = "/dashboard/loyalty/program";
    send(path, &format!("{program}&min_eligible=12%2C50")).await;
    let stored = "SELECT min_eligible_centavos FROM loyalty_programs";
    let value: i64 = sqlx::query_scalar(stored).fetch_one(&h.pool).await.unwrap();
    assert_eq!(value, 1250);
    send(path, &format!("{program}&min_eligible=nada")).await;
    let value: i64 = sqlx::query_scalar(stored).fetch_one(&h.pool).await.unwrap();
    assert_eq!(value, 1250, "an unreadable amount changes nothing");

    // The bonus field arrives empty with a multiplier; that used to refuse the whole form.
    send(
        "/dashboard/loyalty/campaigns",
        "name=Dobro&kind=multiplier&multiplier=1%2C50&bonus_points=&starts_on=2030-01-01&ends_on=2030-01-31",
    )
    .await;
    let bps: i64 = sqlx::query_scalar("SELECT multiplier_bps FROM loyalty_campaigns")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(bps, 15_000);

    let page = get(&app, &login, "/dashboard/loyalty/program").await;
    let bytes = page.into_body().collect().await.unwrap().to_bytes();
    let page = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(page.contains("value=\"12,50\""));
    assert!(page.contains("1,50×"));
    assert!(
        page.contains("<details class=\"loyalty-add\" open>"),
        "no reward yet"
    );
    assert!(
        page.contains("<details class=\"loyalty-add\">"),
        "a campaign exists"
    );
}
