//! QR Analytics Stage 4: monthly goals (CRUD, idempotency, CSRF, denials, tenancy),
//! dashboard overview alerts, and next-7-days weekday-average forecast.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::analytics::local_today;
use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::domain::analytics::goals::GoalMonth;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle, catalog};
use qrcardapio::infrastructure::database::init_pool;

struct Suite {
    _dir: TempDir,
    pool: SqlitePool,
    app: Router,
    owner: AuthSuccess,
    est: String,
}

fn with_lifecycle(lifecycle: Lifecycle) -> CommercialCatalog {
    let mut cat = catalog().clone();
    for module in &mut cat.modules {
        if module.code == "analytics" {
            module.lifecycle = lifecycle;
        }
    }
    cat
}

async fn setup(slug: &str, lifecycle: Lifecycle) -> Suite {
    let dir = TempDir::new().unwrap();
    let cfg = support::config(&dir, true);
    let pool = init_pool(&cfg).await.unwrap();
    let state = AppState::new(cfg, pool.clone()).with_commercial_catalog(with_lifecycle(lifecycle));
    let app = build_router(state);
    let (owner, est) = support::owner(&pool, slug).await;
    sqlx::query(
        "INSERT INTO entitlement_grants (
            id, establishment_id, offer_kind, offer_code, grant_kind, starts_on, ends_on, reason,
            granted_by_account_id, created_at
         ) VALUES (?, ?, 'module', 'analytics', 'internal_preview', date('now', '-1 day'),
                   date('now', '+30 day'), 'analytics goals test', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est)
    .bind(&owner.account.id)
    .execute(&pool)
    .await
    .unwrap();
    Suite {
        _dir: dir,
        pool,
        app,
        owner,
        est,
    }
}

