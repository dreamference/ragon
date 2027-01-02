//! `ragon web …` (specs/DREAMFERENCE_RAGON_ASK.md §4.1).
//!
//! - `serve [--lan] [--port N]`: the server in the foreground; what the user unit runs.
//! - `start [--lan] [--port N]`, `stop`: the user unit `ragon-web.service` (on macOS the launchd
//!   agent `ai.dreamference.ragon-web` in `~/Library/LaunchAgents`). `--port` is for a
//!   second Linux user on the node, whose server cannot also take 3100 (a Signal bridge of their
//!   own answers through it, specs/DREAMFERENCE_RAGON_SIGNAL.md §18).
//! - `status`: whether it answers, where, and how many devices are paired.
//! - `open [--no-browser | --print-url]`: opens the page in this machine's browser, which then
//!   signs in with the account's username and password; `--print-url` prints the address alone,
//!   for the desktop app's Ask window.
//! - `pair`: says that pairing was replaced by sign-in; with the sync hub on, an eight-digit code
//!   for another computer's sync agent, for ten minutes.
//! - `devices`, `revoke <device>`: paired devices (sync agents, Signal bridges, and browsers
//!   paired before sign-in, which open nothing now), and ending one;
//!   `devices --scope <device> watch|control` narrows a device to watching other devices' threads,
//!   or gives it control again (specs/DREAMFERENCE_RAGON_SYNC.md §5.1).
//! - `owner-pairing issue … | register … | remove …`: automations hop credentials for a paired
//!   fleet node (`issue` on the member writes one, `register` on the primary stores it).
//! - `ask [--port N] <question>`: one Ask thread through the running server, for scripts and the
//!   egress audit (ask_client.rs).
//!
//! `--lan` is refused unless this machine is an advertised node (`ragon-admin node enable`), the
//! one case in which Ragon offers anything to the network. On a Windows node the supervisor
//! service runs `serve --lan` from the node's web home (`--node-home`, the launcher's src/web.rs),
//! whose `node-advertise.json` says the node shares its web UI, and the server makes the node's
//! certificate itself (node_tls.rs): a Windows node has no gate that would.

use std::io::Read;
use std::io::Write;
use std::net::SocketAddr;
use std::net::TcpStream;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use serde_json::json;

use crate::app_server;
use crate::app_server::Launch;
use crate::auth;
use crate::server;
use crate::server::Config;
use crate::server::DEFAULT_PORT;
use crate::server::Server;

pub const UNIT_NAME: &str = "ragon-web.service";

const USAGE: &str = "Usage: ragon web start [--lan] [--port N] | stop | status | open [--no-browser | --print-url] | pair | phone [on|off] [--primary <127.0.0.1:PORT|default>] | devices [--scope <device> watch|control] | revoke <device> | owner-pairing <issue|register|remove> | serve [--lan] [--port N] [--accounts-port N] | ask [--port N] <question>";

/// What the launcher tells `ragon web`.
#[derive(Clone, Debug)]
pub struct Environment {
    /// `ragon`'s home folder (`~/.ragon`).
    pub codex_home: PathBuf,
    /// The user's home folder: the node's settings and the user unit live under it.
    pub home: PathBuf,
    /// The `ragon` binary.
    pub ragon: PathBuf,
    /// Environment for the app-server it starts: the model server, so the child never browses.
    pub child_env: Vec<(String, String)>,
}

impl Environment {
    pub fn state_dir(&self) -> PathBuf {
        auth::state_dir(&self.codex_home)
    }
}

/// Async readiness check run before starting the Linux automations scheduler inside `ragon web serve`.
pub type RunnerReadyCheck = std::sync::Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send + Sync,
>;

/// Gate and bounded retry schedule for starting the Linux automations scheduler inside `ragon web serve`.
#[derive(Clone)]
pub struct RunnerGate {
    pub check: RunnerReadyCheck,
    pub initial_retry: Duration,
    pub max_retry: Duration,
}

impl RunnerGate {
    pub fn new(check: RunnerReadyCheck) -> Self {
        Self {
            check,
            initial_retry: Duration::from_secs(1),
            max_retry: Duration::from_secs(30),
        }
    }

    pub fn for_ragon_path(ragon: PathBuf) -> Self {
        Self::new(std::sync::Arc::new(move || {
            let ready = executable_runner_beside(&ragon).is_some();
            Box::pin(async move { ready })
        }))
    }
}

fn executable_runner_beside(ragon: &Path) -> Option<PathBuf> {
    use ragon_automations_sched::host::{runner_beside_launcher, runner_is_executable};

    let runner = runner_beside_launcher(ragon);
    runner_is_executable(&runner).then_some(runner)
}

/// Whether this machine is an advertised node that shares its web UI
/// (`~/.config/dreamference/node-advertise.json`, written by `ragon-admin node enable`).
pub fn advertised_web(home: &Path) -> bool {
    let path = home.join(".config/dreamference/node-advertise.json");
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let Ok(value) = serde_json::from_str::<Value>(&text) else { return false };
    value.get("advertise") == Some(&Value::Bool(true)) && value.get("web") != Some(&Value::Bool(false))
}

/// The folder of the system's daemons on a Mac, None elsewhere.
fn mac_daemons() -> Option<PathBuf> {
    // A test never reads this machine's own daemons: it names a folder of its own, or there is none.
    #[cfg(test)]
    {
        tests::MAC_DAEMONS.with_borrow(Clone::clone)
    }
    #[cfg(not(test))]
    {
        cfg!(target_os = "macos").then(|| ragon_supervisor::macos_launchd::DAEMONS_DIR.into())
    }
}

/// Whether `--lan` may serve this machine's network: the user's own settings say so, or this Mac is an
/// installed node that does. A "no" in the user's settings or in the node's holds against the other.
fn shares_web(home: &Path) -> bool {
    match mac_daemons().and_then(|daemons| mac_node_shares_web(&daemons)) {
        Some(node) => node && !denies_web(home),
        None => advertised_web(home),
    }
}

/// Whether the settings under `home` say no to sharing: `advertise` or `web` set to anything but yes,
/// or a file that is there and cannot be read. Settings that name neither say nothing.
fn denies_web(home: &Path) -> bool {
    let path = home.join(".config/dreamference/node-advertise.json");
    if let Err(error) = std::fs::symlink_metadata(&path) {
        return error.kind() != std::io::ErrorKind::NotFound;
    }
    let Ok(text) = std::fs::read_to_string(path) else { return true };
    let Ok(Value::Object(settings)) = serde_json::from_str(&text) else { return true };
    ["advertise", "web"].iter().any(|key| settings.get(*key).is_some_and(|set| set != &Value::Bool(true)))
}

/// What this Mac's installed node says of sharing its page: None when there is no node, or it has no id
/// and its settings do not say no (it advertises nothing then). `install.sh` writes only the node id into
/// the node's home, and the daemon advertises the node with it; what the settings beside it say, when
/// there are any, holds. Failed discovery denies sharing.
fn mac_node_shares_web(daemons: &Path) -> Option<bool> {
    let node = match ragon_supervisor::macos_launchd::daemon_node(daemons) {
        Ok(node) => node?,
        Err(_) => return Some(false),
    };
    // The daemon's HOME is the folder that holds its state folder (`macos_launchd::NODE_HOME`).
    let home = node.state.parent()?;
    let settings = home.join(".config/dreamference");
    let path = settings.join("node-advertise.json");
    let unset = std::fs::symlink_metadata(&path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    if !unset && !advertised_web(home) {
        // A first picture-input write carries no advertisement choice.
        let pictures_only = std::fs::read_to_string(path).ok()
            .and_then(|text| serde_json::from_str::<serde_json::Map<String, Value>>(&text).ok())
            .is_some_and(|values| values.len() == 1 && values.get("picture_input").is_some_and(Value::is_boolean));
        if !pictures_only {
            return Some(false);
        }
    }
    std::fs::read_to_string(settings.join("node-id")).is_ok_and(|id| !id.trim().is_empty()).then_some(true)
}

/// Why `--lan` is refused on a machine that is not an advertised node, and what to do. Windows has
/// no `ragon-admin`: there a user's own `ragon web` is sent to the node install, not to a step it
/// cannot run, and then starts the page itself (no service of the node serves it); the
/// installer (`install.ps1 -Role node`) writes the same file this reads. A Mac has no `ragon-admin`
/// for it either: there the installer advertises the node.
pub fn lan_refusal(os: &str) -> &'static str {
    if os == "windows" {
        "--lan serves the web UI to the network, which on Windows only an advertised node does: install the node (install.ps1 -Role node), then run `ragon web start --lan` (the node's service does not serve the web UI by itself), or set \"advertise\": true in .config\\dreamference\\node-advertise.json in your user folder."
    } else if os == "macos" {
        "--lan serves the web UI to the network, which on a Mac only an advertised node does: install the node with `install.sh --role node`, without --no-advertise, and with no \"web\": false in /Library/Application Support/Ragon/.config/dreamference/node-advertise.json or in your own ~/.config/dreamference/node-advertise.json. For this Mac alone, run `ragon web start`."
    } else {
        "--lan serves the web UI to the network, which only an advertised node does: run `ragon-admin node enable` first."
    }
}

/// The `ragon-admin` the "Phone on the overlay" button runs, found where the installer put it (the
/// symlink, the venv, a macOS Application Support venv, beside the launcher). None when this is not
/// a remote-access peer or no `ragon-admin` exists (a Windows node has none): the button is then not
/// offered, instead of answering 502 on every click.
pub fn phone_admin_for(home: &Path, launcher: &Path, remote_peer: bool) -> Option<PathBuf> {
    if !remote_peer || cfg!(windows) {
        return None;
    }
    let admin = crate::admin::runtime::resolve_admin_executable(home, launcher).ok()?;
    admin.is_file().then_some(admin)
}

/// This node's name in the remote-access overlay (`~/.config/dreamference/remote/remote.json`,
/// written by `ragon-admin remote setup`), once the node is a peer: an enrolled client off the LAN
/// opens `http://<that name>:3100/` (REMOTE_ACCESS §4.3). Only a name of the node's own shape
/// (`ragon-<id>.<domain>`, letters, digits, dots and hyphens) is taken. Err when the file is there
/// and cannot be used.
pub fn held_overlay_name(home: &Path) -> Result<Option<String>, String> {
    let node_dir = windows_node_dir();
    recorded_overlay_name(home, cfg!(windows), node_dir.as_deref())
}

fn windows_node_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    crate::node_sidecars::node_dir_from(std::env::var_os(crate::node_sidecars::NODE_DIR_VAR)).or_else(|| {
        crate::node_sidecars::node_dir_from(std::env::var_os("ProgramData")).map(|dir| dir.join("Ragon"))
    })
}

pub(crate) fn admin_windows_node_dir(home: &Path) -> Option<PathBuf> {
    windows_node_dir().filter(|dir| is_windows_node_web_home(home, dir))
}

fn is_windows_node_web_home(home: &Path, node_dir: &Path) -> bool {
    home == node_dir.join("web")
}

fn admin_node_id_file_in(home: &Path, windows: bool, node_dir: Option<&Path>) -> PathBuf {
    let service = node_dir.filter(|dir| windows && is_windows_node_web_home(home, dir));
    node_id_file(home, service.is_some(), service)
}

pub(crate) fn admin_node_id_file(home: &Path) -> PathBuf {
    admin_node_id_file_in(home, cfg!(windows), windows_node_dir().as_deref())
}

/// [`overlay_name`] for a caller that has nothing to keep: None too when `remote.json` is there and
/// cannot be used, which is said once per reason (the Mac's supervisor asks again and again).
pub fn overlay_name(home: &Path) -> Option<String> {
    static SAID: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    held_overlay_name(home).unwrap_or_else(|why| {
        let mut said = SAID.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *said != why {
            eprintln!("This node's name on the overlay is not known: {why}.");
            *said = why;
        }
        None
    })
}

/// [`recorded_overlay_name`] without the reason.
pub fn overlay_name_in(home: &Path, windows: bool, node_dir: Option<&Path>) -> Option<String> {
    recorded_overlay_name(home, windows, node_dir).unwrap_or_default()
}

/// [`held_overlay_name`] with the platform and the node's data folder given (for the tests): on
/// Windows both `remote.json` and `node-id` are in `node_dir`, elsewhere under `home`.
pub fn recorded_overlay_name(home: &Path, windows: bool, node_dir: Option<&Path>) -> Result<Option<String>, String> {
    let path = remote_record(home, windows, node_dir);
    use ragon_supervisor::json::Value as RecordValue;

    let Some(value) = ragon_remote_node::record_fault::object(&path)? else {
        return Ok(None);
    };
    // A field of the wrong type says nothing about the overlay; only an absent one says "not in it".
    if value.get("node_peer").is_some_and(|given| !matches!(given, RecordValue::Bool(_))) {
        return Err(format!("node_peer in {} is malformed", path.display()));
    }
    if value.get("overlay_name").is_some_and(|given| !matches!(given, RecordValue::String(_))) {
        return Err(format!("overlay_name in {} is malformed", path.display()));
    }
    if value.get("node_peer") != Some(&RecordValue::Bool(true)) {
        return Ok(None);
    }
    let own_shape = |name: &str| {
        let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        // A peer enrolled under an earlier prefix keeps its name: the label still ends with this node's id.
        let own = name.starts_with("ragon-") || carries_node_id(name, &node_id_file(home, windows, node_dir));
        plain && own && name.contains('.')
    };
    let name = value.get("overlay_name").and_then(RecordValue::as_str).map(|name| name.trim().to_ascii_lowercase());
    Ok(name.filter(|name| own_shape(name)))
}

/// The names of this node's web certificate in `tls_dir`: its label, loopback, and the overlay name
/// that `held` gives. When `held` is an error, the certificate keeps the overlay name it has: none is
/// made anew without it.
pub fn certificate_names(label: &str, held: Result<Option<String>, String>, tls_dir: &Path) -> Vec<String> {
    let overlay = held.unwrap_or_else(|_| kept_overlay_name(tls_dir));
    crate::node_tls::names(label, overlay.as_deref())
}

/// The overlay name in the certificate that is in `tls_dir` now.
fn kept_overlay_name(tls_dir: &Path) -> Option<String> {
    let kept = |name: &String| name.contains('.') && !name.ends_with(".local");
    // Both writers put it after loopback; a name with a domain before that is the computer's own.
    crate::node_tls::certified_names(tls_dir)
        .into_iter()
        .skip_while(|name| name != crate::node_tls::LOOPBACK_NAME)
        .find(kept)
}

/// What a starting server says about its overlay name.
struct StartNames {
    /// The names a `--lan` server answers to.
    lan: Vec<String>,
    /// The names of its certificate.
    certificate: Vec<String>,
    /// Whether the record says the node is in the overlay.
    peer: bool,
}

/// The names of a starting server, with `read` giving what `remote.json` holds.
fn start_names(home: &Path, label: &str, mut read: impl FnMut() -> Result<Option<String>, String>) -> StartNames {
    let tls_dir = home.join(crate::tls::TLS_DIR);
    let held = read();
    if let Err(why) = &held {
        eprintln!("This node's name on the overlay is not known: {why}.");
    }
    let peer = matches!(held, Ok(Some(_)));
    let overlay = held.unwrap_or_else(|_| kept_overlay_name(&tls_dir));
    let lan = lan_names().into_iter().chain(overlay.clone()).collect();
    let certificate = certificate_names(label, Ok(overlay), &tls_dir);
    StartNames { lan, certificate, peer }
}

/// Where this node's id is: `<node dir>\node-id` on Windows, `~/.config/dreamference/node-id` elsewhere.
fn node_id_file(home: &Path, windows: bool, node_dir: Option<&Path>) -> PathBuf {
    match (windows, node_dir) {
        (true, Some(dir)) => dir.join("node-id"),
        _ => home.join(".config/dreamference/node-id"),
    }
}

/// Where `remote.json` is: the same path `ragon_remote_node::paths::RemoteDirs` writes it to
/// (Windows: the node's data folder, `ProgramData\Ragon\netbird`; elsewhere under `home`).
pub fn remote_record(home: &Path, windows: bool, node_dir: Option<&Path>) -> PathBuf {
    use ragon_remote_node::paths::RemoteDirs;
    match (windows, node_dir) {
        (true, Some(dir)) => RemoteDirs::windows(dir).record(),
        _ => RemoteDirs::unix(home).record(),
    }
}

/// Whether the overlay name's first label ends with `-<this node's id>`.
fn carries_node_id(name: &str, id_file: &Path) -> bool {
    let Ok(id) = std::fs::read_to_string(id_file) else { return false };
    let id = id.trim().to_ascii_lowercase();
    let label = name.split('.').next().unwrap_or("");
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && label.ends_with(&format!("-{id}"))
}

/// The node's name as one DNS label: the computer's name, lower case, letters, digits and hyphens
/// only (`ragon-node` when nothing is left). A Windows node advertises itself under it
/// (`supervisor_windows::mdns_host_name`), its certificate covers it (node_tls.rs) and its server
/// answers to it, so the three can never differ.
pub fn host_label(computer_name: &str) -> String {
    let name: String = computer_name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let name = name.trim_matches('-');
    if name.is_empty() { "ragon-node".to_string() } else { name.to_string() }
}

/// This node's label: the advertisement's host name (rel11/w-shared's `mdns_host_name` of
/// `ragon_supervisor::host::host_name()`: on Windows the DNS host name, up to 63 characters, rather
/// than the NetBIOS `COMPUTERNAME` cut to 15), so the certificate's names, the Host check and the
/// mDNS record agree. Elsewhere it is the first of [`labels_in`].
pub fn node_label() -> String {
    #[cfg(windows)]
    let name = ragon_supervisor::host::host_name();
    #[cfg(not(windows))]
    let name = Some(label_in(Path::new(HOSTNAME_FILE), &system_host_names()));
    host_label(&name.unwrap_or_default())
}

/// The name this node's certificate is made for. Where the gate writes certificates too (Linux) it is
/// the computer's name as the gate reads it, domain included: with another one the two would issue the
/// certificate again in turn. Elsewhere it is the [`node_label`].
pub fn certificate_host() -> String {
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(name) = posix_hostname() {
        return name.trim().to_lowercase().trim_end_matches('.').to_string();
    }
    node_label()
}

#[cfg(not(windows))]
const HOSTNAME_FILE: &str = "/etc/hostname";

/// [`node_label`] with the file of the name and the names the system gives (for the tests).
#[cfg(not(windows))]
fn label_in(file: &Path, system: &[String]) -> String {
    labels_in(file, system).into_iter().next().unwrap_or_else(|| host_label(&std::fs::read_to_string(file).unwrap_or_default()))
}

/// The labels this machine is reached by on its network, the file's before the system's: the node's
/// certificate is for the system's name (`ModelGateTls.names`), which a file that is missing, empty,
/// unreadable or older does not say (tracker #4025). Of a full name it is the first label, as there.
#[cfg(not(windows))]
fn labels_in(file: &Path, system: &[String]) -> Vec<String> {
    let mut labels = Vec::new();
    for name in std::fs::read_to_string(file).ok().iter().chain(system) {
        let first = || name.trim().split_once('.').filter(|(_, rest)| !rest.is_empty()).and_then(|(first, _)| clean_local_host_label(first));
        if let Some(label) = clean_local_host_label(name).or_else(first)
            && !labels.contains(&label)
        {
            labels.push(label);
        }
    }
    labels
}

/// The names the system gives: on a Mac the one Bonjour serves first.
#[cfg(not(windows))]
fn system_host_names() -> Vec<String> {
    #[cfg(target_os = "macos")]
    let names = macos_host_candidates().into_iter().rev().collect();
    #[cfg(not(target_os = "macos"))]
    let names = posix_hostname().into_iter().collect();
    names
}

/// This machine's addresses and names on the network: what a device on the LAN may put in `Host`.
pub fn lan_names() -> Vec<String> {
    let mut names = Vec::new();
    #[cfg(unix)]
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) == 0 {
            let mut entry = list;
            while !entry.is_null() {
                let address = (*entry).ifa_addr;
                if !address.is_null() && i32::from((*address).sa_family) == libc::AF_INET {
                    let ipv4 = &*(address as *const libc::sockaddr_in);
                    let ip = std::net::Ipv4Addr::from(u32::from_be(ipv4.sin_addr.s_addr));
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        names.push(ip.to_string());
                    }
                }
                entry = (*entry).ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    #[cfg(windows)]
    names.extend(windows_lan_ipv4_names(
        if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .map(|interface| (interface.is_oper_up(), interface.ip())),
    ));
    // The label the node advertises and its certificate covers, not the raw NetBIOS name.
    #[cfg(windows)]
    {
        let host = node_label().to_ascii_lowercase();
        if !host.is_empty() {
            names.push(format!("{host}.local"));
            names.push(host);
        }
    }
    // Elsewhere: `/etc/hostname` and the system's own name; macOS has no such file, and serves one
    // label over Bonjour.
    #[cfg(not(windows))]
    for host in labels_in(Path::new(HOSTNAME_FILE), &system_host_names()) {
        names.push(format!("{host}.local"));
        names.push(host);
    }
    names.sort();
    names.dedup();
    names
}

/// This machine's IPv6 addresses a device on the LAN may reach it by: what `ragon sync` puts in
/// `Host` and `Origin` as `[addr]:port` when its node resolved to IPv6. Kept out of `lan_names()`,
/// which the pages show and sort as names to type; the server's Host check adds these.
pub fn lan_ipv6_names() -> Vec<String> {
    let mut names = Vec::new();
    #[cfg(unix)]
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) == 0 {
            let mut entry = list;
            while !entry.is_null() {
                let address = (*entry).ifa_addr;
                if !address.is_null() && i32::from((*address).sa_family) == libc::AF_INET6 {
                    let v6 = &*(address as *const libc::sockaddr_in6);
                    if let Some(name) = lan_ipv6(std::net::Ipv6Addr::from(v6.sin6_addr.s6_addr)) {
                        names.push(name);
                    }
                }
                entry = (*entry).ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    #[cfg(windows)]
    names.extend(windows_lan_ipv6_names());
    names.sort();
    names.dedup();
    names
}

/// Reads preferred unicast IPv6 addresses on up interfaces, including link-local addresses.
#[cfg(windows)]
fn windows_lan_ipv6_names() -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfEntry2, GetUnicastIpAddressTable, MIB_IF_ROW2, MIB_UNICASTIPADDRESS_ROW,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET6, IpDadStatePreferred};

    let mut table = std::ptr::null_mut();
    // The API owns the allocation until FreeMibTable and initializes every reported row.
    if unsafe { GetUnicastIpAddressTable(AF_INET6, &mut table) } != 0 || table.is_null() {
        return Vec::new();
    }
    let names = unsafe {
        let entries = std::ptr::addr_of!((*table).Table).cast::<MIB_UNICASTIPADDRESS_ROW>();
        std::slice::from_raw_parts(entries, (*table).NumEntries as usize)
            .iter()
            .filter(|row| row.DadState == IpDadStatePreferred && row.Address.si_family == AF_INET6)
            .filter_map(|row| {
                let mut interface: MIB_IF_ROW2 = std::mem::zeroed();
                interface.InterfaceLuid = row.InterfaceLuid;
                if GetIfEntry2(&mut interface) != 0 || interface.OperStatus != IfOperStatusUp {
                    return None;
                }
                lan_ipv6(std::net::Ipv6Addr::from(row.Address.Ipv6.sin6_addr.u.Byte))
            })
            .collect()
    };
    unsafe { FreeMibTable(table.cast()); }
    names
}

/// An IPv6 interface address as a Host name (lower-case, no zone), or None for loopback,
/// unspecified and multicast.
fn lan_ipv6(ip: std::net::Ipv6Addr) -> Option<String> {
    (!ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast()).then(|| ip.to_string())
}

/// A machine's host name as one LAN label: a trailing `.` and `.local` are cut; an empty, loopback,
/// numeric, IP, spaced or multi-label name gives nothing.
#[cfg(any(not(windows), test))]
fn clean_local_host_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let without_dot = trimmed.strip_suffix('.').unwrap_or(&trimmed);
    let label = without_dot.strip_suffix(".local").unwrap_or(without_dot);
    if label.is_empty()
        || label.len() > 63
        || label.starts_with('-')
        || label.ends_with('-')
        || !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || !label.bytes().any(|b| b.is_ascii_lowercase())
    {
        return None;
    }
    if matches!(label, "localhost" | "localhost6" | "ip6-localhost" | "ip6-loopback" | "broadcasthost" | "invalid") {
        return None;
    }
    Some(label.to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn posix_hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0)?;
    std::str::from_utf8(&buf[..end]).ok().map(str::to_owned)
}

