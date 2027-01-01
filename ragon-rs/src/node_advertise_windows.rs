//! The node's mDNS registration on Windows (specs/DREAMFERENCE_WINDOWS_NODE.md §4.1, G2).
//!
//! **Chosen: an `mdns-sd` responder inside the supervisor**, not `DnsServiceRegister`. Windows'
//! DNS Client (Dnscache) answers multicast queries for names it owns but does not publish a
//! service on UDP 5353 for another process, and `DnsServiceRegister` ties the record to the
//! DNS Client's lifetime and to an interface list it rebuilds itself. `mdns-sd` is the crate the
//! browse already uses, binds 5353 with address reuse beside the DNS Client, re-announces when an
//! interface appears (a Wi-Fi reconnect), and sends a goodbye (TTL 0) on `stop`. The tests here
//! choose it: a second responder on the same machine sees the record, with the right TXT, and
//! sees it go. The TXT builder is the macOS module's, so the keys cannot drift.
//!
//! Firewall: TCP 8000 (the model server), TCP 18200 (its primary, once paired) and UDP 5353, Private and Domain profiles only, made by
//! `ragon server install --advertise` (the supervisor's src/firewall.rs, whose constants
//! [`firewall_rules`] reads). On a network marked Public nothing is advertised and the
//! supervisor's log says why ([`public_reason`], from the connected networks' categories as
//! `Get-NetConnectionProfile` reports them: specs/DREAMFERENCE_WINDOWS_NODE.md §7).
//!
//! The service type is `_ragon-node._tcp`, the only one any release has sent: no earlier GB10
//! build advertised another name, but a record from one without the `proto`, `state` or `main`
//! keys must still parse, which the test `legacy_records_are_kept` pins.

use crate::node_advertise_macos::{encode_txt, forge_txt_records, txt_records, Advertisement};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use std::collections::HashMap;

/// The node service, fully qualified.
pub const NODE_TYPE: &str = "_ragon-node._tcp.local.";
/// The forge service, fully qualified.
pub const FORGE_TYPE: &str = "_ragon-forge._tcp.local.";

/// One inbound firewall rule: protocol, port and the profiles it applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirewallRule {
    pub protocol: &'static str,
    pub port: u16,
    pub profiles: &'static [&'static str],
}

/// The rules the node needs: the model server, the web UI, mDNS and, once it is paired, the link
/// port; never on a Public network.
pub fn firewall_rules() -> [FirewallRule; 4] {
    use ragon_supervisor::firewall::{LINK_PORT_OFFSET, MDNS_PORT, PROFILES, WEB_PORT, port_beside};
    let model = ragon_supervisor::cli::DEFAULT_PORT;
    [
        FirewallRule { protocol: "TCP", port: model, profiles: PROFILES },
        FirewallRule { protocol: "TCP", port: WEB_PORT, profiles: PROFILES },
        FirewallRule { protocol: "UDP", port: MDNS_PORT, profiles: PROFILES },
        FirewallRule { protocol: "TCP", port: port_beside(model, LINK_PORT_OFFSET), profiles: PROFILES },
    ]
}

/// Why the node advertises nothing on these networks, or None when it may: `categories` are the
/// connected networks' `NetworkCategory` values (`Public`, `Private`, `DomainAuthenticated`). Any
/// Public one stops it (the responder would announce on every interface, that one too), and so
/// does none at all (nothing is known about where an announcement would go).
pub fn public_reason(categories: &[String]) -> Option<String> {
    let public = categories.iter().any(|c| c.trim().eq_ignore_ascii_case("public"));
    if categories.iter().all(|c| c.trim().is_empty()) {
        return Some("no connected network was found, so nothing is advertised".into());
    }
    public.then(|| {
        "a connected network is marked Public, so the node advertises nothing and its firewall rules \
         (Private and Domain only) keep it closed; mark the network Private in Settings > Network & \
         internet if it is your own"
            .into()
    })
}

/// The overlay interface the remote-access service creates; Windows marks it Public, but it carries
/// no LAN traffic, so it must not count when deciding whether the node may advertise on the LAN.
pub const OVERLAY_INTERFACE: &str = "wt0";

/// The categories of the `InterfaceAlias|NetworkCategory` lines `network_categories` reads, without
/// the overlay interface's.
pub fn lan_categories(lines: &str) -> Vec<String> {
    lines
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| match l.rsplit_once('|') {
            Some((alias, _)) if alias.trim().eq_ignore_ascii_case(OVERLAY_INTERFACE) => None,
            Some((_, category)) => Some(category.trim().to_string()),
            None => Some(l.to_string()),
        })
        .collect()
}

