use askama::Template;

use super::PageMeta;
use super::journey::JourneyPlan;

#[derive(Template)]
#[template(path = "auth/login.html")]
pub struct LoginTemplate {
    pub page: PageMeta,
    pub email_value: String,
    pub plan_suffix: String,
    pub has_invite: bool,
    pub plan_choice: Option<JourneyPlan>,
    pub google_enabled: bool,
    pub error_key: Option<String>,
}

#[derive(Template)]
#[template(path = "auth/register.html")]
pub struct RegisterTemplate {
    pub page: PageMeta,
    pub email_value: String,
    /// Prefilled from the `qr_ref` cookie, or the value typed before a form error.
    pub referral_code_value: String,
    pub plan_suffix: String,
    pub has_invite: bool,
    pub plan_choice: Option<JourneyPlan>,
    pub google_enabled: bool,
    pub error_key: Option<String>,
}

#[derive(Template)]
#[template(path = "auth/reset_password.html")]
pub struct ResetPasswordTemplate {
    pub page: PageMeta,
    pub error_key: Option<String>,
}
