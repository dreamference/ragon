//! Classify the actual destination of a gate request before opening a connection.
//! The connector receives the same addresses that passed the VPN route check.

use anyhow::{Context, Result, bail};
use ipnet::IpNet;
use ragon_node_locator as locator;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Network {
    addresses: Vec<String>,
    domain: String,
}

impl Network {
    fn from_status(status: &Value) -> Option<Self> {
        let mut addresses = Vec::new();
        for key in ["netbirdIp", "netbirdIpv6"] {
            let Some(value) = status[key].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let network = match value.parse::<IpNet>() {
                Ok(network) => network,
                Err(_) => {
                    let ip = value.parse::<IpAddr>().ok()?;
                    let interface = if_addrs::get_if_addrs()
                        .ok()?
                        .into_iter()
                        .find(|i| i.ip() == ip)?;
                    let prefix = match interface.addr {
                        if_addrs::IfAddr::V4(a) => a.prefixlen,
                        if_addrs::IfAddr::V6(a) => a.prefixlen,
                    };
                    IpNet::new(ip, prefix).ok()?
                }
            };
            addresses.push(network.to_string());
        }
        let fqdn = status["fqdn"].as_str().unwrap_or("").trim_end_matches('.');
        let domain = fqdn
            .split_once('.')
            .map(|(_, d)| d.to_ascii_lowercase())
            .unwrap_or_default();
        (!addresses.is_empty()).then_some(Self { addresses, domain })
    }

    fn covers_name(&self, host: &str) -> bool {
        !self.domain.is_empty()
            && host
                .trim_end_matches('.')
                .strip_suffix(&self.domain)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
    }

    fn covers_address(&self, ip: IpAddr) -> Result<bool> {
        let networks: Vec<IpNet> = self
            .addresses
            .iter()
            .map(|n| n.parse())
            .collect::<Result<_, _>>()?;
        Self::on_network(ip, &networks, |address| {
            let devices: Vec<_> = if_addrs::get_if_addrs()?
                .into_iter()
                .filter(|i| networks.iter().any(|net| net.addr() == i.ip()))
                .collect();
            if devices.is_empty() {
                return Ok(false);
            }
            routed_by(address, &devices)
        })
    }

    fn on_network(
        ip: IpAddr,
        networks: &[IpNet],
        route: impl FnOnce(IpAddr) -> Result<bool>,
    ) -> Result<bool> {
        let ip = ip.to_canonical();
        if networks.iter().any(|net| net.contains(&ip)) {
            return Ok(true);
        }
        if ip.is_loopback() {
            return Ok(false);
        }
        route(ip)
    }

    fn current(path: &Path) -> Result<Option<Self>> {
        #[cfg(test)]
        if tests::NO_VPN.with(std::cell::Cell::get) {
            return Ok(None);
        }
        #[cfg(test)]
        if let Some(network) = tests::FAKE_NETWORK.with(|value| value.borrow().clone()) {
            return Self::remember_at(path, Some(network));
        }
        #[cfg(all(test, unix))]
        if tests::VPN_ANSWERS.with(|slot| slot.borrow().is_some()) {
            return Self::ask(path, tests::answer_vpn_question);
        }
        let program = netbird_program();
        #[cfg(test)]
        let program = tests::VPN_PROGRAM.with(|slot| slot.borrow().clone()).unwrap_or(program);
        let Some(program) = program else {
            // An unsupported install can still own the last network. Never run a PATH lookalike.
            if netbird_on_path() {
                let previous = Self::recorded(&read_record(path)?)?;
                return previous
                    .map(Some)
                    .context("cannot read the installed VPN's network");
            }
            return Ok(None);
        };
        Self::ask(path, |limit| {
            let mut command = std::process::Command::new(&program);
            command.args(["status", "--json"]);
            locator::output_within(command, limit).and_then(|text| serde_json::from_str(&text).ok())
        })
    }

    /// The VPN's network from its status, else the recorded one. A new home has none recorded: there
    /// a busy machine's slow answer is asked for again, with more time, before the command ends.
    fn ask(path: &Path, mut status: impl FnMut(Duration) -> Option<Value>) -> Result<Option<Self>> {
        Self::network_for_status(path, status(Duration::from_secs(2)).as_ref())
            .or_else(|_| Self::network_for_status(path, status(Duration::from_secs(15)).as_ref()))
    }

    fn network_for_status(path: &Path, status: Option<&Value>) -> Result<Option<Self>> {
        let known = Self::remember_at(path, status.and_then(Self::from_status))?;
        if known.is_some() {
            return Ok(known);
        }
        if damaged_path(path).exists() {
            bail!(
                "cannot read the installed VPN's network: {} was damaged; connect the VPN once, \
                 or delete {}",
                path.display(),
                damaged_path(path).display()
            );
        }
        // A fresh install can report a real logged-out state before it owns any network.
        if status.is_some_and(|s| {
            matches!(
                s["daemonStatus"].as_str(),
                Some("NeedsLogin" | "Disconnected" | "Idle")
            ) && s["management"]["connected"].as_bool() != Some(true)
                && ["netbirdIp", "netbirdIpv6"]
                    .iter()
                    .all(|key| s[*key].is_null() || s[*key].as_str() == Some(""))
        }) {
            return Ok(None);
        }
        bail!("cannot read the installed VPN's network")
    }

