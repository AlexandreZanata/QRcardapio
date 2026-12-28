//! Integration tests for QR POS offline sales JSON endpoint, discards, and offline timestamps.

#[allow(dead_code)]
#[path = "pos/actions.rs"]
mod actions;
#[allow(dead_code)]
#[path = "pos/harness.rs"]
mod harness;
#[path = "commercial/support.rs"]
mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use qrcardapio::domain::commerce::catalog_options::{AddonGroup, AddonOption, ProductVariation};
use qrcardapio::infrastructure::database::queries::{
    addon_groups, addon_options, pos_operators, product_half_and_half, product_variations,
};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

use crate::harness::*;
use crate::support::{get, location, post_form};

async fn post_json_form(
    app: &axum::Router,
    login: &qrcardapio::application::auth::AuthSuccess,
    path: &str,
    form: String,
) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::post(path)
                .header(
                    header::COOKIE,
                    format!("qr_session={}", login.raw_session_token),
                )
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let text = body(res).await;
    let json = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("expected JSON for {path} ({status}): {text} ({e})"));
    (status, json)
}

#[tokio::test]
async fn json_branch_matches_plain_form_request_hash_for_v1_and_v2() {
    let pos = Pos::new("off-hash").await;
    let now = Utc::now().to_rfc3339();
    let simple = pos.product("Coffee", 1000).await;
    let p1 = pos.product("Calabresa", 4000).await;
    let p2 = pos.product("Portuguesa", 4600).await;
    sqlx::query(
        "UPDATE products SET category_id = (SELECT category_id FROM products WHERE id = ?) WHERE id = ?",
    )
    .bind(&p1)
    .bind(&p2)
    .execute(&pos.pool)
    .await
    .unwrap();
    let v1 = ProductVariation {
        id: Uuid::now_v7().to_string(),
        name: "Grande".into(),
        name_en: "Large".into(),
        name_es: "Grande".into(),
        price_centavos: 4000,
        position: 0,
        is_available: true,
    };
    let v2 = ProductVariation {
        id: Uuid::now_v7().to_string(),
        name: "Grande".into(),
        name_en: "Large".into(),
        name_es: "Grande".into(),
        price_centavos: 4600,
        position: 0,
        is_available: true,
    };
    product_variations::save(&pos.pool, &pos.est, &p1, &v1, &now)
        .await
        .unwrap();
    product_variations::save(&pos.pool, &pos.est, &p2, &v2, &now)
        .await
        .unwrap();
    product_half_and_half::set_enabled(&pos.pool, &pos.est, &p1, true, &now)
        .await
        .unwrap();
    product_half_and_half::set_enabled(&pos.pool, &pos.est, &p2, true, &now)
        .await
        .unwrap();

    let grp = AddonGroup {
        id: Uuid::now_v7().to_string(),
        name: "Extras".into(),
        name_en: "Extras".into(),
        name_es: "Extras".into(),
        min_select: 0,
        max_select: 2,
        position: 0,
    };
    addon_groups::save(&pos.pool, &pos.est, &grp, &now)
        .await
        .unwrap();
    addon_groups::link_to_product(&pos.pool, &pos.est, &p1, &grp.id, 0, &now)
        .await
        .unwrap();
    let opt = AddonOption {
        id: Uuid::now_v7().to_string(),
        name: "Borda".into(),
        name_en: "Crust".into(),
        name_es: "Borde".into(),
        price_centavos: 500,
        max_quantity: 1,
        position: 0,
        is_available: true,
    };
    addon_options::save(&pos.pool, &pos.est, &grp.id, &opt, &now)
        .await
        .unwrap();

    let session = pos.open_own(0).await;
    let csrf = &pos.owner.login.csrf_token;

    // 1. Simple sale (v1)
    let plain_v1 = format!(
        "_csrf={csrf}&idempotency_key=v1-html&cash_session_id={}\
         &product_id={simple}&quantity=1&line_discount_kind=none&line_discount_value=0\
         &order_discount_kind=none&order_discount_value=0&discount_reason=\
         &cash_amount=10&cash_tendered=10&complete_now=1",
        session.id
    );
    let json_v1 = plain_v1.replace("v1-html", "v1-json");
    let plain_v1_res =
        post_form(&pos.app, &pos.owner.login, "/dashboard/pos/sales", plain_v1).await;
    assert_eq!(plain_v1_res.status(), StatusCode::SEE_OTHER);
    assert!(location(&plain_v1_res).starts_with("/dashboard/pos/receipts/"));
    let (st, body_v1) =
        post_json_form(&pos.app, &pos.owner.login, "/dashboard/pos/sales", json_v1).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body_v1["outcome"], "registered");
    assert_eq!(body_v1["replayed"], false);

    let hashes_v1: Vec<String> = sqlx::query_scalar(
        "SELECT r.request_hash FROM pos_sale_requests r
         JOIN pos_sales ps ON ps.establishment_id = r.establishment_id AND ps.order_id = r.order_id
         WHERE ps.idempotency_key IN ('v1-html', 'v1-json')",
    )
    .fetch_all(&pos.pool)
    .await
    .unwrap();
    assert_eq!(hashes_v1.len(), 2);
    assert_eq!(hashes_v1[0], hashes_v1[1]);

    // 2. Half with variation, add-on in two lines, mixed tenders (v2).
    // Default half pricing rule is `highest` (4600) + addon (500) + coffee (1000) = 6100.
    let plain_v2 = format!(
        "_csrf={csrf}&idempotency_key=v2-html&cash_session_id={}\
         &product_id={p1}%3A{}&half_product_id={p2}%3A{}&quantity=1&addon={}\
         &line_discount_kind=none&line_discount_value=0\
         &product_id={simple}&quantity=1&line_discount_kind=none&line_discount_value=0\
         &order_discount_kind=none&order_discount_value=0&discount_reason=\
         &cash_amount=31&cash_tendered=40&pix_amount=30&complete_now=1",
        session.id, v1.id, v2.id, opt.id
    );
    let json_v2 = plain_v2.replace("v2-html", "v2-json");
    let plain_v2_res =
        post_form(&pos.app, &pos.owner.login, "/dashboard/pos/sales", plain_v2).await;
    assert_eq!(plain_v2_res.status(), StatusCode::SEE_OTHER);
    assert!(location(&plain_v2_res).starts_with("/dashboard/pos/receipts/"));
    let (st2, body_v2) =
        post_json_form(&pos.app, &pos.owner.login, "/dashboard/pos/sales", json_v2).await;
    assert_eq!(st2, StatusCode::OK, "{body_v2}");
    assert_eq!(body_v2["outcome"], "registered");
    assert_eq!(body_v2["change_centavos"], 900);

    let hashes_v2: Vec<String> = sqlx::query_scalar(
        "SELECT r.request_hash FROM pos_sale_requests r
         JOIN pos_sales ps ON ps.establishment_id = r.establishment_id AND ps.order_id = r.order_id
         WHERE ps.idempotency_key IN ('v2-html', 'v2-json')",
    )
    .fetch_all(&pos.pool)
    .await
    .unwrap();
    assert_eq!(hashes_v2.len(), 2);
    assert_eq!(hashes_v2[0], hashes_v2[1]);
}

