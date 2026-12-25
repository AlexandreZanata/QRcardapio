use super::*;

use qrcardapio::application::analytics::exports::{
    EXPORT_DAYS, ExportKind, ExportRequest, create, sweep,
};
use qrcardapio::application::analytics::imports;
use qrcardapio::error::AppError;
use qrcardapio::i18n::Locale;

fn form(csrf: &str, kind: &str) -> String {
    format!("_csrf={csrf}&kind={kind}&from=2026-12-01&to=2026-12-31&source=all")
}

async fn export_ids(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar("SELECT id FROM analytics_export_jobs ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn exports_escape_formulas_and_stay_private_until_they_expire() {
    let s = suite("export-main", Lifecycle::InternalPreview).await;
    let csv = "data;produto;quantidade;total\n01/12/2026;=cmd|'/c calc'!A1;2;1.234,50\n";
    let import = imports::upload(
        &s.pool,
        &s.est,
        &s.owner.account.id,
        csv.as_bytes().to_vec(),
        day("2026-12-25"),
        Utc::now(),
    )
    .await
    .unwrap();
    imports::apply(&s.pool, &s.est, &import, Utc::now())
        .await
        .unwrap();

    let path = "/dashboard/analytics/exports";
    for kind in ["daily", "hourly", "channels", "products"] {
        let done =
            support::post_form(&s.app, &s.owner, path, form(&s.owner.csrf_token, kind)).await;
        assert_eq!(done.status(), StatusCode::SEE_OTHER, "{kind}");
    }
    let forged = support::post_form(&s.app, &s.owner, path, form("wrong", "daily")).await;
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);

    let ids = export_ids(&s.pool).await;
    let products = format!("{path}/{}", ids[3]);
    let file = support::get(&s.app, &s.owner, &products).await;
    assert_eq!(
        file.headers()[header::CONTENT_TYPE],
        "text/csv; charset=utf-8"
    );
    assert_eq!(file.headers()[header::CACHE_CONTROL], "no-store");
    let content = body(file).await;
    assert!(content.contains("'=cmd"), "{content}");
    assert!(content.contains(";2;1234,50\r\n"), "{content}");

    let (other, other_est) = support::owner(&s.pool, "export-other").await;
    grant(&s.pool, &other_est, &other).await;
    let stolen = support::get(&s.app, &other, &products).await;
    assert_eq!(stolen.status(), StatusCode::NOT_FOUND);

    let config = support::config(&s.dir, true);
    let folder = config.analytics_exports_dir().join(&s.est);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 4);
    sqlx::query("UPDATE analytics_export_jobs SET expires_at = ? WHERE id = ?")
        .bind((Utc::now() - Duration::minutes(1)).to_rfc3339())
        .bind(&ids[3])
        .execute(&s.pool)
        .await
        .unwrap();
    let expired = support::get(&s.app, &s.owner, &products).await;
    assert_eq!(expired.status(), StatusCode::NOT_FOUND);

    // Files are removed once they are older than the grace of a running export.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7_200);
    for file in std::fs::read_dir(&folder).unwrap() {
        let file = std::fs::File::options()
            .write(true)
            .open(file.unwrap().path())
            .unwrap();
        file.set_modified(old).unwrap();
    }
    sweep(&s.pool, &config, Utc::now()).await.unwrap();
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
    sweep(
        &s.pool,
        &config,
        Utc::now() + Duration::days(EXPORT_DAYS + 1),
    )
    .await
    .unwrap();
    assert!(export_ids(&s.pool).await.is_empty() && !folder.exists());
}

#[tokio::test]
async fn exports_are_capped_and_a_lost_file_is_not_found() {
    let s = suite("export-cap", Lifecycle::InternalPreview).await;
    let config = support::config(&s.dir, true);
    let request = ExportRequest {
        establishment_id: &s.est,
        account_id: &s.owner.account.id,
        kind: ExportKind::Daily,
        period: Period {
            from: day("2026-12-01"),
            to: day("2026-12-31"),
        },
        source: SourceFilter::All,
        locale: Locale::PtBr,
    };
    for _ in 0..20 {
        create(&s.pool, &config, &request, Utc::now())
            .await
            .unwrap();
    }
    let refused = create(&s.pool, &config, &request, Utc::now()).await;
    assert!(matches!(
        refused,
        Err(AppError::Conflict("analytics.error.export_limit"))
    ));
    let folder = config.analytics_exports_dir().join(&s.est);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 20);

    let id = &export_ids(&s.pool).await[0];
    std::fs::remove_file(folder.join(format!("{id}.csv"))).unwrap();
    let lost = support::get(
        &s.app,
        &s.owner,
        &format!("/dashboard/analytics/exports/{id}"),
    )
    .await;
    assert_eq!(lost.status(), StatusCode::NOT_FOUND);
}
