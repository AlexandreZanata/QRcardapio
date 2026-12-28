//! What the owner sees before, during and after an export.

use super::*;

const PAGE: &str = "/dashboard/settings/data-export";

fn button(page: &str) -> &str {
    let end = page
        .find(" data-i18n=\"data_export.request_button\"")
        .unwrap();
    &page[page[..end].rfind("<button").unwrap()..end]
}

#[tokio::test]
async fn the_page_says_what_happens_while_the_file_is_prepared_and_how_long_it_stays() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let (own, est) = owner(&h.pool, "exp-page").await;
    let page = async || body(get(&h.app, &own, PAGE).await).await;

    let empty = page().await;
    assert!(empty.contains("Gerar arquivo com todos os meus dados</button>"));
    assert!(empty.contains("Gerar um novo arquivo</h2>"));
    assert!(!button(&empty).contains("disabled"));
    assert!(!empty.contains("role=\"status\""));

    let asked = post_form(&h.app, &own, PAGE, format!("_csrf={}", own.csrf_token)).await;
    assert_eq!(asked.status(), StatusCode::SEE_OTHER);
    let waiting = page().await;
    assert!(button(&waiting).contains("disabled"));
    let (_, status) = waiting.split_once("role=\"status\"").unwrap();
    let status = status.split_once("</div>").unwrap().0;
    assert!(status.contains("data-i18n=\"data_export.state.queued\""));
    assert!(status.contains("Você pode sair desta página"));

    assert!(worker::run_next(&h.pool, &cfg, Utc::now()).await.unwrap());
    let ready = page().await;
    assert!(!button(&ready).contains("disabled"));
    // The date goes along with the text, so the sentence follows a language change.
    let (_, until) = ready
        .split_once("data-i18n=\"data_export.ready_until\" data-i18n-args=\"")
        .unwrap();
    let (args, text) = until.split_once("\">").unwrap();
    let args: serde_json::Value = serde_json::from_str(&args.replace("&#34;", "\"")).unwrap();
    let when = args["when"].as_str().unwrap();
    assert!(when.contains('/') && text.starts_with(&format!("Disponível até {when}")));
    // On a phone each row is a card, and every value has its label.
    for column in ["requested_at", "state", "action"] {
        let label = format!("class=\"mobile-table-label\" data-i18n=\"data_export.col_{column}\"");
        assert_eq!(ready.matches(&label).count(), 1, "{column}");
    }
    assert!(ready.contains(&format!("settings-long-text\">{}</div>", own.account.email)));
    assert_eq!(
        state(&h.pool, &est, &last_job(&h.pool, &est).await).await,
        "ready"
    );
}

async fn last_job(pool: &sqlx::SqlitePool, est_id: &str) -> String {
    export_q::list_recent_for_est(pool, est_id, 1)
        .await
        .unwrap()[0]
        .id
        .clone()
}
