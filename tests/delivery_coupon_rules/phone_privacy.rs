//! `POST /orders` must not tell anything about a phone that the visitor only typed.

use qrcardapio::error::AppError;
use qrcardapio::infrastructure::security::sha256_hex;
use serde_json::{Value, json};

use super::*;

const PRIOR: &str = "+5511988880001";
const FRESH: &str = "+5511988880002";
const BLOCKED: &str = "+5511988880003";
const LIMITED: &str = "+5511988880004";

struct Store {
    h: support::Harness,
    shop: Shop,
    limiters: AppRateLimiters,
    now: DateTime<Utc>,
}

impl Store {
    async fn quote(&self, input: &Value) -> Value {
        let quote = storefront_api::quote(
            &self.h.pool,
            &preview_catalog(),
            Enforcement::NotEnforced,
            &self.limiters,
            self.shop.slug,
            serde_json::from_value(input.clone()).unwrap(),
            self.now,
        )
        .await
        .unwrap();
        serde_json::to_value(quote).unwrap()
    }

    /// The answer as the visitor gets it: the error, the new quote or `placed`.
    async fn answer(&self, order: &Value, phone: &str) -> String {
        let mut order = order.clone();
        order["customer"]["phone"] = json!(phone);
        match storefront_api::place_order(
            &self.h.pool,
            &preview_catalog(),
            Enforcement::NotEnforced,
            &self.limiters,
            self.shop.slug,
            Uuid::new_v4(),
            serde_json::from_value(order).unwrap(),
            self.now,
        )
        .await
        {
            Ok(StorefrontOrderOutcome::Placed(_)) => "placed".to_owned(),
            Ok(StorefrontOrderOutcome::Repriced(quote)) => serde_json::to_string(&quote).unwrap(),
            Err(AppError::RateLimited) => "rate_limited".to_owned(),
            Err(error) => format!("{error:?}"),
        }
    }

    async fn answers(&self, order: &Value) -> Vec<String> {
        let mut answers = Vec::new();
        for phone in [PRIOR, FRESH, BLOCKED, LIMITED] {
            answers.push(self.answer(order, phone).await);
        }
        answers
    }
}

#[tokio::test]
async fn an_order_that_cannot_be_placed_answers_the_same_for_every_phone() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "delivery-phone-privacy", 0).await;
    grant_preview(&h, &shop).await;
    let zone = shop.create_zone(&h, &app).await;
    shop.publish(&app).await;
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/coupons",
            "code=ESTREIA10&kind=percent_bps&value=10%2C00&allow_delivery=1&allow_pickup=1&is_active=1&has_rule_fields=1&first_order_only=1&weekday_0=1&weekday_1=1&weekday_2=1&weekday_3=1&weekday_4=1&weekday_5=1&weekday_6=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let store = Store {
        shop,
        limiters: AppRateLimiters::new(),
        now: Utc::now(),
        h,
    };
    let version = store.shop.catalog_version(&store.h).await;

    // Four phones with a different history: one ordered before, one is new, one is blocked by the
    // store and one used up its orders for now.
    let plain = store.shop.quote(version, Some(&zone), None);
    let plain_order = checkout(&plain, &store.quote(&plain).await, Some(&zone));
    assert_eq!(store.answer(&plain_order, PRIOR).await, "placed");
    sqlx::query(
        "INSERT INTO delivery_customer_blocks (establishment_id, phone_e164, reason, blocked_at)
         VALUES (?, ?, '', ?)",
    )
    .bind(&store.shop.id)
    .bind(BLOCKED)
    .bind(store.now.to_rfc3339())
    .execute(&store.h.pool)
    .await
    .unwrap();
    let limited_key = sha256_hex(&format!("{}:{LIMITED}", store.shop.id));
    while store
        .limiters
        .delivery_order_phone
        .check_key(&limited_key)
        .is_ok()
    {}

    let coupon = store.shop.quote(version, Some(&zone), Some("ESTREIA10"));
    let priced = store.quote(&coupon).await;
    assert_eq!(priced["coupon"]["status"], "applied");
    let order = checkout(&coupon, &priced, Some(&zone));

    // Change for less than the total.
    let mut short_change = order.clone();
    short_change["payment"] = json!({ "method": "cash", "change_for_centavos": 1 });
    let answers = store.answers(&short_change).await;
    assert!(
        answers[0].contains("commerce.invalid_cash_change"),
        "{answers:?}"
    );
    assert!(
        answers.iter().all(|answer| *answer == answers[0]),
        "{answers:?}"
    );

    // A cart below the minimum of the neighborhood.
    sqlx::query("UPDATE delivery_zones SET min_order_centavos = 900000 WHERE id = ?")
        .bind(&zone)
        .execute(&store.h.pool)
        .await
        .unwrap();
    let answers = store.answers(&order).await;
    assert!(answers[0].contains("delivery.below_minimum"), "{answers:?}");
    assert!(
        answers.iter().all(|answer| *answer == answers[0]),
        "{answers:?}"
    );
    sqlx::query("UPDATE delivery_zones SET min_order_centavos = 0 WHERE id = ?")
        .bind(&zone)
        .execute(&store.h.pool)
        .await
        .unwrap();

    // A closed store.
    sqlx::query("UPDATE commercial_settings SET paused = 1 WHERE establishment_id = ?")
        .bind(&store.shop.id)
        .execute(&store.h.pool)
        .await
        .unwrap();
    let answers = store.answers(&order).await;
    assert!(
        answers.iter().all(|answer| *answer == answers[0]),
        "{answers:?}"
    );
    assert_ne!(answers[0], "placed");
    sqlx::query("UPDATE commercial_settings SET paused = 0 WHERE establishment_id = ?")
        .bind(&store.shop.id)
        .execute(&store.h.pool)
        .await
        .unwrap();

    // The four phones do differ, but only once the order could be placed.
    let answers = store.answers(&order).await;
    assert!(answers[0].contains(r#""status":"invalid""#), "{answers:?}");
    assert_eq!(answers[1], "placed");
    assert_ne!(answers[2], answers[1]);
    assert_ne!(answers[3], answers[1]);
}
