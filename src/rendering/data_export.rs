use askama::Template;

use super::PageMeta;

pub struct DataExportJobView {
    pub id: String,
    pub requested_at_display: String,
    pub requested_by_display: String,
    pub state: String,
    pub state_key: &'static str,
    pub size_display: String,
    pub ready_until_text: Option<String>,
    pub can_download: bool,
    pub is_active: bool,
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
    pub has_active_job: bool,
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
