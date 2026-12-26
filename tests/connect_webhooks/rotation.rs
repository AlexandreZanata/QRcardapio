//! A repeated rotation must not drop the secret that the receiver still uses, and a repeated
//! creation must not add a second endpoint.

use axum::Router;
use axum::http::StatusCode;

use crate::fixtures::{CREDENTIALS, WEBHOOKS, body_text};
use crate::harness::*;
use crate::support::{get, location, post_form};

/// Submits the rotation form. Returns the status and the secret shown, if any.
async fn rotate(
    app: &Router,
    tenant: &Tenant,
    endpoint_id: &str,
    version: &str,
) -> (StatusCode, Option<String>) {
    let response = post_form(
        app,
        &tenant.login,
        &format!("{WEBHOOKS}/{endpoint_id}/rotate"),
        format!("_csrf={}{version}", tenant.login.csrf_token),
    )
    .await;
    let status = response.status();
    if status == StatusCode::SEE_OTHER {
        assert_eq!(location(&response), CREDENTIALS);
    }
    let html = body_text(response).await;
    let secret = html.find("whsec_").map(|at| html[at..at + 70].to_owned());
    (status, secret)
}

#[tokio::test]
async fn repeating_a_rotation_changes_nothing_and_shows_the_same_secret() {
    let hub = Hub::new("93.184.216.34").await;
    let tenant = hub.tenant("wh-rotate").await;
    let created = hub
        .save(
            &tenant,
            "https://hooks.example.test/ev",
            &["OrderCreated"],
            false,
        )
        .await
        .unwrap();
    let id = &created.endpoint_id;
    let app = hub.app();
    let versions = || async {
        let endpoint = hub.endpoint().await;
        (endpoint.secret_version, endpoint.previous_secret_version)
    };
    let page = body_text(get(&app, &tenant.login, CREDENTIALS).await).await;
    assert!(page.contains(r#"name="secret_version" value="1""#));

    // A double click, then a reload of the result.
    let (first, second) = tokio::join!(
        rotate(&app, &tenant, id, "&secret_version=1"),
        rotate(&app, &tenant, id, "&secret_version=1"),
    );
    let reloaded = rotate(&app, &tenant, id, "&secret_version=1").await;
    let expected = hub.key.derive_endpoint_secret(&tenant.id, id, 2);
    for shown in [first, second, reloaded] {
        assert_eq!(shown, (StatusCode::OK, Some(expected.clone())));
    }
    assert_eq!(versions().await, (2, Some(1)));

    // A new rotation starts from the page that shows version 2. Older pages change nothing.
    let next = rotate(&app, &tenant, id, "&secret_version=2").await;
    assert_eq!(next.0, StatusCode::OK);
    for outdated in ["&secret_version=1", "&secret_version=x", ""] {
        let refused = rotate(&app, &tenant, id, outdated).await;
        assert_eq!(refused, (StatusCode::SEE_OTHER, None), "{outdated}");
    }
    assert_eq!(versions().await, (3, Some(2)));

    // Once the overlap ends, a repeated form is just an outdated page.
    sqlx::query("UPDATE connect_webhook_endpoints SET previous_secret_expires_at_ms = 0")
        .execute(&hub.pool)
        .await
        .unwrap();
    let late = rotate(&app, &tenant, id, "&secret_version=2").await;
    assert_eq!(late, (StatusCode::SEE_OTHER, None));
    assert_eq!(versions().await, (3, Some(2)));
}

#[tokio::test]
async fn a_creation_form_sent_twice_shows_the_same_secret() {
    let hub = Hub::new("93.184.216.34").await;
    let tenant = hub.tenant("wh-twice").await;
    let app = hub.app();
    let page = body_text(get(&app, &tenant.login, CREDENTIALS).await).await;
    let form = &page[page
        .find(r#"action="/dashboard/integrations/webhooks""#)
        .unwrap()..];
    let marker = r#"name="form_id" value=""#;
    let at = form.find(marker).unwrap() + marker.len();
    let form_id = form[at..at + 36].to_owned();
    let send = async |label: &str| {
        let body = format!(
            "_csrf={}&form_id={form_id}&label={label}&url=https://hooks.example.test/ev&event_types=OrderCreated",
            tenant.login.csrf_token
        );
        let response = post_form(&app, &tenant.login, WEBHOOKS, body).await;
        let status = response.status();
        let html = body_text(response).await;
        let secret = html.find("whsec_").map(|at| html[at..at + 70].to_owned());
        (status, secret)
    };

    let (first, second) = tokio::join!(send("ERP"), send("ERP"));
    assert_eq!(first.0, StatusCode::CREATED);
    assert!(first.1.is_some());
    assert_eq!(first, second);
    // Another endpoint needs a new form.
    assert_eq!(send("Other").await, (StatusCode::SEE_OTHER, None));
    let endpoints: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connect_webhook_endpoints")
        .fetch_one(&hub.pool)
        .await
        .unwrap();
    assert_eq!(endpoints, 1);
}
