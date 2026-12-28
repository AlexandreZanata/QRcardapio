use askama::Template;
use chrono::{DateTime, FixedOffset, NaiveDateTime};

use super::PageMeta;
use crate::infrastructure::database::queries::team_invitations::UnlinkedCourierRow;

pub struct TeamMemberView {
    pub account_id: String,
    pub email: String,
    pub role: String,
    pub created_at: String,
    pub courier_id: Option<String>,
    pub courier_name: Option<String>,
    pub is_self: bool,
    pub can_manage: bool,
}

pub struct PendingInvitationView {
    pub id: String,
    pub role: String,
    pub label: String,
    pub courier_name: Option<String>,
    pub created_at: String,
    pub expires_at: String,
    pub can_revoke: bool,
}

pub struct CreatedInviteView {
    pub url: String,
    pub whatsapp_url: String,
    pub role: String,
    pub label: String,
    pub expires_at: String,
}

#[derive(Template)]
#[template(path = "dashboard/team.html")]
pub struct TeamTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_manage: bool,
    pub can_view_audit: bool,
    pub can_invite_courier: bool,
    pub can_manage_fleet_couriers: bool,
    pub assignable_roles: Vec<String>,
    pub selected_role: String,
    pub selected_courier_id: String,
    pub max_pending: i64,
    pub pending_count: usize,
    pub created_invite: Option<CreatedInviteView>,
    pub members: Vec<TeamMemberView>,
    pub invitations: Vec<PendingInvitationView>,
    pub unlinked_couriers: Vec<UnlinkedCourierRow>,
}

impl TeamTemplate {
    /// Parses RFC 3339 or legacy SQLite `datetime('now')` UTC strings into the BRT offset (UTC-3).
    fn parse_team_instant(raw: &str) -> Option<DateTime<FixedOffset>> {
        let offset = FixedOffset::west_opt(3 * 3600)?;
        if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
            return Some(dt.with_timezone(&offset));
        }
        NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S")
            .ok()
            .map(|naive| naive.and_utc().with_timezone(&offset))
    }

    pub fn format_datetime(&self, raw: &str) -> String {
        Self::parse_team_instant(raw).map_or_else(
            || raw.to_owned(),
            |dt| dt.format("%d/%m/%Y %H:%M (UTC-3)").to_string(),
        )
    }

    pub fn format_date(&self, raw: &str) -> String {
        Self::parse_team_instant(raw)
            .map_or_else(|| raw.to_owned(), |dt| dt.format("%d/%m/%Y").to_string())
    }
}

#[derive(Template)]
#[template(path = "team/invite.html")]
pub struct InviteTemplate {
    pub page: PageMeta,
    /// `invalid`, `signed_out`, `accept`, `change_role`, `blocked`
    pub mode: &'static str,
    pub token: String,
    pub establishment_name: String,
    pub role: String,
    pub current_role: Option<String>,
    pub signed_in_email: Option<String>,
    pub message_key: Option<&'static str>,
    pub csrf_token: String,
}
