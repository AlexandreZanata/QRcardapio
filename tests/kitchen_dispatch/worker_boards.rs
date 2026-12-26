//! The commerce worker as `main` runs it, and hand-off answers for screens out of date.

use super::*;

const DISPATCH: &str = "/dashboard/kitchen/dispatch/board";

async fn poll(app: &Router, cookie: &str, path: &str, etag: &str) -> (StatusCode, String) {
    let answer = app
        .clone()
        .oneshot(
            Request::get(path)
                .header(header::COOKIE, cookie)
                .header(header::IF_NONE_MATCH, etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let etag = answer
        .headers()
        .get(header::ETAG)
        .map_or("", |value| value.to_str().unwrap());
    (answer.status(), etag.to_owned())
}

async fn station(pool: &SqlitePool, est: &str) -> String {
    stations::create_station(
        pool,
        StationInput {
            establishment_id: est,
            sector_id: None,
            name: "Chapa",
            is_default: true,
            delay_warn_minutes: 10,
            delay_critical_minutes: 20,
            position: 0,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn the_running_worker_shows_a_new_order_on_open_boards() {
    let (_dir, pool, state, app) = setup(Lifecycle::InternalPreview).await;
    let (login, est) = owner(&pool, "worker-boards").await;
    grant_kitchen(&pool, &est, &login.account.id).await;
    let station = station(&pool, &est).await;
    let order = seed_order(&pool, &est, 300, "delivery", None).await;
    let product: String = sqlx::query_scalar("SELECT id FROM products WHERE establishment_id = ?")
        .bind(&est)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO order_items (
            id, establishment_id, order_id, position, product_id, name, name_en, name_es,
            base_price_centavos, unit_price_centavos, quantity, line_total_centavos
         ) VALUES (?, ?, ?, 1, ?, 'Suco', '', '', 2000, 2000, 1, 2000)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&order)
    .bind(&product)
    .execute(&pool)
    .await
    .unwrap();

    let cookie = session_cookie(&login);
    let board = format!("/dashboard/kitchen/display/{station}/board");
    let mut boards = Vec::new();
    for path in [board.as_str(), DISPATCH] {
        let (_, etag) = poll(&app, &cookie, path, "\"\"").await;
        assert_eq!(poll(&app, &cookie, path, &etag).await.0, 304);
        boards.push((path, etag));
    }

    let running = tokio::spawn({
        let (pool, revisions) = (pool.clone(), state.kitchen_revisions.clone());
        let enforcement = state.billing.enforcement();
        async move { worker::run(&pool, None, enforcement, revisions).await }
    });
    let mut tx = pool.begin().await.unwrap();
    let event = NewEvent::new(
        EventType::OrderAccepted,
        &est,
        &order,
        serde_json::json!({}),
    );
    domain_events::append(&mut tx, &event).await.unwrap();
    tx.commit().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        for (path, etag) in &boards {
            while poll(&app, &cookie, path, etag).await.0 != StatusCode::OK {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    })
    .await
    .expect("both boards must change");
    running.abort();
}

#[tokio::test]
async fn acknowledged_alerts_and_late_hand_offs_keep_the_screen_on_the_board() {
    let (_dir, pool, _state, app) = setup(Lifecycle::InternalPreview).await;
    let (login, est) = owner(&pool, "screen-answers").await;
    grant_kitchen(&pool, &est, &login.account.id).await;
    let station = station(&pool, &est).await;
    let created = (Utc::now() - Duration::minutes(30)).to_rfc3339();
    let (ticket, item) = insert_ticket(
        &pool,
        TicketSeed {
            est_id: &est,
            station_id: &station,
            order_id: None,
            order_number: None,
            label: "Mesa 9",
            item_name: "Suco",
            promised_at: None,
            created_at: &created,
        },
    )
    .await;

    let target = format!("station:{station}");
    let screen = devices::create_screen(&pool, &est, "Chapa", &target)
        .await
        .unwrap();
    let paired = devices::pair_screen(&pool, &screen.code).await.unwrap();
    let cookie = device_cookie(&paired.raw_token);
    let csrf = derive_device_csrf(&paired.raw_token);
    let board = "/kitchen/screen/board";
    let (_, etag) = poll(&app, &cookie, board, "\"\"").await;
    let alert: String =
        sqlx::query_scalar("SELECT id FROM kitchen_delay_alerts WHERE ticket_id = ? LIMIT 1")
            .bind(&ticket)
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut seen = etag;
    for (path, fields) in [
        (
            format!("/kitchen/screen/alerts/{alert}/acknowledge"),
            vec![],
        ),
        (
            format!("/kitchen/screen/items/{item}/transition"),
            vec![("to", "in_progress"), ("version", "1")],
        ),
    ] {
        let mut pairs = vec![("_csrf", csrf.as_str())];
        pairs.extend::<Vec<(&str, &str)>>(fields);
        let request = post_form_raw(&path, &cookie, false, &pairs);
        let answer = app.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::SEE_OTHER, "{path}");
        let (status, next) = poll(&app, &cookie, board, &seen).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        seen = next;
    }

    // The dispatch screen: a hand-off already done by someone else, then a revoked screen.
    let screen = devices::create_screen(&pool, &est, "Expedição", "dispatch")
        .await
        .unwrap();
    let paired = devices::pair_screen(&pool, &screen.code).await.unwrap();
    let cookie = device_cookie(&paired.raw_token);
    let csrf = derive_device_csrf(&paired.raw_token);
    let late = |json: bool| {
        let items = format!("{item}:99");
        post_form_raw(
            "/kitchen/screen/dispatch/handoff",
            &cookie,
            json,
            &[
                ("_csrf", &csrf),
                ("scope", "ticket"),
                ("target_id", &ticket),
                ("items", &items),
            ],
        )
    };
    let answer = app.clone().oneshot(late(false)).await.unwrap();
    assert_eq!(answer.status(), StatusCode::SEE_OTHER);
    assert_eq!(answer.headers()[header::LOCATION], "/kitchen/screen");
    let flash = answer.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(
        flash.contains("err%3A") || flash.contains("err:"),
        "{flash}"
    );
    devices::disconnect_screen(&pool, &est, &screen.device_id)
        .await
        .unwrap();
    let answer = app.clone().oneshot(late(true)).await.unwrap();
    assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
}
