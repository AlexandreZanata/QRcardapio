use std::net::IpAddr;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use governor::clock::DefaultClock;
use governor::state::keyed::DashMapStateStore;
use governor::{Quota, RateLimiter};

use super::failure_limit::FailureLimiter;

pub type KeyedLimiter<K> = RateLimiter<K, DashMapStateStore<K>, DefaultClock>;

/// Bounded per-IP, per-account, and per-phone GCRA rate limiters for abuse-sensitive endpoints.
#[derive(Clone)]
pub struct AppRateLimiters {
    pub mcp_oauth_ip: Arc<KeyedLimiter<IpAddr>>,
    pub mcp_establishment: Arc<KeyedLimiter<String>>,
    pub google_ip: Arc<KeyedLimiter<IpAddr>>,
    pub login_ip: Arc<KeyedLimiter<IpAddr>>,
    pub register_ip: Arc<KeyedLimiter<IpAddr>>,
    pub reset_ip: Arc<KeyedLimiter<IpAddr>>,
    pub upload_account: Arc<KeyedLimiter<String>>,
    pub analytics_account: Arc<KeyedLimiter<String>>,
    pub ocr_account: Arc<KeyedLimiter<String>>,
    pub billing_establishment: Arc<KeyedLimiter<String>>,
    pub tool_qr_ip: Arc<KeyedLimiter<IpAddr>>,
    pub affiliate_click_ip: Arc<KeyedLimiter<IpAddr>>,
    pub delivery_quote_ip: Arc<KeyedLimiter<IpAddr>>,
    pub loyalty_coupon_guess_est: Arc<FailureLimiter<String>>,
    pub delivery_order_ip: Arc<KeyedLimiter<IpAddr>>,
    pub delivery_order_phone: Arc<KeyedLimiter<String>>,
    pub delivery_track_ip: Arc<KeyedLimiter<IpAddr>>,
    pub delivery_cancel_ip: Arc<KeyedLimiter<IpAddr>>,
    pub delivery_rating_ip: Arc<KeyedLimiter<IpAddr>>,
    pub delivery_notify_ip: Arc<KeyedLimiter<IpAddr>>,
    pub loyalty_card_ip: Arc<KeyedLimiter<IpAddr>>,
    pub loyalty_card_redeem_ip: Arc<KeyedLimiter<IpAddr>>,
    /// Keyed by verified hostname; every other name shares the empty key.
    pub custom_domain_ask_host: Arc<KeyedLimiter<String>>,
    pub custom_domain_verify_est: Arc<KeyedLimiter<String>>,
    pub courier_location_account: Arc<KeyedLimiter<String>>,
    pub unit_changes_account: Arc<KeyedLimiter<String>>,
    pub pos_sale_est: Arc<KeyedLimiter<String>>,
    pub pos_sale_account: Arc<KeyedLimiter<String>>,
    pub pos_movement_est: Arc<KeyedLimiter<String>>,
    pub pos_movement_account: Arc<KeyedLimiter<String>>,
    pub pos_approval_account: Arc<KeyedLimiter<String>>,
    pub pos_pin_account: Arc<KeyedLimiter<String>>,
    pub connect_auth_failure_ip: Arc<FailureLimiter>,
    pub connect_credential: Arc<KeyedLimiter<String>>,
    pub connect_establishment: Arc<KeyedLimiter<String>>,
    pub connect_publish_est: Arc<KeyedLimiter<String>>,
    /// Log rows for refused calls that spend no other limit, per credential.
    pub connect_refusal_log: Arc<KeyedLimiter<String>>,
    pub kitchen_pair_ip: Arc<KeyedLimiter<IpAddr>>,
    pub team_invite_create_est: Arc<KeyedLimiter<String>>,
    pub team_invite_accept_ip: Arc<KeyedLimiter<IpAddr>>,
}

impl Default for AppRateLimiters {
    fn default() -> Self {
        Self::new()
    }
}

