//! `ragon-fetch --public-only`: a fetch asked for by someone else than this machine's user.
//!
//! The model gate fetches pages for its API clients. Such a fetch must not reach what only this
//! machine can reach: its own services, the local network, the overlay. The addresses are checked
//! where the connection is made, so a name that resolves differently the second time, or a redirect
//! to a private address, is refused too.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// What a refused fetch says.
pub const NOT_PUBLIC: &str = "the address is not a public one";

/// Whether an address belongs to the public internet, and not to this machine or its networks.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a >= 224 // multicast, reserved, broadcast
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (a == 100 && (b & 0xc0) == 64) // carrier-grade NAT, the overlay's range
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b & 0xfe) == 18)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let s = ip.segments();
    let embedded = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    // NAT64: the IPv4 address the network's gateway will connect to.
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return public_v4(embedded(s[6], s[7]));
    }
    (s[0] & 0xe000) == 0x2000 // the one range given out for the public internet
        && !(s[0] == 0x2001 && s[1] < 0x200) // Teredo, ORCHID and other special uses
        && !(s[0] == 0x2001 && s[1] == 0xdb8)
        && !(s[0] == 0x3fff && s[1] < 0x1000)
        && (s[0] != 0x2002 || public_v4(embedded(s[1], s[2])))
}

/// Whether an address, though a public one, is this machine's own or on its own network: a machine
/// can have a public address, and with IPv6 its neighbours usually do.
fn own_network(ip: IpAddr) -> bool {
    let any: IpAddr = if ip.is_ipv4() {
        Ipv4Addr::UNSPECIFIED.into()
    } else {
        Ipv6Addr::UNSPECIFIED.into()
    };
    // Connecting a datagram socket sends nothing; it picks the address this machine would use.
    let local = UdpSocket::bind((any, 0)).and_then(|socket| {
        socket.connect((ip, 9))?;
        socket.local_addr()
    });
    match (local.map(|address| address.ip()), ip) {
        (Ok(IpAddr::V4(own)), IpAddr::V4(ip)) => own == ip,
        (Ok(IpAddr::V6(own)), IpAddr::V6(ip)) => own.segments()[..4] == ip.segments()[..4],
        _ => false,
    }
}

/// The addresses of `host:port`, all of them public.
fn public_addresses(netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
    let found: Vec<SocketAddr> = netloc.to_socket_addrs()?.collect();
    if found
        .iter()
        .any(|address| !is_public(address.ip()) || own_network(address.ip()))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            NOT_PUBLIC,
        ));
    }
    Ok(found)
}

/// The guard of one fetch, and whether it refused an address.
#[derive(Clone, Default)]
pub struct PublicOnly {
    refused: Arc<AtomicBool>,
}

impl PublicOnly {
    /// Whether an address was refused.
    pub fn refused(&self) -> bool {
        self.refused.load(Ordering::Relaxed)
    }

    fn check(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        let found = public_addresses(netloc);
        if let Err(error) = &found
            && error.kind() == std::io::ErrorKind::PermissionDenied
        {
            self.refused.store(true, Ordering::Relaxed);
        }
        found
    }

    /// Checks an address before a proxy is asked for it, since then the proxy, not this machine,
    /// makes the connection. A name only the proxy can resolve is left to it, unless it is one of
    /// a local network (no dot in it, or `.local`, `.internal`, `.lan`, `.home.arpa`).
    pub fn check_proxied(&self, url: &str) -> Result<(), String> {
        let refuse = || {
            self.refused.store(true, Ordering::Relaxed);
            Err(NOT_PUBLIC.to_string())
        };
        let parsed = ureq::get(url)
            .request_url()
            .map_err(|error| format!("request failed: {error}"))?;
        let host = parsed.host().trim_end_matches('.').to_ascii_lowercase();
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let literal = bare.parse::<IpAddr>().is_ok();
        let local = [".local", ".internal", ".lan", ".home.arpa", ".localhost"];
        if !literal && (!bare.contains('.') || local.iter().any(|end| bare.ends_with(end))) {
            return refuse();
        }
        let netloc = if bare.contains(':') {
            format!("[{bare}]:80")
        } else {
            format!("{bare}:80")
        };
        match self.check(&netloc) {
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => refuse(),
            _ => Ok(()),
        }
    }
}

impl ureq::Resolver for PublicOnly {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        self.check(netloc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_of_the_public_internet_are_public() {
        for ip in [
            "1.1.1.1",
            "93.184.215.14",
            "100.63.0.1",
            "100.128.0.1",
            "172.32.0.1",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
            "2002:101:101::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "127.8.8.8",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::7f00:1",
            "64:ff9b::7f00:1",
            "64:ff9b::a00:1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::1",
            "2002:c0a8:101::1",
            "fc00::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        // The last address of the overlay range.
        assert!(!is_public(Ipv4Addr::new(100, 127, 255, 254).into()));
    }

    #[test]
    fn a_name_of_this_machine_is_refused_where_it_is_resolved() {
        use ureq::Resolver;
        for netloc in ["localhost:80", "127.0.0.1:80", "[::1]:80"] {
            let guard = PublicOnly::default();
            assert!(!guard.refused());
            let error = guard.resolve(netloc).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(guard.refused(), "{netloc}");
        }
    }

    #[test]
    fn a_proxy_is_not_asked_for_a_private_address() {
        for url in [
            "http://127.0.0.1/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://[::1]:8000/",
            "http://user@10.0.0.1/",
            "http://localhost/",
            "http://localhost./",
            "http://router/",
            "http://printer.local/x",
        ] {
            let guard = PublicOnly::default();
            assert!(guard.check_proxied(url).is_err(), "{url}");
            assert!(guard.refused(), "{url}");
        }
        // Not resolvable here: the proxy decides.
        let guard = PublicOnly::default();
        assert_eq!(guard.check_proxied("http://page.invalid/"), Ok(()));
        assert!(!guard.refused());
    }
}
