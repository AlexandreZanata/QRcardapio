use axum::Form;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::affiliates::{
    build_clear_referral_cookie, capture_referral_redirect, referral_cookie_value,
};
pub use super::auth_query::AuthQuery;
use super::auth_query::with_invite_headers;
use crate::app::AppState;
use crate::application::affiliates::attribute_signup;
use crate::application::auth::{login, logout, redeem_password_reset, register_owner};
use crate::domain::team::is_valid_invite_token;
use crate::error::AppResult;
use crate::http::middleware::auth::{
    AuthContext, ClientIp, OptionalAuth, build_clear_session_cookie, build_session_cookie,
    verify_csrf,
};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::Locale;
use crate::rendering::auth::{LoginTemplate, RegisterTemplate, ResetPasswordTemplate};
use crate::rendering::{FlashMessage, PageMeta, render_html};
use crate::seo::SeoMeta;

#[derive(Deserialize)]
pub struct LoginForm {
    pub email: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct RegisterForm {
    pub email: String,
    pub password: String,
    pub password_confirm: String,
    #[serde(default)]
    pub website: String,
    /// Optional "Código de indicação" for visitors who lost the referral link cookie.
    #[serde(default)]
    pub referral_code: String,
}

#[derive(Deserialize)]
pub struct ResetForm {
    pub token: String,
    pub new_password: String,
    pub confirm_password: String,
}

#[derive(Deserialize)]
pub struct LogoutForm {
    pub _csrf: String,
    #[serde(default)]
    pub invite: String,
}

pub async fn login_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    OptionalAuth(auth): OptionalAuth,
    jar: CookieJar,
    Query(query): Query<AuthQuery>,
) -> AppResult<Response> {
    let (plan_suffix, has_invite) = query.return_suffix(&state);
    if auth.is_some() {
        return Ok(with_invite_headers(
            Redirect::to(&query.signed_in_destination(&state)).into_response(),
            has_invite,
        ));
    }
    let (jar, flash) = take_flash(jar);
    let tpl = LoginTemplate {
        page: PageMeta::with_seo(
            locale,
            "auth.login_title",
            flash,
            SeoMeta::noindex("auth.login_subtitle"),
        ),
        plan_suffix,
        has_invite,
        plan_choice: if has_invite {
            None
        } else {
            query.plan.journey(&state)
        },
        google_enabled: state.google.is_some(),
        email_value: String::new(),
        error_key: None,
    };
    Ok(with_invite_headers(
        (jar, render_html(&tpl, StatusCode::OK)?).into_response(),
        has_invite,
    ))
}

pub async fn login_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    Query(query): Query<AuthQuery>,
    Form(form): Form<LoginForm>,
) -> AppResult<Response> {
    let (plan_suffix, has_invite) = query.return_suffix(&state);
    let plan_choice = if has_invite {
        None
    } else {
        query.plan.journey(&state)
    };
    if state.rate_limiters.login_ip.check_key(&ip).is_err() {
        let tpl = LoginTemplate {
            page: PageMeta::with_seo(
                locale,
                "auth.login_title",
                None,
                SeoMeta::noindex("auth.login_subtitle"),
            ),
            plan_suffix,
            has_invite,
            plan_choice,
            google_enabled: state.google.is_some(),
            email_value: form.email,
            error_key: Some("error.rate_limited".to_string()),
        };
        return Ok(with_invite_headers(
            render_html(&tpl, StatusCode::TOO_MANY_REQUESTS)?,
            has_invite,
        ));
    }

    match login(&state.pool, &state.passwords, &form.email, &form.password).await {
        Ok(success) => {
            let cookie =
                build_session_cookie(success.raw_session_token, state.config.cookie_secure);
            Ok(with_invite_headers(
                with_flash_redirect(
                    jar.add(cookie),
                    &query.signed_in_destination(&state),
                    false,
                    "flash.logged_in",
                    state.config.cookie_secure,
                ),
                has_invite,
            ))
        }
        Err(err) => {
            let tpl = LoginTemplate {
                page: PageMeta::with_seo(
                    locale,
                    "auth.login_title",
                    None,
                    SeoMeta::noindex("auth.login_subtitle"),
                ),
                plan_suffix,
                has_invite,
                plan_choice,
                google_enabled: state.google.is_some(),
                email_value: form.email,
                error_key: Some(err.i18n_key().to_string()),
            };
            Ok(with_invite_headers(
                render_html(&tpl, StatusCode::UNAUTHORIZED)?,
                has_invite,
            ))
        }
    }
}

