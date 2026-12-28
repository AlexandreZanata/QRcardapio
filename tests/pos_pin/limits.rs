//! A PIN that somebody else may know: old terminals ask for the new one, and guessing has an end.

use axum::http::StatusCode;
use chrono::{DateTime, Duration, TimeZone, Utc};
use qrcardapio::application::pos::pin as pin_service;
use qrcardapio::domain::pos::pin::MAX_DAILY_PIN_FAILURES;

use super::*;

const SALE_FORM: &str = "data-pos-sale-form";

async fn terminal_is_open(pos: &Pos) -> bool {
    body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await)
        .await
        .contains(SALE_FORM)
}

async fn save_own_pin(pos: &Pos, member: &Member, pin: &str) {
    let csrf = &member.login.csrf_token;
    let form = format!("_csrf={csrf}&pin={pin}&pin_confirm={pin}");
    let saved = post_form(&pos.app, &member.login, "/dashboard/pos/pin", form).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
}

/// A shop with an open drawer and the terminal of the owner switched to a cashier by PIN.
async fn switched_terminal(slug: &str) -> (Pos, Member, String, String) {
    let pos = Pos::new(slug).await;
    pos.product("Coffee", 1000).await;
    pos.open_own(0).await;
    let cashier = pos.cashier(&format!("{slug}-csh@example.test")).await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let operator = operator_id(&pos, &cashier).await;
    save_own_pin(&pos, &cashier, "4829").await;
    let (status, token) = switch_token(&pos, &pos.owner.login, &operator, "4829").await;
    assert_eq!(status, StatusCode::OK);
    assert!(terminal_is_open(&pos).await);
    (pos, cashier, operator, token)
}

#[tokio::test]
async fn a_replaced_pin_locks_the_terminals_that_the_previous_one_opened() {
    let (pos, cashier, operator, old_token) = switched_terminal("pin-replaced").await;

    save_own_pin(&pos, &cashier, "7391").await;
    assert!(!terminal_is_open(&pos).await);
    let sale = format!("_csrf={old_token}&idempotency_key=old-token");
    let refused = post_form_json(&pos.app, &pos.owner.login, "/dashboard/pos/sales", sale).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);

    let (status, text) = switch_token(&pos, &pos.owner.login, &operator, "4829").await;
    assert_ne!(status, StatusCode::OK);
    assert!(text.contains("pos.error.pin_wrong"));
    let (status, new_token) = switch_token(&pos, &pos.owner.login, &operator, "7391").await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(new_token, old_token);
    assert!(terminal_is_open(&pos).await);
}

#[tokio::test]
async fn a_removed_pin_or_operator_does_not_open_the_terminal_again_later() {
    let (pos, cashier, operator, _) = switched_terminal("pin-removed").await;
    let manager = pos.manager("pin-removed-mgr@example.test").await;
    let manager_csrf = format!("_csrf={}", manager.login.csrf_token);

    let clear = format!("/dashboard/pos/operators/{operator}/pin/clear");
    post_form(&pos.app, &manager.login, &clear, manager_csrf.clone()).await;
    save_own_pin(&pos, &cashier, "7391").await;
    assert!(!terminal_is_open(&pos).await);

    let (status, _) = switch_token(&pos, &pos.owner.login, &operator, "7391").await;
    assert_eq!(status, StatusCode::OK);
    let toggle = format!("/dashboard/pos/operators/{operator}/toggle");
    for _ in 0..2 {
        let toggled = post_form(&pos.app, &manager.login, &toggle, manager_csrf.clone()).await;
        assert_eq!(toggled.status(), StatusCode::SEE_OTHER);
        assert!(!terminal_is_open(&pos).await);
    }
    let (status, _) = switch_token(&pos, &pos.owner.login, &operator, "7391").await;
    assert_eq!(status, StatusCode::OK);
    assert!(terminal_is_open(&pos).await);
}

async fn type_pin(
    pos: &Pos,
    member: &Member,
    operator: &str,
    pin: &str,
    at: DateTime<Utc>,
) -> Result<(), &'static str> {
    pin_service::switch_operator(
        &pos.pool,
        &pos.passwords,
        &session_id_for(pos, member.id()).await,
        &member.login.csrf_token,
        &pos.est,
        member.id(),
        operator,
        pin,
        at,
    )
    .await
    .map(|_| ())
    .map_err(|err| err.i18n_key())
}

#[tokio::test]
async fn slow_guessing_ends_for_the_day_and_leaves_a_record() {
    let pos = Pos::new("pin-slow").await;
    let maria = pos.cashier("pin-slow-maria@example.test").await;
    pos.operator(maria.id(), "MARIA").await.unwrap();
    let bruno = pos.cashier("pin-slow-bruno@example.test").await;
    pos.operator(bruno.id(), "BRUNO").await.unwrap();
    let operator = operator_id(&pos, &maria).await;
    save_own_pin(&pos, &maria, "4829").await;

    // One wrong PIN every 16 minutes never reaches the lock of 15 minutes, and Maria typing her
    // PIN in between does not give the guesser new tries.
    let start = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
    for guess in 1..=MAX_DAILY_PIN_FAILURES {
        let at = start + Duration::minutes(16 * guess);
        let expected = if guess == MAX_DAILY_PIN_FAILURES {
            "pos.error.pin_day_limit"
        } else {
            "pos.error.pin_wrong"
        };
        assert_eq!(
            type_pin(&pos, &bruno, &operator, "1379", at).await,
            Err(expected)
        );
        assert_eq!(type_pin(&pos, &maria, &operator, "4829", at).await, Ok(()));
    }
    let later = start + Duration::hours(5);
    assert_eq!(
        type_pin(&pos, &bruno, &operator, "4829", later).await,
        Err("pos.error.pin_day_limit")
    );
    let blocked = "SELECT COUNT(*) FROM pos_operator_events
                   WHERE establishment_id = ? AND kind = 'blocked'";
    assert_eq!(pos.number(blocked).await, 1);
    let page = body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await).await;
    assert!(page.contains("pos.pin.event_account"));
    assert!(page.contains("</span> BRUNO"));

    // The day ends at midnight of UTC-03:00, and its counters go with the next wrong PIN.
    let tomorrow = start + Duration::hours(16);
    assert_eq!(
        type_pin(&pos, &bruno, &operator, "1379", tomorrow).await,
        Err("pos.error.pin_wrong")
    );
    let counters = "SELECT COUNT(*) FROM pos_pin_daily_failures WHERE establishment_id = ?";
    assert_eq!(pos.number(counters).await, 1);
    assert_eq!(
        type_pin(&pos, &bruno, &operator, "4829", tomorrow).await,
        Ok(())
    );

    // A new PIN starts from zero, because the guesses were about the previous one.
    // Maria leaves the counter first: her own switch keeps this session on the terminal.
    get_with_headers(
        &pos.app,
        &maria.login,
        "/dashboard",
        &[("sec-fetch-mode", "navigate"), ("sec-fetch-user", "?1")],
    )
    .await;
    save_own_pin(&pos, &maria, "7391").await;
    assert_eq!(pos.number(counters).await, 0);
}
