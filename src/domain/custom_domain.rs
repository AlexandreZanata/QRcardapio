//! Pure domain validation for custom domains, lookalike blocking, and SSRF IP filtering (ADR-018).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::error::{AppError, AppResult};
use crate::infrastructure::security::constant_time_eq;

pub const MAX_DOMAINS_PER_ESTABLISHMENT: i64 = 5;
pub const WELL_KNOWN_VERIFICATION_PATH: &str = "/.well-known/qrcardapio-domain-verification";
pub const MAX_VERIFICATION_BODY_BYTES: usize = 256;
pub const TXT_VALUE_PREFIX: &str = "qrcardapio-verification=";
const TXT_NAME_LABEL: &str = "_qrcardapio";

const RESERVED_PLATFORM_DOMAINS: &[&str] = &[
    "qrcardapio.com.br",
    "qrcardapio.com",
    "qrcardapio.net",
    "qrcardapio.app",
];

/// The brand and its forms with one letter missing. Listed one by one: "rcardapio" would also refuse
/// real names such as `bar-cardapio.com.br`.
const BRAND_LOOKALIKES: &[&str] = &["qrcardapio", "qcardapio", "qrcardapo"];

const RESERVED_SUFFIXES: &[&str] = &[
    ".localhost",
    ".local",
    ".internal",
    ".arpa",
    ".invalid",
    ".home.arpa",
];

/// Normalizes and validates a user-supplied custom hostname.
/// Rejects schemes, paths, ports, IP literals, punycode, internal suffixes,
/// platform domains, and brand lookalikes.
pub fn normalize_hostname(raw: &str, extra_platform_hosts: &[String]) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.contains('/')
        || trimmed.contains(':')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(AppError::Validation("domains.error.invalid_hostname"));
    }

    let stripped = trimmed.strip_suffix('.').unwrap_or(trimmed);
    if stripped.is_empty() || !stripped.is_ascii() {
        return Err(AppError::Validation("domains.error.invalid_hostname"));
    }
    let host = stripped.to_ascii_lowercase();
    if !(4..=253).contains(&host.len()) || !host.contains('.') {
        return Err(AppError::Validation("domains.error.invalid_hostname"));
    }
    if host.parse::<IpAddr>().is_ok() {
        return Err(AppError::Validation("domains.error.invalid_hostname"));
    }

    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(AppError::Validation("domains.error.invalid_hostname"));
        }
        // Defer IDN/punycode until Unicode homograph defenses are introduced.
        if label.starts_with("xn--") {
            return Err(AppError::Validation("domains.error.punycode_not_supported"));
        }
    }

    if host == "localhost"
        || RESERVED_SUFFIXES
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return Err(AppError::Validation("domains.error.reserved_hostname"));
    }

    if is_platform_domain(&host, extra_platform_hosts) || is_platform_lookalike(&host) {
        return Err(AppError::Validation("domains.error.reserved_hostname"));
    }

    Ok(host)
}

/// Extracts the bare ASCII lowercase host from a `PUBLIC_BASE_URL` or HTTP `Host` header.
pub fn parse_host_header(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split_once(']')?.0
    } else if trimmed.matches(':').count() == 1 {
        trimmed.split_once(':')?.0
    } else {
        trimmed
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Extracts the platform hostname from `public_base_url` (ignoring IP literals and localhost).
pub fn platform_hosts_from_base_url(public_base_url: &str) -> Vec<String> {
    let mut hosts: Vec<String> = RESERVED_PLATFORM_DOMAINS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    if let Ok(url) = reqwest::Url::parse(public_base_url)
        && let Some(host) = url.host_str().and_then(parse_host_header)
        && host != "localhost"
        && host.parse::<IpAddr>().is_err()
        && !hosts.contains(&host)
    {
        hosts.push(host);
    }
    hosts
}

fn is_platform_domain(host: &str, platform_hosts: &[String]) -> bool {
    RESERVED_PLATFORM_DOMAINS
        .iter()
        .copied()
        .chain(platform_hosts.iter().map(String::as_str))
        .any(|reserved| {
            host == reserved
                || host
                    .strip_suffix(reserved)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
}

fn is_platform_lookalike(host: &str) -> bool {
    ['l', 'i'].into_iter().any(|one_as| {
        let folded = fold_confusables(host, one_as);
        BRAND_LOOKALIKES.iter().any(|name| folded.contains(name))
    })
}

fn fold_confusables(host: &str, one_as: char) -> String {
    let mut out = String::with_capacity(host.len());
    for ch in host.chars() {
        match ch {
            '-' | '.' => continue,
            '0' => out.push('o'),
            '1' => out.push(one_as),
            '3' => out.push('e'),
            '4' => out.push('a'),
            '5' => out.push('s'),
            '8' => out.push('b'),
            _ => out.push(ch),
        }
    }
    out.replace("rn", "m")
}

/// Returns `true` only for globally routable unicast IPs (blocks loopback, private, link-local,
/// CGNAT, documentation, benchmarking, multicast, reserved, unspecified, and IPv4-mapped non-public).
pub fn is_public_routable_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let is_cgnat = a == 100 && (64..=127).contains(&b);
    let is_doc = (a == 192 && b == 0 && c == 2)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113);
    let is_benchmark = a == 198 && (b == 18 || b == 19);
    let is_protocol_assign = a == 192 && b == 0 && c == 0;
    let is_reserved = a >= 240;
    let is_this_network = a == 0;

    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_cgnat
        || is_doc
        || is_benchmark
        || is_protocol_assign
        || is_reserved
        || is_this_network)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let segments = ip.segments();
    // Only global unicast (2000::/3). That also rejects NAT64, loopback, ULA and link-local.
    let is_global_unicast = segments[0] & 0xe000 == 0x2000;
    let is_doc = segments[0] == 0x2001 && segments[1] == 0x0db8;
    // 6to4 and Teredo tunnel an arbitrary, possibly private, IPv4 destination.
    let is_tunnel = segments[0] == 0x2002 || (segments[0] == 0x2001 && segments[1] == 0);
    is_global_unicast && !is_doc && !is_tunnel
}

