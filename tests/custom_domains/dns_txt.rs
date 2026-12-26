//! DNS TXT ownership proof against a resolver running on the loopback interface.

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get as route_get;
use qrcardapio::application::custom_domains::dns_txt::{
    DNS_UNAVAILABLE, DnsTxtVerifier, TXT_MISMATCH, TXT_MISSING,
};
use serde_json::json;

use super::*;

const HOST: &str = "menu.cantina.example";
const TOKEN: &str = "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8S9t0U1v";

#[derive(Clone, Copy)]
enum Resolver {
    Publishes(&'static str),
    NoSuchName,
    Broken,
    Redirects,
    TooLarge,
}

async fn answer(
    State(resolver): State<Resolver>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    assert_eq!(headers["accept"], "application/dns-json");
    assert_eq!(query["name"], format!("_qrcardapio.{HOST}"));
    assert_eq!(query["type"], "TXT");
    let record = |data: String| {
        json!({"Status": 0, "Answer": [
            {"name": query["name"], "type": 16, "TTL": 60, "data": format!("\"{data}\"")}
        ]})
        .to_string()
        .into_response()
    };
    match resolver {
        Resolver::Publishes(token) => record(format!("qrcardapio-verification={token}")),
        Resolver::NoSuchName => json!({"Status": 3}).to_string().into_response(),
        Resolver::Broken => StatusCode::BAD_GATEWAY.into_response(),
        Resolver::Redirects => Redirect::temporary("/elsewhere").into_response(),
        Resolver::TooLarge => record("x".repeat(80 * 1024)),
    }
}

async fn verify_with(resolver: Resolver) -> Result<(), &'static str> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/dns-query", route_get(answer))
        .route(
            "/elsewhere",
            route_get(|| async { panic!("the verifier must not follow redirects") }),
        )
        .with_state(resolver);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let verifier = DnsTxtVerifier::with_resolver(format!("http://{address}/dns-query"));
    let result = verifier.verify(HOST, TOKEN).await;
    server.abort();
    result
}

#[tokio::test]
async fn a_txt_record_proves_control_of_a_domain_without_a_website() {
    assert_eq!(verify_with(Resolver::Publishes(TOKEN)).await, Ok(()));
    assert_eq!(
        verify_with(Resolver::Publishes("another-token")).await,
        Err(TXT_MISMATCH)
    );
    assert_eq!(verify_with(Resolver::NoSuchName).await, Err(TXT_MISSING));
    for resolver in [Resolver::Broken, Resolver::Redirects, Resolver::TooLarge] {
        assert_eq!(verify_with(resolver).await, Err(DNS_UNAVAILABLE));
    }
}

#[tokio::test]
async fn the_page_shows_the_record_to_publish_and_the_reason_of_a_failure() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("dom-txt").await;
    let form = format!("_csrf={}&hostname=menu.dom-txt.example", login.csrf_token);
    post_form(&d.app, &login, "/dashboard/domains", form).await;
    let domain = &custom_domains::list_domains(&d.pool, &est).await.unwrap()[0];

    d.verifier.set(Err(TXT_MISMATCH));
    d.act(&login, &domain.id, "verify").await;
    let page = body_text(get(&d.app, &login, "/dashboard/domains").await).await;
    assert!(page.contains("_qrcardapio.menu.dom-txt.example"));
    assert!(page.contains(&format!(
        "qrcardapio-verification={}",
        domain.verification_token
    )));
    assert!(page.contains(TXT_MISMATCH));
    assert!(page.contains("/.well-known/qrcardapio-domain-verification"));

    d.verifier.set(Ok(()));
    d.act(&login, &domain.id, "verify").await;
    let page = body_text(get(&d.app, &login, "/dashboard/domains").await).await;
    assert!(!page.contains(&domain.verification_token));
}