#[tokio::test]
async fn replay_closed_drawer_price_change_and_offline_timestamp() {
    let pos = Pos::new("off-flow").await;
    let coffee = pos.product("Coffee", 1000).await;
    let s1 = pos.open_own(0).await;
    let csrf = &pos.owner.login.csrf_token;
    // 10 minutes ago (within 72h window, not future).
    let sold_at =
        (Utc::now() - Duration::minutes(10)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let form = |key: &str, sess: &str, amt: &str, sold: &str| {
        format!(
            "_csrf={csrf}&idempotency_key={key}&cash_session_id={sess}\
             &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0\
             &order_discount_kind=none&order_discount_value=0&discount_reason=\
             &cash_amount={amt}&cash_tendered={amt}&sold_at={sold}&complete_now=1"
        )
    };

    // First send and duplicate replay (with different sold_at -> still replays, hash ignores sold_at!).
    let (st1, first) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("r-1", &s1.id, "10", &sold_at),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    let receipt_id = first["receipt_id"].as_str().unwrap().to_owned();

    // Receipt and session page show "Vendida sem internet às".
    let receipt_html = body(
        get(
            &pos.app,
            &pos.owner.login,
            &format!("/dashboard/pos/receipts/{receipt_id}"),
        )
        .await,
    )
    .await;
    assert!(receipt_html.contains("Vendida sem internet às"));
    let sess_html = body(
        get(
            &pos.app,
            &pos.owner.login,
            &format!("/dashboard/pos/sessions/{}", s1.id),
        )
        .await,
    )
    .await;
    assert!(sess_html.contains("Vendida sem internet às"));

    // Close s1 and replay same key -> still returns first sale with replayed: true.
    let counted = pos.count(&pos.owner, &s1).await.unwrap();
    pos.close(&pos.owner, &counted, [1000, 0, 0], "")
        .await
        .unwrap();
    let (st_rep, replayed) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("r-1", &s1.id, "10", ""),
    )
    .await;
    assert_eq!(st_rep, StatusCode::OK);
    assert_eq!(replayed["replayed"], true);
    assert_eq!(replayed["receipt_id"], receipt_id);

    // Closed drawer before first send -> 409 session_not_open; same key with new open drawer succeeds.
    let (st_closed, err_closed) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("r-2", &s1.id, "10", ""),
    )
    .await;
    assert_eq!(st_closed, StatusCode::CONFLICT);
    assert_eq!(err_closed["key"], "pos.error.session_not_open");

    let s2 = pos.open_own(0).await;
    let (st_moved, moved) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("r-2", &s2.id, "10", ""),
    )
    .await;
    assert_eq!(st_moved, StatusCode::OK);
    assert_eq!(moved["outcome"], "registered");

    // Out-of-range sold_at (> 72h ago or future) is ignored without failing the sale.
    let too_old =
        (Utc::now() - Duration::hours(73)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let future =
        (Utc::now() + Duration::minutes(10)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for (key, bad_ts) in [("old-ts", too_old), ("fut-ts", future)] {
        let (st_ok, ok_json) = post_json_form(
            &pos.app,
            &pos.owner.login,
            "/dashboard/pos/sales",
            form(key, &s2.id, "10", &bad_ts),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK);
        assert_eq!(ok_json["outcome"], "registered");
    }
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_offline_sales WHERE establishment_id = ?")
            .await,
        1
    );

    // Price changed -> tender_mismatch; same key with updated tender succeeds.
    sqlx::query("UPDATE products SET price_centavos = 1500 WHERE id = ?")
        .bind(&coffee)
        .execute(&pos.pool)
        .await
        .unwrap();
    let (st_price, err_price) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("r-3", &s2.id, "10", ""),
    )
    .await;
    assert_eq!(st_price, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err_price["key"], "pos.error.tender_mismatch");

    let (st_fixed, _) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("r-3", &s2.id, "15", ""),
    )
    .await;
    assert_eq!(st_fixed, StatusCode::OK);

    // idempotency_mismatch returns receipt_id.
    let (st_mm, mm) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("r-1", &s1.id, "15", ""),
    )
    .await;
    assert_eq!(st_mm, StatusCode::CONFLICT);
    assert_eq!(mm["key"], "pos.error.idempotency_mismatch");
    assert_eq!(mm["receipt_id"], receipt_id);

    // Without Accept: application/json, plain HTML form still returns 303.
    let html_res = post_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("r-html", &s2.id, "15", ""),
    )
    .await;
    assert_eq!(html_res.status(), StatusCode::SEE_OTHER);
    assert!(location(&html_res).starts_with("/dashboard/pos/receipts/"));
}

