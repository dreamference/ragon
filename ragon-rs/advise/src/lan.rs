//! Whether an advisor address is on this machine or on its local network, for the air gap.
//!
//! An attached private prefix alone does not say so: a VPN adapter has one too, and a more specific
//! route can send an address of the LAN's own prefix into a tunnel. So three things must agree: the
//! interface the system picks for the address, that interface's kind (hardware, a bridge, a VLAN or
//! a virtual machine switch, never a tunnel, TAP or VPN adapter), and its prefix. Whatever cannot be
//! read refuses. No name is resolved and nothing is sent.
use if_addrs::{IfAddr, Interface};
#[cfg(any(test, target_os = "linux"))]
use serde_json::Value;
use std::net::{IpAddr, ToSocketAddrs};

/// Where the system sends packets for an address.
struct Route {
    /// The interface's name, as `Interface::name` has it.
    device: String,
    /// The packets go to another router first, so the address is not a neighbour on this link.
    gateway: bool,
}

/// Judges the same host the HTTP client dials.
pub(crate) fn is_local(host: &str) -> bool {
    let Ok(ip) = host.parse::<IpAddr>().map(|ip| ip.to_canonical()) else {
        return false;
    };
    ip.is_loopback() || system::interfaces().is_some_and(|all| judge(ip, &all, |ip| system::route(ip, &all), system::is_lan_kind))
}

/// The same for the gate of the cluster's primary, which a session also calls by a name: every address
/// of the name has to be local. The certificate then says whether the primary answers there.
pub fn is_local_gate(host: &str, port: u16) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return is_local(host);
    }
    let addresses: Vec<_> = (host, port).to_socket_addrs().map(Iterator::collect).unwrap_or_default();
    !addresses.is_empty() && addresses.iter().all(|address| is_local(&address.ip().to_string()))
}

/// The decision, with the interfaces, the route lookup and the kind lookup as arguments.
fn judge(ip: IpAddr, interfaces: &[Interface], route: impl FnOnce(IpAddr) -> Option<Route>, is_lan_kind: impl Fn(&Interface) -> bool) -> bool {
    if ip.is_loopback() {
        return true;
    }
    if !lan_address(ip) {
        return false;
    }
    let Some(route) = route(ip).filter(|route| !route.gateway) else {
        return false;
    };
    // An address of this machine's own is routed over loopback; it still needs an accepted interface.
    let looped = interfaces.iter().any(|i| i.name == route.device && i.is_loopback());
    interfaces.iter().any(|i| on_lan(ip, i) && (i.name == route.device || (looped && i.ip() == ip)) && is_lan_kind(i))
}

fn lan_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        // The advisor endpoint does not carry an interface scope for IPv6 link-local addresses.
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

fn on_lan(ip: IpAddr, interface: &Interface) -> bool {
    if !interface.is_oper_up() || interface.is_p2p() || !lan_address(interface.ip()) {
        return false;
    }
    match (ip, &interface.addr) {
        (IpAddr::V4(ip), IfAddr::V4(addr)) => {
            // Linux reports the address itself as the broadcast when none is configured.
            addr.prefixlen != 0
                && (Some(ip) != addr.broadcast || ip == addr.ip)
                && ip.to_bits() & addr.netmask.to_bits() == addr.ip.to_bits() & addr.netmask.to_bits()
        }
        (IpAddr::V6(ip), IfAddr::V6(addr)) => {
            addr.prefixlen != 0 && ip.to_bits() & addr.netmask.to_bits() == addr.ip.to_bits() & addr.netmask.to_bits()
        }
        _ => false,
    }
}

// ---- what each system's answers mean: no system call here, so every platform tests all three -----

/// `ip -j route get ADDRESS`.
#[cfg(any(test, target_os = "linux"))]
fn linux_route(text: &str) -> Option<Route> {
    let routes: Value = serde_json::from_str(text).ok()?;
    let route = &routes[0];
    let gateway = ["gateway", "via", "encap"].iter().any(|key| !route[*key].is_null());
    Some(Route { device: route["dev"].as_str()?.to_string(), gateway })
}

