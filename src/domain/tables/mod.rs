//! QR Tables pure domain types, rotating join codes, opaque tokens, split & transfer math.

pub mod split;
pub mod transfer;

use chrono::{DateTime, NaiveDate, Utc};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::domain::commerce::state_machine::TableSessionState;

/// Unambiguous uppercase alphanumeric alphabet (no 0/O/1/I/L).
pub(crate) const JOIN_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
pub const JOIN_CODE_LEN: usize = 6;
pub const JOIN_LOCKOUT_THRESHOLD: i64 = 5;
pub const JOIN_LOCKOUT_MINUTES: i64 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSettings {
    pub establishment_id: String,
    pub accept_cash: bool,
    pub accept_card_terminal: bool,
    pub accept_pix: bool,
    pub service_fee_bps: i64,
    pub updated_at: String,
}

impl TableSettings {
    pub fn default_for(establishment_id: &str) -> Self {
        Self {
            establishment_id: establishment_id.to_owned(),
            accept_cash: true,
            accept_card_terminal: true,
            accept_pix: true,
            service_fee_bps: 0,
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRecord {
    pub id: String,
    pub establishment_id: String,
    pub label: String,
    pub area: String,
    pub capacity: i64,
    pub position: i64,
    pub is_active: bool,
    pub qr_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSession {
    pub id: String,
    pub establishment_id: String,
    pub table_id: String,
    pub state: TableSessionState,
    pub version: i64,
    pub business_date: NaiveDate,
    pub opened_by_account_id: String,
    pub opened_at: DateTime<Utc>,
    pub bill_requested_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub closed_by_account_id: Option<String>,
    pub close_override_reason: Option<String>,
    pub voided_at: Option<DateTime<Utc>>,
    pub void_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaiterCallKind {
    Call,
    Help,
    Bill,
}

impl WaiterCallKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Help => "help",
            Self::Bill => "bill",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "call" => Some(Self::Call),
            "help" => Some(Self::Help),
            "bill" => Some(Self::Bill),
            _ => None,
        }
    }
}

/// Validates and trims a table or tab label.
pub fn validate_label(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > 40 {
        return Err("error.tables_invalid_label");
    }
    Ok(trimmed.to_owned())
}

/// Generates a CSPRNG opaque table QR token (32 hex chars = 128 bits of entropy).
pub fn generate_opaque_token() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "error.internal")?;
    Ok(hex::encode(bytes))
}

/// Generates a CSPRNG 6-character unambiguous uppercase join code.
pub fn generate_join_code() -> Result<String, &'static str> {
    let mut raw = [0u8; JOIN_CODE_LEN];
    getrandom::fill(&mut raw).map_err(|_| "error.internal")?;
    let mut out = String::with_capacity(JOIN_CODE_LEN);
    for byte in raw {
        let idx = usize::from(byte) % JOIN_CODE_ALPHABET.len();
        out.push(JOIN_CODE_ALPHABET[idx] as char);
    }
    Ok(out)
}

pub fn normalize_join_code(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(char::to_uppercase)
        .collect()
}

pub fn hash_secret(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    hex::encode(digest)
}

pub fn verify_join_code_hash(submitted: &str, expected_hash_hex: &str) -> bool {
    let normalized = normalize_join_code(submitted);
    let computed = hash_secret(&normalized);
    computed
        .as_bytes()
        .ct_eq(expected_hash_hex.as_bytes())
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_code_generation_and_constant_time_verify() {
        let code = generate_join_code().unwrap();
        assert_eq!(code.len(), JOIN_CODE_LEN);
        assert!(code.bytes().all(|b| JOIN_CODE_ALPHABET.contains(&b)));
        let hash = hash_secret(&code);
        assert!(verify_join_code_hash(&code.to_lowercase(), &hash));
        assert!(verify_join_code_hash(
            &format!("{} {}", &code[..3], &code[3..]),
            &hash
        ));
        assert!(!verify_join_code_hash("ZZZZZZ", &hash));
    }

    #[test]
    fn opaque_token_has_128_bits_hex() {
        let a = generate_opaque_token().unwrap();
        let b = generate_opaque_token().unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
