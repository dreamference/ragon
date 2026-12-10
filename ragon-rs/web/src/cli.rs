//! `ragon web …` (specs/DREAMFERENCE_RAGON_ASK.md §4.1).
//!
//! - `serve [--lan] [--port N]`: the server in the foreground; what the user unit runs.
//! - `start [--lan] [--port N]`, `stop`: the user unit `ragon-web.service` (on macOS the launchd
//!   agent `ai.dreamference.ragon-web` in `~/Library/LaunchAgents`). `--port` is for a
//!   second Linux user on the node, whose server cannot also take 3100 (a Signal bridge of their
//!   own answers through it, specs/DREAMFERENCE_RAGON_SIGNAL.md §18).
//! - `status`: whether it answers, where, and how many devices are paired.
//! - `open [--no-browser | --print-url]`: signs this machine's browser in with a one-time link;
//!   `--print-url` prints the link alone, for the desktop app's Ask window.
//! - `pair`: an eight-digit code for another device, for ten minutes, and in a terminal its QR
//!   code (the Devices page, `/devices`, shows the same).
//! - `devices`, `revoke <device>`: paired devices (browsers and sync agents), and ending one;
//!   `devices --scope <device> watch|control` narrows a device to watching other devices' threads,
//!   or gives it control again (specs/DREAMFERENCE_RAGON_SYNC.md §5.1).
//! - `owner-pairing register … | remove …`: automations hop credentials for a paired fleet node.
//! - `ask [--port N] <question>`: one Ask thread through the running server, for scripts and the
//!   egress audit (ask_client.rs).
//!
//! `--lan` is refused unless this machine is an advertised node (`ragon-admin node enable`), the
//! one case in which Ragon offers anything to the network.

use std::io::IsTerminal;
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
use crate::qr;
use crate::server;
use crate::server::Config;
use crate::server::DEFAULT_PORT;
use crate::server::Server;
use crate::public::{PublicOptions, PUBLIC_DIR, bind_public_deny, load_public_tls, parse_public_options, serve_public};

pub const UNIT_NAME: &str = "ragon-web.service";

const USAGE: &str = "Usage: ragon web start [--lan] [--port N] [--public <name> [--public-port N]] | stop | status | open [--no-browser | --print-url] | pair | devices [--scope <device> watch|control] | revoke <device> | owner-pairing <register|remove> | serve [--lan] [--port N] [--public <name> [--public-port N]] | ask [--port N] <question>";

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

/// This node's name in the remote-access overlay (`~/.config/dreamference/remote/remote.json`,
/// written by `ragon-admin remote setup`), once the node is a peer: an enrolled client off the LAN
/// opens `http://<that name>:3100/` (REMOTE_ACCESS §4.3). Only a name of the node's own shape
/// (`ragon-<id>.<domain>`, letters, digits, dots and hyphens) is taken.
pub fn overlay_name(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(home.join(".config/dreamference/remote/remote.json")).ok()?;
    let value = serde_json::from_str::<Value>(&text).ok()?;
    if value.get("node_peer") != Some(&Value::Bool(true)) {
        return None;
    }
    let name = value.get("overlay_name")?.as_str()?.trim().to_ascii_lowercase();
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    // A peer enrolled under an earlier prefix keeps its name: the label still ends with this node's id.
    let own = name.starts_with("ragon-") || carries_node_id(&name, home);
    (plain && own && name.contains('.')).then_some(name)
}

/// Whether the overlay name's first label ends with `-<this node's id>`.
fn carries_node_id(name: &str, home: &Path) -> bool {
    let Ok(id) = std::fs::read_to_string(home.join(".config/dreamference/node-id")) else { return false };
    let id = id.trim().to_ascii_lowercase();
    let label = name.split('.').next().unwrap_or("");
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && label.ends_with(&format!("-{id}"))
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
    names.extend(windows_lan_address());
    #[cfg(windows)]
    let hostname = std::env::var("COMPUTERNAME");
    #[cfg(not(windows))]
    let hostname = std::fs::read_to_string("/etc/hostname");
    if let Ok(host) = hostname {
        let host = host.trim().to_ascii_lowercase();
        if !host.is_empty() {
            names.push(format!("{host}.local"));
            names.push(host);
        }
    }
    names.sort();
    names.dedup();
    names
}

/// The address Windows routes LAN traffic from: a UDP socket "connected" to the mDNS group, which
/// sends nothing, names the interface a device on the LAN reaches.
#[cfg(windows)]
fn windows_lan_address() -> Option<String> {
    let socket = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect((std::net::Ipv4Addr::new(224, 0, 0, 251), 5353)).ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip.to_string()),
        _ => None,
    }
}

