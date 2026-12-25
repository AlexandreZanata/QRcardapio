//! Optional server master key used to derive per-endpoint QR Connect webhook signing secrets.

use std::fmt;

use aws_lc_rs::hmac;

/// Redacted 32-byte master key loaded from `CONNECT_WEBHOOK_MASTER_KEY`.
#[derive(Clone)]
pub struct ConnectWebhookKey([u8; 32]);

impl fmt::Debug for ConnectWebhookKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ConnectWebhookKey([REDACTED])")
    }
}

impl ConnectWebhookKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn from_hex(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let bytes = hex::decode(trimmed).map_err(|_| {
            "CONNECT_WEBHOOK_MASTER_KEY must be 64 hexadecimal characters (32 bytes)".to_owned()
        })?;
        let array: [u8; 32] = bytes.try_into().map_err(|_| {
            "CONNECT_WEBHOOK_MASTER_KEY must be 64 hexadecimal characters (32 bytes)".to_owned()
        })?;
        Ok(Self(array))
    }

    pub(super) fn from_env() -> Result<Option<Self>, String> {
        let raw = std::env::var("CONNECT_WEBHOOK_MASTER_KEY").unwrap_or_default();
        if raw.trim().is_empty() {
            return Ok(None);
        }
        Self::from_hex(&raw).map(Some)
    }

    /// Deterministically derives a recoverable per-endpoint signing secret (`whsec_<64 hex>`).
    pub fn derive_endpoint_secret(
        &self,
        establishment_id: &str,
        endpoint_id: &str,
        secret_version: i64,
    ) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.0);
        let material = format!(
            "qrcardapio:connect:webhook:v1:{establishment_id}:{endpoint_id}:{secret_version}"
        );
        let tag = hmac::sign(&key, material.as_bytes());
        format!("whsec_{}", hex::encode(tag.as_ref()))
    }

    /// Computes lowercase hex HMAC-SHA256 over `"{timestamp}.{raw_body}"`.
    pub fn sign_payload(secret: &str, timestamp: i64, raw_body: &[u8]) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(timestamp.to_string().as_bytes());
        ctx.update(b".");
        ctx.update(raw_body);
        hex::encode(ctx.sign().as_ref())
    }

    /// Builds `t=<unix>,v1=<hex>` with an optional secondary `v1=<prev_hex>` during rotation overlap.
    pub fn signature_header(
        current_secret: &str,
        previous_secret: Option<&str>,
        timestamp: i64,
        raw_body: &[u8],
    ) -> String {
        let current = Self::sign_payload(current_secret, timestamp, raw_body);
        match previous_secret {
            Some(prev) => {
                let previous = Self::sign_payload(prev, timestamp, raw_body);
                format!("t={timestamp},v1={current},v1={previous}")
            }
            None => format!("t={timestamp},v1={current}"),
        }
    }
}