#[derive(Deserialize)]
pub struct RegisterPageQuery {
    #[serde(flatten)]
    pub auth: AuthQuery,
    #[serde(default, rename = "ref")]
    pub referral: Option<String>,
}

pub async fn register_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    OptionalAuth(auth): OptionalAuth,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    Query(query): Query<RegisterPageQuery>,
) -> AppResult<Response> {
    let (plan_suffix, has_invite) = query.auth.return_suffix(&state);
    if auth.is_some() {
        return Ok(with_invite_headers(
            Redirect::to(&query.auth.signed_in_destination(&state)).into_response(),
            has_invite,
        ));
    }
    if let Some(code) = query.referral.as_deref().filter(|s| !s.trim().is_empty()) {
        let target = format!("/register{plan_suffix}");
        return Ok(with_invite_headers(
            capture_referral_redirect(&state, ip, jar, code, &target, false).await?,
            has_invite,
        ));
    }
    let (jar, flash) = take_flash(jar);
    let referral_code = referral_cookie_value(&jar).unwrap_or_default().to_owned();
    let tpl = register_template(
        &state,
        locale,
        &query.auth,
        flash,
        String::new(),
        referral_code,
    );
    Ok(with_invite_headers(
        (jar, render_html(&tpl, StatusCode::OK)?).into_response(),
        has_invite,
    ))
}

fn register_template(
    state: &AppState,
    locale: Locale,
    query: &AuthQuery,
    flash: Option<FlashMessage>,
    email_value: String,
    referral_code_value: String,
) -> RegisterTemplate {
    let (plan_suffix, has_invite) = query.return_suffix(state);
    RegisterTemplate {
        page: PageMeta::with_seo(
            locale,
            "auth.register_title",
            flash,
            SeoMeta::noindex("auth.register_subtitle"),
        ),
        plan_suffix,
        has_invite,
        plan_choice: if has_invite {
            None
        } else {
            query.plan.journey(state)
        },
        google_enabled: state.google.is_some(),
        email_value,
        referral_code_value,
        error_key: None,
    }
}