    fn recorded(record: &Value) -> Result<Option<Self>> {
        let Some(value) = record.get("netbird_network") else {
            return Ok(None);
        };
        let networks = value.as_str().context("invalid saved VPN network")?;
        let addresses = networks
            .split_whitespace()
            .map(|n| n.parse::<IpNet>().map(|n| n.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(Self {
            addresses,
            domain: record["netbird_domain"].as_str().unwrap_or("").to_string(),
        }))
    }

    fn remember_at(path: &Path, live: Option<Self>) -> Result<Option<Self>> {
        let stored = read_record(path)?;
        if let Some(network) = live {
            // A saved network that cannot be read is replaced by the live one.
            if Self::recorded(&stored).ok().flatten().as_ref() != Some(&network) {
                update_record(path, |record| {
                    record["netbird_network"] = Value::String(network.addresses.join(" "));
                    record["netbird_domain"] = Value::String(network.domain.clone());
                    Ok(())
                })?;
            }
            Ok(Some(network))
        } else {
            Self::recorded(&stored)
        }
    }
}

fn netbird_program() -> Option<PathBuf> {
    #[cfg(windows)]
    let candidates = {
        use winreg::{
            RegKey,
            enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY},
        };
        let key = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(
                r"SOFTWARE\Microsoft\Windows\CurrentVersion",
                KEY_READ | KEY_WOW64_64KEY,
            )
            .ok()?;
        let root = PathBuf::from(
            key.get_value::<std::ffi::OsString, _>("ProgramFilesDir")
                .ok()?,
        );
        [
            root.join("Ragon/NetBird/netbird.exe"),
            root.join("NetBird/netbird.exe"),
        ]
    };
    #[cfg(not(windows))]
    let candidates = [
        "/usr/local/bin/netbird",
        "/usr/bin/netbird",
        #[cfg(target_os = "macos")]
        "/Applications/NetBird.app/Contents/MacOS/netbird",
    ]
    .map(PathBuf::from);
    candidates.into_iter().find(|file| file.is_file())
}

fn netbird_on_path() -> bool {
    let binary = if cfg!(windows) {
        "netbird.exe"
    } else {
        "netbird"
    };
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|folder| folder.join(binary).is_file())
    })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn routed_by(ip: IpAddr, devices: &[if_addrs::Interface]) -> Result<bool> {
    use std::process::Command;
    #[cfg(target_os = "linux")]
    let command = {
        let mut command = Command::new(if Path::new("/usr/sbin/ip").is_file() {
            "/usr/sbin/ip"
        } else {
            "/sbin/ip"
        });
        command.args(["-j", "route", "get", &ip.to_string()]);
        command
    };
    #[cfg(target_os = "macos")]
    let command = {
        let mut command = Command::new("/sbin/route");
        command.args([
            "-n",
            "get",
            if ip.is_ipv6() { "-inet6" } else { "-inet" },
            &ip.to_string(),
        ]);
        command
    };
    let text = locator::output_within(command, Duration::from_secs(2))
        .context("cannot determine the route to the node")?;
    #[cfg(target_os = "linux")]
    let route: Value = serde_json::from_str(&text)?;
    #[cfg(target_os = "linux")]
    let device = route[0]["dev"].as_str();
    #[cfg(target_os = "macos")]
    let device = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("interface:").map(str::trim));
    let name = device.context("the route to the node has no interface")?;
    Ok(devices.iter().any(|i| i.name == name))
}

#[cfg(windows)]
fn routed_by(ip: IpAddr, devices: &[if_addrs::Interface]) -> Result<bool> {
    use std::mem::MaybeUninit;
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetBestRoute2, MIB_IPFORWARD_ROW2};
    use windows_sys::Win32::Networking::WinSock::SOCKADDR_INET;
    let address = socket2::SockAddr::from(SocketAddr::new(ip, 0));
    let mut row = MaybeUninit::<MIB_IPFORWARD_ROW2>::uninit();
    let mut source = MaybeUninit::<SOCKADDR_INET>::uninit();
    // The address is a fully initialized sockaddr of the selected family; both outputs live
    // through the call and are read only after the IP Helper reports success.
    let status = unsafe {
        GetBestRoute2(
            std::ptr::null(),
            0,
            std::ptr::null(),
            address.as_ptr().cast(),
            0,
            row.as_mut_ptr(),
            source.as_mut_ptr(),
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32).into());
    }
    let index = unsafe { row.assume_init() }.InterfaceIndex;
    Ok(devices.iter().any(|i| i.index == Some(index)))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn routed_by(_: IpAddr, _: &[if_addrs::Interface]) -> Result<bool> {
    bail!("cannot determine the route to the node on this platform")
}

