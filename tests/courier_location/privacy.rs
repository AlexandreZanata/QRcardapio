//! Who may see a position, where the browser may read one, and that none is ever persisted.

use axum::http::StatusCode;

use qrcardapio::infrastructure::database::backup_sqlite_into;
use qrcardapio::infrastructure::database::queries::domain_events;

use super::support::*;
use super::{Fleet, PAULISTA, body_text};

#[tokio::test]
async fn geolocation_is_allowed_only_on_the_courier_page_while_sharing() {
    let f = Fleet::new().await;
    let courier = f.courier("loc-page").await;
    let page = get(&f.app, &courier.login, "/courier").await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        page.headers()["permissions-policy"],
        "camera=(), microphone=(), geolocation=(self)"
    );
    for path in [
        "/dashboard",
        "/dashboard/fleet",
        "/courier/manifest.webmanifest",
        "/",
    ] {
        assert_eq!(
            get(&f.app, &f.owner, path).await.headers()["permissions-policy"],
            "camera=(), microphone=(), geolocation=()",
            "{path}"
        );
    }

    // The script starts only from this attribute: opted in and with an assigned delivery.
    let marker = "data-location-csrf=";
    assert!(!body_text(page).await.contains(marker));
    f.consent(&courier, true).await;
    let page = body_text(get(&f.app, &courier.login, "/courier").await).await;
    assert!(!page.contains(marker));
    f.assigned_to(&courier).await;
    let page = body_text(get(&f.app, &courier.login, "/courier").await).await;
    assert!(page.contains(marker));
    for message in ["blocked", "stopped"] {
        let element = format!(
            "data-location-message=\"{message}\" data-i18n=\"courier_location.{message}\" hidden>"
        );
        assert!(page.contains(&element), "{message}");
    }
}

#[tokio::test]
async fn positions_are_visible_only_to_owner_and_manager_and_never_persisted() {
    let f = Fleet::new().await;
    let courier = f.courier("loc-private").await;
    let mgr = manager(&f.pool, &f.est, "loc-mgr@example.test").await;
    let (foreign, foreign_est) = owner(&f.pool, "loc-foreign").await;
    f.grant(&foreign_est, &foreign).await;
    f.assigned_to(&courier).await;
    f.consent(&courier, true).await;
    assert_eq!(f.report(&courier, PAULISTA).await, StatusCode::NO_CONTENT);

    let seen = get(&f.app, &f.owner, "/dashboard/fleet/locations").await;
    assert_eq!(seen.headers()["cache-control"], "no-store");
    assert!(body_text(seen).await.contains("-23561414"));
    assert!(f.locations(&mgr).await.contains("-23561414"));
    assert_eq!(f.locations(&foreign).await.trim(), "[]");
    let refused = get(&f.app, &courier.login, "/dashboard/fleet/locations").await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    let events = domain_events::list_for_establishment(&f.pool, &f.est)
        .await
        .unwrap();
    for event in &events {
        assert!(!event.event_type.to_lowercase().contains("location"));
        assert!(!event.payload.contains("23561414"));
        assert!(!event.payload.contains("latitude"));
    }
    let path = f.dir.path().join("backup.sqlite");
    backup_sqlite_into(&f.pool, &path).await.unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let backup = String::from_utf8_lossy(&bytes);
    for secret in ["latitude_e6", "longitude_e6", "23561414"] {
        assert!(!backup.contains(secret), "{secret}");
    }
}
