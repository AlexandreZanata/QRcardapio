//! Counter pages and forms through the router: the real sale form, CSRF, isolation,
//! lifecycle, and the non-fiscal wording of everything printed.

use axum::http::StatusCode;
use chrono::Utc;
use qrcardapio::app::{AppState, build_router};
use qrcardapio::domain::commerce::catalog_options::ProductVariation;
use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::infrastructure::database::queries::{pos_tenders, product_variations};
use uuid::Uuid;

use crate::harness::*;
use crate::support::{config, get, location, post_form};

async fn page(pos: &Pos, path: &str) -> String {
    let response = get(&pos.app, &pos.owner.login, path).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    let policy = response.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(policy.contains("script-src 'self'"));
    assert_eq!(response.headers()["cache-control"], "no-store", "{path}");
    let html = body(response).await;
    assert!(!html.contains("style="), "{path}");
    // A key that has no translation is shown as the key itself.
    assert!(!html.contains(">pos."), "{path}");
    html
}

#[tokio::test]
async fn the_counter_form_registers_every_line_it_shows() {
    let pos = Pos::new("pos-form").await;
    let coffee = pos.product("Espresso", 1000).await;
    let acai = pos.product("Acai", 1500).await;
    let large = ProductVariation {
        id: Uuid::now_v7().to_string(),
        name: "Grande".to_owned(),
        name_en: "Large".to_owned(),
        name_es: "Grande".to_owned(),
        price_centavos: 2200,
        position: 0,
        is_available: true,
    };
    let now = Utc::now().to_rfc3339();
    product_variations::save(&pos.pool, &pos.est, &acai, &large, &now)
        .await
        .unwrap();
    let session = pos.open_own(0).await;

    // The product with variations is offered as the variation, and never as itself.
    let counter = page(&pos, "/dashboard/pos").await;
    assert!(counter.contains(&format!("value=\"{coffee}\"")));
    assert!(counter.contains(&format!("value=\"{acai}:{}\"", large.id)));
    assert!(!counter.contains(&format!("value=\"{acai}\"")));
    assert!(counter.contains("Acai (Grande)"));
    let searched = page(&pos, "/dashboard/pos?q=nothing").await;
    assert!(searched.contains("name=\"q\""));

    // Two lines and an unused one: 2 x 1000 - 100 + 2200, split over cash and card.
    let form = |amount: &str| {
        format!(
            "_csrf={}&idempotency_key=form-1&cash_session_id={}\
             &product_id={coffee}&quantity=2&line_discount_kind=fixed&line_discount_value=1%2C00\
             &product_id={acai}%3A{}&quantity=1&line_discount_kind=none&line_discount_value=0\
             &product_id=&quantity=1&line_discount_kind=none&line_discount_value=0\
             &order_discount_kind=none&order_discount_value=0&discount_reason=\
             &cash_amount={amount}&cash_tendered=50\
             &pix_amount=&card_amount=11%2C00&complete_now=1",
            pos.owner.login.csrf_token, session.id, large.id
        )
    };
    // The browser cannot lower the total: the server prices the sale again.
    let short = post_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("29%2C99"),
    )
    .await;
    assert_eq!(location(&short), "/dashboard/pos");
    let sold = post_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        form("30"),
    )
    .await;
    assert_eq!(sold.status(), StatusCode::SEE_OTHER);
    let receipt = location(&sold);
    assert!(receipt.starts_with("/dashboard/pos/receipts/"), "{receipt}");

    let order_id: String =
        sqlx::query_scalar("SELECT order_id FROM pos_sales WHERE establishment_id = ?")
            .bind(&pos.est)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
    let tenders = pos_tenders::list_for_order(&pos.pool, &pos.est, &order_id)
        .await
        .unwrap();
    let tenders: Vec<_> = tenders
        .iter()
        .map(|tender| (tender.method.as_str(), tender.amount_centavos))
        .collect();
    assert_eq!(tenders, [("cash", 3000), ("card", 1100)]);

    for path in [&receipt, &format!("/dashboard/pos/sales/{order_id}/ticket")] {
        let printed = page(&pos, path).await;
        assert!(printed.contains("2x Espresso"), "{path}");
        assert!(printed.contains("1x Acai (Grande)"), "{path}");
    }
    let detail = page(&pos, &format!("/dashboard/pos/sessions/{}", session.id)).await;
    assert!(detail.contains("name=\"expected_payment_version\""));
    page(
        &pos,
        &format!("/dashboard/pos/sessions/{}/report", session.id),
    )
    .await;
    page(&pos, "/dashboard/pos/stock").await;
}

