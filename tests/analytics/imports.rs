use super::*;

use qrcardapio::application::analytics::imports::{self, UploadError};
use qrcardapio::error::AppError;

const SALES: &str = "data;hora;canal;quantidade;total\r\n\
    01/12/2026;12;retirada;18;742,50\r\n\
    02/12/2026;20;mesa;12;1.918,00\r\n";

async fn staged(s: &Suite, csv: &str) -> Result<String, UploadError> {
    imports::upload(
        &s.pool,
        &s.est,
        &s.owner.account.id,
        csv.as_bytes().to_vec(),
        day("2026-12-25"),
        Utc::now(),
    )
    .await
}

fn assert_conflict<T: std::fmt::Debug>(result: Result<T, AppError>, key: &str) {
    assert!(
        matches!(&result, Err(AppError::Conflict(found)) if *found == key),
        "{result:?}"
    );
}

#[tokio::test]
async fn an_applied_import_reverts_to_the_previous_report() {
    let s = suite("import-revert", Lifecycle::InternalPreview).await;
    order(&s.pool, &s.est, "o1", "delivery", "2026-12-01T15:00:00Z").await;
    dispatch(&s.pool, Duration::zero()).await;
    let base = format!("{:?}", december(&s.pool, &s.est, SourceFilter::All).await);
    let live = format!("{:?}", december(&s.pool, &s.est, SourceFilter::Live).await);

    let kept = staged(&s, SALES).await.unwrap();
    assert_eq!(
        base,
        format!("{:?}", december(&s.pool, &s.est, SourceFilter::All).await)
    );
    imports::apply(&s.pool, &s.est, &kept, Utc::now())
        .await
        .unwrap();
    let one = december(&s.pool, &s.est, SourceFilter::Import).await;
    assert_eq!(one.current.sales.gross_centavos, 266_050);
    assert_eq!(one.current.sales.orders_created, 30);
    assert_eq!(one.weekday_hours.len(), 2);
    assert_eq!(
        live,
        format!("{:?}", december(&s.pool, &s.est, SourceFilter::Live).await)
            .replace("has_imports: true", "has_imports: false")
    );

    // A second file on the same days adds to the first and leaves without touching it.
    let extra = staged(&s, "data;quantidade;total\n2026-12-01;2;10.00\n")
        .await
        .unwrap();
    imports::apply(&s.pool, &s.est, &extra, Utc::now())
        .await
        .unwrap();
    let both = december(&s.pool, &s.est, SourceFilter::Import).await;
    assert_eq!(both.current.sales.gross_centavos, 267_050);
    imports::revert(&s.pool, &s.est, &extra, Utc::now())
        .await
        .unwrap();
    assert_eq!(
        format!("{one:?}"),
        format!(
            "{:?}",
            december(&s.pool, &s.est, SourceFilter::Import).await
        )
    );
    imports::revert(&s.pool, &s.est, &kept, Utc::now())
        .await
        .unwrap();
    assert_eq!(
        base,
        format!("{:?}", december(&s.pool, &s.est, SourceFilter::All).await)
    );

    let again = imports::revert(&s.pool, &s.est, &kept, Utc::now()).await;
    assert_conflict(again, "analytics.error.import_not_pending");
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM analytics_import_rows")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn the_same_sales_are_never_added_twice() {
    let s = suite("import-twice", Lifecycle::InternalPreview).await;
    let first = staged(&s, SALES).await.unwrap();
    assert_eq!(staged(&s, SALES).await.unwrap(), first);
    let (one, two) = tokio::join!(
        imports::apply(&s.pool, &s.est, &first, Utc::now()),
        imports::apply(&s.pool, &s.est, &first, Utc::now()),
    );
    assert!(one.is_ok() != two.is_ok(), "{one:?} {two:?}");
    let repeated = staged(&s, SALES).await;
    assert!(matches!(
        repeated,
        Err(UploadError::App(AppError::Conflict(
            "analytics.error.duplicate_file"
        )))
    ));

    // Products of days that already have sales totals would count the same money again.
    let products = "data;produto;quantidade;total\n02/12/2026;Suco;3;30,00\n";
    let products = staged(&s, products).await.unwrap();
    let overlap = imports::apply(&s.pool, &s.est, &products, Utc::now()).await;
    assert_conflict(overlap, "analytics.error.import_overlap");
    imports::revert(&s.pool, &s.est, &first, Utc::now())
        .await
        .unwrap();
    imports::apply(&s.pool, &s.est, &products, Utc::now())
        .await
        .unwrap();
    let report = december(&s.pool, &s.est, SourceFilter::Import).await;
    assert_eq!(report.products[0].product_label, "Suco");
    assert_eq!(report.current.sales.gross_centavos, 3_000);
}

