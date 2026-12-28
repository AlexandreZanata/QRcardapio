//! Pure domain types, integer math, FEFO allocation and code verification for QR Loyalty (Phase 8).

use aws_lc_rs::hmac;
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc, Weekday};

use crate::infrastructure::security::{constant_time_eq, sha256_hex};

pub mod growth;
pub mod referral;

pub const MAX_REASON_LEN: usize = 140;
pub const MAX_MANUAL_ENTRY_POINTS: i64 = 10_000;
pub const MAX_POINTS_PER_REAL: i64 = 1_000;
pub const MAX_EXPIRATION_DAYS: i64 = 3_650;
pub const MAX_DAILY_MANUAL_CAP: i64 = 100_000;
pub const DEFAULT_EXPIRATION_DAYS: i64 = 180;
pub const DEFAULT_DAILY_MANUAL_CAP: i64 = 10_000;
pub const DEFAULT_TIMEZONE: &str = "America/Sao_Paulo";
pub const COUPON_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const COUPON_CODE_LEN: usize = 8;
pub const MAX_CARD_REDEMPTIONS_PER_DAY: i64 = 5;
pub const CARD_TOKEN_LEN: usize = 43;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramStatus {
    Active,
    Paused,
}

impl ProgramStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    ManualCredit,
    OrderCredit,
    ManualDebit,
    Redemption,
    Reversal,
    Expiration,
    Forfeiture,
}

impl EntryKind {
    pub const ALL: [Self; 7] = [
        Self::ManualCredit,
        Self::OrderCredit,
        Self::ManualDebit,
        Self::Redemption,
        Self::Reversal,
        Self::Expiration,
        Self::Forfeiture,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ManualCredit => "manual_credit",
            Self::OrderCredit => "order_credit",
            Self::ManualDebit => "manual_debit",
            Self::Redemption => "redemption",
            Self::Reversal => "reversal",
            Self::Expiration => "expiration",
            Self::Forfeiture => "forfeiture",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == raw)
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::ManualCredit => "loyalty.kind.manual_credit",
            Self::OrderCredit => "loyalty.kind.order_credit",
            Self::ManualDebit => "loyalty.kind.manual_debit",
            Self::Redemption => "loyalty.kind.redemption",
            Self::Reversal => "loyalty.kind.reversal",
            Self::Expiration => "loyalty.kind.expiration",
            Self::Forfeiture => "loyalty.kind.forfeiture",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewardKind {
    Product,
    Coupon,
    Custom,
}

impl RewardKind {
    pub const ALL: [Self; 3] = [Self::Product, Self::Coupon, Self::Custom];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Product => "product",
            Self::Coupon => "coupon",
            Self::Custom => "custom",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CampaignKind {
    Multiplier,
    FixedBonus,
}

impl CampaignKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Multiplier => "multiplier",
            Self::FixedBonus => "fixed_bonus",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "multiplier" => Some(Self::Multiplier),
            "fixed_bonus" => Some(Self::FixedBonus),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CampaignBoost {
    pub kind: CampaignKind,
    pub multiplier_bps: Option<i64>,
    pub bonus_points: Option<i64>,
}

/// Validates integer program rules without floating point.
pub fn validate_program_rules(
    points_per_real: i64,
    min_eligible_centavos: i64,
    expiration_days: i64,
    daily_manual_cap_points: i64,
) -> Result<(), &'static str> {
    if !(0..=MAX_POINTS_PER_REAL).contains(&points_per_real) {
        return Err("loyalty.error.invalid_program");
    }
    if !(0..=10_000_000).contains(&min_eligible_centavos) {
        return Err("loyalty.error.invalid_program");
    }
    if !(1..=MAX_EXPIRATION_DAYS).contains(&expiration_days) {
        return Err("loyalty.error.invalid_program");
    }
    if !(1..=MAX_DAILY_MANUAL_CAP).contains(&daily_manual_cap_points) {
        return Err("loyalty.error.invalid_program");
    }
    Ok(())
}

pub fn validate_manual_points(points: i64) -> Result<(), &'static str> {
    if !(1..=MAX_MANUAL_ENTRY_POINTS).contains(&points) {
        return Err("loyalty.error.invalid_points");
    }
    Ok(())
}

