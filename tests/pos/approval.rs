//! Approval by an owner or manager who signed up with Google and has no password.

use axum::http::StatusCode;
use qrcardapio::domain::pos::DiscountInput;

use crate::harness::*;
use crate::support::post_form;

const NO_PASSWORD: &str = "pos.error.approver_without_password";
const REQUIRED: &str = "pos.error.discount_approval_required";

/// Leaves the account as the Google sign-up creates it.
async fn without_password(pos: &Pos, account_id: &str) {
    sqlx::query("UPDATE accounts SET password_hash = '' WHERE id = ?")
        .bind(account_id)
        .execute(&pos.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_approver_who_signed_up_with_google_is_told_to_use_their_own_login() {
    let pos = Pos::new("pos-google").await;
    let other = pos.neighbour("pos-google-other").await;
    let burger = pos.product("Burger", 1_000).await;
    let manager = pos.manager("manager-google@example.test").await;
    let colleague = pos.cashier("colleague-google@example.test").await;
    let cashier = pos.cashier("cashier-google@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    for account_id in [
        pos.owner.id(),
        manager.id(),
        colleague.id(),
        other.owner.id(),
    ] {
        without_password(&pos, account_id).await;
    }
    let session = pos.open(&cashier, &pos.register_id, 0).await.unwrap();
    let sell = async |member: &Member, key: &str, approver| {
        let mut sale = Sale::of(&session, key, &burger, vec![pix(500)]);
        sale.order_discount = DiscountInput::FixedCentavos(500);
        sale.approver = Some(approver);
        pos.sell(member, sale).await
    };

    for (email, password, outcome) in [
        ("pos-google@example.test", "TestPassword123", NO_PASSWORD),
        ("pos-google@example.test", "", NO_PASSWORD),
        ("manager-google@example.test", "anything", NO_PASSWORD),
        // Nobody else learns anything: no approving role here, or no account at all.
        ("colleague-google@example.test", "anything", REQUIRED),
        ("colleague-google@example.test", "", REQUIRED),
        ("pos-google-other@example.test", "anything", REQUIRED),
        ("pos-google-other@example.test", "", REQUIRED),
        ("nobody@example.test", "anything", REQUIRED),
        ("nobody@example.test", "", REQUIRED),
    ] {
        let refused = sell(&cashier, "sale", (email, password)).await;
        assert_eq!(key(refused), outcome, "{email} {password}");
    }
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM orders WHERE establishment_id = ?")
            .await,
        0
    );
    // What the message says to do works.
    pos.operator(manager.id(), "MGR").await.unwrap();
    sell(&manager, "sale", ("", "")).await.unwrap();
}

#[tokio::test]
async fn an_approver_with_a_password_still_approves_and_a_wrong_one_is_refused() {
    let pos = Pos::new("pos-password").await;
    let burger = pos.product("Burger", 1_000).await;
    let cashier = pos.cashier("cashier-password@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let session = pos.open(&cashier, &pos.register_id, 0).await.unwrap();
    for (password, outcome) in [
        ("", REQUIRED),
        ("WrongPassword123", REQUIRED),
        ("TestPassword123", "ok"),
    ] {
        let mut sale = Sale::of(&session, "sale", &burger, vec![pix(500)]);
        sale.order_discount = DiscountInput::FixedCentavos(500);
        sale.approver = Some(("pos-password@example.test", password));
        assert_eq!(key(pos.sell(&cashier, sale).await), outcome, "{password}");
    }
}

#[tokio::test]
async fn naming_an_approver_is_limited_even_without_a_password() {
    let pos = Pos::new("pos-google-limit").await;
    without_password(&pos, pos.owner.id()).await;
    let cashier = pos.cashier("cashier-limit@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let session = pos.open(&cashier, &pos.register_id, 100_000).await.unwrap();
    let path = format!("/dashboard/pos/sessions/{}/movements", session.id);
    let mut statuses = Vec::new();
    // One attempt comes back every 12 seconds, so a slow machine may need more than six.
    while statuses.len() < 12 && statuses.last() != Some(&StatusCode::TOO_MANY_REQUESTS) {
        let form = format!(
            "_csrf={}&idempotency_key=guess&kind=withdrawal&amount=600&reason=x\
             &approver_email=pos-google-limit%40example.test&approver_password=",
            cashier.login.csrf_token
        );
        let response = post_form(&pos.app, &cashier.login, &path, form).await;
        statuses.push(response.status());
        if response.status() == StatusCode::SEE_OTHER {
            let flash = response.headers()["set-cookie"].to_str().unwrap();
            assert!(flash.contains(NO_PASSWORD), "{flash}");
        }
    }
    assert_eq!(statuses[..5], [StatusCode::SEE_OTHER; 5]);
    assert_eq!(statuses.last(), Some(&StatusCode::TOO_MANY_REQUESTS));
}
