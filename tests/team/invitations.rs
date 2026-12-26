use axum::http::StatusCode;
use chrono::{Duration, Utc};

use qrcardapio::application::team;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::infrastructure::database::queries::domain_events;

use crate::support::{self, assign_role_via_invite, get, location, manager, owner, post_form};
use crate::{
    assert_no_store_no_referrer_noindex, assert_not_found_or_method_not_allowed, body_text,
    count_membership_rows, extract_invite_token, get_public, grant_module, post_invite, setup,
    standalone_user,
};

#[tokio::test]
async fn team_page_invite_once_hash_only_neutral_errors_and_whatsapp() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "bistro-equipe").await;
    let mgr_sess = manager(&pool, &est_id, "gerente-equipe@example.test").await;

    // Owner and manager see the Team link next to Units; dashboard lists both members.
    for viewer in [&owner_sess, &mgr_sess] {
        let dash = body_text(get(&app, viewer, "/dashboard").await).await;
        assert!(
            dash.contains("href=\"/dashboard/team\""),
            "missing team nav"
        );
    }

    // Create waiter invite with label -> 201, shown once with copy button and WhatsApp link.
    let created_res = post_invite(&app, &owner_sess, "waiter", "Joao+noite", "").await;
    assert_eq!(created_res.status(), StatusCode::CREATED);
    let created_html = body_text(created_res).await;
    assert!(created_html.contains("data-copy-target=\"invite-link-url\""));
    assert!(created_html.contains("https://wa.me/?text="));
    assert!(created_html.contains("Joao noite"));
    let token = extract_invite_token(&created_html);

    // Raw token is never stored in SQLite; only its 64-char SHA-256 hex digest is stored.
    let stored_hash: String =
        sqlx::query_scalar("SELECT token_hash FROM member_invitations WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored_hash.len(), 64);
    assert_ne!(stored_hash, token);
    assert_eq!(
        stored_hash,
        qrcardapio::infrastructure::security::sha256_hex(&token)
    );

    // Reloading GET /dashboard/team never shows the raw token again, only the pending row.
    let reloaded = body_text(get(&app, &owner_sess, "/dashboard/team").await).await;
    assert!(!reloaded.contains(&token));
    assert!(reloaded.contains("Joao noite"));
    assert!(reloaded.contains(&owner_sess.account.email));
    assert!(reloaded.contains(&mgr_sess.account.email));

    // Public invite page sends no-store, noindex, no-referrer, and hides internal label.
    let pub_res = get_public(&app, &format!("/invite/{token}")).await;
    assert_eq!(pub_res.status(), StatusCode::OK);
    assert_no_store_no_referrer_noindex(&pub_res);
    let pub_html = body_text(pub_res).await;
    assert!(pub_html.contains("name=\"robots\" content=\"noindex, nofollow\""));
    assert!(pub_html.contains("Commercial Test"));
    assert!(pub_html.contains(&format!("/login?invite={token}")));
    assert!(pub_html.contains(&format!("/register?invite={token}")));
    assert!(!pub_html.contains("Joao noite"));

    // Reject label > 60 chars and role = owner.
    let long_label = "a".repeat(61);
    let too_long = post_invite(&app, &owner_sess, "waiter", &long_label, "").await;
    assert_eq!(too_long.status(), StatusCode::SEE_OTHER);
    let owner_inv = post_invite(&app, &owner_sess, "owner", "", "").await;
    assert_eq!(owner_inv.status(), StatusCode::SEE_OTHER);
    let inv_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM member_invitations WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(inv_count, 1);

    // Unknown, malformed, revoked, expired, and used tokens render the exact same neutral 404.
    let unknown_res = get_public(&app, &format!("/invite/{}", "a".repeat(43))).await;
    assert_eq!(unknown_res.status(), StatusCode::NOT_FOUND);
    assert_no_store_no_referrer_noindex(&unknown_res);
    let unknown_body = body_text(unknown_res).await;
    assert!(unknown_body.contains("Início"));
    assert!(!unknown_body.contains(">nav.home<"));

    let malformed_res = get_public(&app, "/invite/not-a-valid-token").await;
    assert_eq!(malformed_res.status(), StatusCode::NOT_FOUND);
    let malformed_body = body_text(malformed_res).await;
    assert_eq!(unknown_body, malformed_body);

    // Revoke the pending invitation and verify identical neutral 404; repeat revoke is idempotent.
    let inv_id: String =
        sqlx::query_scalar("SELECT id FROM member_invitations WHERE establishment_id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let rev1 = post_form(
        &app,
        &owner_sess,
        &format!("/dashboard/team/invitations/{inv_id}/revoke"),
        format!("_csrf={}", owner_sess.csrf_token),
    )
    .await;
    assert_eq!(rev1.status(), StatusCode::SEE_OTHER);
    let rev2 = post_form(
        &app,
        &owner_sess,
        &format!("/dashboard/team/invitations/{inv_id}/revoke"),
        format!("_csrf={}", owner_sess.csrf_token),
    )
    .await;
    assert_eq!(rev2.status(), StatusCode::SEE_OTHER);
    let revoked_res = get_public(&app, &format!("/invite/{token}")).await;
    assert_eq!(revoked_res.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_text(revoked_res).await, unknown_body);

    // Expired token -> identical neutral 404.
    let exp_inv = team::create_invitation(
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
    sqlx::query("UPDATE member_invitations SET expires_at = ? WHERE id = ?")
        .bind((Utc::now() - Duration::minutes(1)).to_rfc3339())
        .bind(&exp_inv.id)
        .execute(&pool)
        .await
        .unwrap();
    let exp_res = get_public(&app, &format!("/invite/{}", exp_inv.raw_token)).await;
    assert_eq!(exp_res.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_text(exp_res).await, unknown_body);

    // Used (accepted) token -> identical neutral 404.
    let used_inv = team::create_invitation(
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
    let accepter = standalone_user(&pool, "used-accepter@example.test").await;
    assert_eq!(
        post_form(
            &app,
            &accepter,
            &format!("/invite/{}/accept", used_inv.raw_token),
            format!("_csrf={}", accepter.csrf_token),
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let used_res = get_public(&app, &format!("/invite/{}", used_inv.raw_token)).await;
    assert_eq!(used_res.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_text(used_res).await, unknown_body);

    // Old removed routes are gone and settings pages link to /dashboard/team?role=...
    grant_module(&pool, &est_id, &owner_sess.account.id, "tables").await;
    grant_module(&pool, &est_id, &owner_sess.account.id, "kitchen").await;
    for path in [
        "/dashboard/tables/staff/abc/remove",
        "/dashboard/kitchen/staff",
        "/dashboard/kitchen/staff/abc/remove",
    ] {
        let res = post_form(
            &app,
            &owner_sess,
            path,
            format!("_csrf={}", owner_sess.csrf_token),
        )
        .await;
        assert_not_found_or_method_not_allowed(res.status());
    }
    // `/dashboard/tables/staff` now only matches `/dashboard/tables/{id}` (update_table_submit),
    // which rejects the legacy staff form without writing any membership.
    let staff_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_member_roles WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let legacy_table_staff = post_form(
        &app,
        &owner_sess,
        "/dashboard/tables/staff",
        format!(
            "_csrf={}&email=ghost%40example.test&role=waiter",
            owner_sess.csrf_token
        ),
    )
    .await;
    assert!(
        !legacy_table_staff.status().is_success() && !legacy_table_staff.status().is_redirection()
    );
    let staff_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_member_roles WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(staff_after, staff_before);
    let tables_settings =
        body_text(get(&app, &owner_sess, "/dashboard/tables/settings").await).await;
    assert!(tables_settings.contains("/dashboard/team?role=waiter"));
    assert!(!tables_settings.contains("/dashboard/tables/staff"));
    let waiter_pre = body_text(get(&app, &owner_sess, "/dashboard/team?role=waiter").await).await;
    assert!(waiter_pre.contains("value=\"waiter\" selected"));
    let kitchen_settings =
        body_text(get(&app, &owner_sess, "/dashboard/kitchen/settings").await).await;
    assert!(kitchen_settings.contains("/dashboard/team?role=kitchen_operator"));
    assert!(!kitchen_settings.contains("/dashboard/kitchen/staff"));
    let kitchen_pre =
        body_text(get(&app, &owner_sess, "/dashboard/team?role=kitchen_operator").await).await;
    assert!(kitchen_pre.contains("value=\"kitchen_operator\" selected"));
}

#[tokio::test]
async fn concurrent_acceptance_lets_only_one_person_in_and_emits_audit_event() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "bistro-corrida").await;
    let alice = standalone_user(&pool, "alice-race@example.test").await;
    let bob = standalone_user(&pool, "bob-race@example.test").await;

    let inv = team::create_invitation(
        &pool,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        "waiter",
        "noite",
        None,
    )
    .await
    .unwrap();

    let accept_path = format!("/invite/{}/accept", inv.raw_token);
    let (r1, r2) = tokio::join!(
        post_form(
            &app,
            &alice,
            &accept_path,
            format!("_csrf={}", alice.csrf_token),
        ),
        post_form(
            &app,
            &bob,
            &accept_path,
            format!("_csrf={}", bob.csrf_token),
        )
    );

    let mut statuses = [r1.status(), r2.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::SEE_OTHER, StatusCode::NOT_FOUND]);

    let winner = if r1.status() == StatusCode::SEE_OTHER {
        assert_eq!(location(&r1), "/dashboard");
        &alice
    } else {
        assert_eq!(location(&r2), "/dashboard");
        &bob
    };
    let loser = if winner.account.id == alice.account.id {
        &bob
    } else {
        &alice
    };

    assert_eq!(
        count_membership_rows(&pool, &est_id, &winner.account.id).await,
        1
    );
    assert_eq!(
        count_membership_rows(&pool, &est_id, &loser.account.id).await,
        0
    );

    // Event payload has ids only (no email, label, or token).
    let events = domain_events::list_for_establishment(&pool, &est_id)
        .await
        .unwrap();
    let role_events: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == "MemberRoleChanged")
        .collect();
    assert_eq!(role_events.len(), 1);
    let payload: serde_json::Value = serde_json::from_str(&role_events[0].payload).unwrap();
    assert_eq!(payload["member_account_id"], winner.account.id);
    assert_eq!(payload["actor_account_id"], winner.account.id);
    assert_eq!(payload["action"], "joined");
    assert_eq!(payload["role"], "waiter");
    assert!(!role_events[0].payload.contains("noite"));
    assert!(!role_events[0].payload.contains(&inv.raw_token));
    assert!(!role_events[0].payload.contains('@'));
}

