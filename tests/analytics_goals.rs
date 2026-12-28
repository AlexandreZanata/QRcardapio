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
    let month_val = GoalMonth::from_date(today);
    let prev_month_val = month_val.prev();
    let month = month_val.as_string();
    let prev_month = prev_month_val.as_string();
    let prev_month_br = format!("{:02}/{:04}", prev_month_val.month(), prev_month_val.year());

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
    assert!(html.contains(&prev_month_br));
    assert!(html.contains("data-analytics-month"));
    assert!(!html.contains("9999"));

    // Thousands-only notation ("15.000") is accepted cleanly.
    let thousands = format!(
        "_csrf={}&month={month}&net_sales=15.000&orders=",
        s.owner.csrf_token
    );
    assert_eq!(
        post_form(&s.app, &s.owner, "/dashboard/analytics/goals", &thousands)
            .await
            .status(),
        StatusCode::SEE_OTHER
    );

    // Above maximum limit -> 422 with a clear message stating both limits.
    let too_high = format!(
        "_csrf={}&month={month}&net_sales=1000000%2C00&orders=",
        s.owner.csrf_token
    );
    let too_high_res = post_form(&s.app, &s.owner, "/dashboard/analytics/goals", &too_high).await;
    assert_eq!(too_high_res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let too_high_html = body_str(too_high_res).await;
    assert!(too_high_html.contains("999.999,99"));
    assert!(too_high_html.contains("1.000.000"));

    // The refusal comes back on the goals form, beside the field, with both values as typed.
    let mixed = format!(
        "_csrf={}&month={month}&net_sales=1000000%2C00&orders=350",
        s.owner.csrf_token
    );
    let res = post_form(&s.app, &s.owner, "/dashboard/analytics/goals", &mixed).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = body_str(res).await;
    assert!(page.contains("id=\"analytics-goals\""));
    assert!(page.contains("id=\"goal-net-sales-error\""));
    assert!(!page.contains("id=\"goal-orders-error\""));
    assert!(page.contains("value=\"1000000,00\""));
    assert!(page.contains("value=\"350\""));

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
    // Imported history on yesterday - 7 (which also has a live row) and yesterday - 6 (no live row)
    // must NOT affect the forecast or the overview alerts.
    sqlx::query(
        "INSERT INTO analytics_daily_aggregates (
            establishment_id, local_date, source, orders_created, gross_centavos
         ) VALUES (?, ?, 'import', 500, 9999900), (?, ?, 'import', 400, 8888800)",
    )
    .bind(&s.est)
    .bind(yesterday - Duration::days(7))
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

    // Forecast uses only live rows: (380 + 4 * 1000) / 5 = R$ 876,00, never mixing imported rows.
    let report = body_str(support::get(&s.app, &s.owner, "/dashboard/analytics").await).await;
    assert!(report.contains("R$ 876,00"));
    assert!(!report.contains("R$ 20.875,80"));
    assert!(!report.contains("R$ 20.675,80"));
    assert!(!report.contains("R$ 22.222,00"));

    // Overview alerts carry data-i18n + data-i18n-args, whole rejection %, and "praça".
    let overview = body_str(support::get(&s.app, &s.owner, "/dashboard").await).await;
    assert!(overview.contains("analytics-alerts-list"));
    assert!(overview.contains("data-i18n=\"analytics.alert.weak_sales."));
    assert!(overview.contains("data-i18n=\"analytics.alert.high_rejections\""));
    assert!(overview.contains("data-i18n=\"analytics.alert.slow_kitchen\""));
    assert!(overview.contains("data-i18n-args="));
    assert!(overview.contains("38%"));
    assert!(overview.contains("30%"));
    assert!(overview.contains("praça Forno"));
    assert!(overview.contains("25 min"));

    // Owner without Analytics grant sees zero alerts.
    let other_overview = body_str(support::get(&s.app, &no_grant_owner, "/dashboard").await).await;
    assert!(!other_overview.contains("analytics-alerts-list"));
    assert!(!other_overview.contains("Forno"));
}