#[tokio::test]
async fn customer_columns_and_bad_rows_store_nothing() {
    let s = suite("import-invalid", Lifecycle::InternalPreview).await;
    let csrf = &s.owner.csrf_token;
    for (csv, message) in [
        (
            "data;quantidade;total;cpf\n01/12/2026;1;10,00;00000000000\n",
            "coluna que não é aceita",
        ),
        (
            "data;quantidade;total\n31/02/2026;1;10,00\n",
            "Data inválida",
        ),
        (
            "data;quantidade;total\n01/12/2026;0;10,00\n",
            "Quantidade inválida",
        ),
        (
            "data;quantidade;total\n01/12/2026;1;dez\n",
            "Total inválido",
        ),
        ("data;quantidade;total\n", "não tem vendas"),
        ("", "não tem vendas"),
    ] {
        let response = upload(&s.app, &s.owner, csrf, csv.as_bytes()).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{csv}");
        let html = body(response).await;
        assert!(html.contains(message), "{csv}");
        assert!(!html.contains("00000000000"));
    }
    let response = upload(&s.app, &s.owner, csrf, &[0xff, 0xfe, 0x00]).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let response = upload(&s.app, &s.owner, csrf, &vec![b'1'; 7 * 1024 * 1024]).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM analytics_import_jobs")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(jobs, 0);
}

#[tokio::test]
async fn the_browser_flow_previews_applies_and_reverts() {
    let s = suite("import-http", Lifecycle::InternalPreview).await;
    let response = upload(&s.app, &s.owner, "wrong", SALES.as_bytes()).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = upload(&s.app, &s.owner, &s.owner.csrf_token, SALES.as_bytes()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let page = support::location(&response);
    let html = body(support::get(&s.app, &s.owner, &page).await).await;
    assert!(html.contains("2.660,50") && html.contains("Mesa"));
    assert!(!html.contains("style=\""));

    let form = format!("_csrf={}", s.owner.csrf_token);
    for action in ["apply", "revert"] {
        let path = format!("{page}/{action}");
        let forged = support::post_form(&s.app, &s.owner, &path, "_csrf=wrong".into()).await;
        assert_eq!(forged.status(), StatusCode::FORBIDDEN);
        let done = support::post_form(&s.app, &s.owner, &path, form.clone()).await;
        assert_eq!(done.status(), StatusCode::SEE_OTHER);
    }
    let html = body(support::get(&s.app, &s.owner, &page).await).await;
    assert!(html.contains("Esta importação foi desfeita"));
}

#[tokio::test]
async fn imports_belong_to_one_establishment_and_need_their_own_capability() {
    let s = suite("import-owner", Lifecycle::InternalPreview).await;
    let (other, other_est) = support::owner(&s.pool, "import-other").await;
    let id = staged(&s, SALES).await.unwrap();
    let path = format!("/dashboard/analytics/imports/{id}");
    let form = format!("_csrf={}", other.csrf_token);

    // AN-15: a member without the capability is refused before the file is read.
    let refused = upload(&s.app, &other, &other.csrf_token, SALES.as_bytes()).await;
    assert_denied(refused, "É necessário um período pago").await;

    grant(&s.pool, &other_est, &other).await;
    let page = support::get(&s.app, &other, &path).await;
    assert_eq!(page.status(), StatusCode::NOT_FOUND);
    for action in ["apply", "revert"] {
        let response =
            support::post_form(&s.app, &other, &format!("{path}/{action}"), form.clone()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(staged(&s, SALES).await.unwrap(), id);
}

#[tokio::test]
async fn every_upload_attempt_counts_for_the_limit() {
    let s = suite("import-limit", Lifecycle::InternalPreview).await;
    let wide = ",".repeat(1_000_000);
    let refused = upload(&s.app, &s.owner, &s.owner.csrf_token, wide.as_bytes()).await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Forged tokens and oversized bodies are limited too.
    let mut limited = false;
    for _ in 0..30 {
        let response = upload(&s.app, &s.owner, "wrong", b"data").await;
        limited = response.status() == StatusCode::TOO_MANY_REQUESTS;
        if limited {
            break;
        }
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    assert!(limited);
}
