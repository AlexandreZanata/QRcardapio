//! Integration tests for QR Delivery coupon rules: rollback safety, free delivery,
//! weekday/hour windows (including overnight in non-UTC TZ), and first-order concurrency.

#[allow(dead_code)]
#[path = "delivery/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "commerce/order_fixtures.rs"]
mod order_fixtures;
#[path = "delivery_coupon_rules/phone_privacy.rs"]
mod phone_privacy;
#[path = "commercial/support.rs"]
mod support;

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use uuid::Uuid;

use fixture::{
    Shop, body, checkout, expect_json, grant_preview, post_json, preview_catalog, preview_router,
    submit,
};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::delivery::storefront_api::{
    self, StorefrontOrderInput, StorefrontOrderOutcome,
};
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::{
    delivery_coupon_rules, delivery_coupons, delivery_orders,
};
use qrcardapio::infrastructure::security::PasswordService;
use qrcardapio::infrastructure::security::rate_limit::AppRateLimiters;
use support::{assign_role_via_invite, get, harness};

async fn invite_member(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    owner: &AuthSuccess,
    email: &str,
    role: &str,
) -> AuthSuccess {
    let mut invitee = register_owner(
        pool,
        &PasswordService::new(),
        email,
        "TestPassword123",
        "TestPassword123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    assign_role_via_invite(
        pool,
        est_id,
        owner,
        MemberRole::Owner,
        &mut invitee,
        role,
        None,
    )
    .await;
    invitee
}

