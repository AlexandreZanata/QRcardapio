use axum::http::StatusCode;

use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::fleet::deliveries::{
    self, DeliveryTransitionInput, RegisterDeliveryInput,
};
use qrcardapio::application::team;
use qrcardapio::domain::commerce::state_machine::{Actor, DeliveryState};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::domain::fleet::DeliverySource;
use qrcardapio::infrastructure::database::queries::fleet_locations;

use crate::support::{assign_role_via_invite, get, location, manager, owner, post_form};
use crate::{
    body_text, cookie_of, csrf_from_html, get_public, get_with_cookie, grant_module, post_invite,
    setup, standalone_user,
};

#[tokio::test]
async fn manager_removal_and_demotion_revoke_only_their_invitations_and_recheck_actor() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "revoke-creator").await;
    let mgr_remove = manager(&pool, &est_id, "mgr-rm@example.test").await;
    let mgr_demote = manager(&pool, &est_id, "mgr-dm@example.test").await;

    let inv_by_rm = team::create_invitation(
        &pool,
        &est_id,
        &mgr_remove.account.id,
        MemberRole::Manager,
        "waiter",
        "",
        None,
    )
    .await
    .unwrap();
    let inv_by_dm = team::create_invitation(
        &pool,
        &est_id,
        &mgr_demote.account.id,
        MemberRole::Manager,
        "cashier",
        "",
        None,
    )
    .await
    .unwrap();
    let inv_by_owner = team::create_invitation(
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

    // Remove mgr_remove -> their invite is revoked; stale manager create is rejected inside tx.
    assert_eq!(
        post_form(
            &app,
            &owner_sess,
            &format!("/dashboard/team/members/{}/remove", mgr_remove.account.id),
            format!("_csrf={}", owner_sess.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        get_public(&app, &format!("/invite/{}", inv_by_rm.raw_token))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        team::create_invitation(
            &pool,
            &est_id,
            &mgr_remove.account.id,
            MemberRole::Manager,
            "waiter",
            "",
            None,
        )
        .await
        .is_err()
    );

    // Demote mgr_demote -> their invite is revoked; owner's invite remains usable.
    assert_eq!(
        post_form(
            &app,
            &owner_sess,
            &format!("/dashboard/team/members/{}/role", mgr_demote.account.id),
            format!("_csrf={}&role=waiter", owner_sess.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        get_public(&app, &format!("/invite/{}", inv_by_dm.raw_token))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get_public(&app, &format!("/invite/{}", inv_by_owner.raw_token))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn courier_relink_clears_consent_and_owner_can_fail_picked_up_delivery() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "courier-second").await;
    grant_module(&pool, &est_id, &owner_sess.account.id, "fleet").await;

    let courier_id = couriers::create_courier(
        &pool,
        CourierInput {
            establishment_id: &est_id,
            display_name: "Ana Moto",
            phone: "11977776666",
            vehicle_kind: "motorcycle",
            fee_per_delivery_centavos: 900,
        },
    )
    .await
    .unwrap();
    let mut courier_a = standalone_user(&pool, "courier-a@example.test").await;
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut courier_a,
        "courier",
        Some(&courier_id),
    )
    .await;

    let (delivery_id, _) = deliveries::register_delivery(
        &pool,
        RegisterDeliveryInput {
            establishment_id: &est_id,
            source: DeliverySource::External,
            external_reference: "EXT-99",
            recipient_label: "Leo",
            dropoff_address: "Av Paulista, 100",
            notes: "",
            collect_centavos: 0,
        },
    )
    .await
    .unwrap();
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &delivery_id,
            to_state: DeliveryState::Assigned,
            expected_version: 1,
            actor: Actor::Owner,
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
    deliveries::transition_delivery(
        &pool,
        DeliveryTransitionInput {
            establishment_id: &est_id,
            delivery_id: &delivery_id,
            to_state: DeliveryState::PickedUp,
            expected_version: 2,
            actor: Actor::Courier,
            actor_account_id: Some(&courier_a.account.id),
            courier_id: None,
            proof_code: None,
            proof_note: None,
            incident_reason: None,
            incident_note: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();

    // Courier A opts in and reports position.
    assert_eq!(
        post_form(
            &app,
            &courier_a,
            "/courier/location/consent",
            format!("_csrf={}&enabled=1", courier_a.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        post_form(
            &app,
            &courier_a,
            "/courier/location",
            format!(
                "_csrf={}&latitude_e6=-23550520&longitude_e6=-46633308&accuracy_m=15",
                courier_a.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );

    // Owner removes courier A while delivery is picked_up.
    assert_eq!(
        post_form(
            &app,
            &owner_sess,
            &format!("/dashboard/team/members/{}/remove", courier_a.account.id),
            format!("_csrf={}", owner_sess.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert!(
        !fleet_locations::is_opted_in(&pool, &est_id, &courier_id)
            .await
            .unwrap()
    );
    let locs_body = body_text(get(&app, &owner_sess, "/dashboard/fleet/locations").await).await;
    assert_eq!(locs_body.trim(), "[]");

    // Fleet board shows the failure form on picked_up; owner marks failed -> returned, no fee credited.
    let board_html = body_text(get(&app, &owner_sess, "/dashboard/fleet").await).await;
    assert!(board_html.contains("value=\"failed\""));
    assert_eq!(
        post_form(
            &app,
            &owner_sess,
            &format!("/dashboard/fleet/deliveries/{delivery_id}/transition"),
            format!(
                "_csrf={}&to=failed&version=3&incident_reason=customer_absent&incident_note=sem+resposta",
                owner_sess.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        post_form(
            &app,
            &owner_sess,
            &format!("/dashboard/fleet/deliveries/{delivery_id}/transition"),
            format!("_csrf={}&to=returned&version=4", owner_sess.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let fees: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM fleet_courier_payout_entries WHERE establishment_id = ? AND delivery_id = ?",
    )
    .bind(&est_id)
    .bind(&delivery_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(fees, 0);

    // Courier B links to the same profile and must opt in again before reporting location.
    let mut courier_b = standalone_user(&pool, "courier-b@example.test").await;
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut courier_b,
        "courier",
        Some(&courier_id),
    )
    .await;
    assert!(
        !fleet_locations::is_opted_in(&pool, &est_id, &courier_id)
            .await
            .unwrap()
    );
    assert_eq!(
        post_form(
            &app,
            &courier_b,
            "/courier/location",
            format!(
                "_csrf={}&latitude_e6=-23550520&longitude_e6=-46633308&accuracy_m=15",
                courier_b.csrf_token
            ),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn manager_and_waiter_only_accounts_can_create_their_own_restaurant() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, employer_est) = owner(&pool, "employer-est").await;
    let mgr = manager(&pool, &employer_est, "only-mgr@example.test").await;
    let mut waiter = standalone_user(&pool, "only-waiter@example.test").await;
    assign_role_via_invite(
        &pool,
        &employer_est,
        &owner_sess,
        MemberRole::Owner,
        &mut waiter,
        "waiter",
        None,
    )
    .await;

    for (user, slug) in [(&mgr, "mgr-own-place"), (&waiter, "waiter-own-place")] {
        let onb_res = get(&app, user, "/onboarding").await;
        assert_eq!(onb_res.status(), StatusCode::OK, "{slug} GET /onboarding");
        let onb_html = body_text(onb_res).await;
        let csrf = csrf_from_html(&onb_html);
        let created = post_form(
            &app,
            user,
            "/onboarding",
            format!("_csrf={csrf}&name=Meu+Local&slug={slug}"),
        )
        .await;
        assert_eq!(created.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&created), "/dashboard/menu");

        let active_slug: String = sqlx::query_scalar(
            "SELECT e.slug FROM session_active_units sau
             JOIN sessions s ON s.id = sau.session_id
             JOIN establishments e ON e.id = sau.establishment_id
             WHERE s.account_id = ?",
        )
        .bind(&user.account.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(active_slug, slug);
    }
}

#[tokio::test]
async fn invite_defaults_courier_guard_dates_switch_account_and_legacy_cleanup() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "ux-fixes").await;
    let courier_id = couriers::create_courier(
        &pool,
        CourierInput {
            establishment_id: &est_id,
            display_name: "Bia Bike",
            phone: "11966665555",
            vehicle_kind: "bicycle",
            fee_per_delivery_centavos: 600,
        },
    )
    .await
    .unwrap();

    // Default role on /dashboard/team is waiter (not manager); legacy staff timestamp formats as date.
    let legacy = standalone_user(&pool, "legacy-staff@example.test").await;
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'waiter', '2026-12-20 23:10:05')",
    )
    .bind(&est_id)
    .bind(&legacy.account.id)
    .execute(&pool)
    .await
    .unwrap();
    let team_html = body_text(get(&app, &owner_sess, "/dashboard/team").await).await;
    assert!(team_html.contains("value=\"waiter\" selected"));
    assert!(!team_html.contains("value=\"manager\" selected"));
    assert!(team_html.contains(">20/12/2026<"));
    assert!(!team_html.contains(">2026-12-20 23:10:05<"));

    // Failed courier invite preserves role and valid courier_id, omits label from URL.
    let missing_courier = post_invite(&app, &owner_sess, "courier", "segredo", "").await;
    assert_eq!(missing_courier.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&missing_courier), "/dashboard/team?role=courier");
    let refused_combo = post_invite(&app, &owner_sess, "manager", "", &courier_id).await;
    assert_eq!(refused_combo.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&refused_combo),
        format!("/dashboard/team?role=manager&courier_id={courier_id}")
    );
    let mgr_invites: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM member_invitations WHERE establishment_id = ? AND role = 'manager'",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mgr_invites, 0);

    // Created invite hides copy button until JS confirms clipboard and formats expiry in UTC-3.
    let created = post_invite(&app, &owner_sess, "waiter", "", "").await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_html = body_text(created).await;
    assert!(created_html.contains("data-copy-target=\"invite-link-url\" hidden"));
    assert!(include_str!("../../static/css/app.css").contains(".btn[hidden] { display: none; }"));
    assert!(created_html.contains("(UTC-3)"));

    // Signed-in invite preview shows account email and switch-account logout form; 404 omits email.
    let inv = team::create_invitation(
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
    let other_staff = standalone_user(&pool, "tablet-user@example.test").await;
    for (viewer, expected_mode_text) in [
        (&other_staff, "tablet-user@example.test"),
        (&owner_sess, &owner_sess.account.email),
    ] {
        let html = body_text(
            get_with_cookie(
                &app,
                &format!("/invite/{}", inv.raw_token),
                &cookie_of(viewer),
            )
            .await,
        )
        .await;
        assert!(html.contains(expected_mode_text));
        assert!(html.contains("action=\"/logout\""));
        assert!(html.contains(&format!("name=\"invite\" value=\"{}\"", inv.raw_token)));
    }
    let invalid_html =
        body_text(get_with_cookie(&app, "/invite/not-a-token", &cookie_of(&other_staff)).await)
            .await;
    assert!(!invalid_html.contains("tablet-user@example.test"));

    // Logout with valid invite redirects back to /login?invite={token}; invalid token drops query.
    let switch_res = post_form(
        &app,
        &other_staff,
        "/logout",
        format!("_csrf={}&invite={}", other_staff.csrf_token, inv.raw_token),
    )
    .await;
    assert_eq!(switch_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&switch_res),
        format!("/login?invite={}", inv.raw_token)
    );

    let bad_logout_user = standalone_user(&pool, "logout-bad@example.test").await;
    let bad_res = post_form(
        &app,
        &bad_logout_user,
        "/logout",
        format!(
            "_csrf={}&invite=https://evil.example",
            bad_logout_user.csrf_token
        ),
    )
    .await;
    assert_eq!(bad_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&bad_res), "/login");

    // The migration frees a courier profile whose account has no courier role, or whose courier
    // role is only a leftover of the owner's own account, and turns its location sharing off.
    let orphaned = standalone_user(&pool, "orphaned-courier@example.test").await;
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'courier', datetime('now'))",
    )
    .bind(&est_id)
    .bind(&owner_sess.account.id)
    .execute(&pool)
    .await
    .unwrap();
    for account in [&orphaned.account.id, &owner_sess.account.id] {
        assert_eq!(
            migrated_courier(&pool, &est_id, &courier_id, account).await,
            (None, false)
        );
    }
    // A courier who works as one keeps the profile and the choice.
    let working = standalone_user(&pool, "working-courier@example.test").await;
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'courier', datetime('now'))",
    )
    .bind(&est_id)
    .bind(&working.account.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        migrated_courier(&pool, &est_id, &courier_id, &working.account.id).await,
        (Some(working.account.id.clone()), true)
    );
}

/// Links the profile with location sharing on, runs the migration again and reads both back.
async fn migrated_courier(
    pool: &sqlx::SqlitePool,
    est: &str,
    courier: &str,
    account: &str,
) -> (Option<String>, bool) {
    sqlx::query("UPDATE fleet_couriers SET account_id = ? WHERE id = ?")
        .bind(account)
        .bind(courier)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO fleet_courier_location_consents (establishment_id, courier_id, opted_in, updated_at)
         VALUES (?, ?, 1, datetime('now'))
         ON CONFLICT (establishment_id, courier_id) DO UPDATE SET opted_in = 1",
    )
    .bind(est)
    .bind(courier)
    .execute(pool)
    .await
    .unwrap();
    let migration = include_str!("../../migrations/20261226000038_member_invitations.sql");
    sqlx::raw_sql(migration).execute(pool).await.unwrap();
    sqlx::query_as(
        "SELECT c.account_id, l.opted_in
         FROM fleet_couriers c
         INNER JOIN fleet_courier_location_consents l ON l.courier_id = c.id
         WHERE c.id = ?",
    )
    .bind(courier)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A double click on the sign-up form: both answers are the same and there is one restaurant.
#[tokio::test]
async fn repeated_onboarding_submit_of_a_new_account_is_accepted() {
    let (_dir, pool, app) = setup(false).await;
    let account = standalone_user(&pool, "double-click@example.test").await;
    for _ in 0..2 {
        let answer = post_form(
            &app,
            &account,
            "/onboarding",
            format!("_csrf={}&name=Cantina+Nova", account.csrf_token),
        )
        .await;
        assert_eq!(answer.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&answer), "/dashboard/menu");
    }
    let owned: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM establishment_members WHERE account_id = ?")
            .bind(&account.account.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(owned, 1);
}
