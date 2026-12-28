//! The forms of the counter as a browser fills them: amounts in reais, a count that starts
//! blank, one key per movement form, and the add-ons of a product.

use axum::http::StatusCode;
use chrono::Utc;
use qrcardapio::domain::commerce::catalog_options::{AddonGroup, AddonOption};
use qrcardapio::infrastructure::database::queries::pos_sessions::{self, PosCashSession};
use qrcardapio::infrastructure::database::queries::{addon_groups, addon_options, pos_settings};
use uuid::Uuid;

use crate::harness::*;
use crate::support::{get, location, post_form};

async fn page(pos: &Pos, path: &str) -> String {
    let response = get(&pos.app, &pos.owner.login, path).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    body(response).await
}

/// Posts with a valid CSRF token and returns the status and where the browser goes.
async fn submit(pos: &Pos, path: &str, fields: &str) -> (StatusCode, String) {
    let form = format!("_csrf={}&{fields}", pos.owner.login.csrf_token);
    let response = post_form(&pos.app, &pos.owner.login, path, form).await;
    let status = response.status();
    let target = if status == StatusCode::SEE_OTHER {
        location(&response)
    } else {
        String::new()
    };
    (status, target)
}

fn input<'a>(html: &'a str, name: &str) -> &'a str {
    let at = html.find(&format!("name=\"{name}\"")).unwrap();
    let start = html[..at].rfind('<').unwrap();
    let end = html[at..].find('>').unwrap();
    &html[start..at + end]
}

