use super::*;

use std::sync::Arc;

use axum::body::Body;
use qrcardapio::application::analytics::jobs;
use qrcardapio::application::publishing::{PublishLocks, publish_establishment};
use tokio::sync::Notify;

const PHONE: &str =
    "Mozilla/5.0 (Linux; Android 16) AppleWebKit/537.36 Chrome/143.0 Mobile Safari/537.36";

async fn visit(app: &Router, method: &str, agent: Option<&str>, purpose: bool) -> StatusCode {
    let mut request = Request::builder().method(method).uri("/c/views-menu");
    if let Some(agent) = agent {
        request = request.header(header::USER_AGENT, agent);
    }
    if purpose {
        request = request.header("sec-purpose", "prefetch;prerender");
    }
    let request = request.body(Body::empty()).unwrap();
    app.clone().oneshot(request).await.unwrap().status()
}

async fn stored(pool: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT COALESCE(SUM(views), 0) FROM analytics_menu_views")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn visits_are_counted_without_sqlite_on_the_request() {
    let dir = TempDir::new().unwrap();
    let config = support::config(&dir, false);
    let pool = init_pool(&config).await.unwrap();
    let (_, est) = support::owner(&pool, "views-menu").await;
    publish_establishment(&pool, &config, &PublishLocks::default(), &est)
        .await
        .unwrap();

    // Any query of the public route fails on a closed pool.
    let closed = init_pool(&config).await.unwrap();
    closed.close().await;
    let state = AppState::new(config, closed);
    let views = state.menu_views.clone();
    let app = build_router(state);
    for _ in 0..10_000 {
        assert_eq!(visit(&app, "GET", Some(PHONE), false).await, StatusCode::OK);
    }
    for agent in [
        "Googlebot/2.1",
        "WhatsApp/2.23",
        "curl/8.5.0",
        "UptimeRobot/2.0",
    ] {
        assert_eq!(visit(&app, "GET", Some(agent), false).await, StatusCode::OK);
    }
    visit(&app, "GET", None, false).await;
    visit(&app, "GET", Some(PHONE), true).await;
    visit(&app, "HEAD", Some(PHONE), false).await;
    let missing = Request::get("/c/nao-existe")
        .header(header::USER_AGENT, PHONE)
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(missing).await.unwrap();

    assert_eq!(stored(&pool).await, 0);
    views.flush(&pool).await.unwrap();
    assert_eq!(stored(&pool).await, 10_000);
    views.flush(&pool).await.unwrap();
    assert_eq!(stored(&pool).await, 10_000);

    // Nothing about the visitors reaches the database.
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('analytics_menu_views') ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(columns, ["establishment_id", "hour", "local_date", "views"]);
}

#[tokio::test]
async fn a_failed_flush_keeps_the_counts_for_the_next_one() {
    let dir = TempDir::new().unwrap();
    let config = support::config(&dir, false);
    let pool = init_pool(&config).await.unwrap();
    support::owner(&pool, "views-menu").await;
    let closed = init_pool(&config).await.unwrap();
    closed.close().await;
    let views = AppState::new(config, pool.clone()).menu_views;
    views.record("views-menu", Utc::now());
    views.record("removed-menu", Utc::now());
    assert!(views.flush(&closed).await.is_err());
    views.record("views-menu", Utc::now());
    views.flush(&pool).await.unwrap();
    assert_eq!(stored(&pool).await, 2);
}

#[tokio::test]
async fn stopping_the_job_writes_the_last_views() {
    let dir = TempDir::new().unwrap();
    let config = support::config(&dir, false);
    let pool = init_pool(&config).await.unwrap();
    support::owner(&pool, "views-menu").await;
    let state = AppState::new(config, pool.clone());
    let stop = Arc::new(Notify::new());
    let job = tokio::spawn(jobs::run(
        pool.clone(),
        state.config.clone(),
        state.menu_views.clone(),
        stop.clone(),
    ));
    for _ in 0..200 {
        state.menu_views.record("views-menu", Utc::now());
        tokio::task::yield_now().await;
    }
    stop.notify_one();
    job.await.unwrap();
    assert_eq!(stored(&pool).await, 200);
}