#[tokio::test]
async fn discard_rules_and_json_error_contracts() {
    let pos = Pos::new("off-disc").await;
    let other = pos.neighbour("off-disc-other").await;
    let cashier = pos.cashier("csh-disc@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let csh_op = pos_operators::get_by_account(&pos.pool, &pos.est, cashier.id())
        .await
        .unwrap()
        .unwrap();
    let own_op = pos_operators::get_by_account(&pos.pool, &pos.est, pos.owner.id())
        .await
        .unwrap()
        .unwrap();
    let coffee = pos.product("Coffee", 1000).await;
    let session = pos.open_own(0).await;

    // Register one sale to test discarding an already-registered key.
    let registered = pos
        .sell(
            &pos.owner,
            Sale::of(&session, "already-reg", &coffee, vec![pix(1000)]),
        )
        .await
        .unwrap();

    // Discard of already-registered key returns its receipt without inserting a discard row.
    let (st_reg, body_reg) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales/discard",
        format!(
            "_csrf={}&idempotency_key=already-reg&operator_id={}&cash_session_id={}\
             &total_centavos=1000&reason=not_paid",
            pos.owner.login.csrf_token, own_op.id, session.id
        ),
    )
    .await;
    assert_eq!(st_reg, StatusCode::OK);
    assert_eq!(body_reg["outcome"], "registered");
    assert_eq!(body_reg["receipt_id"], registered.receipt_id);
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_discarded_sales WHERE establishment_id = ?")
            .await,
        0
    );

    // Discard once and replay discard idempotently.
    let disc_form = format!(
        "_csrf={}&idempotency_key=disc-key&operator_id={}&cash_session_id={}\
         &total_centavos=1000&reason=typing_error",
        pos.owner.login.csrf_token, own_op.id, session.id
    );
    let (st_d1, b_d1) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales/discard",
        disc_form.clone(),
    )
    .await;
    assert_eq!(st_d1, StatusCode::OK);
    assert_eq!(b_d1["outcome"], "discarded");
    let (st_d2, _) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales/discard",
        disc_form,
    )
    .await;
    assert_eq!(st_d2, StatusCode::OK);
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_discarded_sales WHERE establishment_id = ?")
            .await,
        1
    );

    // Trying to register a discarded key returns 409 pos.error.sale_discarded.
    let (st_sd, b_sd) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        format!(
            "_csrf={}&idempotency_key=disc-key&cash_session_id={}\
             &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0\
             &order_discount_kind=none&order_discount_value=0&discount_reason=\
             &pix_amount=10&complete_now=1",
            pos.owner.login.csrf_token, session.id
        ),
    )
    .await;
    assert_eq!(st_sd, StatusCode::CONFLICT);
    assert_eq!(b_sd["key"], "pos.error.sale_discarded");

    // Cashier cannot discard another operator's sale.
    let (st_other_op, b_other_op) = post_json_form(
        &pos.app,
        &cashier.login,
        "/dashboard/pos/sales/discard",
        format!(
            "_csrf={}&idempotency_key=disc-other&operator_id={}&cash_session_id={}\
             &total_centavos=1000&reason=other",
            cashier.login.csrf_token, own_op.id, session.id
        ),
    )
    .await;
    assert_eq!(st_other_op, StatusCode::FORBIDDEN);
    assert_eq!(b_other_op["key"], "pos.error.discard_other_operator");

    // Other establishment -> 404.
    let (st_404, _) = post_json_form(
        &pos.app,
        &other.owner.login,
        "/dashboard/pos/sales/discard",
        format!(
            "_csrf={}&idempotency_key=disc-cross&operator_id={}&cash_session_id={}\
             &total_centavos=1000&reason=other",
            other.owner.login.csrf_token, csh_op.id, session.id
        ),
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // JSON error contracts: invalid CSRF, wrong operator, locked terminal.
    let (st_csrf, b_csrf) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        "_csrf=wrong&idempotency_key=k".to_owned(),
    )
    .await;
    assert_eq!(st_csrf, StatusCode::FORBIDDEN);
    assert_eq!(b_csrf["key"], "error.invalid_csrf");

    let (st_op, b_op) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        format!(
            "_csrf={}&idempotency_key=k&operator_id=wrong-op",
            pos.owner.login.csrf_token
        ),
    )
    .await;
    assert_eq!(st_op, StatusCode::CONFLICT);
    assert_eq!(b_op["key"], "pos.error.operator_changed");

    let sess_id: String = sqlx::query_scalar(
        "SELECT id FROM sessions WHERE account_id = ? ORDER BY rowid DESC LIMIT 1",
    )
    .bind(pos.owner.id())
    .fetch_one(&pos.pool)
    .await
    .unwrap();
    let expired = (Utc::now() - Duration::minutes(20)).to_rfc3339();
    sqlx::query(
        "INSERT INTO pos_active_operators (session_id, establishment_id, switch_id, operator_id, started_at, last_used_at)
         VALUES (?, ?, 'sw-expired', ?, ?, ?)",
    )
    .bind(&sess_id)
    .bind(&pos.est)
    .bind(&own_op.id)
    .bind(&expired)
    .bind(&expired)
    .execute(&pos.pool)
    .await
    .unwrap();
    let (st_lock, b_lock) = post_json_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        format!("_csrf={}&idempotency_key=k", pos.owner.login.csrf_token),
    )
    .await;
    assert_eq!(st_lock, StatusCode::CONFLICT);
    assert_eq!(b_lock["key"], "pos.error.pin_required");
}

