//! Where a request came from, decided from the connection and never from anything a client
//! sets (ADMIN_UI §3.5, §8.1): the peer address, the interface the connection arrived on, and
//! whether a reverse proxy sits in front. `Origin`, `Host` and every other header are not read.

use std::net::IpAddr;

/// Where an admin request arrived from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The node itself: a loopback peer, no proxy in front.
    Node,
    /// The local network.
    Lan,
    /// The remote access overlay.
    Overlay,
    /// The public listener (PUBLIC_WEB PW8): judged as the LAN is, by owner ruling Q114.
    Public,
}

impl Reach {
    /// The word the audit line carries (`admin_audit.py` `ORIGINS`).
    pub fn as_str(self) -> &'static str {
        match self {
            Reach::Node => "node",
            Reach::Lan => "lan",
            Reach::Overlay => "overlay",
            // The audit's vocabulary (`admin_audit.py` `ORIGINS`) has no word for the internet yet.
            Reach::Public => "overlay",
        }
    }
}

/// The address of the interface a connection arrived on (the connection's local address), put in
/// the request's extensions by the listener. Without it only the peer decides.
#[derive(Clone, Copy, Debug)]
pub struct Interface(pub IpAddr);

/// Whether an address is in the overlay's range (`100.64.0.0/10`, `remote_enrolment.py`
/// `OVERLAY_RANGE`).
pub fn in_overlay(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 64,
        IpAddr::V6(_) => false,
    }
}

/// Classifies a connection. The stricter reading wins everywhere: no peer address, a proxy in
/// front (it connects from loopback for clients anywhere), or either end in the overlay's range
/// all count as the overlay.
pub fn classify(peer: Option<IpAddr>, interface: Option<IpAddr>, proxied: bool) -> Reach {
    let Some(peer) = peer else { return Reach::Overlay };
    if proxied || in_overlay(peer) || interface.is_some_and(in_overlay) {
        return Reach::Overlay;
    }
    if peer.to_canonical().is_loopback() { Reach::Node } else { Reach::Lan }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> Option<IpAddr> {
        text.parse().ok()
    }

    #[test]
    fn the_connection_decides() {
        assert_eq!(classify(ip("127.0.0.1"), None, false), Reach::Node);
        assert_eq!(classify(ip("::1"), None, false), Reach::Node);
        assert_eq!(classify(ip("192.168.1.20"), None, false), Reach::Lan);
        assert_eq!(classify(ip("100.101.102.103"), None, false), Reach::Overlay);
        assert_eq!(classify(Some(IpAddr::V4(std::net::Ipv4Addr::new(100, 127, 255, 1))), None, false), Reach::Overlay);
        assert_eq!(classify(ip("100.128.0.1"), None, false), Reach::Lan);
        assert_eq!(classify(ip("192.168.1.20"), ip("100.64.0.1"), false), Reach::Overlay);
        assert_eq!(classify(ip("127.0.0.1"), None, true), Reach::Overlay);
        assert_eq!(classify(None, None, false), Reach::Overlay);
        assert_eq!(classify(ip("::ffff:100.64.0.1"), None, false), Reach::Overlay);
    }
}
