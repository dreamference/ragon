//! Which addresses are inside the VPN. The launcher judges them in ragon-rs/src/destination.rs; a scheduler
//! that the system starts is a program without the launcher, so it reads the same two sources itself: what
//! NetBird reports, and what the launcher last wrote of that into `node.json`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::Path;

use ragon_node_locator as locator;
use serde_json::Value;

/// The network that this machine is on through NetBird.
#[derive(Debug, Default, PartialEq, Eq)]
struct Network {
    /// This machine's own addresses in it, each with the length of the network's prefix.
    own: Vec<(IpAddr, u8)>,
    /// The domain of its names, in lower case; empty when it is not known.
    domain: String,
}

impl Network {
    /// `addresses` are written `address/prefix`; one without a prefix stands for itself alone.
    fn new<'a>(addresses: impl Iterator<Item = &'a str>, domain: &str) -> Option<Network> {
        let own: Vec<_> = addresses.filter_map(network).collect();
        (!own.is_empty()).then(|| Network { own, domain: domain.trim_matches('.').to_ascii_lowercase() })
    }

    /// From `netbird status --json`.
    fn reported(status: &str) -> Option<Network> {
        let status: Value = serde_json::from_str(status).ok()?;
        let domain = status["fqdn"].as_str().and_then(|name| name.split_once('.')).map_or("", |(_, domain)| domain);
        Network::new(["netbirdIp", "netbirdIpv6"].into_iter().filter_map(|key| status[key].as_str()), domain)
    }

    /// From the launcher's record in the `node.json` at `path`.
    fn recorded(path: &Path) -> Option<Network> {
        let record: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        Network::new(record["netbird_network"].as_str()?.split_whitespace(), record["netbird_domain"].as_str().unwrap_or_default())
    }

    fn has_name(&self, name: &str) -> bool {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        !self.domain.is_empty() && name.strip_suffix(&self.domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    }

    /// Whether `ip` is in the network, or in one behind it: the system then sends to it `from` an address of ours
    /// in the network.
    fn has_address(&self, ip: IpAddr, from: impl FnOnce(IpAddr) -> Option<IpAddr>) -> bool {
        let ip = ip.to_canonical();
        if self.own.iter().any(|(own, prefix)| same_network(*own, ip, *prefix)) {
            return true;
        }
        !ip.is_loopback() && from(ip).is_some_and(|from| self.own.iter().any(|(own, _)| *own == from))
    }
}

fn network(text: &str) -> Option<(IpAddr, u8)> {
    let (address, prefix) = text.split_once('/').map_or((text, None), |(address, prefix)| (address, Some(prefix)));
    let address: IpAddr = address.parse().ok()?;
    let whole = if address.is_ipv4() { 32 } else { 128 };
    let prefix = prefix.map_or(Ok(whole), str::parse).ok()?;
    (prefix <= whole).then_some((address, prefix))
}

fn same_network(one: IpAddr, other: IpAddr, prefix: u8) -> bool {
    let differ = match (one, other) {
        (IpAddr::V4(one), IpAddr::V4(other)) => (one.to_bits() ^ other.to_bits()).leading_zeros(),
        (IpAddr::V6(one), IpAddr::V6(other)) => (one.to_bits() ^ other.to_bits()).leading_zeros(),
        _ => return false,
    };
    differ >= u32::from(prefix)
}

/// The address of this machine that the system sends from to `ip`. Nothing is sent.
pub(crate) fn sent_from(ip: IpAddr) -> Option<IpAddr> {
    let any: IpAddr = if ip.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect((ip, 9)).ok()?;
    socket.local_addr().ok().map(|from| from.ip())
}

/// Whether the machine at `url` is reached through the VPN: by its number, by a name of the VPN's domain, or by
/// another name that has an address there. `node_file` is this client's `node.json`. When NetBird does not
/// answer, its last known network counts; with none known, no address is taken for one of the VPN.
pub(crate) fn leads_to(url: &reqwest::Url, node_file: &Path) -> bool {
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else { return false };
    if locator::host_is_local(url.as_str()) {
        return false;
    }
    let reported = locator::netbird_status().and_then(|status| Network::reported(&status));
    let Some(network) = reported.or_else(|| Network::recorded(node_file)) else { return false };
    if network.has_name(host) {
        return true;
    }
    let host = host.trim_matches(['[', ']']);
    let found: Vec<SocketAddr> = (host, port).to_socket_addrs().map(Iterator::collect).unwrap_or_default();
    found.into_iter().any(|at| network.has_address(at.ip(), sent_from))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn an_address_is_in_the_vpn_by_its_network_or_by_the_way_to_it() {
        let status = r#"{"netbirdIp": "198.51.100.1/24", "netbirdIpv6": "2001:db8:7::1/64", "fqdn": "Me.VPN.example."}"#;
        let network = Network::reported(status).unwrap();
        for inside in ["198.51.100.9", "::ffff:198.51.100.9", "2001:db8:7::9"] {
            assert!(network.has_address(ip(inside), |_| None), "{inside}");
        }
        for outside in ["203.0.113.1", "192.0.2.7", "2001:db8:8::9", "::1"] {
            assert!(!network.has_address(ip(outside), |_| Some(ip("192.0.2.2"))), "{outside}");
        }
        assert!(network.has_address(ip("192.0.2.7"), |_| Some(ip("198.51.100.1"))), "a network behind the VPN");
        assert!(network.has_name("box.vpn.example") && network.has_name("BOX.vpn.example.") && network.has_name("vpn.example"));
        assert!(!network.has_name("box.othervpn.example") && !network.has_name("vpn.example.com"));
    }

    #[test]
    fn a_report_or_a_record_without_an_address_names_no_network() {
        for status in ["", "[]", r#"{"netbirdIp": ""}"#, r#"{"netbirdIp": "N/A", "fqdn": "me.vpn.example"}"#, r#"{"netbirdIp": "198.51.100.1/33"}"#] {
            assert_eq!(Network::reported(status), None, "{status}");
        }
        let alone = Network::reported(r#"{"netbirdIp": "198.51.100.1"}"#).unwrap();
        assert!(alone.has_address(ip("198.51.100.1"), |_| None) && !alone.has_address(ip("198.51.100.2"), |_| None));
        assert!(!alone.has_name("box.example"), "no domain is known");

        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join(locator::NODE_FILE);
        assert_eq!(Network::recorded(&file), None, "no file");
        std::fs::write(&file, r#"{"node": "x", "address": "192.0.2.7"}"#).unwrap();
        assert_eq!(Network::recorded(&file), None);
        std::fs::write(&file, r#"{"netbird_network": "198.51.100.0/24 2001:db8:7::/64", "netbird_domain": "vpn.example"}"#).unwrap();
        let recorded = Network::recorded(&file).unwrap();
        assert!(recorded.has_address(ip("2001:db8:7::9"), |_| None) && recorded.has_name("box.vpn.example"));
    }
}