#[test]
fn report_template_uses_singular_day_left_and_singular_export_row() {
    use askama::Template;
    use qrcardapio::application::analytics::goals::{GoalCard, GoalsReport};
    use qrcardapio::application::analytics::reports::{Report, Totals};
    use qrcardapio::domain::analytics::SourceFilter;
    use qrcardapio::domain::analytics::goals::{GoalMetric, GoalProgress};
    use qrcardapio::domain::analytics::period::{Compare, Period};
    use qrcardapio::domain::entitlements::MemberRole;
    use qrcardapio::i18n::Locale;
    use qrcardapio::infrastructure::database::queries::analytics_exports::ExportJob;
    use qrcardapio::rendering::PageMeta;
    use qrcardapio::rendering::analytics::report::{ReportTemplate, ReportView};

    let render_for = |today_str: &str, row_count: i64| {
        let today: chrono::NaiveDate = today_str.parse().unwrap();
        let month = GoalMonth::from_date(today);
        let progress = GoalProgress::compute(month, today, 1000, 100);
        let tpl = ReportTemplate {
            page: PageMeta::new(Locale::PtBr, "analytics.report.heading", None)
                .with_member_role(MemberRole::Owner),
            brand_name: "Casa Teste".into(),
            has_establishment: true,
            has_theme: true,
            is_admin: false,
            active_nav: "analytics",
            csrf_token: "csrf".into(),
            can_import: true,
            period: Period::trailing(today, 7),
            compare: Compare::None,
            source: SourceFilter::Live,
            view: ReportView::new(
                Period::trailing(today, 7),
                Report {
                    current: Totals::default(),
                    previous: None,
                    channels: Vec::new(),
                    weekday_hours: Vec::new(),
                    products: Vec::new(),
                    publications: Vec::new(),
                    menu_views: Vec::new(),
                    has_live: false,
                    has_imports: false,
                },
            ),
            exports: vec![ExportJob {
                id: "exp-1".into(),
                kind: "daily".into(),
                source: "live".into(),
                period_from: today,
                period_to: today,
                row_count,
                created_at: "2026-12-31T00:00:00Z".into(),
                expires_at: "2027-01-10T00:00:00Z".into(),
            }],
            goals: GoalsReport {
                month,
                current: [
                    GoalCard {
                        metric: GoalMetric::NetSales,
                        target: Some(1000),
                        actual: 100,
                        progress: Some(progress),
                    },
                    GoalCard {
                        metric: GoalMetric::Orders,
                        target: None,
                        actual: 0,
                        progress: None,
                    },
                ],
                history: Vec::new(),
            },
            goal_problem: None,
            forecast: Vec::new(),
        };
        tpl.render().unwrap()
    };

    let last_day = render_for("2026-12-31", 1);
    assert!(last_day.contains("data-i18n=\"analytics.goals.day_left\">dia restante</span>"));
    assert!(!last_day.contains("dias restantes"));
    assert!(last_day.contains("data-i18n=\"analytics.export.row\">linha</span>"));

    // The goal sits right after the summary, and reads "amount de target".
    let position = |needle: &str| last_day.find(needle).unwrap();
    assert!(position("analytics-summary-title") < position("id=\"analytics-goals\""));
    assert!(position("id=\"analytics-goals\"") < position("id=\"analytics-sales-title\""));
    assert!(last_day.contains(
        "</span></span> <span data-i18n=\"analytics.goals.of\">de</span> \
         <span class=\"analytics-amount\">"
    ));

    let two_days = render_for("2026-12-30", 2);
    assert!(two_days.contains("data-i18n=\"analytics.goals.days_left\">dias restantes</span>"));
    assert!(two_days.contains("data-i18n=\"analytics.export.rows\">linhas</span>"));
}
