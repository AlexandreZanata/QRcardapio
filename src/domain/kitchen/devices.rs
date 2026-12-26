//! Pure domain rules for unpaired kitchen screens: pairing codes, opaque tokens,
//! device-bound CSRF derivation, and validation invariants.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::domain::tables::{JOIN_CODE_ALPHABET, hash_secret, normalize_join_code};

pub const PAIRING_CODE_LEN: usize = 8;
pub const PAIRING_CODE_TTL_MINUTES: i64 = 10;
pub const DEVICE_COOKIE_NAME: &str = "qr_kitchen_device";
pub const DEVICE_TOKEN_TTL_DAYS: i64 = 180;
pub const DEVICE_TOKEN_MAX_AGE_SECS: i64 = DEVICE_TOKEN_TTL_DAYS * 24 * 60 * 60;
pub const MAX_DEVICES_PER_EST: i64 = 20;
pub const MAX_DEVICE_NAME_LEN: usize = 40;
pub const LAST_SEEN_THROTTLE_SECONDS: i64 = 60;

const DEVICE_CSRF_DOMAIN: &[u8] = b"qr_kitchen_device_csrf_v1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceMode {
    Station,
    Dispatch,
}

impl DeviceMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Station => "station",
            Self::Dispatch => "dispatch",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "station" => Some(Self::Station),
            "dispatch" => Some(Self::Dispatch),
            _ => None,
        }
    }
}

/// Validates and trims a kitchen screen name (1..=40 characters).
pub fn validate_device_name(raw: &str) -> Result<&str, &'static str> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > MAX_DEVICE_NAME_LEN {
        return Err("kitchen.error.invalid_device");
    }
    Ok(trimmed)
}

/// Generates an unambiguous 8-character pairing code from the table join code alphabet
/// using rejection sampling to avoid modulo bias.
pub fn generate_pairing_code() -> Result<String, &'static str> {
    let alphabet_len = JOIN_CODE_ALPHABET.len();
    let limit = (256 / alphabet_len) * alphabet_len;
    let mut out = String::with_capacity(PAIRING_CODE_LEN);
    let mut buf = [0u8; 16];
    while out.len() < PAIRING_CODE_LEN {
        getrandom::fill(&mut buf).map_err(|_| "error.internal")?;
        for byte in buf {
            if usize::from(byte) < limit {
                out.push(JOIN_CODE_ALPHABET[usize::from(byte) % alphabet_len] as char);
                if out.len() == PAIRING_CODE_LEN {
                    break;
                }
            }
        }
    }
    Ok(out)
}

/// Normalizes a user-typed pairing code (strips whitespace and hyphens, uppercases).
pub fn normalize_pairing_code(raw: &str) -> String {
    normalize_join_code(raw)
}

/// Checks whether a normalized code matches the pairing code length and alphabet.
pub fn is_valid_pairing_code_format(normalized: &str) -> bool {
    normalized.len() == PAIRING_CODE_LEN
        && normalized
            .bytes()
            .all(|byte| JOIN_CODE_ALPHABET.contains(&byte))
}

/// Formats an 8-character pairing code for display (`ABCD-EFGH`).
pub fn format_pairing_code(code: &str) -> String {
    if code.len() == PAIRING_CODE_LEN {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_owned()
    }
}

/// Hashes a pairing code (normalized) or device token with SHA-256 hex.
pub fn hash_device_secret(raw: &str) -> String {
    hash_secret(raw)
}

/// Generates a 32-byte (256-bit) cryptographically random device token (URL-safe base64).
pub fn generate_device_token() -> Result<String, &'static str> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "error.internal")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Derives a device-bound CSRF token from the raw device cookie secret.
pub fn derive_device_csrf(raw_device_token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(DEVICE_CSRF_DOMAIN);
    hasher.update(raw_device_token.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

/// Verifies a submitted device CSRF token in constant time against the device secret.
pub fn verify_device_csrf(raw_device_token: &str, submitted: &str) -> bool {
    if raw_device_token.is_empty() || submitted.is_empty() {
        return false;
    }
    let expected = derive_device_csrf(raw_device_token);
    let expected_bytes = expected.as_bytes();
    let submitted_bytes = submitted.as_bytes();
    expected_bytes.len() == submitted_bytes.len()
        && bool::from(expected_bytes.ct_eq(submitted_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_code_uses_table_alphabet_and_normalizes() {
        let code = generate_pairing_code().unwrap();
        assert_eq!(code.len(), PAIRING_CODE_LEN);
        assert!(is_valid_pairing_code_format(&code));
        let formatted = format_pairing_code(&code);
        assert_eq!(formatted.len(), PAIRING_CODE_LEN + 1);
        assert_eq!(normalize_pairing_code(&formatted.to_lowercase()), code);
        assert!(!is_valid_pairing_code_format("00000000"));
        assert!(!is_valid_pairing_code_format("ABCD"));
    }

    #[test]
    fn device_name_validation_enforces_bounds() {
        assert_eq!(validate_device_name("  Chapa 1  "), Ok("Chapa 1"));
        assert!(validate_device_name("   ").is_err());
        let exact = "a".repeat(MAX_DEVICE_NAME_LEN);
        assert!(validate_device_name(&exact).is_ok());
        let too_long = "a".repeat(MAX_DEVICE_NAME_LEN + 1);
        assert!(validate_device_name(&too_long).is_err());
    }

    #[test]
    fn device_token_and_csrf_are_bound_and_verified() {
        let token_a = generate_device_token().unwrap();
        let token_b = generate_device_token().unwrap();
        assert_ne!(token_a, token_b);
        assert!(token_a.len() >= 43);
        let csrf_a = derive_device_csrf(&token_a);
        assert_ne!(csrf_a, token_a);
        assert!(verify_device_csrf(&token_a, &csrf_a));
        assert!(!verify_device_csrf(&token_b, &csrf_a));
        assert!(!verify_device_csrf(&token_a, "wrong"));
        assert!(!verify_device_csrf(&token_a, ""));
    }
}
