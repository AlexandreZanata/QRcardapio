//! Referral attribution beyond the `qr_ref` cookie: the optional code typed at sign-up, the
//! administrator's manual attachment of an existing account, and the "paying referrals" stat
//! derived from current paid coverage instead of the historical referral status.

#[path = "commercial/support.rs"]
mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Months, NaiveDate};
use http_body_util::BodyExt;
use serde_json::json;
use sqlx::SqlitePool;
use tower::ServiceExt;
use uuid::Uuid;

use qrcardapio::application::affiliates::{
    self as aff_service, AdminEnrollAffiliateInput, attribute_signup,
};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::establishments::{CreateEstablishmentInput, create_establishment};
use qrcardapio::domain::affiliate::Affiliate;
use qrcardapio::domain::billing::{BillingPlan, billing_now};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::{affiliates as aff_queries, billing};
use qrcardapio::infrastructure::security::PasswordService;
use support::*;

const PASSWORD: &str = "TestPassword123";

async fn account(pool: &SqlitePool, email: &str) -> AuthSuccess {
    register_owner(
        pool,
        &PasswordService::new(),
        email,
        PASSWORD,
        PASSWORD,
        Locale::PtBr,
    )
    .await
    .unwrap()
}

async fn admin_login(pool: &SqlitePool, email: &str) -> AuthSuccess {
    let login = account(pool, email).await;
    sqlx::query("UPDATE accounts SET role = 'admin' WHERE id = ?")
        .bind(&login.account.id)
        .execute(pool)
        .await
        .unwrap();
    login
}

async fn establishment(pool: &SqlitePool, account_id: &str, slug: &str) -> String {
    create_establishment(
        pool,
        account_id,
        CreateEstablishmentInput {
            name: &format!("Loja {slug}"),
            slug,
            description: "",
            accent_color: "#D9532F",
        },
    )
    .await
    .unwrap()
    .id
}

