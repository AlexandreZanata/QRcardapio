//! What staff see and can do with the rating of a customer whose data was erased.

use super::*;

const LIST: &str = "/dashboard/delivery/ratings";

struct Panel<'a> {
    app: &'a Router,
    shop: &'a Shop,
}

impl Panel<'_> {
    async fn page(&self, path: &str) -> String {
        body(get(self.app, &self.shop.owner, path).await).await
    }

    async fn rate(&self, order: &CompletedOrder, stars: i64) {
        let response = post_json(
            self.app,
            &self.shop.api(&format!("orders/{}/rating", order.public_id)),
            &json!({ "cancel_token": order.cancel_token, "stars": stars, "comment": "Frio" }),
            fixture::ORIGIN,
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    async fn reply(&self, order: &CompletedOrder, text: &str) -> axum::response::Response {
        submit(
            self.app,
            &self.shop.owner,
            &format!("{LIST}/{}/reply", order.order_id),
            &format!("reply={text}"),
        )
        .await
    }

    async fn erase_customer(&self, h: &support::Harness, order: &CompletedOrder) {
        let customer =
            delivery_orders::get_customer_id_for_order(&h.pool, &self.shop.id, &order.order_id)
                .await
                .unwrap()
                .unwrap();
        let response = submit(
            self.app,
            &self.shop.owner,
            &format!("/dashboard/customers/{customer}/erase"),
            "confirm=1",
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }
}

#[tokio::test]
async fn an_erased_customer_leaves_no_pending_reply_and_a_late_reply_is_explained() {
    let h = harness(false).await;
    let app = preview_router(&h).await;
    let shop = Shop::create(&h, "delivery-ratings-erased", 0).await;
    grant_preview(&h, &shop).await;
    let zone = shop.create_zone(&h, &app).await;
    shop.publish(&app).await;
    let panel = Panel {
        app: &app,
        shop: &shop,
    };

    let unanswered = place_and_complete(&h, &app, &shop, &zone).await;
    let answered = place_and_complete(&h, &app, &shop, &zone).await;
    panel.rate(&unanswered, 1).await;
    panel.rate(&answered, 2).await;
    assert_eq!(
        panel.reply(&answered, "Desculpe").await.status(),
        StatusCode::SEE_OTHER
    );
    let orders = panel.page("/dashboard/delivery/orders").await;
    assert!(orders.contains("rating-alert-badge\">1<"));
    let reply_form = |order: &CompletedOrder| format!("{LIST}/{}/reply", order.order_id);
    let before = panel.page(LIST).await;
    assert!(before.contains(&reply_form(&unanswered)));
    assert!(before.contains(&reply_form(&answered)));
    assert!(!before.contains("delivery.ratings.reply_closed"));

    panel.erase_customer(&h, &unanswered).await;
    panel.erase_customer(&h, &answered).await;

    // Nothing asks for an answer that cannot be given.
    let orders = panel.page("/dashboard/delivery/orders").await;
    assert!(!orders.contains("rating-alert-badge"));
    assert_eq!(
        delivery_ratings::count_low_unanswered(&h.pool, &shop.id)
            .await
            .unwrap(),
        0
    );
    let pending = panel.page(&format!("{LIST}?filter=unanswered")).await;
    assert!(pending.contains("delivery.ratings.empty_filtered"));

    // Both ratings stay in the list, with the reason instead of a form.
    let after = panel.page(LIST).await;
    assert_eq!(after.matches("delivery.ratings.reply_closed").count(), 2);
    assert!(after.contains("Os dados deste cliente foram apagados."));
    assert!(!after.contains(&reply_form(&unanswered)));
    assert!(!after.contains(&reply_form(&answered)));
    assert!(!after.contains("rating-card-low"));

    // A page opened before the erasure still sends its form.
    let late = panel.reply(&unanswered, "Nova+tentativa").await;
    assert_eq!(late.status(), StatusCode::SEE_OTHER);
    assert_eq!(support::location(&late), LIST);
    let flash = late
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with("qr_flash="))
        .and_then(|value| value.split(';').next())
        .unwrap()
        .to_owned();
    let request = axum::http::Request::get(LIST)
        .header(
            header::COOKIE,
            format!("qr_session={}; {flash}", shop.owner.raw_session_token),
        )
        .body(axum::body::Body::empty())
        .unwrap();
    let explained = body(
        tower::ServiceExt::oneshot(app.clone(), request)
            .await
            .unwrap(),
    )
    .await;
    assert!(explained.contains("Sua resposta não foi salva"));
    let stored = delivery_ratings::get_for_order(&h.pool, &shop.id, &unanswered.order_id)
        .await
        .unwrap()
        .unwrap();
    assert!(stored.reply.is_empty());
}
