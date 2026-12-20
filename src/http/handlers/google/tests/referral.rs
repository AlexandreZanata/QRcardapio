//! The referral code typed on /register reaches a Google sign-up through `?ref=` on
//! `/auth/google/start`, with the same precedence and silence as the form sign-up.

use axum::{http::header, response::Response};
use serde_json::json;
use sqlx::SqlitePool;

use super::fixture::*;
use crate::application::affiliates::{AdminEnrollAffiliateInput, admin_enroll_affiliate};
use crate::application::auth::register_owner;
use crate::domain::affiliate::Affiliate;
use crate::i18n::Locale;
use crate::infrastructure::security::PasswordService;

const REF_COOKIE: &str = "qr_ref";

async fn partner(pool: &SqlitePool, email: &str, code: &str) -> Affiliate {
    let passwords = PasswordService::new();
    register_owner(pool, &passwords, email, PASSWORD, PASSWORD, Locale::PtBr)
        .await
        .unwrap();
    admin_enroll_affiliate(
        pool,
        AdminEnrollAffiliateInput {
            email,
            code,
            status: "active",
            commission_type: "fixed_monthly_centavos",
            commission_value: "5,00",
            hold_days: 15,
            pix_key: "parceiro@pix.test",
            notes: "",
        },
    )
    .await
    .unwrap()
}

