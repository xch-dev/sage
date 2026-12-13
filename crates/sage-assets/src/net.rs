//! Keeps downloads of untrusted URLs, such as an NFT's URIs, from reaching the local machine or
//! network. An NFT can be sent to anyone, and its URIs are fetched automatically, so otherwise it
//! could probe the user's LAN or local services.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

use reqwest::{
    ClientBuilder, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    redirect::Policy,
};
use thiserror::Error;
use url::Host;

/// How many redirects a download follows, as reqwest does by default.
const MAX_REDIRECTS: usize = 10;

/// A download was refused because its host is, or resolves to, an address that isn't public.
#[derive(Debug, Clone, Error)]
#[error("refusing to connect to {host}, which is at the non-public address {ip}")]
pub struct ForbiddenAddress {
    pub host: String,
    pub ip: IpAddr,
}

/// A client builder that only connects to public addresses. Every host name is checked when it's
/// resolved, and a URL whose host is an IP address (which isn't resolved) is checked when it's
/// requested or redirected to. Requests made with the client still have to check their own URL
/// with [`check_public_url`].
///
/// Proxies are turned off, since a proxy would resolve the host itself and skip the check.
pub(crate) fn public_client_builder() -> ClientBuilder {
    ClientBuilder::new()
        .dns_resolver(Arc::new(PublicResolver))
        .no_proxy()
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                return attempt.error("too many redirects");
            }

            match check_public_url(attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(error) => attempt.error(error),
            }
        }))
}

/// Refuses a URL whose host is an IP address that isn't public. Host names are checked by
/// [`PublicResolver`] instead, when they're resolved.
pub(crate) fn check_public_url(url: &Url) -> Result<(), ForbiddenAddress> {
    let ip = match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        Some(Host::Domain(_)) | None => return Ok(()),
    };

    if !is_public_download_ip(ip) {
        return Err(ForbiddenAddress {
            host: ip.to_string(),
            ip,
        });
    }

    Ok(())
}

/// Whether a download may connect to an address: anything public, plus the benchmarking range
/// (198.18.0.0/15). That range isn't a LAN, and proxies such as Clash and Surge resolve every
/// name into it ("fake IP" DNS), so refusing it would stop every download for their users.
fn is_public_download_ip(ip: IpAddr) -> bool {
    let ipv4 = match ip {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(ip) => ip.to_ipv4_mapped(),
    };

    let is_benchmarking = ipv4.is_some_and(|ip| {
        let [first, second, ..] = ip.octets();
        first == 198 && matches!(second, 18 | 19)
    });

    is_benchmarking || !is_forbidden_ip(ip, false)
}

/// Resolves host names with the system resolver, and only returns their public addresses, so
/// those are the only ones connected to. A name with none is refused.
#[derive(Debug, Clone, Copy)]
struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str();
            let addrs = tokio::net::lookup_host((host, 0)).await?;
            let public = public_addrs(host, addrs)?;
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// The addresses a host name resolved to that a download may connect to. A name with none is
/// refused, unless it didn't resolve to anything at all, which connecting reports instead.
fn public_addrs(
    host: &str,
    addrs: impl IntoIterator<Item = SocketAddr>,
) -> Result<Vec<SocketAddr>, ForbiddenAddress> {
    let (public, refused): (Vec<SocketAddr>, Vec<SocketAddr>) = addrs
        .into_iter()
        .partition(|addr| is_public_download_ip(addr.ip()));

    if public.is_empty()
        && let Some(addr) = refused.first()
    {
        return Err(ForbiddenAddress {
            host: host.to_string(),
            ip: addr.ip(),
        });
    }

    Ok(public)
}

/// Whether an address is loopback, private, link-local, or otherwise not a public destination.
/// Loopback addresses are allowed if `allow_loopback` is set.
pub fn is_forbidden_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(ip) => is_forbidden_ipv4(ip, allow_loopback),
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_forbidden_ipv4(mapped, allow_loopback);
            }

            is_forbidden_ipv6(ip, allow_loopback)
        }
    }
}

fn is_forbidden_ipv4(ip: Ipv4Addr, allow_loopback: bool) -> bool {
    if ip.is_loopback() {
        return !allow_loopback;
    }

    let [first, second, third, _] = ip.octets();
    ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        // "This network" (0.0.0.0/8), CGNAT (100.64.0.0/10), IETF protocol
        // assignments (192.0.0.0/24), deprecated 6to4 relay (192.88.99.0/24),
        // benchmark testing (198.18.0.0/15), and reserved space (240.0.0.0/4).
        || first == 0
        || (first == 100 && (second & 0xc0) == 64)
        || (first == 192 && second == 0 && third == 0)
        || (first == 192 && second == 88 && third == 99)
        || (first == 198 && matches!(second, 18 | 19))
        || first >= 240
}

