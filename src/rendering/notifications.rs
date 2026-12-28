use askama::Template;

use super::PageMeta;

pub struct DeviceKindView {
    pub code: &'static str,
    pub label_key: &'static str,
    pub hint_key: &'static str,
    pub enabled: bool,
}

pub struct NotificationDeviceView {
    pub id: String,
    pub browser_key: String,
    pub system_key: String,
    pub last_used_label: String,
    pub kinds_on: usize,
    pub kinds_on_key: &'static str,
    pub kinds_on_args: String,
    pub kinds: Vec<DeviceKindView>,
}

#[derive(Template)]
#[template(path = "dashboard/notifications.html")]
pub struct NotificationsPageTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub push_public_key: String,
    pub establishment_id: String,
    pub account_id: String,
    pub replaced_oldest: bool,
    /// Every row of this person here, also those that lost their address and may give it again.
    pub known_ids: String,
    pub devices: Vec<NotificationDeviceView>,
}
