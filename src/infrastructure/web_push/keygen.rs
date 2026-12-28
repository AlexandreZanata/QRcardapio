//! Generates a P-256 PKCS#8 DER VAPID keypair for the `push generate-key` CLI command.

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

/// Generates a new VAPID P-256 private key (PKCS#8 DER) and its URL-safe base64 public key.
pub fn generate_vapid_keypair() -> Result<(Vec<u8>, String), &'static str> {
    let pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
            .map_err(|_| "could not generate VAPID P-256 key")?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref())
        .map_err(|_| "could not load generated VAPID key")?;
    let public_key = URL_SAFE_NO_PAD.encode(pair.public_key().as_ref());
    Ok((pkcs8.as_ref().to_vec(), public_key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::web_push::WebPushSender;

    #[test]
    fn generated_key_loads_into_sender_with_matching_public_key() {
        let (der, public_key) = generate_vapid_keypair().unwrap();
        let sender = WebPushSender::new(&der, "mailto:push@example.test").unwrap();
        assert_eq!(sender.public_key(), public_key);
        assert!(!der.is_empty());
    }
}
