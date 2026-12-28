use askama::Template;

use super::PageMeta;

pub struct RatingStarBarView {
    pub stars: i64,
    pub count: i64,
    pub percent: i64,
}

pub struct RatingItemView {
    pub order_id: String,
    pub order_number: i64,
    pub business_date: String,
    pub business_date_label: String,
    pub stars: i64,
    pub stars_display: String,
    pub comment: String,
    pub reply: String,
    pub has_reply: bool,
    pub replied_at_label: Option<String>,
    pub is_hidden: bool,
    pub created_at_label: String,
}

#[derive(Template)]
#[template(path = "dashboard/delivery/ratings.html")]
pub struct DeliveryRatingsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub csrf_token: String,
    pub is_admin: bool,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub active_nav: &'static str,
    pub filter: &'static str,
    pub avg_30_display: String,
    pub count_30: i64,
    pub avg_90_display: String,
    pub count_90: i64,
    pub low_unanswered_count: i64,
    pub show_average: bool,
    pub can_edit_settings: bool,
    pub distribution: Vec<RatingStarBarView>,
    pub ratings: Vec<RatingItemView>,
}
