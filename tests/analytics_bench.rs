//! QR Analytics benchmark: a year of data for one busy establishment among many others.
//! `cargo test --release --locked --test analytics_bench -- --ignored --nocapture`

#[path = "commercial/support.rs"]
mod support;

use std::fmt::Write;
use std::time::Instant;

use chrono::Utc;
use sqlx::SqlitePool;

use qrcardapio::application::analytics::{imports, reports};
use qrcardapio::domain::analytics::SourceFilter;
use qrcardapio::domain::analytics::period::{Compare, Period};

const TENANTS: i64 = 10_000;
/// Different products sold on each day.
const PRODUCTS: i64 = 80;
const RUNS: usize = 60;

async fn seed(pool: &SqlitePool, est: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {TENANTS})
         INSERT INTO establishments (id, slug, name, created_at, updated_at)
         SELECT 'bench-' || i, 'bench-' || i, 'Bench', datetime('now'), datetime('now') FROM n;

         CREATE TEMP TABLE days AS
         WITH RECURSIVE d(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM d WHERE i < 731)
         SELECT date('now', '-' || i || ' day') AS day, i FROM d;
         CREATE TEMP TABLE numbers AS
         WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 199)
         SELECT i FROM n;

         INSERT INTO analytics_daily_aggregates (establishment_id, local_date, source,
             orders_created, orders_completed, gross_centavos)
         SELECT '{est}', day, 'live', 180, 170, 900000 FROM days
         UNION ALL
         SELECT 'bench-' || (numbers.i * 50 + 1), day, 'live', 20, 19, 90000
         FROM days CROSS JOIN numbers WHERE days.i < 366;

         INSERT INTO analytics_hourly_aggregates
         SELECT '{est}', day, numbers.i, 'live', 8, 40000
         FROM days CROSS JOIN numbers WHERE numbers.i < 24;

         INSERT INTO analytics_channel_aggregates (establishment_id, local_date, channel,
             payment_method, source, orders_created, gross_centavos)
         SELECT '{est}', day, channel, method, 'live', 10, 50000 FROM days,
             (SELECT 'delivery' AS channel UNION SELECT 'pickup' UNION SELECT 'table' UNION SELECT 'counter'),
             (SELECT 'none' AS method UNION SELECT 'cash' UNION SELECT 'card_on_delivery' UNION SELECT 'pix_on_delivery');

         INSERT INTO analytics_product_aggregates
         SELECT '{est}', day, 'product-' || numbers.i, 'live', 'Produto ' || numbers.i, 3, 4500
         FROM days CROSS JOIN numbers WHERE numbers.i < {PRODUCTS};

         INSERT INTO analytics_menu_views
         SELECT '{est}', day, numbers.i, 40 FROM days CROSS JOIN numbers WHERE numbers.i < 24;"
    )))
    .execute(&mut *pool.acquire().await.unwrap())
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "benchmark"]
async fn a_year_report_and_a_full_import_stay_fast() {
    let h = support::harness(false).await;
    let (owner, est) = support::owner(&h.pool, "analytics-bench").await;
    seed(&h.pool, &est).await;
    let today = Utc::now().date_naive();
    let year = Period::trailing(today, 366);

    let mut millis = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let started = Instant::now();
        let report = reports::load(&h.pool, &est, year, Compare::Previous, SourceFilter::All)
            .await
            .unwrap();
        millis.push(started.elapsed().as_secs_f64() * 1_000.0);
        assert_eq!(report.products.len(), 20);
    }
    millis.sort_by(f64::total_cmp);
    let p95 = millis[RUNS * 95 / 100 - 1];
    println!(
        "366-day report: p50 {:.1} ms, p95 {p95:.1} ms",
        millis[RUNS / 2]
    );

    let mut csv = String::from("data;produto;quantidade;total\n");
    for row in 0..50_000 {
        let date = today - chrono::Duration::days(row % 365);
        writeln!(csv, "{date};Produto {};2;31,90", row % 500).unwrap();
    }
    let started = Instant::now();
    let account = &owner.account.id;
    let id = imports::upload(&h.pool, &est, account, csv.into_bytes(), today, Utc::now())
        .await
        .unwrap();
    let staged = started.elapsed();
    let started = Instant::now();
    imports::apply(&h.pool, &est, &id, Utc::now())
        .await
        .unwrap();
    let applied = started.elapsed();
    let started = Instant::now();
    imports::revert(&h.pool, &est, &id, Utc::now())
        .await
        .unwrap();
    println!(
        "50,000-row import: preview {staged:.1?}, apply {applied:.1?}, revert {:.1?}",
        started.elapsed()
    );
    assert!(p95 < 150.0, "report p95 was {p95:.1} ms");
}
