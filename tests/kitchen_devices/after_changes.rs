//! Sold out in cases where the draft, the public menu and the channels disagree, boards that follow
//! changes made elsewhere, and screens that nobody is watching.

use super::*;

struct Kitchen {
    _dir: TempDir,
    pool: SqlitePool,
    state: AppState,
    app: Router,
    owner: qrcardapio::application::auth::AuthSuccess,
    est: String,
    category: String,
    product: String,
    station: String,
}

/// A clean published menu, the three channels on sale and one ticket on the board.
async fn kitchen(slug: &str, menu_ends: &str) -> Kitchen {
    let (dir, pool, state, app) = setup(Lifecycle::InternalPreview).await;
    let (login, est) = owner(&pool, slug).await;
    let by = &login.account.id;
    grant_kitchen(&pool, &est, by).await;
    grant_module(&pool, &est, "menu", "courtesy", "-30 day", menu_ends, by).await;
    for module in ["delivery", "tables"] {
        let kind = "internal_preview";
        grant_module(&pool, &est, module, kind, "-1 day", "+30 day", by).await;
    }
    let (category, product) = seed_category_and_product(&pool, &est, "X-Salada", 2200).await;
    let station = stations::create_station(
        &pool,
        StationInput {
            establishment_id: &est,
            sector_id: None,
            name: "Chapa",
            is_default: true,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 0,
        },
    )
    .await
    .unwrap();
    let settings = CommercialSettings {
        pickup: true,
        ..CommercialSettings::default()
    };
    business_hours::save_settings(&pool, &est, &settings)
        .await
        .unwrap();
    let now = Utc::now().to_rfc3339();
    for channel in ["storefront", "table", "counter"] {
        catalog_snapshots::publish(&pool, &est, channel, &now)
            .await
            .unwrap();
    }
    publish_establishment(&pool, &state.config, &state.publish_locks, &est)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    kitchen_tickets::insert_ticket_with_items_in(
        &mut tx,
        kitchen_tickets::NewTicket {
            establishment_id: &est,
            station_id: &station,
            order_id: None,
            order_number: None,
            source: "manual",
            label: "Mesa 1",
            notes: "",
            priority: 0,
            promised_at: None,
            created_at: &now,
        },
        &[kitchen_tickets::NewTicketItem {
            order_item_id: None,
            product_id: Some(&product),
            item_name: "X-Salada",
            quantity: 1,
            notes: "",
        }],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Kitchen {
        _dir: dir,
        pool,
        state,
        app,
        owner: login,
        est,
        category,
        product,
        station,
    }
}

impl Kitchen {
    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> axum::response::Response {
        let mut pairs = vec![("_csrf", self.owner.csrf_token.as_str())];
        pairs.extend_from_slice(fields);
        let request = post_form_with_cookie(path, &session_cookie(&self.owner), None, &pairs);
        self.app.clone().oneshot(request).await.unwrap()
    }

    /// Presses "sold out" and returns the message shown afterwards.
    async fn sold_out(&self) -> String {
        let path = format!("/dashboard/kitchen/products/{}/availability", self.product);
        let back = format!("/dashboard/kitchen/display/{}", self.station);
        let answer = self
            .post(&path, &[("available", "0"), ("return_to", &back)])
            .await;
        assert_eq!(answer.status(), StatusCode::SEE_OTHER);
        let flash = answer.headers()[header::SET_COOKIE].to_str().unwrap();
        ["availability_menu_pending", "availability_updated"]
            .into_iter()
            .find(|key| flash.contains(key))
            .unwrap_or_else(|| panic!("unexpected message {flash}"))
            .to_owned()
    }

    async fn menu(&self) -> (i64, bool) {
        sqlx::query_as(
            "SELECT published_version, has_unpublished_changes FROM establishments WHERE id = ?",
        )
        .bind(&self.est)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn channels_sell(&self) -> Vec<bool> {
        let mut selling = Vec::new();
        for channel in ["storefront", "table", "counter"] {
            let snapshot = catalog_snapshots::current(&self.pool, &self.est, channel)
                .await
                .unwrap()
                .unwrap();
            let content = snapshot.decode().unwrap();
            selling.push(content.product(&self.product).unwrap().is_available);
        }
        selling
    }

    /// Asks for the board with an ETag, as an open screen does.
    async fn poll(&self, etag: &str) -> (StatusCode, String, String) {
        let answer = self
            .app
            .clone()
            .oneshot(
                Request::get(format!("/dashboard/kitchen/display/{}/board", self.station))
                    .header(header::COOKIE, session_cookie(&self.owner))
                    .header(header::IF_NONE_MATCH, etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = answer.status();
        let etag = match answer.headers().get(header::ETAG) {
            Some(new) => new.to_str().unwrap().to_owned(),
            None => etag.to_owned(),
        };
        (status, etag, body_text(answer).await)
    }
}

#[tokio::test]
async fn an_expired_menu_is_not_republished_and_every_press_says_so() {
    let kitchen = kitchen("sold-expired", "-1 day").await;
    assert_eq!(kitchen.menu().await, (1, false));
    for _ in 0..2 {
        assert_eq!(kitchen.sold_out().await, "availability_menu_pending");
        assert_eq!(kitchen.menu().await, (1, true));
        assert_eq!(kitchen.channels_sell().await, [false; 3]);
    }
}

#[tokio::test]
async fn a_menu_that_already_shows_the_change_is_not_reported_as_pending() {
    let kitchen = kitchen("sold-clean", "+30 day").await;
    let toggle = format!("/dashboard/products/{}/toggle", kitchen.product);
    assert_eq!(kitchen.post(&toggle, &[]).await.status(), 303);
    let locks = &kitchen.state.publish_locks;
    publish_establishment(&kitchen.pool, &kitchen.state.config, locks, &kitchen.est)
        .await
        .unwrap();
    assert_eq!(kitchen.menu().await, (2, false));
    assert_eq!(kitchen.sold_out().await, "availability_updated");
    assert_eq!(kitchen.menu().await, (2, false));
    assert_eq!(kitchen.channels_sell().await, [false; 3]);
}

#[tokio::test]
async fn a_product_deleted_from_the_menu_can_still_be_stopped_in_the_channels() {
    let kitchen = kitchen("sold-deleted", "+30 day").await;
    let delete = format!("/dashboard/products/{}/delete", kitchen.product);
    assert_eq!(kitchen.post(&delete, &[]).await.status(), 303);
    assert_eq!(kitchen.channels_sell().await, [true; 3]);
    let (_, etag, board) = kitchen.poll("\"\"").await;
    assert!(board.contains("data-soldout-confirm="));

    // The public menu still shows the deleted product until the owner publishes.
    assert_eq!(kitchen.sold_out().await, "availability_menu_pending");
    assert_eq!(kitchen.channels_sell().await, [false; 3]);
    let (status, _, board) = kitchen.poll(&etag).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!board.contains("data-soldout-confirm="));

    let path = format!(
        "/dashboard/kitchen/products/{}/availability",
        kitchen.product
    );
    let again = kitchen.post(&path, &[("available", "0")]).await;
    assert_eq!(again.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn open_boards_follow_products_and_catalogs_changed_elsewhere() {
    let kitchen = kitchen("board-follows", "+30 day").await;
    let (_, mut etag, _) = kitchen.poll("\"\"").await;
    assert_eq!(kitchen.poll(&etag).await.0, StatusCode::NOT_MODIFIED);

    let edited = kitchen
        .app
        .clone()
        .oneshot(
            Request::post(format!("/dashboard/products/{}", kitchen.product))
                .header(header::COOKIE, session_cookie(&kitchen.owner))
                .header(
                    header::CONTENT_TYPE,
                    "multipart/form-data; boundary=BOUNDARY",
                )
                .body(Body::from(
                    [
                        ("_csrf", kitchen.owner.csrf_token.as_str()),
                        ("category_id", &kitchen.category),
                        ("name", "X-Salada"),
                        ("price", "22,00"),
                        ("is_visible", "on"),
                    ]
                    .map(|(name, value)| {
                        format!("--BOUNDARY\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                    })
                    .concat()
                        + "--BOUNDARY--\r\n",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(edited.status(), StatusCode::SEE_OTHER);
    let (status, next, _) = kitchen.poll(&etag).await;
    assert_eq!(status, StatusCode::OK, "product edit");
    etag = next;

    for path in [
        "/dashboard/delivery/publish".to_owned(),
        "/dashboard/tables/catalog/publish".to_owned(),
        format!("/dashboard/products/{}/delete", kitchen.product),
    ] {
        assert_eq!(kitchen.post(&path, &[]).await.status(), 303, "{path}");
        let (status, next, _) = kitchen.poll(&etag).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        etag = next;
        assert_eq!(kitchen.poll(&etag).await.0, StatusCode::NOT_MODIFIED);
    }
}

#[tokio::test]
async fn a_screen_with_an_expired_code_can_be_released() {
    let kitchen = kitchen("screen-expired", "+30 day").await;
    let screen = devices::create_screen(&kitchen.pool, &kitchen.est, "Tela velha", "dispatch")
        .await
        .unwrap();
    sqlx::query("UPDATE kitchen_devices SET pairing_code_expires_at = ? WHERE id = ?")
        .bind((Utc::now() - Duration::hours(1)).to_rfc3339())
        .bind(&screen.device_id)
        .execute(&kitchen.pool)
        .await
        .unwrap();
    let disconnect = format!("/dashboard/kitchen/devices/{}/disconnect", screen.device_id);
    let settings = "/dashboard/kitchen/settings";
    let page = body_text(get(&kitchen.app, &kitchen.owner, settings).await).await;
    assert!(page.contains(&disconnect));
    assert_eq!(kitchen.post(&disconnect, &[]).await.status(), 303);
    let page = body_text(get(&kitchen.app, &kitchen.owner, settings).await).await;
    assert!(!page.contains(&disconnect));
}

#[tokio::test]
async fn a_paired_screen_waits_for_the_renewal_by_itself() {
    let kitchen = kitchen("screen-paused", "+30 day").await;
    let screen = devices::create_screen(&kitchen.pool, &kitchen.est, "Tela", "dispatch")
        .await
        .unwrap();
    let paired = devices::pair_screen(&kitchen.pool, &screen.code)
        .await
        .unwrap();
    let open = || async {
        kitchen
            .app
            .clone()
            .oneshot(
                Request::get("/kitchen/screen")
                    .header(header::COOKIE, device_cookie(&paired.raw_token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    };
    let page = body_text(open().await).await;
    assert!(page.contains("data-kds-paused-banner hidden"));
    let move_grant =
        "UPDATE entitlement_grants SET ends_on = date('now', ?) WHERE offer_code = 'kitchen'";
    sqlx::query("UPDATE entitlement_grants SET starts_on = date('now', '-9 day') WHERE offer_code = 'kitchen'")
        .execute(&kitchen.pool)
        .await
        .unwrap();
    for (ends, status) in [
        ("-2 day", StatusCode::FORBIDDEN),
        ("+9 day", StatusCode::OK),
    ] {
        sqlx::query(move_grant)
            .bind(ends)
            .execute(&kitchen.pool)
            .await
            .unwrap();
        let answer = open().await;
        assert_eq!(answer.status(), status);
        let retry = answer.headers().get(header::REFRESH);
        assert_eq!(retry.is_some(), status == StatusCode::FORBIDDEN);
    }
}