/// The record. A damaged one is moved aside by the first read of it, under the lock of its writers.
fn read_record(path: &Path) -> io::Result<Value> {
    match parse_record(path) {
        Ok(record) if record.is_object() => Ok(record),
        Err(error) if !is_damaged(&error) => Err(error),
        _ => {
            let _lock = record_lock(path)?;
            quarantined_record(path)
        }
    }
}

fn record_lock(path: &Path) -> io::Result<std::fs::File> {
    crate::node::node_file_lock(path.parent().unwrap_or_else(|| Path::new(".")))
}

/// The record for a caller that holds [`record_lock`]: one that is not a JSON object is renamed
/// to [`damaged_path`] and read as empty. It is read again here, as a writer may have been first.
fn quarantined_record(path: &Path) -> io::Result<Value> {
    match parse_record(path) {
        Ok(record) if record.is_object() => Ok(record),
        Err(error) if !is_damaged(&error) => Err(error),
        _ => {
            let kept = damaged_path(path);
            fs::rename(path, &kept)?;
            eprintln!(
                "{} was damaged; it is kept as {} and written anew.",
                path.display(),
                kept.display()
            );
            Ok(serde_json::json!({}))
        }
    }
}

fn parse_record(path: &Path) -> io::Result<Value> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(serde_json::json!({})),
        Err(e) => Err(e),
    }
}

// Both the remembered node and the VPN snapshot live in node.json. Serialize their updates so
// a late status read cannot resurrect a previous node or discard a concurrently learned network.
/// A record that is not JSON (and not one that could not be read).
fn is_damaged(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof)
}

/// Where [`quarantined_record`] keeps a damaged record. While it is there, a record without a
/// VPN network
/// proves nothing: the damaged one may have named it.
fn damaged_path(path: &Path) -> PathBuf {
    path.with_extension("json.damaged")
}

pub(crate) fn update_record(
    path: &Path,
    update: impl FnOnce(&mut Value) -> io::Result<()>,
) -> io::Result<()> {
    let _lock = record_lock(path)?;
    let mut record = quarantined_record(path)?;
    update(&mut record)?;
    if record.is_null() {
        return fs::remove_file(path);
    }
    let staging = path.with_extension(format!("{}.tmp", std::process::id()));
    let bytes = serde_json::to_vec_pretty(&record)?;
    fs::File::create(&staging)
        .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
        .and_then(|()| fs::rename(&staging, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&staging);
        })
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CheckedRoute(Option<(String, Vec<SocketAddr>)>);