async fn session(pos: &Pos, id: &str) -> PosCashSession {
    pos_sessions::get(&pos.pool, &pos.est, id)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn setup_opening_and_movements_take_reais_and_a_form_sent_twice_counts_once() {
    let pos = Pos::new("pos-reais").await;
    let settings =
        "discount_threshold=12%2C5&withdrawal_threshold=1.250%2C00&default_printer_width=80mm";
    submit(&pos, "/dashboard/pos/settings", settings).await;
    let saved = pos_settings::get_or_default(&pos.pool, &pos.est)
        .await
        .unwrap();
    assert_eq!(saved.discount_approval_threshold_bps, 1_250);
    assert_eq!(saved.withdrawal_approval_threshold_centavos, 125_000);
    let counter = page(&pos, "/dashboard/pos").await;
    assert!(input(&counter, "discount_threshold").contains("value=\"12,50\""));
    assert!(input(&counter, "withdrawal_threshold").contains("value=\"1250,00\""));

    let open = format!(
        "cash_register_id={}&opening_float=100%2C50",
        pos.register_id
    );
    let (_, path) = submit(&pos, "/dashboard/pos/sessions", &open).await;
    let id = path.rsplit('/').next().unwrap().to_owned();
    assert_eq!(session(&pos, &id).await.opening_float_centavos, 10_050);

    // Sending the rendered form twice moves the cash once.
    let html = page(&pos, &path).await;
    let field = input(&html, "idempotency_key");
    let form_key = field.split('"').rfind(|part| part.len() == 36).unwrap();
    let supply = format!("idempotency_key={form_key}&kind=supply&amount=20&reason=Troco");
    for _ in 0..2 {
        let sent = submit(&pos, &format!("{path}/movements"), &supply).await;
        assert_eq!(sent, (StatusCode::SEE_OTHER, path.clone()));
    }
    assert!(!page(&pos, &path).await.contains(form_key));
    let supplies = "SELECT SUM(amount_centavos) FROM pos_cash_movements WHERE establishment_id = ? AND kind = 'supply'";
    assert_eq!(pos.number(supplies).await, 2_000);
}

#[tokio::test]
async fn a_stock_form_sent_twice_moves_the_stock_once() {
    let pos = Pos::new("pos-stock-twice").await;
    let stock = "/dashboard/pos/stock";
    for name in ["Copo", "Tampa"] {
        let item = format!("name={name}&unit=un&low_stock_threshold=0&initial_units=10");
        submit(&pos, stock, &item).await;
    }
    let html = page(&pos, stock).await;
    let forms: Vec<(&str, &str)> = html
        .split("action=\"/dashboard/pos/stock/")
        .skip(1)
        .map(|form| {
            let id = form.split('/').next().unwrap();
            let key = input(form, "idempotency_key");
            (id, key.split('"').rfind(|part| part.len() == 36).unwrap())
        })
        .collect();
    let [(cup, cup_key), (lid, lid_key)] = forms[..] else {
        panic!("one form per item");
    };
    assert_ne!(cup_key, lid_key);

    let send = async |item: &str, fields: String| {
        submit(&pos, &format!("{stock}/{item}/movements"), &fields).await;
        page(&pos, stock).await
    };
    let loss = format!("idempotency_key={cup_key}&kind=loss&quantity=3&reason=Quebra");
    for _ in 0..2 {
        assert!(send(cup, loss.clone()).await.contains("Copo (7 un)"));
    }
    // A key belongs to one item, kind and quantity.
    for (item, fields) in [
        (cup, loss.replace("quantity=3", "quantity=4")),
        (cup, loss.replace("kind=loss", "kind=entry")),
        (lid, loss.clone()),
        (cup, loss.replace(cup_key, "")),
    ] {
        let html = send(item, fields).await;
        assert!(html.contains("Copo (7 un)") && html.contains("Tampa (10 un)"));
    }
    let entry = format!("idempotency_key={lid_key}&kind=entry&quantity=5&reason=Compra");
    assert!(send(lid, entry).await.contains("Tampa (15 un)"));
    let typed = "SELECT COUNT(*) FROM pos_stock_movements WHERE establishment_id = ? AND idempotency_key IS NOT NULL";
    assert_eq!(pos.number(typed).await, 2);
}

#[tokio::test]
async fn the_count_starts_blank() {
    let pos = Pos::new("pos-blank").await;
    let session = pos.open_own(12_050).await;
    pos.count(&pos.owner, &session).await.unwrap();
    let html = page(&pos, &format!("/dashboard/pos/sessions/{}", session.id)).await;
    for name in ["counted_cash", "counted_pix", "counted_card"] {
        let field = input(&html, name);
        assert!(!field.contains("value="), "{field}");
        assert!(field.contains(" required"), "{field}");
    }
}

#[tokio::test]
async fn a_blank_or_missing_count_is_refused_and_never_taken_as_zero() {
    let pos = Pos::new("pos-uncounted").await;
    let id = pos.open_own(12_050).await.id;
    pos.count(&pos.owner, &session(&pos, &id).await)
        .await
        .unwrap();
    let close = format!("/dashboard/pos/sessions/{id}/close");
    for fields in [
        "counted_cash=120%2C50&counted_pix=&counted_card=0",
        "counted_cash=&counted_pix=0&counted_card=0",
        "counted_cash=120%2C50&counted_card=0",
    ] {
        submit(&pos, &close, &format!("expected_version=2&{fields}")).await;
        assert_eq!(session(&pos, &id).await.state, "counting", "{fields}");
    }
    let counted =
        "expected_version=2&counted_cash=120%2C50&counted_pix=0&counted_card=-1&close_notes=Taxa";
    submit(&pos, &close, counted).await;
    let closed = session(&pos, &id).await;
    assert_eq!(closed.state, "closed");
    assert_eq!(closed.difference_cash_centavos, Some(0));
    assert_eq!(closed.counted_card_centavos, Some(-100));
}

#[tokio::test]
async fn the_receipt_shows_the_session_as_the_session_page_does() {
    let pos = Pos::new("pos-ref").await;
    let coffee = pos.product("Espresso", 1000).await;
    let session = pos.open_own(0).await;
    let sale = Sale::of(&session, "ref", &coffee, vec![pix(1000)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    let reference = session.id[session.id.len() - 8..].to_uppercase();
    for path in [
        format!("/dashboard/pos/receipts/{}", sale.receipt_id),
        format!("/dashboard/pos/sessions/{}", session.id),
        format!("/dashboard/pos/sessions/{}/report", session.id),
    ] {
        let html = page(&pos, &path).await;
        assert!(
            html.contains(&format!("Sessão</span> {reference}")),
            "{path}"
        );
    }

    // The refund field holds what is left, in reais.
    let html = page(&pos, &format!("/dashboard/pos/sessions/{}", session.id)).await;
    let refund = &html[html.find("/refund\"").unwrap()..];
    assert!(input(refund, "amount").contains("value=\"10,00\""));
    let fields = "method=pix&amount=2%2C50&expected_payment_version=2";
    let path = format!("/dashboard/pos/sales/{}/refund", sale.order_id);
    submit(&pos, &path, fields).await;
    assert_eq!(pos.payment(&sale.order_id).await.refunded_centavos, 250);
}

fn option(name: &str, price_centavos: i64, is_available: bool) -> AddonOption {
    AddonOption {
        id: Uuid::now_v7().to_string(),
        name: name.to_owned(),
        name_en: name.to_owned(),
        name_es: name.to_owned(),
        price_centavos,
        position: 0,
        max_quantity: 1,
        is_available,
    }
}

/// Links a group with these options to the product, and `min` of them are required.
async fn group(pos: &Pos, product: &str, name: &str, min: i64, options: &[&AddonOption]) -> String {
    let now = Utc::now().to_rfc3339();
    let group = AddonGroup {
        id: Uuid::now_v7().to_string(),
        name: name.to_owned(),
        name_en: name.to_owned(),
        name_es: name.to_owned(),
        min_select: min,
        max_select: 2,
        position: 0,
    };
    let (pool, est) = (&pos.pool, &pos.est);
    addon_groups::save(pool, est, &group, &now).await.unwrap();
    for option in options {
        addon_options::save(pool, est, &group.id, option, &now)
            .await
            .unwrap();
    }
    addon_groups::link_to_product(pool, est, product, &group.id, 0, &now)
        .await
        .unwrap();
    group.id
}

#[tokio::test]
async fn a_product_with_a_required_choice_is_sold_with_its_add_ons() {
    let pos = Pos::new("pos-addons").await;
    let burger = pos.product("Burger", 2000).await;
    let combo = pos.product("Combo", 3000).await;
    let coffee = pos.product("Espresso", 500).await;
    let (rare, bacon) = (option("Ao ponto", 0, true), option("Bacon", 450, true));
    let sold_out = option("Cheddar", 300, false);
    let required = group(
        &pos,
        &burger,
        "Ponto da carne",
        1,
        &[&rare, &bacon, &sold_out],
    )
    .await;
    // Its only option is unavailable, so the required choice is impossible.
    group(&pos, &combo, "Bebida", 1, &[&sold_out_copy(&sold_out)]).await;
    let session = pos.open_own(0).await;

    let counter = page(&pos, "/dashboard/pos").await;
    assert!(counter.contains(&format!("data-pos-groups=\"{required}\"")));
    assert!(counter.contains(&format!("name=\"addon\" value=\"{}\"", bacon.id)));
    assert!(!counter.contains(&sold_out.id));
    assert!(!counter.contains(&format!("value=\"{combo}\"")));
    assert!(counter.contains("Escolha de 1 a 2 opções."));
    assert!(counter.contains("data-i18n=\"storefront.required_badge\">Obrigatório</span>"));
    assert!(counter.contains("data-max-select=\"2\""));
    // The drawer's day is written as people here write it.
    let day: chrono::NaiveDate = session.business_date.parse().unwrap();
    let written = format!("({})</option>", day.format("%d/%m/%Y"));
    assert!(counter.contains(&written), "{written}");
    let drawer = page(&pos, &format!("/dashboard/pos/sessions/{}", session.id)).await;
    let marked = format!(
        "data-local-date=\"{}\">{}</time>",
        session.business_date,
        day.format("%d/%m/%Y")
    );
    assert!(drawer.contains(&marked), "{marked}");

    let sell = async |form_key: &str, addons: &str, card: &str| {
        let fields = format!(
            "idempotency_key={form_key}&cash_session_id={}\
             &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=\
             &product_id={burger}&quantity=2&line_discount_kind=none&line_discount_value={addons}\
             &order_discount_kind=none&order_discount_value=&card_amount={card}",
            session.id
        );
        submit(&pos, "/dashboard/pos/sales", &fields).await.1
    };
    let chosen = format!("&addon={}&addon={}", rare.id, bacon.id);
    // Without the choice the sale is refused, and the page says what to correct.
    assert_eq!(sell("none", "", "45").await, "/dashboard/pos");
    assert_eq!(sell("short", &chosen, "45").await, "/dashboard/pos");
    let receipt = sell("full", &chosen, "54").await;
    assert!(receipt.starts_with("/dashboard/pos/receipts/"), "{receipt}");
    let printed = page(&pos, &receipt).await;
    assert!(printed.contains("2x Burger"));
    assert!(printed.contains("+ Ao ponto, Bacon") || printed.contains("+ Bacon, Ao ponto"));
    let order: String = sqlx::query_scalar("SELECT order_id FROM pos_sales")
        .fetch_one(&pos.pool)
        .await
        .unwrap();
    let ticket = page(&pos, &format!("/dashboard/pos/sales/{order}/ticket")).await;
    assert!(ticket.contains("Bacon"));

    let missing = Sale::of(&session, "missing", &burger, vec![card(2000)]);
    let missing = pos.sell(&pos.owner, missing).await;
    assert_eq!(key(missing), "pos.error.invalid_addons");
    let gone = Sale::of(&session, "gone", "unknown", vec![card(2000)]);
    let gone = pos.sell(&pos.owner, gone).await;
    assert_eq!(key(gone), "pos.error.product_unavailable");
}

fn sold_out_copy(of: &AddonOption) -> AddonOption {
    AddonOption {
        id: Uuid::now_v7().to_string(),
        ..of.clone()
    }
}