#[tokio::test]
async fn sales_context_returns_json_error_when_module_is_unavailable() {
    let pos = Pos::new("off-ctx-403").await;
    pos.suspend().await;
    let res = pos
        .app
        .clone()
        .oneshot(
            Request::get("/dashboard/pos/sales/context")
                .header(
                    header::COOKIE,
                    format!("qr_session={}", pos.owner.login.raw_session_token),
                )
                .header(header::ACCEPT, "application/json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let content_type = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.starts_with("application/json"),
        "expected JSON content-type, got {content_type}"
    );
    let json: Value = serde_json::from_str(&body(res).await).unwrap();
    assert!(json["key"].as_str().is_some_and(|k| !k.is_empty()));
    assert!(json["message"].as_str().is_some_and(|m| !m.is_empty()));
}

/// The list of sales to resolve is written before the dictionary of the page arrives, so the page
/// itself prints the sentence of every refusal that the browser can store.
#[tokio::test]
async fn the_counter_prints_the_sentence_of_each_refused_sale_and_discard() {
    let pos = Pos::new("off-texts").await;
    let cashier = pos.cashier("csh-texts@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let coffee = pos.product("Coffee", 1000).await;
    let session = pos.open_own(0).await;
    let own_op = pos_operators::get_by_account(&pos.pool, &pos.est, pos.owner.id())
        .await
        .unwrap()
        .unwrap();

    let html = body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await).await;
    let (_, rest) = html.split_once("id=\"pos-terminal-data\">").unwrap();
    let terminal: Value = serde_json::from_str(rest.split_once("</script>").unwrap().0).unwrap();
    let texts = terminal["texts"].as_object().unwrap();
    for (key, text) in texts {
        assert_ne!(text, key, "a key without a sentence");
    }

    let sale = |key: &str, product: &str, session: &str, quantity: &str, pix: &str| {
        format!(
            "idempotency_key={key}&cash_session_id={session}&product_id={product}\
             &quantity={quantity}&line_discount_kind=none&line_discount_value=\
             &order_discount_kind=none&order_discount_value=&pix_amount={pix}&complete_now=1"
        )
    };
    let discard = |operator: &str, reason: &str, total: &str| {
        format!(
            "idempotency_key=k-disc&operator_id={operator}&cash_session_id={}\
             &total_centavos={total}&reason={reason}",
            session.id
        )
    };
    let (sales, discards) = ("/dashboard/pos/sales", "/dashboard/pos/sales/discard");
    let gone = Uuid::now_v7().to_string();
    let register = sale("k-ok", &coffee, &session.id, "1", "10,00");
    let form = format!("_csrf={}&{register}", pos.owner.login.csrf_token);
    let (registered, _) = post_json_form(&pos.app, &pos.owner.login, sales, form).await;
    assert_eq!(registered, StatusCode::OK);

    let refusals = [
        (
            &pos.owner,
            sales,
            sale("k-1", &gone, &session.id, "1", "10,00"),
            "pos.error.product_unavailable",
        ),
        (
            &pos.owner,
            sales,
            sale("k-2", &coffee, &gone, "1", "10,00"),
            "error.not_found",
        ),
        (
            &pos.owner,
            sales,
            sale("k-ok", &coffee, &session.id, "2", "20,00"),
            "pos.error.idempotency_mismatch",
        ),
        (
            &pos.owner,
            sales,
            sale("k-3", &coffee, &session.id, "1", "9,00"),
            "pos.error.tender_mismatch",
        ),
        (
            &pos.owner,
            sales,
            sale("k-4", &coffee, &session.id, "0", "10,00"),
            "pos.error.invalid_quantity",
        ),
        (
            &pos.owner,
            sales,
            sale("", &coffee, &session.id, "1", "10,00"),
            "pos.error.invalid_idempotency_key",
        ),
        (
            &cashier,
            discards,
            discard(&own_op.id, "other", "1000"),
            "pos.error.discard_other_operator",
        ),
        (
            &pos.owner,
            discards,
            discard(&own_op.id, "nothing", "1000"),
            "pos.error.invalid_discard_reason",
        ),
        (
            &pos.owner,
            discards,
            discard(&own_op.id, "other", "-1"),
            "pos.error.invalid_amount",
        ),
        (
            &pos.owner,
            discards,
            discard(&gone, "other", "1000"),
            "error.not_found",
        ),
    ];
    for (member, path, fields, key) in refusals {
        let form = format!("_csrf={}&{fields}", member.login.csrf_token);
        let (status, answer) = post_json_form(&pos.app, &member.login, path, form).await;
        assert!(status.is_client_error(), "{key}: {status}");
        assert_eq!(answer["key"], key);
        assert_eq!(texts.get(key), Some(&answer["message"]), "{key}");
    }
}