fn is_forbidden_ipv6(ip: Ipv6Addr, allow_loopback: bool) -> bool {
    if ip.is_loopback() {
        return !allow_loopback;
    }

    // NAT64's well-known prefix (64:ff9b::/96) embeds an IPv4 address, which DNS64 uses to give
    // IPv4-only hosts an IPv6 address. It's as public as the address it embeds.
    if let [0x0064, 0xff9b, 0, 0, 0, 0, high, low] = ip.segments() {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        return is_forbidden_ipv4(Ipv4Addr::new(a, b, c, d), allow_loopback);
    }

    let segments = ip.segments();
    let first = segments[0];

    ip.is_unspecified()
        || ip.is_multicast()
        // IPv4-compatible addresses (::/96) are not public IPv6 destinations.
        || segments[..6].iter().all(|segment| *segment == 0)
        // Unique-local (fc00::/7), link-local (fe80::/10), and deprecated
        // site-local (fec0::/10) addresses.
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        || (first & 0xffc0) == 0xfec0
        // Discard-only (100::/64), Teredo (2001::/32), ORCHIDv2
        // (2001:20::/28), documentation (2001:db8::/32), and 6to4 (2002::/16).
        || (first == 0x0100
            && segments[1] == 0
            && segments[2] == 0
            && segments[3] == 0)
        || (first == 0x2001 && segments[1] == 0)
        || (first == 0x2001 && (segments[1] & 0xfff0) == 0x0020)
        || (first == 0x2001 && segments[1] == 0x0db8)
        || first == 0x2002
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forbidden(host: &str) -> bool {
        is_forbidden_ip(host.parse().unwrap(), false)
    }

    #[test]
    fn rejects_non_public_addresses() {
        for host in [
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.0.0.1",
            "192.88.99.1",
            "192.168.1.1",
            "198.18.0.1",
            "203.0.113.1",
            "240.0.0.1",
            "::",
            "::1",
            "::10.0.0.1",
            "::ffff:10.0.0.1",
            "fc00::1",
            "fe80::1",
            "fec0::1",
            "100::1",
            "2001::1",
            "2001:20::1",
            "2001:db8::1",
            "2002:c0a8:1::",
            "64:ff9b::c0a8:101",
            "64:ff9b::7f00:1",
        ] {
            assert!(forbidden(host), "expected {host} to be rejected");
        }
    }

    #[test]
    fn accepts_public_addresses() {
        for host in [
            "1.1.1.1",
            "8.8.8.8",
            "104.16.0.1",
            "2606:4700::1111",
            "64:ff9b::101:101",
        ] {
            assert!(!forbidden(host), "expected {host} to be accepted");
        }
    }

    #[test]
    fn loopback_is_only_allowed_when_asked_for() {
        assert!(is_forbidden_ip("127.0.0.1".parse().unwrap(), false));
        assert!(!is_forbidden_ip("127.0.0.1".parse().unwrap(), true));
        assert!(is_forbidden_ip("::1".parse().unwrap(), false));
        assert!(!is_forbidden_ip("::1".parse().unwrap(), true));

        assert!(is_forbidden_ip("10.0.0.1".parse().unwrap(), true));
        assert!(is_forbidden_ip("169.254.169.254".parse().unwrap(), true));
    }

    #[test]
    fn checks_ip_literal_urls() {
        for url in [
            "http://127.0.0.1/a.png",
            "https://192.168.1.1/",
            "http://[::1]:8080/",
            "http://[::ffff:10.0.0.1]/",
            // The URL parser normalizes other spellings of an IPv4 address.
            "http://2130706433/",
            "http://0x7f.1/",
        ] {
            assert!(
                check_public_url(&Url::parse(url).unwrap()).is_err(),
                "expected {url} to be rejected"
            );
        }

        for url in [
            "https://1.1.1.1/",
            "https://[2606:4700::1111]/",
            // Host names are checked when they're resolved instead.
            "http://localhost/",
            "https://example.com/",
        ] {
            assert!(
                check_public_url(&Url::parse(url).unwrap()).is_ok(),
                "expected {url} to be accepted"
            );
        }
    }

    #[test]
    fn downloads_allow_the_benchmarking_range() {
        for ip in ["198.18.0.1", "198.19.255.254", "::ffff:198.18.0.1"] {
            assert!(forbidden(ip), "{ip} is still forbidden for apps");
            assert!(
                is_public_download_ip(ip.parse().unwrap()),
                "expected {ip} to be allowed"
            );
        }

        for ip in ["198.17.255.255", "198.20.0.1"] {
            assert!(is_public_download_ip(ip.parse().unwrap()));
        }

        for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "fc00::1"] {
            assert!(
                !is_public_download_ip(ip.parse().unwrap()),
                "expected {ip} to be refused"
            );
        }

        assert!(check_public_url(&Url::parse("http://198.18.0.1/").unwrap()).is_ok());
    }

    #[test]
    fn resolved_names_only_connect_to_public_addresses() {
        let addr = |ip: &str| SocketAddr::new(ip.parse().unwrap(), 0);

        assert_eq!(
            public_addrs("a", [addr("10.0.0.1"), addr("1.2.3.4"), addr("::1")]).unwrap(),
            [addr("1.2.3.4")]
        );
        assert_eq!(
            public_addrs("a", [addr("198.18.0.1"), addr("fc00::1")]).unwrap(),
            [addr("198.18.0.1")]
        );
        assert!(public_addrs("a", [addr("127.0.0.1"), addr("192.168.1.1")]).is_err());
        assert!(public_addrs("a", []).unwrap().is_empty());
    }

    #[tokio::test]
    async fn resolver_refuses_names_for_non_public_addresses() {
        let error = PublicResolver
            .resolve("localhost".parse().unwrap())
            .await
            .err()
            .expect("localhost resolves to a loopback address");

        assert!(error.downcast_ref::<ForbiddenAddress>().is_some());
    }
}
