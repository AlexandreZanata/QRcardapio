//! The points shown to the customer and the points credited use the same day of the campaign.

use super::*;

async fn points_of_order(
    h: &support::Harness,
    app: &Router,
    shop: &Shop,
    completed_at: &str,
    paid_at: &str,
) -> (i64, i64, i64) {
    let input = shop.quote(shop.catalog_version(h).await, None, None);
    let priced = expect_json(
        post_json(app, &shop.api("quotes"), &input, ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    let mut order = checkout(&input, &priced, None);
    order["customer"]["phone"] = json!("+5511999990001");
    let receipt = expect_json(
        post_json(
            app,
            &shop.api("orders"),
            &order,
            ORIGIN,
            Some(Uuid::new_v4()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let public_id = receipt["order_id"].as_str().unwrap();
    let order_id: String = sqlx::query_scalar(
        "UPDATE orders SET state = 'completed', completed_at = ? WHERE public_id = ? RETURNING id",
    )
    .bind(completed_at)
    .bind(public_id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE order_payments SET state = 'confirmed' WHERE order_id = ?")
        .bind(&order_id)
        .execute(&h.pool)
        .await
        .unwrap();

    let shown = expect_json(
        get_public(app, &shop.api(&format!("orders/{public_id}")), None).await,
        StatusCode::OK,
    )
    .await["estimated_loyalty_points"]
        .as_i64()
        .unwrap();
    let event = StoredEvent {
        seq: 1,
        event_id: format!("evt-{order_id}"),
        event_type: "PaymentConfirmed".into(),
        event_version: 1,
        establishment_id: shop.id.clone(),
        aggregate_type: "order_payment".into(),
        aggregate_id: order_id.clone(),
        correlation_id: order_id.clone(),
        causation_id: None,
        occurred_at: paid_at.to_owned(),
        payload: json!({ "order_id": order_id }).to_string(),
    };
    let mut tx = h.pool.begin().await.unwrap();
    evaluate_order_credit_with_catalog(&mut tx, &event, catalog(), Some("production"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let credited: i64 = sqlx::query_scalar(
        "SELECT points FROM loyalty_ledger_entries
         WHERE establishment_id = ? AND source_order_id = ? AND kind = 'order_credit'",
    )
    .bind(&shop.id)
    .bind(&order_id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    let base = priced["items_subtotal_centavos"].as_i64().unwrap() / 100;
    (base, shown, credited)
}

#[tokio::test]
async fn the_campaign_day_is_the_one_of_the_establishment_clock_when_the_order_was_completed() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let (shop, _zone, _customer, _wallet) = setup_loyalty_shop(&h, &app, "ld-campaign-tz").await;
    // The dates below are fixed, so the grant must cover them on any day the test runs.
    sqlx::query(
        "UPDATE entitlement_grants SET starts_on = '2026-12-01', ends_on = '2099-12-31'
         WHERE establishment_id = ?",
    )
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE commercial_settings SET time_zone = 'America/Rio_Branco' WHERE establishment_id = ?",
    )
    .bind(&shop.id)
    .execute(&h.pool)
    .await
    .unwrap();
    // Double points on Fridays (bit 4, Monday is bit 0).
    programs::create_campaign(
        &h.pool,
        programs::CreateCampaignInput {
            establishment_id: &shop.id,
            name: "Sexta em dobro",
            kind: "multiplier",
            multiplier_bps: Some(20_000),
            bonus_points: None,
            starts_on: "2026-12-01",
            ends_on: "2026-12-31",
            weekdays_mask: 1 << 4,
        },
    )
    .await
    .unwrap();

    // Friday 25 December, 22:30 in Rio Branco (UTC-5). It is already Saturday in São Paulo and UTC.
    let friday_night = "2026-12-26T03:30:00Z";
    let (base, shown, credited) =
        points_of_order(&h, &app, &shop, friday_night, friday_night).await;
    assert!(base > 0);
    assert_eq!((shown, credited), (2 * base, 2 * base));

    // Completed on Friday, paid on Monday: still the campaign of Friday.
    let (base, shown, credited) =
        points_of_order(&h, &app, &shop, friday_night, "2026-12-28T15:00:00Z").await;
    assert_eq!((shown, credited), (2 * base, 2 * base));

    // Friday 01:00 in São Paulo is Thursday 23:00 in Rio Branco: no campaign.
    let thursday_night = "2026-12-25T04:00:00Z";
    let (base, shown, credited) =
        points_of_order(&h, &app, &shop, thursday_night, thursday_night).await;
    assert_eq!((shown, credited), (base, base));
}