/// `gethostname` and the Bonjour name (`scutil --get LocalHostName`), which may differ.
#[cfg(target_os = "macos")]
fn macos_host_candidates() -> Vec<String> {
    let mut candidates = Vec::new();
    let mut buffer = [0u8; 256];
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast::<libc::c_char>(), buffer.len()) };
    if status == 0
        && let Some(end) = buffer.iter().position(|&byte| byte == 0)
        && let Ok(host) = std::str::from_utf8(&buffer[..end])
    {
        candidates.push(host.to_string());
    }
    let scutil = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "LocalHostName"])
        .stdin(std::process::Stdio::null())
        .output();
    if let Ok(output) = scutil
        && output.status.success()
        && let Ok(host) = String::from_utf8(output.stdout)
    {
        candidates.push(host);
    }
    candidates
}

/// Every usable IPv4 address on the Windows machine, regardless of the multicast route.
#[cfg(any(windows, test))]
fn windows_lan_ipv4_names(
    interfaces: impl IntoIterator<Item = (bool, std::net::IpAddr)>,
) -> impl Iterator<Item = String> {
    interfaces
        .into_iter()
        .filter_map(|(up, ip)| match (up, ip) {
            (true, std::net::IpAddr::V4(ip)) => Some(ip),
            _ => None,
        })
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
        .map(|ip| ip.to_string())
}

fn server_file(state: &Path) -> PathBuf {
    state.join("server.json")
}

/// Removes `server.json` at exit, when this process (`pid`) wrote it.
fn remove_server_file_if_ours(state: &Path, pid: u32) {
    remove_server_file_if_ours_after_read(state, pid, || {});
}

/// [`remove_server_file_if_ours`], with `between` run once the file is taken up and before
/// it is judged (a test's stand-in for a server that starts then).
fn remove_server_file_if_ours_after_read(state: &Path, pid: u32, between: impl FnOnce()) {
    // Move the file aside, compare, put it back: a server that starts meanwhile writes a new
    // record at the old name, which is never touched (as the public page's does).
    let file = server_file(state);
    let aside = file.with_extension(format!("json.{}.aside", std::process::id()));
    let moved = std::fs::rename(&file, &aside).is_ok();
    between();
    if !moved {
        return;
    }
    let writer = std::fs::read_to_string(&aside)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("pid")?.as_u64());
    if writer != Some(u64::from(pid)) {
        // Not ours: back in place, unless a newer record took the name first.
        let _ = std::fs::hard_link(&aside, &file);
    }
    let _ = std::fs::remove_file(&aside);
}

/// The process of the server that wrote this file last.
pub fn server_pid(state: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(server_file(state)).ok()?;
    u32::try_from(serde_json::from_str::<Value>(&text).ok()?.get("pid")?.as_u64()?).ok()
}

/// The port of the running server, from what it wrote at start; the default otherwise.
pub fn running_port(state: &Path) -> u16 {
    std::fs::read_to_string(server_file(state))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("port")?.as_u64())
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or(DEFAULT_PORT)
}

/// Asks `/healthz` on loopback with the owner token. Returns its JSON when the server answers.
pub fn probe(state: &Path, port: u16) -> Option<Value> {
    let (status, body) = ask_healthz(state, port)?;
    if status == 200 { serde_json::from_str(&body).ok() } else { None }
}

/// The status and the body of `/healthz` on loopback, asked with the owner token.
pub(crate) fn ask_healthz(state: &Path, port: u16) -> Option<(u16, String)> {
    let token = std::fs::read_to_string(state.join("token")).ok()?;
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let request = format!(
        "GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        token.trim()
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let status = response.strip_prefix("HTTP/1.1 ")?.get(..3)?.parse().ok()?;
    Some((status, response.split("\r\n\r\n").nth(1)?.to_string()))
}

/// The user unit's text, on the default port.
pub fn unit_text(ragon: &Path, lan: bool) -> String {
    unit_text_on(ragon, lan, DEFAULT_PORT)
}

/// The user unit's text; `--port` only when it is not the default, so the default unit is as it was.
pub fn unit_text_on(ragon: &Path, lan: bool, port: u16) -> String {
    let lan = if lan { " --lan" } else { "" };
    let port = if port == DEFAULT_PORT { String::new() } else { format!(" --port {port}") };
    format!(
        "# Written by `ragon web start`; `ragon web stop` stops it.\n\
         [Unit]\n\
         Description=Ragon web server (ragon web)\n\
         \n\
         [Service]\n\
         Type=simple\n\
         SyslogIdentifier=ragon-web\n\
         EnvironmentFile=-%h/.config/dreamference/log.env\n\
         LogExtraFields=RAGON_COMPONENT=web\n\
         LogRateLimitIntervalSec=30s\n\
         LogRateLimitBurst=20000\n\
         ExecStart={} web serve{lan}{port}\n\
         Restart=on-failure\n\
         RestartSec=2\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        exec_path(ragon)
    )
}

/// A path as one ExecStart word: `%` and `$` doubled so systemd does not expand them, and quoted
/// when it holds a space, a quote or a backslash, which systemd would otherwise split or read.
fn exec_path(path: &Path) -> String {
    let path = path.display().to_string().replace('%', "%%").replace('$', "$$");
    if path.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\') {
        format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        path
    }
}

#[cfg_attr(windows, allow(dead_code, reason = "Windows starts the server itself, without a service manager"))]
fn systemctl(args: &[&str]) -> Result<(), String> {
    let status = ragon_safegit::programs::start("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .map_err(|err| format!("could not run systemctl: {err}"))?;
    if status.success() { Ok(()) } else { Err(format!("systemctl --user {} failed ({status})", args.join(" "))) }
}

/// The launchd label of the per-user agent that stands in for the user unit on macOS.
pub const LAUNCHD_LABEL: &str = "ai.dreamference.ragon-web";

/// The launchd agent's property list: the same command as the user unit, restarted on failure.
pub fn launchd_plist(ragon: &Path, lan: bool, port: u16, log: &Path) -> String {
    let lan = if lan { "\n        <string>--lan</string>" } else { "" };
    let port = if port == DEFAULT_PORT { String::new() } else { format!("\n        <string>--port</string>\n        <string>{port}</string>") };
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <!-- Written by `ragon web start`; `ragon web stop` stops it. -->\n\
         <plist version=\"1.0\">\n\
         <dict>\n    <key>Label</key>\n    <string>{LAUNCHD_LABEL}</string>\n\
         \x20   <key>ProgramArguments</key>\n    <array>\n        <string>{}</string>\n        <string>web</string>\n        <string>serve</string>{lan}{port}\n    </array>\n\
         \x20   <key>RunAtLoad</key>\n    <true/>\n\
         \x20   <key>KeepAlive</key>\n    <dict>\n        <key>SuccessfulExit</key>\n        <false/>\n    </dict>\n\
         \x20   <key>ThrottleInterval</key>\n    <integer>2</integer>\n\
         \x20   <key>StandardOutPath</key>\n    <string>{log}</string>\n    <key>StandardErrorPath</key>\n    <string>{log}</string>\n\
         </dict>\n</plist>\n",
        escape(&ragon.display().to_string()),
        log = escape(&log.display().to_string())
    )
}

#[cfg_attr(windows, allow(dead_code, reason = "Windows starts the server itself, without a service manager"))]
fn launchctl(args: &[&str]) -> Result<(), String> {
    let status = ragon_safegit::programs::start("launchctl")
        .args(args)
        .status()
        .map_err(|err| format!("could not run launchctl: {err}"))?;
    if status.success() { Ok(()) } else { Err(format!("launchctl {} failed ({status})", args.join(" "))) }
}

/// Where the macOS agent's property list lives.
#[cfg_attr(windows, allow(dead_code, reason = "Windows starts the server itself, without a service manager"))]
fn launchd_plist_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents").join(format!("{LAUNCHD_LABEL}.plist"))
}

/// The launchd domain of this user's login session, `gui/<uid>`.
#[cfg(unix)]
fn launchd_domain() -> String {
    // SAFETY: getuid has no preconditions and cannot fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

/// No launchd off Unix: never asked there, since only macOS takes the launchd branch.
#[cfg(not(unix))]
#[cfg_attr(windows, allow(dead_code, reason = "Windows starts the server itself, without a service manager"))]
fn launchd_domain() -> String {
    "gui/0".to_string()
}

/// Where the server `ragon web start` starts on Windows writes its output.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
fn windows_log(state: &Path) -> PathBuf {
    state.join("web.log")
}

/// The words after `ragon.exe` that serve what `ragon web start [--lan] [--port N]` asked for.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
pub(crate) fn windows_serve_args(lan: bool, port: u16, log: &Path) -> Vec<String> {
    let mut args = vec!["web".to_string(), "serve".to_string()];
    args.extend(lan.then(|| "--lan".to_string()));
    if port != DEFAULT_PORT {
        args.extend(["--port".to_string(), port.to_string()]);
    }
    args.extend(["--log".to_string(), log.display().to_string()]);
    args
}

/// The task that starts the server at `user`'s sign-in, as that user and never with an administrator's
/// rights, and once more within five minutes after it ended. `conhost --headless`: no window.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
pub(crate) fn windows_task(ragon: &Path, serve: &[String], user: &str) -> String {
    use ragon_automations_sched::service::windows_quote;
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let words: Vec<String> = std::iter::once(windows_quote(&ragon.display().to_string())).chain(serve.iter().map(|word| windows_quote(word))).collect();
    let (user, arguments) = (escape(user), escape(&words.join(" ")));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>
<!-- Written by `ragon web start`; `ragon web stop` removes it. -->
<Task version=\"1.4\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">
  <Triggers>
    <LogonTrigger>
      <Repetition>
        <Interval>PT5M</Interval>
      </Repetition>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id=\"Author\">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context=\"Author\">
    <Exec>
      <Command>conhost.exe</Command>
      <Arguments>--headless {arguments}</Arguments>
    </Exec>
  </Actions>
</Task>
"
    )
    .replace('\n', "\r\n")
}

/// Runs a program of System32 without a window; its output, or what it said went wrong.
#[cfg(windows)]
fn windows_tool(name: &str, args: &[&str]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new(ragon_safegit::programs::system(name))
        .args(args)
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|err| format!("could not run {name}: {err}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    Err(format!("{name} {} failed: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&output.stderr).trim()))
}

/// This user (`computer\name`; over SSH `USERDOMAIN` names no computer) and the name of the user's task.
#[cfg(windows)]
pub fn windows_user_task() -> Result<(String, String), String> {
    let user = windows_tool("whoami.exe", &[])?;
    let task = format!("Ragon web ({})", user.replace('\\', " "));
    Ok((user, task))
}

/// This home's server and the task that starts it, as page_process.rs proves them: nothing has changed
/// yet, and nothing changes when one cannot be proven.
#[cfg(windows)]
fn windows_running(state: &Path, own: bool) -> Result<crate::page_process::Running, String> {
    use crate::page_process::{Running, windows};
    let task = own.then(|| windows_user_task().map(|(_, task)| task)).transpose()?;
    Running::look(state, task.as_deref(), &windows::Windows, &windows::powershell)
}

/// What starts the server at the user's sign-in (the task on Windows, the agent on macOS) carries no
/// `CODEX_HOME`: it belongs to the user's own `.ragon`, and only that home may take it away.
const FOREIGN_HOME: &str = "CODEX_HOME names another folder than your own .ragon";

/// The refusal of `ragon web start` for a home that is not the user's own: the one agent (macOS) or
/// unit (Linux) carries no `CODEX_HOME`, so it would restart the user's own server and serve nothing
/// of the folder named. Windows starts that home's server beside the task.
fn start_refusal(system: &str, own: bool) -> Option<String> {
    (!own && system != "windows").then(|| {
        format!(
            "Nothing was started: {FOREIGN_HOME}, and the server that starts in the background belongs to your own. Run `ragon web serve --port <port>` to serve that folder, or `ragon web start` without CODEX_HOME for your own."
        )
    })
}

/// Stops the server of one home. `own`: the home is the user's own `.ragon`; any other leaves the
/// start at the sign-in alone. On macOS and Linux that is the only server there is to stop.
fn stop_server(
    system: &str,
    own: bool,
    remove_sign_in: impl FnOnce() -> Result<bool, String>,
    end_server: impl FnOnce() -> Result<bool, String>,
) -> Result<(), String> {
    if !own && system != "windows" {
        return Err(format!(
            "Nothing was stopped: {FOREIGN_HOME}, and the server that starts in the background belongs to your own. Run `ragon web stop` without CODEX_HOME to stop that one."
        ));
    }
    // The start at the sign-in first: it would start the server again.
    let removed = if own { remove_sign_in() } else { Ok(false) };
    let ended = end_server()?;
    if removed? || ended { Ok(()) } else { Err("The Ragon web server is not running.".to_string()) }
}

/// For `ragon uninstall`: false when there was nothing to take away. A home that is not the user's own
/// keeps the start at the sign-in; `there` gives the command that removes it when there is one.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code, reason = "Windows and macOS only; tested everywhere"))]
fn remove_for(
    own: bool,
    there: impl FnOnce() -> Option<String>,
    remove_sign_in: impl FnOnce() -> Result<bool, String>,
    end_server: impl FnOnce() -> Result<bool, String>,
) -> Result<bool, String> {
    let removed = if own { remove_sign_in() } else { Ok(false) };
    let ended = end_server()?;
    if !own && let Some(command) = there() {
        return Err(format!("kept, because {FOREIGN_HOME}. To remove it: {command}"));
    }
    Ok(removed? || ended)
}

#[cfg(windows)]
fn stop_windows(environment: &Environment) -> Result<(), String> {
    use crate::page_process::windows::{Windows, powershell};
    let own = ragon_automations_sched::host::is_owner_home(&environment.codex_home, &environment.home);
    let state = environment.state_dir();
    let running = windows_running(&state, own)?;
    let removed = running.remove_task(&powershell);
    stop_server("windows", own, || removed, || running.end(&state, &Windows))
}

/// Starts the server on Windows, after ending one running: through a task that also starts it at the
/// user's next sign-in. A task runs only while the user is signed in at the screen, so over SSH the
/// server is also started here, detached.
#[cfg(windows)]
fn start_windows(environment: &Environment, lan: bool, port: u16) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    /// `CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`.
    const FLAGS: u32 = 0x0000_0200 | 0x0800_0000;
    let state = environment.state_dir();
    // A task has none of this console's environment: it would serve the user's own `.ragon`.
    let own = ragon_automations_sched::host::is_owner_home(&environment.codex_home, &environment.home);
    // A task that is not the page's, or cannot be read, is left alone: the server runs without one.
    let (running, foreign) = match windows_running(&state, own) {
        Ok(running) => (running, None),
        Err(why) => (windows_running(&state, false)?, Some(why)),
    };
    // One that stays is written over below, or the person reads why not.
    let _ = running.remove_task(&crate::page_process::windows::powershell);
    // Beside a server that still runs, another would take its record and its phones.
    running.end(&state, &crate::page_process::windows::Windows)?;
    auth::private_dir(&state).map_err(|err| format!("Could not create {}: {err}", state.display()))?;
    let serve = windows_serve_args(lan, port, &windows_log(&state));
    let user = match foreign {
        Some(why) => Err(why),
        None if own => windows_user_task(),
        None => Err(format!("{FOREIGN_HOME}.")),
    };
    let registered = user.and_then(|(user, task)| {
        let file = state.join("web-task.xml");
        let launcher = ragon_update_rollback::machine::user_service_launcher(&environment.ragon)?;
        let text = ragon_automations_sched::service::utf16le_with_bom(&windows_task(&launcher, &serve, &user));
        std::fs::write(&file, text).map_err(|err| format!("could not write {}: {err}", file.display()))?;
        windows_tool("schtasks.exe", &["/Create", "/F", "/TN", &task, "/XML", &file.display().to_string()])?;
        windows_tool("schtasks.exe", &["/Run", "/TN", &task])
    });
    match registered {
        Ok(_) if answers_within(&state, port, Duration::from_secs(10)) => return Ok(()),
        Ok(_) => {}
        Err(why) => eprintln!("The server will not start by itself at your next sign-in: {why}"),
    }
    std::process::Command::new(&environment.ragon)
        .args(&serve)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(FLAGS)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("could not start {} web serve: {err}", environment.ragon.display()))
}