impl AppRateLimiters {
    pub fn new() -> Self {
        let phone_quota = Quota::with_period(Duration::from_secs(200))
            .expect("non-zero")
            .allow_burst(NonZeroU32::new(3).expect("non-zero"));
        Self {
            mcp_oauth_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(120).expect("non-zero"),
            ))),
            mcp_establishment: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(120).expect("non-zero"),
            ))),
            google_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(12).expect("non-zero"),
            ))),
            login_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            register_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(5).expect("non-zero"),
            ))),
            reset_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(5).expect("non-zero"),
            ))),
            upload_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(20).expect("non-zero"),
            ))),
            analytics_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            ocr_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            billing_establishment: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(6).expect("non-zero"),
            ))),
            tool_qr_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(60).expect("non-zero"),
            ))),
            affiliate_click_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(60).expect("non-zero"),
            ))),
            delivery_quote_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(60).expect("non-zero"),
            ))),
            loyalty_coupon_guess_est: Arc::new(FailureLimiter::new(300, Duration::from_secs(60))),
            delivery_order_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(5).expect("non-zero"),
            ))),
            delivery_order_phone: Arc::new(RateLimiter::dashmap(phone_quota)),
            delivery_track_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(120).expect("non-zero"),
            ))),
            delivery_cancel_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(5).expect("non-zero"),
            ))),
            delivery_rating_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            delivery_notify_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(20).expect("non-zero"),
            ))),
            loyalty_card_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(60).expect("non-zero"),
            ))),
            loyalty_card_redeem_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            custom_domain_ask_host: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(60).expect("non-zero"),
            ))),
            custom_domain_verify_est: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            courier_location_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(30).expect("non-zero"),
            ))),
            unit_changes_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            pos_sale_est: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(120).expect("non-zero"),
            ))),
            pos_sale_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(60).expect("non-zero"),
            ))),
            pos_movement_est: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(60).expect("non-zero"),
            ))),
            pos_movement_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(30).expect("non-zero"),
            ))),
            pos_approval_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(5).expect("non-zero"),
            ))),
            pos_pin_account: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(20).expect("non-zero"),
            ))),
            connect_auth_failure_ip: Arc::new(FailureLimiter::new(30, Duration::from_secs(60))),
            connect_credential: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(60).expect("non-zero"),
            ))),
            connect_establishment: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(120).expect("non-zero"),
            ))),
            connect_publish_est: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(6).expect("non-zero"),
            ))),
            connect_refusal_log: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(1).expect("non-zero"),
            ))),
            kitchen_pair_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            team_invite_create_est: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
            team_invite_accept_ip: Arc::new(RateLimiter::dashmap(Quota::per_minute(
                NonZeroU32::new(10).expect("non-zero"),
            ))),
        }
    }

    /// Reclaims stale limiter buckets so memory stays bounded on small VPS hosts.
    pub fn prune_stale(&self) {
        self.mcp_oauth_ip.retain_recent();
        self.mcp_oauth_ip.shrink_to_fit();
        self.mcp_establishment.retain_recent();
        self.mcp_establishment.shrink_to_fit();
        self.google_ip.retain_recent();
        self.google_ip.shrink_to_fit();
        self.login_ip.retain_recent();
        self.login_ip.shrink_to_fit();
        self.register_ip.retain_recent();
        self.register_ip.shrink_to_fit();
        self.reset_ip.retain_recent();
        self.reset_ip.shrink_to_fit();
        self.upload_account.retain_recent();
        self.upload_account.shrink_to_fit();
        self.analytics_account.retain_recent();
        self.analytics_account.shrink_to_fit();
        self.ocr_account.retain_recent();
        self.ocr_account.shrink_to_fit();
        self.billing_establishment.retain_recent();
        self.billing_establishment.shrink_to_fit();
        self.tool_qr_ip.retain_recent();
        self.tool_qr_ip.shrink_to_fit();
        self.affiliate_click_ip.retain_recent();
        self.affiliate_click_ip.shrink_to_fit();
        self.delivery_quote_ip.retain_recent();
        self.delivery_quote_ip.shrink_to_fit();
        self.loyalty_coupon_guess_est.prune_stale();
        self.delivery_order_ip.retain_recent();
        self.delivery_order_ip.shrink_to_fit();
        self.delivery_order_phone.retain_recent();
        self.delivery_order_phone.shrink_to_fit();
        self.delivery_track_ip.retain_recent();
        self.delivery_track_ip.shrink_to_fit();
        self.delivery_cancel_ip.retain_recent();
        self.delivery_cancel_ip.shrink_to_fit();
        self.delivery_rating_ip.retain_recent();
        self.delivery_rating_ip.shrink_to_fit();
        self.delivery_notify_ip.retain_recent();
        self.delivery_notify_ip.shrink_to_fit();
        self.loyalty_card_ip.retain_recent();
        self.loyalty_card_ip.shrink_to_fit();
        self.loyalty_card_redeem_ip.retain_recent();
        self.loyalty_card_redeem_ip.shrink_to_fit();
        self.custom_domain_ask_host.retain_recent();
        self.custom_domain_ask_host.shrink_to_fit();
        self.custom_domain_verify_est.retain_recent();
        self.custom_domain_verify_est.shrink_to_fit();
        self.courier_location_account.retain_recent();
        self.courier_location_account.shrink_to_fit();
        self.unit_changes_account.retain_recent();
        self.unit_changes_account.shrink_to_fit();
        self.pos_sale_est.retain_recent();
        self.pos_sale_est.shrink_to_fit();
        self.pos_sale_account.retain_recent();
        self.pos_sale_account.shrink_to_fit();
        self.pos_movement_est.retain_recent();
        self.pos_movement_est.shrink_to_fit();
        self.pos_movement_account.retain_recent();
        self.pos_movement_account.shrink_to_fit();
        self.pos_approval_account.retain_recent();
        self.pos_approval_account.shrink_to_fit();
        self.pos_pin_account.retain_recent();
        self.pos_pin_account.shrink_to_fit();
        self.connect_auth_failure_ip.prune_stale();
        self.connect_credential.retain_recent();
        self.connect_credential.shrink_to_fit();
        self.connect_establishment.retain_recent();
        self.connect_establishment.shrink_to_fit();
        self.connect_publish_est.retain_recent();
        self.connect_publish_est.shrink_to_fit();
        self.connect_refusal_log.retain_recent();
        self.connect_refusal_log.shrink_to_fit();
        self.kitchen_pair_ip.retain_recent();
        self.kitchen_pair_ip.shrink_to_fit();
        self.team_invite_create_est.retain_recent();
        self.team_invite_create_est.shrink_to_fit();
        self.team_invite_accept_ip.retain_recent();
        self.team_invite_accept_ip.shrink_to_fit();
    }
}
