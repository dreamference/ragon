//! `ragon-fetch --public-only`: a fetch asked for by someone else than this machine's user.
//!
//! The model gate fetches pages for its API clients. Such a fetch must not reach what only this
//! machine can reach: its own services, the local network, the overlay. The addresses are checked
//! where the connection is made, so a name that resolves differently the second time, or a redirect
//! to a private address, is refused too. A client's domain lists are kept at every step as well.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, OnceLock};

/// What a refused fetch says.
pub const NOT_PUBLIC: &str = "the address is not a public one";
pub const NOT_ALLOWED: &str = "the address is outside the domains this fetch may use";
pub const PROXIED: &str = "a public-only fetch cannot go through this machine's proxy";
const OWN_UNKNOWN: &str =
    "this machine's own networks cannot be read, so no address is known to be public";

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

/// One of this machine's own addresses and how many of its leading bits name the network it is on;
/// None when the system did not say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Network {
    address: IpAddr,
    prefix: Option<u32>,
}

impl Network {
    fn contains(&self, ip: IpAddr) -> bool {
        // The bits in which the two differ, moved to the top of 128.
        let (differ, width) = match (self.address, ip) {
            (IpAddr::V4(own), IpAddr::V4(ip)) => {
                (u128::from(own.to_bits() ^ ip.to_bits()) << 96, 32)
            }
            (IpAddr::V6(own), IpAddr::V6(ip)) => (own.to_bits() ^ ip.to_bits(), 128),
            _ => return false,
        };
        differ.leading_zeros() >= self.prefix.unwrap_or(0).min(width)
    }
}

/// The addresses a connection to `ip` can end at: itself, and the IPv4 address inside it.
fn reached(ip: IpAddr) -> [IpAddr; 2] {
    let IpAddr::V6(v6) = ip else { return [ip, ip] };
    let s = v6.segments();
    let embedded =
        |high: u16, low: u16| IpAddr::V4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)));
    let inner = match v6.to_ipv4_mapped() {
        Some(v4) => IpAddr::V4(v4),
        None if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] => embedded(s[6], s[7]),
        None if s[0] == 0x2002 => embedded(s[1], s[2]),
        None => ip,
    };
    [ip, inner]
}

/// Every address of this machine's interfaces with its network, and the far end of each
/// point-to-point link.
#[cfg(unix)]
fn own_networks() -> std::io::Result<Vec<Network>> {
    let mut first: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `first` is a valid place for the list's head.
    if unsafe { libc::getifaddrs(&mut first) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut found = Vec::new();
    let mut next = first;
    while !next.is_null() {
        // SAFETY: a non-null entry of the list `getifaddrs` made, which is freed after the loop. Its
        // addresses are null or point to a `sockaddr` of the family it says.
        let entry = unsafe { &*next };
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let far = entry.ifa_ifu;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let far = entry.ifa_dstaddr;
        let (own, mask) = unsafe { (ip_of(entry.ifa_addr), mask_of(entry)) };
        if let Some(address) = own {
            found.push(Network {
                address,
                prefix: mask,
            });
        }
        if entry.ifa_flags & libc::IFF_POINTOPOINT as libc::c_uint != 0
            && let Some(address) = unsafe { ip_of(far) }
        {
            found.push(Network {
                address,
                prefix: Some(128),
            });
        }
        next = entry.ifa_next;
    }
    // SAFETY: the list `getifaddrs` made, not used after this.
    unsafe { libc::freeifaddrs(first) };
    Ok(found)
}

/// The IP address in a socket address; None for null and for another family.
///
/// # Safety
/// `address` is null or points to a whole socket address of the family it names.
#[cfg(unix)]
unsafe fn ip_of(address: *const libc::sockaddr) -> Option<IpAddr> {
    if address.is_null() {
        return None;
    }
    unsafe {
        match i32::from((*address).sa_family) {
            libc::AF_INET => {
                let v4 = std::ptr::read_unaligned(address.cast::<libc::sockaddr_in>());
                Some(Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)).into())
            }
            libc::AF_INET6 => {
                let v6 = std::ptr::read_unaligned(address.cast::<libc::sockaddr_in6>());
                Some(Ipv6Addr::from(v6.sin6_addr.s6_addr).into())
            }
            _ => None,
        }
    }
}

/// The length of an interface address's network mask.
///
/// # Safety
/// `entry` is one of the list `getifaddrs` made, its address not null.
#[cfg(unix)]
unsafe fn mask_of(entry: &libc::ifaddrs) -> Option<u32> {
    if entry.ifa_netmask.is_null() || entry.ifa_addr.is_null() {
        return None;
    }
    // macOS shortens a mask and may leave its family out: the address's family is the right one,
    // and `sa_len` says how much of the mask is there.
    let family = i32::from(unsafe { (*entry.ifa_addr).sa_family });
    let (offset, most) = match family {
        libc::AF_INET => (std::mem::offset_of!(libc::sockaddr_in, sin_addr), 4),
        libc::AF_INET6 => (std::mem::offset_of!(libc::sockaddr_in6, sin6_addr), 16),
        _ => return None,
    };
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let there = most;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let there = usize::from(unsafe { (*entry.ifa_netmask).sa_len })
        .saturating_sub(offset)
        .min(most);
    let bytes =
        unsafe { std::slice::from_raw_parts(entry.ifa_netmask.cast::<u8>().add(offset), there) };
    Some(bytes.iter().map(|byte| byte.leading_ones()).sum())
}

