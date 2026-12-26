//! Lifecycle gate, hostname rules, authorization, verification, takeover and the audit events.

use axum::http::StatusCode;

use qrcardapio::application::custom_domains;
use qrcardapio::domain::commercial::Lifecycle;

use super::support::*;
use super::{BASE_URL, Domains, body_text};

#[tokio::test]
async fn custom_domains_remain_blocked_while_in_development() {
    let d = Domains::new(Lifecycle::Development).await;
    let (login, _est) = d.entitled_owner("dom-dev").await;

    let page = get(&d.app, &login, "/dashboard/domains").await;
    assert_eq!(page.status(), StatusCode::FORBIDDEN);
    let added = post_form(
        &d.app,
        &login,
        "/dashboard/domains",
        format!("_csrf={}&hostname=cardapio.dev.example", login.csrf_token),
    )
    .await;
    assert_eq!(added.status(), StatusCode::FORBIDDEN);

    // Settings page hides the domains button while in development.
    let settings = body_text(get(&d.app, &login, "/dashboard/settings").await).await;
    assert!(!settings.contains("/dashboard/domains"));
}

#[tokio::test]
async fn hostnames_are_validated_and_capped_without_reserving_pending_ones() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = d.entitled_owner("dom-cap-a").await;
    let (_owner_b, est_b) = d.entitled_owner("dom-cap-b").await;

    // Platform, lookalike, punycode, and IP hostnames are rejected.
    for bad in [
        "qrcardapio.com.br",
        "loja.qrcardapio.com.br",
        "qr-cardapio.com",
        "qrcardap1o.com.br",
        "menu.example.test",
        "xn--bcher-kva.example",
        "127.0.0.1",
    ] {
        let refused = post_form(
            &d.app,
            &owner_a,
            "/dashboard/domains",
            format!("_csrf={}&hostname={bad}", owner_a.csrf_token),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::SEE_OTHER);
        assert!(d.statuses(&est_a).await.is_empty(), "{bad}");
    }

    for idx in 1..=5 {
        custom_domains::add_domain(&d.pool, &est_b, BASE_URL, &format!("d{idx}.cap-b.example"))
            .await
            .unwrap();
    }
    let sixth = custom_domains::add_domain(&d.pool, &est_b, BASE_URL, "d6.cap-b.example").await;
    assert!(sixth.is_err());

    // A pending row does not reserve the hostname for its tenant, but one establishment cannot
    // list the same hostname twice.
    custom_domains::add_domain(&d.pool, &est_a, BASE_URL, "d1.cap-b.example")
        .await
        .unwrap();
    let twice = custom_domains::add_domain(&d.pool, &est_a, BASE_URL, "d1.cap-b.example").await;
    assert!(twice.is_err());
}

#[tokio::test]
async fn only_an_entitled_owner_with_csrf_manages_own_domains() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (owner_a, est_a) = owner(&d.pool, "cantina-a").await;
    let (owner_b, _est_b) = d.entitled_owner("cantina-b").await;
    let manager_a = manager(&d.pool, &est_a, "mgr-dom@example.test").await;

    let unentitled = get(&d.app, &owner_a, "/dashboard/domains").await;
    assert_eq!(unentitled.status(), StatusCode::FORBIDDEN);
    d.grant("custom_domain", "addon", &est_a, &owner_a).await;
    let as_manager = get(&d.app, &manager_a, "/dashboard/domains").await;
    assert_eq!(as_manager.status(), StatusCode::FORBIDDEN);
    let bad_csrf = "_csrf=bad&hostname=menu.cantina-a.example".to_owned();
    let refused = post_form(&d.app, &owner_a, "/dashboard/domains", bad_csrf).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    // Trailing dot and uppercase are normalized.
    let form = format!(
        "_csrf={}&hostname=Menu.Cantina-A.Example.",
        owner_a.csrf_token
    );
    let added = post_form(&d.app, &owner_a, "/dashboard/domains", form).await;
    assert_eq!(added.status(), StatusCode::SEE_OTHER);
    let domains = custom_domains::list_domains(&d.pool, &est_a).await.unwrap();
    let domain = &domains[0];
    assert_eq!(domain.hostname, "menu.cantina-a.example");
    assert_eq!(domain.status, "pending");
    assert!(domain.verification_token.len() >= 32);

    for action in ["verify", "remove"] {
        let status = d.act(&owner_b, &domain.id, action).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "cross-tenant {action}");
    }

    // A failed verification keeps the domain pending and stores the reason.
    d.verifier.set(Err("domains.error.token_mismatch"));
    d.act(&owner_a, &domain.id, "verify").await;
    let failed = &custom_domains::list_domains(&d.pool, &est_a).await.unwrap()[0];
    assert_eq!(failed.status, "pending");
    assert_eq!(
        failed.last_check_error.as_deref(),
        Some("domains.error.token_mismatch")
    );
    d.verifier.set(Ok(()));
    d.act(&owner_a, &domain.id, "verify").await;
    assert_eq!(d.verifier.call_count(), 2);
    assert_eq!(d.statuses(&est_a).await, ["verified"]);
    let page = body_text(get(&d.app, &owner_a, "/dashboard/domains").await).await;
    assert!(page.contains("domains.awaiting_traffic"));
    assert!(page.contains(">203.0.113.10</code>") && page.contains("domains.status.awaiting"));
    // Without a configured address, the owner is told to ask for it.
    let mut unset = d.state.clone();
    std::sync::Arc::make_mut(&mut unset.config).custom_domain_ipv4 = None;
    let page =
        body_text(get(&crate::build_router(unset), &owner_a, "/dashboard/domains").await).await;
    assert!(page.contains("domains.target_support") && !page.contains("203.0.113.10"));

    // Events carry no hostname or verification token.
    let events = d.domain_events(&est_a).await;
    assert_eq!(events.len(), 2);
    for payload in &events {
        assert!(!payload.contains("menu.cantina-a.example"));
        assert!(!payload.contains(&domain.verification_token));
    }
}

