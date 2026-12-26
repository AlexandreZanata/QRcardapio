use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;

use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::team;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::infrastructure::database::queries::fleet_couriers;

use crate::support::{assign_role_via_invite, get, location, manager, owner, post_form};
use crate::{
    body_text, count_membership_rows, csrf_from_html, get_public, get_with_cookie, grant_module,
    post_invite, setup, standalone_user,
};

#[tokio::test]
async fn register_and_login_return_to_invite_without_onboarding_or_open_redirect() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "bistro-auth").await;
    let inv = team::create_invitation(
        &pool,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        "waiter",
        "",
        None,
    )
    .await
    .unwrap();

    // Register through invite -> redirects directly to /invite/{token}, NOT /onboarding.
    let reg_res = app
        .clone()
        .oneshot(
            Request::post(format!("/register?invite={}", inv.raw_token))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    "email=convidado%40example.test&password=SafePassword123&password_confirm=SafePassword123&website=",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reg_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&reg_res), format!("/invite/{}", inv.raw_token));
    assert_eq!(reg_res.headers()[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(reg_res.headers()["x-robots-tag"], "noindex, nofollow");
    let set_cookies: Vec<_> = reg_res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert!(
        set_cookies
            .iter()
            .any(|c| c.contains("qr_flash=ok:team.flash.registered")
                || c.contains("qr_flash=ok%3Ateam.flash.registered")),
        "expected team.flash.registered cookie, got {set_cookies:?}"
    );

    let session_cookie = set_cookies
        .iter()
        .find(|c| c.starts_with("qr_session="))
        .expect("missing qr_session cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let acc_id: String =
        sqlx::query_scalar("SELECT id FROM accounts WHERE email = 'convidado@example.test'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let owned_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM establishment_members WHERE account_id = ?")
            .bind(&acc_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(owned_before, 0, "must not auto-create an establishment");

    let invite_html = body_text(
        get_with_cookie(&app, &format!("/invite/{}", inv.raw_token), &session_cookie).await,
    )
    .await;
    let csrf = csrf_from_html(&invite_html);
    let accept_res = app
        .clone()
        .oneshot(
            Request::post(format!("/invite/{}/accept", inv.raw_token))
                .header(header::COOKIE, &session_cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("_csrf={csrf}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accept_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&accept_res), "/dashboard");
    assert_eq!(count_membership_rows(&pool, &est_id, &acc_id).await, 1);

    // Login with existing account returns to the invite link.
    let inv2 = team::create_invitation(
        &pool,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        "cashier",
        "",
        None,
    )
    .await
    .unwrap();
    let login_res = app
        .clone()
        .oneshot(
            Request::post(format!("/login?invite={}", inv2.raw_token))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    "email=convidado%40example.test&password=SafePassword123",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&login_res), format!("/invite/{}", inv2.raw_token));

    // Arbitrary return URLs are ignored completely.
    for bad in [
        "/login?invite=https://evil.example",
        "/login?invite=//evil.example/foo",
        "/register?invite=short",
    ] {
        let html = body_text(get_public(&app, bad).await).await;
        assert!(!html.contains("evil.example"));
        assert!(!html.contains("?invite="));
    }
}

#[tokio::test]
async fn courier_profile_linking_unlinking_refusal_and_history_retention() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "bistro-frota").await;
    grant_module(&pool, &est_id, &owner_sess.account.id, "fleet").await;

    let courier_id = couriers::create_courier(
        &pool,
        CourierInput {
            establishment_id: &est_id,
            display_name: "Lucas Moto",
            phone: "11988887777",
            vehicle_kind: "motorcycle",
            fee_per_delivery_centavos: 850,
        },
    )
    .await
    .unwrap();

    // Fleet couriers page has no email input and lets owner invite from the profile.
    let fleet_html = body_text(get(&app, &owner_sess, "/dashboard/fleet/couriers").await).await;
    assert!(!fleet_html.contains("name=\"email\""));
    assert!(fleet_html.contains(&courier_id));

    // Missing courier_id is refused for role = courier.
    let missing = post_invite(&app, &owner_sess, "courier", "", "").await;
    assert_eq!(missing.status(), StatusCode::SEE_OTHER);

    // Create two invitations for the same unlinked courier profile.
    let inv1 = team::create_invitation(
        &pool,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        "courier",
        "Lucas 1",
        Some(&courier_id),
    )
    .await
    .unwrap();
    let inv2 = team::create_invitation(
        &pool,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        "courier",
        "Lucas 2",
        Some(&courier_id),
    )
    .await
    .unwrap();

    let acc1 = standalone_user(&pool, "lucas1@example.test").await;
    let acc2 = standalone_user(&pool, "lucas2@example.test").await;
    let ok = post_form(
        &app,
        &acc1,
        &format!("/invite/{}/accept", inv1.raw_token),
        format!("_csrf={}", acc1.csrf_token),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&ok), "/courier");

    // Second invite refuses cleanly because profile is now linked.
    let clash = post_form(
        &app,
        &acc2,
        &format!("/invite/{}/accept", inv2.raw_token),
        format!("_csrf={}", acc2.csrf_token),
    )
    .await;
    assert_eq!(clash.status(), StatusCode::CONFLICT);
    let linked = fleet_couriers::get_courier(&pool, &est_id, &courier_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(linked.account_id.as_deref(), Some(acc1.account.id.as_str()));

    // Create an external delivery and payout entry before removal to prove history stays intact.
    let (delivery_id, _) = qrcardapio::application::fleet::deliveries::register_delivery(
        &pool,
        qrcardapio::application::fleet::deliveries::RegisterDeliveryInput {
            establishment_id: &est_id,
            source: qrcardapio::domain::fleet::DeliverySource::External,
            external_reference: "HIST-1",
            recipient_label: "Paula",
            dropoff_address: "Rua Historico, 10",
            notes: "",
            collect_centavos: 0,
        },
    )
    .await
    .unwrap();
    qrcardapio::application::fleet::deliveries::transition_delivery(
        &pool,
        qrcardapio::application::fleet::deliveries::DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &delivery_id,
            to_state: qrcardapio::domain::commerce::state_machine::DeliveryState::Assigned,
            expected_version: 1,
            actor: qrcardapio::domain::commerce::state_machine::Actor::Owner,
            actor_account_id: Some(&owner_sess.account.id),
            courier_id: Some(&courier_id),
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    qrcardapio::application::fleet::deliveries::record_payout_entry(
        &pool,
        qrcardapio::application::fleet::deliveries::PayoutInput {
            establishment_id: &est_id,
            courier_id: &courier_id,
            kind: qrcardapio::domain::fleet::PayoutKind::Adjustment,
            amount_centavos: 500,
            reverses_entry_id: None,
            note: "bonus",
            created_by_account_id: &owner_sess.account.id,
        },
    )
    .await
    .unwrap();

    // Removing the courier unlinks account_id while preserving the profile, delivery, and payout.
    let rm = post_form(
        &app,
        &owner_sess,
        &format!("/dashboard/team/members/{}/remove", acc1.account.id),
        format!("_csrf={}", owner_sess.csrf_token),
    )
    .await;
    assert_eq!(rm.status(), StatusCode::SEE_OTHER);
    let after = fleet_couriers::get_courier(&pool, &est_id, &courier_id)
        .await
        .unwrap()
        .unwrap();
    assert!(after.account_id.is_none());
    assert_eq!(after.display_name, "Lucas Moto");
    assert_eq!(after.fee_per_delivery_centavos, 850);
    let kept_delivery_courier: String =
        sqlx::query_scalar("SELECT courier_id FROM fleet_deliveries WHERE id = ?")
            .bind(&delivery_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kept_delivery_courier, courier_id);
    let kept_payout_courier: String = sqlx::query_scalar(
        "SELECT courier_id FROM fleet_courier_payout_entries WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept_payout_courier, courier_id);

    // Deactivated courier profile refuses acceptance too.
    sqlx::query("UPDATE fleet_couriers SET is_active = 0 WHERE id = ?")
        .bind(&courier_id)
        .execute(&pool)
        .await
        .unwrap();
    let inactive_refuse = post_form(
        &app,
        &acc2,
        &format!("/invite/{}/accept", inv2.raw_token),
        format!("_csrf={}", acc2.csrf_token),
    )
    .await;
    assert_eq!(inactive_refuse.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn demoting_or_removing_manager_revokes_connect_credentials_and_mcp_grants() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "bistro-mcp").await;
    let mgr_demote = manager(&pool, &est_id, "mgr-demote@example.test").await;
    let mgr_remove = manager(&pool, &est_id, "mgr-remove@example.test").await;

    for (idx, mgr) in [&mgr_demote, &mgr_remove].into_iter().enumerate() {
        let cred_id = format!("cred-{idx}");
        let prefix = format!("qrck_0000000000{idx}");
        let secret_hash = qrcardapio::infrastructure::security::sha256_hex(&cred_id);
        sqlx::query(
            "INSERT INTO connect_credentials (
                id, establishment_id, label, prefix, secret_hash, last4, created_by, created_at
             ) VALUES (?, ?, 'ERP', ?, ?, '1234', ?, datetime('now'))",
        )
        .bind(&cred_id)
        .bind(&est_id)
        .bind(&prefix)
        .bind(&secret_hash)
        .bind(&mgr.account.id)
        .execute(&pool)
        .await
        .unwrap();

        let grant_id = format!("grant-{idx}");
        sqlx::query(
            "INSERT INTO mcp_grants (
                id, establishment_id, account_id, client_id, resource, scope,
                access_hash, refresh_hash, access_expires_at, refresh_expires_at, created_at
             ) VALUES (?, ?, ?, 'client', 'https://menu.example.test/mcp', 'menu.read', ?, ?, 9999999999, 9999999999, datetime('now'))",
        )
        .bind(&grant_id)
        .bind(&est_id)
        .bind(&mgr.account.id)
        .bind(qrcardapio::infrastructure::security::sha256_hex(&format!("acc-{idx}")))
        .bind(qrcardapio::infrastructure::security::sha256_hex(&format!("ref-{idx}")))
        .execute(&pool)
        .await
        .unwrap();
    }

    // Demote manager -> waiter: Connect credential revoked + MCP grant cascaded away + single membership row.
    let demoted = post_form(
        &app,
        &owner_sess,
        &format!("/dashboard/team/members/{}/role", mgr_demote.account.id),
        format!("_csrf={}&role=waiter", owner_sess.csrf_token),
    )
    .await;
    assert_eq!(demoted.status(), StatusCode::SEE_OTHER);
    let rev0: Option<String> =
        sqlx::query_scalar("SELECT revoked_at FROM connect_credentials WHERE id = 'cred-0'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(rev0.is_some());
    let g0: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mcp_grants WHERE id = 'grant-0'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(g0, 0);
    assert_eq!(
        count_membership_rows(&pool, &est_id, &mgr_demote.account.id).await,
        1
    );

    // Remove manager: Connect credential revoked + MCP grant cascaded away + zero membership rows.
    let removed = post_form(
        &app,
        &owner_sess,
        &format!("/dashboard/team/members/{}/remove", mgr_remove.account.id),
        format!("_csrf={}", owner_sess.csrf_token),
    )
    .await;
    assert_eq!(removed.status(), StatusCode::SEE_OTHER);
    let rev1: Option<String> =
        sqlx::query_scalar("SELECT revoked_at FROM connect_credentials WHERE id = 'cred-1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(rev1.is_some());
    let g1: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mcp_grants WHERE id = 'grant-1'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(g1, 0);
    assert_eq!(
        count_membership_rows(&pool, &est_id, &mgr_remove.account.id).await,
        0
    );

    // Keep POS operator row history intact when a member is removed.
    let mut op_user = standalone_user(&pool, "pos-hist@example.test").await;
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut op_user,
        "cashier",
        None,
    )
    .await;
    sqlx::query(
        "INSERT INTO pos_operators (id, establishment_id, account_id, display_code, is_active, created_at, updated_at)
         VALUES ('op-1', ?, ?, 'CX1', 1, datetime('now'), datetime('now'))",
    )
    .bind(&est_id)
    .bind(&op_user.account.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        post_form(
            &app,
            &owner_sess,
            &format!("/dashboard/team/members/{}/remove", op_user.account.id),
            format!("_csrf={}", owner_sess.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let op_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pos_operators WHERE id = 'op-1'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(op_exists, 1);
}