/// `ip -d -j link show`: the kernel names the driver of every virtual device (`tun` for TUN and TAP,
/// `wireguard`, `vxlan`, `gretap`, ...). Only the kinds listed here are a local network, so a kind
/// this code does not know refuses. Hardware has no kind.
#[cfg(any(test, target_os = "linux"))]
fn linux_lan_kind(links: &Value, name: &str) -> bool {
    fn accepted(links: &[Value], name: &str, depth: u8) -> bool {
        let Some(link) = links.iter().find(|link| link["ifname"] == name) else {
            return false;
        };
        if depth == 0 || link["link_type"] != "ether" {
            return false;
        }
        match link["linkinfo"]["info_kind"].as_str() {
            None | Some("veth" | "dsa") => true,
            // OVS can forward to userspace ports that do not appear in the link dump.
            Some("openvswitch") => false,
            // These only relabel another device's traffic: that device decides.
            Some("vlan" | "macvlan" | "ipvlan") => link["link"].as_str().is_some_and(|parent| accepted(links, parent, depth - 1)),
            Some("bridge" | "bond" | "team") => {
                let mut members = links.iter().filter(|member| member["master"] == name).peekable();
                members.peek().is_some() && members.all(|member| member["ifname"].as_str().is_some_and(|member| accepted(links, member, depth - 1)))
            }
            Some(_) => false,
        }
    }
    links.as_array().is_some_and(|links| accepted(links, name, 8))
}

/// `/sbin/route -n get ADDRESS`. No flags line means the answer was not understood.
#[cfg(any(test, target_os = "macos"))]
fn macos_route(text: &str) -> Option<Route> {
    let field = |key: &str| text.lines().find_map(|line| line.trim().strip_prefix(key).map(str::trim));
    let flags = field("flags:")?.trim_matches(['<', '>']);
    Some(Route { device: field("interface:")?.to_string(), gateway: flags.split(',').any(|flag| flag == "GATEWAY") })
}

/// macOS names an interface after its driver and a user cannot rename it: `utun`, `ipsec` and `ppp`
/// are tunnels, `tap` and `feth` are layer 2 VPNs that look like Ethernet. `ifconfig` gives the text
/// of `/sbin/ifconfig NAME`, read only for the devices that stand on others.
#[cfg(any(test, target_os = "macos"))]
fn macos_lan_kind(name: &str, ifconfig: &dyn Fn(&str) -> Option<String>) -> bool {
    fn accepted(name: &str, ifconfig: &dyn Fn(&str) -> Option<String>, depth: u8) -> bool {
        let driver = name.trim_end_matches(|c: char| c.is_ascii_digit());
        if depth == 0 || driver == name {
            return false;
        }
        let below = |key: &str| {
            ifconfig(name).is_some_and(|text| {
                let mut devices = text.lines().filter_map(|line| line.split_once(key)).flat_map(|(_, devices)| devices.split_whitespace()).peekable();
                devices.peek().is_some() && devices.all(|device| accepted(device, ifconfig, depth - 1))
            })
        };
        match driver {
            "en" | "vmnet" => true,
            "vlan" => below("parent interface:"),
            "bond" => below("bond interfaces:"),
            "bridge" => ifconfig(name).is_some_and(|text| {
                let mut members = text.lines().filter_map(|line| line.trim_start().strip_prefix("member:")).peekable();
                members.peek().is_some() && members.all(|member| {
                    member.split_whitespace().next().is_some_and(|device| accepted(device, ifconfig, depth - 1))
                })
            }),
            _ => false,
        }
    }
    accepted(name, ifconfig, 8)
}

/// The parts of a Windows `MIB_IF_ROW2` that tell a VPN adapter from the local network.
#[cfg(any(test, windows))]
struct WindowsAdapter {
    if_type: u32,
    tunnel_type: i32,
    /// The driver declares a physical device (`HardwareInterface`).
    hardware: bool,
    /// The driver's description, not the connection name the user can edit.
    description: String,
}

/// Wintun, WireGuard and OpenVPN's drivers declare type 53, but other TAP drivers declare Ethernet
/// (6). They are not hardware, so an adapter without hardware must be one of the known switches.
#[cfg(any(test, windows))]
fn windows_lan_kind(adapter: &WindowsAdapter) -> bool {
    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    // The Multiplexor can forward through members we cannot classify here.
    if adapter.description.starts_with("Microsoft Network Adapter Multiplexor Driver") {
        return false;
    }
    const SWITCHES: [&str; 3] = [
        "Hyper-V Virtual Ethernet Adapter",
        "VMware Virtual Ethernet Adapter",
        "VirtualBox Host-Only Ethernet Adapter",
    ];
    matches!(adapter.if_type, ETHERNET | WIFI)
        && adapter.tunnel_type == 0
        && (adapter.hardware || SWITCHES.iter().any(|switch| adapter.description.starts_with(switch)))
}

