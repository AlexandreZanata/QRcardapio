use super::*;

use qrcardapio::i18n::{Catalog, Locale};

const PAGES: [&str; 2] = ["/dashboard/analytics", "/dashboard/analytics/imports"];

fn text(key: &'static str) -> &'static str {
    Catalog::global().t(Locale::PtBr, key)
}

#[tokio::test]
async fn owners_and_managers_with_a_grant_open_every_page() {
    let s = suite("analytics-open", Lifecycle::InternalPreview).await;
    let manager = support::manager(&s.pool, &s.est, "analytics-manager@example.test").await;
    order(&s.pool, &s.est, "o1", "delivery", &Utc::now().to_rfc3339()).await;
    paid(
        &s.pool,
        &s.est,
        "o1",
        "cash",
        4_250,
        &Utc::now().to_rfc3339(),
    )
    .await;
    dispatch(&s.pool, Duration::zero()).await;
    for login in [&s.owner, &manager] {
        for page in PAGES {
            let response = support::get(&s.app, login, page).await;
            assert_eq!(response.status(), StatusCode::OK, "{page}");
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let html = body(response).await;
            assert!(!html.contains("style=\""), "{page} breaks the CSP");
            assert!(!html.contains("analytics.report.") || html.contains("data-i18n"));
        }
    }
    let html = body(support::get(&s.app, &s.owner, "/dashboard/analytics").await).await;
    assert!(html.contains("42,50"));
    assert!(html.contains("data-analytics-row"));
    let overview = body(support::get(&s.app, &s.owner, "/dashboard").await).await;
    assert!(overview.contains("href=\"/dashboard/analytics\""));
}

#[tokio::test]
async fn every_denial_has_its_own_reason() {
    // The module is released to nobody while it is in development, even with a grant.
    let s = suite("analytics-development", Lifecycle::Development).await;
    for page in PAGES {
        let response = support::get(&s.app, &s.owner, page).await;
        assert_denied(response, text("error.module_unavailable")).await;
    }
    let overview = body(support::get(&s.app, &s.owner, "/dashboard").await).await;
    assert!(!overview.contains("/dashboard/analytics"));

    let s = suite("analytics-denied", Lifecycle::InternalPreview).await;
    let staff = support::manager(&s.pool, &s.est, "analytics-staff@example.test").await;
    let (stranger, _) = support::owner(&s.pool, "analytics-stranger").await;
    for page in PAGES {
        let response = support::get(&s.app, &stranger, page).await;
        assert_denied(response, text("error.subscription_required")).await;
    }
    sqlx::query("DELETE FROM establishment_members WHERE account_id = ?")
        .bind(&staff.account.id)
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO establishment_member_roles VALUES (?, ?, 'cashier', datetime('now'))")
        .bind(&s.est)
        .bind(&staff.account.id)
        .execute(&s.pool)
        .await
        .unwrap();
    for page in PAGES {
        let response = support::get(&s.app, &staff, page).await;
        assert_denied(response, text("error.permission_denied")).await;
    }
    sqlx::query(
        "INSERT INTO establishment_operational_states (
            establishment_id, status, reason, changed_by_account_id, changed_at
         ) VALUES (?, 'suspended_admin', 'test suspension', ?, datetime('now'))",
    )
    .bind(&s.est)
    .bind(&s.owner.account.id)
    .execute(&s.pool)
    .await
    .unwrap();
    for page in PAGES {
        let response = support::get(&s.app, &s.owner, page).await;
        assert_denied(response, text("error.establishment_suspended")).await;
    }
}

#[tokio::test]
async fn periods_are_validated_and_filters_survive() {
    let s = suite("analytics-periods", Lifecycle::InternalPreview).await;
    for query in [
        "from=2026-01-01&to=2027-01-02",
        "from=2026-12-02&to=2026-12-01",
        "from=ontem&to=hoje",
        "days=abc",
        "source=outra",
        "compare=sempre",
    ] {
        let path = format!("/dashboard/analytics?{query}");
        let response = support::get(&s.app, &s.owner, &path).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}"
        );
    }
    for query in [
        "days=365&compare=year&source=all",
        "from=2026-01-01&to=2027-01-01&compare=none",
        "days=7",
    ] {
        let path = format!("/dashboard/analytics?{query}");
        let response = support::get(&s.app, &s.owner, &path).await;
        assert_eq!(response.status(), StatusCode::OK, "{query}");
    }
}