async fn post_form(
    app: &Router,
    login: &AuthSuccess,
    path: &str,
    form: &str,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::post(path)
                .header(
                    header::COOKIE,
                    format!("qr_session={}", login.raw_session_token),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn body_str(res: axum::response::Response) -> String {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn goals_save_idempotent_remove_csrf_and_cross_tenant_isolation() {
    let s = setup("analytics-goals-a", Lifecycle::InternalPreview).await;
    let (_owner_b, est_b) = support::owner(&s.pool, "analytics-goals-b").await;
    let today = local_today(&s.pool, &s.est, Utc::now()).await.unwrap();
    let month = GoalMonth::from_date(today).as_string();
    let prev_month = GoalMonth::from_date(today).prev().as_string();

    // Missing CSRF -> 403.
    let no_csrf = post_form(
        &s.app,
        &s.owner,
        "/dashboard/analytics/goals",
        &format!("month={month}&net_sales=1000,00&orders=50"),
    )
    .await;
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);

    // Seed sales for current month (R$ 1.200,00 gross - R$ 200,00 refunded = R$ 1.000,00 net, 10 orders)
    // and previous month goal.
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (
            establishment_id, local_date, source, orders_created, gross_centavos, refunded_centavos
         ) VALUES (?, ?, 'live', 10, 120000, 20000)",
    )
    .bind(&s.est)
    .bind(today)
    .execute(&s.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_goals (establishment_id, month, metric, target, updated_by, updated_at)
         VALUES (?, ?, 'orders', 20, ?, datetime('now'))",
    )
    .bind(&s.est)
    .bind(&prev_month)
    .bind(&s.owner.account.id)
    .execute(&s.pool)
    .await
    .unwrap();
    // Tenant B goal must not appear in A.
    sqlx::query(
        "INSERT INTO analytics_goals (establishment_id, month, metric, target, updated_by, updated_at)
         VALUES (?, ?, 'orders', 9999, ?, datetime('now'))",
    )
    .bind(&est_b)
    .bind(&month)
    .bind(&s.owner.account.id)
    .execute(&s.pool)
    .await
    .unwrap();

    // Save goal twice (idempotent upsert).
    let form = format!(
        "_csrf={}&month={month}&net_sales=2.000%2C00&orders=5",
        s.owner.csrf_token
    );
    for _ in 0..2 {
        let res = post_form(&s.app, &s.owner, "/dashboard/analytics/goals", &form).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }

    let html = body_str(support::get(&s.app, &s.owner, "/dashboard/analytics").await).await;
    assert!(html.contains("2.000,00"));
    assert!(html.contains("50,0%")); // 1000 / 2000
    assert!(html.contains("200,0%")); // 10 / 5 orders exceeded (unclamped text!)
    assert!(html.contains(&prev_month));
    assert!(!html.contains("9999"));

    // Blank removes goals cleanly.
    let clear = format!(
        "_csrf={}&month={month}&net_sales=&orders=",
        s.owner.csrf_token
    );
    let res = post_form(&s.app, &s.owner, "/dashboard/analytics/goals", &clear).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM analytics_goals WHERE establishment_id = ? AND month = ?",
    )
    .bind(&s.est)
    .bind(&month)
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(remaining, 0);

    // Invalid input -> 422.
    let bad = format!(
        "_csrf={}&month={month}&net_sales=0&orders=",
        s.owner.csrf_token
    );
    assert_eq!(
        post_form(&s.app, &s.owner, "/dashboard/analytics/goals", &bad)
            .await
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // Unauthorized role gets 403 even with empty body fields.
    let cashier = support::manager(&s.pool, &s.est, "goal-cashier@example.test").await;
    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(&cashier.account.id)
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO establishment_member_roles VALUES (?, ?, 'cashier', datetime('now'))")
        .bind(&s.est)
        .bind(&cashier.account.id)
        .execute(&s.pool)
        .await
        .unwrap();
    assert_eq!(
        post_form(
            &s.app,
            &cashier,
            "/dashboard/analytics/goals",
            &format!("_csrf={}", cashier.csrf_token),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn overview_alerts_and_forecast_respect_history_and_live_source() {
    let s = setup("analytics-insights", Lifecycle::InternalPreview).await;
    let (no_grant_owner, _) = support::owner(&s.pool, "analytics-no-grant").await;
    let today = local_today(&s.pool, &s.est, Utc::now()).await.unwrap();
    let yesterday = today - Duration::days(1);

    // Without enough history -> no alerts and forecast shows Poucos dados.
    let empty_overview = body_str(support::get(&s.app, &s.owner, "/dashboard").await).await;
    assert!(!empty_overview.contains("analytics-alerts-list"));
    let empty_report = body_str(support::get(&s.app, &s.owner, "/dashboard/analytics").await).await;
    assert!(empty_report.contains("Poucos dados"));
    assert!(empty_report.contains("Não é uma promessa"));

    // Seed 4 prior same weekdays of yesterday with R$ 1.000,00 each, and yesterday with R$ 380,00 + 3/10 rejections.
    for w in 1..=4 {
        let day = yesterday - Duration::days(w * 7);
        sqlx::query(
            "INSERT INTO analytics_daily_aggregates (
                establishment_id, local_date, source, orders_created, orders_rejected, gross_centavos
             ) VALUES (?, ?, 'live', 10, 0, 100000)",
        )
        .bind(&s.est)
        .bind(day)
        .execute(&s.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (
            establishment_id, local_date, source, orders_created, orders_rejected, gross_centavos
         ) VALUES (?, ?, 'live', 10, 3, 38000)",
    )
    .bind(&s.est)
    .bind(yesterday)
    .execute(&s.pool)
    .await
    .unwrap();
    // Imported history must NOT affect forecast.
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (
            establishment_id, local_date, source, orders_created, gross_centavos
         ) VALUES (?, ?, 'import', 500, 9999900)",
    )
    .bind(&s.est)
    .bind(yesterday - Duration::days(6))
    .execute(&s.pool)
    .await
    .unwrap();

    // Slow kitchen station yesterday (5 tickets averaging 25 min, warn threshold 15 min).
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO kitchen_stations (
            id, establishment_id, name, is_default, delay_warn_minutes, delay_critical_minutes,
            is_active, position, revision, created_at, updated_at
         ) VALUES ('st-pizza', ?, 'Forno', 1, 15, 30, 1, 0, 1, ?, ?)",
    )
    .bind(&s.est)
    .bind(&now)
    .bind(&now)
    .execute(&s.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO analytics_duration_aggregates (
            establishment_id, local_date, hour, kind, subject_id,
            samples, total_seconds, max_seconds, b_le_15m, b_15_30m, b_30_45m, b_gt_45m
         ) VALUES (?, ?, 20, 'ticket_prep', 'st-pizza', 5, 7500, 1800, 0, 5, 0, 0)",
    )
    .bind(&s.est)
    .bind(yesterday)
    .execute(&s.pool)
    .await
    .unwrap();

    let overview = body_str(support::get(&s.app, &s.owner, "/dashboard").await).await;
    assert!(overview.contains("analytics-alerts-list"));
    assert!(overview.contains("38%"));
    assert!(overview.contains("30,0%"));
    assert!(overview.contains("Forno"));
    assert!(overview.contains("25 min"));

    // Owner without Analytics grant sees zero alerts.
    let other_overview = body_str(support::get(&s.app, &no_grant_owner, "/dashboard").await).await;
    assert!(!other_overview.contains("analytics-alerts-list"));
    assert!(!other_overview.contains("Forno"));
}
