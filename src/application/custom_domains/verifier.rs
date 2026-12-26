//! Hostile-target domain verifier behind a trait so tests never make network calls (ADR-018).
//!
//! Production accepts either proof: a DNS TXT record ([`DnsTxtVerifier`]) or the token published at
//! `/.well-known/qrcardapio-domain-verification` over HTTPS (falling back to HTTP) by the web server
//! that answers for the hostname today. The web request goes to an address chosen by the owner, so
//! it has strict SSRF protections:
//! - Rejects any resolution containing a non-public IP address.
//! - Pins the validated `SocketAddr` in `reqwest` to eliminate DNS rebinding.
//! - Disables redirects and proxies; enforces short connect/read timeouts.
//! - Bounds response size to 256 bytes and compares tokens in constant time.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::Duration;

use reqwest::redirect::Policy;

use super::dns_txt::{DNS_UNAVAILABLE, DnsTxtVerifier, TXT_MISMATCH, TXT_MISSING};
use crate::domain::custom_domain::{
    MAX_VERIFICATION_BODY_BYTES, WELL_KNOWN_VERIFICATION_PATH, is_public_routable_ip,
    verify_token_body,
};

pub type BoxVerifyFuture<'a> = Pin<Box<dyn Future<Output = Result<(), &'static str>> + Send + 'a>>;

pub trait DomainVerifier: Send + Sync {
    fn verify<'a>(&'a self, hostname: &'a str, expected_token: &'a str) -> BoxVerifyFuture<'a>;
}

const TOKEN_MISMATCH: &str = "domains.error.token_mismatch";

/// Accepts the DNS record first, then the file on the owner's current web server.
#[derive(Debug, Default)]
pub struct OwnershipVerifier {
    dns: DnsTxtVerifier,
    http: WellKnownHttpVerifier,
}

impl DomainVerifier for OwnershipVerifier {
    fn verify<'a>(&'a self, hostname: &'a str, expected_token: &'a str) -> BoxVerifyFuture<'a> {
        Box::pin(async move {
            let Err(dns) = self.dns.verify(hostname, expected_token).await else {
                return Ok(());
            };
            let Err(http) = self.http.verify(hostname, expected_token).await else {
                return Ok(());
            };
            Err(failure_to_show(dns, http))
        })
    }
}

/// An owner uses one of the two methods. The most specific failure tells which one to fix.
fn failure_to_show(dns: &'static str, http: &'static str) -> &'static str {
    match (dns, http) {
        (TXT_MISMATCH, _) => dns,
        (_, TOKEN_MISMATCH) => http,
        (DNS_UNAVAILABLE, _) => dns,
        _ => TXT_MISSING,
    }
}

#[derive(Debug, Default)]
pub struct WellKnownHttpVerifier;

impl WellKnownHttpVerifier {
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

        let body = std::str::from_utf8(&buf).map_err(|_| TOKEN_MISMATCH)?;
        if verify_token_body(expected_token, body) {
            Ok(())
        } else {
            Err(TOKEN_MISMATCH)
        }
    }
}

impl DomainVerifier for WellKnownHttpVerifier {
    fn verify<'a>(&'a self, hostname: &'a str, expected_token: &'a str) -> BoxVerifyFuture<'a> {
        Box::pin(async move {
            match Self::fetch_and_check("https", 443, hostname, expected_token).await {
                Ok(()) => Ok(()),
                Err("domains.error.ssrf_blocked") => Err("domains.error.ssrf_blocked"),
                // The file was read and is wrong. Port 80 often only redirects, which says less.
                Err(TOKEN_MISMATCH) => Self::fetch_and_check("http", 80, hostname, expected_token)
                    .await
                    .map_err(|_| TOKEN_MISMATCH),
                // The owner's current web server may only speak plain HTTP.
                Err(_) => Self::fetch_and_check("http", 80, hostname, expected_token).await,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_failure_of_the_method_the_owner_is_using() {
        let mismatch = "domains.error.token_mismatch";
        let no_server = "domains.error.verification_failed";
        assert_eq!(failure_to_show(TXT_MISMATCH, mismatch), TXT_MISMATCH);
        assert_eq!(failure_to_show(TXT_MISSING, mismatch), mismatch);
        assert_eq!(failure_to_show(DNS_UNAVAILABLE, no_server), DNS_UNAVAILABLE);
        for http in [
            no_server,
            "domains.error.dns_failed",
            "domains.error.ssrf_blocked",
        ] {
            assert_eq!(failure_to_show(TXT_MISSING, http), TXT_MISSING);
        }
    }
}
