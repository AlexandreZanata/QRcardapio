//! Strict SSRF validation and DNS pinning for outbound QR Connect webhooks.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::time::Duration;

use reqwest::Url;

/// The OS resolver has no deadline of its own, and a delivery lease must outlive the lookup.
const DNS_TIMEOUT: Duration = Duration::from_secs(3);

pub type ResolveFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, ()>> + Send + 'a>>;

/// Abstracts DNS resolution so tests verify SSRF and rebinding defenses without network access.
pub trait HostResolver: Send + Sync {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> ResolveFuture<'a>;
}

/// Production DNS resolver backed by the OS resolver via Tokio.
#[derive(Debug, Default)]
pub struct SystemResolver;

impl HostResolver for SystemResolver {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> ResolveFuture<'a> {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host, port))
                .await
                .map_err(|_| ())?;
            Ok(addrs.map(|addr| addr.ip()).collect())
        })
    }
}

/// A webhook URL validated and pinned to the exact globally routable addresses returned by DNS.
#[derive(Debug, Clone)]
pub struct ValidatedTarget {
    pub url: Url,
    pub host: String,
    pub port: u16,
    pub pinned_addrs: Vec<SocketAddr>,
}

impl ValidatedTarget {
    fn pinned(url: Url, host: String, port: u16, addrs: Vec<IpAddr>) -> Self {
        let pinned_addrs = addrs
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        Self {
            url,
            host,
            port,
            pinned_addrs,
        }
    }
}

/// Parses, validates, resolves, and pins an outbound webhook destination. `allow_loopback_http`
/// comes only from test constructors and accepts hosts whose every address is loopback.
pub async fn validate_and_resolve(
    raw_url: &str,
    resolver: &dyn HostResolver,
    allow_loopback_http: bool,
) -> Result<ValidatedTarget, &'static str> {
    if raw_url.len() < 9 || raw_url.len() > 2048 || raw_url.chars().any(char::is_control) {
        return Err("connect.error.invalid_webhook_url");
    }
    let url = Url::parse(raw_url).map_err(|_| "connect.error.invalid_webhook_url")?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("connect.error.invalid_webhook_url");
    }
    let raw_host = url.host_str().ok_or("connect.error.invalid_webhook_url")?;
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();

    if allow_loopback_http {
        let port = url
            .port_or_known_default()
            .ok_or("connect.error.invalid_webhook_url")?;
        let addrs = resolve_host(&host, port, resolver).await?;
        if addrs.iter().all(IpAddr::is_loopback) {
            return Ok(ValidatedTarget::pinned(url, host, port, addrs));
        }
    }

    if url.scheme() != "https" {
        return Err("connect.error.webhook_https_required");
    }
    if url.port().is_some_and(|p| p != 443) {
        return Err("connect.error.invalid_webhook_url");
    }
    let port = 443;

    if is_blocked_hostname(&host) {
        return Err("connect.error.webhook_ssrf_blocked");
    }

    let addrs = resolve_host(&host, port, resolver).await?;
    if !addrs.iter().copied().all(is_globally_routable) {
        return Err("connect.error.webhook_ssrf_blocked");
    }
    Ok(ValidatedTarget::pinned(url, host, port, addrs))
}

/// Scheme and host of a stored webhook URL, without the path and query that may carry a token.
pub fn webhook_origin(raw_url: &str) -> String {
    Url::parse(raw_url).map_or_else(
        |_| "…".to_owned(),
        |url| format!("{}/…", url.origin().ascii_serialization()),
    )
}

/// Addresses of an IP literal or of a DNS name, never empty.
async fn resolve_host(
    host: &str,
    port: u16,
    resolver: &dyn HostResolver,
) -> Result<Vec<IpAddr>, &'static str> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    match tokio::time::timeout(DNS_TIMEOUT, resolver.resolve(host, port)).await {
        Ok(Ok(addrs)) if !addrs.is_empty() => Ok(addrs),
        _ => Err("connect.error.webhook_host_unresolved"),
    }
}

fn is_blocked_hostname(host: &str) -> bool {
    let normalized = host.trim_end_matches('.');
    normalized.is_empty()
        || normalized == "localhost"
        || normalized.ends_with(".localhost")
        || normalized.ends_with(".local")
        || normalized.ends_with(".internal")
        || normalized.ends_with(".arpa")
}

/// Returns `true` only for globally routable unicast addresses. Rejects loopback, private,
/// link-local (including cloud metadata), CGNAT, unspecified, multicast, documentation,
/// benchmarking, reserved/broadcast, and all IPv4-mapped or IPv4-embedded IPv6 forms.
pub fn is_globally_routable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_globally_routable_v4(v4),
        IpAddr::V6(v6) => is_globally_routable_v6(v6),
    }
}

fn is_globally_routable_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let unspecified = a == 0; // 0.0.0.0/8
    let private_10 = a == 10; // 10.0.0.0/8
    let cgnat = a == 100 && (64..=127).contains(&b); // 100.64.0.0/10
    let loopback = a == 127; // 127.0.0.0/8
    let link_local = a == 169 && b == 254; // 169.254.0.0/16 (includes 169.254.169.254)
    let private_172 = a == 172 && (16..=31).contains(&b); // 172.16.0.0/12
    let ietf_protocol = a == 192 && b == 0 && c == 0; // 192.0.0.0/24
    let test_net_1 = a == 192 && b == 0 && c == 2; // 192.0.2.0/24
    let private_192 = a == 192 && b == 168; // 192.168.0.0/16
    let benchmarking = a == 198 && (b == 18 || b == 19); // 198.18.0.0/15
    let test_net_2 = a == 198 && b == 51 && c == 100; // 198.51.100.0/24
    let test_net_3 = a == 203 && b == 0 && c == 113; // 203.0.113.0/24
    let multicast_or_reserved = a >= 224; // 224.0.0.0/4 multicast + 240.0.0.0/4 reserved/broadcast

    !(unspecified
        || private_10
        || cgnat
        || loopback
        || link_local
        || private_172
        || ietf_protocol
        || test_net_1
        || private_192
        || benchmarking
        || test_net_2
        || test_net_3
        || multicast_or_reserved)
}

