//! Where a request comes from: whom the limits on wrong passwords count as one, and whether that is this computer (RFC 0005
//! sections 2 and 3).

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::extract::ConnectInfo;
use axum::http::{header, Extensions, HeaderMap, HeaderName};

use crate::refusals::UNKNOWN;

/// Where a request comes from and whether the web UI made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Client {
    pub address: Address,
    /// `ui` or `api`, as the logs write it.
    pub via: &'static str,
}

/// The other end of the connection, `None` without a socket. An IPv4 address in the form of IPv6 is that IPv4 address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Address(Option<IpAddr>);

impl Address {
    pub fn of(request: &Extensions) -> Self {
        Self::of_ip(request.get::<ConnectInfo<SocketAddr>>().map(|peer| peer.0.ip()))
    }

    pub(super) fn of_ip(ip: Option<IpAddr>) -> Self {
        Self(ip.map(|ip| ip.to_canonical()))
    }

    /// As the logs write it.
    pub fn text(self) -> String {
        self.0.map_or_else(|| UNKNOWN.to_string(), |ip| ip.to_string())
    }

    /// All addresses one computer can choose from: a network of 64 bits for IPv6, and the address itself for IPv4.
    pub fn network(self) -> Self {
        Self(self.0.map(|ip| match ip {
            IpAddr::V4(_) => ip,
            IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() & (u128::MAX << 64)).into(),
        }))
    }

    /// Does the person who asks sit at this computer? The peer and the `Host` header say so, and no proxy says that it passed the
    /// request on. One that does not say it cannot be told from a person here.
    pub fn is_this_computer(self, headers: &HeaderMap) -> bool {
        const FORWARDED: [HeaderName; 2] = [header::FORWARDED, HeaderName::from_static("x-forwarded-for")];
        self.0.is_some_and(|ip| ip.is_loopback())
            && is_for_this_computer(headers)
            && !FORWARDED.iter().any(|name| headers.contains_key(name))
    }
}

/// Is the request addressed to a loopback name (its `Host` header)? Exactly these: the rest of 127.0.0.0/8 is not. A page of
/// another site that reaches this port sends its own name (DNS rebinding).
pub(crate) fn is_for_this_computer(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    matches!(host_name(host).as_str(), "127.0.0.1" | "localhost" | "::1")
}

/// The name in a `Host` header: `::1` of `[::1]:8080`, `localhost` of `localhost:8080`.
fn host_name(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    match host.split_once(':') {
        Some((name, port)) if !port.contains(':') => name.to_string(),
        _ => host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(ip: &str) -> Address {
        Address::of_ip(Some(ip.parse().unwrap()))
    }

    #[test]
    fn the_name_in_a_host_header() {
        assert_eq!(host_name("[::1]:8080"), "::1");
        assert_eq!(host_name("localhost:8080"), "localhost");
        assert_eq!(host_name(" 127.0.0.1 "), "127.0.0.1");
        assert_eq!(host_name("::1"), "::1");
        assert_eq!(host_name(""), "");
    }

    #[test]
    fn one_computer_is_one_address_also_when_it_has_many() {
        assert_eq!(address("::ffff:192.0.2.7"), address("192.0.2.7"));
        assert_eq!(address("::ffff:192.0.2.7").text(), "192.0.2.7");
        assert_ne!(address("192.0.2.7").network(), address("192.0.2.8").network());
        assert_eq!(address("2001:db8:1:2::7").network(), address("2001:db8:1:2:ffff:1:2:3").network());
        assert_ne!(address("2001:db8:1:2::7").network(), address("2001:db8:1:3::7").network());
        assert_eq!(Address(None).text(), "unknown");
    }

    #[test]
    fn this_computer_is_a_loopback_peer_and_name_and_no_proxy_that_says_so() {
        let of = |pairs: &[(&'static str, &str)]| -> HeaderMap {
            pairs.iter().map(|(name, value)| (HeaderName::from_static(name), value.parse().unwrap())).collect()
        };
        let here = of(&[("host", "localhost:8080")]);
        for peer in ["127.0.0.1", "127.8.8.8", "::1", "::ffff:127.0.0.1"] {
            assert!(address(peer).is_this_computer(&here), "{peer}");
        }
        for peer in ["192.0.2.7", "2001:db8::7", "::ffff:192.0.2.7"] {
            assert!(!address(peer).is_this_computer(&here), "{peer}");
        }
        assert!(!Address(None).is_this_computer(&here), "nobody knows where it comes from");
        for passed_on in [
            of(&[("host", "node.example:8080")]),
            of(&[]),
            of(&[("host", "localhost"), ("x-forwarded-for", "192.0.2.7")]),
            of(&[("host", "localhost"), ("forwarded", "for=192.0.2.7")]),
        ] {
            assert!(!address("127.0.0.1").is_this_computer(&passed_on), "{passed_on:?}");
        }
    }
}