pub fn validate_reason(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_REASON_LEN {
        return Err("loyalty.error.reason_required");
    }
    Ok(trimmed.to_owned())
}

/// Computes integer earned points using floor division:
/// `base = floor(eligible_centavos * points_per_real / 100)`,
/// then optional campaign multiplier (`floor(base * multiplier_bps / 10000)`) or `+ bonus_points`.
pub fn compute_earned_points(
    eligible_centavos: i64,
    points_per_real: i64,
    min_eligible_centavos: i64,
    campaign: Option<CampaignBoost>,
) -> i64 {
    if eligible_centavos <= 0 || eligible_centavos < min_eligible_centavos || points_per_real <= 0 {
        return 0;
    }
    let base = (i128::from(eligible_centavos) * i128::from(points_per_real)) / 100;
    let boosted = match campaign {
        Some(CampaignBoost {
            kind: CampaignKind::Multiplier,
            multiplier_bps: Some(bps),
            ..
        }) if bps >= 10_000 => (base * i128::from(bps)) / 10_000,
        Some(CampaignBoost {
            kind: CampaignKind::FixedBonus,
            bonus_points: Some(bonus),
            ..
        }) if bonus > 0 => base + i128::from(bonus),
        _ => base,
    };
    boosted.clamp(0, i128::from(i64::MAX)) as i64
}

pub struct RefundReversalInput {
    pub original_eligible_centavos: i64,
    pub cumulative_refunded_centavos: i64,
    pub credited_points: i64,
    pub already_reversed: i64,
    pub already_expired: i64,
    pub points_per_real: i64,
    pub min_eligible_centavos: i64,
    pub campaign: Option<CampaignBoost>,
}

/// Computes how many points to reverse on a refund so remaining credit matches `eligible - cumulative_refunded`.
/// Never reverses more than `credited - already_reversed - already_expired`.
pub fn compute_refund_reversal(input: RefundReversalInput) -> i64 {
    let remaining_eligible =
        (input.original_eligible_centavos - input.cumulative_refunded_centavos).max(0);
    let should_remain = compute_earned_points(
        remaining_eligible,
        input.points_per_real,
        input.min_eligible_centavos,
        input.campaign,
    );
    let max_reversible =
        (input.credited_points - input.already_reversed - input.already_expired).max(0);
    let target =
        (input.credited_points - input.already_reversed - input.already_expired - should_remain)
            .max(0);
    target.min(max_reversible)
}

/// Returns the local calendar date for an establishment timezone.
/// `America/Sao_Paulo` uses UTC-3 (Brazil abolished DST in 2019); other zones fall back to UTC.
pub fn local_date_for_tz(at: DateTime<Utc>, timezone: &str) -> NaiveDate {
    let shifted = match timezone {
        "America/Sao_Paulo" => at - Duration::hours(3),
        _ => at,
    };
    shifted.date_naive()
}