impl CheckedRoute {
    pub(crate) fn apply(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        match &self.0 {
            Some((name, addresses)) => bind(
                builder
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none()),
                name,
                addresses,
            ),
            None => builder,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Destination {
    Direct(CheckedRoute),
    Overlay(Vec<SocketAddr>),
}

static DIRECT: AddressBook = Mutex::new(BTreeMap::new());

/// Snapshot the exact addresses for a dedicated client. An empty binding still prevents DNS.
pub(crate) fn checked_name(name: &str) -> Option<CheckedRoute> {
    let addresses = DIRECT
        .lock()
        .expect("destination bindings")
        .get(name)?
        .clone();
    Some(CheckedRoute(Some((name.to_owned(), addresses))))
}

pub(crate) fn reset() {
    // Clients constructed during a new selection must not fall back to DNS for a formerly
    // checked name. A new successful check replaces the empty resolution.
    for entry in DIRECT.lock().expect("destination bindings").values_mut() {
        entry.clear();
    }
}

fn bind(
    builder: reqwest::ClientBuilder,
    name: &str,
    addresses: &[SocketAddr],
) -> reqwest::ClientBuilder {
    let dns: Vec<_> = dial_order(addresses, cfg!(target_os = "macos"))
        .into_iter()
        .map(|a| SocketAddr::new(a.ip(), 0))
        .collect();
    builder.resolve_to_addrs(name, &dns)
}

/// The addresses a client should try, in order: on macOS the reachable ones first, elsewhere as the
/// resolver gave them. The platform is an argument so that a test on any platform covers both.
fn dial_order(addresses: &[SocketAddr], macos: bool) -> Vec<SocketAddr> {
    if macos {
        reachable_first(addresses)
    } else {
        addresses.to_vec()
    }
}

/// The macOS order. A `.local` name resolves to an IPv6 link-local
/// address (`fe80::/10`) ahead of the IPv4 one on macOS; the binding drops the interface scope, so
/// that address cannot be reached ("No route to host", os error 65). Link-local IPv6 addresses go
/// last, and are dropped when any other address exists.
fn reachable_first(addresses: &[SocketAddr]) -> Vec<SocketAddr> {
    let local = |a: &&SocketAddr| matches!(a.ip(), IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80);
    let mut routable: Vec<SocketAddr> = addresses.iter().filter(|a| !local(a)).copied().collect();
    // IPv4 first: it needs no scope and a LAN node always has one.
    routable.sort_by_key(|a| a.is_ipv6());
    if routable.is_empty() {
        return addresses.to_vec();
    }
    routable
}

pub(crate) fn apply(mut builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    for (name, addresses) in DIRECT.lock().expect("destination bindings").iter() {
        builder = bind(builder, name, addresses);
    }
    builder
}

pub(crate) fn inspect(url: &str, home: &Path) -> Result<Destination> {
    if crate::proxy::is_overlay_host(url) {
        return Ok(Destination::Overlay(Vec::new()));
    }
    let url = reqwest::Url::parse(url)?;
    let host = url
        .host_str()
        .context("missing node host")?
        .trim_matches(['[', ']']);
    let port = url.port_or_known_default().context("missing node port")?;
    if host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
    {
        return Ok(Destination::Direct(CheckedRoute::default()));
    }
    let Some(network) = Network::current(&home.join(locator::NODE_FILE))? else {
        DIRECT.lock().expect("destination bindings").remove(host);
        return Ok(Destination::Direct(CheckedRoute::default()));
    };
    if network.covers_name(host) {
        return Ok(Destination::Overlay(Vec::new()));
    }
    let destination = check_addresses(&DIRECT, host, port, resolve, |ip| {
        network.covers_address(ip)
    })?;
    codex_http_client::ragon_set_routes(apply);
    Ok(destination)
}

/// Codex's clients use `addresses` for `host` in this process and never look it up; with none, they
/// cannot reach it.
pub(crate) fn hold(host: &str, addresses: Vec<SocketAddr>) {
    DIRECT.lock().expect("destination bindings").insert(host.to_owned(), addresses);
    codex_http_client::ragon_set_routes(apply);
}

fn resolve(host: &str, port: u16) -> Vec<SocketAddr> {
    #[cfg(test)]
    if tests::NOTHING_RESOLVES.with(std::cell::Cell::get) {
        return Vec::new();
    }
    #[cfg(test)]
    if let Some(ip) = tests::FAKE_ADDRESS.with(std::cell::Cell::get) {
        return vec![SocketAddr::new(ip, port)];
    }
    crate::auth::system_resolver(host, port)
}

/// A server's name has no address: a machine that is off takes its own `.local` name with it.
#[derive(Debug)]
pub(crate) struct Unresolved;

impl std::fmt::Display for Unresolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the node's address could not be resolved")
    }
}

impl std::error::Error for Unresolved {}

type AddressBook = Mutex<BTreeMap<String, Vec<SocketAddr>>>;

fn check_addresses(
    book: &AddressBook,
    host: &str,
    port: u16,
    resolve: impl FnOnce(&str, u16) -> Vec<SocketAddr>,
    routed: impl Fn(IpAddr) -> Result<bool>,
) -> Result<Destination> {
    let mut bindings = book.lock().expect("destination bindings");
    let addresses: Vec<_> = match bindings.get(host) {
        Some(checked) if !checked.is_empty() => checked
            .iter()
            .map(|a| SocketAddr::new(a.ip(), port))
            .collect(),
        _ => resolve(host, port),
    };
    if addresses.is_empty() {
        return Err(Unresolved.into());
    }
    let mut overlay = Vec::new();
    for address in &addresses {
        if routed(address.ip())? {
            overlay.push(*address);
        }
    }
    if !overlay.is_empty() {
        bindings.insert(host.to_owned(), Vec::new());
        return Ok(Destination::Overlay(overlay));
    }
    bindings.insert(host.to_owned(), addresses.clone());
    Ok(Destination::Direct(CheckedRoute(Some((
        host.to_owned(),
        addresses,
    )))))
}

pub(crate) fn require_direct(url: &str, home: &Path) -> Result<CheckedRoute> {
    if crate::proxy::overlay_binding().is_some_and(|b| b.covers(url)) {
        return Ok(CheckedRoute::default());
    }
    match inspect(url, home)? {
        Destination::Direct(route) => Ok(route),
        Destination::Overlay(_) => bail!("{}", crate::auth::NO_PIN_OVERLAY),
    }
}

/// This thread's test sees a computer without a VPN: the host's own program can take longer than
/// its 2-second limit on a busy test host, and every node check then fails closed.
#[cfg(all(test, unix))]
pub(crate) fn without_vpn() {
    tests::NO_VPN.with(|slot| slot.set(true));
}

/// This thread's stand-in VPN for a test, as [`fake_vpn`], on which no name resolves: a machine
/// that is off takes its own name with it.
#[cfg(test)]
pub(crate) fn fake_vpn_nothing_resolves(domain: &str, ip: IpAddr) {
    let network = Network {
        addresses: vec![format!("{ip}/32")],
        domain: domain.into(),
    };
    tests::FAKE_NETWORK.with(|slot| *slot.borrow_mut() = Some(network));
    tests::NOTHING_RESOLVES.with(|slot| slot.set(true));
}

