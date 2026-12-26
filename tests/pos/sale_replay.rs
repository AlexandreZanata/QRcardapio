//! The sale form sent again: the same content is the same sale, and other content is refused.

use axum::http::StatusCode;
use qrcardapio::domain::commerce::order::OrderAddonSelection;
use qrcardapio::domain::pos::DiscountInput;

use crate::harness::*;
use crate::support::{get, location, post_form};
use crate::table_bills::expected_cash;

const SALES: &str = "SELECT COUNT(*) FROM pos_sales WHERE establishment_id = ?";
const OTHER_CONTENT: &str = "pos.error.idempotency_mismatch";

#[tokio::test]
async fn a_key_with_other_content_is_refused_and_the_same_content_is_replayed() {
    let pos = Pos::new("pos-resend").await;
    let coffee = pos.product("Espresso", 1_000).await;
    let cake = pos.product("Bolo", 2_500).await;
    let session = pos.open_own(0).await;
    let second = pos.register("Caixa 2").await;
    let second = pos.open(&pos.owner, &second, 0).await.unwrap();
    let sale = |session| Sale::of(session, "form", &coffee, vec![cash(1_000, 2_000)]);
    let first = pos.sell(&pos.owner, sale(&session)).await.unwrap();
    assert!(!first.replayed);

    let mut more = sale(&session);
    more.lines.push(line(&cake, 1, DiscountInput::None));
    more.tenders = vec![cash(3_500, 3_500)];
    let mut quantity = sale(&session);
    quantity.lines = vec![line(&coffee, 2, DiscountInput::None)];
    let mut addon = sale(&session);
    addon.lines[0].selection.addons = vec![OrderAddonSelection {
        option_id: "extra".to_owned(),
        quantity: 1,
    }];
    let mut line_discount = sale(&session);
    line_discount.lines = vec![line(&coffee, 1, DiscountInput::FixedCentavos(100))];
    let mut order_discount = sale(&session);
    order_discount.order_discount = DiscountInput::BasisPoints(100);
    let mut method = sale(&session);
    method.tenders = vec![pix(1_000)];
    let mut change = sale(&session);
    change.tenders = vec![cash(1_000, 5_000)];
    for (what, other) in [
        ("line added", more),
        ("quantity", quantity),
        ("add-on", addon),
        ("line discount", line_discount),
        ("order discount", order_discount),
        ("method", method),
        ("cash handed over", change),
        ("session", sale(&second)),
        ("left in progress", sale(&session).kept_open()),
    ] {
        assert_eq!(
            key(pos.sell(&pos.owner, other).await),
            OTHER_CONTENT,
            "{what}"
        );
    }

    // What the form shows as empty is the same content, and so is a retry after the closing.
    let mut again = sale(&session);
    again.tenders.push(pix(0));
    let again = pos.sell(&pos.owner, again).await.unwrap();
    assert!(again.replayed);
    assert_eq!(again.receipt_id, first.receipt_id);
    pos.count(&pos.owner, &session).await.unwrap();
    let late = pos.sell(&pos.owner, sale(&session)).await.unwrap();
    assert_eq!((late.replayed, &late.order_id), (true, &first.order_id));
    assert_eq!(pos.number(SALES).await, 1);
    assert_eq!(expected_cash(&pos, &session.id).await, 1_000);
}

#[tokio::test]
async fn a_sale_stored_before_its_content_was_kept_is_still_replayed() {
    let pos = Pos::new("pos-resend-old").await;
    let coffee = pos.product("Espresso", 1_000).await;
    let session = pos.open_own(0).await;
    let sale = || Sale::of(&session, "form", &coffee, vec![cash(1_000, 1_000)]);
    let first = pos.sell(&pos.owner, sale()).await.unwrap();
    sqlx::query("DELETE FROM pos_sale_requests WHERE establishment_id = ?")
        .bind(&pos.est)
        .execute(&pos.pool)
        .await
        .unwrap();
    let again = pos.sell(&pos.owner, sale()).await.unwrap();
    assert_eq!((again.replayed, again.order_id), (true, first.order_id));
}

#[tokio::test]
async fn the_sale_form_is_sent_once_and_a_refused_one_can_be_corrected() {
    let pos = Pos::new("pos-resend-form").await;
    let coffee = pos.product("Espresso", 1_000).await;
    let cake = pos.product("Bolo", 2_500).await;
    let session = pos.open_own(0).await;
    let counter = async || body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await).await;
    let rendered_key = |html: &str| {
        let (_, rest) = html
            .split_once("name=\"idempotency_key\" value=\"")
            .unwrap();
        rest.split_once('"').unwrap().0.to_owned()
    };
    let form = |key: &str, lines: &str, cash: &str| {
        format!(
            "_csrf={}&idempotency_key={key}&cash_session_id={}{lines}\
             &order_discount_kind=none&order_discount_value=0&discount_reason=\
             &cash_amount={cash}&cash_tendered={cash}&pix_amount=&card_amount=&complete_now=1",
            pos.owner.login.csrf_token, session.id
        )
    };
    let one =
        format!("&product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0");
    let two =
        format!("{one}&product_id={cake}&quantity=1&line_discount_kind=none&line_discount_value=0");
    let send = async |form: String| {
        let sent = post_form(&pos.app, &pos.owner.login, "/dashboard/pos/sales", form).await;
        assert_eq!(sent.status(), StatusCode::SEE_OTHER);
        let flash = sent.headers()["set-cookie"].to_str().unwrap().to_owned();
        (location(&sent), flash)
    };

    let html = counter().await;
    let (_, tag) = html.split_once("action=\"/dashboard/pos/sales\"").unwrap();
    // Without a time the form would stay dead after a slow submission is stopped.
    let tag = tag.split_once('>').unwrap().0;
    assert!(tag.contains("data-submit-once=\"3000\""), "{tag}");
    let shown = rendered_key(&html);

    // A refusal leads to a page with another key, where the corrected sale goes through.
    let (back, flash) = send(form(&shown, &one, "9")).await;
    assert_eq!(back, "/dashboard/pos");
    assert!(flash.contains("pos.error.tender_mismatch"), "{flash}");
    let shown = rendered_key(&counter().await);
    let (receipt, _) = send(form(&shown, &one, "10")).await;
    assert!(receipt.starts_with("/dashboard/pos/receipts/"));
    // Sent again as it was, after a stopped page load, it opens the same receipt.
    let (again, flash) = send(form(&shown, &one, "10")).await;
    assert_eq!(again, receipt);
    assert!(flash.contains("pos.flash.sale_replayed"), "{flash}");

    // The same page sent again with one more item is not taken for the first sale.
    let (back, flash) = send(form(&shown, &two, "35")).await;
    assert_eq!(back, "/dashboard/pos");
    assert!(flash.contains(OTHER_CONTENT), "{flash}");
    let next = rendered_key(&counter().await);
    assert_ne!(next, shown);
    assert!(send(form(&next, &two, "35")).await.1.contains("ok"));
    assert_eq!(pos.number(SALES).await, 2);
}
