use serde::{Deserialize, Serialize};

use crate::domain::commerce::pricing::OrderTotal;
use crate::domain::delivery::coupon_rules::ScheduleCondition;
use crate::domain::delivery::schedule::ScheduleSlot;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StorefrontHalfInput {
    pub product_id: String,
    #[serde(default)]
    pub variation_id: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StorefrontOptionInput {
    pub option_id: String,
    pub quantity: i64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StorefrontLineInput {
    pub product_id: String,
    pub variation_id: Option<String>,
    pub quantity: i64,
    #[serde(default)]
    pub options: Vec<StorefrontOptionInput>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub half: Option<StorefrontHalfInput>,
}

#[derive(Debug, Deserialize)]
pub struct StorefrontQuoteInput {
    pub catalog_version: i64,
    pub fulfillment: String,
    pub zone_id: Option<String>,
    pub coupon_code: Option<String>,
    pub lines: Vec<StorefrontLineInput>,
    #[serde(default)]
    pub scheduled_for: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StorefrontSlotsResponse {
    pub time_zone: String,
    pub today: String,
    pub open_now: bool,
    pub scheduling_enabled: bool,
    pub slots: Vec<ScheduleSlot>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StorefrontCustomerInput {
    pub name: String,
    pub phone: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StorefrontAddressInput {
    pub street: String,
    pub number: String,
    #[serde(default)]
    pub complement: String,
    pub neighborhood_zone_id: Option<String>,
    pub city: String,
    pub uf: String,
    pub cep: Option<String>,
    #[serde(default)]
    pub reference: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StorefrontPaymentInput {
    pub method: String,
    pub change_for_centavos: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StorefrontExpectedTotals {
    pub items_subtotal_centavos: i64,
    pub discount_centavos: i64,
    pub delivery_fee_centavos: i64,
    pub total_centavos: i64,
}

impl From<StorefrontExpectedTotals> for OrderTotal {
    fn from(total: StorefrontExpectedTotals) -> Self {
        Self {
            items_subtotal_centavos: total.items_subtotal_centavos,
            discount_centavos: total.discount_centavos,
            delivery_fee_centavos: total.delivery_fee_centavos,
            total_centavos: total.total_centavos,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StorefrontOrderInput {
    pub catalog_version: i64,
    pub fulfillment: String,
    pub zone_id: Option<String>,
    pub coupon_code: Option<String>,
    pub lines: Vec<StorefrontLineInput>,
    pub expected_total_centavos: i64,
    pub expected_totals: StorefrontExpectedTotals,
    pub customer: StorefrontCustomerInput,
    pub address: Option<StorefrontAddressInput>,
    pub payment: StorefrontPaymentInput,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loyalty_opt_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referral_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StorefrontQuoteLine {
    pub unit_price_centavos: Option<i64>,
    pub line_total_centavos: Option<i64>,
    pub available: bool,
}

#[derive(Debug, Serialize)]
pub struct StorefrontCouponResult {
    pub status: &'static str,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub free_delivery: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_order_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleCondition>,
}

impl StorefrontCouponResult {
    pub const fn applied() -> Self {
        Self {
            status: "applied",
            free_delivery: false,
            first_order_only: false,
            reason: None,
            schedule: None,
        }
    }

    pub const fn invalid() -> Self {
        Self {
            status: "invalid",
            free_delivery: false,
            first_order_only: false,
            reason: None,
            schedule: None,
        }
    }

    pub const fn schedule_invalid(schedule: ScheduleCondition) -> Self {
        Self {
            status: "invalid",
            free_delivery: false,
            first_order_only: false,
            reason: Some("schedule"),
            schedule: Some(schedule),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct StorefrontQuoteResponse {
    pub catalog_version: i64,
    pub lines: Vec<StorefrontQuoteLine>,
    pub items_subtotal_centavos: Option<i64>,
    pub discount_centavos: Option<i64>,
    pub delivery_fee_centavos: Option<i64>,
    pub total_centavos: Option<i64>,
    pub minimum_order_centavos: i64,
    pub coupon: Option<StorefrontCouponResult>,
    pub open_now: bool,
    pub eta_minutes: Option<[i64; 2]>,
    pub issues: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loyalty_program_active: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub referral_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referral_min_order_centavos: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scheduling_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<String>,
}

#[derive(Serialize)]
pub struct StorefrontOrderReceipt {
    pub order_id: String,
    pub tracking_path: String,
    pub cancel_token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pix_key_display: Option<String>,
}

pub enum StorefrontOrderOutcome {
    Placed(StorefrontOrderReceipt),
    Repriced(StorefrontQuoteResponse),
}

#[derive(Debug, Serialize)]
pub struct TrackingItemOption {
    pub group_name: String,
    pub group_name_en: String,
    pub group_name_es: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub unit_price_centavos: i64,
    pub quantity: i64,
}

#[derive(Debug, Serialize)]
pub struct TrackingItem {
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub variation_name: Option<String>,
    pub variation_name_en: Option<String>,
    pub variation_name_es: Option<String>,
    pub unit_price_centavos: i64,
    pub quantity: i64,
    pub line_total_centavos: i64,
    pub options: Vec<TrackingItemOption>,
}

#[derive(Debug, Serialize)]
pub struct TrackingPayment {
    pub method: String,
    pub state: String,
    pub amount_centavos: i64,
    pub change_for_centavos: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct TrackingTotals {
    pub items_subtotal_centavos: i64,
    pub discount_centavos: i64,
    pub delivery_fee_centavos: i64,
    pub total_centavos: i64,
}

#[derive(Debug, Serialize)]
pub struct TrackingCourierLocation {
    pub latitude_e6: i32,
    pub longitude_e6: i32,
    pub recorded_at_unix: i64,
}

#[derive(Debug, Serialize)]
pub struct TrackingCourier {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stops_before: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<TrackingCourierLocation>,
}

#[derive(Debug, Serialize)]
pub struct TrackingRatingView {
    pub stars: i64,
    pub comment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replied_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct StorefrontTrackingView {
    pub order_id: String,
    pub order_number: i64,
    pub channel: String,
    pub fulfillment: String,
    pub state: String,
    pub version: i64,
    pub can_cancel: bool,
    pub placed_at: String,
    pub accepted_at: Option<String>,
    pub promised_at: Option<String>,
    pub scheduled_for: Option<String>,
    pub scheduled_local: Option<String>,
    pub preparing_at: Option<String>,
    pub ready_at: Option<String>,
    pub completed_at: Option<String>,
    pub rejected_at: Option<String>,
    pub cancelled_at: Option<String>,
    pub reason_code: Option<String>,
    pub neighborhood_label: String,
    pub contact_whatsapp: String,
    pub totals: TrackingTotals,
    pub payment: Option<TrackingPayment>,
    pub items: Vec<TrackingItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_loyalty_points: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub courier: Option<TrackingCourier>,
    /// The store already completed the order, but a courier still has it. The page keeps
    /// refreshing and the customer cannot rate it yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delivery_in_progress: bool,
    pub server_now_unix: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_rate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<TrackingRatingView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_key: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_input_omits_false_loyalty_opt_in_to_preserve_fingerprint() {
        let base = StorefrontOrderInput {
            catalog_version: 1,
            fulfillment: "pickup".into(),
            zone_id: None,
            coupon_code: None,
            lines: Vec::new(),
            expected_total_centavos: 1000,
            expected_totals: StorefrontExpectedTotals {
                items_subtotal_centavos: 1000,
                discount_centavos: 0,
                delivery_fee_centavos: 0,
                total_centavos: 1000,
            },
            customer: StorefrontCustomerInput {
                name: "Ana".into(),
                phone: "+5511999990000".into(),
            },
            address: None,
            payment: StorefrontPaymentInput {
                method: "cash".into(),
                change_for_centavos: None,
            },
            note: None,
            website: None,
            loyalty_opt_in: false,
            referral_code: None,
            scheduled_for: None,
        };
        let without_opt_in = serde_json::to_value(&base).unwrap();
        assert!(without_opt_in.get("loyalty_opt_in").is_none());
        assert!(without_opt_in.get("referral_code").is_none());
        assert!(without_opt_in.get("scheduled_for").is_none());

        let with_opt_in = StorefrontOrderInput {
            loyalty_opt_in: true,
            referral_code: Some("ABCDEFGHJK".into()),
            ..base
        };
        let with_json = serde_json::to_value(&with_opt_in).unwrap();
        assert_eq!(with_json["loyalty_opt_in"], serde_json::json!(true));
        assert_eq!(with_json["referral_code"], serde_json::json!("ABCDEFGHJK"));
    }
}