#[tokio::test]
async fn pending_limit_rate_limits_and_30_day_cleanup() {
    let (_dir, pool, app) = setup(false).await;
    let (owner_sess, est_id) = owner(&pool, "bistro-limites").await;

    // 30 pending invitations allowed; 31st refused.
    for i in 0..30 {
        team::create_invitation(
            &pool,
            &est_id,
            &owner_sess.account.id,
            MemberRole::Owner,
            "waiter",
            &format!("vaga {i}"),
            None,
        )
        .await
        .unwrap();
    }
    let err = team::create_invitation(
        &pool,
        &est_id,
        &owner_sess.account.id,
        MemberRole::Owner,
        "waiter",
        "extra",
        None,
    )
    .await;
    assert!(err.is_err());

    // Cleanup removes accepted, revoked, and expired invitations older than 30 days, keeping fresh ones.
    let old = (Utc::now() - Duration::days(31)).to_rfc3339();
    let recent = (Utc::now() - Duration::days(5)).to_rfc3339();
    let future = (Utc::now() + Duration::days(7)).to_rfc3339();
    let rows: Vec<(String, Option<&str>, Option<&str>, &str)> = vec![
        ("old-accepted".into(), Some(&old), None, &future),
        ("old-revoked".into(), None, Some(&old), &future),
        ("old-expired".into(), None, None, &old),
        ("recent-accepted".into(), Some(&recent), None, &future),
        ("recent-revoked".into(), None, Some(&recent), &future),
        ("recent-expired".into(), None, None, &recent),
    ];
    for (id, acc, rev, exp) in rows {
        sqlx::query(
            "INSERT INTO member_invitations (
                id, establishment_id, token_hash, role, label, created_at, expires_at, accepted_at, revoked_at
             ) VALUES (?, ?, ?, 'waiter', '', ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&est_id)
        .bind(qrcardapio::infrastructure::security::sha256_hex(&id))
        .bind(&old)
        .bind(exp)
        .bind(acc)
        .bind(rev)
        .execute(&pool)
        .await
        .unwrap();
    }
    let deleted = team::cleanup_old_invitations(&pool).await.unwrap();
    assert_eq!(deleted, 3);
    let kept: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM member_invitations WHERE establishment_id = ? AND id LIKE 'recent-%' ORDER BY id",
    )
    .bind(&est_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        kept,
        vec!["recent-accepted", "recent-expired", "recent-revoked"]
    );

    // Creation rate limit per establishment returns 429 after 10/min.
    let mut got_429_create = false;
    for _ in 0..12 {
        let res = post_invite(&app, &owner_sess, "waiter", "", "").await;
        if res.status() == StatusCode::TOO_MANY_REQUESTS {
            got_429_create = true;
            break;
        }
    }
    assert!(got_429_create);

    // Acceptance rate limit per IP returns 429 after 10/min.
    let user = standalone_user(&pool, "limiter-accept@example.test").await;
    let fake = "z".repeat(43);
    let mut got_429_accept = false;
    for _ in 0..12 {
        let res = post_form(
            &app,
            &user,
            &format!("/invite/{fake}/accept"),
            format!("_csrf={}", user.csrf_token),
        )
        .await;
        if res.status() == StatusCode::TOO_MANY_REQUESTS {
            got_429_accept = true;
            break;
        }
    }
    assert!(got_429_accept);

    // Shared test helper sanity check.
    let (other_owner, other_est) = owner(&pool, "helper-est").await;
    let mut helper_user = standalone_user(&pool, "helper-waiter@example.test").await;
    assign_role_via_invite(
        &pool,
        &other_est,
        &other_owner,
        MemberRole::Owner,
        &mut helper_user,
        "waiter",
        None,
    )
    .await;
    assert_eq!(
        count_membership_rows(&pool, &other_est, &helper_user.account.id).await,
        1
    );
    let _ = support::token();
}
