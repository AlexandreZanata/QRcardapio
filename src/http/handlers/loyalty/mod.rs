pub mod board;
pub mod card;
pub mod card_links;
pub mod program;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn;
use axum::routing::{get, post};

use crate::app::AppState;
use crate::http::middleware::security_headers::no_store;

pub fn router() -> Router<AppState> {
    let dashboard = Router::new()
        .route("/dashboard/loyalty", get(board::board_page))
        .route(
            "/dashboard/loyalty/wallets",
            post(board::enroll_wallet_submit),
        )
        .route("/dashboard/loyalty/wallets/{id}", get(board::wallet_page))
        .route(
            "/dashboard/loyalty/wallets/{id}/card-link",
            post(card_links::create_card_link_submit),
        )
        .route(
            "/dashboard/loyalty/wallets/{id}/card-link/revoke",
            post(card_links::revoke_card_link_submit),
        )
        .route(
            "/dashboard/loyalty/entries",
            post(board::manual_entry_submit),
        )
        .route("/dashboard/loyalty/redemptions", post(board::redeem_submit))
        .route(
            "/dashboard/loyalty/redemptions/{id}/fulfill",
            post(board::fulfill_redemption_submit),
        )
        .route(
            "/dashboard/loyalty/redemptions/{id}/void",
            post(board::void_redemption_submit),
        )
        .route("/dashboard/loyalty/export", get(board::export_csv))
        .route(
            "/dashboard/loyalty/program",
            get(program::program_page).post(program::save_program_submit),
        )
        .route(
            "/dashboard/loyalty/rewards",
            post(program::create_reward_submit),
        )
        .route(
            "/dashboard/loyalty/rewards/{id}/toggle",
            post(program::toggle_reward_submit),
        )
        .route(
            "/dashboard/loyalty/campaigns",
            post(program::create_campaign_submit),
        )
        .route(
            "/dashboard/loyalty/campaigns/{id}/toggle",
            post(program::toggle_campaign_submit),
        )
        .layer(from_fn(no_store));

    let public_card = Router::new()
        .route("/f/{token}", get(card::card_page))
        .route("/f/{token}/theme.css", get(card::card_theme_css))
        .route(
            "/f/{token}/redeem",
            get(card::redeem_get_redirect).post(card::redeem_submit),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(from_fn(card::card_headers));

    dashboard.merge(public_card)
}
