//! Pure domain rules, code format, limits, and state definitions for customer referrals.

use super::COUPON_CODE_ALPHABET;

pub const REFERRAL_CODE_LEN: usize = 10;
pub const MAX_REFERRAL_POINTS: i64 = 10_000;
pub const MAX_REFERRAL_MIN_ORDER_CENTAVOS: i64 = 100_000_000;
pub const MIN_MONTHLY_REFERRAL_LIMIT: i64 = 1;
pub const MAX_MONTHLY_REFERRAL_LIMIT: i64 = 100;
pub const DEFAULT_MONTHLY_REFERRAL_LIMIT: i64 = 5;

pub const REFERRAL_BONUS_REASON: &str = "referral_bonus";
pub const REFERRAL_BONUS_REVERSAL_REASON: &str = "referral_bonus_reversal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferralState {
    Pending,
    Rewarded,
    ReferredOnly,
    /// Only the referrer had points in the rules, and could not receive them.
    Unrewarded,
    BelowMinimum,
    NotFirst,
    Reversed,
    Cancelled,
}

impl ReferralState {
    pub const ALL: [Self; 8] = [
        Self::Pending,
        Self::Rewarded,
        Self::ReferredOnly,
        Self::Unrewarded,
        Self::BelowMinimum,
        Self::NotFirst,
        Self::Reversed,
        Self::Cancelled,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Rewarded => "rewarded",
            Self::ReferredOnly => "referred_only",
            Self::Unrewarded => "unrewarded",
            Self::BelowMinimum => "below_minimum",
            Self::NotFirst => "not_first",
            Self::Reversed => "reversed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == raw)
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Pending => "loyalty.referral.state.pending",
            Self::Rewarded => "loyalty.referral.state.rewarded",
            Self::ReferredOnly => "loyalty.referral.state.referred_only",
            Self::Unrewarded => "loyalty.referral.state.unrewarded",
            Self::BelowMinimum => "loyalty.referral.state.below_minimum",
            Self::NotFirst => "loyalty.referral.state.not_first",
            Self::Reversed => "loyalty.referral.state.reversed",
            Self::Cancelled => "loyalty.referral.state.cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReferralSettings {
    pub referrer_points: i64,
    pub referred_points: i64,
    pub min_order_centavos: i64,
    pub monthly_limit: i64,
}

impl Default for ReferralSettings {
    fn default() -> Self {
        Self {
            referrer_points: 0,
            referred_points: 0,
            min_order_centavos: 0,
            monthly_limit: DEFAULT_MONTHLY_REFERRAL_LIMIT,
        }
    }
}

impl ReferralSettings {
    pub const fn is_enabled(self) -> bool {
        self.referrer_points > 0 || self.referred_points > 0
    }
}

pub fn validate_referral_settings(
    referrer_points: i64,
    referred_points: i64,
    min_order_centavos: i64,
    monthly_limit: i64,
) -> Result<ReferralSettings, &'static str> {
    if !(0..=MAX_REFERRAL_POINTS).contains(&referrer_points)
        || !(0..=MAX_REFERRAL_POINTS).contains(&referred_points)
        || !(0..=MAX_REFERRAL_MIN_ORDER_CENTAVOS).contains(&min_order_centavos)
        || !(MIN_MONTHLY_REFERRAL_LIMIT..=MAX_MONTHLY_REFERRAL_LIMIT).contains(&monthly_limit)
    {
        return Err("loyalty.error.invalid_referral");
    }
    Ok(ReferralSettings {
        referrer_points,
        referred_points,
        min_order_centavos,
        monthly_limit,
    })
}

/// Generates a 10-character code from `COUPON_CODE_ALPHABET` (32 symbols -> zero modulo bias).
pub fn generate_referral_code() -> Result<String, &'static str> {
    let mut buf = [0u8; REFERRAL_CODE_LEN];
    getrandom::fill(&mut buf).map_err(|_| "error.internal")?;
    Ok(buf
        .into_iter()
        .map(|b| COUPON_CODE_ALPHABET[usize::from(b) % COUPON_CODE_ALPHABET.len()] as char)
        .collect())
}

/// Normalizes a candidate referral code or rejects malformed inputs without hitting the database.
pub fn normalize_referral_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_uppercase();
    if trimmed.len() != REFERRAL_CODE_LEN
        || !trimmed.bytes().all(|b| COUPON_CODE_ALPHABET.contains(&b))
    {
        return None;
    }
    Some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_validates_referral_codes() {
        let code = generate_referral_code().unwrap();
        assert_eq!(code.len(), REFERRAL_CODE_LEN);
        assert_eq!(
            normalize_referral_code(&code.to_lowercase()).as_deref(),
            Some(code.as_str())
        );
        assert!(normalize_referral_code("SHORT").is_none());
        assert!(normalize_referral_code("ABCD2345").is_none()); // coupon length 8 != 10
        assert!(normalize_referral_code("ABCDEFGHIO").is_none()); // O/I excluded
        assert!(normalize_referral_code("ABCDEFGH01").is_none()); // 0/1 excluded
    }

    #[test]
    fn validates_referral_settings_and_states() {
        let off = validate_referral_settings(0, 0, 0, 5).unwrap();
        assert!(!off.is_enabled());
        let one_side = validate_referral_settings(0, 20, 3_000, 5).unwrap();
        assert!(one_side.is_enabled());
        assert!(validate_referral_settings(-1, 0, 0, 5).is_err());
        assert!(validate_referral_settings(10_001, 0, 0, 5).is_err());
        assert!(validate_referral_settings(10, 10, -1, 5).is_err());
        assert!(validate_referral_settings(10, 10, 0, 0).is_err());
        assert!(validate_referral_settings(10, 10, 0, 101).is_err());
        for state in ReferralState::ALL {
            assert_eq!(ReferralState::parse(state.as_str()), Some(state));
        }
    }
}