/// Whether this user's server is up on `port` before `wait` is over.
#[cfg(windows)]
fn answers_within(state: &Path, port: u16, wait: Duration) -> bool {
    let until = std::time::Instant::now() + wait;
    while std::time::Instant::now() < until {
        if crate::page_process::up(state, port, &crate::page_process::windows::Windows).is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

/// Sends what the server prints to `path`: a task gives it no file.
#[cfg(windows)]
fn write_output_to(path: &Path) -> std::io::Result<()> {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    let log = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    let (out, err) = (log.try_clone()?, log);
    for (which, file) in [(STD_OUTPUT_HANDLE, out), (STD_ERROR_HANDLE, err)] {
        // SAFETY: the handle is an open file's that is never closed from here on.
        if unsafe { SetStdHandle(which, file.into_raw_handle() as _) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Stops and removes only this install's generated user unit.
#[cfg(target_os = "linux")]
fn remove_linux_service(home: &Path, ragon: &Path, own: bool) -> Result<bool, String> {
    let path = home.join(".config/systemd/user").join(UNIT_NAME);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    }
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let command = format!("ExecStart={} web serve", exec_path(ragon));
    if !text.starts_with("# Written by `ragon web start`;")
        || !text.lines().any(|line| line == command || line.strip_prefix(&command).is_some_and(|args| args.starts_with(' ')))
    {
        return Ok(false);
    }
    let there = || Some(format!("systemctl --user disable --now {UNIT_NAME}"));
    let remove = || {
        let fragment = ragon_safegit::programs::start("systemctl")
            .args(["--user", "show", "--property=FragmentPath", "--value", UNIT_NAME])
            .output()
            .map_err(|error| format!("could not run systemctl: {error}"))?;
        if !fragment.status.success() {
            return Err(format!("could not identify the loaded {UNIT_NAME} ({})", fragment.status));
        }
        let loaded = String::from_utf8_lossy(&fragment.stdout);
        if Path::new(loaded.trim()) != path {
            return Ok(false);
        }
        systemctl(&["disable", "--now", UNIT_NAME])?;
        std::fs::remove_file(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        systemctl(&["daemon-reload"])?;
        Ok(true)
    };
    remove_for(own, there, remove, || Ok(false))
}

/// For `ragon uninstall`: ends the server and takes away what `ragon web start` left to start it at the
/// next sign-in. False when there was nothing; an error when `codex_home` is not the user's own and
/// that start stays.
pub fn remove_service(home: &Path, codex_home: &Path, _ragon: &Path) -> Result<bool, String> {
    let own = ragon_automations_sched::host::is_owner_home(codex_home, home);
    #[cfg(target_os = "linux")]
    return remove_linux_service(home, _ragon, own);
    #[cfg(windows)]
    {
        use crate::page_process::Task;
        use crate::page_process::windows::{Windows, powershell};
        let state = auth::state_dir(codex_home);
        let there = || {
            let (_, task) = windows_user_task().ok()?;
            Task::read(&task, &powershell).ok().flatten().map(|_| format!("schtasks /Delete /F /TN \"{task}\""))
        };
        let running = windows_running(&state, own)?;
        let removed = running.remove_task(&powershell);
        remove_for(own, there, || removed, || running.end(&state, &Windows))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let agent = launchd_plist_path(home);
        if !cfg!(target_os = "macos") || !agent.is_file() {
            return Ok(false);
        }
        let target = format!("{}/{LAUNCHD_LABEL}", launchd_domain());
        let there = || Some(format!("launchctl bootout {target}; rm \"{}\"", agent.display()));
        let remove = || {
            // Not loaded while the user is not signed in at the screen.
            let _ = launchctl(&["bootout", &target]);
            std::fs::remove_file(&agent).map(|()| true).map_err(|err| format!("{}: {err}", agent.display()))
        };
        remove_for(own, there, remove, || Ok(false))
    }
}

/// Stops the web server: the user unit on Linux, the launchd agent on macOS, the process on Windows.
fn stop(environment: &Environment) -> i32 {
    #[cfg(windows)]
    let result = stop_windows(environment);
    #[cfg(not(windows))]
    let result = {
        let own = ragon_automations_sched::host::is_owner_home(&environment.codex_home, &environment.home);
        let service = || {
            if cfg!(target_os = "macos") {
                return launchctl(&["bootout", &format!("{}/{LAUNCHD_LABEL}", launchd_domain())]).map(|()| true);
            }
            let stopped = systemctl(&["stop", UNIT_NAME]);
            // A server that had already failed stays "failed" after a stop, and the node monitor would
            // take it for one to repair.
            let _ = ragon_safegit::programs::start("systemctl")
                .args(["--user", "reset-failed", UNIT_NAME])
                .stderr(std::process::Stdio::null())
                .status();
            stopped.map(|()| true)
        };
        stop_server(std::env::consts::OS, own, service, || Ok(false))
    };
    match result {
        Ok(()) => {
            println!("Stopped the Ragon web server.");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

#[cfg(windows)]
fn install_and_restart(environment: &Environment, lan: bool, port: u16) -> Result<(), String> {
    start_windows(environment, lan, port)
}

/// Writes the service definition and (re)starts it: a user unit on Linux, a launchd agent on macOS.
#[cfg(not(windows))]
fn install_and_restart(environment: &Environment, lan: bool, port: u16) -> Result<(), String> {
    let macos = cfg!(target_os = "macos");
    let (path, text) = if macos {
        let log = environment.home.join("Library/Logs/ragon-web.log");
        let launcher = ragon_update_rollback::machine::user_service_launcher(&environment.ragon)?;
        (launchd_plist_path(&environment.home), launchd_plist(&launcher, lan, port, &log))
    } else {
        (environment.home.join(".config/systemd/user").join(UNIT_NAME), unit_text_on(&environment.ragon, lan, port))
    };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| if macos { std::fs::create_dir_all(environment.home.join("Library/Logs")) } else { Ok(()) })
        .and_then(|()| std::fs::write(&path, text));
    if let Err(err) = written {
        return Err(format!("Could not write {}: {err}", path.display()));
    }
    if macos {
        let domain = launchd_domain();
        // A loaded agent is replaced: bootout fails when none is loaded, which is fine.
        let _ = launchctl(&["bootout", &format!("{domain}/{LAUNCHD_LABEL}")]);
        launchctl(&["bootstrap", &domain, &path.display().to_string()])
    } else {
        systemctl(&["daemon-reload"])
            .and_then(|()| systemctl(&["restart", UNIT_NAME]))
            .and_then(|()| wait_for_web_service(&environment.state_dir(), port))
            .map_err(|why| format!("{why}. See `journalctl --user -u {UNIT_NAME}` for startup errors."))
    }
}

/// A simple unit also runs older binaries. The start command checks readiness itself.
#[cfg(not(windows))]
fn wait_for_web_service(state: &Path, port: u16) -> Result<(), String> {
    let until = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < until {
        let output = ragon_safegit::programs::start("systemctl")
            .args(["--user", "show", "--property=MainPID", "--value", UNIT_NAME])
            .output()
            .map_err(|err| format!("could not run systemctl: {err}"))?;
        if !output.status.success() {
            return Err(format!("could not read the web service's main PID ({})", output.status));
        }
        let pid = String::from_utf8_lossy(&output.stdout).trim().parse::<u64>().unwrap_or(0);
        if pid == 0 {
            return Err("The web service exited before it became ready".into());
        }
        // The server writes its record after binding. Do not send the owner token to an
        // unrelated listener that still holds the requested port.
        if server_pid(state).map(u64::from) == Some(pid) {
            let effective_port = running_port(state);
            if (port == 0 || port == effective_port)
                && probe(state, effective_port).and_then(|health| health["pid"].as_u64()) == Some(pid)
            {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("The web service did not become ready within 30 seconds".into())
}

// Keep readiness notification for previously generated Type=notify units.
#[cfg(target_os = "linux")]
fn notify_systemd_ready() -> std::io::Result<()> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    if std::env::var_os("RAGON_WEB_SYSTEMD_READY").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return Ok(());
    }
    let name = std::env::var_os("NOTIFY_SOCKET")
        .ok_or_else(|| std::io::Error::other("systemd did not provide NOTIFY_SOCKET"))?;
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    if let Some(abstract_name) = name.as_encoded_bytes().strip_prefix(b"@") {
        socket.connect_addr(&SocketAddr::from_abstract_name(abstract_name)?)?;
    } else {
        socket.connect(name)?;
    }
    socket.send(b"READY=1")?;
    Ok(())
}

/// Opens a URL in this machine's browser, without waiting for it.
fn open_browser(url: &str) -> bool {
    // On Windows the URL handler, not `cmd /c start`, which would read `&` in the URL.
    let (opener, first): (&str, &[&str]) = if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else {
        ("xdg-open", &[])
    };
    ragon_safegit::programs::start(opener)
        .args(first)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// The word after `flag`; `Some("")` when the flag ends the line, so that a bare flag is refused.
fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let index = args.iter().position(|arg| arg == flag)?;
    Some(args.get(index + 1).map_or("", String::as_str))
}

/// The argument `ragon web <args>` does not take, if any: an unknown flag, a stray word, or `--port`
/// without a value. `ask` takes the question as free words and is not checked here.
fn unexpected_argument(args: &[String]) -> Option<String> {
    let (command, rest) = args.split_first()?;
    let (switches, valued): (&[&str], &[&str]) = match command.as_str() {
        "serve" if cfg!(windows) => (&["--lan"], &["--port", "--accounts-port", "--log"]),
        "serve" => (&["--lan"], &["--port", "--accounts-port"]),
        "start" => (&["--lan"], &["--port"]),
        "open" => (&["--no-browser", "--print-url"], &[]),
        "stop" | "status" | "pair" => (&[], &[]),
        "revoke" => return (rest.len() != 1 || rest[0].starts_with('-')).then(|| "Usage: ragon web revoke <device id or name>".to_string()),
        "devices" => {
            return (!(rest.is_empty() || (rest.len() == 3 && rest[0] == "--scope")))
                .then(|| "Usage: ragon web devices [--scope <device id or name> watch|control]".to_string());
        }
        _ => return None,
    };
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        if valued.contains(&word.as_str()) {
            if words.next().is_none() {
                return Some(format!("`ragon web {command} {word}` needs a value"));
            }
        } else if !switches.contains(&word.as_str()) {
            return Some(format!("`ragon web {command}` takes no `{word}`"));
        }
    }
    None
}

fn owner_pairing_command(args: &[&str], environment: &Environment) -> i32 {
    const USAGE: &str = "Usage: ragon web owner-pairing issue <name> <device-cookie-file>\n       ragon web owner-pairing register <owner> <node-id> <https-url> <device-cookie-file> <ca-pem-file> [account-id]\n       ragon web owner-pairing remove <owner>\nThe 0600 cookie file contains a dedicated member credential as ragon_device=<value>.";
    let state = environment.state_dir();
    let result = match args {
        // On the member: a hop credential for the primary, written to a new 0600 file, never shown.
        ["issue", name, cookie_file] => return issue_owner_hop(&state, name, Path::new(cookie_file)),
        ["register", owner, node_id, url, cookie_file, ca_file, account_id @ ..]
            if account_id.len() <= 1 =>
        {
            crate::automations::register_owner_pairing(
                &state,
                &environment.home,
                crate::automations::OwnerPairing {
                    owner: (*owner).into(),
                    node_id: Some((*node_id).into()),
                    url: (*url).into(),
                    device_cookie: String::new(),
                    ca_pem: None,
                    account_id: account_id.first().map(|id| (*id).into()),
                    require_node_pairing: Some(true),
                },
                Path::new(cookie_file),
                Path::new(ca_file),
            )
        }
        ["remove", owner] => crate::automations::remove_owner_pairing(&state, owner).map(|_| ()),
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            return 0;
        }
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    if let Err(err) = result {
        eprintln!("Could not update the automation owner pairing: {err}");
        return 1;
    }
    0
}

/// `ragon web owner-pairing issue <name> <file>` on a member: a [`auth::DeviceKind::Node`]
/// credential that opens this node's `/api/automations` and nothing else, written as
/// `ragon_device=<token>` to a file that must not exist yet (mode 0600), for the primary's
/// `owner-pairing register`. The token is never printed; `ragon web revoke <name>` ends it.
fn issue_owner_hop(state: &Path, name: &str, cookie_file: &Path) -> i32 {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(cookie_file) {
        Ok(file) => file,
        Err(err) => {
            eprintln!("Could not create {}: {err}", cookie_file.display());
            return 1;
        }
    };
    let written = auth::add_device_of(state, name, auth::DeviceKind::Node).and_then(|(id, token)| {
        file.write_all(format!("{}={token}\n", auth::DEVICE_COOKIE).as_bytes()).and_then(|()| file.sync_all())?;
        Ok(id)
    });
    match written {
        Ok(_) => {
            println!(
                "Wrote an automations hop credential for {name} to {}. Copy it to the primary and run `ragon web owner-pairing register` there; `ragon web revoke {name}` ends it.",
                cookie_file.display()
            );
            0
        }
        Err(err) => {
            let _ = std::fs::remove_file(cookie_file);
            eprintln!("Could not issue the automations hop credential: {err}");
            1
        }
    }
}

pub async fn run_cli(args: &[String], environment: Environment) -> i32 {
    let gate = RunnerGate::for_ragon_path(environment.ragon.clone());
    run_cli_with_runner_gate(args, environment, gate).await
}

pub async fn run_cli_with_runner_gate(
    args: &[String],
    environment: Environment,
    runner_gate: RunnerGate,
) -> i32 {
    if let Some(problem) = unexpected_argument(args) {
        eprintln!("{problem}\n{USAGE}");
        return 2;
    }
    let state = environment.state_dir();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    // On a secondary the web UI is the primary's (primary_only.rs): opening, pairing and the status
    // point there instead of at this node's own server, which only sends browsers on.
    if matches!(words.first().copied(), Some("open" | "pair" | "status"))
        && let crate::primary_only::Role::Secondary(primary) = crate::primary_only::role(&environment.home)
    {
        return on_secondary(words[0], primary, words.contains(&"--no-browser") || words.contains(&"--print-url")).await;
    }
    if matches!(words.first().copied(), Some("open" | "pair" | "status"))
        && crate::primary_only::role(&environment.home) == crate::primary_only::Role::Unpaired
    {
        eprintln!("{}", crate::primary_only::unpaired_line(&environment.home));
        return 1;
    }
    match words.first().copied() {
        Some("serve") => serve_command(&args[1..], &environment, runner_gate).await,
        Some("start") => start(&args[1..], &environment),
        Some("stop") => stop(&environment),
        Some("status") => status(&state),
        // A secondary and an unpaired node have returned above: this Mac has no primary.
        Some("open") if nobody_signs_in(&environment) => {
            eprintln!("{}", crate::primary_only::NO_ACCOUNTS);
            1
        }
        Some("open") if words.contains(&"--print-url") => print_login_url(&state),
        Some("open") => open(&state, words.contains(&"--no-browser")),
        Some("pair") => pair(&environment),
        Some("phone") => phone_command(&words[1..], &environment),
        Some("owner-pairing") => owner_pairing_command(&words[1..], &environment),
        Some("devices") if words.get(1) == Some(&"--scope") => match (words.get(2), words.get(3).copied().and_then(auth::Scope::parse)) {
            (Some(which), Some(scope)) => set_scope(&state, which, scope),
            _ => {
                eprintln!("Usage: ragon web devices --scope <device id or name> watch|control");
                2
            }
        },
        Some("devices") => devices(&state),
        Some("ask") => ask_command(&args[1..], &state).await,
        Some("revoke") => match words.get(1) {
            Some(which) => revoke(&state, which),
            None => {
                eprintln!("Usage: ragon web revoke <device id or name>");
                2
            }
        },
        Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            0
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

/// The accounts address `serve` binds and calls: the Linux accounts service's port, or the one the
/// node's supervisor resolved for this sidecar (web.json's `accounts` port, `{port:accounts}`, which
/// the node's settings may move). The forwarder, sign-in and the Account page all use this one.
pub fn accounts_addr_arg(args: &[String]) -> Result<String, String> {
    match flag_value(args, "--accounts-port").map(str::parse::<u16>) {
        None => Ok(crate::web_login::ACCOUNTS_ADDR.to_string()),
        Some(Ok(port)) if port != 0 => Ok(format!("127.0.0.1:{port}")),
        Some(_) => Err("--accounts-port takes a port number".to_string()),
    }
}

/// The system this program takes itself to run on; a test names another.
fn system() -> &'static str {
    #[cfg(test)]
    if let Some(named) = tests::SYSTEM.get() {
        return named;
    }
    std::env::consts::OS
}

/// Whether nothing here signs a person in: a Mac runs no accounts service and forwards to none,
/// unless one is named (`--accounts-port`, `RAGON_ACCOUNTS_URL`). A paired Mac sends browsers to its
/// primary whatever this says.
fn keeps_no_accounts(system: &str, named: bool) -> bool {
    system == "macos" && !named && std::env::var_os("RAGON_ACCOUNTS_URL").is_none()
}

/// Whether nobody can sign in to the web UI of this machine: a Mac without a primary, whose running
/// server says so. This process does not know what accounts service that one was given; its own
/// settings ([`keeps_no_accounts`]) count only while none runs. A server of an older version says
/// nothing of it and serves its page whatever it was given, so it is not refused.
fn nobody_signs_in(environment: &Environment) -> bool {
    use crate::primary_only::Role;
    if system() != "macos" || !matches!(crate::primary_only::role(&environment.home), Role::Single | Role::Primary) {
        return false;
    }
    let state = environment.state_dir();
    match probe(&state, running_port(&state)) {
        Some(health) => health.get("sign_in").and_then(Value::as_bool) == Some(false),
        None => keeps_no_accounts(system(), false),
    }
}

/// Whether a test says which system it runs on.
#[cfg(test)]
pub(crate) fn says_its_system() -> bool {
    tests::SYSTEM.get().is_some()
}

/// The sign-in back end of a Windows node, made ready: the pinned primary, a TLS configuration
/// that trusts its pinned CA alone (a file that merely looks like a certificate is refused here, not
/// later in the serving task), and the accounts port on loopback, held. Err says why sign-in with an
/// account is off.
pub async fn prepare_accounts_forward(
    home: &Path,
    codex_home: &Path,
    accounts_addr: &str,
) -> Result<(tokio::net::TcpListener, crate::accounts_forward::Upstream, std::sync::Arc<rustls::ClientConfig>), String> {
    let upstream = crate::accounts_forward::upstream(home, codex_home)?;
    let tls = crate::accounts_forward::tls_config(&upstream).map_err(|why| format!("the primary's {why}"))?;
    let listener = tokio::net::TcpListener::bind(accounts_addr).await.map_err(|err| {
        match accounts_addr.rsplit_once(':').and_then(|(_, port)| port.parse().ok()) {
            Some(port) => ragon_supervisor::firewall::listener_error(port, err),
            None => format!("cannot listen on {accounts_addr}: {err}"),
        }
    })?;
    Ok((listener, upstream, tls))
}

/// The accounts address and Account page URL `serve` uses, with the forwarder started when one is
/// wanted (a Windows node serving the LAN, accounts_forward.rs). Only a forwarder that is ready
/// (see [`prepare_accounts_forward`]) and listening counts as started; otherwise sign-in with an
/// account is off and fails closed, and no browser can sign in.
pub async fn start_sign_in(
    home: &Path,
    codex_home: &Path,
    forward_wanted: bool,
    accounts_addr: &str,
    configured_url: Option<String>,
) -> (String, Option<String>) {
    if !forward_wanted {
        return sign_in_addresses(false, false, accounts_addr, configured_url);
    }
    let started = match prepare_accounts_forward(home, codex_home, accounts_addr).await {
        Ok((listener, upstream, tls)) => {
            eprintln!("Sign-in through the primary {} at https://{}:{}/", upstream.node_id, upstream.host, upstream.port);
            tokio::spawn(async move {
                crate::accounts_forward::serve(listener, upstream, tls).await;
            });
            true
        }
        Err(why) => {
            eprintln!("Sign-in with a Ragon account is off on this node: {why}.");
            false
        }
    };
    sign_in_addresses(true, started, accounts_addr, configured_url)
}

/// The accounts address and Account page URL a server uses. Where no forwarder is wanted (Linux,
/// a Mac, a Windows client) they are the accounts port and the configured URL, as before. A Windows
/// node whose forwarder started reaches the primary through it alone, whatever URL is configured,
/// never through port 8000, where the engine listens. If the forwarder did not start, both are off.
pub fn sign_in_addresses(forward_wanted: bool, forward_started: bool, accounts_addr: &str, configured_url: Option<String>) -> (String, Option<String>) {
    match (forward_wanted, forward_started) {
        (false, _) => (accounts_addr.to_string(), configured_url),
        (true, true) => (accounts_addr.to_string(), Some(format!("http://{accounts_addr}"))),
        (true, false) => (crate::web_login::ACCOUNTS_OFF.to_string(), Some(crate::web_login::ACCOUNTS_OFF.to_string())),
    }
}

/// Windows and macOS have no model gate provisioner for the web server's certificate.
pub fn makes_own_certificate(os: &str, lan: bool) -> bool {
    lan && matches!(os, "windows" | "macos")
}

/// Where the app-server child's stderr is kept: `app-server.log` in the state folder, or, under a
/// node's supervisor, this server's own stderr (an empty path, app_server.rs), which the supervisor
/// keeps in its size-capped, seven-day `web.log` (I2: pieces write no log files).
pub fn app_server_log(state: &Path, supervised: bool) -> PathBuf {
    if supervised { PathBuf::new() } else { state.join("app-server.log") }
}

pub struct OpenListeners {
    pub(crate) listeners: Vec<tokio::net::TcpListener>,
    pub(crate) tls: Option<std::sync::Arc<rustls::ServerConfig>>,
    names: Vec<String>,
}

/// Prepare TLS before binding, with `names` giving what the certificate covers. An authority that
/// is there, the gate's or ours, is looked at now and every 12 hours while the listeners' TLS is in
/// use; none is made for a node that serves no LAN.
pub async fn open_listeners(
    port: u16,
    lan: bool,
    own_certificate: bool,
    tls_dir: &Path,
    host: &str,
    names: impl Fn() -> Vec<String> + Send + Sync + 'static,
    clock: &crate::node_tls::Clock,
) -> Result<OpenListeners, String> {
    let have_dir = tls_dir.exists();
    let generation = (lan || have_dir).then(|| crate::node_tls::lock_generation(tls_dir)).transpose()
        .map_err(|err| format!("Could not lock the node certificate in {} ({err}).", tls_dir.display()))?;
    let wanted = names();
    let certificate_missing = tls_dir.join(crate::node_tls::SERVER_CERT).symlink_metadata().is_err();
    let required = lan && (own_certificate || !have_dir);
    let renewed = required || (lan && certificate_missing) || crate::node_tls::known(tls_dir);
    if renewed {
        match crate::node_tls::ensure_locked(tls_dir, host, &wanted, clock.now()) {
            Ok(looked) => if let Some(warning) = looked.warning {
                eprintln!("ragon web: {warning}");
            },
            // A pair that still holds is served; the looks while serving try again.
            Err(err) if required && !crate::node_tls::serves(tls_dir, &wanted, clock.now()) => return Err(format!("Not serving the LAN: this node serves it over HTTPS only, and its certificate in {} could not be made or renewed ({err}).", tls_dir.display())),
            Err(err) => eprintln!("The node's certificate in {} could not be renewed ({err}).", tls_dir.display()),
        }
    }
    let (tls, served) = if lan {
        // The certificate covers the computer's name with its domain, but the server does not answer to it.
        let own_domain = |name: &String| name == host && host.contains('.') && !host.ends_with(".local");
        let lan_names: Vec<_> = wanted.into_iter().filter(|name| !own_domain(name)).collect();
        let (tls, served) = crate::tls::load_lan(tls_dir, &lan_names, clock).map_err(|err| {
            format!("Not serving the LAN: this node serves it over HTTPS only, and its certificate in {} is not usable ({err}).", tls_dir.display())
        })?;
        (Some(tls), served)
    } else {
        let tls = crate::tls::load_at(tls_dir, clock).unwrap_or_else(|err| {
            eprintln!("The node's certificate could not be read ({err}); serving plain HTTP only.");
            None
        });
        (tls, vec!["localhost".to_string()])
    };
    if let Some(tls) = tls.as_ref().filter(|_| renewed) {
        let serving = std::sync::Arc::downgrade(&tls.cert_resolver);
        crate::node_tls::keep_renewed(serving, tls_dir.to_path_buf(), host.to_string(), std::sync::Arc::new(names), clock.clone());
    }
    drop(generation);
    let listeners = bind(port, lan).await.map_err(|err| ragon_supervisor::firewall::listener_error(port, err))?;
    Ok(OpenListeners { listeners, tls, names: served })
}

/// The requests to stop a server: Ctrl-C; SIGTERM on Unix (systemd, launchd); on Windows the
/// console closing and Ctrl-Break, which is how a node's supervisor asks its sidecars to end
/// (rel11-w-shared's `ChildEngine::ask_to_end`, within web.json's `stop_grace_s`). Listening
/// replaces the default handler, which would end the process at once with no cleanup.
pub struct StopSignals {
    #[cfg(unix)]
    terminate: Option<tokio::signal::unix::Signal>,
    #[cfg(windows)]
    close: Option<tokio::signal::windows::CtrlClose>,
    #[cfg(windows)]
    ctrl_break: Option<tokio::signal::windows::CtrlBreak>,
}

impl StopSignals {
    pub fn listen() -> StopSignals {
        StopSignals {
            #[cfg(unix)]
            terminate: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok(),
            #[cfg(windows)]
            close: tokio::signal::windows::ctrl_close().ok(),
            #[cfg(windows)]
            ctrl_break: tokio::signal::windows::ctrl_break().ok(),
        }
    }

    /// Resolves at the first request to stop.
    pub async fn requested(self) {
        #[cfg(unix)]
        let terminate = wait_for(self.terminate, |mut signal| async move {
            signal.recv().await;
        });
        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();
        #[cfg(windows)]
        let close = wait_for(self.close, |mut signal| async move {
            signal.recv().await;
        });
        #[cfg(not(windows))]
        let close = std::future::pending::<()>();
        #[cfg(windows)]
        let ctrl_break = wait_for(self.ctrl_break, |mut signal| async move {
            signal.recv().await;
        });
        #[cfg(not(windows))]
        let ctrl_break = std::future::pending::<()>();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = terminate => {}
            () = close => {}
            () = ctrl_break => {}
        }
    }
}

/// `received(signal)` when there is a listener; never when it could not be made.
#[allow(dead_code)]
async fn wait_for<S, F: std::future::Future<Output = ()>>(signal: Option<S>, received: impl FnOnce(S) -> F) {
    match signal {
        Some(signal) => received(signal).await,
        None => std::future::pending::<()>().await,
    }
}

/// `[::]:port` for IPv6 clients alone (`IPV6_V6ONLY`), so it never takes the IPv4 listener's port.
fn bind_ipv6_only(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    let socket = tokio::net::TcpSocket::new_v6()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let on: libc::c_int = 1;
        // SAFETY: a valid socket descriptor and an int option of the size given.
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IPV6,
                libc::IPV6_V6ONLY,
                (&on as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if set != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)))?;
    socket.listen(1024)
}

/// The listeners a server binds: loopback alone, or every interface on an advertised node.
pub async fn bind(port: u16, lan: bool) -> std::io::Result<Vec<tokio::net::TcpListener>> {
    if lan {
        let v4 = tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await?;
        let port = v4.local_addr()?.port();
        let mut listeners = vec![v4];
        // A device that resolved this node to an IPv6 address (`ragon sync`, a browser) connects
        // to `[addr]:port`: serve the IPv6 interfaces too, where the machine has them.
        match bind_ipv6_only(port) {
            Ok(v6) => listeners.push(v6),
            Err(err) if port_is_held(err.kind(), cfg!(windows)) => return Err(err),
            Err(_) => {}
        }
        return Ok(listeners);
    }
    let mut listeners = vec![tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?];
    // Browsers may resolve `localhost` to ::1 first; serve it too where the machine has IPv6.
    if let Ok(v6) = tokio::net::TcpListener::bind(SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port))).await {
        listeners.push(v6);
    }
    Ok(listeners)
}

/// The HTTPS addresses of the server: the names the node's certificate covers (`ModelGateTls.names`:
/// the host name, `<host>.local` and loopback), never a LAN address or the overlay name.
fn https_urls(port: u16, names: &[String]) -> Vec<String> {
    names.iter()
        .map(|name| format!("https://{name}:{port}/"))
        .collect()
}

async fn serve_command(args: &[String], environment: &Environment, runner_gate: RunnerGate) -> i32 {
    // Listening for a stop from the start: a request that comes while the server starts ends it
    // cleanly too, never by the console's default handler.
    let stop = StopSignals::listen();
    #[cfg(windows)]
    if let Some(log) = flag_value(args, "--log")
        && let Err(err) = write_output_to(Path::new(log))
    {
        eprintln!("Could not open {log}: {err}");
        return 1;
    }
    let lan = args.iter().any(|arg| arg == "--lan");
    if lan && !shares_web(&environment.home) {
        eprintln!("{}", lan_refusal(std::env::consts::OS));
        return 1;
    }
    let port = match flag_value(args, "--port").map(str::parse::<u16>) {
        None => DEFAULT_PORT,
        Some(Ok(port)) => port,
        Some(Err(_)) => {
            eprintln!("--port takes a port number");
            return 2;
        }
    };
    let accounts_addr = match accounts_addr_arg(args) {
        Ok(addr) => addr,
        Err(why) => {
            eprintln!("{why}");
            return 2;
        }
    };
    let state = environment.state_dir();
    // Keep the lock until the listeners are closed and their server record is removed.
    let _instance = match auth::private_dir(&state).and_then(|()| {
        std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(state.join("serve.lock"))
    }) {
        Ok(file) => match file.try_lock() {
            Ok(()) => file,
            Err(std::fs::TryLockError::WouldBlock) => {
                if server_file(&state).exists() {
                    eprintln!("A Ragon web server is already running for this agent home on port {}.", running_port(&state));
                } else {
                    eprintln!("A Ragon web server is already starting for this agent home.");
                }
                return 1;
            }
            Err(err) => {
                eprintln!("Could not lock {}: {err}", state.display());
                return 1;
            }
        },
        Err(err) => {
            eprintln!("Could not open the server lock in {}: {err}", state.display());
            return 1;
        }
    };
    let forward_wanted = crate::accounts_forward::wanted(cfg!(windows), lan);
    let (accounts_addr, accounts_url) =
        start_sign_in(&environment.home, &environment.codex_home, forward_wanted, &accounts_addr, std::env::var("RAGON_ACCOUNTS_URL").ok()).await;
    // A secondary serves no page (primary_only.rs): browsers are sent to the primary's, and only the
    // automations API the primary dispatches work through stays (credential required, as before).
    // The accounts forwarder above stays too (a Windows node's gate signs in through it), and so do
    // the scheduler and the server record.
    // A node that is not paired serves less still: one line that says how to pair it.
    // The role is read again at each request; the door and the public page follow the role at start.
    let role = crate::primary_only::role(&environment.home);
    let elsewhere = matches!(role, crate::primary_only::Role::Secondary(_) | crate::primary_only::Role::Unpaired);
    // Under a node's supervisor (RAGON_NODE_DIR set) the sidecars' ports and states come from its
    // state file, read by the server at each request (node_sidecars.rs).
    let node_dir = crate::node_sidecars::node_dir_from(std::env::var_os(crate::node_sidecars::NODE_DIR_VAR));
    // The supervisor should only see an open LAN port after TLS is ready.
    let tls_dir = environment.home.join(crate::tls::TLS_DIR);
    let host = certificate_host();
    // The first names are read once the certificate's lock is held, and the whole start goes by them.
    let started = std::sync::Arc::new(std::sync::OnceLock::new());
    let names = {
        let (started, home, host, tls_dir) = (started.clone(), environment.home.clone(), host.clone(), tls_dir.clone());
        move || match started.get() {
            Some(_) => certificate_names(&host, held_overlay_name(&home), &tls_dir),
            None => {
                let start = start_names(&home, &host, || held_overlay_name(&home));
                started.get_or_init(|| start).certificate.clone()
            }
        }
    };
    let clock = crate::node_tls::Clock::machine();
    let own_certificate = makes_own_certificate(std::env::consts::OS, lan);
    let OpenListeners { listeners, tls, names } = match open_listeners(port, lan, own_certificate, &tls_dir, &host, names, &clock).await {
        Ok(opened) => opened,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let start = started.get().expect("the listeners' names were read");
    let port = listeners[0].local_addr().map_or(port, |addr| addr.port());
    // Match the router's allowed addresses to the port the listener actually bound.
    let config = Config {
        codex_home: environment.codex_home.clone(),
        state_dir: state.clone(),
        port,
        lan_names: if lan { start.lan.clone() } else { Vec::new() },
        public_names: ragon_airgapped::user_config_file()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| crate::telegram_app::front_authorities(&text))
            .unwrap_or_default()
            .into_iter()
            // The internet page's names (PUBLIC_WEB PW3, PW-22), so the shared router answers to them behind
            // the public sign-in (`public_front`).
            .chain(crate::public_wiring::page_names(&environment.home))
            .collect(),
        socket: app_server::socket_for(&environment.codex_home, &environment.home, &state),
        launch: Launch { ragon: environment.ragon.clone(), env: environment.child_env.clone(), log: app_server_log(&state, node_dir.is_some()) },
        images_dir: node_dir
            .as_deref()
            .map(crate::node_sidecars::images_dir)
            .unwrap_or_else(|| environment.home.join(crate::sidecars::IMAGE_STORE)),
        speech_addr: crate::sidecars::SPEECH_ADDR.to_string(),
        accounts_addr,
        user_config: ragon_airgapped::user_config_file(),
        forge_url: None,
        phone_admin: phone_admin_for(&environment.home, &environment.ragon, start.peer),
        monitor: Some(environment.home.join(".local/bin/ragon-node-monitor")),
        #[cfg(target_os = "linux")]
        monitor_store: Some(environment.home.join(ragon_node_monitor::store::DB_PATH)),
        #[cfg(not(target_os = "linux"))]
        monitor_store: None,
        accounts_url,
    };
    let server = match Server::new(config.clone()) {
        Ok(server) => server,
        Err(err) => {
            eprintln!("Could not prepare {}: {err}", state.display());
            return 1;
        }
    };
    server.primary.follow(&environment.home);
    if keeps_no_accounts(system(), flag_value(args, "--accounts-port").is_some()) {
        server.primary.keep_no_accounts();
        if matches!(role, crate::primary_only::Role::Single | crate::primary_only::Role::Primary) {
            eprintln!("{}", crate::primary_only::NO_ACCOUNTS);
        }
    }
    crate::admin::runtime::install(&server, &environment.home);
    let supervised = node_dir.is_some();
    if let Some(node_dir) = node_dir.clone() {
        let state_dir = crate::primary_only::state_folder_in(&node_dir)
            .inspect_err(|unsure| eprintln!("ragon web: the node's voice, images and forge stay off, for it is not known which service started this server: {unsure}"))
            .ok();
        server.set_supervised(crate::node_sidecars::Supervisor { node_dir, state_dir });
    }
    let https_urls = if tls.is_some() { https_urls(port, &names) } else { Vec::new() };
    let urls: Vec<String> = std::iter::once(format!("http://127.0.0.1:{port}/"))
        .chain(https_urls.iter().cloned())
        .collect();
    if tls.is_some() {
        server.set_node_ca_dir(tls_dir.clone());
    }
    // The door is the primary's; its socket is made on a machine without one too, where nothing opens it.
    #[cfg(target_os = "linux")]
    if !elsewhere {
        let names: Vec<String> = lan_names().into_iter().chain(lan_ipv6_names()).collect();
        match crate::door::listen(&crate::door::socket_path(&environment.home)) {
            Ok(listener) => server.open_door(listener, &environment.home, &names),
            Err(why) => eprintln!("The cluster's door does not reach this page: {why}"),
        }
    }
    let (tls, desktop_certificate) = match crate::tls::with_desktop_identity(tls.clone()) {
        Ok((config, certificate)) => (Some(config), Some(certificate)),
        Err(err) => {
            eprintln!("Could not prepare the desktop sign-in certificate: {err}");
            (tls, None)
        }
    };
    #[cfg(windows)]
    let started = crate::page_process::started().map(|time| time.to_string());
    #[cfg(not(windows))]
    let started: Option<String> = None;
    let _ = auth::write_private(
        &server_file(&state),
        &json!({
            "pid": std::process::id(), "started": started, "port": port, "lan": lan, "urls": urls, "https_urls": https_urls,
            "desktop_certificate": desktop_certificate,
        }).to_string(),
    );
    if role == crate::primary_only::Role::Unpaired {
        eprintln!("{}", crate::primary_only::unpaired_line(&environment.home));
    } else if let crate::primary_only::Role::Secondary(primary) = &role {
        let id = primary.clone();
        let page = tokio::task::spawn_blocking(move || crate::primary_only::find(&id)).await.ok().flatten();
        eprintln!("{}", crate::primary_only::secondary_line(primary, page.as_ref()));
    } else {
        eprintln!("Ragon web server on {}", urls.join(", "));
    }
    if !https_urls.is_empty() {
        eprintln!("HTTPS with the node's certificate on {}", https_urls.join(", "));
    }
    let shutdown = stop.requested();
    let scheduler = schedules_here(std::env::consts::OS, supervised).then(|| {
        let model_host = ragon_automations_sched::host::ModelHost::given(&environment.child_env);
        let (prepared, api) = ragon_automations_sched::serve::prepare(
            environment.codex_home.clone(),
            environment.home.clone(),
            std::sync::Arc::new(|| {
                server::user_airgap_level().level == ragon_airgapped::Level::On
            }),
        );
        crate::automations::install(&server, &environment.home, api);
        spawn_gated_scheduler(
            prepared,
            environment.ragon.clone(),
            model_host,
            server.clone(),
            runner_gate,
        )
    });
    let shutdown = {
        let stop_scheduler = scheduler.as_ref().map(|scheduler| scheduler.stop_tx.clone());
        async move {
            shutdown.await;
            if let Some(stop) = stop_scheduler {
                let _ = stop.send(true);
            }
        }
    };
    // The public page (PUBLIC_WEB PW3): only when `ragon-admin web public enable` recorded it; a page
    // that cannot start is said once and the LAN server serves on without it. One whose port another
    // program holds ends this start, which undoes what it did.
    // Never on a secondary: the public page is a page too.
    let public = if elsewhere {
        // What the page logged while this machine was a primary still expires.
        tokio::spawn(crate::public_log::keep_expiring(
            environment.home.join(crate::public_log::FOLDER),
            crate::public_wiring::RELOAD_EVERY,
        ));
        None
    } else {
        // The internet sign-in in front of this server's router; 401 everywhere when it cannot be built.
        let front = crate::public_front::front(server.clone(), &environment.home).unwrap_or_else(|reason| {
            eprintln!("The public sign-in is not served: {reason}");
            crate::public_wiring::Front::deny().while_primary(server.clone())
        });
        match crate::public_wiring::start(
            &environment.home,
            std::sync::Arc::new(server::public_airgap_on),
            front,
        )
        .await
        {
            Ok(running) => running,
            Err(crate::public_wiring::StartError::PortTaken(reason)) => {
                eprintln!("Ragon web server not started: {reason}");
                if let Some(scheduler) = scheduler {
                    scheduler.stop().await;
                }
                #[cfg(target_os = "linux")]
                server.close_door(&environment.home);
                remove_server_file_if_ours(&state, std::process::id());
                return 1;
            }
            Err(reason) => {
                eprintln!("The public page is not served: {reason}");
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if server::public_airgap_on() {
                    let home = environment.home.clone();
                    tokio::spawn(async move { close_public_route(&home).await });
                }
                None
            }
        }
    };
    if let Some(running) = &public {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let home = environment.home.clone();
            let airgap_closed = running.airgap_closed();
            tokio::spawn(async move {
                if !public_admin(&home, "schedule-renewal").await {
                    eprintln!("Could not arm the public certificate renewal timer");
                }
                if airgap_closed.await {
                    // The listeners close first: one that still answers would have the server restarted.
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    close_public_route(&home).await;
                }
            });
        }
        let folder = crate::public_wiring::name_folder(&environment.home, &running.name, running.staging);
        let _ = server.public_certificate.set((folder, running.name.clone()));
        let _ = server.public_page.set((running.name.clone(), running.closed_flag()));
        eprintln!(
            "Public page for {} on loopback {} (TLS) and {} (port 80){}",
            running.name,
            running.tls_addr().map_or_else(|| "awaiting first certificate".to_string(), |addr| addr.to_string()),
            running.http_addr,
            if running.staging { ", staging certificate" } else { "" }
        );
    }
    #[cfg(target_os = "linux")]
    let readiness = notify_systemd_ready();
    #[cfg(not(target_os = "linux"))]
    let readiness = Ok(());
    let result = match readiness {
        Ok(()) => server::serve_with_lan_policy(server, listeners, tls, lan, shutdown).await,
        Err(err) => Err(err),
    };
    let mut unrecorded = false;
    if let Some(running) = public {
        if let Err(reason) = running.stop().await {
            eprintln!("The public page is closed ({reason}). Fix the error and run `ragon-admin web public enable` before restarting");
            unrecorded = true;
        }
    }
    if let Some(scheduler) = scheduler {
        scheduler.stop().await;
    }
    remove_server_file_if_ours(&state, std::process::id());
    if result.is_ok() {
        eprintln!("Ragon web server stopped.");
    }
    match result {
        // An unrecorded "off" is never a clean exit: a supervisor must not restart as if all were well.
        Ok(()) if unrecorded => 1,
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// Whether this server runs its user's scheduled automations. On Linux every one does. On a Mac only the
/// one the user started: the page a node's supervisor starts (`supervised`) runs as the node's own account,
/// which has neither the user's automations nor the right to open their projects. Windows is the same.
fn schedules_here(system: &str, supervised: bool) -> bool {
    match system {
        "linux" => true,
        "macos" | "windows" => !supervised,
        _ => false,
    }
}

struct GatedScheduler {
    stop_tx: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<Option<ragon_automations_sched::serve::Handle>>,
}

impl GatedScheduler {
    async fn stop(self) {
        let _ = self.stop_tx.send(true);
        if let Ok(Some(handle)) = self.task.await {
            handle.stop();
        }
    }
}

async fn wait_for_stop(stop_rx: &mut tokio::sync::watch::Receiver<bool>) {
    if *stop_rx.borrow() {
        return;
    }
    while stop_rx.changed().await.is_ok() {
        if *stop_rx.borrow() {
            return;
        }
    }
}

/// `ragon-admin web public <command>`; true when it ran and succeeded.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn public_admin(home: &std::path::Path, command: &str) -> bool {
    let mut cmd = tokio::process::Command::new(home.join(".local/bin/ragon-admin"));
    cmd.args(["web", "public", command]).kill_on_drop(true);
    matches!(tokio::time::timeout(std::time::Duration::from_secs(130), cmd.status()).await, Ok(Ok(status)) if status.success())
}

/// `/airgapped on` closed the page's listeners; `renew` then stops the route's tunnel at once instead
/// of at the renewal timer's next run (PW-55).
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn close_public_route(home: &std::path::Path) {
    if !public_admin(home, "renew").await {
        eprintln!("The public page's route could not be closed: run `ragon-admin web public disable`");
    }
}

fn spawn_gated_scheduler(
    prepared: ragon_automations_sched::serve::PreparedScheduler,
    ragon: PathBuf,
    model_host: Option<ragon_automations_sched::host::ModelHost>,
    server: std::sync::Arc<Server>,
    gate: RunnerGate,
) -> GatedScheduler {
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        let mut delay = gate.initial_retry.max(Duration::from_millis(10));
        let max_delay = gate.max_retry.max(delay);
        loop {
            let ready = tokio::select! {
                () = wait_for_stop(&mut stop_rx) => return None,
                ready = (gate.check)() => ready,
            };
            if ready && let Some(runner) = executable_runner_beside(&ragon) {
                let socket = server.app_server.socket().to_path_buf();
                let runtime = tokio::runtime::Handle::current();
                let connect = Box::new(move || {
                    let mut stop = stop_rx.clone();
                    // Admission runs on a blocking worker. Relay and scheduler both use the same
                    // AppServer, including the lock that serializes starts and its child cleanup.
                    runtime.block_on(async {
                        tokio::select! {
                            biased;
                            () = wait_for_stop(&mut stop) => Err("web server is stopping".to_string()),
                            result = server.app_server.connect() => result.map(|_| ()),
                        }
                    })
                });
                return Some(prepared.start_with_runner_and_socket(
                    runner,
                    model_host,
                    Some(socket),
                    Some(connect),
                ));
            }
            tokio::select! {
                () = wait_for_stop(&mut stop_rx) => return None,
                () = tokio::time::sleep(delay) => {}
            }
            delay = delay.saturating_mul(2).min(max_delay);
        }
    });
    GatedScheduler { stop_tx, task }
}

/// Whether a failed bind means that the port is not to be had. Windows answers "access denied"
/// (WSAEACCES) for a port that a program holds for itself alone or that the system has reserved.
fn port_is_held(failed: std::io::ErrorKind, windows: bool) -> bool {
    failed == std::io::ErrorKind::AddrInUse || (windows && failed == std::io::ErrorKind::PermissionDenied)
}

/// Whether a program other than this user's running server listens on `port` here. launchd would start
/// the new server over and over, and the caller be told that it runs.
///
/// Asked for the addresses the server will bind ([`bind`]): with `lan` the wildcard too, which a
/// program on one other address of this machine keeps from it.
fn taken_by_another(state: &Path, port: u16, lan: bool) -> bool {
    let held = |address: [u8; 4]| std::net::TcpListener::bind(SocketAddr::from((address, port))).is_err_and(|err| port_is_held(err.kind(), cfg!(windows)));
    let busy = held([127, 0, 0, 1]) || (lan && held([0, 0, 0, 0]));
    busy && !(running_port(state) == port && probe(state, port).is_some())
}

/// The port `ragon web start` takes, or the exit status it ends with: a port that is none before a
/// `--lan` this machine may not serve.
fn start_port(args: &[String], environment: &Environment) -> Result<u16, i32> {
    let port = match flag_value(args, "--port").map(str::parse::<u16>) {
        None => DEFAULT_PORT,
        Some(Ok(port)) => port,
        Some(Err(_)) => {
            eprintln!("--port takes a port number");
            return Err(2);
        }
    };
    if args.iter().any(|arg| arg == "--lan") && !shares_web(&environment.home) {
        eprintln!("{}", lan_refusal(std::env::consts::OS));
        return Err(1);
    }
    Ok(port)
}

fn start(args: &[String], environment: &Environment) -> i32 {
    let lan = args.iter().any(|arg| arg == "--lan");
    let port = match start_port(args, environment) {
        Ok(port) => port,
        Err(status) => return status,
    };
    let own = ragon_automations_sched::host::is_owner_home(&environment.codex_home, &environment.home);
    if let Some(refused) = start_refusal(std::env::consts::OS, own) {
        eprintln!("{refused}");
        return 1;
    }
    if !cfg!(target_os = "linux") && taken_by_another(&environment.state_dir(), port, lan) {
        eprintln!(
            "Port {port} is taken by another program (a node's own page has {DEFAULT_PORT}). Choose another: `ragon web start --port {}`.",
            port.checked_add(1).unwrap_or(DEFAULT_PORT)
        );
        return 1;
    }
    if let Err(err) = install_and_restart(environment, lan, port) {
        eprintln!("{err}");
        return 1;
    }
    #[cfg(target_os = "linux")]
    let port = if port == 0 { running_port(&environment.state_dir()) } else { port };
    let sign_in = if nobody_signs_in(environment) {
        // It runs on for the scheduled tasks.
        crate::primary_only::NO_ACCOUNTS
    } else {
        "Open it with `ragon web open` and sign in with your Ragon username and password."
    };
    println!("Ragon web server started on http://127.0.0.1:{port}/{}. {sign_in}", if lan { ", and on the LAN" } else { "" });
    0
}

fn status(state: &Path) -> i32 {
    let port = running_port(state);
    let devices = auth::load_devices(state).len();
    match probe(state, port) {
        Some(health) => {
            let lan = health.get("lan").and_then(Value::as_bool).unwrap_or(false);
            println!(
                "Ragon web server: running on port {port} ({}), pid {}; {devices} paired device(s).",
                if lan { "loopback and the LAN" } else { "loopback only" },
                health.get("pid").and_then(Value::as_u64).unwrap_or(0)
            );
            0
        }
        None => {
            println!("Ragon web server: not running (start it with `ragon web start`); {devices} paired device(s).");
            3
        }
    }
}

/// The running server's page on this machine, or the reason there is none. It carries no code and
/// signs nothing in: the page asks for the account's username and password like any other visit.
fn login_url(state: &Path) -> Result<String, String> {
    let port = running_port(state);
    if probe(state, port).is_none() {
        return Err("The Ragon web server is not running: start it with `ragon web start`.".to_string());
    }
    Ok(format!("http://127.0.0.1:{port}/"))
}

/// `ragon web open --print-url`: the page's address alone on stdout, for a program that loads it
/// itself (the desktop app's Ask window), which then signs in on the page.
fn print_login_url(state: &Path) -> i32 {
    match login_url(state) {
        Ok(url) => {
            println!("{url}");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// `open`, `pair` and `status` on a secondary: the primary's page, found by its id now. `open`
/// opens it in this machine's browser (or prints it with `--no-browser` / `--print-url`); there is
/// no one-time link, since this node keeps no sign-in for the primary's page.
async fn on_secondary(command: &str, primary: String, print_only: bool) -> i32 {
    let id = primary.clone();
    let page = tokio::task::spawn_blocking(move || crate::primary_only::find(&id)).await.ok().flatten();
    let line = crate::primary_only::secondary_line(&primary, page.as_ref());
    let Some(page) = page else {
        eprintln!("{line}");
        return 1;
    };
    let url = format!("{}/", page.url);
    match command {
        "open" if print_only => println!("{url}"),
        "open" if open_browser(&url) => println!("Opened the primary's web UI in your browser: {url}"),
        "open" => println!("{line}"),
        "pair" => println!("{} Sign in with your Ragon username and password at the primary: {url}", crate::server::PAIRING_REPLACED),
        _ => println!("{line}"),
    }
    0
}

fn open(state: &Path, no_browser: bool) -> i32 {
    let url = match login_url(state) {
        Ok(url) => url,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };
    if no_browser || !open_browser(&url) {
        println!("Open {url} and sign in with your Ragon username and password.");
    } else {
        println!("Opened Ragon in your browser: sign in with your Ragon username and password.");
    }
    0
}

/// `ragon web pair`: a browser or a phone no longer pairs (it signs in with the account's username
/// and password); the code is only for another computer's sync agent, when the hub is on.
fn pair(environment: &Environment) -> i32 {
    let state = &environment.state_dir();
    println!("{}", if nobody_signs_in(environment) { crate::primary_only::NO_ACCOUNTS } else { crate::server::PAIRING_REPLACED });
    if !crate::sync_store::enabled(state.parent().unwrap_or(state)) {
        return 0;
    }
    let code = match auth::issue_pairing_code(state) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Could not write a pairing code: {err}");
            return 1;
        }
    };
    println!("For another computer's sync agent, run `ragon sync enable` there and type this code: {} {}", &code[..4], &code[4..]);
    println!("It works once, for ten minutes.");
    0
}

/// `ragon web phone [on|off] [--primary ADDRESS|default]`: the phone page's switch and the gate its
/// cloud tasks go to, and where to open the page. The internet route is not switched here.
fn phone_command(args: &[&str], environment: &Environment) -> i32 {
    const USAGE: &str = "Usage: ragon web phone [on|off] [--primary <127.0.0.1:PORT|default>]";
    let (switch, primary) = match args {
        [] => (None, None),
        ["on"] => (Some(true), None),
        ["off"] => (Some(false), None),
        ["--primary", address] => (None, Some(*address)),
        ["on", "--primary", address] => (Some(true), Some(*address)),
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            return 0;
        }
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    if let crate::primary_only::Role::Secondary(primary) = crate::primary_only::role(&environment.home) {
        eprintln!("The phone page is served by the primary ({primary}): run `ragon web phone` there.");
        return 1;
    }
    let address = primary.filter(|address| *address != "default");
    if let Some(address) = address.filter(|address| !crate::phone::is_loopback(address)) {
        eprintln!("`{address}` is not an address on this machine: --primary takes 127.0.0.1:PORT, or `default`.");
        return 2;
    }
    let state = environment.state_dir();
    let written = primary.map_or(Ok(()), |_| crate::phone::set_primary(&state, address)).and_then(|()| switch.map_or(Ok(()), |on| crate::phone::set_page(&state, on)));
    if let Err(err) = written {
        eprintln!("Could not change the phone page's settings: {err}");
        return 1;
    }
    let port = running_port(&state);
    if crate::phone::page_on(&state) && nobody_signs_in(environment) {
        println!("{}", crate::primary_only::NO_ACCOUNTS);
    } else {
        println!("{}", phone_lines(&state, port, probe(&state, port).as_ref()));
    }
    0
}

/// What `ragon web phone` says: whether the page is on, where to open it, and where a cloud task goes.
fn phone_lines(state: &Path, port: u16, health: Option<&Value>) -> String {
    if !crate::phone::page_on(state) {
        return "The phone page is off. Switch it on with `ragon web phone on`.".to_string();
    }
    let reach = match health {
        None => "The Ragon web server is not running: start it with `ragon web start --lan`.".to_string(),
        Some(health) if health.get("lan").and_then(Value::as_bool) != Some(true) => {
            format!("Port {port} answers on this machine only. On a node configured to serve the Web UI over HTTPS, the phone can reach it on port 443. To open port {port} to the phone, run `ragon web start --lan`.")
        }
        Some(_) => "On the phone, open /phone at the address of your Web UI and sign in with your Ragon account.".to_string(),
    };
    let gate = match std::fs::symlink_metadata(state.join(crate::phone::PRIMARY_MARKER)) {
        Err(_) => "this machine's own gate".to_string(),
        Ok(_) => match crate::phone::primary_address(state) {
            Some(address) => address,
            None => return format!("The phone page is on: http://127.0.0.1:{port}/phone\n{reach}\nThe address for cloud tasks is not usable: set it with `ragon web phone --primary <127.0.0.1:PORT|default>`."),
        },
    };
    format!("The phone page is on: http://127.0.0.1:{port}/phone\n{reach}\nCloud tasks go to {gate} with this node's sign-in: run `ragon login` here once.")
}

pub(crate) async fn ask_command(args: &[String], state: &Path) -> i32 {
    let mut port = running_port(state);
    let mut words = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--port" {
            match rest.next().map(|value| value.parse::<u16>()) {
                Some(Ok(value)) => port = value,
                _ => {
                    eprintln!("--port takes a port number");
                    return 2;
                }
            }
        } else {
            words.push(arg.as_str());
        }
    }
    if words.is_empty() {
        eprintln!("Usage: ragon web ask [--port N] <question>");
        return 2;
    }
    match crate::ask_client::ask(state, port, &words.join(" "), Duration::from_secs(15 * 60)).await {
        Ok(answer) if !answer.trim().is_empty() => 0,
        Ok(_) => {
            eprintln!("The answer was empty.");
            1
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn devices(state: &Path) -> i32 {
    let devices = auth::load_devices(state);
    if devices.is_empty() {
        println!("No paired devices.");
        return 0;
    }
    for device in devices {
        let kind = match device.kind {
            auth::DeviceKind::Sync => "sync agent, ",
            auth::DeviceKind::Node => "automations hop, ",
            auth::DeviceKind::Bridge => "phone bridge, ",
            auth::DeviceKind::Browser => "",
        };
        println!(
            "{}  {}  {kind}{}, paired {}, last used {}",
            device.id,
            device.name,
            device.scope.name(),
            ago(device.created),
            ago(device.last_used)
        );
    }
    0
}

fn set_scope(state: &Path, which: &str, scope: auth::Scope) -> i32 {
    match auth::set_scope(state, which, scope) {
        Ok(changed) if changed.is_empty() => {
            eprintln!("No paired device is called {which}; `ragon web devices` lists them.");
            1
        }
        Ok(changed) => {
            for device in changed {
                let what = if scope == auth::Scope::Watch { "may now watch other devices' threads, not change them" } else { "may now control other devices' threads" };
                println!("{} ({}) {what}.", device.name, device.id);
            }
            0
        }
        Err(err) => {
            eprintln!("Could not update the devices: {err}");
            1
        }
    }
}

fn revoke(state: &Path, which: &str) -> i32 {
    match auth::revoke_device(state, which) {
        Ok(gone) if gone.is_empty() => {
            eprintln!("No paired device is called {which}; `ragon web devices` lists them.");
            1
        }
        Ok(gone) => {
            for device in gone {
                println!("Revoked {} ({}). Its next request is refused.", device.name, device.id);
            }
            0
        }
        Err(err) => {
            eprintln!("Could not update the devices: {err}");
            1
        }
    }
}

fn ago(seconds: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    crate::devices::ago(seconds, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`open_listeners`] with names that stay the same and the machine's clock.
    async fn open(
        port: u16, lan: bool, own_certificate: bool, tls_dir: &Path, label: &str, names: &[String],
    ) -> Result<OpenListeners, String> {
        let names = names.to_vec();
        open_listeners(port, lan, own_certificate, tls_dir, label, move || names.clone(), &crate::node_tls::Clock::machine()).await
    }

    #[test]
    fn windows_lan_names_include_each_interface_when_multicast_uses_loopback() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let wired = Ipv4Addr::new(192, 0, 2, 4);
        let wireless = Ipv4Addr::new(198, 51, 100, 8);
        let down = Ipv4Addr::new(203, 0, 113, 9);
        let interfaces = [
            (true, IpAddr::V4(Ipv4Addr::LOCALHOST)),
            (true, IpAddr::V4(wired)),
            (false, IpAddr::V4(down)),
            (true, IpAddr::V6(Ipv6Addr::LOCALHOST)),
            (true, IpAddr::V4(wireless)),
            (true, IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        ];
        let names: Vec<_> = windows_lan_ipv4_names(interfaces).collect();
        assert_eq!(names, [wired.to_string(), wireless.to_string()]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_lan_ipv6_names_include_only_eligible_local_addresses() {
        let script = r#"
$ErrorActionPreference = 'Stop'
$up = (Get-NetAdapter -IncludeHidden | Where-Object Status -eq Up).ifIndex
Get-NetIPAddress -AddressFamily IPv6 -AddressState Preferred -PolicyStore ActiveStore |
    Where-Object { $up -contains $_.InterfaceIndex } |
    Select-Object -ExpandProperty IPAddress
"#;
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let mut expected: Vec<_> = String::from_utf8(output.stdout).unwrap().lines()
            .filter_map(|line| line.trim().split('%').next()?.parse().ok().and_then(lan_ipv6))
            .collect();
        expected.sort();
        expected.dedup();
        assert!(!expected.is_empty(), "the Windows run needs an active LAN IPv6 interface");
        assert_eq!(lan_ipv6_names(), expected);
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-web-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn phone_reports_the_local_listener_and_node_door_separately() {
        let state = tempfile::tempdir().unwrap();
        std::fs::write(state.path().join(crate::phone::PAGE_MARKER), "").unwrap();
        let health = serde_json::json!({"lan": false});
        let lines = super::phone_lines(state.path(), 3101, Some(&health));
        assert!(lines.contains("Port 3101 answers on this machine only"), "{lines}");
        assert!(lines.contains("443"), "{lines}");
    }

    #[cfg(unix)]
    #[test]
    fn the_phone_button_runs_the_ragon_admin_the_installer_put_there_or_is_not_offered() {
        let home = scratch("phone-admin");
        let launcher = home.join("ragon");
        // No ragon-admin anywhere: the button is not offered (it would answer 502).
        assert_eq!(phone_admin_for(&home, &launcher, true), None);
        // A venv install without the ~/.local/bin symlink (a macOS or hand-made venv).
        let venv = home.join(".local/share/dreamference/venv/bin");
        std::fs::create_dir_all(&venv).unwrap();
        std::fs::write(venv.join("ragon-admin"), "#!/bin/sh\n").unwrap();
        assert_eq!(phone_admin_for(&home, &launcher, true), Some(venv.join("ragon-admin")));
        // Not a remote-access peer: never offered.
        assert_eq!(phone_admin_for(&home, &launcher, false), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The button runs `ragon-admin`, which a Windows node does not have: not even a file of that name
    /// beside the launcher may bring back a button that answers 502 on every click.
    #[cfg(windows)]
    #[test]
    fn a_windows_remote_access_node_is_not_offered_the_phone_button() {
        let home = scratch("phone-admin-windows");
        let launcher = home.join("ragon.exe");
        for name in ["ragon-admin", "ragon-admin.exe"] {
            std::fs::write(home.join(name), "").unwrap();
        }
        assert_eq!(phone_admin_for(&home, &launcher, true), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn ipv6_lan_addresses_are_host_names_but_loopback_and_multicast_are_not() {
        let v6 = |text: &str| lan_ipv6(text.parse().unwrap());
        assert_eq!(v6("fd00::5"), Some("fd00::5".to_string()));
        assert_eq!(v6("fe80::1"), Some("fe80::1".to_string()));
        assert_eq!(v6("::1"), None);
        assert_eq!(v6("::"), None);
        assert_eq!(v6("ff02::fb"), None);
        // A sync client's Host for an IPv6 node is accepted once the server knows the address.
        let lan = vec!["fd00::5".to_string()];
        assert!(crate::auth::Addresses::new(3100, &lan).hosts.contains("[fd00::5]:3100"));
    }

    #[test]
    fn a_lan_refusal_names_a_step_the_machine_has() {
        assert!(lan_refusal("linux").contains("ragon-admin node enable"));
        let windows = lan_refusal("windows");
        assert!(!windows.contains("ragon-admin"), "{windows}");
        // The node's service serves no page: the person starts it (#3749).
        assert!(!windows.contains("at boot") && !windows.contains("its service serves"), "{windows}");
        assert!(windows.contains("-Role node") && windows.contains("`ragon web start --lan`"), "{windows}");
        assert!(!windows.contains("does not do yet"), "a Windows node serves the LAN now: {windows}");
        assert!(windows.contains("install.ps1 -Role node") && windows.contains("node-advertise.json"), "{windows}");
    }

    thread_local! {
        /// Stands in for `/Library/LaunchDaemons`.
        pub(super) static MAC_DAEMONS: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    /// A normally installed Mac node keeps its id in the node's own home, which its daemon names, and
    /// writes nothing into the home of the person who logs in.
    #[tokio::test]
    async fn an_installed_mac_node_passes_the_lan_check_of_both_commands() {
        let scratch = scratch("mac-lan");
        let (home, node, daemons) = (scratch.join("home"), scratch.join("node-home"), scratch.join("daemons"));
        let settings = node.join(".config/dreamference");
        for folder in [&home, &settings, &daemons] {
            std::fs::create_dir_all(folder).unwrap();
        }
        MAC_DAEMONS.set(Some(daemons.clone()));
        let environment = Environment { codex_home: home.join(".ragon"), home, ragon: "/nonexistent/ragon".into(), child_env: Vec::new() };
        // For `serve`, a port that is none ends with 2 right after the check; a refusal is 1. `start` reads
        // its port first, so it is asked through the step that comes before it writes or starts anything.
        let args = ["--lan", "--port", "none"].map(String::from);
        let valid = ["--lan", "--port", "3199"].map(String::from);
        let gate = RunnerGate::for_ragon_path("/nonexistent/ragon".into());
        let check = async |case: &str, passes: bool| {
            let code = if passes { 2 } else { 1 };
            assert_eq!(start_port(&valid, &environment), if passes { Ok(3199) } else { Err(1) }, "start: {case}");
            assert_eq!(serve_command(&args, &environment, gate.clone()).await, code, "serve: {case}");
        };

        std::fs::write(settings.join("node-id"), "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\n").unwrap();
        check("no node is installed", false).await;
        let state = node.join("node").display().to_string();
        let words = ["/x/ragon", "server", "run", "--state-dir", &state, "--", "/x/engine"].map(String::from).to_vec();
        let daemon = ragon_supervisor::macos_launchd::Daemon::new("ragon-node", words, "/x");
        std::fs::write(daemons.join("ai.dreamference.ragon-node.plist"), ragon_supervisor::macos_launchd::plist(&daemon)).unwrap();
        check("advertised, and nothing else is set", true).await;

        let file = settings.join("node-advertise.json");
        for (text, passes) in [
            (r#"{"picture_input": true}"#, true),
            (r#"{"advertise": true, "web": true}"#, true),
            (r#"{"advertise": true, "web": false}"#, false),
            (r#"{"advertise": false}"#, false),
            (r#"{"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b002"}"#, false),
            ("not json", false),
        ] {
            std::fs::write(&file, text).unwrap();
            check(text, passes).await;
        }
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        check("settings that cannot be read", false).await;
        std::fs::remove_dir(&file).unwrap();
        for id in ["", "  \n"] {
            std::fs::write(settings.join("node-id"), id).unwrap();
            check("an empty node id", false).await;
        }
        std::fs::remove_file(settings.join("node-id")).unwrap();
        check("installed with --no-advertise", false).await;
        MAC_DAEMONS.set(None);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// The person's own "no web" and the node's both hold, and the node's settings count only for a node
    /// that has its id. Both commands ask `shares_web`; `serve` shows its answer.
    #[tokio::test]
    async fn a_mac_users_opt_out_and_the_nodes_denial_hold_and_the_node_needs_its_id() {
        let scratch = scratch("mac-lan-policy");
        let (home, node, daemons) = (scratch.join("home"), scratch.join("node-home"), scratch.join("daemons"));
        let (own, settings) = (home.join(".config/dreamference"), node.join(".config/dreamference"));
        for folder in [&own, &settings, &daemons] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let state = node.join("node").display().to_string();
        let words = ["/x/ragon", "server", "run", "--state-dir", &state, "--", "/x/engine"].map(String::from).to_vec();
        let daemon = ragon_supervisor::macos_launchd::Daemon::new("ragon-node", words, "/x");
        std::fs::write(daemons.join("ai.dreamference.ragon-node.plist"), ragon_supervisor::macos_launchd::plist(&daemon)).unwrap();
        MAC_DAEMONS.set(Some(daemons.clone()));
        let environment = Environment { codex_home: home.join(".ragon"), home, ragon: "/nonexistent/ragon".into(), child_env: Vec::new() };
        let args = ["--lan", "--port", "none"].map(String::from);
        let gate = RunnerGate::for_ragon_path("/nonexistent/ragon".into());
        let set = |file: PathBuf, text: Option<&str>| match text {
            Some(text) => std::fs::write(file, text).unwrap(),
            None => drop(std::fs::remove_file(file)),
        };
        const YES: Option<&str> = Some(r#"{"advertise": true, "web": true}"#);
        const NO_WEB: Option<&str> = Some(r#"{"advertise": true, "web": false}"#);
        // The person's file, the node's file, the node has its id, `--lan` is allowed.
        for (user, daemon, id, allowed) in [
            (None, None, true, true),
            (None, None, false, false),
            (None, YES, true, true),
            (None, YES, false, false),
            (None, NO_WEB, true, false),
            (None, NO_WEB, false, false),
            (NO_WEB, None, true, false),
            (NO_WEB, YES, true, false),
            (NO_WEB, NO_WEB, true, false),
            (Some(r#"{"web": false}"#), YES, true, false),
            (Some(r#"{"advertise": false}"#), YES, true, false),
            (Some("not json"), YES, true, false),
            (Some(r#"{"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b002"}"#), YES, true, true),
            (YES, None, true, true),
            (YES, YES, true, true),
            (YES, YES, false, true),
            (YES, NO_WEB, true, false),
            (YES, NO_WEB, false, false),
        ] {
            set(own.join("node-advertise.json"), user);
            set(settings.join("node-advertise.json"), daemon);
            set(settings.join("node-id"), id.then_some("7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\n"));
            let code = if allowed { 2 } else { 1 };
            let case = format!("user {user:?}, node {daemon:?}, id {id}");
            assert_eq!(serve_command(&args, &environment, gate.clone()).await, code, "{case}");
        }
        MAC_DAEMONS.set(None);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[cfg(unix)]
    #[test]
    fn mac_lan_denies_unresolved_policy() {
        let scratch = scratch("mac-lan-unresolved-policy");
        let (home, node, daemons) = (scratch.join("home"), scratch.join("node-home"), scratch.join("daemons"));
        let (own, settings) = (home.join(".config/dreamference"), node.join(".config/dreamference"));
        for folder in [&own, &settings, &daemons] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let user_policy = own.join("node-advertise.json");
        let allow = r#"{"advertise": true, "web": true}"#;
        std::fs::write(&user_policy, allow).unwrap();
        MAC_DAEMONS.set(Some(daemons.clone()));
        let no_daemon = shares_web(&home);

        let state = node.join("node").display().to_string();
        let words = ["/x/ragon", "server", "run", "--state-dir", &state, "--", "/x/engine"].map(String::from).to_vec();
        let install = |name| {
            let daemon = ragon_supervisor::macos_launchd::Daemon::new(name, words.clone(), "/x");
            let file = daemons.join(format!("ai.dreamference.{name}.plist"));
            std::fs::write(file, ragon_supervisor::macos_launchd::plist(&daemon)).unwrap();
        };
        install("ragon-node");
        std::fs::write(settings.join("node-id"), "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\n").unwrap();
        std::fs::remove_file(&user_policy).unwrap();
        std::os::unix::fs::symlink(own.join("missing.json"), &user_policy).unwrap();
        let dangling_user_policy = shares_web(&home);

        std::fs::remove_file(&user_policy).unwrap();
        std::fs::write(&user_policy, allow).unwrap();
        install("ragon-node-other");
        let ambiguous_daemons = shares_web(&home);
        MAC_DAEMONS.set(None);
        std::fs::remove_dir_all(&scratch).unwrap();

        assert_eq!(
            (no_daemon, dangling_user_policy, ambiguous_daemons),
            (true, false, false),
            "LAN sharing for an absent daemon, a dangling user policy and ambiguous daemons",
        );
    }

    /// A port that is none is an argument error on every machine, whatever it advertises.
    #[test]
    fn start_reports_a_bad_port_before_the_lan_check() {
        let scratch = scratch("start-port");
        let home = scratch.join("home");
        let environment = Environment { codex_home: home.join(".ragon"), home, ragon: "/nonexistent/ragon".into(), child_env: Vec::new() };
        assert_eq!(start(&["--lan", "--port", "none"].map(String::from), &environment), 2);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_mac_lan_refusal_fits_a_client_and_a_node() {
        let refusal = lan_refusal("macos");
        assert!(refusal.contains("`install.sh --role node`") && refusal.contains("--no-advertise"), "{refusal}");
        assert!(refusal.contains("\"web\": false") && refusal.contains("`ragon web start`"), "{refusal}");
        assert!(!refusal.contains("ragon-admin") && !refusal.contains("installed node service"), "{refusal}");
    }

    #[test]
    fn the_node_label_is_one_dns_label_for_the_record_the_certificate_and_the_host_check() {
        assert_eq!(host_label("OFFICE_PC 3"), "office-pc-3");
        assert_eq!(host_label("  DESKTOP-AB12CD  "), "desktop-ab12cd");
        assert_eq!(host_label(""), "ragon-node");
        assert_eq!(host_label("--"), "ragon-node");
        // The certificate covers exactly what the server answers to.
        let names = crate::node_tls::names(&host_label("OFFICE_PC"), None);
        assert_eq!(names, ["office-pc.local", "office-pc", "localhost"]);
    }

    #[test]
    fn mac_and_windows_lan_nodes_provision_their_certificate() {
        for os in ["macos", "windows"] {
            assert!(makes_own_certificate(os, true));
            assert!(!makes_own_certificate(os, false));
        }
        assert!(!makes_own_certificate("linux", true));
    }

    #[test]
    fn a_port_flag_without_a_number_is_refused_not_ignored() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let port = |words: &[&str]| flag_value(&args(words), "--port").map(str::parse::<u16>);
        assert_eq!(port(&["--lan"]), None, "no flag: the default port");
        assert_eq!(port(&["--port", "8790"]), Some(Ok(8790)));
        assert!(
            matches!(port(&["--port"]), Some(Err(_))),
            "a bare --port is an error, not the default"
        );
    }

    #[test]
    fn a_server_leaves_the_server_file_another_server_wrote() {
        let state = scratch("server-file");
        std::fs::write(server_file(&state), r#"{"pid": 4242, "port": 8788}"#).unwrap();
        remove_server_file_if_ours(&state, 4141);
        assert_eq!(
            running_port(&state),
            8788,
            "a server that exits leaves the file of the one still running"
        );
        remove_server_file_if_ours(&state, 4242);
        assert!(!server_file(&state).exists());
    }

    /// Tracker #4315: a server that starts between the read and the removal keeps its record.
    #[test]
    fn a_server_that_starts_during_the_removal_keeps_its_server_file() {
        let state = scratch("server-file-race");
        std::fs::write(server_file(&state), r#"{"pid": 4141, "port": 8788}"#).unwrap();
        remove_server_file_if_ours_after_read(&state, 4141, || {
            std::fs::write(server_file(&state), r#"{"pid": 4242, "port": 8799}"#).unwrap();
        });
        assert_eq!(server_pid(&state), Some(4242), "the new server's record is still there");
        assert_eq!(running_port(&state), 8799);
    }

    #[test]
    fn only_an_advertised_node_that_shares_its_web_ui_serves_the_lan() {
        let home = scratch("advertise");
        assert!(!advertised_web(&home));
        let file = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, r#"{"advertise": true, "web": true}"#).unwrap();
        assert!(advertised_web(&home));
        std::fs::write(&file, r#"{"advertise": true, "web": false}"#).unwrap();
        assert!(!advertised_web(&home));
        std::fs::write(&file, r#"{"advertise": false}"#).unwrap();
        assert!(!advertised_web(&home));
        std::fs::write(&file, "not json").unwrap();
        assert!(!advertised_web(&home));
    }

    #[test]
    fn a_node_in_the_overlay_answers_to_its_overlay_name() {
        let home = scratch("overlay");
        assert_eq!(overlay_name_in(&home, false, None), None);
        let file = home.join(".config/dreamference/remote/remote.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let name = "ragon-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        std::fs::write(&file, format!(r#"{{"overlay_name": "{name}"}}"#)).unwrap();
        assert_eq!(overlay_name_in(&home, false, None), None, "not yet a peer");
        std::fs::write(&file, format!(r#"{{"overlay_name": "{name}", "node_peer": true}}"#)).unwrap();
        assert_eq!(overlay_name_in(&home, false, None).as_deref(), Some(name));
        for n in include_str!("../../remote-node/tests/fixtures/extension-numbers.txt").lines() {
            let text = format!(r#"{{"overlay_name":"{name}","node_peer":true,"future":{n}}}"#);
            std::fs::write(&file, text).unwrap();
            assert_eq!(
                overlay_name_in(&home, false, None).as_deref(),
                Some(name),
                "{n}"
            );
        }
        std::fs::write(&file, r#"{"overlay_name": "evil.example.org", "node_peer": true}"#).unwrap();
        assert_eq!(overlay_name_in(&home, false, None), None, "only the node's own shape");
        std::fs::write(&file, r#"{"overlay_name": "ragon-x.y/z", "node_peer": true}"#).unwrap();
        assert_eq!(overlay_name_in(&home, false, None), None);
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(overlay_name_in(&home, false, None), None);
    }

    #[test]
    fn overlay_and_setup_agree_on_a_remote_record_with_a_large_extension_number() {
        use ragon_remote_node::paths::RemoteDirs;
        use ragon_remote_node::record_fault::Records;

        let home = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(home.path());
        std::fs::create_dir_all(&dirs.state).unwrap();
        let name = "ragon-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        let read = |number| {
            let text = format!(
                r#"{{"dns_name":"remote.example.org","overlay_name":"{name}","node_peer":true,"future":{number}}}"#
            );
            std::fs::write(dirs.record(), text).unwrap();
            let setup = Records::read(&dirs, &[]).refusal().is_none();
            let overlay = overlay_name_in(home.path(), false, None);
            (setup, overlay)
        };

        assert_eq!(read("42"), (true, Some(name.to_owned())));
        let (setup_accepts, overlay) = read("1e400");
        assert_eq!(overlay.as_deref(), setup_accepts.then_some(name), "readers disagree on 1e400");
    }

    #[test]
    fn the_reader_and_the_writer_agree_on_where_remote_json_is() {
        use ragon_remote_node::paths::RemoteDirs;
        let node = Path::new("/node-data");
        assert_eq!(remote_record(Path::new("/h"), true, Some(node)), RemoteDirs::windows(node).record());
        assert!(remote_record(Path::new("/h"), true, Some(node)).ends_with("netbird/remote.json"));
        assert_eq!(remote_record(Path::new("/h"), false, Some(node)), RemoteDirs::unix(Path::new("/h")).record());
    }

    #[test]
    fn a_peer_enrolled_under_an_earlier_prefix_still_answers_to_its_name() {
        let home = scratch("overlay-earlier");
        let file = home.join(".config/dreamference/remote/remote.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let name = "old-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        std::fs::write(&file, format!(r#"{{"overlay_name": "{name}", "node_peer": true}}"#)).unwrap();
        assert_eq!(overlay_name_in(&home, false, None), None, "no node id yet");
        std::fs::write(home.join(".config/dreamference/node-id"), "11111111-1111-4111-8111-111111111111\n").unwrap();
        assert_eq!(overlay_name_in(&home, false, None), None, "another node's id");
        std::fs::write(home.join(".config/dreamference/node-id"), "00000000-0000-4000-8000-000000000000\n").unwrap();
        assert_eq!(overlay_name_in(&home, false, None).as_deref(), Some(name));
    }

    #[test]
    fn windows_admin_uses_the_installed_node_identity_only_in_its_web_home() {
        let node = Path::new("ProgramData/Ragon");
        assert!(is_windows_node_web_home(&node.join("web"), node));
        assert!(!is_windows_node_web_home(Path::new("home"), node));
        assert_eq!(admin_node_id_file_in(&node.join("web"), true, Some(node)), node.join("node-id"));
        assert_eq!(
            admin_node_id_file_in(Path::new("home"), true, Some(node)),
            Path::new("home/.config/dreamference/node-id")
        );
    }

    #[test]
    fn on_windows_both_files_come_from_the_node_dir_never_from_the_home() {
        let node = scratch("overlay-windows-node");
        let home = scratch("overlay-windows-home");
        let name = "old-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        let record = |dir: &Path| {
            let file = dir.join("netbird/remote.json");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!(r#"{{"overlay_name": "{name}", "node_peer": true}}"#)).unwrap();
        };
        assert_eq!(overlay_name_in(&home, true, Some(&node)), None, "no record in the node dir");
        record(&node);
        assert_eq!(overlay_name_in(&home, true, Some(&node)), None, "no node id yet");
        std::fs::write(node.join("node-id"), "00000000-0000-4000-8000-000000000000\n").unwrap();
        assert_eq!(overlay_name_in(&home, true, Some(&node)).as_deref(), Some(name));
        // The home's own unix-layout files are not read on Windows.
        assert_eq!(overlay_name_in(&node, false, None), None);
    }

    #[test]
    fn the_launchd_agent_runs_the_server_in_the_foreground() {
        let log = Path::new("/home/u/Library/Logs/ragon-web.log");
        let text = launchd_plist(Path::new("/home/u/.local/bin/ragon"), true, DEFAULT_PORT, log);
        assert!(text.contains("<string>ai.dreamference.ragon-web</string>"));
        assert!(text.contains("<string>/home/u/.local/bin/ragon</string>\n        <string>web</string>\n        <string>serve</string>\n        <string>--lan</string>\n    </array>"));
        assert!(text.contains("<key>SuccessfulExit</key>\n        <false/>"));
        assert!(text.contains("<string>/home/u/Library/Logs/ragon-web.log</string>"));
        let plain = launchd_plist(Path::new("/x/ragon"), false, DEFAULT_PORT, log);
        assert!(!plain.contains("--lan") && !plain.contains("--port"));
        assert!(launchd_plist(Path::new("/x/ragon"), false, 3101, log).contains("<string>--port</string>\n        <string>3101</string>"));
        assert!(launchd_plist(Path::new("/x/a&b/ragon"), false, DEFAULT_PORT, log).contains("/x/a&amp;b/ragon"));
        assert_eq!(launchd_plist_path(Path::new("/home/u")), Path::new("/home/u/Library/LaunchAgents/ai.dreamference.ragon-web.plist"));
        assert!(launchd_domain().starts_with("gui/"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_second_serve_preserves_the_first_homes_status() {
        const CHILD: &str = "RAGON_WEB_INSTANCE_TEST_HOME";
        let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) else {
            let home = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["cli::tests::a_second_serve_preserves_the_first_homes_status", "--exact", "--include-ignored", "--nocapture"])
                .env(CHILD, home.path())
                .env("HOME", home.path())
                .env("USERPROFILE", home.path())
                .env_remove("RAGON_NODE_DIR")
                .env_remove("RAGON_WEB_SYSTEMD_READY")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
            return;
        };
        let environment = Environment { codex_home: home.join(".ragon"), ragon: home.join("ragon"), home, child_env: vec![] };
        let state = environment.state_dir();
        let first_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let second_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let args = ["--port".to_string(), first_port.local_addr().unwrap().port().to_string()];
        drop(first_port);
        let first = tokio::spawn({
            let environment = environment.clone();
            let args = args.clone();
            async move {
                let gate = RunnerGate::for_ragon_path(environment.ragon.clone());
                serve_command(&args, &environment, gate).await
            }
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !server_file(&state).exists() || status(&state) != 0 {
                assert!(!first.is_finished(), "the first server exited before becoming ready");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("the first server never became ready");
        let first_url = login_url(&state).unwrap();

        let args = ["--port".to_string(), second_port.local_addr().unwrap().port().to_string()];
        drop(second_port);
        let gate = RunnerGate::for_ragon_path(environment.ragon.clone());
        let result = tokio::time::timeout(Duration::from_secs(3), serve_command(&args, &environment, gate))
            .await.expect("the second server accepted the same agent home");
        assert_eq!(result, 1);
        assert_eq!(status(&state), 0);
        assert_eq!(login_url(&state).unwrap(), first_url);
        first.abort();
        let _ = first.await;
    }

    #[test]
    fn the_unit_runs_the_server_in_the_foreground() {
        let text = unit_text(Path::new("/home/u/.local/bin/ragon"), true);
        assert!(text.contains("ExecStart=/home/u/.local/bin/ragon web serve --lan\n"));
        assert!(!unit_text(Path::new("/x/ragon"), false).contains("--lan"));
        // The default port is not written, so the unit is as it always was; another one is.
        assert_eq!(unit_text_on(Path::new("/x/ragon"), false, DEFAULT_PORT), unit_text(Path::new("/x/ragon"), false));
        assert!(!unit_text(Path::new("/x/ragon"), false).contains("--port"));
        assert!(unit_text_on(Path::new("/x/ragon"), true, 3101).contains("ExecStart=/x/ragon web serve --lan --port 3101\n"));
    }

    #[test]
    fn linux_unit_text_allows_pre_notify_binary() {
        let text = unit_text(Path::new("/x/ragon"), false);
        assert!(text.contains("Type=simple\n"), "the unit must start a binary without systemd notification");
        assert!(!text.contains("RAGON_WEB_SYSTEMD_READY"));
    }

    #[test]
    fn the_unit_quotes_a_binary_path_with_spaces() {
        // systemd splits ExecStart on spaces and expands `%` and `$`.
        let text = unit_text(Path::new("/home/u/My Tools/100%/ragon"), false);
        assert!(text.contains("ExecStart=\"/home/u/My Tools/100%%/ragon\" web serve\n"), "{text}");
        assert!(unit_text(Path::new("/x/$HOME/ragon"), false).contains("ExecStart=/x/$$HOME/ragon web serve\n"));
    }

    #[test]
    fn every_command_refuses_an_unknown_flag_and_a_stray_word() {
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for command in ["serve", "start", "stop", "status", "open", "pair", "devices", "revoke"] {
            assert!(unexpected_argument(&words(&[command, "--bogus-flag"])).is_some(), "{command} took an unknown flag");
        }
        for command in ["serve", "start", "stop", "status", "open", "pair", "devices"] {
            assert!(unexpected_argument(&words(&[command, "stray"])).is_some(), "{command} took a stray word");
        }
        assert!(unexpected_argument(&words(&["revoke", "a", "b"])).is_some());
        assert!(unexpected_argument(&words(&["devices", "--scope", "a", "watch", "more"])).is_some());
        assert!(unexpected_argument(&words(&["serve", "--lan", "--port"])).is_some(), "a flag with no value");
        assert!(unexpected_argument(&words(&["start", "--lan", "--port", "3101"])).is_none());
        assert!(unexpected_argument(&words(&["open", "--print-url"])).is_none());
        assert!(unexpected_argument(&words(&["devices", "--scope", "a", "watch"])).is_none());
        assert!(unexpected_argument(&words(&["revoke", "phone"])).is_none());
        assert!(unexpected_argument(&words(&["ask", "--any", "free", "words"])).is_none(), "ask takes a free question");
    }

    thread_local! {
        /// The system a test says it runs on. Each test has a thread of its own.
        pub(super) static SYSTEM: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    }

    /// The system a test says it runs on, until this is dropped.
    struct RunsOn;

    impl RunsOn {
        fn mac() -> RunsOn {
            SYSTEM.set(Some("macos"));
            RunsOn
        }
    }

    impl Drop for RunsOn {
        fn drop(&mut self) {
            SYSTEM.set(None);
        }
    }

    /// The status line, headers and body of one request to the server on loopback `port`, with the
    /// header lines a test adds: none is sent for it.
    fn http(port: u16, method: &str, path: &str, headers: &[&str]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let headers: String = headers.iter().map(|line| format!("{line}\r\n")).collect();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}Content-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        )
        .unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer
    }

    fn lone_home(tag: &str) -> Environment {
        let home = scratch(tag);
        std::fs::create_dir_all(home.join(".ragon")).unwrap();
        Environment { codex_home: home.join(".ragon"), home, ragon: PathBuf::from("/nonexistent/ragon"), child_env: Vec::new() }
    }

    /// Runs the real server of `environment` on a port of its own while `ask` talks to it from
    /// another thread.
    async fn while_serving<T: Send + 'static>(environment: &Environment, ask: impl FnOnce(u16, PathBuf) -> T + Send + 'static) -> T {
        while_serving_with(environment, &[], ask).await
    }

    /// [`while_serving`], with more arguments for `serve`.
    async fn while_serving_with<T: Send + 'static>(environment: &Environment, more: &[&str], ask: impl FnOnce(u16, PathBuf) -> T + Send + 'static) -> T {
        let state = environment.state_dir();
        let args = words(&[&["--port", "0"][..], more].concat());
        let gate = RunnerGate::for_ragon_path(environment.ragon.clone());
        let asked = async {
            let mut port = 0;
            for _ in 0..200 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                port = running_port(&state);
                let asked = state.clone();
                if tokio::task::spawn_blocking(move || probe(&asked, port).is_some()).await.unwrap() {
                    break;
                }
            }
            tokio::task::spawn_blocking(move || ask(port, state)).await.unwrap()
        };
        tokio::select! {
            code = serve_command(&args, environment, gate) => panic!("the server ended with {code}"),
            asked = asked => asked,
        }
    }

    /// Bug #5595: a Mac without a primary keeps no accounts, so its sign-in page lets nobody in. The
    /// real server and the real commands, told that they run on macOS.
    #[tokio::test]
    async fn a_mac_without_a_primary_offers_no_sign_in() {
        let _mac = RunsOn::mac();
        let environment = lone_home("mac-alone");
        let (page, login) = while_serving(&environment, |port, _| {
            let page = http(port, "GET", "/", &["Accept: text/html"]);
            (page, http(port, "POST", "/api/auth/login", &[]))
        })
        .await;
        let open = run_cli(&words(&["open", "--print-url"]), environment.clone()).await;
        let _ = std::fs::remove_dir_all(&environment.home);
        for answer in [page, login] {
            assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
            assert!(answer.contains("this Mac keeps no accounts"), "{answer}");
        }
        assert_eq!(open, 1, "`ragon web open` names no page to sign in at");
    }

    /// Bug #5595: neither a program that asks for no HTML nor the routes that lead to the accounts
    /// service get a sign-in page or a 502.
    #[tokio::test]
    async fn a_mac_without_a_primary_refuses_every_way_to_sign_in() {
        let _mac = RunsOn::mac();
        let environment = lone_home("mac-refuses");
        const REFUSED: &[(&str, &str)] = &[
            ("GET", "/"), ("GET", "/index.html"), ("GET", "/account"), ("GET", "/status"), ("GET", "/signin"),
            ("GET", "/device"), ("GET", "/codex/device"), ("GET", "/oauth/authorize"), ("GET", "/invite"),
            ("GET", "/login"), ("GET", "/login?code=abc"), ("POST", "/oauth/token"), ("POST", "/oauth/revoke"),
            ("GET", "/ragon/v1/users/me"), ("POST", "/ragon/v1/users/me"), ("POST", "/auth/enterprise/start"),
            ("GET", "/auth/enterprise/mode"), ("GET", "/auth/enterprise/callback?code=a&state=b"),
        ];
        // What a lone Mac still serves, its own programs' sign-ins among it.
        const SERVED: &[(&str, &str, &[&str])] = &[
            ("GET", "/healthz", &[]),
            ("GET", "/ragon/v1/ca.pem", &[]),
            ("GET", "/api/automations", &[]),
            ("GET", "/login?code=abc&bridge=1", &[]),
            ("GET", "/login?code=abc", &["X-Ragon-App: 1"]),
        ];
        let (refused, served) = while_serving(&environment, |port, _| {
            let refused: Vec<_> = REFUSED
                .iter()
                .flat_map(|(method, path)| [&[][..], &["Accept: */*"][..]].map(|headers| (*method, *path, http(port, method, path, headers))))
                .collect();
            let served: Vec<_> = SERVED.iter().map(|(method, path, headers)| (*path, http(port, method, path, headers))).collect();
            (refused, served)
        })
        .await;
        let _ = std::fs::remove_dir_all(&environment.home);
        let open: Vec<_> = refused
            .iter()
            .filter(|(_, _, answer)| !(answer.starts_with("HTTP/1.1 403") && answer.contains("this Mac keeps no accounts")))
            .map(|(method, path, answer)| format!("{method} {path}: {}", answer.lines().next().unwrap_or_default()))
            .collect();
        assert!(open.is_empty(), "not refused: {open:#?}");
        for (path, answer) in served {
            assert!(!answer.is_empty() && !answer.contains("keeps no accounts"), "{path}: {answer}");
        }
    }

    /// Bug #5595: the public listener of a lone Mac signs nobody in either.
    #[tokio::test]
    async fn the_public_listener_of_a_mac_without_a_primary_offers_no_sign_in() {
        use tower::ServiceExt as _;
        let dir = scratch("mac-public");
        let state_dir = dir.join("codex/web");
        std::fs::create_dir_all(&state_dir).unwrap();
        let server = Server::new(Config {
            codex_home: dir.join("codex"),
            state_dir,
            port: 1,
            lan_names: Vec::new(),
            public_names: Vec::new(),
            socket: dir.join("app.sock"),
            launch: Launch { ragon: PathBuf::from("/nonexistent/ragon"), env: Vec::new(), log: dir.join("app-server.log") },
            images_dir: dir.join("images"),
            speech_addr: "127.0.0.1:9".to_string(),
            accounts_addr: "127.0.0.1:9".to_string(),
            user_config: None,
            forge_url: None,
            phone_admin: None,
            monitor: None,
            monitor_store: None,
            accounts_url: None,
        })
        .unwrap();
        server.primary.keep_no_accounts();
        let request = axum::http::Request::get("/signin").header("host", "127.0.0.1:1").body(axum::body::Body::empty()).unwrap();
        let router = crate::server::router(server).layer(axum::Extension(crate::public::FromPublic));
        let answer = router.oneshot(request).await.unwrap();
        assert_eq!(answer.status(), 403);
        let body = axum::body::to_bytes(answer.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("this Mac keeps no accounts"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Bug #5595: the desktop app's Scheduled talks to the `ragon web` of a lone Mac, which nobody
    /// can sign in to.
    #[tokio::test]
    async fn the_desktop_app_reaches_the_automations_of_a_mac_without_a_primary() {
        let _mac = RunsOn::mac();
        let environment = lone_home("mac-app");
        let (login, list, create) = while_serving(&environment, |port, state| {
            let code = auth::random_hex(16);
            let expires = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 60;
            auth::write_private(&state.join(auth::APP_LOGINS).join(auth::sha256_hex(&code)), &serde_json::json!({ "expires": expires }).to_string()).unwrap();
            // The session lasts for as long as this answer is held open.
            let mut held = TcpStream::connect(("127.0.0.1", port)).unwrap();
            held.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            write!(held, "GET /login?code={code} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Ragon-App: 1\r\n\r\n").unwrap();
            let mut login = Vec::new();
            let mut chunk = [0; 1024];
            while !String::from_utf8_lossy(&login).contains("\r\n\r\n") || (login.starts_with(b"HTTP/1.1 200") && !String::from_utf8_lossy(&login).contains("signed_in")) {
                match held.read(&mut chunk) {
                    Ok(n) if n > 0 => login.extend_from_slice(&chunk[..n]),
                    _ => break,
                }
            }
            let login = String::from_utf8_lossy(&login).into_owned();
            let cookie = login.split(&format!("{}=", auth::APP_COOKIE)).nth(1).and_then(|rest| rest.split(';').next()).unwrap_or("none");
            let cookie = format!("Cookie: {}={cookie}", auth::APP_COOKIE);
            let list = http(port, "GET", "/api/automations", &[&cookie]);
            // The app's main process names the server's own origin with what it changes.
            let create = http(port, "POST", "/api/automations", &[&cookie, &format!("Origin: http://127.0.0.1:{port}")]);
            drop(held);
            (login, list, create)
        })
        .await;
        let _ = std::fs::remove_dir_all(&environment.home);
        assert!(login.starts_with("HTTP/1.1 200"), "{login}");
        assert!(list.starts_with("HTTP/1.1 200"), "{list}");
        // An empty task is refused for what it lacks, after the app was let in.
        assert!(create.starts_with("HTTP/1.1 400") || create.starts_with("HTTP/1.1 422"), "{create}");
    }

    /// Bug #5595: `ragon web pair` and `ragon web phone on` of a lone Mac send nobody to a sign-in.
    #[tokio::test]
    async fn the_commands_of_a_mac_without_a_primary_name_no_account() {
        const CHILD: &str = "RAGON_TEST_LONE_MAC_HOME";
        if let Some(home) = std::env::var_os(CHILD) {
            let _mac = RunsOn::mac();
            let home = PathBuf::from(home);
            let environment = Environment { codex_home: home.join(".ragon"), home, ragon: PathBuf::from("/nonexistent/ragon"), child_env: Vec::new() };
            assert_eq!(run_cli(&words(&["pair"]), environment.clone()).await, 0);
            assert_eq!(run_cli(&words(&["phone", "on"]), environment).await, 0);
            return;
        }
        let environment = lone_home("mac-commands");
        let name = "cli::tests::the_commands_of_a_mac_without_a_primary_name_no_account";
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--nocapture"])
            .env(CHILD, &environment.home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&environment.home);
        let said = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success(), "{said}{}", String::from_utf8_lossy(&child.stderr));
        assert_eq!(said.matches("this Mac keeps no accounts").count(), 2, "{said}");
        assert!(!said.contains("username") && !said.contains("Ragon account"), "{said}");
    }

    /// Bug #5595: a Mac's `ragon web serve` that was given an accounts port signs people in, so the
    /// commands of another process, which know of no such port, name its page and not "no accounts".
    #[tokio::test]
    async fn the_commands_of_a_mac_follow_the_accounts_port_of_its_running_server() {
        const CHILD: &str = "RAGON_TEST_MAC_ACCOUNTS_PORT_HOME";
        if let Some(home) = std::env::var_os(CHILD) {
            let _mac = RunsOn::mac();
            let home = PathBuf::from(home);
            let environment = Environment { codex_home: home.join(".ragon"), home, ragon: PathBuf::from("/nonexistent/ragon"), child_env: Vec::new() };
            for command in [&["open", "--print-url"][..], &["pair"], &["phone", "on"]] {
                println!("{command:?} ended with {}", run_cli(&words(command), environment.clone()).await);
            }
            return;
        }
        let _mac = RunsOn::mac();
        let environment = lone_home("mac-accounts-port");
        let accounts = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let accounts_port = accounts.local_addr().unwrap().port().to_string();
        let home = environment.home.clone();
        let (port, child) = while_serving_with(&environment, &["--accounts-port", &accounts_port], move |port, _| {
            let name = "cli::tests::the_commands_of_a_mac_follow_the_accounts_port_of_its_running_server";
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--exact", "--nocapture"])
                .env(CHILD, home)
                .env_remove("RAGON_ACCOUNTS_URL")
                .output()
                .unwrap();
            (port, child)
        })
        .await;
        let _ = std::fs::remove_dir_all(&environment.home);
        let said = format!("{}{}", String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
        assert!(said.contains(&format!("http://127.0.0.1:{port}/\n")), "{said}");
        assert_eq!(said.matches(" ended with 0").count(), 3, "{said}");
        assert!(!said.contains("keeps no accounts"), "{said}");
    }

    /// Bug #5595: a server of an older version says nothing of sign-in. It serves its page as it always
    /// did, so the commands do not claim that nobody can sign in there; without a server they do.
    #[test]
    fn a_mac_server_that_says_nothing_of_sign_in_is_not_refused() {
        let _mac = RunsOn::mac();
        let environment = lone_home("mac-older-server");
        let state = environment.state_dir();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("token"), "fixture").unwrap();
        let mut answers = Vec::new();
        for said in [r#"{"ok":true}"#, r#"{"ok":true,"sign_in":true}"#, r#"{"ok":true,"sign_in":false}"#] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            std::fs::write(server_file(&state), format!(r#"{{"port":{port}}}"#)).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut byte = [0; 1];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                    head.push(byte[0]);
                }
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}", said.len());
            });
            answers.push(nobody_signs_in(&environment));
            // Ends the wait of a server that was not asked.
            let _ = TcpStream::connect(("127.0.0.1", port));
            server.join().unwrap();
        }
        // Nothing listens on the last port any more.
        answers.push(nobody_signs_in(&environment));
        let _ = std::fs::remove_dir_all(&environment.home);
        assert_eq!(answers, [false, false, true, true]);
    }

    #[tokio::test]
    async fn serve_refuses_the_lan_on_a_machine_that_is_not_an_advertised_node() {
        let home = scratch("refuse");
        let environment = Environment {
            codex_home: home.join(".ragon"),
            home: home.clone(),
            ragon: PathBuf::from("/nonexistent/ragon"),
            child_env: Vec::new(),
        };
        // Refused before its port is read: a bad port would be a 2.
        let words = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(run_cli(&words(&["serve", "--lan", "--port", "x"]), environment.clone()).await, 1);
        assert_eq!(run_cli(&["serve".to_string(), "--lan".to_string()], environment).await, 1);
        assert!(!home.join(".ragon/web/server.json").exists());
    }

    #[tokio::test]
    async fn a_server_without_the_lan_listens_on_loopback_alone() {
        for listener in bind(0, false).await.unwrap() {
            assert!(listener.local_addr().unwrap().ip().is_loopback(), "{:?}", listener.local_addr());
        }
    }

    #[tokio::test]
    async fn a_lan_server_is_reachable_over_ipv6_as_well_as_ipv4() {
        let listeners = bind(0, true).await.unwrap();
        let v4 = listeners.iter().find(|l| l.local_addr().unwrap().is_ipv4()).expect("an IPv4 listener");
        let port = v4.local_addr().unwrap().port();
        // Without an IPv6 stack in the sandbox there is nothing to prove.
        if std::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)).is_err() {
            return;
        }
        let v6 = listeners.iter().find(|l| l.local_addr().unwrap().is_ipv6()).expect("an IPv6 LAN listener");
        assert_eq!(v6.local_addr().unwrap().port(), port);
        // A client of the machine's IPv6 address reaches it.
        let connect = tokio::net::TcpStream::connect((std::net::Ipv6Addr::LOCALHOST, port));
        let (accepted, connected) = tokio::join!(v6.accept(), connect);
        assert!(accepted.is_ok() && connected.is_ok());
        // IPv4 clients still reach the IPv4 listener.
        let connect = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port));
        let (accepted, connected) = tokio::join!(v4.accept(), connect);
        assert!(accepted.is_ok() && connected.is_ok());
    }

    #[test]
    fn the_lan_names_leave_out_loopback_and_the_unspecified_address() {
        let names = lan_names();
        for name in &names {
            if let Ok(ip) = name.parse::<std::net::Ipv4Addr>() {
                assert!(!ip.is_loopback() && !ip.is_unspecified(), "{name}");
            }
        }
        #[cfg(not(windows))]
        for label in system_host_names().iter().filter_map(|name| clean_local_host_label(name)) {
            assert!(names.contains(&label), "missing {label} in {names:?}");
            assert!(names.contains(&format!("{label}.local")), "missing {label}.local in {names:?}");
        }
        #[cfg(target_os = "macos")]
        {
            assert!(names.iter().any(|name| name.ends_with(".local")), "{names:?}");
            for name in &names {
                assert!(!name.ends_with(".local.local") && name != "localhost.local", "{name}");
            }
        }
    }

    /// Tracker #4025: the name for the network, whatever the state of the file it is kept in. The node's
    /// certificate is for the system's name, so that one is always among them.
    #[cfg(not(windows))]
    #[test]
    fn the_nodes_name_is_found_with_the_hostname_file_present_absent_empty_or_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        std::fs::create_dir(dir.path().join("folder")).unwrap();
        let unreadable = [dir.path().join("folder"), file("bytes", b"\xff\xfe\n")];
        let nameless = [dir.path().join("absent"), file("empty", b""), file("blank", b" \n"), file("local", b"localhost\n")];
        for path in nameless.iter().chain(&unreadable) {
            for (system, label) in [("buildbox", "buildbox"), ("Build-Box.local", "build-box"), ("buildbox.example.org", "buildbox")] {
                assert_eq!(labels_in(path, &[system.to_string()]), [label], "{path:?} {system}");
                assert_eq!(label_in(path, &[system.to_string()]), label, "{path:?} {system}");
            }
            for system in [vec![], vec!["localhost".to_string()], vec!["localhost.localdomain".to_string()], vec!["192.0.2.9".to_string()]] {
                assert!(labels_in(path, &system).is_empty(), "{path:?} {system:?}");
            }
        }
        let present = file("present", b"buildbox\n");
        assert_eq!(labels_in(&present, &["buildbox".to_string()]), ["buildbox"]);
        assert_eq!(label_in(&present, &["buildbox".to_string()]), "buildbox");
        // Renamed since the start, or a container: two names, and the certificate is for the second.
        assert_eq!(labels_in(&present, &["other".to_string()]), ["buildbox", "other"]);
        // A full name in the file: the network knows its first label.
        let full = file("full", b"buildbox.example.org\n");
        assert_eq!(labels_in(&full, &["buildbox.example.org".to_string()]), ["buildbox"]);
        assert_eq!(label_in(&full, &["buildbox.example.org".to_string()]), "buildbox");
        assert_eq!(label_in(&nameless[0], &[]), "ragon-node");
    }

    #[test]
    fn clean_local_host_label_strips_bonjour_suffix_and_rejects_spoofed_or_loopback_names() {
        for (raw, expected) in [
            ("mac-node", "mac-node"),
            ("Mac-Node.local", "mac-node"),
            ("Mac-Node.LOCAL.", "mac-node"),
            ("  node01.\n", "node01"),
            ("a1", "a1"),
        ] {
            assert_eq!(clean_local_host_label(raw).as_deref(), Some(expected), "{raw:?}");
        }
        for rejected in [
            "",
            "   \n\t",
            ".",
            ".local",
            ".local.",
            "localhost",
            "LOCALHOST.local",
            "localhost.localdomain",
            "localhost6",
            "ip6-localhost",
            "ip6-loopback",
            "broadcasthost",
            "invalid",
            "127.0.0.1",
            "127.0.0.1.local",
            "::1",
            "2130706433",
            "12345",
            "-leading",
            "trailing-",
            "two words",
            "tab\there.local",
            "line\nbreak",
            "host.example.com",
            "sub.host.local",
            "host.local.example.com",
            "host..local",
            "host:3100",
            "host/path",
            &"a".repeat(64),
        ] {
            assert_eq!(clean_local_host_label(rejected), None, "{rejected:?}");
        }
    }
    #[tokio::test]
    async fn a_server_without_the_lan_names_no_lan_address() {
        let home = scratch("loopback-only");
        let environment = Environment {
            codex_home: home.join(".ragon"),
            home: home.clone(),
            ragon: PathBuf::from("/nonexistent/ragon"),
            child_env: Vec::new(),
        };
        let file = server_file(&environment.state_dir());
        let args = ["serve".to_string(), "--port".to_string(), "0".to_string()];
        let serve = run_cli(&args, environment);
        let written = async {
            while !file.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            code = serve => panic!("the server stopped with {code}"),
            () = written => {}
            () = tokio::time::sleep(Duration::from_secs(20)) => panic!("no server file"),
        }
        let text = std::fs::read_to_string(&file).unwrap();
        let record = serde_json::from_str::<Value>(&text).unwrap();
        let port = record["port"].as_u64().unwrap();
        assert_ne!(port, 0);
        assert_eq!(record["urls"], json!([format!("http://127.0.0.1:{port}/")]), "{text}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_port_another_program_holds_is_told_before_the_server_is_installed() {
        let state = scratch("port-taken");
        // Another test or program can be given a port in the moment it is let go, so one port that is
        // taken again proves nothing: of ten, one at least must be told as free.
        let told_as_free = (0..10).any(|_| {
            let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = held.local_addr().unwrap().port();
            assert!(taken_by_another(&state, port, false));
            assert!(taken_by_another(&state, port, true));
            drop(held);
            !taken_by_another(&state, port, false) && !taken_by_another(&state, port, true)
        });
        assert!(told_as_free);
        let _ = std::fs::remove_dir_all(&state);
    }

    /// Bug #2663: `--lan` binds every address, so a program on any of them keeps the port. macOS lets
    /// the loopback alone be bound beside a wildcard; Linux has the whole 127/8 to hold one of.
    #[test]
    fn a_port_held_on_another_address_is_taken_for_the_lan() {
        let state = scratch("port-taken-lan");
        let other = if cfg!(target_os = "linux") { "127.0.0.2:0" } else { "0.0.0.0:0" };
        let held = std::net::TcpListener::bind(other).unwrap();
        assert!(taken_by_another(&state, held.local_addr().unwrap().port(), true));
        let _ = std::fs::remove_dir_all(&state);
    }

    #[cfg(unix)]
    #[tokio::test]

    async fn lan_start_rejects_an_occupied_ipv6_only_port() {
        use std::io::ErrorKind;

        for _ in 0..10 {
            let held = match bind_ipv6_only(0) {
                Ok(listener) => listener,
                Err(error) if matches!(error.kind(), ErrorKind::AddrNotAvailable | ErrorKind::Unsupported) => return,
                Err(error) if error.raw_os_error() == Some(libc::EAFNOSUPPORT) => return,
                Err(error) => panic!("could not set up an IPv6 listener: {error}"),
            };
            let port = held.local_addr().unwrap().port();
            let ipv4 = SocketAddr::from(([0, 0, 0, 0], port));
            if std::net::TcpListener::bind(ipv4).is_err() {
                continue;
            }

            let result = bind(port, true).await;
            if std::net::TcpListener::bind(ipv4).is_err() && result.is_err() {
                continue;
            }
            let error = result.expect_err("LAN startup accepted an occupied IPv6 port and served only IPv4");
            assert_eq!(error.kind(), ErrorKind::AddrInUse);
            return;
        }
        panic!("no IPv6 test listener got a port that was free on IPv4");
    }

    /// Bug #2663: Windows says "access denied" for a port held for one program alone or reserved; on
    /// Unix the same word means a port below 1024, which no program needs to hold.
    #[test]
    fn a_denied_port_is_taken_on_windows_only() {
        use std::io::ErrorKind;
        assert!(port_is_held(ErrorKind::PermissionDenied, true) && !port_is_held(ErrorKind::PermissionDenied, false));
        assert!(port_is_held(ErrorKind::AddrInUse, true) && port_is_held(ErrorKind::AddrInUse, false));
        assert!(!port_is_held(ErrorKind::AddrNotAvailable, true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn readiness_is_sent_to_the_notify_socket() {
        const CHILD: &str = "RAGON_WEB_NOTIFY_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            super::notify_systemd_ready().unwrap();
            return;
        }
        let dir = scratch("web-notify");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("n");
        let socket = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        socket.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["cli::tests::readiness_is_sent_to_the_notify_socket", "--exact"])
            .env(CHILD, "1").env("RAGON_WEB_SYSTEMD_READY", "1").env("NOTIFY_SOCKET", &path)
            .status().unwrap();
        assert!(status.success());
        let mut buf = [0u8; 32];
        let n = socket.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_web_start_fails_when_service_never_becomes_ready() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "RAGON_WEB_READINESS_TEST_HOME";
        if let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) {
            let args = ["--port".to_string(), std::env::var("RAGON_WEB_READINESS_TEST_PORT").unwrap()];
            let environment = Environment { codex_home: home.join(".ragon"), ragon: home.join("bin/ragon"), home, child_env: vec![] };
            if std::env::var_os("RAGON_WEB_READINESS_TEST_SERVE").is_some() {
                let gate = RunnerGate::for_ragon_path(environment.ragon.clone());
                let code = serve_command(&args, &environment, gate).await;
                std::process::exit(code);
            }
            std::process::exit(start(&args, &environment));
        }
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let home = scratch("web-readiness");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(home.join(".ragon")).unwrap();
        let systemctl = home.join("bin/systemctl");
        // A simple unit acknowledges the restart independently of the child. Run the real
        // serving command into the occupied port before returning that acknowledgement.
        std::fs::write(&systemctl, r#"#!/bin/sh
if [ "$2" = restart ]; then
    RAGON_WEB_READINESS_TEST_SERVE=1 "$RAGON_WEB_READINESS_TEST_EXE" cli::tests::linux_web_start_fails_when_service_never_becomes_ready --exact --include-ignored --nocapture
    test "$?" -eq 1 || exit 2
elif [ "$2" = show ]; then
    echo 0
fi
exit 0
"#).unwrap();
        std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
        let exe = std::env::current_exe().unwrap();
        let output = std::process::Command::new(&exe)
            .args(["cli::tests::linux_web_start_fails_when_service_never_becomes_ready", "--exact", "--include-ignored", "--nocapture"])
            .env(CHILD, &home)
            .env("RAGON_WEB_READINESS_TEST_EXE", &exe)
            .env("RAGON_WEB_READINESS_TEST_PORT", port.to_string())
            .env("HOME", &home)
            .env("PATH", home.join("bin"))
            .env_remove("NOTIFY_SOCKET")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
        assert!(!stdout.contains("Ragon web server started"), "{stdout}");
        assert!(stderr.contains("is already in use."), "{stderr}");
        assert!(stderr.contains("exited before it became ready"), "{stderr}");
    }

    /// Bug #2662: `ragon web start` and `stop` with another `CODEX_HOME` leave the user's own agent or
    /// unit alone. The real commands, in a child process whose only `launchctl` and `systemctl` are
    /// stand-ins that write down what they were asked.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_and_stop_with_another_codex_home_leave_the_users_own_server_alone() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "RAGON_WEB_START_TEST_CHILD";
        if let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) {
            let environment = |codex_home: PathBuf| Environment { codex_home, home: home.clone(), ragon: home.join("bin/ragon"), child_env: Vec::new() };
            let args = ["--port".to_string(), "0".to_string()];
            let asked = || std::fs::read_to_string(home.join("asked")).unwrap_or_default();
            let own = environment(home.join(".ragon"));
            // The Linux fixture's service manager reports the PID of this real server.
            #[cfg(target_os = "linux")]
            let serving = tokio::spawn({
                let own = own.clone();
                let args = args.clone();
                async move {
                    let gate = RunnerGate::for_ragon_path(own.ragon.clone());
                    serve_command(&args, &own, gate).await
                }
            });
            assert_eq!(start(&args, &own), 0);
            let (before, service) = (asked(), if cfg!(target_os = "macos") { launchd_plist_path(&home) } else { home.join(".config/systemd/user").join(UNIT_NAME) });
            let written = std::fs::read(&service).unwrap();
            assert!(before.contains("bootstrap") || before.contains("restart"), "{before}");

            let other = environment(home.join("other"));
            assert_eq!(start(&["--port".to_string(), "1".to_string()], &other), 1, "started: {}", asked());
            assert_eq!(stop(&other), 1, "stopped: {}", asked());
            assert_eq!((asked(), std::fs::read(&service).unwrap()), (before, written));
            assert_eq!(stop(&own), 0);
            #[cfg(target_os = "linux")]
            serving.abort();
            return;
        }
        let home = scratch("start-other-home");
        for folder in ["bin", ".ragon", "other"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        for tool in ["launchctl", "systemctl"] {
            let path = home.join("bin").join(tool);
            std::fs::write(&path, format!("#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$2\" = show ]; then echo \"$PPID\"; fi\n", home.join("asked").display())).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["cli::tests::start_and_stop_with_another_codex_home_leave_the_users_own_server_alone", "--exact", "--nocapture"])
            .env(CHILD, &home)
            .env("HOME", &home)
            .env_remove("RAGON_NODE_DIR")
            .env_remove("RAGON_WEB_SYSTEMD_READY")
            .env("PATH", home.join("bin"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The answer of `stop` or of an uninstall, and the operations it did, in their order.
    fn done_for<T>(run: impl FnOnce(&dyn Fn(&'static str)) -> T) -> (T, Vec<&'static str>) {
        let did = std::cell::RefCell::new(Vec::new());
        let answer = run(&|name| did.borrow_mut().push(name));
        (answer, did.into_inner())
    }

    #[test]
    fn stopping_another_homes_server_keeps_the_users_own_start_at_sign_in() {
        let stop = |system: &'static str, own: bool, running: bool| {
            done_for(|did| {
                let remove = || {
                    did("sign-in removed");
                    Ok(true)
                };
                let end = || {
                    did("server ended");
                    Ok(running)
                };
                stop_server(system, own, remove, end)
            })
        };
        for system in ["windows", "macos"] {
            assert_eq!(stop(system, true, true), (Ok(()), vec!["sign-in removed", "server ended"]), "{system}");
        }
        assert_eq!(stop("windows", false, true), (Ok(()), vec!["server ended"]));
        assert_eq!(stop("windows", false, false), (Err("The Ragon web server is not running.".to_string()), vec!["server ended"]));
        // The agent or unit is the only server macOS and Linux start, and it is the user's own.
        for system in ["macos", "linux"] {
            let (answer, did) = stop(system, false, true);
            assert!(answer.unwrap_err().contains("CODEX_HOME names another folder than your own .ragon"), "{system}");
            assert!(did.is_empty(), "{system}: {did:?}");
        }
    }

    #[test]
    fn uninstalling_another_home_keeps_the_users_own_start_at_sign_in_and_names_it() {
        let remove_with = |own: bool, there: Option<&str>| {
            done_for(|did| {
                let remove = || {
                    did("sign-in removed");
                    Ok(true)
                };
                let end = || {
                    did("server ended");
                    Ok(true)
                };
                remove_for(own, || there.map(str::to_string), remove, end)
            })
        };
        assert_eq!(remove_with(true, Some("the command")), (Ok(true), vec!["sign-in removed", "server ended"]));
        assert_eq!(remove_with(false, None), (Ok(true), vec!["server ended"]));
        let (answer, did) = remove_with(false, Some("the command"));
        let why = answer.unwrap_err();
        assert!(why.contains("CODEX_HOME names another folder than your own .ragon") && why.ends_with("the command"), "{why}");
        assert_eq!(did, ["server ended"]);
    }

    #[test]
    fn a_failed_step_is_said_and_the_server_is_still_ended() {
        let (answer, did) = done_for(|did| {
            let end = || {
                did("server ended");
                Ok(true)
            };
            stop_server("windows", true, || Err("no rights".to_string()), end)
        });
        assert_eq!((answer, did), (Err("no rights".to_string()), vec!["server ended"]));
    }

    #[test]
    fn the_windows_task_starts_the_server_at_sign_in_without_administrator_rights() {
        let serve = windows_serve_args(true, 3101, Path::new(r"C:\Users\A & B\.ragon\web\web.log"));
        let task = windows_task(Path::new(r"C:\Users\A & B\bin\ragon.exe"), &serve, r"PC\A & B");
        assert!(task.contains(r"<UserId>PC\A &amp; B</UserId>"), "{task}");
        assert!(task.contains("<LogonTrigger>") && task.contains("<Interval>PT5M</Interval>"));
        assert!(task.contains("<RunLevel>LeastPrivilege</RunLevel>") && task.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(task.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(
            task.contains(
                r#"<Arguments>--headless "C:\Users\A &amp; B\bin\ragon.exe" web serve --lan --port 3101 --log "C:\Users\A &amp; B\.ragon\web\web.log"</Arguments>"#
            ),
            "{task}"
        );
        assert_eq!(windows_serve_args(false, DEFAULT_PORT, Path::new("l")), ["web", "serve", "--log", "l"]);
    }

    #[test]
    fn a_node_s_own_page_runs_no_automations_off_linux() {
        assert!(schedules_here("linux", false) && schedules_here("linux", true));
        assert!(schedules_here("macos", false) && !schedules_here("macos", true));
        assert!(schedules_here("windows", false) && !schedules_here("windows", true));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn serve_keeps_management_available_and_retains_due_runs_until_runner_is_executable() {
        check_deferred_runner_repair("deferred-runner-repair", None).await;
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires a packaged runner (on Linux also a systemd user manager)"]
    async fn the_packaged_runner_completes_the_retained_occurrence_from_a_native_path() {
        let runner = std::env::var_os("RAGON_AUTOMATIONS_RUNNER_TEST_BIN")
            .expect("set RAGON_AUTOMATIONS_RUNNER_TEST_BIN to the packaged runner");
        check_deferred_runner_repair("packaged-runner-repair", Some(Path::new(&runner))).await;
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    async fn check_deferred_runner_repair(scratch_tag: &str, packaged_runner: Option<&Path>) {
        use std::ffi::OsStr;
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let home = scratch(scratch_tag);
        let codex_home = home.join(".ragon");
        // A name that is no UTF-8, where the system has such names (a Mac has none).
        let bin_dir = home.join(OsStr::from_bytes(if cfg!(target_os = "macos") { b"bin \xc3\xa4" } else { b"bin-\xff" }));
        let project_dir = home.join("project");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();

        let ragon = bin_dir.join("ragon");
        std::fs::write(&ragon, r#"#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

if sys.argv[1:] == ["--version"]:
    print("ragon 0.9.11")
    sys.exit(0)
if sys.argv[1:3] == ["airgapped", "--json"]:
    print('{"level":"off"}')
    sys.exit(0)
assert sys.argv[1:] == ["app-server"], sys.argv

def send(message):
    print(json.dumps(message), flush=True)

for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    if method == "initialized":
        continue
    results = {
        "initialize": {"userAgent": "fixture"},
        "configRequirements/read": {"requirements": None},
        "config/read": {"config": {"sandbox_mode": "workspace-write"}, "origins": {}},
        "thread/start": {"thread": {"id": "fixture-thread"},
                         "sandbox": {"type": "workspaceWrite", "networkAccess": False},
                         "approvalPolicy": "never"},
        "turn/start": {"turn": {"id": "fixture-turn", "status": "inProgress"}},
    }
    if method == "turn/start":
        with (Path(os.environ["CODEX_HOME"]) / "fixture-turns.jsonl").open("a") as log:
            log.write(json.dumps(request["params"]) + "\n")
    send({"id": request["id"], "result": results[method]})
    if method == "turn/start":
        send({"method": "item/completed", "params": {"threadId": "fixture-thread",
              "item": {"type": "agentMessage", "text": "fixture response"}}})
        send({"method": "turn/completed", "params": {"threadId": "fixture-thread",
              "turn": {"id": "fixture-turn", "status": "completed"}}})
"#).unwrap();
        std::fs::set_permissions(&ragon, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Stand-in model health endpoint so admission does not wait on model health once started.
        let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_port = model_listener.local_addr().unwrap().port();
        let model_task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = model_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\n\r\n{\"session_pool\":3}")
                    .await;
            }
        });

        // Seed exactly one due occurrence, with the next occurrence an hour later.
        let due = ragon_automations_sched::serve::now_ms().div_euclid(1_000) * 1_000 - 5_000;
        let created = due - 3_600_000;
        let initial_tick = json!({ "last_tick_ms": due - 1_000, "next_due_ms": {} });
        let auto_dir = codex_home.join("automations/due-repair");
        let sidecar_dir = codex_home.join("ragon-automations/due-repair");
        std::fs::create_dir_all(&auto_dir).unwrap();
        std::fs::create_dir_all(&sidecar_dir).unwrap();
        std::fs::write(
            auto_dir.join("automation.toml"),
            format!(
                "version = 1\nid = \"due-repair\"\nkind = \"cron\"\nname = \"Due repair test\"\nprompt = \"check\"\nstatus = \"ACTIVE\"\nrrule = \"RRULE:FREQ=HOURLY\"\ncwds = [{:?}]\ncreated_at = {}\nupdated_at = {}\n",
                project_dir.to_string_lossy(),
                created,
                created,
            ),
        )
        .unwrap();
        std::fs::write(sidecar_dir.join("ragon.toml"), "node = \"local\"\n").unwrap();
        std::fs::write(
            codex_home.join("ragon-automations/scheduler.json"),
            initial_tick.to_string(),
        )
        .unwrap();

        // A second due automation has history and can be paused before the first tick.
        let paused_dir = codex_home.join("automations/pause-repair");
        let paused_runs = codex_home.join("ragon-automations/pause-repair/runs");
        std::fs::create_dir_all(&paused_dir).unwrap();
        std::fs::create_dir_all(&paused_runs).unwrap();
        let automation = std::fs::read_to_string(auto_dir.join("automation.toml")).unwrap();
        std::fs::write(
            paused_dir.join("automation.toml"),
            automation.replace("due-repair", "pause-repair"),
        )
        .unwrap();
        std::fs::write(
            paused_runs.join("previous-run.json"),
            json!({
                "run_id": "previous-run",
                "automation_id": "pause-repair",
                "scheduled_at_ms": created,
                "state": "done",
            })
            .to_string(),
        )
        .unwrap();

        // Even after the repair callback succeeds, Web must check the actual sibling.
        let runner = bin_dir.join(ragon_automations_sched::host::RUNNER_NAME);
        if let Some(binary) = packaged_runner {
            std::fs::copy(binary, &runner).unwrap();
        } else {
            std::fs::write(&runner, []).unwrap();
        }
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o644)).unwrap();

        let attempts = std::sync::Arc::new(AtomicUsize::new(0));
        let attempts_gate = attempts.clone();
        let gate = RunnerGate {
            check: std::sync::Arc::new(move || {
                let attempt = attempts_gate.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move { attempt != 0 })
            }),
            initial_retry: Duration::from_millis(25),
            max_retry: Duration::from_millis(50),
        };

        // Keep the port held to reproduce another listener taking it between probe and bind.
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        let environment = Environment {
            codex_home: codex_home.clone(),
            home: home.clone(),
            ragon: ragon.clone(),
            child_env: vec![(
                "DREAMFERENCE_VLLM_HOST".to_string(),
                format!("http://127.0.0.1:{model_port}"),
            )],
        };
        let state = environment.state_dir();
        let file = server_file(&state);
        let args = words(&["serve", "--port", "0"]);
        let serve_task = tokio::spawn(async move {
            run_cli_with_runner_gate(&args, environment, gate).await
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !file.exists() || attempts.load(Ordering::SeqCst) < 2 {
            assert!(!serve_task.is_finished(), "web server exited before the repair retry");
            assert!(tokio::time::Instant::now() < deadline, "web server or repair retry timed out");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let held_port = port;
        let server: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let port = server["port"].as_u64().and_then(|port| u16::try_from(port).ok())
            .filter(|&port| port != 0).expect("server receipt must contain its bound port");
        assert_ne!(port, held_port, "the server must use a separate listener");

        // Management is available while the due run still has no admission record.
        // Sign in with a one-time local login code so session-authenticated routes (`/healthz` and
        // `/api/automations`) can be queried while repair is still gated.
        let login_code = auth::issue_login_code(&codex_home.join("web")).unwrap();
        let login_req = format!(
            "GET /login?code={login_code}&bridge=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        let mut login_stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        login_stream.write_all(login_req.as_bytes()).await.unwrap();
        let mut login_resp = String::new();
        login_stream.read_to_string(&mut login_resp).await.unwrap();
        let session_cookie = login_resp
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("set-cookie")
                    .then(|| value.trim().split(';').next().unwrap_or_default().to_string())
            })
            .expect("login response must set session cookie");

        let loopback = std::net::Ipv4Addr::LOCALHOST;
        let request = |method: &str, path: &str, body: &str| {
            let req = format!(
                "{method} {path} HTTP/1.1\r\nHost: {loopback}:{port}\r\nOrigin: http://{loopback}:{port}\r\nCookie: {session_cookie}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            );
            async move {
                let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                stream.write_all(req.as_bytes()).await.unwrap();
                let mut resp = String::new();
                stream.read_to_string(&mut resp).await.unwrap();
                resp
            }
        };
        let health = request("GET", "/healthz", "").await;
        assert!(health.starts_with("HTTP/1.1 200"), "{health}");
        let list = request("GET", "/api/automations", "").await;
        assert!(list.starts_with("HTTP/1.1 200") && list.contains("due-repair"), "{list}");
        let history = request("GET", "/api/automations/runs?after=0", "").await;
        assert!(
            history.starts_with("HTTP/1.1 200") && history.contains("previous-run"),
            "{history}",
        );
        let manual = request("POST", "/api/automations/due-repair/run", "{}").await;
        assert!(manual.starts_with("HTTP/1.1 503"), "{manual}");
        let pause = request("PATCH", "/api/automations/pause-repair", r#"{"status":"PAUSED"}"#).await;
        assert!(pause.starts_with("HTTP/1.1 200"), "{pause}");
        let stored = std::fs::read_to_string(paused_dir.join("automation.toml")).unwrap();
        assert!(stored.contains(r#"status = "PAUSED""#), "{stored}");
        let scheduler_state = codex_home.join("ragon-automations/scheduler.json");
        let checkpoint = || -> Value {
            serde_json::from_slice(&std::fs::read(&scheduler_state).unwrap()).unwrap()
        };
        assert_eq!(checkpoint(), initial_tick, "no scheduler tick may run during repair");

        let runs_dir = sidecar_dir.join("runs");
        let pre_runs: Vec<_> = std::fs::read_dir(&runs_dir)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        assert!(
            pre_runs.is_empty(),
            "due run must stay unconsumed while the runner is not executable, found {pre_runs:?}"
        );

        if packaged_runner.is_none() {
            serve_task.abort();
            model_task.abort();
            let _ = std::fs::remove_dir_all(&home);
            return;
        }

        // Make the packaged runner executable and wait for its protocol result.
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
        let read_runs = || -> Vec<Value> {
            std::fs::read_dir(&runs_dir)
                .into_iter()
                .flatten()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap())
                .collect()
        };
        let dispatch_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let (completed_record, first_tick) = loop {
            let records = read_runs();
            assert!(records.len() <= 1, "duplicate scheduled runs: {records:?}");
            let tick = checkpoint()["last_tick_ms"].as_i64().unwrap();
            if let Some(record) = records.into_iter().next() {
                match record["state"].as_str() {
                    Some("done") if tick >= due => break (record, tick),
                    Some("starting" | "running" | "done") => {}
                    _ => panic!("unexpected run state: {record}"),
                }
            }
            assert!(
                tokio::time::Instant::now() < dispatch_deadline,
                "due run did not reach done after runner became available"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        assert_eq!(completed_record["automation_id"], "due-repair");
        assert_eq!(completed_record["scheduled_at_ms"], due);
        assert_eq!(completed_record["thread_id"], "fixture-thread");
        assert_eq!(completed_record["final_message"], "fixture response");
        assert!(completed_record["error"].is_null(), "{completed_record}");

        // An edit wakes the scheduler. The same completed occurrence must survive another tick.
        let edit = request("PATCH", "/api/automations/pause-repair", r#"{"name":"Still paused"}"#).await;
        assert!(edit.starts_with("HTTP/1.1 200"), "{edit}");
        let tick_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while checkpoint()["last_tick_ms"].as_i64().unwrap() <= first_tick {
            assert!(tokio::time::Instant::now() < tick_deadline, "scheduler did not tick after edit");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(read_runs(), vec![completed_record]);
        let turns = std::fs::read_to_string(codex_home.join("fixture-turns.jsonl")).unwrap();
        let turn: Value = serde_json::from_str(&turns).unwrap();
        assert_eq!(turn["threadId"], "fixture-thread");
        assert_eq!(turn["input"][0]["text"], "check");
        assert_eq!(turn["turnTrigger"], "automation_cron_scheduled");

        assert_eq!(std::fs::read_dir(paused_runs).unwrap().count(), 1);
        let runs_http = request("GET", "/api/automations/runs?after=0", "").await;
        assert!(runs_http.starts_with("HTTP/1.1 200"), "{runs_http}");
        assert!(runs_http.contains("\"state\":\"done\"") || runs_http.contains("\"state\": \"done\""), "{runs_http}");

        serve_task.abort();
        model_task.abort();
        let _ = std::fs::remove_dir_all(&home);
    }

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| word.to_string()).collect()
    }

    /// A port nobody holds now (bound, then released), chosen below the OS ephemeral port range so
    /// parallel `:0` listeners and outbound test sockets do not race for it before re-binding.
    async fn free_port() -> u16 {
        static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
        let seed = (std::process::id() as u16 % 600) * 20;
        for _ in 0..4096 {
            let step = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let port = 20_000 + (seed.wrapping_add(step) % 12_000);
            if tokio::net::TcpListener::bind(("127.0.0.1", port)).await.is_ok() {
                return port;
            }
        }
        tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port()
    }

    /// A node's sign-in files: the advertisement naming primary `node-p1` at `primary_url`, and
    /// `ca_pem` pinned for it. Returns (home, codex home).
    fn pinned_primary(tag: &str, primary_url: &str, ca_pem: &str) -> (PathBuf, PathBuf) {
        let root = scratch(tag);
        let home = root.join("home");
        let codex = root.join("codex");
        std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
        std::fs::write(
            home.join(".config/dreamference/node-advertise.json"),
            format!(r#"{{"advertise":true,"web":true,"primary":"node-p1","primary_url":"{primary_url}"}}"#),
        )
        .unwrap();
        std::fs::create_dir_all(codex.join("nodes/node-p1")).unwrap();
        std::fs::write(codex.join("nodes/node-p1/ca.pem"), ca_pem).unwrap();
        (home, codex)
    }

    #[test]
    fn sign_in_addresses_keep_a_started_forwarder_and_fail_closed_without_it() {
        let addr = crate::web_login::ACCOUNTS_ADDR;
        let configured = Some("http://127.0.0.1:8000".to_string());
        assert_eq!(sign_in_addresses(false, false, addr, None), (addr.to_string(), None), "Linux and clients: as before");
        assert_eq!(sign_in_addresses(false, false, addr, configured.clone()), (addr.to_string(), configured.clone()));
        assert_eq!(sign_in_addresses(true, true, addr, None), (addr.to_string(), Some(format!("http://{addr}"))), "the node's own forwarder");
        // rel11-rv3-x-webui: a configured RAGON_ACCOUNTS_URL never takes a node's Account page
        // past its pinned forwarder, nor does a moved accounts port go anywhere but that port.
        assert_eq!(sign_in_addresses(true, true, addr, configured.clone()), (addr.to_string(), Some(format!("http://{addr}"))));
        assert_eq!(
            sign_in_addresses(true, true, "127.0.0.1:18123", configured.clone()),
            ("127.0.0.1:18123".to_string(), Some("http://127.0.0.1:18123".to_string()))
        );
        let off = (crate::web_login::ACCOUNTS_OFF.to_string(), Some(crate::web_login::ACCOUNTS_OFF.to_string()));
        assert_eq!(sign_in_addresses(true, false, addr, None), off);
        assert_eq!(sign_in_addresses(true, false, addr, configured), off, "a configured URL does not reopen it");
    }

    /// rel11-rv3-x-webui finding 1, through startup: a pinned "CA" that only looks like one (its
    /// PEM marker around no certificate) is refused before sign-in is reported on. Both sign-in
    /// routes are off, the accounts port is not held, and nothing reaches another program's port.
    #[tokio::test]
    async fn a_malformed_pinned_ca_turns_sign_in_off_at_startup() {
        let squatter = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let configured = format!("http://{}", squatter.local_addr().unwrap());
        let (home, codex) = pinned_primary("bad-ca", "https://primary.test:8000", "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n");
        let (addr, account_url) = 'bind: {
            for attempt in 0..8 {
                let port = free_port().await;
                let wanted = format!("127.0.0.1:{port}");
                assert!(prepare_accounts_forward(&home, &codex, &wanted).await.is_err_and(|why| why.starts_with("the primary's")));
                let (addr, account_url) = start_sign_in(&home, &codex, true, &wanted, Some(configured.clone())).await;
                // No forwarder task dropped its listener later: it never bound the port.
                match tokio::net::TcpListener::bind(&wanted).await {
                    Ok(probe) => {
                        drop(probe);
                        break 'bind (addr, account_url);
                    }
                    Err(err) if attempt < 7 && err.kind() == std::io::ErrorKind::AddrInUse => continue,
                    Err(err) => panic!("the accounts port is free: {err}"),
                }
            }
            unreachable!()
        };
        assert_eq!((addr.as_str(), account_url.as_deref()), (crate::web_login::ACCOUNTS_OFF, Some(crate::web_login::ACCOUNTS_OFF)));
        let login = crate::web_login::Login::new(&addr);
        let grant = [("grant_type", "password"), ("username", "someone"), ("password", "secret"), ("client_id", crate::web_login::CLIENT_ID)];
        assert!(login.token(&grant).await.is_err(), "the password grant fails closed");
        assert!(login.verify("a.jwt.token").await.is_none(), "no identity without the pinned primary");
        assert!(login.verify_live_binding("a.jwt.token").await.is_none());
        assert_eq!(crate::account::upstream(account_url.as_deref()), None, "the Account page has no upstream");
        let accepted = tokio::time::timeout(std::time::Duration::from_millis(300), squatter.accept()).await;
        assert!(accepted.is_err(), "nothing connected to the other program's port");
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// rel11-rv3-x-webui finding 4: web.json's command line, expanded as the supervisor does with
    /// both ports moved by the node's settings, reaches `serve` as that accounts port; the forwarder
    /// holds it, and sign-in and the Account page call it, through to the pinned primary.
    #[tokio::test]
    async fn a_moved_accounts_port_is_the_one_the_forwarder_holds_and_sign_in_calls() {
        let descriptor: serde_json::Value = serde_json::from_str(include_str!("../../supervisor/sidecars/web.json")).unwrap();
        assert!(descriptor["ports"].as_array().unwrap().iter().any(|port| port["name"] == "accounts" && port["bind"] == "loopback"));
        let accounts_port = free_port().await;
        let expanded: Vec<String> = descriptor["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| {
                arg.as_str()
                    .unwrap()
                    .replace("{port:http}", "3107")
                    .replace("{port:accounts}", &accounts_port.to_string())
                    .replace("{data_dir}", "C:/PD/Ragon/web")
            })
            .collect();
        assert!(!expanded.iter().any(|arg| arg.contains('{')), "{expanded:?}");
        // The launcher takes `web` and `--node-home <dir>` (src/web.rs `choose_home`); `serve` gets the rest.
        let at = expanded.iter().position(|arg| arg == "--node-home").unwrap();
        let args: Vec<String> = expanded[1..at].iter().chain(&expanded[at + 2..]).cloned().collect();
        assert_eq!(unexpected_argument(&args), None, "{args:?}");
        assert_eq!(flag_value(&args, "--port"), Some("3107"));
        let wanted = accounts_addr_arg(&args).unwrap();
        assert_eq!(wanted, format!("127.0.0.1:{accounts_port}"));
        assert_eq!(accounts_addr_arg(&words(&["--lan"])).unwrap(), crate::web_login::ACCOUNTS_ADDR, "Linux: the service's port");
        assert!(accounts_addr_arg(&words(&["--accounts-port", "0"])).is_err());
        assert!(accounts_addr_arg(&words(&["--accounts-port", "x"])).is_err());

        // A real CA, pinned; the "primary" records that the forwarder reached it.
        let ca_dir = scratch("moved-ca");
        crate::node_tls::ensure(&ca_dir, "node-p1", &crate::node_tls::names("node-p1", None)).unwrap();
        let ca = std::fs::read_to_string(ca_dir.join(crate::node_tls::CA_CERT)).unwrap();
        let primary = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let primary_url = format!("https://127.0.0.1:{}", primary.local_addr().unwrap().port());
        let (home, codex) = pinned_primary("moved", &primary_url, &ca);
        // A configured URL to another program's port loses to the node's own forwarder.
        let squatter = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let configured = format!("http://{}", squatter.local_addr().unwrap());
        let (addr, account_url) = start_sign_in(&home, &codex, true, &wanted, Some(configured)).await;
        assert_eq!((addr.clone(), account_url.clone()), (wanted.clone(), Some(format!("http://{wanted}"))));
        assert!(tokio::net::TcpListener::bind(&wanted).await.is_err(), "the forwarder holds the moved port");
        assert_eq!(crate::account::upstream(account_url.as_deref()).as_deref(), Some(wanted.as_str()), "the Account page calls it");
        let login = crate::web_login::Login::new(&addr);
        let grant = [("grant_type", "password"), ("username", "someone"), ("password", "secret"), ("client_id", crate::web_login::CLIENT_ID)];
        let call = tokio::spawn(async move { login.token(&grant).await });
        let reached = tokio::time::timeout(std::time::Duration::from_secs(5), primary.accept()).await;
        assert!(reached.is_ok_and(|accepted| accepted.is_ok()), "sign-in went through the moved port to the pinned primary");
        drop(primary);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), call).await;
        let accepted = tokio::time::timeout(std::time::Duration::from_millis(300), squatter.accept()).await;
        assert!(accepted.is_err(), "nothing went to the configured URL");
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
        let _ = std::fs::remove_dir_all(&ca_dir);
    }

    #[tokio::test]
    async fn an_advertised_node_never_binds_without_lan_tls() {
        let home = tempfile::tempdir().unwrap();
        let tls_dir = home.path().join(crate::tls::TLS_DIR);
        let names = crate::node_tls::names("fixture", None);
        let OpenListeners { tls, .. } = open(0, true, false, &tls_dir, "fixture", &names).await.unwrap();
        assert!(tls.is_some(), "an existing LAN configuration must provision TLS");

        std::fs::remove_file(tls_dir.join("server.pem")).unwrap();
        let _ = std::fs::remove_dir_all(tls_dir.join("generations"));
        assert!(open(0, true, false, &tls_dir, "fixture", &names).await.is_err());
        let OpenListeners { tls, .. } = open(0, false, false, &tls_dir, "fixture", &names).await.unwrap();
        assert!(tls.is_none(), "direct loopback remains usable without the LAN certificate");
    }

    /// Keep test sockets on loopback and supply a LAN address at the listener boundary.
    struct FixtureLanPeer(tokio::net::TcpListener);

    impl axum::serve::Listener for FixtureLanPeer {
        type Io = tokio::net::TcpStream;
        type Addr = SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            let (socket, peer) = axum::serve::Listener::accept(&mut self.0).await;
            (socket, SocketAddr::from(([192, 0, 2, 1], peer.port())))
        }

        fn local_addr(&self) -> std::io::Result<Self::Addr> {
            self.0.local_addr()
        }
    }

    async fn login_response(
        mut client: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
        scheme: &str,
        host: &str,
        body: &str,
    ) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let request = format!(
            "POST /api/auth/login HTTP/1.1\r\nHost: {host}\r\nOrigin: {scheme}://{host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len(),
        );
        client.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), client.read_to_end(&mut response))
            .await
            .expect("the connection is handled or closed promptly");
        if let Err(err) = result {
            assert_eq!(err.kind(), std::io::ErrorKind::ConnectionReset);
        }
        String::from_utf8(response).unwrap()
    }

    #[tokio::test]
    async fn lan_https_is_the_existing_node_default_for_sign_in_and_password_changes() {
        use rustls::pki_types::pem::PemObject;

        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        let advert = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(advert.parent().unwrap()).unwrap();
        std::fs::write(&advert, r#"{"advertise":true,"web":true}"#).unwrap();
        let lan = advertised_web(home);
        assert!(lan);
        let tls_dir = home.join(crate::tls::TLS_DIR);
        let names = crate::node_tls::names("fixture", None);
        // A clock that went back renews nothing, so the certificate lacks one of the names.
        let time = crate::node_tls::tests::SharedTime::new();
        time.set(time::OffsetDateTime::now_utc());
        crate::node_tls::ensure_at(&tls_dir, "fixture", &|| names.clone(), &time.clock()).unwrap();
        time.advance(time::Duration::minutes(-1));
        let lan_names: [String; 2] = ["fixture.local".into(), "uncertified.local".into()];
        let wanted = lan_names.to_vec();
        let opened = open_listeners(0, lan, false, &tls_dir, "fixture", move || wanted.clone(), &time.clock()).await.unwrap();
        let port = opened.listeners[0].local_addr().unwrap().port();
        assert_eq!(https_urls(port, &opened.names), [
            format!("https://fixture.local:{port}/"),
            format!("https://localhost:{port}/"),
        ]);

        let mut config = Config::for_test(home, home.join("codex"), port);
        config.lan_names = lan_names.to_vec();
        let server = Server::new(config).unwrap();
        let tls = opened.tls.unwrap();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let fixture_lan = listener.local_addr().unwrap();
        let listener = crate::tls::SniffingListener::with_lan_policy(FixtureLanPeer(listener), tls.clone(), lan).unwrap();
        let app = server::router(server.clone())
            .layer(axum::middleware::map_request(crate::tls::peer_as_socket_addr))
            .into_make_service_with_connect_info::<crate::tls::Peer>();
        let lan_task = tokio::spawn(async move { axum::serve(listener, app).await });
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let local_task = tokio::spawn(server::serve_with_lan_policy(
            server, opened.listeners, Some(tls), lan, async { let _ = stopped.await; },
        ));

        let ca = std::fs::read(tls_dir.join(crate::node_tls::CA_CERT)).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(rustls::pki_types::CertificateDer::from_pem_slice(&ca).unwrap()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions().unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(std::sync::Arc::new(client));
        let local = (std::net::Ipv4Addr::LOCALHOST, port);
        // Omit the user so the real sign-in handler responds without contacting Accounts.
        for body in [r#"{"password":"fixture"}"#, r#"{"password":"fixture","new_password":"fixture-change"}"#] {
            let plain_lan = tokio::net::TcpStream::connect(fixture_lan).await.unwrap();
            assert!(login_response(plain_lan, "http", &format!("fixture.local:{port}"), body).await.is_empty(), "cleartext LAN login was served");

            let tcp = tokio::net::TcpStream::connect(fixture_lan).await.unwrap();
            let encrypted = connector.connect("fixture.local".try_into().unwrap(), tcp).await.unwrap();
            let response = login_response(encrypted, "https", &format!("fixture.local:{port}"), body).await;
            assert!(response.starts_with("HTTP/1.1 400") && response.contains("username and password are required"), "{response}");

            let plain_local = tokio::net::TcpStream::connect(local).await.unwrap();
            let response = login_response(plain_local, "http", &format!("127.0.0.1:{port}"), body).await;
            assert!(response.starts_with("HTTP/1.1 400") && response.contains("username and password are required"), "{response}");
        }
        lan_task.abort();
        stop.send(()).unwrap();
        local_task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn lan_start_repairs_a_mismatched_leaf_pair() {
        let dir = scratch("renewal-pair");
        let other = scratch("other-pair");
        let names = crate::node_tls::names("fixture", None);
        crate::node_tls::ensure(&dir, "fixture", &names).unwrap();
        crate::node_tls::ensure(&other, "fixture", &names).unwrap();
        let original_ca = std::fs::read(dir.join(crate::node_tls::CA_CERT)).unwrap();
        std::fs::copy(
            other.join(crate::node_tls::SERVER_KEY),
            dir.join(crate::node_tls::SERVER_KEY),
        ).unwrap();

        let opened = open(0, true, true, &dir, "fixture", &names).await
            .expect("LAN startup repairs its leaf pair");
        assert!(opened.tls.is_some());
        assert_eq!(std::fs::read(dir.join(crate::node_tls::CA_CERT)).unwrap(), original_ca);
    }

    /// rel11-rv3-x-webui finding 3: a renewal that fails leaves an old leaf that still loads; a
    /// Windows node serving the LAN then listens on nothing, so the supervisor's TCP check fails.
    #[tokio::test]
    async fn a_failed_certificate_renewal_opens_no_lan_listener_although_the_old_leaf_loads() {
        let dir = scratch("renewal");
        let names = crate::node_tls::names("node-w3", None);
        // Positive control: made and loaded, the LAN listener opens with TLS.
        let OpenListeners { listeners, tls, .. } = open(0, true, true, &dir, "node-w3", &names).await.expect("a good certificate serves");
        assert!(tls.is_some() && !listeners.is_empty());
        drop(listeners);
        // The CA becomes unreadable (marker only; its key still valid): renewal fails.
        std::fs::write(dir.join(crate::node_tls::CA_CERT), "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n").unwrap();
        assert!(crate::node_tls::ensure(&dir, "node-w3", &names).is_err());
        assert!(matches!(crate::tls::load(&dir), Ok(Some(_))), "the old leaf still loads, as before this fix");
        for attempt in 0..8 {
            let port = free_port().await;
            let refused = open(port, true, true, &dir, "node-w3", &names).await;
            assert!(refused.as_ref().is_err_and(|why| why.contains("HTTPS only") && why.contains("could not be made or renewed")), "{:?}", refused.as_ref().err());
            match tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await {
                Ok(probe) => {
                    drop(probe);
                    break;
                }
                Err(err) if attempt < 7 && err.kind() == std::io::ErrorKind::AddrInUse => continue,
                Err(err) => panic!("nothing listens on the LAN port: {err}"),
            }
        }
        // Loopback still accepts an available leaf without trying to renew it.
        let OpenListeners { listeners, tls, .. } = open(0, false, false, &dir, "node-w3", &names).await.unwrap();
        assert!(tls.is_some() && !listeners.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Linux node makes no first certificate of its own, but the one that is there is looked at.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_gates_certificate_is_renewed_when_the_server_starts() {
        use crate::node_tls::tests::{SharedTime, der};

        for lan in [true, false] {
            let fixture = tempfile::tempdir().unwrap();
            let (dir, time) = (fixture.path(), SharedTime::new());
            let names = crate::node_tls::names("fixture", None);
            crate::node_tls::ensure_at(dir, "fixture", &|| names.clone(), &time.clock()).unwrap();
            let (ca, leaf) = (der(&dir.join(crate::node_tls::CA_CERT)), der(&dir.join(crate::node_tls::SERVER_CERT)));
            time.advance(time::Duration::days(800));
            let opened = open_listeners(0, lan, false, dir, "fixture", move || names.clone(), &time.clock()).await.unwrap();
            assert!(opened.tls.is_some(), "lan: {lan}");
            assert_ne!(der(&dir.join(crate::node_tls::SERVER_CERT)), leaf, "lan: {lan}");
            assert_eq!(der(&dir.join(crate::node_tls::CA_CERT)), ca, "lan: {lan}");
        }
    }

    /// A full disk: the record of the last look cannot be written. A pair that still holds is served
    /// all the same, and the next look writes the record.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_good_certificate_is_served_although_the_last_look_cannot_be_recorded() {
        use crate::node_tls::tests::SharedTime;

        // In the middle of its time, in its last month, and past its end.
        for (days, holds) in [(1, true), (800, true), (900, false)] {
            let fixture = tempfile::tempdir().unwrap();
            let (dir, time) = (fixture.path(), SharedTime::new());
            let names = crate::node_tls::names("fixture", None);
            crate::node_tls::ensure_at(dir, "fixture", &|| names.clone(), &time.clock()).unwrap();
            let record = || std::fs::read_to_string(dir.join("last-look")).unwrap();
            let first = record();
            time.advance(time::Duration::days(days));
            let blocked = dir.join(".last-look.new");
            std::fs::create_dir(&blocked).unwrap();
            std::fs::write(blocked.join("file"), "").unwrap();
            let wanted = names.clone();
            let opened = open_listeners(0, true, true, dir, "fixture", move || wanted.clone(), &time.clock()).await;
            assert_eq!(record(), first, "day {days}");
            if !holds {
                assert!(opened.is_err_and(|why| why.contains("could not be made or renewed")), "day {days}");
                continue;
            }
            let opened = opened.unwrap_or_else(|why| panic!("day {days}: {why}"));
            assert!(opened.tls.is_some() && !opened.listeners.is_empty(), "day {days}");

            std::fs::remove_dir_all(&blocked).unwrap();
            time.advance(time::Duration::hours(12));
            let due = format!("{} 0\n", time.now().unix_timestamp());
            let written = async {
                while record() != due {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(20), written).await.expect("the next look left no record");
        }
    }

    #[test]
    fn the_computers_earlier_name_is_not_kept_as_an_overlay_name() {
        let home = scratch("earlier-name");
        let tls = home.join("tls");
        let old = "old.example.org";
        crate::node_tls::ensure(&tls, old, &crate::node_tls::names(old, None)).unwrap();
        let names = certificate_names("new.example.org", Err("damaged".to_string()), &tls);
        assert!(!names.contains(&old.to_string()), "{names:?}");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn a_damaged_record_leaves_the_certificates_overlay_name_served() {
        let home = scratch("served-unusable");
        let file = home.join(".config/dreamference/remote/remote.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let name = "ragon-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        let tls = home.join(crate::tls::TLS_DIR);
        let asked = format!("{name}:3100");
        let served = || start_names(&home, "office", || held_overlay_name(&home)).lan;
        let answers = || crate::auth::Addresses::new(3100, &served()).host_ok(Some(&asked));
        std::fs::write(&file, "").unwrap();
        assert!(!answers(), "no certificate holds the name");
        let names = certificate_names("office", Ok(Some(name.to_string())), &tls);
        crate::node_tls::ensure(&tls, "office", &names).unwrap();
        assert!(answers(), "{:?}", served());
        // A record that says the node left the overlay is heeded, whatever the certificate holds.
        std::fs::write(&file, r#"{"node_peer": false}"#).unwrap();
        assert!(!answers());
    }

    #[test]
    fn a_record_rewritten_during_the_start_gives_one_set_of_names() {
        let home = scratch("start-names");
        let name = |id: u8| format!("ragon-00000000-0000-4000-8000-00000000000{id}.netbird.selfhosted");
        for later in [Ok(Some(name(2))), Ok(None), Err("damaged".to_string())] {
            let mut readings = vec![later.clone(), later.clone(), later.clone(), Ok(Some(name(1)))];
            let start = start_names(&home, "office", || readings.pop().unwrap());
            assert!(start.lan.contains(&name(1)) && !start.lan.contains(&name(2)), "{later:?}: {:?}", start.lan);
            assert!(start.certificate.contains(&name(1)), "{later:?}: {:?}", start.certificate);
            assert!(!start.certificate.contains(&name(2)), "{later:?}: {:?}", start.certificate);
            assert!(start.peer, "{later:?}");
        }
    }

    #[test]
    fn an_overlay_record_that_cannot_be_used_is_said_and_the_certificate_keeps_its_name() {
        let home = scratch("overlay-unusable");
        // Part by part: the message names the path with this system's separators.
        let file = home.join(".config").join("dreamference").join("remote").join("remote.json");
        assert_eq!(recorded_overlay_name(&home, false, None), Ok(None));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let name = "ragon-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        let good = format!(r#"{{"overlay_name": "{name}", "node_peer": true}}"#);
        std::fs::write(&file, &good).unwrap();
        let held = recorded_overlay_name(&home, false, None);
        assert_eq!(held, Ok(Some(name.to_string())));

        let tls = home.join("tls");
        let names = certificate_names("office", held, &tls);
        assert!(names.contains(&name.to_string()));
        crate::node_tls::ensure(&tls, "office", &names).unwrap();
        let nan = good.replace('}', r#", "x": NaN}"#);
        for bytes in [good[..30].as_bytes(), b"", b"[]", &[0xff, 0xfe], nan.as_bytes()] {
            std::fs::write(&file, bytes).unwrap();
            let held = recorded_overlay_name(&home, false, None);
            assert!(held.as_ref().is_err_and(|why| why.contains(&file.display().to_string())), "{held:?}");
            assert_eq!(certificate_names("office", held, &tls), names);
            assert!(!crate::node_tls::ensure(&tls, "office", &names).unwrap(), "no new certificate");
        }
        let without = certificate_names("office", Ok(None), &tls);
        assert!(!without.contains(&name.to_string()), "a node that left the overlay drops the name");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_overlay_field_of_the_wrong_type_is_said_and_the_certificate_stays_in_place() {
        let home = scratch("overlay-wrong-type");
        // Part by part: the message names the path with this system's separators.
        let file = home.join(".config").join("dreamference").join("remote").join("remote.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let name = "ragon-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        let write = |peer: &str, overlay: &str| {
            std::fs::write(&file, format!(r#"{{"node_peer": {peer}, "overlay_name": {overlay}}}"#)).unwrap();
            recorded_overlay_name(&home, false, None)
        };
        let quoted = format!("\"{name}\"");
        let held = write("true", &quoted);
        assert_eq!(held, Ok(Some(name.to_string())));

        let tls = home.join("tls");
        let names = certificate_names("office", held, &tls);
        crate::node_tls::ensure(&tls, "office", &names).unwrap();
        let files = || -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
            let paths = std::fs::read_dir(&tls).unwrap().map(|entry| entry.unwrap().path());
            // The record of the last look moves with each one.
            let paths = paths.filter(|path| path.is_file() && !path.ends_with("last-look"));
            paths.map(|path| (path.clone(), std::fs::read(path).unwrap())).collect()
        };
        let before = files();
        let list = format!("[{quoted}]");
        for (peer, overlay, field) in [
            ("\"true\"", quoted.as_str(), "node_peer"),
            ("1", &quoted, "node_peer"),
            ("null", &quoted, "node_peer"),
            ("true", &list, "overlay_name"),
            ("true", "5", "overlay_name"),
            ("true", "null", "overlay_name"),
            ("false", "5", "overlay_name"),
        ] {
            let held = write(peer, overlay);
            let said = |why: &String| why.contains(&file.display().to_string()) && why.contains(field);
            assert!(held.as_ref().is_err_and(said), "{peer} {overlay}: {held:?}");
            let now = certificate_names("office", held, &tls);
            assert!(!crate::node_tls::ensure(&tls, "office", &now).unwrap(), "no new certificate");
            assert_eq!(files(), before);
        }
        // An absent field is a node that is not in the overlay, as before.
        for text in ["{}", r#"{"node_peer": true}"#, r#"{"overlay_name": "x.y"}"#] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(recorded_overlay_name(&home, false, None), Ok(None));
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
}
