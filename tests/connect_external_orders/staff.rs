use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use serde_json::json;

use qrcardapio::application::commerce::worker;
use qrcardapio::application::entitlements::Enforcement;
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;

use super::fixtures::*;
use super::support::*;
use super::{api_json, seed_member, seed_menu, setup};

struct NewExtOrder<'a> {
    key: &'a str,
    ext_ref: &'a str,
    prod_id: &'a str,
    method: &'a str,
    change_for: Option<i64>,
    line_note: Option<&'a str>,
}

async fn create_order(app: &axum::Router, tok: &str, input: NewExtOrder<'_>) -> (String, String) {
    let mut line = json!({ "product_id": input.prod_id, "quantity": 1 });
    if let Some(note) = input.line_note {
        line["note"] = json!(note);
    }
    let mut payment = json!({ "method": input.method });
    if let Some(change) = input.change_for {
        payment["change_for_centavos"] = json!(change);
    }
    let res = api_json(
        app,
        Method::POST,
        "/api/v1/orders",
        tok,
        input.key,
        &json!({
            "external_reference": input.ext_ref,
            "fulfillment": "pickup",
            "lines": [line],
            "payment": payment,
            "label": "App",
            "note": "Sem guardanapo",
            "expected_total_centavos": 4500,
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED, "{}", input.ext_ref);
    let j = body_json(res).await;
    (
        j["id"].as_str().unwrap().to_owned(),
        j["payment"]["id"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn staff_external_orders_actions_roles_ordering_time_and_aria() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_a, est_a) = owner(&pool, "ext-ui").await;
    let mgr_a = manager(&pool, &est_a, "mgr-ext@example.test").await;
    let cashier = seed_member(&pool, &est_a, "cashier-ext@example.test", "cashier").await;
    let waiter = seed_member(&pool, &est_a, "waiter-ext@example.test", "waiter").await;
    let kitchen_op = seed_member(
        &pool,
        &est_a,
        "kitchen-ext@example.test",
        "kitchen_operator",
    )
    .await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_, prod_a, _) = seed_menu(&pool, &est_a).await;
    let (_ca, tok_a) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "UI",
        &["orders.write"],
    )
    .await;

    let (o_flow, _p_flow) = create_order(
        &app,
        &tok_a,
        NewExtOrder {
            key: "ui-flow",
            ext_ref: "UI-FLOW",
            prod_id: &prod_a,
            method: "cash",
            change_for: Some(5000),
            line_note: Some("Cortar ao meio"),
        },
    )
    .await;
    let (o_rej, _p_rej) = create_order(
        &app,
        &tok_a,
        NewExtOrder {
            key: "ui-rej",
            ext_ref: "UI-REJ",
            prod_id: &prod_a,
            method: "pix_on_delivery",
            change_for: None,
            line_note: None,
        },
    )
    .await;

    // Yesterday at 00:30 UTC is 21:30 of the day before in São Paulo. The page lists 7 days.
    let placed = (Utc::now() - Duration::days(1))
        .date_naive()
        .and_hms_opt(0, 30, 0)
        .unwrap()
        .and_utc();
    let placed_utc = placed.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let placed_local = placed - Duration::hours(3);
    sqlx::query("UPDATE orders SET placed_at = ? WHERE id = ?")
        .bind(&placed_utc)
        .bind(&o_flow)
        .execute(&pool)
        .await
        .unwrap();

    // kitchen_operator cannot open page.
    assert_eq!(
        get(&app, &kitchen_op, "/dashboard/integrations/orders")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // Owner and manager see reference, order note, line note, change-for, local time, and data-i18n-aria.
    for user in [&owner_a, &mgr_a] {
        let html = body_text(get(&app, user, "/dashboard/integrations/orders").await).await;
        assert!(html.contains("UI-FLOW"));
        assert!(html.contains("Sem guardanapo"));
        assert!(html.contains("Cortar ao meio"));
        assert!(html.contains("Troco para"));
        assert!(html.contains(&placed_local.format("%d/%m/%Y 21:30").to_string()));
        assert!(html.contains(&format!(r#"datetime="{placed_utc}""#)));
        assert!(html.contains(r#"data-i18n-aria="connect.orders.reason""#));
        assert!(html.contains(r#"data-i18n-aria="connect.orders.payment""#));
    }
    let en_html =
        body_text(get(&app, &owner_a, "/dashboard/integrations/orders?lang=en").await).await;
    assert!(en_html.contains(&placed_local.format("%Y-%m-%d 21:30").to_string()));

    // Placed-state forms per role: waiter must NOT get reject; owner & cashier DO get reject.
    let waiter_placed = body_text(get(&app, &waiter, "/dashboard/integrations/orders").await).await;
    assert!(waiter_placed.contains(r#"name="to" value="accepted""#));
    assert!(!waiter_placed.contains(r#"name="to" value="rejected""#));
    let cashier_placed =
        body_text(get(&app, &cashier, "/dashboard/integrations/orders").await).await;
    assert!(cashier_placed.contains(r#"name="to" value="accepted""#));
    assert!(cashier_placed.contains(r#"name="to" value="rejected""#));

    // Missing CSRF fails.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/orders/{o_flow}/transition"),
            "_csrf=bad&to=accepted&expected_version=1".into(),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // Reject o_rej from dashboard (cashier).
    assert_eq!(
        post_form(
            &app,
            &cashier,
            &format!("/dashboard/integrations/orders/{o_rej}/transition"),
            format!(
                "_csrf={}&to=rejected&expected_version=1&reason_code=too_busy",
                cashier.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let rej_state: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
        .bind(&o_rej)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rej_state, "rejected");

    // Make rejected order newer than o_flow; active o_flow must STILL render before finished o_rej.
    sqlx::query("UPDATE orders SET placed_at = ? WHERE id = ?")
        .bind(Utc::now().to_rfc3339())
        .bind(&o_rej)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE orders SET placed_at = ? WHERE id = ?")
        .bind((Utc::now() - Duration::hours(1)).to_rfc3339())
        .bind(&o_flow)
        .execute(&pool)
        .await
        .unwrap();
    let ordered_html = body_text(get(&app, &owner_a, "/dashboard/integrations/orders").await).await;
    let pos_active = ordered_html.find("UI-FLOW").unwrap();
    let pos_rejected = ordered_html.find("UI-REJ").unwrap();
    assert!(
        pos_active < pos_rejected,
        "active order must precede finished order"
    );

    // Accept o_flow -> check accepted-state forms for owner, cashier, and waiter.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/orders/{o_flow}/transition"),
            format!(
                "_csrf={}&to=accepted&expected_version=1",
                owner_a.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let owner_acc = body_text(get(&app, &owner_a, "/dashboard/integrations/orders").await).await;
    assert!(owner_acc.contains(r#"name="to" value="preparing""#));
    assert!(owner_acc.contains(r#"name="to" value="ready""#));
    assert!(owner_acc.contains(r#"name="to" value="cancelled""#));
    for staff in [&cashier, &waiter] {
        let html = body_text(get(&app, staff, "/dashboard/integrations/orders").await).await;
        assert!(!html.contains(r#"name="to" value="preparing""#));
        assert!(html.contains(r#"name="to" value="ready""#));
        assert!(!html.contains(r#"name="to" value="cancelled""#));
    }

    // Preparing -> check preparing-state forms.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/orders/{o_flow}/transition"),
            format!(
                "_csrf={}&to=preparing&expected_version=2",
                owner_a.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let owner_prep = body_text(get(&app, &owner_a, "/dashboard/integrations/orders").await).await;
    assert!(owner_prep.contains(r#"name="to" value="ready""#));
    assert!(owner_prep.contains(r#"name="to" value="cancelled""#));
    let waiter_prep = body_text(get(&app, &waiter, "/dashboard/integrations/orders").await).await;
    assert!(!waiter_prep.contains(r#"name="to" value="ready""#));
    assert!(!waiter_prep.contains(r#"name="to" value="cancelled""#));

    // Ready -> check ready-state forms.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/orders/{o_flow}/transition"),
            format!("_csrf={}&to=ready&expected_version=3", owner_a.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let waiter_ready = body_text(get(&app, &waiter, "/dashboard/integrations/orders").await).await;
    assert!(waiter_ready.contains(r#"name="to" value="completed""#));
    assert!(!waiter_ready.contains(r#"name="to" value="cancelled""#));
    let owner_ready = body_text(get(&app, &owner_a, "/dashboard/integrations/orders").await).await;
    assert!(owner_ready.contains(r#"name="to" value="completed""#));
    assert!(owner_ready.contains(r#"name="to" value="cancelled""#));

    // Complete from dashboard.
    assert_eq!(
        post_form(
            &app,
            &waiter,
            &format!("/dashboard/integrations/orders/{o_flow}/transition"),
            format!(
                "_csrf={}&to=completed&expected_version=4",
                waiter.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let flow_state: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
        .bind(&o_flow)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(flow_state, "completed");

    // Cross-tenant owner cannot transition tenant A's order.
    let (owner_b, _est_b) = owner(&pool, "ext-ui-b").await;
    assert_eq!(
        post_form(
            &app,
            &owner_b,
            &format!("/dashboard/integrations/orders/{o_flow}/transition"),
            format!("_csrf={}&to=ready&expected_version=5", owner_b.csrf_token),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn staff_confirm_cancel_refund_keeps_old_refund_due_and_works_after_expiry() {
    let (_dir, pool, app, cat) = setup().await;
    let (owner_a, est_a) = owner(&pool, "ext-ref").await;
    let (owner_b, _est_b) = owner(&pool, "ext-ref-b").await;
    let cashier = seed_member(&pool, &est_a, "cashier-ref@example.test", "cashier").await;
    grant_connect(&pool, &est_a, &owner_a.account.id, 30).await;
    let (_, prod_a, _) = seed_menu(&pool, &est_a).await;
    let (_ca, tok_a) = issue_token(
        &pool,
        &cat,
        &est_a,
        &owner_a.account.id,
        "Ref",
        &["orders.write"],
    )
    .await;

    let (order_id, payment_id) = create_order(
        &app,
        &tok_a,
        NewExtOrder {
            key: "ref-1",
            ext_ref: "REF-DUE-99",
            prod_id: &prod_a,
            method: "pix_on_delivery",
            change_for: None,
            line_note: None,
        },
    )
    .await;

    // Backdate business_date by 2 days, expire Connect yesterday, then accept & confirm payment.
    sqlx::query("UPDATE orders SET business_date = date('now', '-2 day') WHERE id = ?")
        .bind(&order_id)
        .execute(&pool)
        .await
        .unwrap();
    end_grants(&pool, &est_a, -1).await;

    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/orders/{order_id}/transition"),
            format!(
                "_csrf={}&to=accepted&expected_version=1",
                owner_a.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/orders/{order_id}/payments/{payment_id}/confirm"),
            format!(
                "_csrf={}&method=pix_on_delivery&expected_version=1",
                owner_a.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    // Cashier cannot cancel or refund.
    assert_eq!(
        post_form(
            &app,
            &cashier,
            &format!("/dashboard/integrations/orders/{order_id}/transition"),
            format!(
                "_csrf={}&to=cancelled&expected_version=2&reason_code=item_unavailable",
                cashier.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_form(
            &app,
            &cashier,
            &format!("/dashboard/integrations/orders/{order_id}/payments/{payment_id}/refund"),
            format!(
                "_csrf={}&expected_version=2&amount=45,00&reason_code=order_cancelled",
                cashier.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // Cancel accepted order and run compensation consumer -> refund_due_centavos = 4500.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/orders/{order_id}/transition"),
            format!(
                "_csrf={}&to=cancelled&expected_version=2&reason_code=item_unavailable",
                owner_a.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let consumers = worker::consumers(Enforcement::NotEnforced);
    while dispatch_batch(&pool, &consumers, Utc::now()).await.unwrap() != 0 {}

    // Age the order past 7 days: because refund_due_centavos > 0 it MUST remain visible with warning.
    let old_at = (Utc::now() - Duration::days(10)).to_rfc3339();
    sqlx::query("UPDATE orders SET placed_at = ? WHERE id = ?")
        .bind(&old_at)
        .bind(&order_id)
        .execute(&pool)
        .await
        .unwrap();
    let due_html = body_text(get(&app, &owner_a, "/dashboard/integrations/orders").await).await;
    assert!(due_html.contains("REF-DUE-99"));
    assert!(due_html.contains("delivery.orders.refund_due_warning"));
    let warning = due_html.split("connect-refund-warning").nth(1).unwrap();
    assert!(warning.split("</p>").next().unwrap().contains("45,00"));
    assert!(due_html.contains(&format!(
        "/dashboard/integrations/orders/{order_id}/payments/{payment_id}/refund"
    )));
    assert!(due_html.contains(r#"data-i18n-aria="delivery.orders.refund_amount""#));

    let cashier_due_html =
        body_text(get(&app, &cashier, "/dashboard/integrations/orders").await).await;
    assert!(!cashier_due_html.contains("/refund"));

    // Cross-tenant owner gets 404 on refund.
    assert_eq!(
        post_form(
            &app,
            &owner_b,
            &format!("/dashboard/integrations/orders/{order_id}/payments/{payment_id}/refund"),
            format!(
                "_csrf={}&expected_version=2&amount=45,00&reason_code=order_cancelled",
                owner_b.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Owner records full refund after Connect expiry (connect.order.refund is free / allow).
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/integrations/orders/{order_id}/payments/{payment_id}/refund"),
            format!(
                "_csrf={}&expected_version=2&amount=45,00&reason_code=order_cancelled",
                owner_a.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    let (pay_state, refunded, refund_due): (String, i64, i64) = sqlx::query_as(
        "SELECT state, refunded_centavos, refund_due_centavos FROM order_payments WHERE id = ?",
    )
    .bind(&payment_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pay_state, "refunded");
    assert_eq!(refunded, 4500);
    assert_eq!(refund_due, 0);

    let refund_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_events WHERE establishment_id = ? AND event_type = 'PaymentRefunded'",
    )
    .bind(&est_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(refund_events, 1);

    // Once refunded, the 10-day-old order drops out of the 7-day list.
    let cleared_html = body_text(get(&app, &owner_a, "/dashboard/integrations/orders").await).await;
    assert!(!cleared_html.contains("REF-DUE-99"));
}