/// Returns `true` only for loopback or RFC1918/ULA peers allowed to call `/internal/tls/ask`.
pub fn is_loopback_or_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                mapped.is_loopback() || mapped.is_private()
            } else {
                v6.is_loopback() || v6.is_unique_local()
            }
        }
    }
}

/// Name of the TXT record that proves control of `hostname`.
pub fn verification_txt_name(hostname: &str) -> String {
    format!("{TXT_NAME_LABEL}.{hostname}")
}

/// Value the owner publishes in that TXT record.
pub fn verification_txt_value(token: &str) -> String {
    format!("{TXT_VALUE_PREFIX}{token}")
}

/// Constant-time verification of the HTTP/HTTPS well-known verification token body.
pub fn verify_token_body(expected: &str, body: &str) -> bool {
    let trimmed = body.trim();
    !expected.is_empty() && constant_time_eq(expected, trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_valid_hosts_and_blocks_platform_and_lookalikes() {
        let platform = platform_hosts_from_base_url("https://qrcardapio.com.br");
        assert_eq!(
            normalize_hostname("  Cardapio.Bistro.COM.BR. ", &platform).unwrap(),
            "cardapio.bistro.com.br"
        );
        assert_eq!(
            normalize_hostname("menu.cantina.example", &platform).unwrap(),
            "menu.cantina.example"
        );
        assert!(normalize_hostname("bar-cardapio.com.br", &platform).is_ok());
        for bad in [
            "",
            "localhost",
            "app.localhost",
            "printer.local",
            "db.internal",
            "127.0.0.1",
            "::1",
            "https://menu.example.com",
            "menu.example.com/path",
            "menu.example.com:8443",
            "user@menu.example.com",
            "-bad.example.com",
            "bad-.example.com",
            "bad..example.com",
            "xn--bcher-kva.example",
            "qrcardapio.com.br",
            "loja.qrcardapio.com.br",
            "qr-cardapio.com",
            "qr.cardapio.com",
            "qrcardap1o.com.br",
            "qcardapio.net",
            "login-qrcardap0.com",
        ] {
            assert!(
                normalize_hostname(bad, &platform).is_err(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn blocks_non_public_ips_against_ssrf() {
        for blocked in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.5",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "192.0.2.1",
            "198.18.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "0.1.2.3",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:1::1",
            "2001::1",
            "::10.0.0.1",
        ] {
            let ip: IpAddr = blocked.parse().unwrap();
            assert!(!is_public_routable_ip(ip), "expected SSRF block for {ip}");
        }
        for allowed in [
            "93.184.216.34",
            "1.1.1.1",
            "2606:2800:220:1:248:1893:25c8:1946",
        ] {
            let ip: IpAddr = allowed.parse().unwrap();
            assert!(is_public_routable_ip(ip), "expected public IP {ip}");
        }
    }

    #[test]
    fn verifies_token_in_constant_time_and_parses_host_header() {
        assert!(verify_token_body("abc123", " abc123\n"));
        assert!(!verify_token_body("abc123", "abc124"));
        assert_eq!(
            parse_host_header("Menu.Example.COM:443"),
            Some("menu.example.com".to_owned())
        );
        assert_eq!(parse_host_header("[::1]:8080"), Some("::1".to_owned()));
    }
}
