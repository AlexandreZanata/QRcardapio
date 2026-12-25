//! The internal `/internal/tls/ask` gate: who may call it, what it approves and its budget.

use axum::http::StatusCode;
use chrono::Utc;

use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::domain::entitlements::OperationalStatus;
use qrcardapio::infrastructure::database::queries::entitlements;

use super::Domains;
use super::support::*;

const HOST: &str = "menu.ask.example";

#[tokio::test]
async fn ask_answers_only_the_local_proxy() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("ask-peer").await;
    assert_eq!(d.ask(HOST).await, StatusCode::FORBIDDEN);
    d.verified(&login, &est, HOST).await;
    assert_eq!(d.ask(HOST).await, StatusCode::OK);

    assert_eq!(d.ask_from(HOST, None, None).await, StatusCode::FORBIDDEN);
    let public = Some("203.0.113.10:45000".parse().unwrap());
    assert_eq!(d.ask_from(HOST, public, None).await, StatusCode::FORBIDDEN);
    let loopback = Some("127.0.0.1:45000".parse().unwrap());
    for header in [
        ("x-forwarded-for", "1.2.3.4"),
        ("forwarded", "for=1.2.3.4"),
        ("cf-connecting-ip", "1.2.3.4"),
    ] {
        let status = d.ask_from(HOST, loopback, Some(header)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}", header.0);
    }
}

#[tokio::test]
async fn suspension_and_expiry_stop_approvals_and_routing() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("ask-stop").await;
    d.add_product(&est, "Lasanha").await;
    d.publish(&est).await;
    d.verified(&login, &est, HOST).await;
    assert_eq!(d.hosts.lookup(HOST).as_deref(), Some("ask-stop"));

    for (status, page, ask) in [
        (
            OperationalStatus::SuspendedSecurity,
            StatusCode::FORBIDDEN,
            StatusCode::FORBIDDEN,
        ),
        (OperationalStatus::Active, StatusCode::OK, StatusCode::OK),
    ] {
        let mut tx = d.pool.begin().await.unwrap();
        entitlements::set_operational_status(
            &mut tx,
            &est,
            status.as_str(),
            "phishing check",
            &login.account.id,
            &Utc::now().to_rfc3339(),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let domains_page = get(&d.app, &login, "/dashboard/domains").await;
        assert_eq!(domains_page.status(), page);
        assert_eq!(d.ask(HOST).await, ask);
    }

    sqlx::query(
        "UPDATE entitlement_grants
         SET starts_on = date('now', '-9 day'), ends_on = date('now', '-2 day')
         WHERE establishment_id = ?",
    )
    .bind(&est)
    .execute(&d.pool)
    .await
    .unwrap();
    assert_eq!(d.ask(HOST).await, StatusCode::FORBIDDEN);
    qrcardapio::jobs::run_once(&d.state).await;
    assert!(d.hosts.lookup(HOST).is_none());
}

#[tokio::test]
async fn unknown_names_cannot_use_up_the_budget_of_a_verified_domain() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("ask-flood").await;
    d.verified(&login, &est, HOST).await;

    let mut limited = false;
    for idx in 0..80 {
        limited |= d.ask(&format!("r{idx}.flood.example")).await == StatusCode::TOO_MANY_REQUESTS;
    }
    assert!(limited, "unknown names must stay rate limited");
    assert_eq!(d.ask(HOST).await, StatusCode::OK);
}