/// Read route details only for the interface selected by the unrestricted Windows lookup.
#[cfg(any(test, windows))]
fn windows_route(interfaces: &[Interface], selected: u32, details: impl FnOnce(u32) -> Option<(u32, bool)>) -> Option<Route> {
    if selected == 0 {
        return None;
    }
    let (index, gateway) = details(selected)?;
    if index != selected {
        return None;
    }
    let device = interfaces.iter().find(|i| i.index == Some(index))?.name.clone();
    Some(Route { device, gateway })
}

// ---- asking the system ---------------------------------------------------------------------------

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod system {
    use super::*;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// What the first of `programs` that exists prints on success within two seconds. Absolute
    /// paths: a lookalike on `PATH` must not answer for the system.
    fn output(programs: &[&str], args: &[&str]) -> Option<String> {
        let program = programs.iter().find(|program| std::path::Path::new(program).is_file())?;
        let mut child = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let mut stdout = child.stdout.take()?;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            let read = stdout.read_to_string(&mut text).is_ok();
            let _ = sender.send(read.then_some(text));
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let text = receiver.recv_timeout(Duration::from_secs(2)).ok().flatten();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return text.filter(|_| status.success()),
                Ok(None) if text.is_some() && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    const IP: &[&str] = &["/usr/sbin/ip", "/sbin/ip", "/usr/bin/ip", "/bin/ip"];

    pub(super) fn interfaces() -> Option<Vec<Interface>> {
        let mut all = if_addrs::get_if_addrs().ok()?;
        // Linux reports a labelled address as `eth0:1`; the device is `eth0`.
        if cfg!(target_os = "linux") {
            for interface in &mut all {
                if let Some(end) = interface.name.find(':') {
                    interface.name.truncate(end);
                }
            }
        }
        Some(all)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn route(ip: IpAddr, _: &[Interface]) -> Option<Route> {
        linux_route(&output(IP, &["-j", "route", "get", &ip.to_string()])?)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn is_lan_kind(interface: &Interface) -> bool {
        output(IP, &["-d", "-j", "link", "show"])
            .and_then(|text| serde_json::from_str(&text).ok())
            .is_some_and(|links| linux_lan_kind(&links, &interface.name))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn route(ip: IpAddr, _: &[Interface]) -> Option<Route> {
        let family = if ip.is_ipv6() { "-inet6" } else { "-inet" };
        macos_route(&output(&["/sbin/route"], &["-n", "get", family, &ip.to_string()])?)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn is_lan_kind(interface: &Interface) -> bool {
        macos_lan_kind(&interface.name, &|name| output(&["/sbin/ifconfig"], &[name]))
    }
}

// Keep the Windows ABI and decoding in the same path for production and offline tests.
#[cfg(any(test, windows))]
mod windows_route_reader {
    use super::*;
    use windows_sys::Win32::NetworkManagement::{IpHelper::MIB_IPFORWARD_ROW2, Ndis::NET_LUID_LH};
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_INET};

    type BestInterface = unsafe extern "system" fn(*const SOCKADDR, *mut u32) -> u32;
    type BestRoute = unsafe extern "system" fn(
        *const NET_LUID_LH,
        u32,
        *const SOCKADDR_INET,
        *const SOCKADDR_INET,
        u32,
        *mut MIB_IPFORWARD_ROW2,
        *mut SOCKADDR_INET,
    ) -> u32;

    pub(super) fn route(
        ip: IpAddr,
        interfaces: &[Interface],
        best_interface: BestInterface,
        best_route: BestRoute,
    ) -> Option<Route> {
        // SAFETY: every field of these C structs is an integer, so all zero bytes are a valid value.
        let (mut to, mut row, mut source): (SOCKADDR_INET, MIB_IPFORWARD_ROW2, SOCKADDR_INET) = unsafe { std::mem::zeroed() };
        match ip {
            IpAddr::V4(ip) => {
                to.Ipv4.sin_family = AF_INET;
                to.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
            }
            IpAddr::V6(ip) => {
                to.Ipv6.sin6_family = AF_INET6;
                to.Ipv6.sin6_addr.u.Byte = ip.octets();
            }
        }
        let mut selected = 0;
        // SAFETY: the address is a fully initialized sockaddr of its family; selected is writable.
        if unsafe { best_interface((&to as *const SOCKADDR_INET).cast(), &mut selected) } != 0 {
            return None;
        }
        windows_route(interfaces, selected, |index| {
            // SAFETY: index comes from IP Helper, the input sockaddr is initialized and both
            // outputs are writable for the duration of the call.
            let status = unsafe { best_route(std::ptr::null(), index, std::ptr::null(), &to, 0, &mut row, &mut source) };
            if status != 0 {
                return None;
            }
            Some((row.InterfaceIndex, has_gateway(&row.NextHop)?))
        })
    }

    fn has_gateway(next_hop: &SOCKADDR_INET) -> Option<bool> {
        // SAFETY: SOCKADDR_INET starts with the family in all layouts. For AF_UNSPEC the
        // all-zero sentinel has no active family. The IPv6 layout covers the whole union.
        unsafe {
            match next_hop.si_family {
                AF_INET => Some(next_hop.Ipv4.sin_addr.S_un.S_addr != 0),
                AF_INET6 => Some(next_hop.Ipv6.sin6_addr.u.Byte != [0; 16]),
                AF_UNSPEC if next_hop.Ipv6.sin6_port == 0
                    && next_hop.Ipv6.sin6_flowinfo == 0
                    && next_hop.Ipv6.sin6_addr.u.Byte == [0; 16]
                    && next_hop.Ipv6.Anonymous.sin6_scope_id == 0 =>
                {
                    Some(false)
                }
                _ => None,
            }
        }
    }

    #[cfg(test)]
    #[test]
    fn windows_next_hop_accepts_only_valid_on_link_sentinels() {
        // Every field starts at zero; AF_UNSPEC is the untagged on-link sentinel.
        let mut hop: SOCKADDR_INET = unsafe { std::mem::zeroed() };
        assert_eq!(has_gateway(&hop), Some(false));
        hop.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes([192, 168, 1, 1]);
        assert_eq!(has_gateway(&hop), None, "untagged nonzero next hop");
        hop.Ipv4.sin_family = AF_INET;
        assert_eq!(has_gateway(&hop), Some(true));
        hop.Ipv4.sin_addr.S_un.S_addr = 0;
        assert_eq!(has_gateway(&hop), Some(false));

        hop.Ipv6.sin6_family = AF_INET6;
        hop.Ipv6.sin6_addr.u.Byte = [0; 16];
        assert_eq!(has_gateway(&hop), Some(false));
        hop.Ipv6.sin6_addr.u.Byte = "fd00:1::1".parse::<std::net::Ipv6Addr>().unwrap().octets();
        assert_eq!(has_gateway(&hop), Some(true));
    }

    #[cfg(test)]
    #[test]
    fn windows_passes_the_system_selected_index_to_get_best_route() {
        unsafe extern "system" fn best_interface(destination: *const SOCKADDR, index: *mut u32) -> u32 {
            // SAFETY: the reader passes a valid sockaddr and writable index.
            let index_value = match unsafe { (*destination).sa_family } {
                AF_INET => 12,
                AF_INET6 => 23,
                _ => return 87,
            };
            unsafe { *index = index_value };
            0
        }

        unsafe extern "system" fn best_route(
            luid: *const NET_LUID_LH,
            index: u32,
            _: *const SOCKADDR_INET,
            destination: *const SOCKADDR_INET,
            _: u32,
            row: *mut MIB_IPFORWARD_ROW2,
            _: *mut SOCKADDR_INET,
        ) -> u32 {
            // SAFETY: the reader passes a valid sockaddr and writable route row.
            let expected = match unsafe { (*destination).si_family } {
                AF_INET => 12,
                AF_INET6 => 23,
                _ => return 87,
            };
            if !luid.is_null() || index != expected {
                return 87;
            }
            unsafe { (*row).InterfaceIndex = index };
            0
        }

        for (index, address) in [(12, "192.168.1.3"), (23, "fd00:1::3")] {
            let mut interface = super::tests::interface("lan", address, 24);
            interface.index = Some(index);
            let route = route(address.parse().unwrap(), &[interface], best_interface, best_route)
                .unwrap_or_else(|| panic!("IP Helper rejected the lookup for {address}"));
            assert_eq!(route.device, "lan");
            assert!(!route.gateway);
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetBestInterfaceEx, GetBestRoute2, GetIfEntry2, MIB_IF_ROW2};

    pub(super) fn interfaces() -> Option<Vec<Interface>> {
        if_addrs::get_if_addrs().ok()
    }

    pub(super) fn route(ip: IpAddr, interfaces: &[Interface]) -> Option<Route> {
        windows_route_reader::route(ip, interfaces, GetBestInterfaceEx, GetBestRoute2)
    }

    pub(super) fn is_lan_kind(interface: &Interface) -> bool {
        let Some(index) = interface.index else {
            return false;
        };
        // SAFETY: every field is an integer; the index names the row the call fills in.
        let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
        row.InterfaceIndex = index;
        if unsafe { GetIfEntry2(&mut row) } != 0 {
            return false;
        }
        let end = row.Description.iter().position(|c| *c == 0).unwrap_or(row.Description.len());
        windows_lan_kind(&WindowsAdapter {
            if_type: row.Type,
            tunnel_type: row.TunnelType,
            // The first bit of the flags is HardwareInterface.
            hardware: row.InterfaceAndOperStatusFlags._bitfield & 1 != 0,
            description: String::from_utf16_lossy(&row.Description[..end]),
        })
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod system {
    use super::*;

    pub(super) fn interfaces() -> Option<Vec<Interface>> {
        None
    }

    pub(super) fn route(_: IpAddr, _: &[Interface]) -> Option<Route> {
        None
    }

    pub(super) fn is_lan_kind(_: &Interface) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(super) fn interface(name: &str, ip: &str, prefixlen: u8) -> Interface {
        let addr = match ip.parse().unwrap() {
            IpAddr::V4(ip) => {
                let netmask = u32::MAX.checked_shl(32 - u32::from(prefixlen)).unwrap_or(0);
                let broadcast = Some((ip.to_bits() | !netmask).into());
                IfAddr::V4(if_addrs::Ifv4Addr { ip, netmask: netmask.into(), prefixlen, broadcast })
            }
            IpAddr::V6(ip) => {
                let netmask = u128::MAX.checked_shl(128 - u32::from(prefixlen)).unwrap_or(0);
                IfAddr::V6(if_addrs::Ifv6Addr { ip, netmask: netmask.into(), prefixlen, broadcast: None })
            }
        };
        Interface {
            name: name.into(),
            addr,
            index: None,
            oper_status: if_addrs::IfOperStatus::Up,
            is_p2p: false,
            #[cfg(windows)]
            adapter_name: String::new(),
        }
    }

    /// The LAN, a VPN adapter that looks like Ethernet, and loopback.
    fn machine() -> Vec<Interface> {
        vec![
            interface("lo", "127.0.0.1", 8),
            interface("lan", "192.168.1.2", 24),
            interface("lan", "fd00:1::2", 64),
            interface("vpn", "10.8.0.2", 24),
            interface("vpn", "fd00:8::2", 64),
        ]
    }

    /// The decision for `ip` when the system routes it straight to `device`.
    fn over(device: &str, ip: &str) -> bool {
        let route = |_| Some(Route { device: device.into(), gateway: false });
        judge(ip.parse().unwrap(), &machine(), route, |i| i.name == "lan")
    }

    #[test]
    fn a_neighbour_on_the_lan_is_local() {
        assert!(over("lan", "192.168.1.3"));
        assert!(over("lan", "fd00:1::3"));
        // This machine's own LAN address, which Linux and macOS route over loopback.
        assert!(over("lo", "192.168.1.2"));
        assert!(over("lo", "127.0.0.1"));
        let mut lan = interface("lan", "192.168.1.2", 24);
        if let IfAddr::V4(addr) = &mut lan.addr {
            addr.broadcast = Some(addr.ip);
        }
        assert!(on_lan("192.168.1.2".parse().unwrap(), &lan), "no broadcast configured");
    }

    #[test]
    fn an_address_outside_the_attached_prefix_is_not_local() {
        for ip in ["192.168.50.3", "192.168.1.255", "fd00:2::3", "fe80::3", "203.0.113.3", "100.100.100.100", "2001:db8::3"] {
            assert!(!over("lan", ip), "{ip}");
        }
    }

    #[test]
    fn a_vpn_adapter_with_a_private_address_is_not_local() {
        for ip in ["10.8.0.3", "fd00:8::3"] {
            assert!(!over("vpn", ip), "{ip}");
        }
        assert!(!over("lo", "10.8.0.2"));
    }

    #[test]
    fn a_lan_address_routed_elsewhere_is_not_local() {
        for ip in ["192.168.1.3", "fd00:1::3"] {
            assert!(!over("vpn", ip), "{ip} over the VPN");
            assert!(!over("lo", ip), "{ip} over loopback");
            let ip = ip.parse().unwrap();
            let gateway = |_| Some(Route { device: "lan".into(), gateway: true });
            assert!(!judge(ip, &machine(), gateway, |_| true), "{ip} through a router");
            assert!(!judge(ip, &machine(), |_| None, |_| true), "{ip} without a route");
        }
    }

    #[test]
    fn an_interface_that_is_down_or_point_to_point_is_not_local() {
        let mut lan = interface("lan", "192.168.1.2", 24);
        let judged = |lan: &Interface| {
            let route = |_| Some(Route { device: "lan".into(), gateway: false });
            judge("192.168.1.3".parse().unwrap(), std::slice::from_ref(lan), route, |_| true)
        };
        assert!(judged(&lan));
        lan.is_p2p = true;
        assert!(!judged(&lan));
        lan.is_p2p = false;
        lan.oper_status = if_addrs::IfOperStatus::Down;
        assert!(!judged(&lan));
    }

    #[test]
    fn linux_refuses_tunnels_taps_and_unknown_kinds() {
        let device = |name: &str, link_type: &str, kind: &str| json!({"ifname": name, "link_type": link_type, "linkinfo": {"info_kind": kind}});
        let on = |mut device: Value, key: &str, other: &str| {
            device[key] = other.into();
            device
        };
        let links = json!([
            {"ifname": "eth0", "link_type": "ether"},
            on(json!({"ifname": "eth1", "link_type": "ether", "linkinfo": {"info_slave_kind": "bond"}}), "master", "bond0"),
            on(device("tap1", "ether", "tun"), "master", "bond1"),
            {"ifname": "ppp0", "link_type": "ppp"},
            {"ifname": "odd0"},
            device("veth0", "ether", "veth"),
            device("bond0", "ether", "bond"),
            device("bond1", "ether", "bond"),
            device("bond2", "ether", "bond"),
            on(device("vlan0", "ether", "vlan"), "link", "eth0"),
            on(device("vlan1", "ether", "vlan"), "link", "tap0"),
            on(device("vlan2", "ether", "vlan"), "link", "vlan2"),
            device("vlan3", "ether", "vlan"),
            device("tap0", "ether", "tun"),
            device("tun0", "none", "tun"),
            device("wg0", "none", "wireguard"),
            device("vxlan0", "ether", "vxlan"),
            device("gre0", "ether", "gretap"),
            device("new0", "ether", "something-new"),
        ]);
        for name in ["eth0", "veth0", "bond0", "vlan0"] {
            assert!(linux_lan_kind(&links, name), "{name}");
        }
        for name in ["tap0", "tun0", "wg0", "vxlan0", "gre0", "new0", "ppp0", "odd0", "bond1", "bond2", "vlan1", "vlan2", "vlan3", "absent"] {
            assert!(!linux_lan_kind(&links, name), "{name}");
        }
        assert!(!linux_lan_kind(&Value::Null, "eth0"));
    }

    #[test]
    fn linux_bridge_requires_known_lan_members() {
        let mut links = json!([
            {"ifname": "br0", "link_type": "ether", "linkinfo": {"info_kind": "bridge"}},
            {"ifname": "veth0", "link_type": "ether", "master": "br0", "linkinfo": {"info_kind": "veth"}},
            {"ifname": "tap0", "link_type": "ether", "linkinfo": {"info_kind": "tun"}},
            {"ifname": "empty0", "link_type": "ether", "linkinfo": {"info_kind": "bridge"}},
            {"ifname": "ovs0", "link_type": "ether", "linkinfo": {"info_kind": "openvswitch"}},
            {"ifname": "vlan0", "link_type": "ether", "link": "br0", "linkinfo": {"info_kind": "vlan"}}
        ]);
        assert!(linux_lan_kind(&links, "br0"), "plain bridge");
        assert!(linux_lan_kind(&links, "vlan0"), "VLAN over a plain bridge");
        links[2]["master"] = json!("br0");
        assert!(!linux_lan_kind(&links, "br0"), "bridge with a TAP member");
        assert!(!linux_lan_kind(&links, "vlan0"), "VLAN over a bridge with a TAP member");
        assert!(!linux_lan_kind(&links, "empty0"), "bridge without visible members");
        assert!(!linux_lan_kind(&links, "ovs0"), "opaque userspace switch");
    }

    #[test]
    fn linux_routes_are_read() {
        let direct = linux_route(r#"[{"dst":"192.168.1.3","dev":"eth0","prefsrc":"192.168.1.2","flags":[]}]"#).unwrap();
        assert_eq!((direct.device.as_str(), direct.gateway), ("eth0", false));
        let routed = linux_route(r#"[{"dst":"192.168.1.3","gateway":"192.168.1.1","dev":"eth0"}]"#).unwrap();
        assert!(routed.gateway);
        for text in ["", "[]", "{}", r#"[{"dst":"192.168.1.3"}]"#] {
            assert!(linux_route(text).is_none(), "{text}");
        }
    }

    #[test]
    fn macos_refuses_tunnels_taps_and_unknown_kinds() {
        let ifconfig = |name: &str| match name {
            "vlan0" => Some("vlan0: flags=8843<UP>\n\tvlan: 5 parent interface: en0\n".to_string()),
            "vlan1" => Some("vlan1: flags=8843<UP>\n\tvlan: 5 parent interface: feth0\n".to_string()),
            "vlan2" => Some("vlan2: flags=8843<UP>\n\tvlan: 0 parent interface: <none>\n".to_string()),
            "bond0" => Some("bond0: flags=8843<UP>\n\tbond interfaces: en1 en2\n".to_string()),
            _ => None,
        };
        for name in ["en0", "en12", "vmnet8", "vlan0", "bond0"] {
            assert!(macos_lan_kind(name, &ifconfig), "{name}");
        }
        for name in ["utun4", "ipsec0", "ppp0", "tap0", "feth0", "gif0", "awdl0", "vlan1", "vlan2", "vlan3", "bond1", "en", "new0", ""] {
            assert!(!macos_lan_kind(name, &ifconfig), "{name}");
        }
    }

    #[test]
    fn macos_bridge_requires_known_lan_members() {
        let ifconfig = |name: &str| match name {
            "bridge0" => Some("bridge0: flags=8863<UP>\n\tmember: en0 flags=3<LEARNING,DISCOVER>\n"),
            "bridge1" => Some("bridge1: flags=8863<UP>\n\tmember: en0 flags=3<LEARNING,DISCOVER>\n\tmember: feth0 flags=3<LEARNING,DISCOVER>\n"),
            "bridge2" => Some("bridge2: flags=8863<UP>\n\tmember: en0 flags=3<LEARNING,DISCOVER>\n\tmember:\n"),
            "bridge3" => Some("bridge3: flags=8863<UP>\n"),
            "bridge4" => Some("bridge4: flags=8863<UP>\n\tmember: bridge4 flags=3<LEARNING,DISCOVER>\n"),
            "vlan0" => Some("vlan0: flags=8843<UP>\n\tvlan: 5 parent interface: bridge1\n"),
            _ => None,
        }.map(str::to_string);
        assert!(macos_lan_kind("bridge0", &ifconfig), "plain bridge");
        for name in ["bridge1", "bridge2", "bridge3", "bridge4", "bridge5", "vlan0"] {
            assert!(!macos_lan_kind(name, &ifconfig), "{name}");
        }
    }

    #[test]
    fn macos_routes_are_read() {
        let text = |flags: &str| format!("   route to: 192.168.1.3\ndestination: 192.168.1.3\n  interface: en0\n{flags} recvpipe  sendpipe\n");
        let direct = macos_route(&text("      flags: <UP,HOST,DONE,LLINFO,WASCLONED,IFSCOPE,IFREF>\n")).unwrap();
        assert_eq!((direct.device.as_str(), direct.gateway), ("en0", false));
        assert!(macos_route(&text("      flags: <UP,GATEWAY,DONE,STATIC>\n")).unwrap().gateway);
        assert!(macos_route(&text("")).is_none());
        assert!(macos_route("route: writing to routing socket: not in table\n").is_none());
    }

    #[test]
    fn windows_route_details_must_match_the_selected_interface() {
        let mut interfaces = machine();
        for interface in &mut interfaces {
            interface.index = match interface.name.as_str() {
                "lan" => Some(12),
                "vpn" => Some(23),
                _ => None,
            };
        }
        let accepts = |ip: &str, selected, row: Option<(u32, bool)>| {
            judge(ip.parse().unwrap(), &interfaces, |_| {
                windows_route(&interfaces, selected, |requested| {
                    assert_eq!(requested, selected);
                    row
                })
            }, |interface| interface.name == "lan")
        };
        for ip in ["192.168.1.3", "fd00:1::3"] {
            assert!(accepts(ip, 12, Some((12, false))), "on-link: {ip}");
            assert!(!accepts(ip, 12, Some((12, true))), "routed: {ip}");
            assert!(!accepts(ip, 23, Some((23, false))), "diverted: {ip}");
            assert!(!accepts(ip, 23, Some((12, false))), "route disagrees with selected interface: {ip}");
            assert!(!accepts(ip, 0, Some((12, false))), "missing interface: {ip}");
            assert!(!accepts(ip, 12, None), "missing route: {ip}");
        }
    }

    #[test]
    fn windows_refuses_vpn_adapters_of_either_type() {
        let adapter = |if_type, hardware, description: &str| WindowsAdapter { if_type, tunnel_type: 0, hardware, description: description.into() };
        for (if_type, description) in [
            (53, "Wintun Userspace Tunnel"),
            (53, "WireGuard Tunnel"),
            (53, "TAP-Windows Adapter V9"),
            // TAP drivers that declare themselves Ethernet.
            (6, "TAP-Windows Adapter V9"),
            (6, "ZeroTier Virtual Port"),
            (23, "WAN Miniport (PPPOE)"),
            (131, "Teredo Tunneling Pseudo-Interface"),
        ] {
            assert!(!windows_lan_kind(&adapter(if_type, false, description)), "{if_type} {description}");
        }
        // The type refuses even when the driver claims hardware or a switch's name.
        assert!(!windows_lan_kind(&adapter(53, true, "Hyper-V Virtual Ethernet Adapter")));
        assert!(!windows_lan_kind(&WindowsAdapter { tunnel_type: 1, ..adapter(6, true, "Ethernet") }));

        assert!(windows_lan_kind(&adapter(6, true, "Realtek PCIe 2.5GbE Family Controller")));
        assert!(windows_lan_kind(&adapter(71, true, "Intel(R) Wi-Fi 7 BE200 320MHz")));
        for description in ["Hyper-V Virtual Ethernet Adapter #2", "VMware Virtual Ethernet Adapter for VMnet8", "VirtualBox Host-Only Ethernet Adapter"] {
            assert!(windows_lan_kind(&adapter(6, false, description)), "{description}");
        }
    }

    #[test]
    fn windows_refuses_a_multiplexor_without_known_members() {
        for hardware in [false, true] {
            let adapter = WindowsAdapter {
                if_type: 6,
                tunnel_type: 0,
                hardware,
                description: "Microsoft Network Adapter Multiplexor Driver #2".into(),
            };
            assert!(!windows_lan_kind(&adapter), "multiplexor hardware flag: {hardware}");
        }
    }

    /// The readers themselves, against the machine the test runs on: a neighbour's address in
    /// `RAGON_TEST_LAN_ADDRESS`, an address reached through a router or a VPN in
    /// `RAGON_TEST_ROUTED_ADDRESS`.
    #[test]
    #[ignore = "needs the addresses of the network it runs on"]
    fn the_machines_own_interfaces_and_routes_are_read() {
        let address = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
        assert!(is_local(&address("RAGON_TEST_LAN_ADDRESS")));
        assert!(!is_local(&address("RAGON_TEST_ROUTED_ADDRESS")));
    }
}
