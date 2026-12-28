//! Links to the notifications page, the list of devices, and the texts of the courier page.

use axum::http::StatusCode;
use chrono::Utc;

use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::i18n::{Catalog, Locale};

use crate::support::get;
use crate::{Fixture, html, new_public_id, sub_endpoint};

const LINK: &str = r#"href="/dashboard/notifications""#;
const PAGES: [&str; 4] = [
    "/dashboard/settings",
    "/dashboard/delivery/orders",
    "/dashboard/tables",
    "/dashboard/integrations/orders",
];

#[tokio::test]
async fn pages_link_to_the_notices_only_when_that_page_opens() {
    let f = Fixture::new("notify-links").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    // What was sold or set up before keeps the three pages open after the modules end.
    f.seed_order(
        &f.est,
        "ord-links",
        &new_public_id(),
        1,
        "external",
        "delivery",
        "completed",
        now,
    )
    .await;
    for history in [
        "INSERT INTO storefronts (establishment_id, status, published_version, updated_at)
         VALUES (?1, 'published', 1, ?2)
         ON CONFLICT (establishment_id) DO UPDATE SET published_version = 1",
        "INSERT INTO connect_external_orders (order_id, establishment_id, external_reference, created_at)
         VALUES ('ord-links', ?1, 'A-1', ?2)",
        "INSERT INTO restaurant_tables (id, establishment_id, label, area, capacity, is_active, created_at, updated_at)
         VALUES ('table-links', ?1, 'Mesa 1', '', 4, 1, ?2, ?2)",
    ] {
        sqlx::query(history)
            .bind(&f.est)
            .bind(now.to_rfc3339())
            .execute(&f.pool)
            .await
            .unwrap();
    }

    for page in PAGES {
        let with_key = html(get(&f.app, &f.owner, page).await).await;
        assert!(with_key.contains(LINK), "{page} must link to the notices");
        let without_key = html(get(&f.app_no_key, &f.owner, page).await).await;
        assert!(!without_key.contains(LINK), "{page} without a key");
    }

    sqlx::query("DELETE FROM entitlement_grants WHERE establishment_id = ?")
        .bind(&f.est)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(
        get(&f.app, &f.owner, "/dashboard/notifications")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    for page in PAGES {
        let ended = get(&f.app, &f.owner, page).await;
        assert_eq!(ended.status(), StatusCode::OK, "{page} stays open");
        let ended = html(ended).await;
        assert!(!ended.contains(LINK), "{page} links to a page that is 403");
    }
}

#[tokio::test]
async fn each_device_is_one_closed_line_with_the_number_of_kinds() {
    let f = Fixture::new("notify-list").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let now = Utc::now();
    let mut devices = Vec::new();
    for name in ["none", "one", "all"] {
        let endpoint = sub_endpoint("google", name);
        let owner = &f.owner.account.id;
        devices.push(
            f.register_team_device(owner, MemberRole::Owner, &endpoint, now)
                .await,
        );
    }
    sqlx::query("DELETE FROM notification_device_kinds WHERE device_id = ?")
        .bind(&devices[0])
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query(
        "DELETE FROM notification_device_kinds WHERE device_id = ? AND kind <> 'new_order'",
    )
    .bind(&devices[1])
    .execute(&f.pool)
    .await
    .unwrap();

    let page = html(get(&f.app, &f.owner, "/dashboard/notifications").await).await;
    for (device, summary) in
        devices
            .iter()
            .zip(["Nenhum aviso ligado", "1 aviso ligado", "5 avisos ligados"])
    {
        let opening =
            format!(r#"<details class="notify-device-card" data-notify-device="{device}">"#);
        let card = page.split(&opening).nth(1).unwrap();
        let line = card.split("</summary>").next().unwrap();
        assert!(line.contains(summary), "{summary}: {line}");
        assert!(!line.contains("<form"));
    }
    // The state of this browser is known only to the browser: every text waits hidden.
    assert_eq!(page.matches("data-notify-state=").count(), 8);
    assert!(!page.contains("celular"), "a computer is no phone");
}

#[test]
fn a_failed_change_reads_the_same_when_turning_on_and_off() {
    let catalog = Catalog::global();
    for (locale, start) in [
        (Locale::PtBr, "Não foi possível mudar os avisos"),
        (Locale::En, "Could not change the alerts"),
        (Locale::Es, "No se pudieron cambiar los avisos"),
    ] {
        for key in ["notify.error.generic", "storefront.notify_error"] {
            assert!(catalog.t(locale, key).starts_with(start), "{key}");
        }
    }
}

#[tokio::test]
async fn the_courier_page_links_to_the_units_and_tells_the_truth_about_offers() {
    let f = Fixture::new("notify-courier-page").await;
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    let (courier, _) = f.add_courier("notify-courier-p", Locale::PtBr).await;

    let page = html(get(&f.app, &courier, "/courier").await).await;
    assert!(page.contains("Mantenha esta tela aberta ou ative os avisos no celular"));
    assert!(!page.contains("Mantenha esta tela aberta para receber novas ofertas."));
    let offers = page.find("data-courier-offers-section").unwrap();
    let notices = page.find("<section class=\"card fleet-card\" aria-labelledby=\"courier-notify");
    let deliveries = page.find("fleet.courier.empty").unwrap();
    assert!(offers < notices.unwrap() && notices.unwrap() < deliveries);
    assert!(deliveries < page.find("data-courier-notify-bottom").unwrap());
    assert!(!page.contains("/dashboard/units"));

    let without_key = html(get(&f.app_no_key, &courier, "/courier").await).await;
    assert!(without_key.contains("Mantenha esta tela aberta para receber novas ofertas."));
    assert!(!without_key.contains("data-courier-notify"));

    // A second unit: a notice of the other store needs a way to get there.
    let (_, other) = crate::support::owner(&f.pool, "notify-courier-page-b").await;
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'waiter', datetime('now'))",
    )
    .bind(&other)
    .bind(&courier.account.id)
    .execute(&f.pool)
    .await
    .unwrap();
    let page = html(get(&f.app, &courier, "/courier").await).await;
    assert!(page.contains(r#"href="/dashboard/units""#));
}