/// Not read on this system, so nothing is fetched there with `--public-only`.
#[cfg(not(unix))]
fn own_networks() -> std::io::Result<Vec<Network>> {
    Err(std::io::ErrorKind::Unsupported.into())
}

fn denied(why: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, why)
}

/// Checks that every address is public and none is this machine's or on one of its networks. When
/// those cannot be told, no address passes.
fn check_public(found: &[SocketAddr], own: std::io::Result<Vec<Network>>) -> std::io::Result<()> {
    // One network whose size is unknown is enough: an address beside it could be on it.
    let known = |own: &Vec<Network>| !own.is_empty() && own.iter().all(|one| one.prefix.is_some());
    let own = own.ok().filter(known);
    let own = own.ok_or_else(|| denied(OWN_UNKNOWN))?;
    let public = |address: &SocketAddr| {
        is_public(address.ip())
            && !reached(address.ip())
                .iter()
                .any(|ip| own.iter().any(|network| network.contains(*ip)))
    };
    if found.iter().all(public) {
        Ok(())
    } else {
        Err(denied(NOT_PUBLIC))
    }
}

/// Which hosts a fetch may ask, redirects included. An entry is a domain and covers its subdomains;
/// as in the Messages API, one with a path covers no address to fetch.
#[derive(Clone, Debug, Default)]
pub struct Domains {
    pub allowed: Vec<String>,
    pub blocked: Vec<String>,
}

impl Domains {
    fn permit(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let covers = |entry: &String| {
            // A slash alone is no path: `docs.example/` is the host, as the gate reads it too.
            let domain = entry
                .strip_suffix('/')
                .unwrap_or(entry)
                .to_ascii_lowercase();
            host.strip_suffix(domain.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        };
        if self.allowed.is_empty() {
            !self.blocked.iter().any(covers)
        } else {
            self.allowed.iter().any(covers)
        }
    }
}

/// Why a guard refused an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It is this machine's, on its networks, or not a public one.
    NotPublic,
    /// The domain lists leave it out.
    NotAllowed,
    /// A proxy would make the connection, to an address this machine cannot check.
    Proxied,
}

/// The guard of one fetch, and why it refused an address.
#[derive(Clone, Default)]
pub struct PublicOnly {
    refused: Arc<OnceLock<Refused>>,
    domains: Domains,
    #[cfg(test)]
    pub(crate) internet: Option<Arc<Internet>>,
}

/// The internet of a test: what its names resolve to, and the server that stands for all of it.
#[cfg(test)]
pub(crate) struct Internet {
    pub names: Vec<(&'static str, &'static str)>,
    pub server: SocketAddr,
}

impl PublicOnly {
    /// A guard that also keeps to domain lists.
    pub fn within(domains: Domains) -> Self {
        Self {
            domains,
            ..Self::default()
        }
    }

    /// Why an address was refused; None when none was.
    pub fn refused(&self) -> Option<Refused> {
        self.refused.get().copied()
    }

    fn refuse<T>(&self, why: Refused, words: &str) -> Result<T, String> {
        let _ = self.refused.set(why);
        Err(words.to_string())
    }

    /// Checks an address before it is requested, each redirect's too: its host against the domain
    /// lists, and that no proxy would be asked for it. A proxy makes the connection itself, to an
    /// address of its own finding, so with one nothing here can promise a public address.
    pub fn check_url(&self, url: &str, env: impl Fn(&str) -> Option<String>) -> Result<(), String> {
        let parsed = ureq::get(url)
            .request_url()
            .map_err(|error| format!("request failed: {error}"))?;
        if !self.domains.permit(parsed.host()) {
            return self.refuse(Refused::NotAllowed, NOT_ALLOWED);
        }
        if crate::proxy_for(url, env)?.is_some() {
            return self.refuse(Refused::Proxied, PROXIED);
        }
        Ok(())
    }

    fn look_up(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        #[cfg(test)]
        if let Some(internet) = &self.internet {
            let (host, _) = netloc.rsplit_once(':').unwrap_or((netloc, ""));
            let named = internet.names.iter().find(|(name, _)| *name == host);
            if let Some((_, address)) = named {
                return Ok(vec![SocketAddr::new(address.parse().unwrap(), 80)]);
            }
        }
        Ok(netloc.to_socket_addrs()?.collect())
    }
}

impl ureq::Resolver for PublicOnly {
    /// The addresses of `host:port`, all of them public: ureq connects to these and no others.
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        let found = self.look_up(netloc)?;
        if let Err(error) = check_public(&found, own_networks()) {
            let _ = self.refused.set(Refused::NotPublic);
            return Err(error);
        }
        #[cfg(test)]
        if let Some(internet) = &self.internet {
            return Ok(vec![internet.server]);
        }
        Ok(found)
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

