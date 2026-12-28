use serde::{Deserialize, Serialize};

use crate::domain::account::Email;
use crate::error::{AppError, AppResult};

#[derive(Debug, Deserialize, Serialize)]
pub struct CustomerProfile {
    pub name: String,
    pub phone_e164: String,
    #[serde(default)]
    pub email: String,
}

impl CustomerProfile {
    pub fn normalized(self) -> AppResult<Self> {
        let email = self.email.trim();
        Ok(Self {
            name: bounded_text(&self.name, 80, true, "commerce.customer.invalid")?,
            phone_e164: normalize_phone(&self.phone_e164)?,
            email: if email.is_empty() {
                String::new()
            } else {
                bounded_text(
                    Email::parse(email)?.as_str(),
                    254,
                    true,
                    "error.invalid_email",
                )?
            },
        })
    }
}

pub fn normalize_phone(raw: &str) -> AppResult<String> {
    const INVALID: AppError = AppError::Validation("commerce.customer.invalid_phone");
    let raw = raw.trim();
    if raw.len() > 32 {
        return Err(INVALID);
    }
    let (explicit_country, rest) = match raw.strip_prefix('+') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let mut digits = String::with_capacity(15);
    for character in rest.chars() {
        match character {
            '0'..='9' => digits.push(character),
            ' ' | '(' | ')' | '-' | '.' => (),
            _ => return Err(INVALID),
        }
    }
    if !explicit_country {
        if matches!(digits.len(), 10 | 11) && !digits.starts_with('0') {
            digits.insert_str(0, "55");
        } else if !matches!(digits.len(), 12 | 13) || !digits.starts_with("55") {
            return Err(INVALID);
        }
    }
    if !(8..=15).contains(&digits.len()) || digits.starts_with('0') {
        return Err(INVALID);
    }
    Ok(format!("+{digits}"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct PostalAddress {
    pub street: String,
    pub street_number: String,
    #[serde(default)]
    pub complement: String,
    pub neighborhood: String,
    pub city: String,
    pub uf: String,
    pub cep: String,
    #[serde(default)]
    pub reference: String,
}

pub const FEDERAL_UNITS: [&str; 27] = [
    "AC", "AL", "AP", "AM", "BA", "CE", "DF", "ES", "GO", "MA", "MT", "MS", "MG", "PA", "PB", "PR",
    "PE", "PI", "RJ", "RN", "RS", "RO", "RR", "SC", "SP", "SE", "TO",
];

const INVALID: &str = "commerce.customer.invalid_address";

impl PostalAddress {
    pub fn normalized(self) -> AppResult<Self> {
        self.normalize(true)
    }

    pub(crate) fn normalized_with_optional_cep(self) -> AppResult<Self> {
        self.normalize(false)
    }

    /// Names of the fields that `normalized` refuses, in the order of the form.
    pub fn invalid_fields(&self) -> Vec<&'static str> {
        self.refused_fields(true)
    }

    fn refused_fields(&self, cep_required: bool) -> Vec<&'static str> {
        let refused = |raw: &str, max, required| bounded_text(raw, max, required, INVALID).is_err();
        let cep = self.cep.trim();
        [
            ("street", refused(&self.street, 120, true)),
            ("street_number", refused(&self.street_number, 20, true)),
            ("complement", refused(&self.complement, 80, false)),
            ("neighborhood", refused(&self.neighborhood, 80, true)),
            ("city", refused(&self.city, 80, true)),
            ("uf", !FEDERAL_UNITS.contains(&self.uf_code().as_str())),
            (
                "cep",
                (cep_required || !cep.is_empty()) && cep_digits(cep).is_none(),
            ),
            ("reference", refused(&self.reference, 140, false)),
        ]
        .into_iter()
        .filter_map(|(field, refused)| refused.then_some(field))
        .collect()
    }

    fn uf_code(&self) -> String {
        self.uf.trim().to_ascii_uppercase()
    }

    fn normalize(self, cep_required: bool) -> AppResult<Self> {
        if !self.refused_fields(cep_required).is_empty() {
            return Err(AppError::Validation(INVALID));
        }
        let text = |raw: &str| raw.trim().to_owned();
        Ok(Self {
            street: text(&self.street),
            street_number: text(&self.street_number),
            complement: text(&self.complement),
            neighborhood: text(&self.neighborhood),
            city: text(&self.city),
            uf: self.uf_code(),
            cep: cep_digits(self.cep.trim()).unwrap_or_default(),
            reference: text(&self.reference),
        })
    }
}

/// The 8 digits of `79002330` or `79002-330`.
fn cep_digits(cep: &str) -> Option<String> {
    let digits = match cep.split_once('-') {
        Some((head, tail)) if head.len() == 5 => format!("{head}{tail}"),
        Some(_) => return None,
        None => cep.to_owned(),
    };
    (digits.len() == 8 && digits.bytes().all(|part| part.is_ascii_digit())).then_some(digits)
}

fn bounded_text(raw: &str, max: usize, required: bool, error: &'static str) -> AppResult<String> {
    let text = raw.trim();
    if (required && text.is_empty())
        || text.chars().count() > max
        || text.chars().any(char::is_control)
    {
        return Err(AppError::Validation(error));
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_national_and_international_phones() {
        assert_eq!(
            normalize_phone("(65) 99999-0020").unwrap(),
            "+5565999990020"
        );
        assert_eq!(
            normalize_phone("55 65 99999-0020").unwrap(),
            "+5565999990020"
        );
        assert_eq!(
            normalize_phone("+1 (201) 555-0123").unwrap(),
            "+12015550123"
        );
        assert!(normalize_phone("00 1 2015550123").is_err());
        assert!(normalize_phone("+55 65 99999 0020 ramal 43").is_err());
    }

    #[test]
    fn postal_code_is_optional_only_when_requested() {
        let address = |cep: &str| PostalAddress {
            street: "Rua A".into(),
            street_number: "10".into(),
            neighborhood: "Centro".into(),
            city: "Cuiabá".into(),
            uf: "mt".into(),
            cep: cep.into(),
            ..PostalAddress::default()
        };
        assert!(address(" ").normalized().is_err());
        assert_eq!(address(" ").normalized_with_optional_cep().unwrap().cep, "");
        assert!(address("1234-5678").normalized_with_optional_cep().is_err());
        assert_eq!(
            address("78000-001")
                .normalized_with_optional_cep()
                .unwrap()
                .cep,
            "78000001"
        );
    }
}