/// What `netbird status --json` prints. A test that called [`without_vpn`] sees a computer whose
/// client says nothing, and never runs the host's own `netbird` from the PATH (tracker #2511).
pub(crate) fn netbird_status() -> Option<String> {
    #[cfg(all(test, unix))]
    if tests::NO_VPN.with(std::cell::Cell::get) {
        return None;
    }
    locator::netbird_status()
}

/// Windows tests run no VPN client of the host's either way: nothing to switch off.
#[cfg(all(test, not(unix)))]
pub(crate) fn without_vpn() {}

/// This thread's test gets these as its installed VPN client's answers, one per question and the
/// last one again after that; `None` is a question that got no answer. No process is started, so
/// how busy the machine is decides nothing (tracker #2413).
#[cfg(all(test, unix))]
pub(crate) fn vpn_answers(answers: &[Option<serde_json::Value>]) {
    tests::VPN_ANSWERS.with(|slot| *slot.borrow_mut() = Some((answers.to_vec(), Vec::new())));
}

/// The time each question asked of [`vpn_answers`] was given.
#[cfg(all(test, unix))]
pub(crate) fn vpn_questions() -> Vec<std::time::Duration> {
    tests::VPN_ANSWERS.with(|slot| slot.borrow().as_ref().map(|(_, asked)| asked.clone()).unwrap_or_default())
}

/// This thread's test finds `program` as the installed VPN client, or none, and never the host's own.
#[cfg(all(test, unix))]
pub(crate) fn vpn_program(program: Option<PathBuf>) {
    tests::VPN_PROGRAM.with(|slot| *slot.borrow_mut() = Some(program));
}