fn is_globally_routable_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    let unspecified = ip.is_unspecified(); // ::
    let loopback = ip.is_loopback(); // ::1
    let multicast = (seg[0] & 0xff00) == 0xff00; // ff00::/8
    let unique_local = (seg[0] & 0xfe00) == 0xfc00; // fc00::/7
    let link_local = (seg[0] & 0xffc0) == 0xfe80; // fe80::/10
    let site_local = (seg[0] & 0xffc0) == 0xfec0; // fec0::/10 (deprecated)
    let ipv4_compat = seg[0..6] == [0, 0, 0, 0, 0, 0]; // ::/96 (deprecated embedded IPv4)
    let ipv4_mapped = seg[0..5] == [0, 0, 0, 0, 0] && seg[5] == 0xffff; // ::ffff:0:0/96
    let ipv4_translated = seg[0..4] == [0, 0, 0, 0] && seg[4] == 0xffff && seg[5] == 0; // ::ffff:0:0:0/96
    let nat64 = seg[0] == 0x0064 && seg[1] == 0xff9b && (seg[2] == 0 || seg[2] == 1); // 64:ff9b::/96, 64:ff9b:1::/48
    let discard_only = seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0; // 100::/64
    let teredo = seg[0] == 0x2001 && seg[1] == 0x0000; // 2001::/32 (embedded IPv4)
    let documentation = seg[0] == 0x2001 && seg[1] == 0x0db8; // 2001:db8::/32
    let six_to_four = seg[0] == 0x2002; // 2002::/16 (embedded IPv4)
    let benchmarking_v6 = seg[0] == 0x2001 && seg[1] == 0x0002 && seg[2] == 0; // 2001:2::/48
    let orchid_v2 = seg[0] == 0x2001 && (0x0020..=0x002f).contains(&seg[1]); // 2001:20::/28

    !(unspecified
        || loopback
        || multicast
        || unique_local
        || link_local
        || site_local
        || ipv4_compat
        || ipv4_mapped
        || ipv4_translated
        || nat64
        || discard_only
        || teredo
        || documentation
        || six_to_four
        || benchmarking_v6
        || orchid_v2)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedResolver(Vec<IpAddr>);
    impl HostResolver for FixedResolver {
        fn resolve<'a>(&'a self, _host: &'a str, _port: u16) -> ResolveFuture<'a> {
            let addrs = self.0.clone();
            Box::pin(async move { Ok(addrs) })
        }
    }

    #[test]
    fn rejects_all_non_global_addresses() {
        let blocked = [
            "0.0.0.0",
            "0.10.20.30",
            "10.0.0.1",
            "10.255.255.254",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "169.254.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.254",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "239.255.255.255",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:93.184.216.34",
            "::127.0.0.1",
            "64:ff9b::127.0.0.1",
            "64:ff9b:1::10.0.0.1",
            "100::1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:0001::",
            "fc00::1",
            "fd00::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
        ];
        for raw in blocked {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(!is_globally_routable(ip), "must reject {raw}");
        }
        for allowed in [
            "93.184.216.34",
            "1.1.1.1",
            "8.8.8.8",
            "2606:2800:220:1:248:1893:25c8:1946",
        ] {
            let ip: IpAddr = allowed.parse().unwrap();
            assert!(is_globally_routable(ip), "must allow {allowed}");
        }
    }

    struct HangingResolver;
    impl HostResolver for HangingResolver {
        fn resolve<'a>(&'a self, _host: &'a str, _port: u16) -> ResolveFuture<'a> {
            Box::pin(std::future::pending())
        }
    }

    #[tokio::test]
    async fn a_hanging_dns_lookup_is_abandoned() {
        let lookup = validate_and_resolve("https://slow.example.test/ev", &HangingResolver, false);
        let result = tokio::time::timeout(DNS_TIMEOUT + Duration::from_secs(2), lookup).await;
        assert_eq!(
            result.expect("lookup outlived its deadline").unwrap_err(),
            "connect.error.webhook_host_unresolved"
        );
    }

    #[tokio::test]
    async fn validate_and_resolve_pins_global_and_rejects_mixed_answers() {
        let ok = FixedResolver(vec!["93.184.216.34".parse().unwrap()]);
        let target = validate_and_resolve("https://hooks.example.test/events", &ok, false)
            .await
            .unwrap();
        assert_eq!(
            target.pinned_addrs,
            vec!["93.184.216.34:443".parse().unwrap()]
        );

        let mixed = FixedResolver(vec![
            "93.184.216.34".parse().unwrap(),
            "169.254.169.254".parse().unwrap(),
        ]);
        assert_eq!(
            validate_and_resolve("https://hooks.example.test/events", &mixed, false)
                .await
                .unwrap_err(),
            "connect.error.webhook_ssrf_blocked"
        );
        assert_eq!(
            validate_and_resolve("http://hooks.example.test/events", &ok, false)
                .await
                .unwrap_err(),
            "connect.error.webhook_https_required"
        );
    }
}
