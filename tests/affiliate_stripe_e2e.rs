//! End-to-end affiliate journey over the production sales path (Stripe Payment Links,
//! keyless): partner activation, referral click, HTTP sign-up, onboarding, card checkout,
//! signed Stripe webhooks, commission accrual, PIX payout, refund clawback and renewal.

#[path = "stripe_links/support.rs"]
mod links;
#[path = "commercial/support.rs"]
mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::json;
use tempfile::TempDir;
use tower::ServiceExt;

use links::*;
use qrcardapio::application::auth::login as login_account;
use qrcardapio::domain::billing::billing_now;
use qrcardapio::infrastructure::database::queries::affiliate_ledger;
use qrcardapio::infrastructure::database::queries::affiliates as aff_queries;
use qrcardapio::infrastructure::security::PasswordService;
use support::*;

fn set_cookie(res: &axum::response::Response, name: &str) -> Option<String> {
    res.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| {
            let first = v.split(';').next()?;
            let (k, val) = first.split_once('=')?;
            (k.trim() == name).then(|| val.trim().to_owned())
        })
}

async fn text(res: axum::response::Response) -> String {
    String::from_utf8(body(res).await).unwrap()
}

#[tokio::test]
async fn affiliate_journey_over_stripe_payment_links() {
    let dir = TempDir::new().unwrap();
    let (app, pool) = links_app(&dir).await;
    let today = billing_now().date_naive();
    let passwords = PasswordService::new();

    // Admin and partner accounts.
    let (admin_login, _) = owner(&pool, "admin-casa").await;
    sqlx::query("UPDATE accounts SET role = 'admin' WHERE id = ?")
        .bind(&admin_login.account.id)
        .execute(&pool)
        .await
        .unwrap();
    let partner = qrcardapio::application::auth::register_owner(
        &pool,
        &passwords,
        "parceira@example.test",
        "TestPassword123",
        "TestPassword123",
        qrcardapio::i18n::Locale::PtBr,
    )
    .await
    .unwrap();

    // 1. Partner self-activates (open self-signup is the default).
    let res = post_form(
        &app,
        &partner,
        "/dashboard/affiliate/activate",
        format!(
            "_csrf={}&code=maria-indica&pix_key=maria@pix.test",
            partner.csrf_token
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER, "activation redirects");
    let aff = aff_queries::find_affiliate_by_account(&pool, &partner.account.id)
        .await
        .unwrap()
        .expect("affiliate created");
    println!(
        "[1] affiliate code={} type={:?} value={} hold_days={}",
        aff.code, aff.commission_type, aff.commission_value, aff.hold_days
    );
    let portal = text(get(&app, &partner, "/dashboard/affiliate").await).await;
    assert!(portal.contains("/r/maria-indica"), "portal shows the link");

    // 2. Visitor clicks the link carrying a plan intent.
    let click = app
        .clone()
        .oneshot(
            Request::get("/r/maria-indica?plan=monthly")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(click.status(), StatusCode::SEE_OTHER);
    let loc = location(&click);
    println!("[2] click -> {loc}");
    let ref_cookie = set_cookie(&click, "qr_ref").expect("qr_ref cookie");
    assert_eq!(ref_cookie, "maria-indica");

    // 3. Visitor signs up over HTTP with the cookie.
    let reg = app
        .clone()
        .oneshot(
            Request::post(format!("/register{}", loc.trim_start_matches("/register")))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::COOKIE, "qr_ref=maria-indica")
                .body(Body::from(
                    "email=dono@pizzaria.test&password=TestPassword123&password_confirm=TestPassword123",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reg.status(), StatusCode::SEE_OTHER);
    println!("[3] register -> {}", location(&reg));
    let customer = login_account(&pool, &passwords, "dono@pizzaria.test", "TestPassword123")
        .await
        .unwrap();
    let referral_status: String =
        sqlx::query_scalar("SELECT status FROM affiliate_referrals WHERE referred_account_id = ?")
            .bind(&customer.account.id)
            .fetch_one(&pool)
            .await
            .expect("referral attributed at sign-up");
    println!("[3] referral status = {referral_status}");

    // 4. Onboarding creates the establishment over HTTP and binds the referral.
    let res = post_form(
        &app,
        &customer,
        "/onboarding?plan=monthly",
        format!(
            "_csrf={}&name=Pizzaria+Indicada&slug=pizzaria-indicada&description=&accent_color=%23D9532F",
            customer.csrf_token
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    println!("[4] onboarding -> {}", location(&res));
    let est: String = sqlx::query_scalar(
        "SELECT establishment_id FROM establishment_members WHERE account_id = ?",
    )
    .bind(&customer.account.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let bound: Option<String> = sqlx::query_scalar(
        "SELECT referred_establishment_id FROM affiliate_referrals WHERE referred_account_id = ?",
    )
    .bind(&customer.account.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        bound.as_deref(),
        Some(est.as_str()),
        "referral bound to est"
    );

    // Onboarding activates the new unit and rotates the session CSRF token.
    let billing_html = text(get(&app, &customer, "/dashboard/billing").await).await;
    let marker = "name=\"_csrf\" value=\"";
    let start = billing_html.find(marker).expect("missing _csrf") + marker.len();
    let end = billing_html[start..].find('"').unwrap();
    let fresh_csrf = &billing_html[start..start + end];

    // 5. Card checkout through the embedded Payment Link.
    let res = post_form(
        &app,
        &customer,
        "/dashboard/billing/checkout",
        format!("_csrf={fresh_csrf}&plan=monthly&offer=menu&method=card"),
    )
    .await;
    assert_eq!(location(&res), "/dashboard/billing");
    let (reference, url, price, _, _) = checkout_row(&pool, &est).await;
    println!("[5] checkout ref={reference} price={price} url={url:?}");

    // 6. Signed Stripe events: checkout completed, subscription, invoice paid.
    let mut completed = fixture("checkout1");
    at(&mut completed, 1);
    completed["data"]["object"]["client_reference_id"] = json!(reference);
    let mut sub = fixture("sub1");
    at(&mut sub, 2);
    let mut invoice = fixture("invoice1");
    at(&mut invoice, 3);
    invoice_period_now(&mut invoice);
    for event in [&completed, &sub, &invoice] {
        send_ok(&app, event).await;
    }
    assert!(allowed(&pool, &est, today).await, "subscription paid");

    let bal = affiliate_ledger::affiliate_balances(&pool, &aff.id, ENV, today)
        .await
        .unwrap();
    println!(
        "[6] after first payment: pending={} available={} paid={}",
        bal.pending_centavos, bal.available_centavos, bal.paid_centavos
    );
    assert_eq!(bal.pending_centavos, aff.commission_value.min(price));
    let referral_status: String =
        sqlx::query_scalar("SELECT status FROM affiliate_referrals WHERE referred_account_id = ?")
            .bind(&customer.account.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(referral_status, "active");
    let stats = aff_queries::program_overview_stats(&pool, ENV, today)
        .await
        .unwrap();
    assert_eq!(stats.active_referrals, 1, "paying referral counted");

    // Redelivery does not duplicate commissions.
    for event in [&completed, &sub, &invoice] {
        send_ok(&app, event).await;
    }
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM affiliate_commissions WHERE affiliate_id = ?")
            .bind(&aff.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rows, 1, "no duplicates on redelivery");

    // 7. Portal and admin show it (masked email for the partner, full for admin).
    let portal = text(get(&app, &partner, "/dashboard/affiliate").await).await;
    assert!(portal.contains("do***@pizzaria.test"), "masked email");
    assert!(!portal.contains("dono@pizzaria.test"), "no PII leak");
    let admin_page = text(get(&app, &admin_login, "/admin/affiliates").await).await;
    assert!(admin_page.contains("maria-indica"));
    let detail = text(
        get(
            &app,
            &admin_login,
            &format!("/admin/affiliates/{}?env={ENV}", aff.id),
        )
        .await,
    )
    .await;
    assert!(detail.contains("dono@pizzaria.test"));

    // 8. Hold period elapses (simulated), admin records the PIX payout over HTTP.
    sqlx::query("UPDATE affiliate_commissions SET available_on = ? WHERE affiliate_id = ?")
        .bind(today.to_string())
        .bind(&aff.id)
        .execute(&pool)
        .await
        .unwrap();
    let res = post_form(
        &app,
        &admin_login,
        &format!("/admin/affiliates/{}/payout", aff.id),
        format!(
            "_csrf={}&env={ENV}&reference=PIX-E2E-1&notes=lote&confirm=yes",
            admin_login.csrf_token
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let bal = affiliate_ledger::affiliate_balances(&pool, &aff.id, ENV, today)
        .await
        .unwrap();
    println!(
        "[8] after payout: pending={} available={} paid={}",
        bal.pending_centavos, bal.available_centavos, bal.paid_centavos
    );
    assert_eq!(bal.paid_centavos, aff.commission_value.min(price));

    // 9. Customer gets a refund after the payout: clawback is booked.
    let mut refunded = fixture("refunded");
    at(&mut refunded, 10);
    send_ok(&app, &refunded).await;
    let mut invoice_payment = fixture("invoice_payment1");
    at(&mut invoice_payment, 11);
    send_ok(&app, &invoice_payment).await;
    assert!(
        !allowed(&pool, &est, today).await,
        "refund revokes coverage"
    );
    let clawback: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(commission_centavos), 0) FROM affiliate_commissions
         WHERE affiliate_id = ? AND entry_kind = 'clawback'",
    )
    .bind(&aff.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let bal = affiliate_ledger::affiliate_balances(&pool, &aff.id, ENV, today)
        .await
        .unwrap();
    println!(
        "[9] after refund: clawback={clawback} pending={} available={} paid={}",
        bal.pending_centavos, bal.available_centavos, bal.paid_centavos
    );
    assert_eq!(clawback, -aff.commission_value.min(price));
    let stats = aff_queries::program_overview_stats(&pool, ENV, today)
        .await
        .unwrap();
    assert_eq!(
        stats.active_referrals, 0,
        "refunded referral no longer paying"
    );

    // A payout with a negative net balance is refused.
    let res = post_form(
        &app,
        &admin_login,
        &format!("/admin/affiliates/{}/payout", aff.id),
        format!(
            "_csrf={}&env={ENV}&reference=PIX-E2E-2&confirm=yes",
            admin_login.csrf_token
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let payouts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM affiliate_payouts WHERE affiliate_id = ?")
            .bind(&aff.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(payouts, 1, "negative balance blocks payout");

    // 10. Next month renewal on the same subscription accrues a new commission.
    let mut renewal = fixture("invoice1");
    at(&mut renewal, 40);
    renewal["id"] = json!("evt_renewal_e2e_0001");
    renewal["data"]["object"]["id"] = json!("in_1RenewalE2E0000000000001");
    renewal["data"]["object"]["billing_reason"] = json!("subscription_cycle");
    let start = chrono::Utc::now().timestamp() + 31 * 86_400;
    renewal["data"]["object"]["lines"]["data"][0]["period"]["start"] = json!(start);
    renewal["data"]["object"]["lines"]["data"][0]["period"]["end"] = json!(start + 2_678_400);
    send_ok(&app, &renewal).await;
    let commissions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM affiliate_commissions WHERE affiliate_id = ? AND entry_kind = 'commission'",
    )
    .bind(&aff.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let bal = affiliate_ledger::affiliate_balances(&pool, &aff.id, ENV, today)
        .await
        .unwrap();
    println!(
        "[10] after renewal: commissions={commissions} pending={} available={} paid={}",
        bal.pending_centavos, bal.available_centavos, bal.paid_centavos
    );
    assert_eq!(commissions, 2, "renewal accrues a second commission");
}
