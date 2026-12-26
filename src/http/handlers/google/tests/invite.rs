use serde_json::json;

use super::fixture::*;
use crate::application::{
    establishments::{CreateEstablishmentInput, create_establishment},
    team,
};
use crate::domain::entitlements::MemberRole;
use crate::infrastructure::database::queries;
use crate::infrastructure::security::sha256_hex;

#[tokio::test]
async fn google_signup_from_invite_returns_without_onboarding_or_storing_raw_token() {
    let (_dir, pool, app, provider) = setup(true, false).await;
    let owner = queries::find_account_by_email(&pool, EMAIL).await.unwrap();
    assert!(owner.is_none());

    let host = crate::application::auth::register_owner(
        &pool,
        &crate::infrastructure::security::PasswordService::new(),
        "host-invite@example.test",
        PASSWORD,
        PASSWORD,
        crate::i18n::Locale::PtBr,
    )
    .await
    .unwrap();
    let est = create_establishment(
        &pool,
        &host.account.id,
        CreateEstablishmentInput {
            name: "Invite Cafe",
            slug: "invite-cafe",
            description: "",
            accent_color: "#D9532F",
        },
    )
    .await
    .unwrap();
    let inv = team::create_invitation(
        &pool,
        &est.id,
        &host.account.id,
        MemberRole::Owner,
        "waiter",
        "",
        None,
    )
    .await
    .unwrap();

    let reg_page = html(get(&app, &format!("/register?invite={}", inv.raw_token), "").await).await;
    assert!(reg_page.contains(&format!("/auth/google/start?invite={}", inv.raw_token)));

    let start_res = get(
        &app,
        &format!("/auth/google/start?invite={}", inv.raw_token),
        "",
    )
    .await;
    assert_eq!(start_res.status(), 303);
    let invite_cookie = browser_cookie(&start_res, "qr_invite_return");
    assert!(
        cookie(&start_res, "qr_invite_return")
            .unwrap()
            .contains("HttpOnly")
    );
    let stored_hash: String =
        sqlx::query_scalar("SELECT token_hash FROM google_oauth_flow_invitations")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored_hash, sha256_hex(&inv.raw_token));
    assert_ne!(stored_hash, inv.raw_token);

    let google_browser = browser_cookie(&start_res, super::super::BROWSER_COOKIE);
    let auth_url = reqwest::Url::parse(location(&start_res)).unwrap();
    let params = auth_url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let flow = Flow {
        browser: google_browser,
        params,
    };
    provider.authorize(&flow, "invite-google-code", json!({}), false);

    let callback_cookies = format!("{}; {invite_cookie}", flow.browser);
    let callback_res = get(
        &app,
        &format!(
            "/auth/google/callback?state={}&code=invite-google-code",
            flow.params["state"]
        ),
        &callback_cookies,
    )
    .await;
    assert_eq!(callback_res.status(), 303);
    assert_eq!(
        location(&callback_res),
        format!("/invite/{}", inv.raw_token)
    );
    let flash_cookie = cookie(&callback_res, FLASH_COOKIE).unwrap();
    assert!(
        flash_cookie.contains("ok:team.flash.registered")
            || flash_cookie.contains("ok%3Ateam.flash.registered"),
        "expected team.flash.registered flash, got {flash_cookie}"
    );

    // Side table row cascaded away with the consumed flow.
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM google_oauth_flow_invitations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0);

    // Account created via Google has no establishment yet (did not go through onboarding).
    let invited = queries::find_account_by_email(&pool, EMAIL)
        .await
        .unwrap()
        .unwrap();
    assert!(
        queries::find_establishment_for_account(&pool, &invited.id)
            .await
            .unwrap()
            .is_none()
    );

    // Accept the invitation, sign out, then sign in with Google again (no invite) -> /dashboard.
    let google_session = browser_cookie(&callback_res, SESSION_COOKIE);
    let invite_html =
        html(get(&app, &format!("/invite/{}", inv.raw_token), &google_session).await).await;
    let accept_res = post(
        &app,
        &format!("/invite/{}/accept", inv.raw_token),
        &google_session,
        &[("_csrf", csrf(&invite_html))],
    )
    .await;
    assert_eq!(accept_res.status(), 303);

    let returning_flow = Flow::start(&app, "/auth/google/start", "").await;
    provider.authorize(&returning_flow, "returning-staff-code", json!({}), false);
    let returning_res = returning_flow
        .callback(&app, "code", "returning-staff-code", "")
        .await;
    assert_eq!(returning_res.status(), 303);
    assert_eq!(location(&returning_res), "/dashboard");
}