#[tokio::test]
async fn restricted_and_free_delivery_coupons_fail_closed_and_render_plain_summaries() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "delivery-rules-store", 0).await;
    grant_preview(&h, &shop).await;
    let zone = shop.create_zone(&h, &app).await;
    shop.publish(&app).await;

    let cashier = invite_member(
        &h.pool,
        &shop.id,
        &shop.owner,
        "cashier-rules@example.test",
        "cashier",
    )
    .await;
    assert_eq!(
        submit(
            &app,
            &cashier,
            "/dashboard/delivery/coupons",
            "code=FAIL&kind=amount_centavos&value=bad&start_time=99:99",
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // Save unrestricted coupon: stored active in coupons, no row in delivery_coupon_rules.
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/coupons",
            "code=SIMPLES&kind=amount_centavos&value=5%2C00&allow_delivery=1&allow_pickup=1&is_active=1&has_rule_fields=1&weekday_0=1&weekday_1=1&weekday_2=1&weekday_3=1&weekday_4=1&weekday_5=1&weekday_6=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let simple = delivery_coupons::get_by_code_in(&h.pool, &shop.id, "SIMPLES")
        .await
        .unwrap()
        .unwrap();
    assert!(simple.is_active);
    assert!(
        delivery_coupon_rules::get_for_coupon_in(&h.pool, &shop.id, &simple.id)
            .await
            .unwrap()
            .is_none()
    );

    // Save restricted coupon (Mon-Thu, 18:00-22:00, first order only):
    // coupons.is_active MUST be 0 (fail-closed for rollback), rules.is_active MUST be 1.
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/coupons",
            "code=PRIMEIRO10&kind=percent_bps&value=10%2C00&allow_delivery=1&allow_pickup=1&is_active=1&has_rule_fields=1&first_order_only=1&weekday_0=1&weekday_1=1&weekday_2=1&weekday_3=1&start_time=18:00&end_time=22:00",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let restricted = delivery_coupons::get_by_code_in(&h.pool, &shop.id, "PRIMEIRO10")
        .await
        .unwrap()
        .unwrap();
    assert!(
        !restricted.is_active,
        "restricted coupon must stay inactive in base table"
    );
    let rules = delivery_coupon_rules::get_for_coupon_in(&h.pool, &shop.id, &restricted.id)
        .await
        .unwrap()
        .unwrap();
    assert!(rules.is_active);
    assert!(rules.first_order_only);
    assert_eq!(rules.weekdays_mask, 0b0001111);
    assert_eq!(rules.start_minute, Some(18 * 60));
    assert_eq!(rules.end_minute, Some(22 * 60));

    // Save free-delivery coupon with blank value -> placeholder 1 centavo, coupons.is_active=0, allow_pickup=0.
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/coupons",
            "code=FRETEZERO&kind=amount_centavos&value=&allow_delivery=1&allow_pickup=1&is_active=1&has_rule_fields=1&free_delivery=1&weekday_0=1&weekday_1=1&weekday_2=1&weekday_3=1&weekday_4=1&weekday_5=1&weekday_6=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let free = delivery_coupons::get_by_code_in(&h.pool, &shop.id, "FRETEZERO")
        .await
        .unwrap()
        .unwrap();
    assert!(!free.is_active);
    assert_eq!(free.amount_centavos, Some(1));
    assert!(!free.allow_pickup);

    // Dashboard shows plain-language badge summaries without repeating "Entrega grátis" and hides placeholder value 0,01.
    let settings_html = body(get(&app, &shop.owner, "/dashboard/delivery/settings").await).await;
    assert!(settings_html.contains(
        "<span class=\"badge\" data-i18n=\"delivery.coupons.rule_first_order_short\">Só no primeiro pedido</span>"
    ));
    assert!(settings_html.contains("data-i18n-text-pt=\"Seg a qui, 18h às 22h\""));
    // The summary says what each coupon gives; the add form stays folded once coupons exist.
    let gives_start = settings_html.find(">PRIMEIRO10</strong>").unwrap();
    let gives_end = settings_html[gives_start..].find("</summary>").unwrap();
    let gives = &settings_html[gives_start..gives_start + gives_end];
    assert!(gives.contains(">10%</span>"), "{gives}");
    assert!(gives.contains("de desconto"));
    assert!(!gives.contains('·'));
    assert!(settings_html.contains("<details class=\"commerce-add\">"));
    assert!(settings_html.contains("No fuso da loja"));
    assert!(settings_html.contains("Dias da semana"));
    assert!(settings_html.contains("Vale o dia e a hora em que o cliente faz o pedido"));
    assert!(!settings_html.contains("value=\"0,01\""));
    let frete_start = settings_html.find(">FRETEZERO</strong>").unwrap();
    let frete_end = settings_html[frete_start..].find("</summary>").unwrap();
    let frete_summary = &settings_html[frete_start..frete_start + frete_end];
    assert_eq!(frete_summary.matches("Entrega grátis").count(), 1);

    // Incomplete coupon rules re-render the form (422) with specific owner errors and typed values.
    for (fields, expected_key) in [
        (
            "code=SEMVAL&kind=amount_centavos&value=&allow_delivery=1&is_active=1&has_rule_fields=1&weekday_0=1",
            "delivery.coupons.error_value_required",
        ),
        (
            "code=SOHORA&kind=amount_centavos&value=5%2C00&allow_delivery=1&is_active=1&has_rule_fields=1&weekday_0=1&start_time=18:00&end_time=",
            "delivery.coupons.error_time_pair",
        ),
        (
            "code=SEMDIA&kind=amount_centavos&value=5%2C00&allow_delivery=1&is_active=1&has_rule_fields=1",
            "delivery.coupons.error_weekdays",
        ),
        (
            "code=FRETERET&kind=amount_centavos&value=&allow_pickup=1&is_active=1&has_rule_fields=1&free_delivery=1&weekday_0=1",
            "delivery.coupons.error_free_delivery_mode",
        ),
    ] {
        let code = fields
            .split('&')
            .find_map(|kv| kv.strip_prefix("code="))
            .unwrap();
        let resp = submit(&app, &shop.owner, "/dashboard/delivery/coupons", fields).await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let err_html = body(resp).await;
        assert!(err_html.contains(expected_key), "missing {expected_key}");
        assert!(
            err_html.contains(&format!("value=\"{code}\"")),
            "typed code {code} lost"
        );
    }

    // Editing an existing coupon with an incomplete time pair re-renders its <details open> with typed value.
    let edit_err = submit(
        &app,
        &shop.owner,
        &format!("/dashboard/delivery/coupons/{}", restricted.id),
        "code=PRIMEIRO10&kind=percent_bps&value=10%2C00&allow_delivery=1&is_active=1&has_rule_fields=1&weekday_0=1&start_time=19:00&end_time=",
    )
    .await;
    assert_eq!(edit_err.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let edit_html = body(edit_err).await;
    assert!(edit_html.contains("delivery.coupons.error_time_pair"));
    assert!(edit_html.contains("<details class=\"commerce-entry\" open>"));
    assert!(edit_html.contains("value=\"19:00\""));

    // Quote with FRETEZERO for delivery sets fee to 0 and discount to 0!
    let q_input = shop.quote(
        shop.catalog_version(&h).await,
        Some(&zone),
        Some("FRETEZERO"),
    );
    let q = expect_json(
        post_json(&app, &shop.api("quotes"), &q_input, fixture::ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q["coupon"]["status"], "applied");
    assert_eq!(q["coupon"]["free_delivery"], true);
    assert_eq!(q["discount_centavos"], 0);
    assert_eq!(q["delivery_fee_centavos"], 0);
    assert_eq!(q["total_centavos"], q["items_subtotal_centavos"]);

    // FRETEZERO refused for pickup.
    let p_input = shop.quote(shop.catalog_version(&h).await, None, Some("FRETEZERO"));
    let p = expect_json(
        post_json(&app, &shop.api("quotes"), &p_input, fixture::ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(p["coupon"]["status"], "invalid");
    assert!(p["coupon"].get("reason").is_none());

    // Place order with FRETEZERO -> delivery_fee_centavos = 0 persisted.
    let order_req = checkout(&q_input, &q, Some(&zone));
    let receipt = expect_json(
        tower::ServiceExt::oneshot(
            app.clone(),
            axum::http::Request::builder()
                .method("POST")
                .uri(shop.api("orders"))
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .header(axum::http::header::ORIGIN, fixture::ORIGIN)
                .header("idempotency-key", Uuid::new_v4().to_string())
                .body(axum::body::Body::from(order_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let placed_id = delivery_orders::find_order_by_public_id(
        &h.pool,
        &shop.id,
        receipt["order_id"].as_str().unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(placed_id.delivery_fee_centavos, 0);
    assert_eq!(placed_id.discount_centavos, 0);
}

#[tokio::test]
async fn first_order_coupon_serializes_concurrent_orders_and_stays_generic() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "delivery-first-order", 0).await;
    grant_preview(&h, &shop).await;
    let zone = shop.create_zone(&h, &app).await;
    shop.publish(&app).await;

    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/coupons",
            "code=BEMVINDO&kind=percent_bps&value=10%2C00&allow_delivery=1&allow_pickup=1&is_active=1&has_rule_fields=1&first_order_only=1&weekday_0=1&weekday_1=1&weekday_2=1&weekday_3=1&weekday_4=1&weekday_5=1&weekday_6=1",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    let q_input = shop.quote(
        shop.catalog_version(&h).await,
        Some(&zone),
        Some("BEMVINDO"),
    );
    let q = expect_json(
        post_json(&app, &shop.api("quotes"), &q_input, fixture::ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(q["coupon"]["status"], "applied");
    assert_eq!(q["coupon"]["first_order_only"], true);

    let base_req = checkout(&q_input, &q, Some(&zone));
    let cat = Arc::new(preview_catalog());
    let limiters = Arc::new(AppRateLimiters::new());
    let barrier = Arc::new(Barrier::new(2));
    let now = Utc::now();

    let mut set = JoinSet::new();
    for _ in 0..2 {
        let pool = h.pool.clone();
        let cat = Arc::clone(&cat);
        let limiters = Arc::clone(&limiters);
        let barrier = Arc::clone(&barrier);
        let parsed: StorefrontOrderInput = serde_json::from_value(base_req.clone()).unwrap();
        let slug = shop.slug;
        set.spawn(async move {
            barrier.wait().await;
            storefront_api::place_order(
                &pool,
                &cat,
                Enforcement::NotEnforced,
                &limiters,
                slug,
                Uuid::new_v4(),
                parsed,
                now,
            )
            .await
            .unwrap()
        });
    }

    let mut placed_count = 0usize;
    let mut repriced_count = 0usize;
    while let Some(res) = set.join_next().await {
        match res.unwrap() {
            StorefrontOrderOutcome::Placed(_) => placed_count += 1,
            StorefrontOrderOutcome::Repriced(quote) => {
                repriced_count += 1;
                let coupon = quote.coupon.unwrap();
                assert_eq!(coupon.status, "invalid");
                assert!(coupon.reason.is_none());
                assert!(!coupon.first_order_only);
                // Repriced quote must restore the real zone fee (R$ 5,00 = 500 centavos).
                assert_eq!(quote.delivery_fee_centavos, Some(500));
            }
        }
    }
    assert_eq!(placed_count, 1);
    assert_eq!(repriced_count, 1);
    let coupon = delivery_coupons::get_by_code_in(&h.pool, &shop.id, "BEMVINDO")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(coupon.redemption_count, 1);

    // Rejecting the placed order releases the coupon and allows first-order reuse.
    let order_id: String =
        sqlx::query_scalar("SELECT id FROM orders WHERE establishment_id = ? LIMIT 1")
            .bind(&shop.id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            &format!("/dashboard/delivery/orders/{order_id}/transition"),
            "to=rejected&expected_version=1&reason_code=too_busy",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let reused_quote = expect_json(
        post_json(&app, &shop.api("quotes"), &q_input, fixture::ORIGIN, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(reused_quote["coupon"]["status"], "applied");
}

#[tokio::test]
async fn schedule_coupon_reports_window_and_respects_midnight_in_non_utc_timezone() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "delivery-overnight-cpn", 0).await;
    grant_preview(&h, &shop).await;
    let zone = shop.create_zone(&h, &app).await;
    shop.publish(&app).await;

    // Monday only (weekday_0=1), 22:00 to 02:00 BRT.
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/coupons",
            "code=MADRUGA&kind=amount_centavos&value=5%2C00&allow_delivery=1&allow_pickup=1&is_active=1&has_rule_fields=1&weekday_0=1&start_time=22:00&end_time=02:00",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    let cat = preview_catalog();
    let limiters = AppRateLimiters::new();
    let q_val = shop.quote(shop.catalog_version(&h).await, Some(&zone), Some("MADRUGA"));
    let parse_q = || serde_json::from_value(q_val.clone()).unwrap();

    // 2026-12-29T04:30:00Z = Tue 01:30 BRT -> belongs to Monday -> applied!
    let tue_0130_brt: DateTime<Utc> = "2026-12-29T04:30:00Z".parse().unwrap();
    let ok_quote = storefront_api::quote(
        &h.pool,
        &cat,
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        parse_q(),
        tue_0130_brt,
    )
    .await
    .unwrap();
    assert_eq!(ok_quote.coupon.as_ref().unwrap().status, "applied");

    // 2026-12-30T01:30:00Z = Tue 22:30 BRT -> Tuesday is not enabled -> rejected with schedule hint!
    let tue_2230_brt: DateTime<Utc> = "2026-12-30T01:30:00Z".parse().unwrap();
    let rej_quote = storefront_api::quote(
        &h.pool,
        &cat,
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        parse_q(),
        tue_2230_brt,
    )
    .await
    .unwrap();
    let coupon_res = rej_quote.coupon.unwrap();
    assert_eq!(coupon_res.status, "invalid");
    assert_eq!(coupon_res.reason, Some("schedule"));
    let cond = coupon_res.schedule.unwrap();
    assert_eq!(cond.weekdays_mask, 1);
    assert_eq!(cond.start_minute, Some(22 * 60));
    assert_eq!(cond.end_minute, Some(2 * 60));

    // Privacy oracle checks: first-order + schedule coupon reveals neither prior orders
    // outside its hours nor inside its hours when expected totals mismatch.
    assert_eq!(
        submit(
            &app,
            &shop.owner,
            "/dashboard/delivery/coupons",
            "code=SIGILO&kind=percent_bps&value=10%2C00&allow_delivery=1&allow_pickup=1&is_active=1&has_rule_fields=1&first_order_only=1&weekday_0=1&start_time=22:00&end_time=02:00",
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let prior_phone = "+5511988887777";
    let fresh_phone = "+5511988886666";
    // Place one real order for prior_phone during Monday window without coupon.
    let plain_q = shop.quote(shop.catalog_version(&h).await, Some(&zone), None);
    let plain_priced = storefront_api::quote(
        &h.pool,
        &cat,
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        serde_json::from_value(plain_q.clone()).unwrap(),
        tue_0130_brt,
    )
    .await
    .unwrap();
    let mut prior_req = checkout(
        &plain_q,
        &serde_json::to_value(&plain_priced).unwrap(),
        Some(&zone),
    );
    prior_req["customer"]["phone"] = serde_json::json!(prior_phone);
    assert!(matches!(
        storefront_api::place_order(
            &h.pool,
            &cat,
            Enforcement::NotEnforced,
            &limiters,
            shop.slug,
            Uuid::new_v4(),
            serde_json::from_value(prior_req).unwrap(),
            tue_0130_brt,
        )
        .await
        .unwrap(),
        StorefrontOrderOutcome::Placed(_)
    ));

    let secret_q = shop.quote(shop.catalog_version(&h).await, Some(&zone), Some("SIGILO"));
    let secret_in_hours = storefront_api::quote(
        &h.pool,
        &cat,
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        serde_json::from_value(secret_q.clone()).unwrap(),
        tue_0130_brt,
    )
    .await
    .unwrap();
    let secret_json = serde_json::to_value(&secret_in_hours).unwrap();

    // Outside hours: both phones receive identical schedule-invalid repriced quote.
    let mut out_prior = checkout(&secret_q, &secret_json, Some(&zone));
    out_prior["customer"]["phone"] = serde_json::json!(prior_phone);
    let mut out_fresh = out_prior.clone();
    out_fresh["customer"]["phone"] = serde_json::json!(fresh_phone);
    let r_prior_out = match storefront_api::place_order(
        &h.pool,
        &cat,
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        Uuid::new_v4(),
        serde_json::from_value(out_prior).unwrap(),
        tue_2230_brt,
    )
    .await
    .unwrap()
    {
        StorefrontOrderOutcome::Repriced(q) => serde_json::to_value(q).unwrap(),
        _ => panic!("expected repriced"),
    };
    let r_fresh_out = match storefront_api::place_order(
        &h.pool,
        &cat,
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        Uuid::new_v4(),
        serde_json::from_value(out_fresh).unwrap(),
        tue_2230_brt,
    )
    .await
    .unwrap()
    {
        StorefrontOrderOutcome::Repriced(q) => serde_json::to_value(q).unwrap(),
        _ => panic!("expected repriced"),
    };
    assert_eq!(r_prior_out, r_fresh_out);
    assert_eq!(r_prior_out["coupon"]["reason"], "schedule");

    // Inside hours with mismatched expected total: both phones receive identical public quote.
    let mut bad_prior = checkout(&secret_q, &secret_json, Some(&zone));
    bad_prior["customer"]["phone"] = serde_json::json!(prior_phone);
    bad_prior["expected_total_centavos"] = serde_json::json!(1);
    bad_prior["expected_totals"]["total_centavos"] = serde_json::json!(1);
    let mut bad_fresh = bad_prior.clone();
    bad_fresh["customer"]["phone"] = serde_json::json!(fresh_phone);
    let r_prior_bad = match storefront_api::place_order(
        &h.pool,
        &cat,
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        Uuid::new_v4(),
        serde_json::from_value(bad_prior).unwrap(),
        tue_0130_brt,
    )
    .await
    .unwrap()
    {
        StorefrontOrderOutcome::Repriced(q) => serde_json::to_value(q).unwrap(),
        _ => panic!("expected repriced"),
    };
    let r_fresh_bad = match storefront_api::place_order(
        &h.pool,
        &cat,
        Enforcement::NotEnforced,
        &limiters,
        shop.slug,
        Uuid::new_v4(),
        serde_json::from_value(bad_fresh).unwrap(),
        tue_0130_brt,
    )
    .await
    .unwrap()
    {
        StorefrontOrderOutcome::Repriced(q) => serde_json::to_value(q).unwrap(),
        _ => panic!("expected repriced"),
    };
    assert_eq!(r_prior_bad, r_fresh_bad);
}