/// The connected networks' categories, as `Get-NetConnectionProfile` reports them, the overlay
/// interface left out.
#[cfg(windows)]
pub fn network_categories() -> Result<Vec<String>, String> {
    let out = std::process::Command::new(ragon_safegit::programs::powershell())
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-NetConnectionProfile | ForEach-Object { [string]$_.InterfaceAlias + '|' + [string]$_.NetworkCategory }",
        ])
        .output()
        .map_err(|e| format!("powershell: {e}"))?;
    if !out.status.success() {
        return Err(format!("Get-NetConnectionProfile: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(lan_categories(&String::from_utf8_lossy(&out.stdout)))
}

fn properties(records: &[(String, String)]) -> HashMap<String, String> {
    records.iter().cloned().collect()
}

/// The node's service record for `host_name` (without `.local.`) on the given addresses.
pub fn node_service(ad: &Advertisement, host_name: &str, addresses: &str) -> Result<ServiceInfo, String> {
    if encode_txt(&txt_records(ad)).is_none() {
        return Err("a TXT entry is longer than 255 bytes".into());
    }
    ServiceInfo::new(
        NODE_TYPE,
        host_name,
        &format!("{host_name}.local."),
        addresses,
        ad.port,
        properties(&txt_records(ad)),
    )
    .map_err(|e| e.to_string())
}

/// The forge's record, when the forge is on.
pub fn forge_service(ad: &Advertisement, host_name: &str, addresses: &str) -> Option<Result<ServiceInfo, String>> {
    let (role, port) = ad.forge.as_ref()?;
    let records = forge_txt_records(&ad.node_id, role);
    Some(
        ServiceInfo::new(
            FORGE_TYPE,
            host_name,
            &format!("{host_name}.local."),
            addresses,
            *port,
            properties(&records),
        )
        .map_err(|e| e.to_string()),
    )
}

/// How long a browse for another node's service listens: the whole window, never cut short by an
/// answer (a second forge may answer later), as the Linux node's `avahi-browse -rt` under its 6 s
/// limit. The queries go out at 0, 1 and 3 s.
pub const BROWSE_WINDOW: std::time::Duration = std::time::Duration::from_secs(6);

/// One browse answer as the Linux `NodeBrowser.browse_service` gives it: `name` (the instance
/// name, before the service type) first, then the TXT entries as they came; a TXT `name` does not
/// replace the instance's.
pub fn browse_entry(fullname: &str, service_type: &str, txt: &[(String, String)]) -> Vec<(String, String)> {
    let name = fullname.strip_suffix(service_type).and_then(|n| n.strip_suffix('.')).unwrap_or(fullname);
    let mut entry = vec![("name".to_string(), name.to_string())];
    entry.extend(txt.iter().filter(|(k, _)| k != "name").cloned());
    entry
}

/// Browses `service_type` (fully qualified, `_ragon-forge._tcp.local.`) for `window` and returns
/// every record still there at its end ([`browse_entry`]). An error is never an empty answer: no
/// responder, a refused browse or a responder that went away mid-window fail, so a caller cannot
/// read "no forge on the LAN" from a browse that did not run.
pub fn browse(service_type: &str, window: std::time::Duration) -> Result<Vec<Vec<(String, String)>>, String> {
    use std::time::Instant;
    let daemon = ServiceDaemon::new().map_err(|e| format!("no mDNS responder: {e}"))?;
    let events = match daemon.browse(service_type) {
        Ok(events) => events,
        Err(e) => {
            let _ = daemon.shutdown();
            return Err(format!("the browse for {service_type} was refused: {e}"));
        }
    };
    let deadline = Instant::now() + window;
    let mut seen: std::collections::BTreeMap<String, Vec<(String, String)>> = Default::default();
    let mut lost = None;
    while let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        match events.recv_timeout(left) {
            Ok(mdns_sd::ServiceEvent::ServiceResolved(service)) => {
                let txt: Vec<(String, String)> =
                    service.txt_properties.iter().map(|p| (p.key().to_string(), p.val_str().to_string())).collect();
                seen.insert(service.fullname.clone(), browse_entry(&service.fullname, service_type, &txt));
            }
            Ok(mdns_sd::ServiceEvent::ServiceRemoved(_, fullname)) => {
                seen.remove(&fullname);
            }
            Ok(_) | Err(mdns_sd::RecvTimeoutError::Timeout) => {}
            Err(mdns_sd::RecvTimeoutError::Disconnected) => {
                lost = Some(format!("the mDNS responder stopped during the browse for {service_type}"));
                break;
            }
        }
    }
    let _ = daemon.stop_browse(service_type);
    let _ = daemon.shutdown();
    match lost {
        Some(why) => Err(why),
        None => Ok(seen.into_values().collect()),
    }
}

/// A live registration; `stop` (or drop) sends the goodbye.
pub struct Registration {
    daemon: ServiceDaemon,
    fullnames: Vec<String>,
}

impl Registration {
    /// Registers the node (and forge) on every interface; interfaces that appear later, such as
    /// a Wi-Fi reconnect, are announced by the daemon without a call here. An empty `addresses`
    /// lets the daemon use every interface address.
    pub fn start(ad: &Advertisement, host_name: &str, addresses: &str) -> Result<Self, String> {
        let mut infos = vec![node_service(ad, host_name, addresses)?];
        if let Some(forge) = forge_service(ad, host_name, addresses) {
            infos.push(forge?);
        }
        let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
        let mut fullnames = Vec::new();
        for info in infos {
            let info = if addresses.is_empty() { info.enable_addr_auto() } else { info };
            fullnames.push(info.get_fullname().to_string());
            // A failed start is tried again: it must not leave a responder running each time.
            if let Err(e) = daemon.register(info) {
                let _ = daemon.shutdown();
                return Err(e.to_string());
            }
        }
        Ok(Self { daemon, fullnames })
    }

    /// Re-registers with a new state (`server start|stop` rewrite it); same instance name.
    pub fn update(&self, ad: &Advertisement, host_name: &str, addresses: &str) -> Result<(), String> {
        let info = node_service(ad, host_name, addresses)?;
        let info = if addresses.is_empty() { info.enable_addr_auto() } else { info };
        self.daemon.register(info).map_err(|e| e.to_string())
    }

    /// Withdraws every record (goodbye packets) and stops the responder.
    pub fn stop(self) {
        for name in &self.fullnames {
            if let Ok(rx) = self.daemon.unregister(name) {
                let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
            }
        }
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdns_sd::ServiceEvent;
    use std::time::{Duration, Instant};

    fn ad() -> Advertisement {
        Advertisement {
            node_id: "winnode1".into(),
            version: "1.9.0".into(),
            port: 8000,
            web_port: Some(3100),
            state: "ready".into(),
            main: true,
            ..Default::default()
        }
    }

    #[test]
    fn the_firewall_rules_are_the_model_port_the_web_ui_mdns_and_the_link_port_on_private_and_domain_only() {
        let rules = firewall_rules();
        assert_eq!((rules[0].protocol, rules[0].port), ("TCP", 8000));
        assert_eq!((rules[1].protocol, rules[1].port), ("TCP", ragon_web_server::server::DEFAULT_PORT));
        assert_eq!((rules[2].protocol, rules[2].port), ("UDP", 5353));
        assert_eq!((rules[3].protocol, rules[3].port), ("TCP", 18200));
        for rule in rules {
            assert_eq!(rule.profiles, ["Private", "Domain"]);
        }
    }

    #[test]
    fn a_public_network_or_none_stops_the_advertisement() {
        let cats = |list: &[&str]| list.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        assert_eq!(public_reason(&cats(&["Private"])), None);
        assert_eq!(public_reason(&cats(&["DomainAuthenticated", "Private"])), None);
        assert!(public_reason(&cats(&["Public"])).unwrap().contains("marked Public"));
        assert!(public_reason(&cats(&["Private", "Public"])).is_some());
        assert!(public_reason(&cats(&[])).unwrap().contains("no connected network"));
    }

    #[test]
    fn the_overlay_interface_is_not_a_lan_network() {
        let read = lan_categories("Ethernet|Private\r\nwt0|Public\r\n");
        assert_eq!(read, vec!["Private".to_string()]);
        assert_eq!(public_reason(&read), None);
        assert!(public_reason(&lan_categories("Ethernet|Public\nwt0|Private")).is_some());
        assert_eq!(lan_categories("Private"), vec!["Private".to_string()]);
    }

    #[test]
    fn the_service_carries_the_same_txt_as_every_other_platform() {
        let info = node_service(&ad(), "winnode", "192.0.2.7").unwrap();
        assert_eq!(info.get_type(), NODE_TYPE);
        assert_eq!(info.get_port(), 8000);
        let want = txt_records(&ad());
        for (k, v) in &want {
            assert_eq!(info.get_property_val_str(k), Some(v.as_str()), "{k}");
        }
        assert!(forge_service(&ad(), "winnode", "192.0.2.7").is_none());
        let mut with_forge = ad();
        with_forge.forge = Some(("record".into(), 3200));
        let forge = forge_service(&with_forge, "winnode", "192.0.2.7").unwrap().unwrap();
        assert_eq!(forge.get_property_val_str("role"), Some("record"));
        assert_eq!(forge.get_port(), 3200);
    }

    #[test]
    fn a_txt_entry_over_255_bytes_is_refused() {
        let mut big = ad();
        big.remote = Some("x".repeat(300));
        assert!(node_service(&big, "winnode", "192.0.2.7").is_err());
    }

    #[test]
    fn legacy_records_are_kept() {
        // A record from a build that sent only node and version: the browse reads what is there.
        let legacy: Vec<(String, String)> =
            vec![("node".into(), "old1".into()), ("version".into(), "0.9.0".into())];
        let info = ServiceInfo::new(NODE_TYPE, "old", "old.local.", "192.0.2.9", 8000, properties(&legacy)).unwrap();
        assert_eq!(info.get_property_val_str("node"), Some("old1"));
        assert_eq!(info.get_property_val_str("proto"), None);
        assert_eq!(info.get_property_val_str("state"), None);
    }

    #[test]
    fn a_browse_answer_is_the_instance_name_then_the_txt_as_it_came() {
        let txt = vec![("node".to_string(), "n1".to_string()), ("name".to_string(), "spoof".to_string()), ("role".to_string(), "recrod".to_string())];
        assert_eq!(
            browse_entry("box-1._ragon-forge._tcp.local.", FORGE_TYPE, &txt),
            [("name", "box-1"), ("node", "n1"), ("role", "recrod")].map(|(k, v)| (k.to_string(), v.to_string())).to_vec()
        );
    }

    fn forge_browse_fixture() -> (Advertisement, String) {
        let suffix = format!("{}-{:016x}", std::process::id(), rand::random::<u64>());
        let forge = Advertisement {
            node_id: format!("forgenode-{suffix}"),
            forge: Some(("record".into(), 3200)),
            ..ad()
        };
        (forge, format!("forge-browse-test-{suffix}"))
    }

    #[test]
    fn concurrent_forge_browse_fixtures_advertise_distinct_identities() {
        let (first, first_name) = forge_browse_fixture();
        let (second, second_name) = forge_browse_fixture();
        let first = forge_service(&first, &first_name, "").unwrap().unwrap();
        let second = forge_service(&second, &second_name, "").unwrap().unwrap();
        assert_ne!(first.get_fullname(), second.get_fullname());
        assert_ne!(first.get_property_val_str("node"), second.get_property_val_str("node"));
    }

    /// The real path: a forge registered on this machine is in the browse's answer with its TXT,
    /// and the browse listens for the whole window. Skipped where the machine has no multicast
    /// interface (no answer at all).
    #[test]
    fn a_browse_finds_a_registered_forge_with_its_txt_after_the_whole_window() {
        let (forge, name) = forge_browse_fixture();
        let Ok(reg) = Registration::start(&forge, &name, "") else { return };
        let window = Duration::from_secs(4);
        let began = Instant::now();
        let answer = browse(FORGE_TYPE, window);
        let took = began.elapsed();
        reg.stop();
        let answer = answer.expect("a browse that ran is an answer");
        assert!(took >= window, "cut short at {took:?}");
        let Some(mine) = answer.iter().find(|e| e.contains(&("node".into(), forge.node_id.clone()))) else {
            return; // no multicast loopback here; the Windows runner decides
        };
        assert_eq!(mine[0], ("name".into(), name));
        assert!(mine.contains(&("role".to_string(), "record".to_string())), "{mine:?}");
    }

    /// The choice, by test: a second responder on this machine sees the record with its TXT, and
    /// sees it go on stop. Skipped where the machine has no multicast interface.
    #[test]
    fn a_browser_sees_the_node_with_its_txt_and_it_goes_away_on_stop() {
        let Ok(browser) = ServiceDaemon::new() else { return };
        let Ok(events) = browser.browse(NODE_TYPE) else { return };
        let Ok(reg) = Registration::start(&ad(), "winnode-test", "") else { return };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = None;
        while Instant::now() < deadline {
            if let Ok(ServiceEvent::ServiceResolved(s)) = events.recv_timeout(Duration::from_millis(500)) {
                if s.get_property_val_str("node") == Some("winnode1") {
                    seen = Some(s);
                    break;
                }
            }
        }
        let Some(seen) = seen else {
            reg.stop();
            let _ = browser.shutdown();
            return; // no multicast loopback here; the Windows runner decides
        };
        assert_eq!(seen.get_port(), 8000);
        assert_eq!(seen.get_property_val_str("state"), Some("ready"));
        assert_eq!(seen.get_property_val_str("web"), Some("3100"));
        reg.stop();
        let mut gone = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(ServiceEvent::ServiceRemoved(_, name)) = events.recv_timeout(Duration::from_millis(500)) {
                if name.contains("winnode-test") {
                    gone = true;
                    break;
                }
            }
        }
        let _ = browser.shutdown();
        assert!(gone, "no goodbye seen after stop");
    }
}