#[tokio::test]
async fn printed_documents_say_they_are_not_fiscal_in_three_languages() {
    let pos = Pos::new("pos-print").await;
    let coffee = pos.product("Espresso", 1000).await;
    let session = pos.open_own(0).await;
    let sale = Sale::of(&session, "print", &coffee, vec![pix(1000)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    for (locale, label) in [
        ("pt-BR", "Documento sem valor fiscal"),
        ("en", "Non-fiscal document"),
        ("es", "Documento sin valor fiscal"),
    ] {
        for path in [
            format!("/dashboard/pos/receipts/{}?lang={locale}", sale.receipt_id),
            format!(
                "/dashboard/pos/sales/{}/ticket?lang={locale}",
                sale.order_id
            ),
        ] {
            let printed = page(&pos, &path).await;
            assert!(printed.contains(label), "{path}");
            assert!(!printed.contains("+00:00"), "{path}");
            let printed = printed.to_lowercase();
            for fiscal in ["cupom fiscal", "nfc-e", "nfce", "redução z", "sat/cf-e"] {
                assert!(!printed.contains(fiscal), "{path}: {fiscal}");
            }
        }
    }

    // What was handed over explains the change.
    let split = Sale::of(&session, "change", &coffee, vec![cash(400, 1000), pix(600)]);
    let split = pos.sell(&pos.owner, split).await.unwrap();
    let printed = page(
        &pos,
        &format!("/dashboard/pos/receipts/{}", split.receipt_id),
    )
    .await;
    assert!(printed.contains("Recebido em dinheiro"));
    assert!(printed.contains("Troco"));

    let reprint = format!("/dashboard/pos/receipts/{}/reprint", sale.receipt_id);
    let csrf = format!("_csrf={}", pos.owner.login.csrf_token);
    let copy = post_form(&pos.app, &pos.owner.login, &reprint, csrf).await;
    let copy = page(&pos, &location(&copy)).await;
    assert!(copy.contains("CÓPIA / REIMPRESSÃO"));
}

#[tokio::test]
async fn every_post_refuses_a_wrong_csrf_token() {
    let pos = Pos::new("pos-csrf").await;
    let coffee = pos.product("Espresso", 1000).await;
    let session = pos.open_own(1_000).await;
    let sale = Sale::of(&session, "csrf", &coffee, vec![cash(1000, 1000)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    let (session, order, receipt) = (&session.id, &sale.order_id, &sale.receipt_id);
    let before = pos
        .number("SELECT COUNT(*) FROM domain_events WHERE establishment_id = ?")
        .await;
    for (path, fields) in [
        (
            "settings".to_owned(),
            "&discount_threshold=1&withdrawal_threshold=1&default_printer_width=58mm",
        ),
        ("pin".to_owned(), "&pin=4829&pin_confirm=4829"),
        ("pin/settings".to_owned(), "&idle_minutes=15"),
        ("operator/switch".to_owned(), "&operator_id=x&pin=4829"),
        ("operators/x/pin/clear".to_owned(), ""),
        (
            "sales/discard".to_owned(),
            "&idempotency_key=x&operator_id=x&cash_session_id=x&total_centavos=1&reason=other",
        ),
        ("operators".to_owned(), "&account_id=x&display_code=X"),
        ("operators/x/toggle".to_owned(), ""),
        ("registers".to_owned(), "&name=Hack"),
        ("registers/x/toggle".to_owned(), ""),
        ("sessions".to_owned(), "&cash_register_id=x&opening_float=0"),
        (
            format!("sessions/{session}/movements"),
            "&idempotency_key=x&kind=withdrawal&amount=1&reason=x",
        ),
        (format!("sessions/{session}/count"), "&expected_version=1"),
        (
            format!("sessions/{session}/reopen"),
            "&expected_version=1&reason=x",
        ),
        (
            format!("sessions/{session}/close"),
            "&expected_version=1&counted_cash=0&counted_pix=0&counted_card=0&close_notes=",
        ),
        ("sales".to_owned(), "&idempotency_key=x"),
        (format!("sales/{order}/advance"), "&expected_version=1"),
        (format!("sales/{order}/cancel"), ""),
        (
            format!("sales/{order}/refund"),
            "&method=cash&amount=1&expected_payment_version=2",
        ),
        (format!("receipts/{receipt}/reprint"), ""),
        ("stock".to_owned(), "&name=Copo&unit=un"),
        (
            "stock/x/movements".to_owned(),
            "&idempotency_key=x&kind=entry&quantity=1&reason=x",
        ),
    ] {
        let path = format!("/dashboard/pos/{path}");
        let refused = post_form(
            &pos.app,
            &pos.owner.login,
            &path,
            format!("_csrf=wrong{fields}"),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM domain_events WHERE establishment_id = ?")
            .await,
        before
    );
}

#[tokio::test]
async fn pages_of_another_establishment_are_not_found_and_export_is_for_the_owner() {
    let pos = Pos::new("pos-pages").await;
    let other = pos.neighbour("pos-other-pages").await;
    let coffee = pos.product("Espresso", 1000).await;
    let session = pos.open_own(0).await;
    let sale = Sale::of(&session, "page", &coffee, vec![pix(1000)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    for path in [
        format!("/dashboard/pos/sessions/{}", session.id),
        format!("/dashboard/pos/sessions/{}/report", session.id),
        format!("/dashboard/pos/receipts/{}", sale.receipt_id),
        format!("/dashboard/pos/sales/{}/ticket", sale.order_id),
    ] {
        let response = get(&pos.app, &other.owner.login, &path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }

    let cashier = pos.cashier("cashier-pages@example.test").await;
    let export = "/dashboard/pos/export";
    let denied = get(&pos.app, &cashier.login, export).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let own = body(get(&pos.app, &pos.owner.login, export).await).await;
    assert!(own.contains(&sale.order_id));
    assert!(!own.contains("@example.test"));
    let theirs = body(get(&pos.app, &other.owner.login, export).await).await;
    assert!(!theirs.contains(&sale.order_id));
}

#[tokio::test]
async fn development_lifecycle_closes_the_pages_and_the_forms() {
    let mut pos = Pos::new("pos-closed").await;
    let session = pos.open_own(0).await;
    // The compiled catalog keeps POS in development.
    pos.app = build_router(
        AppState::new(config(&pos.dir, true), pos.pool.clone())
            .with_commercial_catalog(pos_catalog(Lifecycle::Development)),
    );
    let owner = &pos.owner.login;
    for path in [
        "/dashboard/pos".to_owned(),
        "/dashboard/pos/stock".to_owned(),
        "/dashboard/pos/export".to_owned(),
        format!("/dashboard/pos/sessions/{}", session.id),
    ] {
        let response = get(&pos.app, owner, &path).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let csrf = &owner.csrf_token;
    let count = format!("/dashboard/pos/sessions/{}/count", session.id);
    let form = format!("_csrf={csrf}&expected_version=1");
    let refused = post_form(&pos.app, owner, &count, form).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn manager_password_attempts_are_limited_per_member() {
    let pos = Pos::new("pos-guess").await;
    let cashier = pos.cashier("cashier-guess@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let session = pos.open(&cashier, &pos.register_id, 1_000).await.unwrap();
    let path = format!("/dashboard/pos/sessions/{}/movements", session.id);
    let mut statuses = Vec::new();
    // One attempt comes back every 12 seconds, so a slow machine may need more than six.
    while statuses.len() < 12 && statuses.last() != Some(&StatusCode::TOO_MANY_REQUESTS) {
        let form = format!(
            "_csrf={}&idempotency_key=guess&kind=withdrawal&amount=600&reason=x\
             &approver_email=pos-guess%40example.test&approver_password=WrongPassword123",
            cashier.login.csrf_token
        );
        let response = post_form(&pos.app, &cashier.login, &path, form).await;
        statuses.push(response.status());
    }
    assert_eq!(statuses[..5], [StatusCode::SEE_OTHER; 5]);
    assert_eq!(statuses.last(), Some(&StatusCode::TOO_MANY_REQUESTS));
}
