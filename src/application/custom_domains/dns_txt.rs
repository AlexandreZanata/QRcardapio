//! Domain ownership through a DNS TXT record, read over DNS-over-HTTPS (ADR-018).
//!
//! The record lives at `_qrcardapio.{hostname}` and holds `qrcardapio-verification={token}`, so it
//! works for a hostname that has no web server yet. The query goes to one fixed HTTPS resolver:
//! the hostname never decides which address the server connects to, and the answer cannot be
//! forged on the way as a plain UDP answer could.

use std::time::Duration;

use reqwest::header::ACCEPT;
use reqwest::redirect::Policy;
use serde::Deserialize;

use super::verifier::{BoxVerifyFuture, DomainVerifier};
use crate::domain::custom_domain::{
    TXT_VALUE_PREFIX, verification_txt_name, verification_txt_value,
};
use crate::infrastructure::security::constant_time_eq;

pub const TXT_MISMATCH: &str = "domains.error.txt_mismatch";
pub const TXT_MISSING: &str = "domains.error.proof_not_found";
pub const DNS_UNAVAILABLE: &str = "domains.error.dns_unavailable";

const RESOLVER_URL: &str = "https://cloudflare-dns.com/dns-query";
const MAX_ANSWER_BYTES: usize = 64 * 1024;
const TXT_RECORD_TYPE: u16 = 16;
const STATUS_OK: u16 = 0;
const STATUS_NO_SUCH_NAME: u16 = 3;

#[derive(Debug, Clone)]
pub struct DnsTxtVerifier {
    resolver_url: String,
}

#[derive(Deserialize)]
struct DnsAnswer {
    #[serde(rename = "Status")]
    status: u16,
    #[serde(rename = "Answer", default)]
    records: Vec<DnsRecord>,
}

#[derive(Deserialize)]
struct DnsRecord {
    name: String,
    #[serde(rename = "type")]
    kind: u16,
    data: String,
}

impl Default for DnsTxtVerifier {
    fn default() -> Self {
        Self::with_resolver(RESOLVER_URL)
    }
}

impl DnsTxtVerifier {
    /// Uses another resolver with the same JSON format (tests run one on the loopback interface).
    pub fn with_resolver(resolver_url: impl Into<String>) -> Self {
        Self {
            resolver_url: resolver_url.into(),
        }
    }

    async fn query(&self, name: &str) -> Option<DnsAnswer> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .build()
            .ok()?;
        let mut response = client
            .get(&self.resolver_url)
            .query(&[("name", name), ("type", "TXT")])
            .header(ACCEPT, "application/dns-json")
            .send()
            .await
            .ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len().saturating_add(chunk.len()) > MAX_ANSWER_BYTES {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).ok()
    }
}

impl DomainVerifier for DnsTxtVerifier {
    fn verify<'a>(&'a self, hostname: &'a str, expected_token: &'a str) -> BoxVerifyFuture<'a> {
        Box::pin(async move {
            let name = verification_txt_name(hostname);
            let answer = self.query(&name).await.ok_or(DNS_UNAVAILABLE)?;
            check_answer(&answer, &name, expected_token)
        })
    }
}

fn check_answer(answer: &DnsAnswer, name: &str, token: &str) -> Result<(), &'static str> {
    match answer.status {
        STATUS_OK => {}
        STATUS_NO_SUCH_NAME => return Err(TXT_MISSING),
        _ => return Err(DNS_UNAVAILABLE),
    }
    let expected = verification_txt_value(token);
    let mut failure = TXT_MISSING;
    for record in &answer.records {
        // A record reached through a CNAME carries another name and is not proof for this one.
        let same_name = record
            .name
            .strip_suffix('.')
            .unwrap_or(&record.name)
            .eq_ignore_ascii_case(name);
        if record.kind != TXT_RECORD_TYPE || !same_name {
            continue;
        }
        let value = txt_text(&record.data);
        if !token.is_empty() && constant_time_eq(&expected, &value) {
            return Ok(());
        }
        if value.starts_with(TXT_VALUE_PREFIX) {
            failure = TXT_MISMATCH;
        }
    }
    Err(failure)
}

/// Resolvers return TXT data either bare or as quoted strings (`"part one" "part two"`).
fn txt_text(data: &str) -> String {
    let data = data.trim();
    match data
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        Some(quoted) => quoted.replace("\" \"", "").trim().to_owned(),
        None => data.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "_qrcardapio.menu.cantina.example";

    fn check(json: serde_json::Value) -> Result<(), &'static str> {
        check_answer(&serde_json::from_value(json).unwrap(), NAME, "tok-123")
    }

    fn txt(name: &str, data: &str) -> serde_json::Value {
        serde_json::json!({"Status": 0, "Answer": [{"name": name, "type": 16, "TTL": 60, "data": data}]})
    }

    #[test]
    fn accepts_the_record_in_every_form_resolvers_return() {
        for data in [
            "\"qrcardapio-verification=tok-123\"",
            "qrcardapio-verification=tok-123",
            "\"qrcardapio-verifi\" \"cation=tok-123\"",
        ] {
            assert_eq!(check(txt(NAME, data)), Ok(()), "{data}");
        }
        let absolute = "_QRcardapio.Menu.Cantina.Example.";
        assert_eq!(
            check(txt(absolute, "qrcardapio-verification=tok-123")),
            Ok(())
        );
    }

    #[test]
    fn refuses_everything_that_is_not_this_record() {
        let good = "\"qrcardapio-verification=tok-123\"";
        let wrong = "\"qrcardapio-verification=tok-124\"";
        assert_eq!(check(txt(NAME, wrong)), Err(TXT_MISMATCH));
        assert_eq!(check(txt(NAME, "\"tok-123\"")), Err(TXT_MISSING));
        assert_eq!(
            check(txt("menu.cantina.example", good)),
            Err(TXT_MISSING),
            "another name"
        );
        let through_alias = serde_json::json!({"Status": 0, "Answer": [
            {"name": NAME, "type": 5, "TTL": 60, "data": "proof.other.example."},
            {"name": "proof.other.example", "type": 16, "TTL": 60, "data": good}
        ]});
        assert_eq!(check(through_alias), Err(TXT_MISSING), "through a CNAME");
        assert_eq!(
            check(serde_json::json!({"Status": 0})),
            Err(TXT_MISSING),
            "no records"
        );
        assert_eq!(check(serde_json::json!({"Status": 3})), Err(TXT_MISSING));
        assert_eq!(
            check(serde_json::json!({"Status": 2})),
            Err(DNS_UNAVAILABLE)
        );
    }

    #[test]
    fn an_empty_token_never_matches() {
        let answer = serde_json::from_value(txt(NAME, "\"qrcardapio-verification=\"")).unwrap();
        assert!(check_answer(&answer, NAME, "").is_err());
    }
}