#[tokio::test]
async fn removing_a_domain_evicts_the_host_and_records_the_event() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("dom-rem").await;
    let id = d.verified(&login, &est, "menu.dom-rem.example").await;
    assert_eq!(d.ask("menu.dom-rem.example").await, StatusCode::OK);

    assert_eq!(d.act(&login, &id, "remove").await, StatusCode::SEE_OTHER);
    assert!(d.statuses(&est).await.is_empty());
    assert!(d.hosts.route("menu.dom-rem.example").is_none());
    assert_eq!(d.ask("menu.dom-rem.example").await, StatusCode::FORBIDDEN);
    let events = d.domain_events(&est).await;
    assert_eq!(events.len(), 3);
    assert!(events[2].contains("removed"));
}

#[tokio::test]
async fn proof_of_control_takes_a_hostname_over_and_revokes_the_previous_holder() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (squatter, est_s) = d.entitled_owner("dom-squat").await;
    let (rightful, est_r) = d.entitled_owner("dom-right").await;
    d.verified(&squatter, &est_s, "menu.shared.example").await;
    d.verified(&rightful, &est_r, "menu.shared.example").await;

    assert_eq!(d.statuses(&est_s).await, ["revoked"]);
    assert_eq!(d.statuses(&est_r).await, ["verified"]);
    let route = d.hosts.route("menu.shared.example").unwrap();
    assert_eq!(route.slug, "dom-right");
    let events = d.domain_events(&est_s).await;
    assert!(events.last().unwrap().contains("revoked"));
}

#[tokio::test]
async fn records_of_previous_holders_stop_proving_a_hostname() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let mut holders = Vec::new();
    let mut zone = Vec::new();
    for slug in ["dom-agency", "dom-waiting", "dom-real"] {
        let (login, est) = d.entitled_owner(slug).await;
        let domain = custom_domains::add_domain(&d.pool, &est, BASE_URL, "menu.shared.example")
            .await
            .unwrap();
        // Records of the three coexist, and nobody deletes the old ones.
        zone.push(domain.verification_token);
        holders.push((login, est, domain.id));
    }
    let [agency, waiting, real] = &holders[..] else {
        unreachable!()
    };
    d.verifier.publish(zone.clone());
    d.act(&agency.0, &agency.2, "verify").await;
    assert_eq!(d.statuses(&agency.1).await, ["verified"]);

    // The first proof already gave the other two new tokens, so the real owner publishes again.
    let rows = custom_domains::list_domains(&d.pool, &real.1).await;
    zone.push(rows.unwrap().remove(0).verification_token);
    d.verifier.publish(zone);
    d.act(&real.0, &real.2, "verify").await;
    assert_eq!(d.statuses(&real.1).await, ["verified"]);

    for (login, est, id) in [agency, waiting] {
        d.act(login, id, "verify").await;
        assert_ne!(d.statuses(est).await, ["verified"]);
    }
    assert_eq!(d.statuses(&real.1).await, ["verified"]);
    assert_eq!(
        d.hosts.route("menu.shared.example").unwrap().slug,
        "dom-real"
    );
}

#[tokio::test]
async fn domain_page_reflects_publication_and_keeps_dns_values_after_first_visit() {
    let d = Domains::new(Lifecycle::InternalPreview).await;
    let (login, est) = d.entitled_owner("dom-hints").await;
    let host = "menu.dom-hints.example";
    d.verified(&login, &est, host).await;

    let unpublished = body_text(get(&d.app, &login, "/dashboard/domains").await).await;
    assert!(unpublished.contains("data-i18n=\"domains.publish_first\""));

    d.publish(&est).await;
    qrcardapio::jobs::refresh_custom_domains(&d.state).await;
    let published = body_text(get(&d.app, &login, "/dashboard/domains").await).await;
    assert!(!published.contains("data-i18n=\"domains.publish_first\""));

    assert_eq!(d.visit(host, "/").await.status(), StatusCode::OK);
    qrcardapio::jobs::refresh_custom_domains(&d.state).await;
    let configured = body_text(get(&d.app, &login, "/dashboard/domains").await).await;
    assert!(configured.contains("data-i18n=\"domains.show_record\""));
    assert!(configured.contains(">203.0.113.10</code>"));
}
