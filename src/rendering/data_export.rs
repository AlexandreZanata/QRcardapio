use askama::Template;

use super::PageMeta;

pub struct DataExportJobView {
    pub id: String,
    pub requested_at_display: String,
    /// E-mail of who asked. Without it when that account no longer exists.
    pub requested_by: Option<String>,
    pub state: String,
    pub state_key: &'static str,
    pub size_display: String,
    pub ready_until: Option<ReadyUntilView>,
    pub can_download: bool,
}

/// The sentence in the language of the page, and its values for a language change without reload.
pub struct ReadyUntilView {
    pub text: String,
    pub args: String,
}

#[derive(Template)]
#[template(path = "dashboard/data_export.html")]
pub struct DataExportTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    /// State of the job that is waiting or running. While there is one, no other can be asked for.
    pub active_state_key: Option<&'static str>,
    pub has_ready_or_running: bool,
    pub jobs: Vec<DataExportJobView>,
}

pub fn format_byte_size(bytes: Option<i64>, decimal_comma: bool) -> String {
    let Some(size) = bytes.filter(|b| *b >= 0) else {
        return "—".to_owned();
    };
    if size < 1024 {
        return format!("{size} B");
    }
    if size < 1024 * 1024 {
        let tenths = (size * 10) / 1024;
        let sep = if decimal_comma { ',' } else { '.' };
        return format!("{}{sep}{} KB", tenths / 10, tenths % 10);
    }
    let tenths = (size * 10) / (1024 * 1024);
    let sep = if decimal_comma { ',' } else { '.' };
    format!("{}{sep}{} MB", tenths / 10, tenths % 10)
}