/// `(affiliate_id, source)` of the referral recorded for the account with `email`.
async fn referral_of(pool: &SqlitePool, email: &str) -> Option<(String, String)> {
    sqlx::query_as(
        "SELECT r.affiliate_id, COALESCE(src.source, 'link')
         FROM affiliate_referrals r
         INNER JOIN accounts a ON a.id = r.referred_account_id
         LEFT JOIN affiliate_referral_attributions src ON src.referral_id = r.id
         WHERE a.email = ?",
    )
    .bind(email)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn stored_codes(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar("SELECT referral_code FROM google_oauth_flow_referrals ORDER BY 1")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn clicks(pool: &SqlitePool, affiliate: &Affiliate) -> i64 {
    sqlx::query_scalar("SELECT click_count FROM affiliates WHERE id = ?")
        .bind(&affiliate.id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn cookie_names(response: &Response) -> Vec<String> {
    let mut names: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| {
            value
                .to_str()
                .ok()?
                .split_once('=')
                .map(|(name, _)| name.to_owned())
        })
        .collect();
    names.sort();
    names
}

fn flow_of(response: &Response) -> Flow {
    Flow::new(location(response), browser_cookie(response, COOKIE_NAME))
}

#[tokio::test]
async fn google_signup_keeps_the_code_typed_on_register_without_a_link_cookie() {
    let (_dir, pool, app, provider) = setup(true, false).await;
    let maria = partner(&pool, "maria@example.test", "maria-indica").await;
    let page = html(get(&app, "/register", "").await).await;
    assert!(page.contains("src=\"/static/js/referral-google.js"));

    // A pasted referral link is accepted, like in the form field. The start neither counts a
    // click nor writes the link cookie: the code travels with this single Google flow only.
    let start = get(
        &app,
        "/auth/google/start?ref=https%3A%2F%2Fmenu.example.test%2Fr%2FMaria-Indica%3Fplan%3Dmonthly",
        "",
    )
    .await;
    assert_eq!(start.status(), 303);
    assert!(cookie(&start, REF_COOKIE).is_none());
    assert_eq!(stored_codes(&pool).await, ["maria-indica"]);
    let flow = flow_of(&start);
    provider.authorize(&flow, "typed-code", json!({}), false);
    let signup = flow.callback(&app, "code", "typed-code", "").await;
    assert_eq!(location(&signup), "/onboarding");
    assert!(cookie(&signup, SESSION_COOKIE).is_some());

    assert_eq!(
        referral_of(&pool, EMAIL).await,
        Some((maria.id.clone(), "code".to_owned()))
    );
    assert_eq!(clicks(&pool, &maria).await, 0);
    assert!(stored_codes(&pool).await.is_empty());
}

#[tokio::test]
async fn link_cookie_wins_over_the_code_typed_before_google() {
    let (_dir, pool, app, provider) = setup(true, false).await;
    let joao = partner(&pool, "joao@example.test", "joao-link").await;
    let maria = partner(&pool, "maria@example.test", "maria-indica").await;
    let link = format!("{REF_COOKIE}=joao-link");

    let start = get(&app, "/auth/google/start?ref=maria-indica", &link).await;
    assert!(cookie(&start, REF_COOKIE).is_none());
    let flow = flow_of(&start);
    provider.authorize(&flow, "cookie-code", json!({}), false);
    let signup = flow.callback(&app, "code", "cookie-code", &link).await;
    assert_eq!(location(&signup), "/onboarding");
    assert!(cookie(&signup, REF_COOKIE).unwrap().contains("Max-Age=0"));
    assert_eq!(
        referral_of(&pool, EMAIL).await,
        Some((joao.id.clone(), "link".to_owned()))
    );

    // Same fallback as /register: when the cookie's affiliate no longer accepts referrals,
    // the typed code applies.
    sqlx::query("UPDATE affiliates SET status = 'paused' WHERE id = ?")
        .bind(&joao.id)
        .execute(&pool)
        .await
        .unwrap();
    let start = get(&app, "/auth/google/start?ref=maria-indica", &link).await;
    let flow = flow_of(&start);
    let second = "second@example.test";
    provider.authorize(
        &flow,
        "paused-code",
        json!({"sub": "google-second-subject", "email": second}),
        false,
    );
    let signup = flow.callback(&app, "code", "paused-code", &link).await;
    assert_eq!(location(&signup), "/onboarding");
    assert_eq!(
        referral_of(&pool, second).await,
        Some((maria.id.clone(), "code".to_owned()))
    );
    assert_eq!(clicks(&pool, &maria).await, 0);
}

#[tokio::test]
async fn unknown_malformed_and_own_codes_are_ignored_silently_through_google() {
    let (_dir, pool, app, provider) = setup(true, false).await;
    // Same canonical identity as the Google e-mail (owner@example.test): a self-referral.
    partner(&pool, "owner+parceiro@example.test", "owner-self").await;

    let plain = get(&app, "/auth/google/start", "").await;
    let long = format!("/auth/google/start?ref={}", "a".repeat(201));
    for path in [
        "/auth/google/start?ref=nobody-here",
        "/auth/google/start?ref=%21%21",
        "/auth/google/start?ref=",
        long.as_str(),
    ] {
        let response = get(&app, path, "").await;
        assert_eq!(response.status(), plain.status(), "{path}");
        assert_eq!(cookie_names(&response), cookie_names(&plain), "{path}");
        assert!(location(&response).starts_with("https://accounts.google.com/"));
    }
    // Only a well-formed code is kept; whether it exists is decided at the callback.
    assert_eq!(stored_codes(&pool).await, ["nobody-here"]);

    let unknown = get(&app, "/auth/google/start?ref=nobody-here", "").await;
    let flow = flow_of(&unknown);
    provider.authorize(&flow, "unknown-code", json!({}), false);
    let signup = flow.callback(&app, "code", "unknown-code", "").await;
    assert_eq!(location(&signup), "/onboarding");
    assert!(cookie(&signup, SESSION_COOKIE).is_some());
    assert!(cookie(&signup, REF_COOKIE).is_none());
    assert_eq!(referral_of(&pool, EMAIL).await, None);

    let own = get(&app, "/auth/google/start?ref=owner-self", "").await;
    let flow = flow_of(&own);
    let alias = "owner+google@example.test";
    provider.authorize(
        &flow,
        "own-code",
        json!({"sub": "google-alias-subject", "email": alias}),
        false,
    );
    let signup = flow.callback(&app, "code", "own-code", "").await;
    assert_eq!(location(&signup), "/onboarding");
    assert_eq!(referral_of(&pool, alias).await, None);
}

#[tokio::test]
async fn a_typed_code_is_ignored_for_signed_in_visitors() {
    let (_dir, pool, app, _provider) = setup(true, false).await;
    partner(&pool, "maria@example.test", "maria-indica").await;
    let login = register_owner(
        &pool,
        &PasswordService::new(),
        "signed-in@example.test",
        PASSWORD,
        PASSWORD,
        Locale::PtBr,
    )
    .await
    .unwrap();
    let session = format!("{SESSION_COOKIE}={}", login.raw_session_token);
    let response = get(&app, "/auth/google/start?ref=maria-indica", &session).await;
    assert_eq!(location(&response), "/dashboard");
    assert!(stored_codes(&pool).await.is_empty());
}
