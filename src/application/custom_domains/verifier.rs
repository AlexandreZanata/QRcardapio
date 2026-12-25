//! Hostile-target domain verifier behind a trait so tests never make network calls (ADR-018).
//!
//! Because `Cargo.toml` has no DNS TXT lookup crate, production verifies ownership through
//! `/.well-known/qrcardapio-domain-verification` over HTTPS (falling back to HTTP), so the
//! hostname needs its own web server while it is being verified. Strict SSRF protections:
//! - Rejects any resolution containing a non-public IP address.
//! - Pins the validated `SocketAddr` in `reqwest` to eliminate DNS rebinding.
//! - Disables redirects and proxies; enforces short connect/read timeouts.
//! - Bounds response size to 256 bytes and compares tokens in constant time.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::Duration;

use reqwest::redirect::Policy;

use crate::domain::custom_domain::{
    MAX_VERIFICATION_BODY_BYTES, WELL_KNOWN_VERIFICATION_PATH, is_public_routable_ip,
    verify_token_body,
};

pub type BoxVerifyFuture<'a> = Pin<Box<dyn Future<Output = Result<(), &'static str>> + Send + 'a>>;

pub trait DomainVerifier: Send + Sync {
    fn verify<'a>(&'a self, hostname: &'a str, expected_token: &'a str) -> BoxVerifyFuture<'a>;
}

#[derive(Debug, Default)]
pub struct WellKnownHttpVerifier;

impl WellKnownHttpVerifier {
    pub fn new() -> Self {
        Self
    }

    async fn resolve_public_addr(hostname: &str, port: u16) -> Result<SocketAddr, &'static str> {
        let lookup = tokio::net::lookup_host((hostname, port));
        let mut addrs = tokio::time::timeout(Duration::from_secs(3), lookup)
            .await
            .map_err(|_| "domains.error.dns_failed")?
            .map_err(|_| "domains.error.dns_failed")?
            .collect::<Vec<_>>();
        if addrs.is_empty() {
            return Err("domains.error.dns_failed");
        }
        // Reject dual-record responses where any address targets a non-public destination.
        if addrs.iter().any(|addr| !is_public_routable_ip(addr.ip())) {
            return Err("domains.error.ssrf_blocked");
        }
        Ok(addrs.swap_remove(0))
    }

    async fn fetch_and_check(
        scheme: &str,
        port: u16,
        hostname: &str,
        expected_token: &str,
    ) -> Result<(), &'static str> {
        let pinned = Self::resolve_public_addr(hostname, port).await?;
        let client = reqwest::Client::builder()
            .resolve(hostname, pinned)
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "domains.error.verification_failed")?;

        let url = format!("{scheme}://{hostname}{WELL_KNOWN_VERIFICATION_PATH}");
        let mut response = client
            .get(&url)
            .send()
            .await
            .map_err(|_| "domains.error.verification_failed")?;

        if response.status() != reqwest::StatusCode::OK {
            return Err("domains.error.verification_failed");
        }

        let mut buf = Vec::with_capacity(MAX_VERIFICATION_BODY_BYTES);
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "domains.error.verification_failed")?
        {
            if buf.len().saturating_add(chunk.len()) > MAX_VERIFICATION_BODY_BYTES {
                return Err("domains.error.verification_failed");
            }
            buf.extend_from_slice(&chunk);
        }

        let body = std::str::from_utf8(&buf).map_err(|_| "domains.error.token_mismatch")?;
        if verify_token_body(expected_token, body) {
            Ok(())
        } else {
            Err("domains.error.token_mismatch")
        }
    }
}

impl DomainVerifier for WellKnownHttpVerifier {
    fn verify<'a>(&'a self, hostname: &'a str, expected_token: &'a str) -> BoxVerifyFuture<'a> {
        Box::pin(async move {
            match Self::fetch_and_check("https", 443, hostname, expected_token).await {
                Ok(()) => Ok(()),
                Err("domains.error.ssrf_blocked") => Err("domains.error.ssrf_blocked"),
                // The owner's current web server may only speak plain HTTP.
                Err(_) => Self::fetch_and_check("http", 80, hostname, expected_token).await,
            }
        })
    }
}
