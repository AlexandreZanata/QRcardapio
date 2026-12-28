//! Integration tests for QR POS operator quick-switch by PIN (ADR-033).

#[allow(dead_code)]
#[path = "pos/actions.rs"]
mod actions;
#[allow(dead_code)]
#[path = "pos/harness.rs"]
mod harness;
#[path = "pos_pin/limits.rs"]
mod limits;
#[path = "commercial/support.rs"]
mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use qrcardapio::application::auth::login as login_account;
use qrcardapio::application::pos::pin as pin_service;
use qrcardapio::domain::entitlements::{MemberRole, Operation};
use qrcardapio::domain::pos::pin::{lower_pos_role, validate_pin};
use qrcardapio::infrastructure::database::queries::pos_pins;
use qrcardapio::infrastructure::security::PasswordService;
use tower::ServiceExt;
use uuid::Uuid;

use crate::harness::*;
use crate::support::{get, location, post_form};

async fn make_pin(pos: &Pos, member: &Member, pin: &str) {
    let op_id: String = sqlx::query_scalar(
        "SELECT id FROM pos_operators WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(&pos.est)
    .bind(member.id())
    .fetch_one(&pos.pool)
    .await
    .unwrap();
    let hash = pos.passwords.hash_password(pin).await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO pos_operator_pins (
            operator_id, establishment_id, pin_hash, failed_attempts,
            first_failed_at, locked_until, created_at, updated_at
         ) VALUES (?, ?, ?, 0, NULL, NULL, ?, ?)
         ON CONFLICT (operator_id) DO UPDATE SET
            pin_hash = excluded.pin_hash,
            failed_attempts = 0,
            first_failed_at = NULL,
            locked_until = NULL,
            updated_at = excluded.updated_at",
    )
    .bind(&op_id)
    .bind(&pos.est)
    .bind(&hash)
    .bind(&now)
    .bind(&now)
    .execute(&pos.pool)
    .await
    .unwrap();
}

async fn operator_id(pos: &Pos, member: &Member) -> String {
    sqlx::query_scalar("SELECT id FROM pos_operators WHERE establishment_id = ? AND account_id = ?")
        .bind(&pos.est)
        .bind(member.id())
        .fetch_one(&pos.pool)
        .await
        .unwrap()
}

async fn switch_token(
    pos: &Pos,
    login: &qrcardapio::application::auth::AuthSuccess,
    op_id: &str,
    pin: &str,
) -> (StatusCode, String) {
    let form = format!("_csrf={}&operator_id={op_id}&pin={pin}", login.csrf_token);
    let res = post_form_json(&pos.app, login, "/dashboard/pos/operator/switch", form).await;
    let status = res.status();
    let text = body(res).await;
    if status == StatusCode::OK {
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        (status, json["token"].as_str().unwrap().to_owned())
    } else {
        (status, text)
    }
}