    fn network(address: &str, prefix: u32) -> Network {
        Network {
            address: address.parse().unwrap(),
            prefix: Some(prefix),
        }
    }

    fn check(ip: &str, own: &[Network]) -> std::io::Result<()> {
        check_public(
            &[SocketAddr::new(ip.parse().unwrap(), 80)],
            Ok(own.to_vec()),
        )
    }

    #[test]
    fn a_public_address_on_a_network_of_this_machine_is_refused() {
        let own = [
            network("127.0.0.1", 8),
            network("93.184.215.14", 24),
            network("52.10.0.9", 20),
            network("2606:4700:10::7", 48),
            network("1.1.1.1", 128), // the far end of a link
        ];
        for ip in [
            "93.184.215.14",
            "93.184.215.200",
            "52.10.15.1",
            "2606:4700:10:ffff::1", // another /64 of the same network
            "::ffff:93.184.215.9",
            "64:ff9b::5db8:d701", // 93.184.215.1 behind NAT64
            "2002:5db8:d701::1",
            "1.1.1.1",
        ] {
            let error = check(ip, &own).unwrap_err();
            assert_eq!(error.to_string(), NOT_PUBLIC, "{ip}");
        }
        for ip in ["93.184.216.1", "52.10.16.1", "2606:4700:11::1", "1.1.1.2"] {
            assert!(check(ip, &own).is_ok(), "{ip}");
        }
        // One bad address among the answers is enough.
        let mixed: Vec<SocketAddr> = ["1.0.0.1:80", "93.184.215.9:80"]
            .iter()
            .map(|address| address.parse().unwrap())
            .collect();
        assert!(check_public(&mixed, Ok(own.to_vec())).is_err());
    }

    #[test]
    fn nothing_is_public_while_the_own_networks_are_unknown() {
        let public: Vec<SocketAddr> = vec!["1.1.1.1:80".parse().unwrap()];
        // An interface without its mask, beside others that have theirs.
        let bare = Network {
            address: "93.184.215.14".parse().unwrap(),
            prefix: None,
        };
        for own in [
            Err(std::io::Error::other("no list")),
            Ok(Vec::new()),
            Ok(vec![bare]),
            Ok(vec![network("127.0.0.1", 8), bare]),
        ] {
            let error = check_public(&public, own).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(error.to_string(), OWN_UNKNOWN);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_own_networks_are_the_interfaces_ones() {
        let own = own_networks().unwrap();
        assert!(own.contains(&network("127.0.0.1", 8)), "{own:?}");
        // The address this machine would use for the internet, when it has one.
        let used = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|socket| {
            socket.connect("1.1.1.1:9")?;
            socket.local_addr()
        });
        if let Ok(used) = used {
            assert!(own.iter().any(|one| one.address == used.ip()), "{own:?}");
        }
        let sized = |one: &Network| one.prefix.is_some_and(|prefix| prefix > 0);
        assert!(own.iter().all(sized), "{own:?}");
    }

    #[test]
    fn a_name_of_this_machine_is_refused_where_it_is_resolved() {
        use ureq::Resolver;
        for netloc in ["localhost:80", "127.0.0.1:80", "[::1]:80"] {
            let guard = PublicOnly::default();
            assert_eq!(guard.refused(), None);
            let error = guard.resolve(netloc).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(guard.refused(), Some(Refused::NotPublic), "{netloc}");
        }
    }

    #[test]
    fn a_fetch_that_a_proxy_would_make_is_refused() {
        let proxy = |name: &str| {
            let value = match name {
                "https_proxy" => "http://127.0.0.1:3128",
                "no_proxy" => "direct.example",
                _ => return None,
            };
            Some(value.to_string())
        };
        let guard = PublicOnly::default();
        for url in ["http://page.example/", "https://direct.example/"] {
            assert_eq!(guard.check_url(url, proxy), Ok(()), "{url}");
        }
        let refused = guard.check_url("https://page.example/", proxy);
        assert_eq!(refused, Err(PROXIED.to_string()));
        assert_eq!(guard.refused(), Some(Refused::Proxied));
    }

    #[test]
    fn a_domain_covers_itself_and_its_subdomains() {
        let list = |entries: &[&str]| entries.iter().map(|one| one.to_string()).collect();
        let allowed = Domains {
            allowed: list(&["Docs.example", "other.example/part", "slash.example/"]),
            blocked: Vec::new(),
        };
        let blocked = Domains {
            allowed: Vec::new(),
            blocked: list(&["docs.example", "other.example/part", "slash.example/"]),
        };
        for (host, covered) in [
            ("docs.example", true),
            ("DOCS.example.", true),
            ("a.b.docs.example", true),
            ("mydocs.example", false),
            ("docs.example.evil.test", false),
            ("other.example", false),
            ("slash.example", true),
            ("a.slash.example", true),
        ] {
            assert_eq!(allowed.permit(host), covered, "{host}");
            assert_eq!(blocked.permit(host), !covered, "{host}");
        }
        assert!(Domains::default().permit("any.example"));
    }
}