pub async fn register_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    Query(query): Query<AuthQuery>,
    Form(form): Form<RegisterForm>,
) -> AppResult<Response> {
    let (_, has_invite) = query.return_suffix(&state);
    // Honeypot field traps naive automated spam bots silently.
    if !form.website.trim().is_empty() {
        return Ok(Redirect::to("/login").into_response());
    }

    if state.rate_limiters.register_ip.check_key(&ip).is_err() {
        let mut tpl =
            register_template(&state, locale, &query, None, form.email, form.referral_code);
        tpl.error_key = Some("error.rate_limited".to_string());
        return Ok(with_invite_headers(
            render_html(&tpl, StatusCode::TOO_MANY_REQUESTS)?,
            has_invite,
        ));
    }

    match register_owner(
        &state.pool,
        &state.passwords,
        &form.email,
        &form.password,
        &form.password_confirm,
        locale,
    )
    .await
    {
        Ok(success) => {
            let ref_code = referral_cookie_value(&jar).map(str::to_owned);
            // Cookie first (last click); the typed code covers lost cookies (in-app browsers,
            // another device). Unknown codes are ignored silently: never reveal if one exists.
            if let Err(err) = attribute_signup(
                &state.pool,
                ref_code.as_deref(),
                Some(form.referral_code.as_str()),
                &success.account.id,
                &success.account.email,
            )
            .await
            {
                tracing::warn!(error = %err, "affiliate attribution failed during register");
            }
            let cookie =
                build_session_cookie(success.raw_session_token, state.config.cookie_secure);
            let jar = if ref_code.is_some() {
                jar.add(build_clear_referral_cookie(state.config.cookie_secure))
            } else {
                jar
            };
            Ok(with_invite_headers(
                with_flash_redirect(
                    jar.add(cookie),
                    &query.registered_destination(&state),
                    false,
                    if has_invite {
                        "team.flash.registered"
                    } else {
                        "flash.registered"
                    },
                    state.config.cookie_secure,
                ),
                has_invite,
            ))
        }
        Err(err) => {
            let mut tpl =
                register_template(&state, locale, &query, None, form.email, form.referral_code);
            tpl.error_key = Some(err.i18n_key().to_string());
            Ok(with_invite_headers(
                render_html(&tpl, err.status_code())?,
                has_invite,
            ))
        }
    }
}

pub async fn logout_submit(
    State(state): State<AppState>,
    auth: AuthContext,
    jar: CookieJar,
    Form(form): Form<LogoutForm>,
) -> AppResult<Response> {
    verify_csrf(&auth, &form._csrf)?;
    if let Some(cookie) = jar.get(crate::http::middleware::auth::SESSION_COOKIE_NAME) {
        logout(&state.pool, cookie.value()).await?;
    }
    let cleared = build_clear_session_cookie(state.config.cookie_secure);
    let trimmed_invite = form.invite.trim();
    let has_invite = is_valid_invite_token(trimmed_invite);
    let destination = if has_invite {
        format!("/login?invite={trimmed_invite}")
    } else {
        "/login".to_owned()
    };
    Ok(with_invite_headers(
        with_flash_redirect(
            jar.add(cleared),
            &destination,
            false,
            "flash.logged_out",
            state.config.cookie_secure,
        ),
        has_invite,
    ))
}

pub async fn reset_password_page(
    RequestLocale(locale): RequestLocale,
    jar: CookieJar,
) -> AppResult<Response> {
    let (jar, flash) = take_flash(jar);
    let tpl = ResetPasswordTemplate {
        page: PageMeta::with_seo(
            locale,
            "auth.reset_title",
            flash,
            SeoMeta::noindex("auth.reset_subtitle"),
        ),
        error_key: None,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn reset_password_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    Form(form): Form<ResetForm>,
) -> AppResult<Response> {
    if state.rate_limiters.reset_ip.check_key(&ip).is_err() {
        let tpl = ResetPasswordTemplate {
            page: PageMeta::with_seo(
                locale,
                "auth.reset_title",
                None,
                SeoMeta::noindex("auth.reset_subtitle"),
            ),
            error_key: Some("error.rate_limited".to_string()),
        };
        return render_html(&tpl, StatusCode::TOO_MANY_REQUESTS);
    }

    match redeem_password_reset(
        &state.pool,
        &state.passwords,
        &form.token,
        &form.new_password,
        &form.confirm_password,
    )
    .await
    {
        Ok(notices_stopped) => Ok(with_flash_redirect(
            jar,
            "/login",
            false,
            if notices_stopped {
                "flash.password_reset_notices"
            } else {
                "flash.password_reset"
            },
            state.config.cookie_secure,
        )),
        Err(err) => {
            let tpl = ResetPasswordTemplate {
                page: PageMeta::with_seo(
                    locale,
                    "auth.reset_title",
                    None,
                    SeoMeta::noindex("auth.reset_subtitle"),
                ),
                error_key: Some(err.i18n_key().to_string()),
            };
            render_html(&tpl, err.status_code())
        }
    }
}