pub fn weekday_bit(date: NaiveDate) -> i64 {
    match date.weekday() {
        Weekday::Mon => 1 << 0,
        Weekday::Tue => 1 << 1,
        Weekday::Wed => 1 << 2,
        Weekday::Thu => 1 << 3,
        Weekday::Fri => 1 << 4,
        Weekday::Sat => 1 << 5,
        Weekday::Sun => 1 << 6,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCreditLot {
    pub entry_id: String,
    pub expires_on: NaiveDate,
    pub seq: i64,
    pub remaining_points: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotAllocationPlan {
    pub credit_entry_id: String,
    pub points: i64,
}

/// Plans deterministic First-Expiring-First-Out (FEFO) lot consumption, ties broken by `seq`.
pub fn allocate_fefo(lots: &[OpenCreditLot], amount: i64) -> Vec<LotAllocationPlan> {
    if amount <= 0 {
        return Vec::new();
    }
    let mut sorted: Vec<&OpenCreditLot> = lots.iter().filter(|l| l.remaining_points > 0).collect();
    sorted.sort_by_key(|l| (l.expires_on, l.seq));
    let mut left = amount;
    let mut plan = Vec::new();
    for lot in sorted {
        if left <= 0 {
            break;
        }
        let take = lot.remaining_points.min(left);
        if take > 0 {
            plan.push(LotAllocationPlan {
                credit_entry_id: lot.entry_id.clone(),
                points: take,
            });
            left -= take;
        }
    }
    plan
}

pub fn generate_coupon_code() -> Result<String, &'static str> {
    let mut buf = [0u8; COUPON_CODE_LEN];
    getrandom::fill(&mut buf).map_err(|_| "error.internal")?;
    Ok(buf
        .into_iter()
        .map(|b| COUPON_CODE_ALPHABET[usize::from(b) % COUPON_CODE_ALPHABET.len()] as char)
        .collect())
}

/// Deterministically derives a consumer-card coupon code from the one-time `form_key` and
/// `redemption_id` so an idempotent replay can return the same code while it stays unused.
/// Because `COUPON_CODE_ALPHABET.len() == 32`, reducing each byte modulo 32 has zero bias.
pub fn derive_card_coupon_code(form_key: &str, redemption_id: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, form_key.as_bytes());
    let msg = format!("qr-loyalty-card-coupon:v1:{redemption_id}");
    let tag = hmac::sign(&key, msg.as_bytes());
    tag.as_ref()
        .iter()
        .take(COUPON_CODE_LEN)
        .map(|b| COUPON_CODE_ALPHABET[usize::from(*b) % COUPON_CODE_ALPHABET.len()] as char)
        .collect()
}

/// Returns true when a trimmed code matches the 8-character loyalty coupon alphabet.
/// Delivery refuses creating manual coupons in this format so the two spaces never collide.
pub fn is_loyalty_coupon_code_format(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() == COUPON_CODE_LEN
        && trimmed
            .bytes()
            .all(|b| COUPON_CODE_ALPHABET.contains(&b.to_ascii_uppercase()))
}

/// Validates a 32-byte URL-safe base64 card link token without hitting SQLite.
pub fn is_valid_card_token(raw: &str) -> bool {
    raw.len() == CARD_TOKEN_LEN
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Resolves the checkout discount for a coupon reward or snapshot.
/// Fixed centavos apply first when positive; otherwise basis points in `1..=10000`.
pub fn coupon_discount_from_values(
    coupon_value_centavos: Option<i64>,
    coupon_value_bps: Option<i64>,
) -> Option<crate::domain::commerce::discount::Discount> {
    match (coupon_value_centavos, coupon_value_bps) {
        (Some(amount), None) if amount > 0 => Some(
            crate::domain::commerce::discount::Discount::FixedCentavos(amount),
        ),
        (None, Some(bps)) if (1..=10_000).contains(&bps) => Some(
            crate::domain::commerce::discount::Discount::BasisPoints(bps),
        ),
        _ => None,
    }
}

pub fn hash_coupon_code(establishment_id: &str, code: &str) -> String {
    let normalized = code.trim().to_ascii_uppercase();
    sha256_hex(&format!("qr-loyalty:{establishment_id}:{normalized}"))
}

pub fn verify_coupon_code(establishment_id: &str, candidate: &str, stored_hash: &str) -> bool {
    let hashed = hash_coupon_code(establishment_id, candidate);
    constant_time_eq(stored_hash, &hashed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earn_rule_and_campaign_use_integer_floor_math() {
        assert_eq!(compute_earned_points(5_099, 1, 0, None), 50);
        assert_eq!(compute_earned_points(500, 2, 1_000, None), 0);
        let mult = CampaignBoost {
            kind: CampaignKind::Multiplier,
            multiplier_bps: Some(15_000),
            bonus_points: None,
        };
        assert_eq!(compute_earned_points(5_099, 1, 0, Some(mult)), 75);
        let bonus = CampaignBoost {
            kind: CampaignKind::FixedBonus,
            multiplier_bps: None,
            bonus_points: Some(25),
        };
        assert_eq!(compute_earned_points(5_099, 1, 0, Some(bonus)), 75);
    }

    #[test]
    fn refund_reversal_never_over_reverses_after_expiration() {
        // Order R$ 100,00 -> 100 pts, 50% refunded -> should remain 50, reverse 50.
        assert_eq!(
            compute_refund_reversal(RefundReversalInput {
                original_eligible_centavos: 10_000,
                cumulative_refunded_centavos: 5_000,
                credited_points: 100,
                already_reversed: 0,
                already_expired: 0,
                points_per_real: 1,
                min_eligible_centavos: 0,
                campaign: None,
            }),
            50
        );
        // Full refund when 40 pts already expired -> reverses at most 60.
        assert_eq!(
            compute_refund_reversal(RefundReversalInput {
                original_eligible_centavos: 10_000,
                cumulative_refunded_centavos: 10_000,
                credited_points: 100,
                already_reversed: 0,
                already_expired: 40,
                points_per_real: 1,
                min_eligible_centavos: 0,
                campaign: None,
            }),
            60
        );
        // Already reversed 50 and another partial refund bringing total to 50% -> 0 more.
        assert_eq!(
            compute_refund_reversal(RefundReversalInput {
                original_eligible_centavos: 10_000,
                cumulative_refunded_centavos: 5_000,
                credited_points: 100,
                already_reversed: 50,
                already_expired: 0,
                points_per_real: 1,
                min_eligible_centavos: 0,
                campaign: None,
            }),
            0
        );
    }

    #[test]
    fn fefo_consumes_earliest_expiry_then_seq() {
        let lots = vec![
            OpenCreditLot {
                entry_id: "later".into(),
                expires_on: NaiveDate::from_ymd_opt(2027, 6, 1).unwrap(),
                seq: 1,
                remaining_points: 50,
            },
            OpenCreditLot {
                entry_id: "soon_2".into(),
                expires_on: NaiveDate::from_ymd_opt(2027, 1, 10).unwrap(),
                seq: 3,
                remaining_points: 30,
            },
            OpenCreditLot {
                entry_id: "soon_1".into(),
                expires_on: NaiveDate::from_ymd_opt(2027, 1, 10).unwrap(),
                seq: 2,
                remaining_points: 20,
            },
        ];
        let plan = allocate_fefo(&lots, 40);
        assert_eq!(
            plan,
            vec![
                LotAllocationPlan {
                    credit_entry_id: "soon_1".into(),
                    points: 20
                },
                LotAllocationPlan {
                    credit_entry_id: "soon_2".into(),
                    points: 20
                },
            ]
        );
    }

    #[test]
    fn coupon_code_hashes_and_verifies_in_constant_time() {
        let code = generate_coupon_code().unwrap();
        assert_eq!(code.len(), 8);
        let h = hash_coupon_code("est-1", &code);
        assert!(verify_coupon_code("est-1", &code.to_lowercase(), &h));
        assert!(!verify_coupon_code("est-2", &code, &h));
        assert!(is_loyalty_coupon_code_format(&code));
        assert!(is_loyalty_coupon_code_format(&code.to_lowercase()));
        assert!(!is_loyalty_coupon_code_format("BEM10"));
        assert!(!is_loyalty_coupon_code_format("ABCD01IO")); // 0, 1, I, O excluded
        assert!(!is_loyalty_coupon_code_format("CAPACIDADE"));
    }

    #[test]
    fn card_token_and_coupon_discount_validation() {
        let valid = "a".repeat(CARD_TOKEN_LEN);
        assert!(is_valid_card_token(&valid));
        assert!(!is_valid_card_token("short"));
        assert!(!is_valid_card_token(&format!("{}!", "a".repeat(42))));
        assert_eq!(
            coupon_discount_from_values(Some(1_000), None),
            Some(crate::domain::commerce::discount::Discount::FixedCentavos(
                1_000
            ))
        );
        assert_eq!(
            coupon_discount_from_values(None, Some(1_500)),
            Some(crate::domain::commerce::discount::Discount::BasisPoints(
                1_500
            ))
        );
        assert_eq!(coupon_discount_from_values(None, None), None);
        assert_eq!(coupon_discount_from_values(Some(500), Some(1_000)), None);
        assert_eq!(coupon_discount_from_values(Some(0), None), None);
        assert_eq!(coupon_discount_from_values(None, Some(10_001)), None);

        let derived_a = derive_card_coupon_code("form-key-1234567890", "red-1");
        let derived_b = derive_card_coupon_code("form-key-1234567890", "red-1");
        let derived_c = derive_card_coupon_code("form-key-1234567890", "red-2");
        let derived_d = derive_card_coupon_code("other-key-1234567890", "red-1");
        assert_eq!(derived_a, derived_b);
        assert_ne!(derived_a, derived_c);
        assert_ne!(derived_a, derived_d);
        assert!(is_loyalty_coupon_code_format(&derived_a));
    }
}