/// This thread's stand-in VPN for a test: `domain` and `ip` are on it, and every name resolves to
/// `ip`.
#[cfg(test)]
pub(crate) fn fake_vpn(domain: &str, ip: IpAddr) {
    let network = Network {
        addresses: vec![format!("{ip}/32")],
        domain: domain.into(),
    };
    tests::FAKE_NETWORK.with(|slot| *slot.borrow_mut() = Some(network));
    tests::FAKE_ADDRESS.with(|slot| slot.set(Some(ip)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn a_link_local_ipv6_address_is_dropped_when_another_exists_and_ipv4_goes_first() {
        let ll: SocketAddr = "[fe80::1]:8000".parse().unwrap();
        let global: SocketAddr = "[2001:db8::1]:8000".parse().unwrap();
        let v4: SocketAddr = "192.0.2.7:8000".parse().unwrap();
        assert_eq!(reachable_first(&[ll, global, v4]), vec![v4, global]);
        assert_eq!(reachable_first(&[ll, v4]), vec![v4]);
        assert_eq!(reachable_first(&[ll]), vec![ll]);
    }

    #[test]
    fn only_macos_changes_the_order_of_the_addresses() {
        let ll: SocketAddr = "[fe80::1]:8000".parse().unwrap();
        let global: SocketAddr = "[2001:db8::1]:8000".parse().unwrap();
        let v4: SocketAddr = "192.0.2.7:8000".parse().unwrap();
        assert_eq!(dial_order(&[ll, global, v4], false), vec![ll, global, v4]);
        assert_eq!(dial_order(&[ll, global, v4], true), vec![v4, global]);
    }

    thread_local! {
        pub(super) static NO_VPN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static VPN_ANSWERS: std::cell::RefCell<Option<(Vec<Option<serde_json::Value>>, Vec<std::time::Duration>)>> = const { std::cell::RefCell::new(None) };
        pub(super) static VPN_PROGRAM: std::cell::RefCell<Option<Option<PathBuf>>> = const { std::cell::RefCell::new(None) };
        pub(super) static FAKE_ADDRESS: std::cell::Cell<Option<IpAddr>> = const { std::cell::Cell::new(None) };
        pub(super) static NOTHING_RESOLVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static FAKE_NETWORK: std::cell::RefCell<Option<Network>> = const { std::cell::RefCell::new(None) };
    }

    #[cfg(unix)]
    pub(super) fn answer_vpn_question(limit: std::time::Duration) -> Option<serde_json::Value> {
        VPN_ANSWERS.with(|slot| {
            let mut slot = slot.borrow_mut();
            let (answers, asked) = slot.as_mut()?;
            asked.push(limit);
            answers.get(asked.len() - 1).or_else(|| answers.last()).cloned().flatten()
        })
    }

    /// The stand-in client is found on the `PATH` of a further process and leaves a mark each time it
    /// is started. It is asked first without the switch, or no mark would prove nothing.
    #[test]
    fn a_test_without_a_vpn_never_asks_the_hosts_netbird_client() {
        const FOLDER: &str = "RAGON_TEST_STAND_IN_NETBIRD";
        if let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) {
            let asked = folder.join("asked");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !asked.exists() {
                assert!(std::time::Instant::now() < deadline, "step: the stand-in netbird was never started");
                super::netbird_status();
            }
            fs::remove_file(&asked).unwrap();
            super::without_vpn();
            assert_eq!(super::netbird_status(), None);
            assert!(!asked.exists(), "the netbird of the PATH was asked");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        stand_in_netbird(dir.path());
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "destination::tests::a_test_without_a_vpn_never_asks_the_hosts_netbird_client",
                "--nocapture",
            ])
            .env(FOLDER, dir.path())
            .env("PATH", dir.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{said} {}", String::from_utf8_lossy(&out.stderr));
        assert!(said.contains("1 passed"), "the further process ran no test: {said}");
    }

    /// A `netbird` in `folder` that writes `asked` beside itself and answers as a client does.
    #[cfg(unix)]
    fn stand_in_netbird(folder: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let program = folder.join("netbird");
        fs::write(&program, "#!/bin/sh\n: > \"${0%/*}/asked\"\necho '{}'\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The same for Windows, which starts only a real program from the `PATH`: made with the C#
    /// compiler that is part of Windows, as a test's own home hides an installed Rust.
    #[cfg(windows)]
    fn stand_in_netbird(folder: &Path) {
        let source = folder.join("netbird.cs");
        fs::write(
            &source,
            r#"class Netbird {
                static void Main() {
                    var folder = System.AppDomain.CurrentDomain.BaseDirectory;
                    System.IO.File.WriteAllText(System.IO.Path.Combine(folder, "asked"), "");
                    System.Console.WriteLine("{}");
                }
            }"#,
        )
        .unwrap();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let compiler = ["Framework64", "FrameworkArm64", "Framework"]
            .map(|kind| system.join("Microsoft.NET").join(kind).join("v4.0.30319").join("csc.exe"))
            .into_iter()
            .find(|file| file.is_file())
            .expect("the C# compiler of Windows");
        let made = std::process::Command::new(compiler)
            .arg("/nologo")
            .arg(format!("/out:{}", folder.join("netbird.exe").display()))
            .arg(&source)
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
    }

    // Each entry point runs in a fresh process with a private home and a synthetic NetBird view.
    #[test]
    fn unpinned_vpn_addresses_are_refused_from_each_host_source() {
        const DRIVER: &str = "RAGON_TEST_VPN_SOURCE";
        const NAME: &str = "node-address.invalid";
        if let Ok(source) = std::env::var(DRIVER) {
            let home = locator::codex_home().unwrap();
            let port: u16 = std::env::var("RAGON_TEST_LISTENER_PORT")
                .unwrap()
                .parse()
                .unwrap();
            let ip = Ipv4Addr::LOCALHOST;
            let host = format!("http://{NAME}:{port}");
            let state = Network {
                addresses: vec![format!("{ip}/32")],
                domain: "vpn.invalid".into(),
            };
            FAKE_NETWORK.with(|slot| *slot.borrow_mut() = Some(state));
            FAKE_ADDRESS.with(|slot| slot.set(Some(ip.into())));
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                if source == "typed" {
                    let refused = crate::auth::commands::connect(&host, &home).await.err().unwrap();
                    eprintln!("{refused}");
                    assert!(locator::remembered_at(&home.join(locator::NODE_FILE)).is_none());
                } else {
                    let err = crate::node::resolve_host(false).await.unwrap_err();
                    assert!(
                        err.to_string().contains(crate::auth::NO_PIN_OVERLAY),
                        "{err}"
                    );
                }
                let err = crate::auth::secure_gate(&host, &home, "", "")
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains(crate::auth::NO_PIN_OVERLAY));
                assert!(!crate::auth::pin::path(&home, "fixture").exists());
                if source == "environment" {
                    check_readiness_uses_the_admitted_server().await;
                }
            });
            return;
        }
        for source in ["environment", "config", "remembered", "typed"] {
            let sentinel = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            sentinel.set_nonblocking(true).unwrap();
            let port = sentinel.local_addr().unwrap().port();
            let host = format!("http://{NAME}:{port}");
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            let config = home.join("config.toml");
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "destination::tests::unpinned_vpn_addresses_are_refused_from_each_host_source",
                    "--nocapture",
                ])
                .current_dir(home)
                .env(DRIVER, source)
                .env("RAGON_TEST_LISTENER_PORT", port.to_string())
                .env("HOME", home)
                .env("USERPROFILE", home)
                .env("ProgramData", home)
                .env("CODEX_HOME", home)
                .env("DREAMFERENCE_CONFIG_PATH", &config)
                .env_remove("DREAMFERENCE_VLLM_HOST");
            match source {
                "environment" => {
                    child.env("DREAMFERENCE_VLLM_HOST", &host);
                }
                "config" => {
                    fs::write(&config, format!("vllm_host = \"{host}\"\n")).unwrap();
                }
                "remembered" => {
                    fs::write(
                        home.join(locator::NODE_FILE),
                        serde_json::json!({"address": NAME, "model_port": port}).to_string(),
                    )
                    .unwrap();
                }
                _ => {}
            }
            let out = child.output().unwrap();
            assert!(
                out.status.success(),
                "{source}: {} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            if source == "typed" {
                assert!(String::from_utf8_lossy(&out.stderr).contains(crate::auth::NO_PIN_OVERLAY));
            }
            assert_eq!(
                sentinel.accept().unwrap_err().kind(),
                io::ErrorKind::WouldBlock,
                "{source} connected to an unpinned node"
            );
        }
    }

    // Run in the isolated child. The regular resolver has no answer for the fixture name.
    async fn check_readiness_uses_the_admitted_server() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let name = "checked-readiness.invalid";
        let server = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = server.local_addr().unwrap();
        let host = format!("http://{name}:{}", address.port());
        let checked = check_addresses(
            &DIRECT,
            name,
            address.port(),
            |_, _| vec![address],
            |_| Ok(false),
        )
        .unwrap();
        assert!(matches!(checked, Destination::Direct(_)));

        // No fallback lookup can run after a successful address check.
        let fallback = std::future::poll_fn(
            |_| -> std::task::Poll<io::Result<std::vec::IntoIter<SocketAddr>>> {
                panic!("readiness attempted another DNS lookup")
            },
        );
        crate::resolved_probe_client(name, Duration::ZERO, fallback)
            .await
            .unwrap();
        let reply = tokio::spawn(async move {
            let (mut client, _) = server.accept().await.unwrap();
            let mut request = [0; 1024];
            let n = client.read(&mut request).await.unwrap();
            assert!(request[..n].starts_with(b"GET /v1/models "));
            let body = r#"{"data":[{"id":"checked-readiness"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            client.write_all(response.as_bytes()).await.unwrap();
        });
        let (model, _) = crate::wait_for_model_within(&host, Duration::ZERO, Duration::ZERO, &|| false)
            .await
            .unwrap();
        assert_eq!(model.id, "checked-readiness");
        reply.await.unwrap();
    }

    #[test]
    fn only_the_reported_prefix_and_routes_through_its_interface_count() {
        let local = Ipv4Addr::new(100, 96, 7, 1);
        let peer = Ipv4Addr::new(100, 96, 8, 1);
        let other_vpn = Ipv4Addr::new(100, 97, 8, 1);
        let routed = Ipv4Addr::new(192, 0, 2, 1);
        let networks = [IpNet::new(local.into(), 16).unwrap()];
        for (ip, expected) in [(peer, true), (other_vpn, false), (routed, true)] {
            let route = |addr: IpAddr| Ok(addr == IpAddr::V4(routed));
            assert_eq!(
                Network::on_network(ip.into(), &networks, route).unwrap(),
                expected
            );
            assert_eq!(
                Network::on_network(ip.to_ipv6_mapped().into(), &networks, route).unwrap(),
                expected
            );
        }
        assert!(
            Network::on_network(other_vpn.into(), &networks, |_| bail!("route unavailable"))
                .is_err()
        );
    }

    #[test]
    fn unreadable_status_reuses_the_recorded_network_without_changing_the_node() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(locator::NODE_FILE);
        let local = Ipv4Addr::new(100, 96, 7, 1);
        fs::write(
            &path,
            serde_json::json!({"address": "test.invalid", "node": "chosen"}).to_string(),
        )
        .unwrap();
        let state = Network::from_status(&serde_json::json!({
            "netbirdIp": format!("{local}/16"), "fqdn": "peer.overlay.invalid"
        }))
        .unwrap();
        assert!(state.covers_name("alias.overlay.invalid."));
        assert!(!state.covers_name("alias.otheroverlay.invalid"));
        let logged_out = serde_json::json!({"daemonStatus": "NeedsLogin", "netbirdIp": ""});
        assert_eq!(
            Network::network_for_status(&path, Some(&logged_out)).unwrap(),
            None
        );
        assert!(Network::network_for_status(&path, None).is_err());
        Network::remember_at(&path, Some(state.clone())).unwrap();
        assert_eq!(
            Network::network_for_status(&path, Some(&logged_out)).unwrap(),
            Some(state.clone())
        );
        assert_eq!(
            Network::network_for_status(&path, None).unwrap(),
            Some(state.clone())
        );
        assert_eq!(Network::remember_at(&path, None).unwrap(), Some(state));
        assert_eq!(locator::remembered_at(&path).unwrap().node, "chosen");
    }

    #[test]
    fn a_slow_first_status_is_asked_for_again_when_no_network_is_recorded() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(locator::NODE_FILE);
        let local = Ipv4Addr::new(100, 96, 7, 1);
        let slow = |asked: &mut Vec<Duration>, limit: Duration| {
            asked.push(limit);
            (limit > Duration::from_secs(5)).then(|| {
                serde_json::json!({"netbirdIp": format!("{local}/16"), "fqdn": "peer.overlay.invalid"})
            })
        };
        let mut asked = Vec::new();
        let network = Network::ask(&path, |limit| slow(&mut asked, limit)).unwrap();
        assert!(network.is_some_and(|network| network.covers_name("peer.overlay.invalid")));
        assert_eq!(asked.len(), 2);
        // Now it is recorded: a slow answer costs one short question.
        asked.clear();
        assert!(
            Network::ask(&path, |limit| slow(&mut asked, limit))
                .unwrap()
                .is_some()
        );
        assert_eq!(asked, [Duration::from_secs(2)]);
        // No answer at all still ends the command.
        let empty = temp.path().join("empty.json");
        let mut times = 0;
        assert!(
            Network::ask(&empty, |_| {
                times += 1;
                None
            })
            .is_err()
        );
        assert_eq!(times, 2);
    }

    #[test]
    async fn the_http_client_uses_only_the_checked_address() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let name = "checked-destination.invalid";
        let book = Mutex::default();
        let first = check_addresses(
            &book,
            name,
            address.port(),
            |_, _| vec![address],
            |_| Ok(false),
        )
        .unwrap();
        let Destination::Direct(route) = first else {
            panic!("direct route expected")
        };
        let next = check_addresses(
            &book,
            name,
            address.port(),
            |_, _| panic!("second DNS lookup"),
            |_| Ok(false),
        )
        .unwrap();
        assert!(matches!(next, Destination::Direct(_)));
        let accept = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = peer.read(&mut request).await.unwrap();
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let client = route.apply(reqwest::Client::builder()).build().unwrap();
        let response = client
            .get(format!("http://{name}:{}", address.port()))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        accept.await.unwrap();
        let refused = check_addresses(
            &book,
            name,
            address.port(),
            |_, _| panic!("second DNS lookup"),
            |_| Ok(true),
        )
        .unwrap();
        assert!(matches!(refused, Destination::Overlay(_)));
        assert!(book.lock().unwrap()[name].is_empty());
    }

    #[test]
    fn a_damaged_record_is_quarantined_by_the_first_read() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("node.json");
        let kept = temp.path().join("node.json.damaged");
        let logged_out = serde_json::json!({"daemonStatus": "NeedsLogin"});
        for damaged in [&b""[..], b"{\"node\"", b"[]"] {
            // No writer runs first: the VPN read itself meets the damaged record.
            std::fs::write(&path, damaged).unwrap();
            let refused = Network::network_for_status(&path, Some(&logged_out))
                .expect_err("a logged-out VPN and a damaged record prove nothing");
            assert!(refused.to_string().contains("was damaged"), "{refused:#}");
            assert_eq!(std::fs::read(&kept).unwrap(), damaged);
            assert_eq!(Network::remember_at(&path, None).unwrap(), None);
            std::fs::remove_file(&kept).unwrap();
        }
    }

    #[test]
    fn a_live_network_replaces_a_malformed_saved_one() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("node.json");
        let live = Network {
            addresses: vec![format!("{}/32", std::net::Ipv4Addr::LOCALHOST)],
            domain: String::new(),
        };
        for malformed in [serde_json::json!(7), serde_json::json!("not-a-network")] {
            let record = serde_json::json!({"node": "n", "netbird_network": malformed});
            std::fs::write(&path, record.to_string()).unwrap();
            // Without a live network the saved one still counts, and it cannot be read.
            assert!(Network::remember_at(&path, None).is_err());
            let learned = Network::remember_at(&path, Some(live.clone())).unwrap();
            assert_eq!(learned.as_ref(), Some(&live));
            assert_eq!(read_record(&path).unwrap()["node"], "n");
            assert_eq!(Network::remember_at(&path, None).unwrap(), Some(live.clone()));
        }
    }

    #[test]
        fn damaged_node_record_is_quarantined_and_repaired() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("node.json");
        let logged_out = serde_json::json!({"daemonStatus": "NeedsLogin"});
        let live = Network {
            addresses: vec![format!("{}/32", std::net::Ipv4Addr::LOCALHOST)],
            domain: String::new(),
        };
        for damaged in [&b""[..], b"{\"node\"", b"[]"] {
            std::fs::write(&path, damaged).unwrap();
            update_record(&path, |record| {
                record["node"] = "n".into();
                Ok(())
            })
            .unwrap();
            assert_eq!(read_record(&path).unwrap()["node"], "n");
            assert_eq!(std::fs::read(temp.path().join("node.json.damaged")).unwrap(), damaged);
            // The lost record may have named a network: a logged-out VPN proves nothing.
            assert!(Network::network_for_status(&path, Some(&logged_out)).is_err());
            std::fs::write(&path, damaged).unwrap();
            let learned = Network::remember_at(&path, Some(live.clone())).unwrap();
            assert_eq!(learned.as_ref(), Some(&live));
            let kept = Network::network_for_status(&path, Some(&logged_out)).unwrap();
            assert_eq!(kept.as_ref(), Some(&live));
        }
    }
}
