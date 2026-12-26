use axum::http::{StatusCode, header};

use qrcardapio::domain::entitlements::MemberRole;

use crate::body_text;
use crate::gate_fixture::gate;
use crate::support::{get, post_form};

#[tokio::test]
async fn staff_see_only_the_links_of_their_role() {
    let gate = gate("gate-links").await;
    // The owner reaches the team page from every page with the sidebar.
    for path in [
        "/dashboard/hours",
        "/dashboard/customers",
        "/dashboard/affiliate",
    ] {
        let res = get(&gate.app, &gate.owner, path).await;
        assert_eq!(res.status(), StatusCode::OK, "owner {path}");
        assert!(
            body_text(res).await.contains("href=\"/dashboard/team\""),
            "owner missing Team link on {path}"
        );
    }
    let billing = get(&gate.app, &gate.manager, "/dashboard/billing").await;
    assert_eq!(billing.status(), StatusCode::OK);
    let invitations = get(&gate.app, &gate.owner, "/dashboard/team/invitations").await;
    assert_eq!(invitations.status(), StatusCode::SEE_OTHER);
    assert_eq!(invitations.headers()[header::LOCATION], "/dashboard/team");

    for (role, login) in &gate.staff {
        let role = role.as_str();
        let overview = get(&gate.app, login, "/dashboard").await;
        assert_eq!(overview.status(), StatusCode::OK, "{role}");
        let overview = body_text(overview).await;
        for link in [
            "menu",
            "ocr",
            "qr",
            "hours",
            "customers",
            "settings",
            "team",
            "billing",
        ] {
            assert!(
                !overview.contains(&format!("href=\"/dashboard/{link}\"")),
                "{role} sees the {link} link"
            );
        }
        let refused = get(&gate.app, login, "/dashboard/menu").await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert!(body_text(refused).await.contains("state-forbidden.svg"));
    }
}

#[tokio::test]
async fn past_delivery_orders_stay_with_the_roles_that_serve_customers() {
    let gate = gate("gate-orders").await;
    for (role, login) in &gate.staff {
        let expected = match role {
            MemberRole::Waiter | MemberRole::Cashier => StatusCode::OK,
            _ => StatusCode::FORBIDDEN,
        };
        for path in [
            "/dashboard/delivery/orders",
            "/dashboard/delivery/orders.csv",
        ] {
            let status = get(&gate.app, login, path).await.status();
            assert_eq!(status, expected, "{} {path}", role.as_str());
        }
    }
}

#[tokio::test]
async fn open_bills_are_finished_after_the_tables_grant_ends() {
    let gate = gate("gate-expired").await;
    sqlx::query("UPDATE table_sessions SET business_date = date('now', '-3 day') WHERE id = ?")
        .bind(&gate.session)
        .execute(&gate.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE entitlement_grants
         SET starts_on = date('now', '-9 day'), ends_on = date('now', '-2 day')
         WHERE establishment_id = ? AND offer_code = 'tables'",
    )
    .bind(&gate.est)
    .execute(&gate.pool)
    .await
    .unwrap();
    let session = format!("/dashboard/tables/sessions/{}", gate.session);
    for (role, login) in &gate.staff {
        let expected = match role {
            MemberRole::Waiter | MemberRole::Cashier => StatusCode::OK,
            _ => StatusCode::FORBIDDEN,
        };
        for path in ["/dashboard/tables", session.as_str()] {
            let status = get(&gate.app, login, path).await.status();
            assert_eq!(status, expected, "{} {path}", role.as_str());
        }
    }

    // Only who runs the table opens a tab; the cashier still answers a call.
    let call = uuid::Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO table_waiter_calls (id, establishment_id, session_id, kind, status, created_at)
         VALUES (?, ?, ?, 'bill', 'open', ?)",
    )
    .bind(&call)
    .bind(&gate.est)
    .bind(&gate.session)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&gate.pool)
    .await
    .unwrap();
    let tabs = format!("{session}/tabs");
    let calls = format!("{session}/calls/{call}/status");
    for (role, tab, answer) in [
        (MemberRole::Courier, 403, 403),
        (MemberRole::KitchenOperator, 403, 403),
        (MemberRole::Cashier, 403, 303),
        (MemberRole::Waiter, 303, 303),
    ] {
        let login = gate.staff(role);
        let csrf = &login.csrf_token;
        let created = post_form(&gate.app, login, &tabs, format!("_csrf={csrf}&label=B")).await;
        assert_eq!(created.status(), tab, "{} tab", role.as_str());
        let before = call_status(&gate.pool, &call).await;
        let answered = post_form(
            &gate.app,
            login,
            &calls,
            format!("_csrf={csrf}&status=acknowledged"),
        )
        .await;
        assert_eq!(answered.status(), answer, "{} call", role.as_str());
        if answer == 403 {
            assert_eq!(call_status(&gate.pool, &call).await, before);
        }
    }
    assert_eq!(call_status(&gate.pool, &call).await, "acknowledged");

    let waiter = gate.staff(MemberRole::Waiter);
    let closed = post_form(
        &gate.app,
        waiter,
        &format!("{session}/close"),
        format!("_csrf={}", waiter.csrf_token),
    )
    .await;
    assert_eq!(closed.status(), StatusCode::SEE_OTHER);
    let state: String = sqlx::query_scalar("SELECT state FROM table_sessions WHERE id = ?")
        .bind(&gate.session)
        .fetch_one(&gate.pool)
        .await
        .unwrap();
    assert_eq!(state, "closed");
}

async fn call_status(pool: &sqlx::SqlitePool, call: &str) -> String {
    sqlx::query_scalar("SELECT status FROM table_waiter_calls WHERE id = ?")
        .bind(call)
        .fetch_one(pool)
        .await
        .unwrap()
}
