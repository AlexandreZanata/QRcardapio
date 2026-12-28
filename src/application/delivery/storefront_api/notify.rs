//! Attaches the optional VAPID public key to tracking responses for open orders.

use crate::infrastructure::security::sha256_hex;

/// Returns `(notify_key, etag_suffix)`. Final orders omit the key so the subscribe button hides.
pub fn attach_notify_key(
    order_state: &str,
    etag: String,
    push_public_key: Option<&str>,
) -> (Option<String>, String) {
    let is_final = matches!(order_state, "completed" | "cancelled" | "rejected");
    let Some(key) = push_public_key.filter(|_| !is_final) else {
        return (None, etag);
    };
    let hash = sha256_hex(key);
    let suffix = &hash[..8];
    let updated = if let Some(prefix) = etag.strip_suffix('"') {
        format!("{prefix}-{suffix}\"")
    } else {
        format!("{etag}-{suffix}")
    };
    (Some(key.to_owned()), updated)
}
