//! Pure domain types and invariants for QR Fleet (Phase 7).

pub mod dispatch;
pub mod location;

use crate::infrastructure::security::{constant_time_eq, sha256_hex};

pub const MAX_PROOF_CODE_ATTEMPTS: i64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VehicleKind {
    Motorcycle,
    Bicycle,
    Car,
    OnFoot,
}

impl VehicleKind {
    pub const ALL: [Self; 4] = [Self::Motorcycle, Self::Bicycle, Self::Car, Self::OnFoot];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Motorcycle => "motorcycle",
            Self::Bicycle => "bicycle",
            Self::Car => "car",
            Self::OnFoot => "on_foot",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvailabilityStatus {
    Available,
    Paused,
    Offline,
}

impl AvailabilityStatus {
    pub const ALL: [Self; 3] = [Self::Available, Self::Paused, Self::Offline];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Paused => "paused",
            Self::Offline => "offline",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofMode {
    None,
    Code,
    Photo,
    Any,
}

impl ProofMode {
    pub const ALL: [Self; 4] = [Self::None, Self::Code, Self::Photo, Self::Any];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Code => "code",
            Self::Photo => "photo",
            Self::Any => "any",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == raw)
    }

    pub const fn requires_proof(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliverySource {
    Order,
    Manual,
    External,
}

impl DeliverySource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Order => "order",
            Self::Manual => "manual",
            Self::External => "external",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "order" => Some(Self::Order),
            "manual" => Some(Self::Manual),
            "external" => Some(Self::External),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncidentReason {
    CustomerAbsent,
    WrongAddress,
    Refused,
    Damaged,
    VehicleProblem,
    Other,
}

impl IncidentReason {
    pub const ALL: [Self; 6] = [
        Self::CustomerAbsent,
        Self::WrongAddress,
        Self::Refused,
        Self::Damaged,
        Self::VehicleProblem,
        Self::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CustomerAbsent => "customer_absent",
            Self::WrongAddress => "wrong_address",
            Self::Refused => "refused",
            Self::Damaged => "damaged",
            Self::VehicleProblem => "vehicle_problem",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayoutKind {
    DeliveryFee,
    Adjustment,
    Settlement,
    Reversal,
}

impl PayoutKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeliveryFee => "delivery_fee",
            Self::Adjustment => "adjustment",
            Self::Settlement => "settlement",
            Self::Reversal => "reversal",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "delivery_fee" => Some(Self::DeliveryFee),
            "adjustment" => Some(Self::Adjustment),
            "settlement" => Some(Self::Settlement),
            "reversal" => Some(Self::Reversal),
            _ => None,
        }
    }
}

pub fn hash_proof_code(delivery_id: &str, code: &str) -> String {
    sha256_hex(&format!("{delivery_id}:{}", code.trim()))
}

pub fn verify_proof_code(delivery_id: &str, stored_hash: &str, submitted: &str) -> bool {
    let candidate = hash_proof_code(delivery_id, submitted);
    constant_time_eq(stored_hash, &candidate)
}

pub fn generate_proof_code() -> Result<String, &'static str> {
    let mut buf = [0u8; 2];
    getrandom::fill(&mut buf).map_err(|_| "error.internal")?;
    let val = u16::from_be_bytes(buf) % 10_000;
    Ok(format!("{val:04}"))
}

pub fn validate_courier<'a>(
    display_name: &'a str,
    phone: &'a str,
    fee_centavos: i64,
) -> Result<(&'a str, &'a str, i64), &'static str> {
    let name = display_name.trim();
    let phone = phone.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err("fleet.error.invalid_courier");
    }
    if phone.chars().count() > 30 || !(0..=100_000).contains(&fee_centavos) {
        return Err("fleet.error.invalid_courier");
    }
    Ok((name, phone, fee_centavos))
}

pub fn validate_delivery<'a>(
    external_reference: &'a str,
    recipient_label: &'a str,
    dropoff_address: &'a str,
    notes: &'a str,
    collect_centavos: i64,
) -> Result<(&'a str, &'a str, &'a str, &'a str, i64), &'static str> {
    let ext = external_reference.trim();
    let rec = recipient_label.trim();
    let addr = dropoff_address.trim();
    let notes = notes.trim();
    if ext.chars().count() > 40 || rec.chars().count() > 40 {
        return Err("fleet.error.invalid_delivery");
    }
    if addr.is_empty() || addr.chars().count() > 240 {
        return Err("fleet.error.invalid_delivery");
    }
    if notes.chars().count() > 240 || !(0..=50_000_000).contains(&collect_centavos) {
        return Err("fleet.error.invalid_delivery");
    }
    Ok((ext, rec, addr, notes, collect_centavos))
}

pub fn payout_balance(entries: &[i64]) -> i64 {
    entries.iter().copied().fold(0i64, i64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_code_hashes_and_verifies_in_constant_time() {
        let h = hash_proof_code("del-1", "4821");
        assert!(verify_proof_code("del-1", &h, "4821"));
        assert!(verify_proof_code("del-1", &h, " 4821 "));
        assert!(!verify_proof_code("del-1", &h, "4822"));
        assert!(!verify_proof_code("del-2", &h, "4821"));
        let code = generate_proof_code().unwrap();
        assert_eq!(code.len(), 4);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn payout_balance_sums_signed_integer_centavos() {
        assert_eq!(payout_balance(&[800, 800, 200, -1000, -200]), 600);
        assert_eq!(payout_balance(&[]), 0);
    }

    #[test]
    fn validates_courier_and_delivery_bounds() {
        assert!(validate_courier("Carlos", "11999990000", 800).is_ok());
        assert!(validate_courier("", "", 800).is_err());
        assert!(validate_courier("Carlos", "", -1).is_err());
        assert!(validate_delivery("IFOOD-1", "Ana", "Rua A, 10", "", 0).is_ok());
        assert!(validate_delivery("", "", "", "", 0).is_err());
    }
}
