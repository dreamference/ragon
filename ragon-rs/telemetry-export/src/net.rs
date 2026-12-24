//! Which addresses may be a collector, and the one way to reach one.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

/// The resolver and the network. A trait, because a test's collector is on this machine and an
/// address of this machine is refused.
pub trait Net: Send + Sync {
    fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<IpAddr>>;
    fn connect(&self, to: SocketAddr, timeout: Duration) -> io::Result<TcpStream>;
}

pub struct System;

impl Net for System {
    fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<IpAddr>> {
        if let Ok(ip) = host.parse() {
            return Ok(vec![ip]);
        }
        Ok((host, port).to_socket_addrs()?.map(|a| a.ip()).collect())
    }

    /// To exactly this address: no proxy, no other answer of the resolver.
    fn connect(&self, to: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        let stream = TcpStream::connect_timeout(&to, timeout)?;
        if stream.peer_addr()? != to {
            return Err(io::Error::other("connected to another address"));
        }
        Ok(stream)
    }
}

/// Why an address cannot be a collector's, or `None`.
pub fn forbidden(ip: IpAddr) -> Option<&'static str> {
    let ip = plain(ip);
    if let Some(why) = by_range(ip) {
        return Some(why);
    }
    // Only an address of this machine can be bound; any other failure leaves it to the connection.
    UdpSocket::bind((ip, 0))
        .is_ok()
        .then_some("an address of this node itself")
}

/// The IPv4 address inside an IPv6 one that stands for it (mapped, or through NAT64).
fn plain(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = ip else { return ip };
    if let Some(v4) = v6.to_ipv4_mapped() {
        return v4.into();
    }
    match v6.segments() {
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
            Ipv4Addr::from(u32::from(high) << 16 | u32::from(low)).into()
        }
        _ => ip,
    }
}

fn by_range(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            match () {
                _ if v4.is_loopback() => Some("a loopback address"),
                _ if v4.is_link_local() => Some("a link-local or metadata address"),
                _ if v4 == Ipv4Addr::new(168, 63, 129, 16) => Some("a metadata address"),
                _ if a == 100 && (64..128).contains(&b) => Some("an address of a VPN overlay"),
                _ if a == 0 || a >= 224 => Some("not the address of one machine"),
                _ => None,
            }
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            match () {
                _ if v6.is_loopback() => Some("a loopback address"),
                _ if s[0] & 0xffc0 == 0xfe80 => Some("a link-local or metadata address"),
                _ if v6 == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254) => {
                    Some("a metadata address")
                }
                _ if s[..3] == [0xfd7a, 0x115c, 0xa1e0] => Some("an address of a VPN overlay"),
                _ if v6.is_unspecified() || v6.is_multicast() => {
                    Some("not the address of one machine")
                }
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_metadata_and_overlay_addresses_are_refused_however_they_are_written() {
        for bad in [
            "127.0.0.1",
            "127.8.8.8",
            "0.0.0.0",
            "169.254.169.254",
            "168.63.129.16",
            "100.64.0.1",
            "100.101.102.103",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "ff02::1",
            "fd00:ec2::254",
            "fd7a:115c:a1e0::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
        ] {
            assert!(forbidden(bad.parse().unwrap()).is_some(), "{bad}");
        }
        // The last one of the overlay's range.
        let end = u32::from(std::net::Ipv4Addr::new(100, 128, 0, 0)) - 1;
        assert!(forbidden(std::net::Ipv4Addr::from(end).into()).is_some());
        for good in ["203.0.113.7", "192.0.2.7", "100.63.0.1", "2001:db8::7"] {
            assert_eq!(forbidden(good.parse().unwrap()), None, "{good}");
        }
    }

    #[test]
    fn an_address_this_machine_has_is_refused() {
        // The address the machine would send from; no packet leaves for a connected datagram socket.
        let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
        if socket.connect("203.0.113.7:9").is_ok() {
            let own = socket.local_addr().unwrap().ip();
            assert!(forbidden(own).is_some(), "{own}");
        }
    }
}