async fn post_form_json(
    app: &axum::Router,
    login: &qrcardapio::application::auth::AuthSuccess,
    path: &str,
    form: String,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::post(path)
                .header(
                    header::COOKIE,
                    format!("qr_session={}", login.raw_session_token),
                )
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn get_with_headers(
    app: &axum::Router,
    login: &qrcardapio::application::auth::AuthSuccess,
    path: &str,
    extra: &[(&str, &str)],
) -> axum::response::Response {
    let mut builder = Request::get(path).header(
        header::COOKIE,
        format!("qr_session={}", login.raw_session_token),
    );
    for (k, v) in extra {
        builder = builder.header(*k, *v);
    }
    app.clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn session_id_for(pos: &Pos, account_id: &str) -> String {
    sqlx::query_scalar("SELECT id FROM sessions WHERE account_id = ? ORDER BY rowid DESC LIMIT 1")
        .bind(account_id)
        .fetch_one(&pos.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn lower_pos_role_and_pin_validation_rules() {
    let pos_ops = [
        Operation::PosSaleRegister,
        Operation::PosCashRegisterOpen,
        Operation::PosCashMovementRegister,
        Operation::PosCashRegisterClose,
        Operation::PosSaleCancel,
        Operation::PosSaleRefund,
        Operation::PosDiscountApprove,
        Operation::PosStockAdjust,
        Operation::PosCashSessionReopen,
    ];
    for a in MemberRole::ALL {
        for b in MemberRole::ALL {
            let eff = lower_pos_role(a, b);
            for op in pos_ops {
                assert_eq!(op.permits(eff), op.permits(a) && op.permits(b));
            }
        }
    }
    for bad in ["1111", "1234", "4321", "123", "1234567", "12a4"] {
        assert!(validate_pin(bad).is_err(), "{bad}");
    }
    for ok in ["4829", "90412", "729405"] {
        assert_eq!(validate_pin(ok), Ok(ok));
    }

    let pos = Pos::new("pin-hash").await;
    let form = format!(
        "_csrf={}&pin=4829&pin_confirm=4829",
        pos.owner.login.csrf_token
    );
    let res = post_form(&pos.app, &pos.owner.login, "/dashboard/pos/pin", form).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let stored: String =
        sqlx::query_scalar("SELECT pin_hash FROM pos_operator_pins WHERE establishment_id = ?")
            .bind(&pos.est)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
    assert!(stored.starts_with("$argon2id$"));
}

#[tokio::test]
async fn manager_signed_in_with_cashier_by_pin_records_cashier_and_denies_manager_actions() {
    let pos = Pos::new("pin-mgr-csh").await;
    let manager = pos.manager("mgr-pin@example.test").await;
    let cashier = pos.cashier("csh-pin@example.test").await;
    pos.operator(manager.id(), "MGR").await.unwrap();
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let csh_op_id = operator_id(&pos, &cashier).await;
    make_pin(&pos, &cashier, "4829").await;
    let coffee = pos.product("Coffee", 1000).await;

    let (st, token) = switch_token(&pos, &manager.login, &csh_op_id, "4829").await;
    assert_eq!(st, StatusCode::OK);

    // Open session as cashier via manager's terminal.
    let open = post_form(
        &pos.app,
        &manager.login,
        "/dashboard/pos/sessions",
        format!(
            "_csrf={token}&cash_register_id={}&opening_float=10%2C00",
            pos.register_id
        ),
    )
    .await;
    assert_eq!(open.status(), StatusCode::SEE_OTHER);
    let sess_loc = location(&open);
    let sess_id = sess_loc.rsplit('/').next().unwrap().to_owned();
    let opened_by: String =
        sqlx::query_scalar("SELECT opened_by_operator_id FROM pos_cash_sessions WHERE id = ?")
            .bind(&sess_id)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
    assert_eq!(opened_by, csh_op_id);

    // Register sale as cashier.
    let sale_res = post_form(
        &pos.app,
        &manager.login,
        "/dashboard/pos/sales",
        format!(
            "_csrf={token}&idempotency_key=pin-s1&cash_session_id={sess_id}\
             &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0\
             &order_discount_kind=none&order_discount_value=0&discount_reason=\
             &cash_amount=10&cash_tendered=10&complete_now=1"
        ),
    )
    .await;
    assert_eq!(sale_res.status(), StatusCode::SEE_OTHER);
    let (order_id, sale_op): (String, String) = sqlx::query_as(
        "SELECT order_id, operator_id FROM pos_sales WHERE idempotency_key = 'pin-s1'",
    )
    .fetch_one(&pos.pool)
    .await
    .unwrap();
    assert_eq!(sale_op, csh_op_id);

    // Supply recorded for cashier.
    let mov = post_form(
        &pos.app,
        &manager.login,
        &format!("/dashboard/pos/sessions/{sess_id}/movements"),
        format!("_csrf={token}&idempotency_key=pin-m1&kind=supply&amount=5&reason=Troco"),
    )
    .await;
    assert_eq!(mov.status(), StatusCode::SEE_OTHER);
    let mov_op: String = sqlx::query_scalar(
        "SELECT operator_id FROM pos_cash_movements WHERE idempotency_key = 'pin-m1'",
    )
    .fetch_one(&pos.pool)
    .await
    .unwrap();
    assert_eq!(mov_op, csh_op_id);

    // Manager-only actions are denied while cashier is active by PIN.
    let payment = pos.payment(&order_id).await;
    for (path, fields) in [
        (
            format!("/dashboard/pos/sales/{order_id}/cancel"),
            format!("_csrf={token}"),
        ),
        (
            format!("/dashboard/pos/sales/{order_id}/refund"),
            format!(
                "_csrf={token}&method=cash&amount=1&expected_payment_version={}",
                payment.version
            ),
        ),
        (
            "/dashboard/pos/stock".to_owned(),
            format!("_csrf={token}&name=Copo&unit=un"),
        ),
        (
            "/dashboard/pos/settings".to_owned(),
            format!(
                "_csrf={token}&discount_threshold=10&withdrawal_threshold=100&default_printer_width=80mm"
            ),
        ),
        (
            format!("/dashboard/pos/sessions/{sess_id}/reopen"),
            format!("_csrf={token}&expected_version=1"),
        ),
    ] {
        let denied = post_form(&pos.app, &manager.login, &path, fields).await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(
        get(&pos.app, &manager.login, "/dashboard/pos/export")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // Closing is allowed for cashier and records cashier as closer.
    post_form(
        &pos.app,
        &manager.login,
        &format!("/dashboard/pos/sessions/{sess_id}/count"),
        format!("_csrf={token}&expected_version=1"),
    )
    .await;
    post_form(
        &pos.app,
        &manager.login,
        &format!("/dashboard/pos/sessions/{sess_id}/close"),
        format!("_csrf={token}&expected_version=2&counted_cash=25&counted_pix=0&counted_card=0"),
    )
    .await;
    let closed_by: String =
        sqlx::query_scalar("SELECT closed_by_operator_id FROM pos_cash_sessions WHERE id = ?")
            .bind(&sess_id)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
    assert_eq!(closed_by, csh_op_id);
}

#[tokio::test]
async fn cashier_signed_in_with_manager_or_owner_by_pin_succeeds_with_ledger_role() {
    let pos = Pos::new("pin-csh-mgr").await;
    let cashier = pos.cashier("csh-host@example.test").await;
    let manager = pos.manager("mgr-guest@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    pos.operator(manager.id(), "MGR").await.unwrap();
    let mgr_op_id = operator_id(&pos, &manager).await;
    let own_op = operator_id(&pos, &pos.owner).await;
    make_pin(&pos, &manager, "7391").await;
    make_pin(&pos, &pos.owner, "8462").await;
    let coffee = pos.product("Coffee", 1000).await;
    let session = pos.open(&cashier, &pos.register_id, 500).await.unwrap();

    for (who, op_id, pin, prefix) in [
        (&manager, mgr_op_id.as_str(), "7391", "m"),
        (&pos.owner, own_op.as_str(), "8462", "o"),
    ] {
        let (st, token) = switch_token(&pos, &cashier.login, op_id, pin).await;
        assert_eq!(st, StatusCode::OK);

        // Completed at once with mixed payment (cash + pix).
        let res = post_form(
            &pos.app,
            &cashier.login,
            "/dashboard/pos/sales",
            format!(
                "_csrf={token}&idempotency_key={prefix}-done&cash_session_id={}\
                 &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0\
                 &order_discount_kind=none&order_discount_value=0&discount_reason=\
                 &cash_amount=6&cash_tendered=6&pix_amount=4&complete_now=1",
                session.id
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert!(location(&res).starts_with("/dashboard/pos/receipts/"));

        let (order_id, sale_op): (String, String) =
            sqlx::query_as("SELECT order_id, operator_id FROM pos_sales WHERE idempotency_key = ?")
                .bind(format!("{prefix}-done"))
                .fetch_one(&pos.pool)
                .await
                .unwrap();
        assert_eq!(sale_op, op_id);

        let trans_actor: String = sqlx::query_scalar(
            "SELECT actor_account_id FROM order_transitions WHERE order_id = ? LIMIT 1",
        )
        .bind(&order_id)
        .fetch_one(&pos.pool)
        .await
        .unwrap();
        assert_eq!(trans_actor, who.id());

        let pay_actor: String = sqlx::query_scalar(
            "SELECT t.actor_account_id FROM order_payment_transitions t
             JOIN order_payments p ON p.establishment_id = t.establishment_id AND p.id = t.payment_id
             WHERE p.order_id = ? AND t.to_state = 'confirmed' LIMIT 1",
        )
        .bind(&order_id)
        .fetch_one(&pos.pool)
        .await
        .unwrap();
        assert_eq!(pay_actor, who.id());

        // Kept open and advanced.
        let open_sale = post_form(
            &pos.app,
            &cashier.login,
            "/dashboard/pos/sales",
            format!(
                "_csrf={token}&idempotency_key={prefix}-open&cash_session_id={}\
                 &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0\
                 &order_discount_kind=none&order_discount_value=0&discount_reason=\
                 &pix_amount=10&complete_now=0",
                session.id
            ),
        )
        .await;
        assert!(location(&open_sale).starts_with("/dashboard/pos/receipts/"));
        let open_order: String =
            sqlx::query_scalar("SELECT order_id FROM pos_sales WHERE idempotency_key = ?")
                .bind(format!("{prefix}-open"))
                .fetch_one(&pos.pool)
                .await
                .unwrap();
        let adv = post_form(
            &pos.app,
            &cashier.login,
            &format!("/dashboard/pos/sales/{open_order}/advance"),
            format!("_csrf={token}&expected_version=2"),
        )
        .await;
        assert_eq!(adv.status(), StatusCode::SEE_OTHER);
        let state: String = sqlx::query_scalar("SELECT state FROM orders WHERE id = ?")
            .bind(&open_order)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
        assert_eq!(state, "ready");

        // Still capped to cashier permissions.
        assert_eq!(
            post_form(
                &pos.app,
                &cashier.login,
                "/dashboard/pos/settings",
                format!("_csrf={token}&discount_threshold=10&withdrawal_threshold=100&default_printer_width=80mm"),
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
    }
}

#[tokio::test]
async fn manager_by_pin_still_needs_password_for_approvals_while_direct_manager_approves_alone() {
    let pos = Pos::new("pin-approval").await;
    let manager = pos.manager("mgr-appr@example.test").await;
    pos.operator(manager.id(), "MGR").await.unwrap();
    let mgr_op_id = operator_id(&pos, &manager).await;
    make_pin(&pos, &manager, "5924").await;
    let coffee = pos.product("Coffee", 1000).await;
    let session = pos.open(&manager, &pos.register_id, 100_000).await.unwrap();

    // Direct login: approves 50% discount and 600 withdrawal alone.
    let direct_sale = post_form(
        &pos.app,
        &manager.login,
        "/dashboard/pos/sales",
        format!(
            "_csrf={}&idempotency_key=dir-disc&cash_session_id={}\
             &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0\
             &order_discount_kind=percent&order_discount_value=50&discount_reason=\
             &cash_amount=5&cash_tendered=5&complete_now=1",
            manager.login.csrf_token, session.id
        ),
    )
    .await;
    assert!(location(&direct_sale).starts_with("/dashboard/pos/receipts/"));

    // By PIN: same 50% discount and large withdrawal are refused without e-mail/password!
    let (st, token) = switch_token(&pos, &manager.login, &mgr_op_id, "5924").await;
    assert_eq!(st, StatusCode::OK);
    let pin_disc = post_form_json(
        &pos.app,
        &manager.login,
        "/dashboard/pos/sales",
        format!(
            "_csrf={token}&idempotency_key=pin-disc&cash_session_id={}\
             &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0\
             &order_discount_kind=percent&order_discount_value=50&discount_reason=\
             &cash_amount=5&cash_tendered=5&complete_now=1",
            session.id
        ),
    )
    .await;
    assert_eq!(pin_disc.status(), StatusCode::FORBIDDEN);
    assert!(
        body(pin_disc)
            .await
            .contains("pos.error.discount_approval_required")
    );

    let pin_wd = post_form(
        &pos.app,
        &manager.login,
        &format!("/dashboard/pos/sessions/{}/movements", session.id),
        format!("_csrf={token}&idempotency_key=pin-wd&kind=withdrawal&amount=600&reason=Cofre"),
    )
    .await;
    assert_eq!(pin_wd.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&pin_wd),
        format!("/dashboard/pos/sessions/{}", session.id)
    );
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_cash_movements WHERE idempotency_key = 'pin-wd' AND establishment_id = ?")
            .await,
        0
    );

    // Providing e-mail and password succeeds even while operating by PIN.
    let approved = post_form_json(
        &pos.app,
        &manager.login,
        "/dashboard/pos/sales",
        format!(
            "_csrf={token}&idempotency_key=pin-disc-ok&cash_session_id={}\
             &product_id={coffee}&quantity=1&line_discount_kind=none&line_discount_value=0\
             &order_discount_kind=percent&order_discount_value=50&discount_reason=\
             &approver_email=mgr-appr%40example.test&approver_password=TestPassword123\
             &cash_amount=5&cash_tendered=5&complete_now=1",
            session.id
        ),
    )
    .await;
    assert_eq!(approved.status(), StatusCode::OK);
}

#[tokio::test]
async fn five_wrong_attempts_lock_operator_across_sessions_and_concurrency_caps_at_five() {
    let pos = Pos::new("pin-lock").await;
    let cashier = pos.cashier("csh-lock@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let csh_op_id = operator_id(&pos, &cashier).await;
    make_pin(&pos, &cashier, "6284").await;
    let other_login = login_account(
        &pos.pool,
        &PasswordService::new(),
        "csh-lock@example.test",
        "TestPassword123",
    )
    .await
    .unwrap();
    let s1 = session_id_for(&pos, &pos.owner.login.account.id).await;
    let s2 = session_id_for(&pos, &other_login.account.id).await;

    for expected in 1..=4 {
        let err = pin_service::switch_operator(
            &pos.pool,
            &pos.passwords,
            &s1,
            &pos.owner.login.csrf_token,
            &pos.est,
            pos.owner.id(),
            &csh_op_id,
            "9999",
            Utc::now(),
        )
        .await;
        assert_eq!(err.err().unwrap().i18n_key(), "pos.error.pin_wrong");
        let row = pos_pins::get_pin(&pos.pool, &pos.est, &csh_op_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.failed_attempts, expected);
    }

    // Two simultaneous 5th attempts: never exceed 5 failures and emit one `blocked` event.
    let (r1, r2) = tokio::join!(
        pin_service::switch_operator(
            &pos.pool,
            &pos.passwords,
            &s1,
            &pos.owner.login.csrf_token,
            &pos.est,
            pos.owner.id(),
            &csh_op_id,
            "9999",
            Utc::now(),
        ),
        pin_service::switch_operator(
            &pos.pool,
            &pos.passwords,
            &s2,
            &other_login.csrf_token,
            &pos.est,
            &other_login.account.id,
            &csh_op_id,
            "9999",
            Utc::now(),
        )
    );
    assert_eq!(r1.err().unwrap().i18n_key(), "pos.error.pin_locked");
    assert_eq!(r2.err().unwrap().i18n_key(), "pos.error.pin_locked");
    let row = pos_pins::get_pin(&pos.pool, &pos.est, &csh_op_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.failed_attempts, 5);
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_operator_events WHERE establishment_id = ? AND kind = 'blocked'")
            .await,
        1
    );

    // Right PIN is refused in BOTH sessions while locked.
    let (st_other, body_other) = switch_token(&pos, &other_login, &csh_op_id, "6284").await;
    assert_eq!(st_other, StatusCode::CONFLICT);
    assert!(body_other.contains("pos.error.pin_locked"));

    // After 15 minutes: a wrong PIN resets to attempt 1, and right PIN unlocks.
    let past = (Utc::now() - Duration::seconds(5)).to_rfc3339();
    sqlx::query("UPDATE pos_operator_pins SET locked_until = ? WHERE operator_id = ?")
        .bind(&past)
        .bind(&csh_op_id)
        .execute(&pos.pool)
        .await
        .unwrap();
    let err_after = pin_service::switch_operator(
        &pos.pool,
        &pos.passwords,
        &s1,
        &pos.owner.login.csrf_token,
        &pos.est,
        pos.owner.id(),
        &csh_op_id,
        "9999",
        Utc::now(),
    )
    .await;
    assert_eq!(err_after.err().unwrap().i18n_key(), "pos.error.pin_wrong");
    assert_eq!(
        pos_pins::get_pin(&pos.pool, &pos.est, &csh_op_id)
            .await
            .unwrap()
            .unwrap()
            .failed_attempts,
        1
    );
    let (ok_st, _) = switch_token(&pos, &other_login, &csh_op_id, "6284").await;
    assert_eq!(ok_st, StatusCode::OK);
}

#[tokio::test]
async fn idle_lock_unlock_token_persistence_and_settings_bounds() {
    let pos = Pos::new("pin-idle").await;
    let own_op = operator_id(&pos, &pos.owner).await;
    make_pin(&pos, &pos.owner, "4829").await;
    let (st, token) = switch_token(&pos, &pos.owner.login, &own_op, "4829").await;
    assert_eq!(st, StatusCode::OK);

    // Invalid bounds 4 and 61 refused.
    for bad in ["4", "61"] {
        let res = post_form(
            &pos.app,
            &pos.owner.login,
            "/dashboard/pos/pin/settings",
            format!("_csrf={token}&idle_minutes={bad}"),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }
    assert_eq!(
        pos_pins::idle_minutes_or_default(&pos.pool, &pos.est)
            .await
            .unwrap(),
        10
    );

    // Simulate 10 minutes + 1 second idle.
    let expired = (Utc::now() - Duration::seconds(601)).to_rfc3339();
    sqlx::query("UPDATE pos_active_operators SET last_used_at = ? WHERE establishment_id = ?")
        .bind(&expired)
        .bind(&pos.est)
        .execute(&pos.pool)
        .await
        .unwrap();

    // Locked counter page has NO sale form.
    let locked_html = body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await).await;
    assert!(!locked_html.contains("data-pos-sale-form"));
    assert!(locked_html.contains("pos-operator-dialog"));

    // Next POST is refused with pin_required and records nothing.
    let refused = post_form_json(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/registers",
        format!("_csrf={token}&name=ShouldNotExist"),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert!(body(refused).await.contains("pos.error.pin_required"));
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_cash_registers WHERE establishment_id = ? AND name = 'ShouldNotExist'")
            .await,
        0
    );

    // Unlocking the same operator preserves the exact bound token so open forms remain valid.
    let (unlock_st, unlocked_token) = switch_token(&pos, &pos.owner.login, &own_op, "4829").await;
    assert_eq!(unlock_st, StatusCode::OK);
    assert_eq!(unlocked_token, token);
    let ok_reg = post_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/registers",
        format!("_csrf={token}&name=AfterUnlock"),
    )
    .await;
    assert_eq!(ok_reg.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_cash_registers WHERE establishment_id = ? AND name = 'AfterUnlock'")
            .await,
        1
    );
}

#[tokio::test]
async fn switch_lifecycle_leave_middleware_unit_change_and_stale_tokens() {
    let pos = Pos::new("pin-leave").await;
    // Pin the session's active unit to `pos.est` before attaching a second establishment.
    let _ = get(&pos.app, &pos.owner.login, "/dashboard/pos").await;
    let other = pos.neighbour("pin-other-unit").await;
    sqlx::query(
        "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'owner', datetime('now'))",
    )
    .bind(&other.est)
    .bind(pos.owner.id())
    .execute(&pos.pool)
    .await
    .unwrap();
    let cashier = pos.cashier("csh-leave@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let csh_op_id = operator_id(&pos, &cashier).await;
    let own_op = operator_id(&pos, &pos.owner).await;
    make_pin(&pos, &cashier, "4829").await;
    make_pin(&pos, &pos.owner, "7391").await;

    let (st, token_csh) = switch_token(&pos, &pos.owner.login, &csh_op_id, "4829").await;
    assert_eq!(st, StatusCode::OK);

    // Must NOT end on theme.css, delivery poll, /dashboard/pos/stock, or scripted /dashboard/fleet reload.
    get_with_headers(
        &pos.app,
        &pos.owner.login,
        "/dashboard/theme.css",
        &[("accept", "text/css")],
    )
    .await;
    get_with_headers(
        &pos.app,
        &pos.owner.login,
        "/dashboard/delivery/orders",
        &[("accept", "application/json"), ("sec-fetch-mode", "cors")],
    )
    .await;
    get_with_headers(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/stock",
        &[("sec-fetch-mode", "navigate"), ("sec-fetch-user", "?1")],
    )
    .await;
    get_with_headers(
        &pos.app,
        &pos.owner.login,
        "/dashboard/fleet",
        &[("sec-fetch-mode", "navigate")],
    )
    .await;
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_active_operators WHERE establishment_id = ?")
            .await,
        1
    );

    // Switch to owner -> token_csh is now stale and refused with operator_changed.
    let (st2, _) = switch_token(&pos, &pos.owner.login, &own_op, "7391").await;
    assert_eq!(st2, StatusCode::OK);
    let stale_res = post_form_json(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        format!("_csrf={token_csh}&idempotency_key=stale-1"),
    )
    .await;
    assert_eq!(stale_res.status(), StatusCode::CONFLICT);
    assert!(body(stale_res).await.contains("pos.error.operator_changed"));

    // Navigation to /dashboard ends the switch.
    get_with_headers(
        &pos.app,
        &pos.owner.login,
        "/dashboard",
        &[("sec-fetch-mode", "navigate"), ("sec-fetch-user", "?1")],
    )
    .await;
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_active_operators WHERE establishment_id = ?")
            .await,
        0
    );

    // Unit change clears active switch and switching back does not restore it.
    let (_, token_after_end) = switch_token(&pos, &pos.owner.login, &own_op, "7391").await;
    let sess_id = session_id_for(&pos, pos.owner.id()).await;
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO session_active_units (session_id, establishment_id, updated_at)
         VALUES (?, ?, ?)
         ON CONFLICT(session_id) DO UPDATE SET establishment_id = excluded.establishment_id",
    )
    .bind(&sess_id)
    .bind(&other.est)
    .bind(&now)
    .execute(&pos.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE session_active_units SET establishment_id = ? WHERE session_id = ?")
        .bind(&pos.est)
        .bind(&sess_id)
        .execute(&pos.pool)
        .await
        .unwrap();
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_active_operators WHERE establishment_id = ?")
            .await,
        0
    );
    let after_unit = post_form_json(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/sales",
        format!("_csrf={token_after_end}&idempotency_key=after-unit"),
    )
    .await;
    assert_eq!(after_unit.status(), StatusCode::CONFLICT);
    assert!(
        body(after_unit)
            .await
            .contains("pos.error.operator_changed")
    );

    // Sign-out cascades from sessions.
    switch_token(&pos, &pos.owner.login, &own_op, "7391").await;
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_active_operators WHERE establishment_id = ?")
            .await,
        1
    );
    post_form(
        &pos.app,
        &pos.owner.login,
        "/logout",
        format!("_csrf={}", pos.owner.login.csrf_token),
    )
    .await;
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_active_operators WHERE establishment_id = ?")
            .await,
        0
    );
}

#[tokio::test]
async fn deactivation_role_loss_pin_clear_own_login_and_isolation() {
    let pos = Pos::new("pin-rev").await;
    let other = pos.neighbour("pin-rev-other").await;
    let _coffee = pos.product("Coffee", 1000).await;
    let _session = pos.open_own(0).await;
    let cashier = pos.cashier("csh-rev@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let csh_op_id = operator_id(&pos, &cashier).await;
    make_pin(&pos, &cashier, "4829").await;
    let (_, token) = switch_token(&pos, &pos.owner.login, &csh_op_id, "4829").await;

    // Cannot create own PIN while a switch is active on this session.
    let during_switch = post_form(
        &pos.app,
        &pos.owner.login,
        "/dashboard/pos/pin",
        format!("_csrf={token}&pin=8392&pin_confirm=8392"),
    )
    .await;
    assert_eq!(during_switch.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_operator_events WHERE establishment_id = ? AND kind = 'pin_created'")
            .await,
        0
    );

    // Cashier cannot clear another operator's PIN.
    let own_op = operator_id(&pos, &pos.owner).await;
    let csh_clear = post_form(
        &pos.app,
        &cashier.login,
        &format!("/dashboard/pos/operators/{own_op}/pin/clear"),
        format!("_csrf={}", cashier.login.csrf_token),
    )
    .await;
    assert_eq!(csh_clear.status(), StatusCode::FORBIDDEN);

    // Cross-tenant clear -> 404.
    let foreign_clear = post_form(
        &pos.app,
        &other.owner.login,
        &format!("/dashboard/pos/operators/{csh_op_id}/pin/clear"),
        format!("_csrf={}", other.owner.login.csrf_token),
    )
    .await;
    assert_eq!(foreign_clear.status(), StatusCode::NOT_FOUND);

    // Deactivating operator locks the switched session immediately.
    sqlx::query("UPDATE pos_operators SET is_active = 0 WHERE id = ?")
        .bind(&csh_op_id)
        .execute(&pos.pool)
        .await
        .unwrap();
    let html_deact = body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await).await;
    assert!(!html_deact.contains("data-pos-sale-form"));

    // Reactivate, lower role to waiter -> still locked.
    sqlx::query("UPDATE pos_operators SET is_active = 1 WHERE id = ?")
        .bind(&csh_op_id)
        .execute(&pos.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE establishment_member_roles SET member_role = 'waiter'
         WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(&pos.est)
    .bind(cashier.id())
    .execute(&pos.pool)
    .await
    .unwrap();
    assert!(
        !body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await)
            .await
            .contains("data-pos-sale-form")
    );

    // Restore role, clear PIN -> locked again.
    sqlx::query(
        "UPDATE establishment_member_roles SET member_role = 'cashier'
         WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(&pos.est)
    .bind(cashier.id())
    .execute(&pos.pool)
    .await
    .unwrap();
    assert!(
        body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await)
            .await
            .contains("data-pos-sale-form")
    );
    // Clear the PIN through the HTTP route (as a manager in their own session, not raw SQL):
    // deletes PIN, writes pin_cleared, and immediately locks the switched terminal.
    let manager = pos.manager("mgr-clear@example.test").await;
    let clear_res = post_form(
        &pos.app,
        &manager.login,
        &format!("/dashboard/pos/operators/{csh_op_id}/pin/clear"),
        format!("_csrf={}", manager.login.csrf_token),
    )
    .await;
    assert_eq!(clear_res.status(), StatusCode::SEE_OTHER);
    let remaining_pins: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pos_operator_pins WHERE establishment_id = ? AND operator_id = ?",
    )
    .bind(&pos.est)
    .bind(&csh_op_id)
    .fetch_one(&pos.pool)
    .await
    .unwrap();
    assert_eq!(remaining_pins, 0);
    // Use direct query bound to csh_op_id and verify the pin_cleared event exists.
    let cleared_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pos_operator_events WHERE establishment_id = ? AND operator_id = ? AND kind = 'pin_cleared'",
    )
    .bind(&pos.est)
    .bind(&csh_op_id)
    .fetch_one(&pos.pool)
    .await
    .unwrap();
    assert_eq!(cleared_events, 1);
    let locked_after_clear = body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await).await;
    assert!(!locked_after_clear.contains("data-pos-sale-form"));
    // Locked page includes operator_codes even for operators whose PIN was cleared (finding 19).
    assert!(locked_after_clear.contains(&format!("\"{csh_op_id}\":\"CSH\"")));
    // Locked page renders server-side dialog error, exit link to /dashboard, and empty-PIN notice (findings 24, 25).
    assert!(locked_after_clear.contains("data-pos-pin-error data-i18n=\"pos.pin.locked_body\""));
    assert!(locked_after_clear.contains("href=\"/dashboard\""));
    assert!(locked_after_clear.contains("pos.pin.no_pin_operators"));
}

#[tokio::test]
async fn expired_module_still_unlocks_terminal_and_closes_drawer_for_active_operator() {
    let pos = Pos::new("pin-exp-close").await;
    let cashier = pos.cashier("csh-exp@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let csh_op_id = operator_id(&pos, &cashier).await;
    make_pin(&pos, &cashier, "4829").await;
    let (_, token) = switch_token(&pos, &pos.owner.login, &csh_op_id, "4829").await;
    let _session = pos.open_own(0).await;

    // Expire the module and force the switched terminal into idle lock.
    sqlx::query(
        "UPDATE entitlement_grants SET ends_on = date('now', '-1 day') WHERE establishment_id = ?",
    )
    .bind(&pos.est)
    .execute(&pos.pool)
    .await
    .unwrap();
    let expired_at = (Utc::now() - Duration::minutes(20)).to_rfc3339();
    sqlx::query("UPDATE pos_active_operators SET last_used_at = ? WHERE establishment_id = ?")
        .bind(&expired_at)
        .bind(&pos.est)
        .execute(&pos.pool)
        .await
        .unwrap();

    // Unlock must succeed after expiry (PosCashRegisterClose stays allowed).
    let (unlock_st, unlocked_token) =
        switch_token(&pos, &pos.owner.login, &csh_op_id, "4829").await;
    assert_eq!(unlock_st, StatusCode::OK);
    assert_eq!(unlocked_token, token);

    // Count and close the open drawer for that operator.
    let sid: String =
        sqlx::query_scalar("SELECT id FROM pos_cash_sessions WHERE establishment_id = ? LIMIT 1")
            .bind(&pos.est)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
    let count_res = post_form(
        &pos.app,
        &pos.owner.login,
        &format!("/dashboard/pos/sessions/{sid}/count"),
        format!("_csrf={token}&expected_version=1"),
    )
    .await;
    assert_eq!(count_res.status(), StatusCode::SEE_OTHER);
    let close_res = post_form(
        &pos.app,
        &pos.owner.login,
        &format!("/dashboard/pos/sessions/{sid}/close"),
        format!("_csrf={token}&expected_version=2&counted_cash=0&counted_pix=0&counted_card=0"),
    )
    .await;
    assert_eq!(close_res.status(), StatusCode::SEE_OTHER);
    let state: String = sqlx::query_scalar("SELECT state FROM pos_cash_sessions WHERE id = ?")
        .bind(&sid)
        .fetch_one(&pos.pool)
        .await
        .unwrap();
    assert_eq!(state, "closed");
}

#[tokio::test]
async fn privacy_audit_append_only_and_establishment_cascade() {
    let pos = Pos::new("pin-priv").await;
    let cashier = pos.cashier("secret-cashier-email@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let csh_op_id = operator_id(&pos, &cashier).await;
    make_pin(&pos, &cashier, "4829").await;
    let coffee = pos.product("Coffee", 1000).await;
    let session = pos.open_own(0).await;

    // Operator dropdown in #pos-operator-dialog must never contain e-mails.
    let counter_html = body(get(&pos.app, &cashier.login, "/dashboard/pos").await).await;
    let dialog_start = counter_html.find("id=\"pos-operator-dialog\"").unwrap();
    let dialog_end = counter_html[dialog_start..].find("</dialog>").unwrap();
    let dialog_html = &counter_html[dialog_start..dialog_start + dialog_end];
    assert!(dialog_html.contains("CSH"));
    assert!(!dialog_html.contains("secret-cashier-email@example.test"));
    // Cashier does NOT see the events log.
    assert!(!counter_html.contains("pos-events-list"));

    // Owner sees events log, translated role labels (no raw "(owner)"/"(cashier)"), and no argon2 in export.
    switch_token(&pos, &pos.owner.login, &csh_op_id, "4829").await;
    get_with_headers(
        &pos.app,
        &pos.owner.login,
        "/dashboard",
        &[("sec-fetch-mode", "navigate"), ("sec-fetch-user", "?1")],
    )
    .await;
    let owner_html = body(get(&pos.app, &pos.owner.login, "/dashboard/pos").await).await;
    assert!(owner_html.contains("pos-events-list"));
    assert!(owner_html.contains("units.role.owner"));
    assert!(owner_html.contains("units.role.cashier"));
    assert!(!owner_html.contains("(owner)"));
    assert!(!owner_html.contains("(cashier)"));
    let export_text = body(get(&pos.app, &pos.owner.login, "/dashboard/pos/export").await).await;
    assert!(!export_text.contains("argon2"));

    // Insert rows into pin_settings, discarded_sales, and offline_sales for full cascade check.
    let now = Utc::now().to_rfc3339();
    pos_pins::upsert_idle_minutes(&pos.pool, &pos.est, 15, &now)
        .await
        .unwrap();
    let sale = pos
        .sell(
            &pos.owner,
            Sale::of(&session, "disc-seed", &coffee, vec![pix(1000)]),
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pos_discarded_sales (
            id, establishment_id, idempotency_key, operator_id, cash_session_id,
            total_centavos, reason, sold_at, discarded_by_account_id, discarded_at
         ) VALUES (?, ?, 'disc-1', ?, ?, 1000, 'typing_error', ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&pos.est)
    .bind(&csh_op_id)
    .bind(&session.id)
    .bind(&now)
    .bind(pos.owner.id())
    .bind(&now)
    .execute(&pos.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pos_offline_sales (order_id, establishment_id, operator_id, sold_at, received_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&sale.order_id)
    .bind(&pos.est)
    .bind(&csh_op_id)
    .bind(&now)
    .bind(&now)
    .execute(&pos.pool)
    .await
    .unwrap();

    // Append-only triggers block UPDATE and DELETE while establishment exists.
    for sql in [
        "UPDATE pos_operator_events SET kind = 'switched' WHERE establishment_id = ?",
        "DELETE FROM pos_operator_events WHERE establishment_id = ?",
        "UPDATE pos_discarded_sales SET reason = 'other' WHERE establishment_id = ?",
        "DELETE FROM pos_discarded_sales WHERE establishment_id = ?",
        "UPDATE pos_offline_sales SET sold_at = 'x' WHERE establishment_id = ?",
        "DELETE FROM pos_offline_sales WHERE establishment_id = ?",
    ] {
        assert!(
            sqlx::query(sql)
                .bind(&pos.est)
                .execute(&pos.pool)
                .await
                .is_err(),
            "{sql}"
        );
    }

    // Deleting the establishment removes rows from all six new tables cleanly.
    sqlx::query("DELETE FROM establishments WHERE id = ?")
        .bind(&pos.est)
        .execute(&pos.pool)
        .await
        .unwrap();
    for sql in [
        "SELECT COUNT(*) FROM pos_operator_pins WHERE establishment_id = ?",
        "SELECT COUNT(*) FROM pos_active_operators WHERE establishment_id = ?",
        "SELECT COUNT(*) FROM pos_pin_settings WHERE establishment_id = ?",
        "SELECT COUNT(*) FROM pos_operator_events WHERE establishment_id = ?",
        "SELECT COUNT(*) FROM pos_discarded_sales WHERE establishment_id = ?",
        "SELECT COUNT(*) FROM pos_offline_sales WHERE establishment_id = ?",
    ] {
        let count: i64 = sqlx::query_scalar(sql)
            .bind(&pos.est)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "{sql}");
    }
}