/// Creates the partner account and enrolls it with a fixed R$ 5,00 monthly quota.
async fn partner(pool: &SqlitePool, email: &str, code: &str) -> Affiliate {
    account(pool, email).await;
    aff_service::admin_enroll_affiliate(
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

#[derive(sqlx::FromRow)]
struct Referral {
    affiliate_id: String,
    source: String,
    attributed_by: Option<String>,
    establishment_id: Option<String>,
    status: String,
}

async fn referral_of(pool: &SqlitePool, email: &str) -> Option<Referral> {
    sqlx::query_as(
        "SELECT r.affiliate_id, COALESCE(src.source, 'link') AS source,
                src.attributed_by_account_id AS attributed_by,
                r.referred_establishment_id AS establishment_id, r.status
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

async fn register(
    app: &Router,
    cookie: Option<&str>,
    email: &str,
    typed_code: &str,
) -> axum::response::Response {
    let mut request = Request::post("/register")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(code) = cookie {
        request = request.header(header::COOKIE, format!("qr_ref={code}"));
    }
    let form = format!(
        "email={email}&password={PASSWORD}&password_confirm={PASSWORD}&referral_code={typed_code}"
    );
    app.clone()
        .oneshot(request.body(Body::from(form)).unwrap())
        .await
        .unwrap()
}

fn set_cookie(res: &axum::response::Response, name: &str) -> Option<String> {
    res.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|raw| {
            let (key, value) = raw.split(';').next()?.split_once('=')?;
            (key.trim() == name).then(|| value.trim().to_owned())
        })
}

async fn text(res: axum::response::Response) -> String {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Opens a monthly checkout for `est` and confirms its first payment, due on `due`, through the
/// Asaas webhook. Returns the payment id.
async fn pay(app: &Router, pool: &SqlitePool, est: &str, key: &str, due: NaiveDate) -> String {
    let reference = Uuid::now_v7().to_string();
    let checkout = Uuid::now_v7().to_string();
    let today = billing_now().date_naive();
    assert!(
        billing::reserve_checkout(pool, ENV, est, &reference, today, BillingPlan::Monthly)
            .await
            .unwrap()
    );
    billing::finish_checkout(pool, ENV, est, &reference, Some(&checkout))
        .await
        .unwrap();
    let price: i64 =
        sqlx::query_scalar("SELECT price_centavos FROM billing_checkouts WHERE reference = ?")
            .bind(&reference)
            .fetch_one(pool)
            .await
            .unwrap();
    let payment = format!("pay_{key}");
    let event = payment_json(
        key,
        "PAYMENT_CONFIRMED",
        &payment,
        due,
        price,
        Some(&checkout),
    );
    assert_eq!(webhook(app, event).await, StatusCode::OK);
    payment
}

async fn refund(app: &Router, key: &str, payment: &str, due: NaiveDate, price: i64) {
    let event = payment_json(key, "PAYMENT_REFUNDED", payment, due, price, None);
    assert_eq!(webhook(app, event).await, StatusCode::OK);
}

fn payment_json(
    key: &str,
    kind: &str,
    payment: &str,
    due: NaiveDate,
    price: i64,
    checkout: Option<&str>,
) -> serde_json::Value {
    let value: serde_json::Number = format!("{}.{:02}", price / 100, price % 100)
        .parse()
        .unwrap();
    let at = format!(
        "{} {}",
        billing_now().date_naive(),
        if kind == "PAYMENT_CONFIRMED" {
            "10:00:00"
        } else {
            "11:00:00"
        }
    );
    let mut body = json!({
        "id": payment, "subscription": format!("sub_{key}"), "dueDate": due.to_string(),
        "originalDueDate": due.to_string(), "value": value
    });
    if let Some(checkout) = checkout {
        body["checkoutSession"] = json!(checkout);
    }
    json!({"id": format!("evt_{key}_{kind}"), "event": kind, "dateCreated": at, "payment": body})
}

async fn checkout_price(pool: &SqlitePool, est: &str) -> i64 {
    sqlx::query_scalar("SELECT price_centavos FROM billing_checkouts WHERE establishment_id = ?")
        .bind(est)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn typed_code_attributes_when_cookie_is_missing_and_cookie_wins_otherwise() {
    let h = harness(true).await;
    let maria = partner(&h.pool, "maria@parceiros.test", "maria-indica").await;
    let joao = partner(&h.pool, "joao@parceiros.test", "joao-indica").await;

    // The field is prefilled from the referral cookie, and empty without it.
    let page = h
        .app
        .clone()
        .oneshot(
            Request::get("/register")
                .header(header::COOKIE, "qr_ref=maria-indica")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let html = text(page).await;
    assert!(html.contains(r#"name="referral_code""#));
    assert!(
        html.contains(r#"value="maria-indica""#),
        "prefilled from cookie"
    );
    let page = h
        .app
        .clone()
        .oneshot(Request::get("/register").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let html = text(page).await;
    assert!(html.contains(r#"id="referral_code" name="referral_code" type="text" value="""#));

    // No cookie (WhatsApp in-app browser, another device): the typed code is used.
    let res = register(&h.app, None, "dono1@loja.test", "JOAO-INDICA").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let valid_location = location(&res);
    let valid_flash = set_cookie(&res, "qr_flash");
    let r = referral_of(&h.pool, "dono1@loja.test")
        .await
        .expect("typed");
    assert_eq!(r.affiliate_id, joao.id);
    assert_eq!(r.source, "code");
    assert_eq!(r.attributed_by, None);

    // Both present: the cookie (last click) wins and is cleared.
    let res = register(
        &h.app,
        Some("maria-indica"),
        "dono2@loja.test",
        "joao-indica",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(set_cookie(&res, "qr_ref").as_deref(), Some(""));
    let r = referral_of(&h.pool, "dono2@loja.test")
        .await
        .expect("cookie");
    assert_eq!(r.affiliate_id, maria.id);
    assert_eq!(r.source, "link");

    // A pasted referral link works as a typed code.
    let pasted = "https%3A%2F%2Fmenu.example.test%2Fr%2Fjoao-indica%3Fplan%3Dmonthly";
    register(&h.app, None, "dono3@loja.test", pasted).await;
    let r = referral_of(&h.pool, "dono3@loja.test")
        .await
        .expect("pasted");
    assert_eq!(
        (r.affiliate_id.as_str(), r.source.as_str()),
        (joao.id.as_str(), "code")
    );

    // An unknown code is ignored without revealing anything: same redirect and flash.
    let res = register(&h.app, None, "dono4@loja.test", "nao-existe").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), valid_location);
    assert_eq!(set_cookie(&res, "qr_flash"), valid_flash);
    assert!(referral_of(&h.pool, "dono4@loja.test").await.is_none());

    // Typed codes are not clicks.
    let clicks: i64 = sqlx::query_scalar("SELECT click_count FROM affiliates WHERE id = ?")
        .bind(&joao.id)
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(clicks, 0);
}

#[tokio::test]
async fn typed_code_keeps_self_referral_status_and_validation_rules() {
    let h = harness(true).await;
    let maria = partner(&h.pool, "maria.indica@gmail.com", "maria-indica").await;
    let pausado = partner(&h.pool, "pausado@parceiros.test", "pausado").await;
    sqlx::query("UPDATE affiliates SET status = 'paused' WHERE id = ?")
        .bind(&pausado.id)
        .execute(&h.pool)
        .await
        .unwrap();

    // Self-referral through a canonical e-mail alias, over HTTP: silently ignored.
    let res = register(&h.app, None, "mariaindica%2Bloja@gmail.com", "maria-indica").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(
        referral_of(&h.pool, "mariaindica+loja@gmail.com")
            .await
            .is_none()
    );

    // Paused affiliates and malformed codes are ignored without an error.
    let c1 = account(&h.pool, "c1@loja.test").await;
    let paused = attribute_signup(
        &h.pool,
        None,
        Some("pausado"),
        &c1.account.id,
        &c1.account.email,
    );
    assert!(!paused.await.unwrap());
    let malformed = attribute_signup(
        &h.pool,
        None,
        Some("<script>"),
        &c1.account.id,
        &c1.account.email,
    );
    assert!(!malformed.await.unwrap());
    assert!(referral_of(&h.pool, "c1@loja.test").await.is_none());

    // A cookie whose affiliate no longer accepts referrals falls back to the typed code.
    let c2 = account(&h.pool, "c2@loja.test").await;
    let stale = attribute_signup(
        &h.pool,
        Some("pausado"),
        Some("maria-indica"),
        &c2.account.id,
        &c2.account.email,
    );
    assert!(stale.await.unwrap());
    let r = referral_of(&h.pool, "c2@loja.test").await.unwrap();
    assert_eq!((r.affiliate_id, r.source), (maria.id, "code".to_owned()));
}

#[tokio::test]
async fn admin_attaches_an_existing_account_once_and_refuses_unsafe_cases() {
    let h = harness(true).await;
    let today = billing_now().date_naive();
    let admin = admin_login(&h.pool, "admin@qr.test").await;
    let aff = partner(&h.pool, "campo.sul@gmail.com", "campo-sul").await;
    let attach_path = format!("/admin/affiliates/{}/referrals/attach", aff.id);
    let attach = |email: &str, confirm: bool| {
        let confirm = if confirm { "&confirm=yes" } else { "" };
        format!("_csrf={}&email={email}{confirm}", admin.csrf_token)
    };
    let flash = |res: &axum::response::Response| {
        set_cookie(res, "qr_flash")
            .unwrap_or_default()
            .replace("%3A", ":")
    };

    // Signed up without the link, already created the establishment, never paid.
    let cliente = account(&h.pool, "cliente@loja.test").await;
    let est = establishment(&h.pool, &cliente.account.id, "loja-cliente").await;

    // Only administrators, only with a valid CSRF token, only with the confirmation.
    let res = post_form(
        &h.app,
        &cliente,
        &attach_path,
        attach("cliente@loja.test", true),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        "_csrf=wrong&email=cliente@loja.test&confirm=yes".to_owned(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("cliente@loja.test", false),
    )
    .await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_confirm");
    assert!(referral_of(&h.pool, "cliente@loja.test").await.is_none());

    // Happy path: e-mail is normalized, the owned establishment is bound, admin is audited.
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("CLIENTE@loja.test", true),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), format!("/admin/affiliates/{}", aff.id));
    assert_eq!(flash(&res), "ok:flash.affiliate_referral_attached");
    let r = referral_of(&h.pool, "cliente@loja.test")
        .await
        .expect("attached");
    assert_eq!(r.affiliate_id, aff.id);
    assert_eq!(r.source, "admin");
    assert_eq!(r.attributed_by.as_deref(), Some(admin.account.id.as_str()));
    assert_eq!(r.establishment_id.as_deref(), Some(est.as_str()));
    let detail = text(
        get(
            &h.app,
            &admin,
            &format!("/admin/affiliates/{}?env={ENV}", aff.id),
        )
        .await,
    )
    .await;
    assert!(detail.contains("cliente@loja.test"));
    assert!(detail.contains("Vínculo manual"));
    assert!(detail.contains("admin@qr.test"));

    // Once only.
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("cliente@loja.test", true),
    )
    .await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_already_referred");

    // The next payment of the attached account accrues the commission.
    pay(&h.app, &h.pool, &est, "cliente", today).await;
    let commissions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM affiliate_commissions WHERE affiliate_id = ? AND entry_kind = 'commission'",
    )
    .bind(&aff.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(commissions, 1);

    // Unknown e-mail.
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("ninguem@loja.test", true),
    )
    .await;
    assert_eq!(flash(&res), "err:error.affiliate_account_not_found");

    // Already referred through the link at sign-up.
    let outro = account(&h.pool, "outro@loja.test").await;
    let other_aff = partner(&h.pool, "outro@parceiros.test", "outro-parceiro").await;
    aff_service::attribute_new_account(
        &h.pool,
        Some(&other_aff.code),
        &outro.account.id,
        &outro.account.email,
    )
    .await
    .unwrap();
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("outro@loja.test", true),
    )
    .await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_already_referred");

    // The affiliate itself: same account, or a canonical e-mail alias.
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("campo.sul@gmail.com", true),
    )
    .await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_self");
    account(&h.pool, "camposul+loja@googlemail.com").await;
    let alias = attach("camposul%2Bloja@googlemail.com", true);
    let res = post_form(&h.app, &admin, &attach_path, alias).await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_self");
    assert!(
        referral_of(&h.pool, "camposul+loja@googlemail.com")
            .await
            .is_none()
    );

    // An account whose establishment has the affiliate as a member.
    let socio = account(&h.pool, "socio@loja.test").await;
    let socio_est = establishment(&h.pool, &socio.account.id, "loja-socio").await;
    sqlx::query(
        "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'manager', datetime('now'))",
    )
    .bind(&socio_est)
    .bind(&aff.account_id)
    .execute(&h.pool)
    .await
    .unwrap();
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("socio@loja.test", true),
    )
    .await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_self");

    // Already paid: no retroactive commission, not even after a refund.
    let pagante = account(&h.pool, "pagante@loja.test").await;
    let pagante_est = establishment(&h.pool, &pagante.account.id, "loja-pagante").await;
    pay(&h.app, &h.pool, &pagante_est, "pagante", today).await;
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("pagante@loja.test", true),
    )
    .await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_has_payments");
    let estornado = account(&h.pool, "estornado@loja.test").await;
    let estornado_est = establishment(&h.pool, &estornado.account.id, "loja-estornada").await;
    let payment = pay(&h.app, &h.pool, &estornado_est, "estornado", today).await;
    let price = checkout_price(&h.pool, &estornado_est).await;
    refund(&h.app, "estornado", &payment, today, price).await;
    let confirmed: Option<i64> =
        sqlx::query_scalar("SELECT confirmed_centavos FROM billing_payments WHERE payment_id = ?")
            .bind(&payment)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(confirmed, None, "refund clears the confirmation");
    let res = post_form(
        &h.app,
        &admin,
        &attach_path,
        attach("estornado@loja.test", true),
    )
    .await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_has_payments");
    for email in [
        "pagante@loja.test",
        "estornado@loja.test",
        "socio@loja.test",
    ] {
        assert!(referral_of(&h.pool, email).await.is_none(), "{email}");
    }

    // Paused affiliates take no new referrals; the form is replaced by the reason.
    let nova = account(&h.pool, "nova@loja.test").await;
    sqlx::query("UPDATE affiliates SET status = 'paused' WHERE id = ?")
        .bind(&aff.id)
        .execute(&h.pool)
        .await
        .unwrap();
    let res = post_form(&h.app, &admin, &attach_path, attach("nova@loja.test", true)).await;
    assert_eq!(flash(&res), "err:error.affiliate_attach_inactive");
    assert!(referral_of(&h.pool, &nova.account.email).await.is_none());
    let detail = text(get(&h.app, &admin, &format!("/admin/affiliates/{}", aff.id)).await).await;
    assert!(!detail.contains("/referrals/attach"));
}

async fn refer(pool: &SqlitePool, login: &AuthSuccess) -> bool {
    aff_service::attribute_new_account(
        pool,
        Some("stats-indica"),
        &login.account.id,
        &login.account.email,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn paying_referrals_stat_follows_current_coverage_after_refund_or_lapse() {
    let h = harness(true).await;
    let today = billing_now().date_naive();
    let admin = admin_login(&h.pool, "admin@qr.test").await;
    let aff = partner(&h.pool, "stats@parceiros.test", "stats-indica").await;
    // Paying now.
    let ativo = account(&h.pool, "ativo@loja.test").await;
    assert!(refer(&h.pool, &ativo).await);
    let ativo_est = establishment(&h.pool, &ativo.account.id, "loja-ativa").await;
    let payment = pay(&h.app, &h.pool, &ativo_est, "ativo", today).await;
    // Paid once, two months ago, never renewed (cancelled): coverage ended.
    let antigo = account(&h.pool, "antigo@loja.test").await;
    assert!(refer(&h.pool, &antigo).await);
    let antigo_est = establishment(&h.pool, &antigo.account.id, "loja-antiga").await;
    let two_months_ago = today.checked_sub_months(Months::new(2)).unwrap();
    pay(&h.app, &h.pool, &antigo_est, "antigo", two_months_ago).await;
    // Signed up, never paid.
    let cadastro = account(&h.pool, "cadastro@loja.test").await;
    assert!(refer(&h.pool, &cadastro).await);

    let paying = || async {
        let stats = aff_queries::program_overview_stats(&h.pool, ENV, today)
            .await
            .unwrap();
        let summary = aff_queries::list_affiliates_summary(&h.pool, ENV, today)
            .await
            .unwrap();
        let row = summary.iter().find(|s| s.affiliate.id == aff.id).unwrap();
        let listed = aff_queries::list_referrals_for_affiliate(&h.pool, &aff.id, ENV, today, 50)
            .await
            .unwrap();
        assert_eq!((stats.total_referrals, row.referrals_total), (3, 3));
        let from_list = listed.iter().filter(|r| r.is_paying()).count() as i64;
        assert_eq!(stats.active_referrals, row.referrals_active);
        assert_eq!(stats.active_referrals, from_list);
        stats.active_referrals
    };
    assert_eq!(paying().await, 1, "the lapsed referral is not paying");
    assert_eq!(
        referral_of(&h.pool, "antigo@loja.test")
            .await
            .unwrap()
            .status,
        "active",
        "history keeps the stored status"
    );

    // Full refund of the paying one: the stat drops, the ledger history stays.
    let price = checkout_price(&h.pool, &ativo_est).await;
    refund(&h.app, "ativo", &payment, today, price).await;
    assert_eq!(paying().await, 0);
    assert_eq!(
        referral_of(&h.pool, "ativo@loja.test")
            .await
            .unwrap()
            .status,
        "active"
    );
    let entries: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM affiliate_commissions WHERE affiliate_id = ? AND payment_id = ?",
    )
    .bind(&aff.id)
    .bind(&payment)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(entries, 1, "refund voids, it does not delete");

    // Both panels render the derived badge.
    let detail = text(
        get(
            &h.app,
            &admin,
            &format!("/admin/affiliates/{}?env={ENV}", aff.id),
        )
        .await,
    )
    .await;
    assert!(detail.contains("Assinatura encerrada"));
    assert!(!detail.contains(">Assinante ativo<"));
    let overview = get(&h.app, &admin, &format!("/admin/affiliates?env={ENV}")).await;
    assert_eq!(overview.status(), StatusCode::OK);
}