fn server_file(state: &Path) -> PathBuf {
    state.join("server.json")
}

/// Removes `server.json` at exit, when this process (`pid`) wrote it.
fn remove_server_file_if_ours(state: &Path, pid: u32) {
    let writer = std::fs::read_to_string(server_file(state))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("pid")?.as_u64());
    if writer == Some(u64::from(pid)) {
        let _ = std::fs::remove_file(server_file(state));
    }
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
    if !response.starts_with("HTTP/1.1 200") {
        return None;
    }
    serde_json::from_str(response.split("\r\n\r\n").nth(1)?).ok()
}

/// The user unit's text, on the default port.
pub fn unit_text(ragon: &Path, lan: bool) -> String {
    unit_text_on(ragon, lan, DEFAULT_PORT)
}

/// The user unit's text; `--port` only when it is not the default, so the default unit is as it was.
pub fn unit_text_on(ragon: &Path, lan: bool, port: u16) -> String {
    unit_text_with(ragon, lan, port, None)
}

/// `unit_text_on` with the public listener's options (`--public <name>` and, off the default, `--public-port`).
pub fn unit_text_with(ragon: &Path, lan: bool, port: u16, public: Option<&PublicOptions>) -> String {
    let lan = if lan { " --lan" } else { "" };
    let public = public.map(|p| format!(" {}", p.words().join(" "))).unwrap_or_default();
    let lan = format!("{lan}{public}");
    let port = if port == DEFAULT_PORT { String::new() } else { format!(" --port {port}") };
    format!(
        "# Written by `ragon web start`; `ragon web stop` stops it.\n\
         [Unit]\n\
         Description=Ragon web server (ragon web)\n\
         \n\
         [Service]\n\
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
    let status = std::process::Command::new("systemctl")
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
    launchd_plist_with(ragon, lan, port, None, log)
}

/// `launchd_plist` with the public listener's options.
pub fn launchd_plist_with(ragon: &Path, lan: bool, port: u16, public: Option<&PublicOptions>, log: &Path) -> String {
    let lan = if lan { "\n        <string>--lan</string>" } else { "" };
    let public: String = public.map(|p| p.words()).unwrap_or_default().iter().map(|w| format!("\n        <string>{w}</string>")).collect();
    let lan = format!("{lan}{public}");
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
    let status = std::process::Command::new("launchctl")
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

/// Where a server `ragon web start` detached on Windows writes its output.
#[cfg(windows)]
fn windows_log(state: &Path) -> PathBuf {
    state.join("web.log")
}

/// Stops the server `server.json` names, on Windows: no user unit there, so the process itself.
#[cfg(windows)]
fn stop_windows(state: &Path) -> Result<(), String> {
    let pid = std::fs::read_to_string(server_file(state))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("pid")?.as_u64())
        .ok_or_else(|| "The Ragon web server is not running.".to_string())?;
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|err| format!("could not run taskkill: {err}"))?;
    // A killed server cannot remove its own file.
    remove_server_file_if_ours(state, u32::try_from(pid).unwrap_or(0));
    if status.success() { Ok(()) } else { Err(format!("taskkill /PID {pid} failed ({status})")) }
}

/// Starts `ragon web serve` detached from this console, on Windows, after stopping one running.
#[cfg(windows)]
fn start_windows(environment: &Environment, lan: bool, port: u16, public: Option<&PublicOptions>) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    /// `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW`.
    const FLAGS: u32 = 0x0000_0200 | 0x0000_0008 | 0x0800_0000;
    let state = environment.state_dir();
    let _ = stop_windows(&state);
    auth::private_dir(&state).map_err(|err| format!("Could not create {}: {err}", state.display()))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(windows_log(&state))
        .map_err(|err| format!("Could not open {}: {err}", windows_log(&state).display()))?;
    let mut command = std::process::Command::new(&environment.ragon);
    command.args(["web", "serve"]);
    if lan {
        command.arg("--lan");
    }
    if port != DEFAULT_PORT {
        command.args(["--port", &port.to_string()]);
    }
    if let Some(public) = public {
        command.args(public.words());
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|err| err.to_string())?)
        .stderr(log)
        .creation_flags(FLAGS)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("could not start {} web serve: {err}", environment.ragon.display()))
}

