//! What an establishment sees and may set up without the module, before and after using it.

use axum::http::StatusCode;
use qrcardapio::application::pos::access::staff_access;
use qrcardapio::application::pos::setup;
use qrcardapio::domain::entitlements::MemberRole;

use crate::harness::*;
use crate::support::get;

async fn end_module(pos: &Pos) {
    sqlx::query("DELETE FROM entitlement_grants WHERE establishment_id = ?")
        .bind(&pos.est)
        .execute(&pos.pool)
        .await
        .unwrap();
}

async fn board(pos: &Pos, role: MemberRole) -> bool {
    staff_access(&pos.pool, &pos.catalog, ENFORCED, &pos.est, role)
        .await
        .unwrap()
        .board
}

async fn setup_outcomes(pos: &Pos) -> [&'static str; 4] {
    let owner = pos.owner.role;
    let settings = setup::save_settings(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        owner,
        500,
        5_000,
        "58mm",
    )
    .await;
    let operator_id: String =
        sqlx::query_scalar("SELECT id FROM pos_operators WHERE establishment_id = ?")
            .bind(&pos.est)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
    let operator = setup::toggle_operator(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        owner,
        &operator_id,
    )
    .await;
    let register = setup::toggle_register(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        owner,
        &pos.register_id,
    )
    .await;
    [
        key(pos.operator(pos.owner.id(), "NEW").await),
        key(settings),
        key(operator),
        key(register),
    ]
}

#[tokio::test]
async fn without_the_module_there_is_no_panel_and_no_setup() {
    let pos = Pos::new("pos-never").await;
    assert!(board(&pos, MemberRole::Owner).await);
    end_module(&pos).await;

    for role in [MemberRole::Owner, MemberRole::Manager, MemberRole::Cashier] {
        assert!(!board(&pos, role).await, "{role:?}");
    }
    for path in ["/dashboard/pos", "/dashboard/pos/stock"] {
        let response = get(&pos.app, &pos.owner.login, path).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let dashboard = body(get(&pos.app, &pos.owner.login, "/dashboard").await).await;
    assert!(!dashboard.contains("href=\"/dashboard/pos\""));
    for outcome in setup_outcomes(&pos).await {
        assert!(outcome.starts_with("error."), "{outcome}");
    }
}

#[tokio::test]
async fn a_finished_module_keeps_the_history_and_its_operators_reachable() {
    let pos = Pos::new("pos-ended").await;
    pos.open_own(0).await;
    end_module(&pos).await;
    assert!(board(&pos, MemberRole::Owner).await);
    assert!(board(&pos, MemberRole::Cashier).await);
    assert!(!board(&pos, MemberRole::Waiter).await);
    let dashboard = body(get(&pos.app, &pos.owner.login, "/dashboard").await).await;
    assert!(dashboard.contains("href=\"/dashboard/pos\""));
    // Someone who left can still be deactivated.
    assert_eq!(setup_outcomes(&pos).await, ["ok"; 4]);
}
