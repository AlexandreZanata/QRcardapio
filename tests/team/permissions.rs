use axum::http::StatusCode;
use chrono::Utc;

use qrcardapio::application::team;
use qrcardapio::domain::entitlements::{MemberRole, OperationalStatus};
use qrcardapio::infrastructure::database::queries::{domain_events, entitlements};

use crate::support::{assign_role_via_invite, get, location, manager, owner, post_form};
use crate::{
    body_text, cookie_of, count_membership_rows, get_with_cookie, grant_module, post_invite, setup,
    standalone_user,
};

#[tokio::test]
async fn role_matrix_self_protection_cross_tenant_and_csrf() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_a, est_a) = owner(&pool, "perm-a").await;
    let (owner_b, est_b) = owner(&pool, "perm-b").await;
    let mgr_a = manager(&pool, &est_a, "mgr-a@example.test").await;
    let mgr_a2 = manager(&pool, &est_a, "mgr-a2@example.test").await;
    let mut waiter_a = standalone_user(&pool, "waiter-a@example.test").await;
    assign_role_via_invite(
        &pool,
        &est_a,
        &owner_a,
        MemberRole::Owner,
        &mut waiter_a,
        "waiter",
        None,
    )
    .await;

    // Staff cannot view team page, manage invites, or see the Team nav link.
    assert_eq!(
        get(&app, &waiter_a, "/dashboard/team").await.status(),
        StatusCode::FORBIDDEN
    );
    let waiter_dash_res = get(&app, &waiter_a, "/dashboard").await;
    assert_eq!(waiter_dash_res.status(), StatusCode::OK);
    let waiter_dash = body_text(waiter_dash_res).await;
    assert!(!waiter_dash.contains("href=\"/dashboard/team\""));
    assert_eq!(
        post_invite(&app, &waiter_a, "waiter", "", "")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // Manager cannot invite manager, revoke manager invite, promote to manager, or touch manager/owner/self.
    assert_eq!(
        post_invite(&app, &mgr_a, "manager", "", "").await.status(),
        StatusCode::FORBIDDEN
    );
    let mgr_inv = team::create_invitation(
        &pool,
        &est_a,
        &owner_a.account.id,
        MemberRole::Owner,
        "manager",
        "",
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        post_form(
            &app,
            &mgr_a,
            &format!("/dashboard/team/invitations/{}/revoke", mgr_inv.id),
            format!("_csrf={}", mgr_a.csrf_token),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    for (target, role) in [
        (&owner_a.account.id, "waiter"),
        (&mgr_a.account.id, "waiter"),
        (&mgr_a2.account.id, "waiter"),
        (&waiter_a.account.id, "manager"),
    ] {
        assert_eq!(
            post_form(
                &app,
                &mgr_a,
                &format!("/dashboard/team/members/{target}/role"),
                format!("_csrf={}&role={role}", mgr_a.csrf_token),
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        post_form(
            &app,
            &mgr_a,
            &format!("/dashboard/team/members/{}/remove", mgr_a2.account.id),
            format!("_csrf={}", mgr_a.csrf_token),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    // Owner cannot change/remove self or another owner.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            &format!("/dashboard/team/members/{}/remove", owner_a.account.id),
            format!("_csrf={}", owner_a.csrf_token),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // Cross-tenant owner B cannot revoke est A invite or edit/remove est A member.
    assert_eq!(
        post_form(
            &app,
            &owner_b,
            &format!("/dashboard/team/invitations/{}/revoke", mgr_inv.id),
            format!("_csrf={}", owner_b.csrf_token),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_form(
            &app,
            &owner_b,
            &format!("/dashboard/team/members/{}/role", waiter_a.account.id),
            format!("_csrf={}&role=cashier", owner_b.csrf_token),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_form(
            &app,
            &owner_b,
            &format!("/dashboard/team/members/{}/remove", waiter_a.account.id),
            format!("_csrf={}", owner_b.csrf_token),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Missing/invalid CSRF refused on all team POSTs and invite accept.
    assert_eq!(
        post_form(
            &app,
            &owner_a,
            "/dashboard/team/invitations",
            "_csrf=wrong&role=waiter".into(),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_form(
            &app,
            &owner_b,
            &format!("/invite/{}/accept", mgr_inv.raw_token),
            "_csrf=wrong".into(),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // Manager can change waiter -> cashier and remove waiter; removal takes effect on next request.
    let changed = post_form(
        &app,
        &mgr_a,
        &format!("/dashboard/team/members/{}/role", waiter_a.account.id),
        format!("_csrf={}&role=cashier", mgr_a.csrf_token),
    )
    .await;
    assert_eq!(changed.status(), StatusCode::SEE_OTHER);
    let waiter_role: String = sqlx::query_scalar(
        "SELECT member_role FROM establishment_member_roles WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(&est_a)
    .bind(&waiter_a.account.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(waiter_role, "cashier");

    let removed = post_form(
        &app,
        &mgr_a,
        &format!("/dashboard/team/members/{}/remove", waiter_a.account.id),
        format!("_csrf={}", mgr_a.csrf_token),
    )
    .await;
    assert_eq!(removed.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        count_membership_rows(&pool, &est_a, &waiter_a.account.id).await,
        0
    );
    // Next request from a removed member with no other unit redirects to /onboarding immediately.
    let lost = get(&app, &waiter_a, "/dashboard").await;
    assert_eq!(lost.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&lost), "/onboarding");
    // A removed member who still owns another unit gets redirected to /dashboard/units (ActiveUnit::Lost).
    let mut multi_staff = owner(&pool, "multi-staff-own").await.0;
    assign_role_via_invite(
        &pool,
        &est_a,
        &owner_a,
        MemberRole::Owner,
        &mut multi_staff,
        "waiter",
        None,
    )
    .await;
    let rm_multi = post_form(
        &app,
        &mgr_a,
        &format!("/dashboard/team/members/{}/remove", multi_staff.account.id),
        format!("_csrf={}", mgr_a.csrf_token),
    )
    .await;
    assert_eq!(rm_multi.status(), StatusCode::SEE_OTHER);
    let lost_multi = get(&app, &multi_staff, "/dashboard").await;
    assert_eq!(lost_multi.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&lost_multi), "/dashboard/units");
    let _ = est_b;
}

#[tokio::test]
async fn downgrade_blocked_upgrade_single_row_csrf_rotation_and_security_suspension() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "bistro-regras").await;
    let mgr_sess = manager(&pool, &est_id, "mgr-regras@example.test").await;
    let staff = standalone_user(&pool, "staff-regras@example.test").await;

    let waiter_inv = team::create_invitation(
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

    // Owner and manager cannot accept a waiter invitation; invitation stays usable.
    for higher in [&owner_sess, &mgr_sess] {
        let res = post_form(
            &app,
            higher,
            &format!("/invite/{}/accept", waiter_inv.raw_token),
            format!("_csrf={}", higher.csrf_token),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let view = body_text(
            get_with_cookie(
                &app,
                &format!("/invite/{}", waiter_inv.raw_token),
                &cookie_of(higher),
            )
            .await,
        )
        .await;
        assert!(view.contains("team.invite.already_higher_role"));
        assert!(!view.contains("/accept"));
    }

    // Staff accepts waiter invitation -> joins and rotates CSRF token.
    let accepted = post_form(
        &app,
        &staff,
        &format!("/invite/{}/accept", waiter_inv.raw_token),
        format!("_csrf={}", staff.csrf_token),
    )
    .await;
    assert_eq!(accepted.status(), StatusCode::SEE_OTHER);
    let active_est: String = sqlx::query_scalar(
        "SELECT establishment_id FROM session_active_units sau
         JOIN sessions s ON s.id = sau.session_id WHERE s.account_id = ?",
    )
    .bind(&staff.account.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active_est, est_id);
    let rotated_csrf: String =
        sqlx::query_scalar("SELECT csrf_token FROM sessions WHERE account_id = ?")
            .bind(&staff.account.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(rotated_csrf, staff.csrf_token);

    // Staff viewing a cashier invitation sees the role-change notice before clicking.
    let cashier_inv = team::create_invitation(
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
    let preview = body_text(
        get_with_cookie(
            &app,
            &format!("/invite/{}", cashier_inv.raw_token),
            &cookie_of(&staff),
        )
        .await,
    )
    .await;
    assert!(preview.contains("team.invite.role_change_notice"));
    assert_eq!(
        post_form(
            &app,
            &staff,
            &format!("/invite/{}/accept", cashier_inv.raw_token),
            format!("_csrf={rotated_csrf}"),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        count_membership_rows(&pool, &est_id, &staff.account.id).await,
        1
    );

    // Accepting a manager invitation as staff removes the staff row in the same tx.
    let rotated_csrf2: String =
        sqlx::query_scalar("SELECT csrf_token FROM sessions WHERE account_id = ?")
            .bind(&staff.account.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let mgr_inv = team::create_invitation(
        &pool,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        "manager",
        "",
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        post_form(
            &app,
            &staff,
            &format!("/invite/{}/accept", mgr_inv.raw_token),
            format!("_csrf={rotated_csrf2}"),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        count_membership_rows(&pool, &est_id, &staff.account.id).await,
        1
    );
    let in_members: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_members WHERE establishment_id = ? AND account_id = ? AND member_role = 'manager'",
    )
    .bind(&est_id)
    .bind(&staff.account.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(in_members, 1);

    // Security suspension blocks accept while leaving the invite usable; admin suspension does not block team management.
    let extra_inv = team::create_invitation(
        &pool,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        "kitchen_operator",
        "",
        None,
    )
    .await
    .unwrap();
    let newcomer = standalone_user(&pool, "newcomer-sec@example.test").await;
    let mut tx = pool.begin().await.unwrap();
    entitlements::set_operational_status(
        &mut tx,
        &est_id,
        OperationalStatus::SuspendedSecurity.as_str(),
        "abuse",
        &owner_sess.account.id,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        post_form(
            &app,
            &newcomer,
            &format!("/invite/{}/accept", extra_inv.raw_token),
            format!("_csrf={}", newcomer.csrf_token),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let still_pending: Option<String> =
        sqlx::query_scalar("SELECT accepted_at FROM member_invitations WHERE id = ?")
            .bind(&extra_inv.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(still_pending.is_none());

    let mut tx = pool.begin().await.unwrap();
    entitlements::set_operational_status(
        &mut tx,
        &est_id,
        OperationalStatus::SuspendedAdmin.as_str(),
        "billing",
        &owner_sess.account.id,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        get(&app, &owner_sess, "/dashboard/team").await.status(),
        StatusCode::OK
    );

    // Role start pages reflect granted modules without redirect loops.
    let mut tx = pool.begin().await.unwrap();
    entitlements::set_operational_status(
        &mut tx,
        &est_id,
        OperationalStatus::Active.as_str(),
        "clear",
        &owner_sess.account.id,
        &Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    grant_module(&pool, &est_id, &owner_sess.account.id, "kitchen").await;
    grant_module(&pool, &est_id, &owner_sess.account.id, "tables").await;
    let cook = standalone_user(&pool, "cook-start@example.test").await;
    let accepted_cook = post_form(
        &app,
        &cook,
        &format!("/invite/{}/accept", extra_inv.raw_token),
        format!("_csrf={}", cook.csrf_token),
    )
    .await;
    assert_eq!(location(&accepted_cook), "/dashboard/kitchen");

    let events = domain_events::list_for_establishment(&pool, &est_id)
        .await
        .unwrap();
    let actions: Vec<String> = events
        .iter()
        .filter(|e| e.event_type == "MemberRoleChanged")
        .map(|e| {
            serde_json::from_str::<serde_json::Value>(&e.payload).unwrap()["action"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(actions, vec!["joined", "changed", "changed", "joined"]);
}