/// Stops the web server: the user unit on Linux, the launchd agent on macOS, the process on Windows.
fn stop(state: &Path) -> i32 {
    #[cfg(not(windows))]
    let _ = state;
    #[cfg(windows)]
    let result = stop_windows(state);
    #[cfg(not(windows))]
    let result = if cfg!(target_os = "macos") {
        let target = format!("{}/{LAUNCHD_LABEL}", launchd_domain());
        launchctl(&["bootout", &target])
    } else {
        systemctl(&["stop", UNIT_NAME])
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

/// Starts the server detached on Windows, which has no user unit.
#[cfg(windows)]
fn install_and_restart(environment: &Environment, lan: bool, port: u16, public: Option<&PublicOptions>) -> Result<(), String> {
    start_windows(environment, lan, port, public)
}

/// Writes the service definition and (re)starts it: a user unit on Linux, a launchd agent on macOS.
#[cfg(not(windows))]
fn install_and_restart(environment: &Environment, lan: bool, port: u16, public: Option<&PublicOptions>) -> Result<(), String> {
    let macos = cfg!(target_os = "macos");
    let (path, text) = if macos {
        let log = environment.home.join("Library/Logs/ragon-web.log");
        (launchd_plist_path(&environment.home), launchd_plist_with(&environment.ragon, lan, port, public, &log))
    } else {
        (environment.home.join(".config/systemd/user").join(UNIT_NAME), unit_text_with(&environment.ragon, lan, port, public))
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
        systemctl(&["daemon-reload"]).and_then(|()| systemctl(&["restart", UNIT_NAME]))
    }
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
    std::process::Command::new(opener)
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
        "serve" | "start" => (&["--lan"], &["--port", "--public", "--public-port"]),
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
    const USAGE: &str = "Usage: ragon web owner-pairing register <owner> <node-id> <https-url> <device-cookie-file> <ca-pem-file> [account-id]\n       ragon web owner-pairing remove <owner>\nThe 0600 cookie file contains a dedicated member credential as ragon_device=<value>.";
    let state = environment.state_dir();
    let result = match args {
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
    match words.first().copied() {
        Some("serve") => serve_command(&args[1..], &environment, runner_gate).await,
        Some("start") => start(&args[1..], &environment),
        Some("stop") => stop(&state),
        Some("status") => status(&state),
        Some("open") if words.contains(&"--print-url") => print_login_url(&state),
        Some("open") => open(&state, words.contains(&"--no-browser")),
        Some("pair") => pair(&state),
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

/// The listeners a server binds: loopback alone, or every interface on an advertised node.
pub async fn bind(port: u16, lan: bool) -> std::io::Result<Vec<tokio::net::TcpListener>> {
    if lan {
        return Ok(vec![tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await?]);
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
fn https_urls(port: u16, lan: bool) -> Vec<String> {
    let names = if lan { lan_names() } else { Vec::new() };
    std::iter::once(format!("https://localhost:{port}/"))
        .chain(names.iter().filter(|name| name.parse::<std::net::IpAddr>().is_err()).map(|name| format!("https://{name}:{port}/")))
        .collect()
}

async fn serve_command(args: &[String], environment: &Environment, runner_gate: RunnerGate) -> i32 {
    let shutdown = async {
        #[cfg(unix)]
        let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        // Windows' stand-in for SIGTERM: the console closing.
        #[cfg(windows)]
        let mut terminate = tokio::signal::windows::ctrl_close().ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async { match terminate.as_mut() { Some(signal) => { signal.recv().await; } None => std::future::pending::<()>().await } } => {}
        }
    };
    serve_command_until(args, environment, runner_gate, shutdown, None).await
}

/// `ragon web serve <args>` stopping when `shutdown` resolves instead of on a signal: the same
/// serving path (listeners, public listener, drain), so a test can drive a shutdown through it.
/// `args` are the words after `serve`. `drain_hold` is a test seam: when given, the public task
/// stays alive after its listener has stopped until the hold resolves, so a test can tell whether
/// serve waits for the public drain (production passes none).
pub async fn run_serve_until(
    args: &[String],
    environment: Environment,
    runner_gate: RunnerGate,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    drain_hold: Option<tokio::sync::oneshot::Receiver<()>>,
) -> i32 {
    let mut full = vec!["serve".to_string()];
    full.extend(args.iter().cloned());
    if let Some(problem) = unexpected_argument(&full) {
        eprintln!("{problem}\n{USAGE}");
        return 2;
    }
    serve_command_until(args, &environment, runner_gate, shutdown, drain_hold).await
}

async fn serve_command_until(
    args: &[String],
    environment: &Environment,
    runner_gate: RunnerGate,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    drain_hold: Option<tokio::sync::oneshot::Receiver<()>>,
) -> i32 {
    let lan = args.iter().any(|arg| arg == "--lan");
    if lan && !advertised_web(&environment.home) {
        eprintln!(
            "--lan serves the web UI to the network, which only an advertised node does: run `ragon-admin node enable` first."
        );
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
    let public = match parse_public_options(args, port) {
        Ok(public) => public,
        Err(err) => {
            eprintln!("{err}");
            return 2;
        }
    };
    let public_tls = match &public {
        Some(_) => match load_public_tls(&environment.home.join(PUBLIC_DIR)) {
            Ok(tls) => Some(tls),
            Err(err) => {
                eprintln!("The public certificate is not usable ({err}); not serving.");
                return 1;
            }
        },
        None => None,
    };
    let state = environment.state_dir();
    let config = Config {
        codex_home: environment.codex_home.clone(),
        state_dir: state.clone(),
        port,
        lan_names: if lan { lan_names().into_iter().chain(overlay_name(&environment.home)).collect() } else { Vec::new() },
        public_names: ragon_airgapped::user_config_file()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| crate::telegram_app::front_authorities(&text))
            .unwrap_or_default(),
        socket: app_server::socket_for(&environment.codex_home, &environment.home, &state),
        launch: Launch { ragon: environment.ragon.clone(), env: environment.child_env.clone(), log: state.join("app-server.log") },
        images_dir: environment.home.join(crate::sidecars::IMAGE_STORE),
        speech_addr: crate::sidecars::SPEECH_ADDR.to_string(),
        accounts_addr: crate::web_login::ACCOUNTS_ADDR.to_string(),
        user_config: ragon_airgapped::user_config_file(),
        forge_url: None,
        phone_admin: overlay_name(&environment.home).map(|_| environment.home.join(".local/bin/ragon-admin")),
        monitor: Some(environment.home.join(".local/bin/ragon-node-monitor")),
        #[cfg(target_os = "linux")]
        monitor_store: Some(environment.home.join(ragon_node_monitor::store::DB_PATH)),
        #[cfg(not(target_os = "linux"))]
        monitor_store: None,
        accounts_url: std::env::var("RAGON_ACCOUNTS_URL").ok(),
    };
    let server = match Server::new(config.clone()) {
        Ok(server) => server,
        Err(err) => {
            eprintln!("Could not prepare {}: {err}", state.display());
            return 1;
        }
    };
    crate::admin::runtime::install(&server, &environment.home);
    let listeners = match bind(port, lan).await {
        Ok(listeners) => listeners,
        Err(err) => {
            eprintln!("Could not listen on port {port}: {err}");
            return 1;
        }
    };
    // The public listener binds before anything reports readiness: an occupied port fails startup.
    let public_bound = match (&public, public_tls) {
        (Some(options), Some(public_tls)) => match bind_public_deny(options, public_tls) {
            Ok(bound) => Some(bound),
            Err(err) => {
                eprintln!("Could not listen on public port {}: {err}", options.port);
                return 1;
            }
        },
        _ => None,
    };
    let tls = match crate::tls::load(&environment.home.join(crate::tls::TLS_DIR)) {
        Ok(tls) => tls,
        Err(err) => {
            eprintln!("The node's certificate could not be read ({err}); serving plain HTTP only.");
            None
        }
    };
    let urls: Vec<String> = std::iter::once(format!("http://127.0.0.1:{port}/"))
        .chain(config.lan_names.iter().map(|name| format!("http://{name}:{port}/")))
        .collect();
    let https_urls = if tls.is_some() { https_urls(port, lan) } else { Vec::new() };
    let _ = auth::write_private(
        &server_file(&state),
        &json!({ "pid": std::process::id(), "port": port, "lan": lan, "urls": urls, "https_urls": https_urls, "public_port": public.as_ref().map(|options| options.port) }).to_string(),
    );
    eprintln!("Ragon web server on {}", urls.join(", "));
    if !https_urls.is_empty() {
        eprintln!("HTTPS with the node's certificate on {}", https_urls.join(", "));
    }
    #[cfg(target_os = "linux")]
    let scheduler = {
        let model_host = environment.child_env.iter()
            .find(|(name, _)| name == "DREAMFERENCE_VLLM_HOST")
            .map(|(_, value)| value.clone());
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
            runner_gate,
        )
    };
    // One stop signal for the UI listeners and the public one.
    let (stop_tx, mut stop_ui) = tokio::sync::watch::channel(false);
    let mut stop_public = stop_tx.subscribe();
    tokio::spawn(async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    });
    let public_task = match (public, public_bound) {
        (Some(options), Some((listener, router))) => {
            eprintln!("Public listener on 127.0.0.1:{} for {}", options.port, options.name);
            Some(tokio::spawn(async move {
                let stopped = async move {
                    let _ = stop_public.wait_for(|stop| *stop).await;
                };
                if let Err(err) = serve_public(listener, router, stopped).await {
                    eprintln!("The public listener stopped: {err}");
                }
                if let Some(hold) = drain_hold {
                    let _ = hold.await;
                }
            }))
        }
        _ => None,
    };
    let ui_stop = async move {
        let _ = stop_ui.wait_for(|stop| *stop).await;
    };
    let result = server::serve_with(server, listeners, tls, ui_stop).await;
    finish_public(public_task, PUBLIC_STOP_DEADLINE).await;
    #[cfg(target_os = "linux")]
    scheduler.stop().await;
    remove_server_file_if_ours(&state, std::process::id());
    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// How long the public listener gets to drain its connections after the stop signal: the
/// connection grace plus the drain's own one-second margin, and a little more.
const PUBLIC_STOP_DEADLINE: Duration = Duration::from_secs(8);

/// Waits for the public task (already told to stop) to drain, aborting it only past `deadline`.
async fn finish_public(task: Option<tokio::task::JoinHandle<()>>, deadline: Duration) {
    let Some(mut task) = task else { return };
    if tokio::time::timeout(deadline, &mut task).await.is_err() {
        task.abort();
    }
}

#[cfg(target_os = "linux")]
struct GatedScheduler {
    stop_tx: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<Option<ragon_automations_sched::serve::Handle>>,
}

#[cfg(target_os = "linux")]
impl GatedScheduler {
    async fn stop(self) {
        let _ = self.stop_tx.send(true);
        if let Ok(Some(handle)) = self.task.await {
            handle.stop();
        }
    }
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
fn spawn_gated_scheduler(
    prepared: ragon_automations_sched::serve::PreparedScheduler,
    ragon: PathBuf,
    model_host: Option<String>,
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
                return Some(prepared.start_with_runner_path(runner, model_host));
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

fn start(args: &[String], environment: &Environment) -> i32 {
    start_with(args, environment, &install_and_restart, START_READY_DEADLINE)
}

type Install<'a> = &'a dyn Fn(&Environment, bool, u16, Option<&PublicOptions>) -> Result<(), String>;

fn start_with(args: &[String], environment: &Environment, install: Install<'_>, ready_within: Duration) -> i32 {
    let lan = args.iter().any(|arg| arg == "--lan");
    let port = match flag_value(args, "--port").map(str::parse::<u16>) {
        None => DEFAULT_PORT,
        Some(Ok(port)) => port,
        Some(Err(_)) => {
            eprintln!("--port takes a port number");
            return 2;
        }
    };
    if lan && !advertised_web(&environment.home) {
        eprintln!("--lan serves the web UI to the network, which only an advertised node does: run `ragon-admin node enable` first.");
        return 1;
    }
    let public = match parse_public_options(args, port) {
        Ok(public) => public,
        Err(err) => {
            eprintln!("{err}");
            return 2;
        }
    };
    if public.is_some() {
        // Fail before the unit is written: a public name with no usable certificate never starts.
        if let Err(err) = load_public_tls(&environment.home.join(PUBLIC_DIR)) {
            eprintln!("The public certificate is not usable ({err}); nothing was started.");
            return 1;
        }
    }
    let state = environment.state_dir();
    let previous = server_file_pid(&state);
    if let Err(err) = install(environment, lan, port, public.as_ref()) {
        eprintln!("{err}");
        return 1;
    }
    // The service manager accepting the job is not the server listening: wait for this child's own
    // server file (a new pid, the public port bound when asked) and a healthy answer.
    if let Err(err) = wait_ready(&state, port, public.as_ref().map(|options| options.port), previous, ready_within) {
        eprintln!("{err}");
        return 1;
    }
    println!(
        "Ragon web server started on http://127.0.0.1:{port}/{}. Sign this machine in with `ragon web open`.",
        if lan { ", and on the LAN" } else { "" }
    );
    if let Some(public) = &public {
        println!("The public listener is on 127.0.0.1:{} for {} (loopback only; the relay route reaches it).", public.port, public.name);
    }
    0
}

/// How long `ragon web start` waits for the new server before it reports a failure.
const START_READY_DEADLINE: Duration = Duration::from_secs(20);

/// The pid in `server.json`, when there is one.
fn server_file_pid(state: &Path) -> Option<u64> {
    std::fs::read_to_string(server_file(state))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("pid")?.as_u64())
}

/// Waits until the server this start launched is serving: `server.json` written by a pid other than
/// the `previous` one, on `port` and (when asked) the public port, the owner-token health probe
/// answering from that same pid, and the public port accepting a connection. Fails closed on the
/// deadline.
fn wait_ready(state: &Path, port: u16, public_port: Option<u16>, previous: Option<u64>, deadline: Duration) -> Result<(), String> {
    let started = std::time::Instant::now();
    loop {
        let file = std::fs::read_to_string(server_file(state)).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        if let Some(file) = file {
            let pid = file.get("pid").and_then(Value::as_u64);
            let listens = file.get("port").and_then(Value::as_u64) == Some(u64::from(port))
                && file.get("public_port").and_then(Value::as_u64) == public_port.map(u64::from);
            let healthy = pid.is_some()
                && pid != previous
                && listens
                && probe(state, port).is_some_and(|health| health.get("pid").and_then(Value::as_u64) == pid);
            let public_up = public_port.is_none_or(|public| {
                TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], public)), Duration::from_secs(2)).is_ok()
            });
            if healthy && public_up {
                return Ok(());
            }
        }
        if started.elapsed() >= deadline {
            return Err(format!(
                "The Ragon web server did not become ready within {} s{}; it was not started (see its log).",
                deadline.as_secs().max(1),
                if public_port.is_some() { " (the public listener may have failed to bind)" } else { "" }
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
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

/// A one-time sign-in link to the running server, or the reason there is none.
fn login_url(state: &Path) -> Result<String, String> {
    let port = running_port(state);
    if probe(state, port).is_none() {
        return Err("The Ragon web server is not running: start it with `ragon web start`.".to_string());
    }
    let code = auth::issue_login_code(state).map_err(|err| format!("Could not write a sign-in code: {err}"))?;
    Ok(format!("http://127.0.0.1:{port}/login?code={code}"))
}

/// `ragon web open --print-url`: the link alone on stdout, for a program that loads it itself (the
/// desktop app's Ask window). The code is written by the caller's own process, as for `open`.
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

fn open(state: &Path, no_browser: bool) -> i32 {
    let url = match login_url(state) {
        Ok(url) => url,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };
    if no_browser || !open_browser(&url) {
        println!("Open this link once, within two minutes: {url}");
    } else {
        println!("Opened Ragon in your browser.");
    }
    0
}

fn pair(state: &Path) -> i32 {
    let code = match auth::issue_pairing_code(state) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Could not write a pairing code: {err}");
            return 1;
        }
    };
    let mut urls: Vec<String> = std::fs::read_to_string(server_file(state))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("urls").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .filter(|url| !url.contains("127.0.0.1"))
        .map(|url| format!("{url}pair"))
        .collect();
    // The address a phone most likely reaches first (qr.rs), and its code in the terminal.
    urls.sort_by_key(|url| qr::reachability(url_host(url).unwrap_or_default()));
    println!("Pairing code: {} {}", &code[..4], &code[4..]);
    println!("It works once, for ten minutes.");
    if urls.is_empty() {
        println!("This server is on loopback only, so no other device can reach it; on an advertised node, `ragon web start --lan` serves the LAN.");
        return 0;
    }
    println!("On the other device, open {} and type the code.", urls.join(" or "));
    if crate::sync_store::enabled(state.parent().unwrap_or(state)) {
        println!("For another computer's sync agent, run `ragon sync enable` there and type the code.");
    }
    if std::io::stdout().is_terminal()
        && let Some(drawn) = qr::terminal(&format!("{}?code={code}", urls[0]))
    {
        println!("Or scan this with it ({}):\n{drawn}", url_host(&urls[0]).unwrap_or_default());
    }
    0
}

/// The host of an `http://host:port/…` link, without brackets.
fn url_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"))?;
    let authority = rest.split('/').next()?;
    let host = authority.rsplit_once(':').map_or(authority, |(host, _)| host);
    Some(host.trim_start_matches('[').trim_end_matches(']'))
}

async fn ask_command(args: &[String], state: &Path) -> i32 {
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
        println!("No paired devices. Pair one with `ragon web pair`.");
        return 0;
    }
    for device in devices {
        let kind = if device.kind == auth::DeviceKind::Sync { "sync agent, " } else { "" };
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

    #[test]
    fn the_public_options_reach_every_service_definition_and_the_checker() {
        let public = PublicOptions { name: "chat.example.org".to_string(), port: 4000 };
        let unit = unit_text_with(Path::new("/x/ragon"), false, DEFAULT_PORT, Some(&public));
        assert!(unit.contains("ExecStart=/x/ragon web serve --public chat.example.org --public-port 4000\n"), "{unit}");
        assert_eq!(unit_text_with(Path::new("/x/ragon"), true, 3102, None), unit_text_on(Path::new("/x/ragon"), true, 3102));
        let plist = launchd_plist_with(Path::new("/x/ragon"), true, DEFAULT_PORT, Some(&public), Path::new("/x/log"));
        assert!(plist.contains("<string>--lan</string>\n        <string>--public</string>\n        <string>chat.example.org</string>\n        <string>--public-port</string>\n        <string>4000</string>"), "{plist}");
        let words = |text: &[&str]| text.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(unexpected_argument(&words(&["serve", "--public", "a.example.org", "--public-port", "4000"])), None);
        assert_eq!(unexpected_argument(&words(&["start", "--public"])).is_some(), true);
        assert!(unexpected_argument(&words(&["stop", "--public", "a.example.org"])).is_some());
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-web-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_public_files(home: &Path, secret_mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        let dir = home.join(PUBLIC_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["chat.example.org".to_string()]).unwrap().self_signed(&key).unwrap();
        for (name, text) in [(crate::public::CHAIN_FILE, cert.pem()), (crate::public::KEY_FILE, key.serialize_pem()), (crate::public::SECRET_FILE, "tag-value".to_string())] {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            let mode = if name == crate::public::CHAIN_FILE { 0o644 } else { secret_mode };
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    #[cfg(unix)]
    fn free_port() -> u16 {
        std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
    }

    /// The user-facing `start` with its service manager replaced by a thread that runs the real
    /// `serve` path: the manager accepts the job either way, only the server's own bind decides.
    #[cfg(unix)]
    fn start_with_stand_in_manager(public_port: u16) -> (i32, Option<std::thread::JoinHandle<i32>>, tokio::sync::oneshot::Sender<()>) {
        let home = scratch(&format!("start-public-{public_port}"));
        write_public_files(&home, 0o600);
        let environment = Environment { codex_home: home.join(".ragon"), home, ragon: PathBuf::from("/nonexistent/ragon"), child_env: Vec::new() };
        let port = free_port();
        let words: Vec<String> = ["--port", &port.to_string(), "--public", "chat.example.org", "--public-port", &public_port.to_string()]
            .iter()
            .map(|w| w.to_string())
            .collect();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let stopped = std::sync::Mutex::new(Some(stopped));
        let child = std::sync::Mutex::new(None);
        let serve_args = words.clone();
        let install: &dyn Fn(&Environment, bool, u16, Option<&PublicOptions>) -> Result<(), String> = &|environment, _lan, _port, _public| {
            let environment = environment.clone();
            let args = serve_args.clone();
            let stopped = stopped.lock().unwrap().take().unwrap();
            *child.lock().unwrap() = Some(std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
                let gate = RunnerGate::for_ragon_path(environment.ragon.clone());
                runtime.block_on(run_serve_until(&args, environment, gate, async move {
                    let _ = stopped.await;
                }, None))
            }));
            Ok(())
        };
        let code = start_with(&words, &environment, install, Duration::from_secs(4));
        let handle = child.lock().unwrap().take();
        (code, handle, stop)
    }

    #[cfg(unix)]
    #[test]
    fn start_fails_when_the_public_port_is_taken_and_succeeds_when_it_is_free() {
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let (code, child, _stop) = start_with_stand_in_manager(taken.local_addr().unwrap().port());
        assert_eq!(code, 1, "the server could not bind the public port: start must not report a working listener");
        assert_eq!(child.unwrap().join().unwrap(), 1, "the child itself failed");
        drop(taken);
        let (code, child, stop) = start_with_stand_in_manager(free_port());
        assert_eq!(code, 0, "a free port starts");
        let _ = stop.send(());
        assert_eq!(child.unwrap().join().unwrap(), 0);
    }

    #[tokio::test]
    async fn the_public_task_is_awaited_to_drain_and_aborted_only_past_the_deadline() {
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let draining = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        finish_public(Some(draining), Duration::from_secs(5)).await;
        assert!(done.load(std::sync::atomic::Ordering::SeqCst), "the drain finished before shutdown returned");
        let stuck = tokio::spawn(std::future::pending::<()>());
        let started = std::time::Instant::now();
        finish_public(Some(stuck), Duration::from_millis(200)).await;
        assert!(started.elapsed() < Duration::from_secs(3), "a stuck task is aborted at the deadline");
        finish_public(None, Duration::from_millis(1)).await;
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
        assert_eq!(overlay_name(&home), None);
        let file = home.join(".config/dreamference/remote/remote.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let name = "ragon-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        std::fs::write(&file, format!(r#"{{"overlay_name": "{name}"}}"#)).unwrap();
        assert_eq!(overlay_name(&home), None, "not yet a peer");
        std::fs::write(&file, format!(r#"{{"overlay_name": "{name}", "node_peer": true}}"#)).unwrap();
        assert_eq!(overlay_name(&home).as_deref(), Some(name));
        std::fs::write(&file, r#"{"overlay_name": "evil.example.org", "node_peer": true}"#).unwrap();
        assert_eq!(overlay_name(&home), None, "only the node's own shape");
        std::fs::write(&file, r#"{"overlay_name": "ragon-x.y/z", "node_peer": true}"#).unwrap();
        assert_eq!(overlay_name(&home), None);
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(overlay_name(&home), None);
    }

    #[test]
    fn a_peer_enrolled_under_an_earlier_prefix_still_answers_to_its_name() {
        let home = scratch("overlay-earlier");
        let file = home.join(".config/dreamference/remote/remote.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let name = "old-00000000-0000-4000-8000-000000000000.netbird.selfhosted";
        std::fs::write(&file, format!(r#"{{"overlay_name": "{name}", "node_peer": true}}"#)).unwrap();
        assert_eq!(overlay_name(&home), None, "no node id yet");
        std::fs::write(home.join(".config/dreamference/node-id"), "11111111-1111-4111-8111-111111111111\n").unwrap();
        assert_eq!(overlay_name(&home), None, "another node's id");
        std::fs::write(home.join(".config/dreamference/node-id"), "00000000-0000-4000-8000-000000000000\n").unwrap();
        assert_eq!(overlay_name(&home).as_deref(), Some(name));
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

    #[test]
    fn the_lan_names_leave_out_loopback_and_the_unspecified_address() {
        for name in lan_names() {
            if let Ok(ip) = name.parse::<std::net::Ipv4Addr>() {
                assert!(!ip.is_loopback() && !ip.is_unspecified(), "{name}");
            }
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
        let urls = serde_json::from_str::<Value>(&text).unwrap()["urls"].clone();
        assert_eq!(urls, json!(["http://127.0.0.1:0/"]), "{text}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn serve_keeps_management_available_and_retains_due_runs_until_runner_is_executable() {
        check_deferred_runner_repair("deferred-runner-repair", None).await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires a packaged runner and a Linux systemd user manager"]
    async fn the_packaged_runner_completes_the_retained_occurrence_from_a_native_path() {
        let runner = std::env::var_os("RAGON_AUTOMATIONS_RUNNER_TEST_BIN")
            .expect("set RAGON_AUTOMATIONS_RUNNER_TEST_BIN to the packaged runner");
        check_deferred_runner_repair("packaged-runner-repair", Some(Path::new(&runner))).await;
    }

    #[cfg(target_os = "linux")]
    async fn check_deferred_runner_repair(scratch_tag: &str, packaged_runner: Option<&Path>) {
        use std::ffi::OsStr;
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let home = scratch(scratch_tag);
        let codex_home = home.join(".ragon");
        let bin_dir = home.join(OsStr::from_bytes(b"bin-\xff"));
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
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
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

        let port = {
            let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap().port()
        };
        let environment = Environment {
            codex_home: codex_home.clone(),
            home: home.clone(),
            ragon: ragon.clone(),
            child_env: vec![(
                "DREAMFERENCE_VLLM_HOST".to_string(),
                format!("http://127.0.0.1:{model_port}"),
            )],
        };
        let file = server_file(&environment.state_dir());
        let args = ["serve".to_string(), "--port".to_string(), port.to_string()];
        let serve_task = tokio::spawn(async move {
            run_cli_with_runner_gate(&args, environment, gate).await
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !file.exists() || attempts.load(Ordering::SeqCst) < 2 {
            assert!(tokio::time::Instant::now() < deadline, "web server or repair retry timed out");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Management is available while the due run still has no admission record.
        // Sign in with a one-time local login code so session-authenticated routes (`/healthz` and
        // `/api/automations`) can be queried while repair is still gated.
        let login_code = auth::issue_login_code(&codex_home.join("web")).unwrap();
        let login_req = format!(
            "GET /login?code={login_code} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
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
}
