//! `ragon sync …` (specs/DREAMFERENCE_RAGON_SYNC.md §11):
//!
//! - `enable [--code N] [--name NAME] [--port N]`: on the node, turns the hub on in `ragon web` and
//!   starts this machine's own agent; on another device, pairs with the node's hub using a code
//!   from `ragon web pair` there, and starts the agent. The agent runs as the user unit
//!   `ragon-sync.service` on Linux.
//! - `status [--json]`: the hub (on the node) and the agent: devices, last cycle, what is waiting.
//! - `disable`: stops the agent and, on the node, turns the hub off; keeps every file.
//! - `forget`: on the node, deletes the hub's store; on a device, its pairing and its state.
//! - `exclude <folder>`: threads that ran there never leave this device (`[sync] exclude`).
//! - `agent [--once]`: the agent in the foreground; what the unit runs.
//! - `handover`: Phase 3, not built.
//!
//! Nothing here runs, listens or writes before `enable`: a device that never ran it has no unit, no
//! `~/.ragon/sync/` and a hub whose routes answer 404.

use std::fs::OpenOptions;
use std::io::IsTerminal;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use ragon_web_server::auth;
use ragon_web_server::sync_store;
use serde_json::Value;
use serde_json::json;

use crate::agent;
use crate::agent::Agent;
use crate::client;
use crate::client::{HubClient, HubEndpoint};
use crate::config;
use crate::config::DeviceFile;
use crate::config::Settings;

pub const UNIT_NAME: &str = "ragon-sync.service";
/// The one unit of the account is for `~/.ragon`; another folder neither writes nor stops it.
const FOREIGN_HOME: &str = "CODEX_HOME names another folder than your own .ragon";

const USAGE: &str = "Usage: ragon sync enable [--code N] [--name NAME] [--port N] | status [--json] | disable | forget | exclude <folder> | agent [--once] | handover <thread>";

/// Finds the paired node's authenticated web endpoint without asking its model server.
pub type Resolver = Arc<dyn Fn(u16) -> Result<HubEndpoint, String> + Send + Sync>;

/// What the launcher tells `ragon sync`.
#[derive(Clone)]
pub struct Environment {
    /// `ragon`'s home folder (`~/.ragon`).
    pub codex_home: PathBuf,
    /// The user's home folder: the user unit lives under it.
    pub home: PathBuf,
    /// The `ragon` binary: the unit runs it, and the agent runs Codex's `delete` and `archive` with it.
    pub ragon: PathBuf,
    /// Whether this machine is a node: its hub is its own `ragon web`.
    pub is_node: bool,
    pub resolve_node: Resolver,
}

impl Environment {
    fn web_state(&self) -> PathBuf {
        auth::state_dir(&self.codex_home)
    }
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|arg| arg == flag).and_then(|index| args.get(index + 1)).map(String::as_str)
}

/// The argument `ragon sync <args>` does not take, if any: an unknown flag, a stray word, or a flag
/// missing its value. Checked before any command acts (`forget` deletes the hub's store).
fn unexpected_argument(args: &[String]) -> Option<String> {
    let (command, rest) = args.split_first()?;
    let (switches, valued): (&[&str], &[&str]) = match command.as_str() {
        "enable" => (&["--no-unit"], &["--code", "--name", "--port"]),
        "status" => (&["--json"], &[]),
        "agent" => (&["--once"], &[]),
        "disable" | "forget" => (&[], &[]),
        "exclude" => return (rest.len() != 1).then(|| "Usage: ragon sync exclude <folder>".to_string()),
        _ => return None,
    };
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        if valued.contains(&word.as_str()) {
            if words.next().is_none() {
                return Some(format!("`ragon sync {command} {word}` needs a value"));
            }
        } else if !switches.contains(&word.as_str()) {
            return Some(format!("`ragon sync {command}` takes no `{word}`"));
        }
    }
    None
}

pub async fn run_cli(args: &[String], environment: Environment) -> i32 {
    if let Some(problem) = unexpected_argument(args) {
        eprintln!("{problem}\n{USAGE}");
        return 2;
    }
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.first().copied() {
        Some("enable") => enable(&args[1..], &environment).await,
        Some("status") => status(&environment, words.contains(&"--json")),
        Some("disable") => disable(&environment),
        Some("forget") => forget(&environment).await,
        Some("exclude") => match words.get(1) {
            Some(folder) => exclude(folder),
            None => {
                eprintln!("Usage: ragon sync exclude <folder>");
                2
            }
        },
        Some("agent") => run_agent(&environment, words.contains(&"--once")).await,
        Some("handover") => {
            eprintln!("Continuing a thread on another device is not built yet (specs/DREAMFERENCE_RAGON_SYNC.md §6.4, Phase 3).");
            2
        }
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

/// This computer's name, for the hub's list of devices.
fn host_name() -> String {
    let from_file = std::fs::read_to_string("/etc/hostname").ok().map(|name| name.trim().to_string()).filter(|name| !name.is_empty());
    from_file
        .or_else(|| {
            ragon_safegit::programs::start("hostname")
                .output()
                .ok()
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| "this computer".to_string())
}

/// The host part of a URL the node tiers gave (`http://host:8000/v1`), or the host itself.
pub fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let authority = rest.split('/').next().unwrap_or(rest);
    if let Some(stripped) = authority.strip_prefix('[') {
        return stripped.split(']').next().unwrap_or(stripped).to_string();
    }
    authority.rsplit_once(':').map_or(authority, |(host, _)| host).to_string()
}

async fn resolve_remote(port: u16, environment: &Environment) -> Result<HubEndpoint, String> {
    let resolve = environment.resolve_node.clone();
    tokio::task::spawn_blocking(move || resolve(port)).await.map_err(|err| err.to_string())?
}

async fn resolve_hub(device: &DeviceFile, environment: &Environment) -> Result<HubClient, String> {
    let endpoint = if device.local {
        HubEndpoint::loopback(device.port)
    } else {
        resolve_remote(device.port, environment).await?
    };
    HubClient::with_endpoint(&endpoint, &device.secret).and_then(|hub| hub.bound_to(&environment.codex_home, device))
}

fn unit_path(home: &Path) -> PathBuf {
    home.join(".config/systemd/user").join(UNIT_NAME)
}

/// The user unit: the agent in the foreground, bounded in memory because it runs beside a resident
/// model server on the node (AGENTS.md, host safety).
pub fn unit_text(ragon: &Path) -> String {
    format!(
        "# Written by `ragon sync enable`; `ragon sync disable` stops and removes it.\n\
         [Unit]\n\
         Description=Ragon sync agent (ragon sync)\n\
         \n\
         [Service]\n\
         SyslogIdentifier=ragon-sync\n\
         EnvironmentFile=-%h/.config/dreamference/log.env\n\
         LogExtraFields=RAGON_COMPONENT=sync\n\
         LogRateLimitIntervalSec=30s\n\
         LogRateLimitBurst=20000\n\
         ExecStart={} sync agent\n\
         Restart=on-failure\n\
         SuccessExitStatus=3\n\
         RestartSec=5\n\
         MemoryMax=256M\n\
         Nice=10\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        ragon.display()
    )
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    let status = ragon_safegit::programs::start("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .map_err(|err| format!("could not run systemctl: {err}"))?;
    if status.success() { Ok(()) } else { Err(format!("systemctl --user {} failed ({status})", args.join(" "))) }
}

fn start_unit(environment: &Environment) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        println!("Run the agent with `ragon sync agent` (it is not installed as a service on this system yet).");
        return Ok(());
    }
    let unit = unit_path(&environment.home);
    unit.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&unit, unit_text(&environment.ragon)))
        .map_err(|err| format!("could not write {}: {err}", unit.display()))?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--now", UNIT_NAME])?;
    systemctl(&["restart", UNIT_NAME])
}

fn read_code() -> Option<String> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    print!("Pairing code (from `ragon web pair` on the node): ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).ok()?;
    Some(line.trim().replace(' ', "")).filter(|code| !code.is_empty())
}

async fn enable(args: &[String], environment: &Environment) -> i32 {
    let no_unit = args.iter().any(|arg| arg == "--no-unit");
    let web_state = environment.web_state();
    let port = match flag_value(args, "--port").map(str::parse::<u16>) {
        None => ragon_web_server::cli::running_port(&web_state),
        Some(Ok(port)) => port,
        Some(Err(_)) => {
            eprintln!("--port takes a port number");
            return 2;
        }
    };
    if Settings::load().replicate {
        println!("[sync] replicate is not built yet (Phase 4): other devices' threads are read from the node, not copied here.");
    }
    let codex_home = &environment.codex_home;
    if environment.is_node {
        if let Err(err) = sync_store::set_enabled(codex_home, true) {
            eprintln!("Could not turn the hub on: {err}");
            return 1;
        }
        if DeviceFile::load(codex_home).is_none() {
            let name = format!("{} (node)", host_name());
            let paired = auth::add_device_of(&web_state, &name, auth::DeviceKind::Sync).and_then(|(device, secret)| {
                DeviceFile { device, name: auth::clean_device_name(&name), secret, port, local: true }.save(codex_home)
            });
            if let Err(err) = paired {
                eprintln!("Could not pair this machine's own agent: {err}");
                return 1;
            }
        }
        println!("The sync hub is on in this node's `ragon web`.");
        match ragon_web_server::cli::probe(&web_state, port) {
            Some(health) if health.get("lan").and_then(Value::as_bool) == Some(true) => {
                println!("Pair another computer: run `ragon web pair` here, then `ragon sync enable` there and type the code.");
            }
            Some(_) => println!("`ragon web` answers on loopback only; for other devices, `ragon web start --lan` (an advertised node)."),
            None => println!("`ragon web` is not running: start it with `ragon web start --lan`."),
        }
    } else {
        match DeviceFile::load(codex_home) {
            Some(device) => println!("This device is already paired with the hub as {} ({}).", device.name, device.device),
            None => {
                let endpoint = match resolve_remote(port, environment).await {
                    Ok(endpoint) => endpoint,
                    Err(err) => {
                        eprintln!("Could not find your node: {err}");
                        return 1;
                    }
                };
                let Some(code) = flag_value(args, "--code").map(|code| code.replace(' ', "")).or_else(read_code) else {
                    eprintln!("Give the pairing code from `ragon web pair` on the node: ragon sync enable --code <8 digits>");
                    return 2;
                };
                let name = flag_value(args, "--name").map(str::to_string).unwrap_or_else(host_name);
                let (id, secret) = match client::pair_with(&endpoint, &code, &name).await {
                    Ok(paired) => paired,
                    Err(err) => {
                        eprintln!("Could not pair with the hub: {err}");
                        return 1;
                    }
                };
                let device = DeviceFile { device: id, name: auth::clean_device_name(&name), secret, port, local: false };
                if let Err(err) = device.save(codex_home) {
                    eprintln!("Could not keep the pairing: {err}");
                    return 1;
                }
                println!("Paired with the hub on {} as {} ({}).", endpoint.base(), device.name, device.device);
            }
        }
    }
    if cfg!(target_os = "linux") && !no_unit && !ragon_web_server::is_owner_home(codex_home, &environment.home) {
        println!("No service was installed: {FOREIGN_HOME}. Run `ragon sync agent` to sync this folder.");
        return 0;
    }
    if no_unit {
        println!("Start the agent with `ragon sync agent`.");
        return 0;
    }
    match start_unit(environment) {
        Ok(()) => {
            println!("The sync agent is running ({UNIT_NAME}); `ragon sync status` shows what it does.");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn ago(seconds: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    ragon_web_server::devices::ago(seconds, now)
}

fn status(environment: &Environment, as_json: bool) -> i32 {
    let codex_home = &environment.codex_home;
    let hub = sync_store::hub_dir(codex_home).join("hub.json").exists().then(|| {
        // Read, never opened: opening repairs files, which only the running `ragon web` may do.
        let (threads, bytes) = sync_store::summary(codex_home);
        let agents = auth::load_devices(&environment.web_state()).iter().filter(|device| device.kind == auth::DeviceKind::Sync).count();
        json!({ "enabled": sync_store::enabled(codex_home), "threads": threads, "bytes": bytes, "devices": agents })
    });
    let device = DeviceFile::load(codex_home);
    let last: Option<Value> = std::fs::read_to_string(agent::status_path(codex_home)).ok().and_then(|text| serde_json::from_str(&text).ok());
    let unit = cfg!(target_os = "linux")
        && ragon_safegit::programs::start("systemctl")
            .args(["--user", "is-active", "--quiet", UNIT_NAME])
            .status()
            .is_ok_and(|status| status.success());
    if as_json {
        let summary = json!({
            "hub": hub,
            "device": device.as_ref().map(|d| json!({ "device": d.device, "name": d.name, "local": d.local, "port": d.port })),
            "agent": { "running": unit, "last": last },
        });
        println!("{summary}");
        return 0;
    }
    if hub.is_none() && device.is_none() {
        println!("Sync is off on this device. `ragon sync enable` turns it on (on the node first).");
        return 3;
    }
    if let Some(hub) = &hub {
        if hub["enabled"] == Value::Bool(true) {
            println!(
                "Hub: on, {} thread(s), {} bytes, {} sync agent(s) paired.",
                hub["threads"].as_u64().unwrap_or(0),
                hub["bytes"].as_u64().unwrap_or(0),
                hub["devices"].as_u64().unwrap_or(0)
            );
        } else {
            println!("Hub: off (its store is kept; `ragon sync enable` turns it on, `ragon sync forget` deletes it).");
        }
    }
    if let Some(device) = &device {
        println!("Agent: this device is {} ({}), {}.", device.name, device.device, if unit { "running" } else { "not running" });
        if let Some(last) = &last {
            println!(
                "Last cycle {}: {} thread(s) published, {} rollout(s) waiting, hub {}.",
                ago(last["at"].as_u64().unwrap_or(0)),
                last["published"].as_u64().unwrap_or(0),
                last["pending"].as_u64().unwrap_or(0),
                last["hub"].as_str().unwrap_or("unknown")
            );
            for conflict in last["conflicts"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                println!("  {conflict}");
            }
            for error in last["errors"].as_array().cloned().unwrap_or_default() {
                println!("  {}", error.as_str().unwrap_or_default());
            }
        }
    }
    0
}

fn disable(environment: &Environment) -> i32 {
    let mut code = 0;
    let unit = unit_path(&environment.home);
    // Ownership first: the owner's `enable` may write the unit while this command runs.
    if !ragon_web_server::is_owner_home(&environment.codex_home, &environment.home) {
        if unit.exists() {
            println!("The sync service of your own .ragon is left alone: {FOREIGN_HOME}.");
        }
    } else if unit.exists() {
        if let Err(err) = systemctl(&["disable", "--now", UNIT_NAME]) {
            eprintln!("{err}");
            code = 1;
        }
        let _ = std::fs::remove_file(&unit);
        let _ = systemctl(&["daemon-reload"]);
    }
    if sync_store::enabled(&environment.codex_home) {
        if let Err(err) = sync_store::set_enabled(&environment.codex_home, false) {
            eprintln!("Could not turn the hub off: {err}");
            code = 1;
        } else {
            println!("The sync hub is off; its store is kept (`ragon sync forget` deletes it).");
        }
    }
    // An agent started by hand has no unit to stop: it ends by itself at this mark.
    let paired = DeviceFile::load(&environment.codex_home).is_some();
    if paired && let Err(err) = config::stop_agents(&environment.codex_home) {
        eprintln!("Could not stop an agent started with `ragon sync agent`; stop it where it runs: {err}");
        return 1;
    }
    println!("The sync agent is stopped; this device's pairing and files are kept.");
    code
}

async fn forget(environment: &Environment) -> i32 {
    let code = disable(environment);
    let codex_home = &environment.codex_home;
    if sync_store::hub_dir(codex_home).exists() {
        match sync_store::forget(codex_home) {
            Ok(()) => println!("Deleted the hub's store."),
            Err(err) => {
                eprintln!("Could not delete the hub's store: {err}");
                return 1;
            }
        }
    }
    if let Some(device) = DeviceFile::load(codex_home) {
        if device.local {
            let _ = auth::revoke_device(&environment.web_state(), &device.device);
        } else {
            let removed = match resolve_hub(&device, environment).await {
                Ok(hub) => hub.forget().await.is_ok(),
                Err(_) => false,
            };
            if !removed {
                println!("The hub did not answer; revoke this device there with `ragon web revoke {}`.", device.device);
            }
        }
    }
    let dir = config::sync_dir(codex_home);
    for name in ["device.toml", "agent.json", "agent-status.json", "stopped"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    let _ = std::fs::remove_dir(&dir);
    println!("This device's sync pairing and state are gone.");
    code
}

fn exclude(folder: &str) -> i32 {
    let path = PathBuf::from(folder);
    let path = if path.is_absolute() { path } else { std::env::current_dir().map(|cwd| cwd.join(&path)).unwrap_or(path) };
    let path = path.canonicalize().unwrap_or(path);
    let Some(config) = ragon_airgapped::user_config_file() else {
        eprintln!("HOME is not set.");
        return 1;
    };
    match config::add_exclude(&config, &path) {
        Ok(true) => {
            println!("Threads that run in {} stay on this device; any already on the hub are taken off it.", path.display());
            0
        }
        Ok(false) => {
            println!("{} is already excluded.", path.display());
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// The stop request besides Ctrl-C: SIGTERM on unix, the console close event on Windows.
#[cfg(unix)]
fn terminate_signal() -> Option<tokio::signal::unix::Signal> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok()
}

#[cfg(windows)]
fn terminate_signal() -> Option<tokio::signal::windows::CtrlClose> {
    tokio::signal::windows::ctrl_close().ok()
}

#[cfg(not(any(unix, windows)))]
fn terminate_signal() -> Option<NoSignal> {
    None
}

#[cfg(not(any(unix, windows)))]
struct NoSignal;

#[cfg(not(any(unix, windows)))]
impl NoSignal {
    async fn recv(&mut self) -> Option<()> {
        None
    }
}

/// The agent's loop: a cycle a second until stopped, finding the hub again after five failures in
/// a row (the node moved, or `ragon web` restarted on another address).
async fn run_agent(environment: &Environment, once: bool) -> i32 {
    // A configuration that does not read is not "nothing excluded": wait until it is fixed.
    let settings = match Settings::load_checked() {
        Ok(settings) => settings,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };
    let mark = match config::stop_mark(&environment.codex_home) {
        Ok(mark) => mark,
        Err(err) => {
            eprintln!("The sync folder could not be read: {err}");
            return 1;
        }
    };
    let not_enabled = || {
        eprintln!("Sync is not enabled on this device: `ragon sync enable`.");
        3
    };
    if !config::device_path(&environment.codex_home).exists() {
        return not_enabled();
    }
    // Keep this file outside sync/ so forget can remove that directory without replacing the lock.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(environment.codex_home.join("sync-agent.lock"));
    let _agent_lock = match lock.and_then(|file| {
        file.try_lock()?;
        Ok(file)
    }) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
            eprintln!("Another sync agent is already running for this home.");
            return 1;
        }
        Err(err) => {
            eprintln!("Could not lock the sync agent: {err}");
            return 1;
        }
    };
    let Some(mut agent) = Agent::load(&environment.codex_home, &environment.ragon, settings) else {
        return not_enabled();
    };
    let mut hub: Option<HubClient> = None;
    // The agent as a host (live.rs), one per hub address: started when the hub is found, and
    // started again when the hub is found somewhere else.
    let mut host = tokio::task::JoinSet::new();
    let mut failures = 0u32;
    let mut terminate = terminate_signal();
    let mut pause = std::time::Duration::ZERO;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(pause) => {}
            _ = tokio::signal::ctrl_c() => return 0,
            _ = async { match terminate.as_mut() { Some(signal) => { signal.recv().await; } None => std::future::pending::<()>().await } } => return 0,
        }
        pause = agent::INTERVAL;
        if config::stopped_since(&environment.codex_home, &mark) {
            return 0;
        }
        match agent.device.is_current(&environment.codex_home) {
            Ok(true) => {}
            Ok(false) => return 0,
            Err(err) => {
                if once {
                    eprintln!("Sync pairing could not be read: {err}");
                    return 1;
                }
                host.shutdown().await;
                continue;
            }
        }
        // Mid-edit or broken, the file keeps the last settings that read.
        if let Ok(settings) = Settings::load_checked() {
            agent.settings = settings;
        }
        if hub.is_none() {
            match resolve_hub(&agent.device, environment).await {
                Ok(client) => hub = Some(client),
                Err(err) => {
                    // A deletion this device already took on does not wait for a hub (§5.4).
                    let mut report = agent.cycle_without_hub().await;
                    report.errors.insert(0, err);
                    agent.write_status("", None, &report, 0);
                    if once {
                        for error in &report.errors {
                            eprintln!("{error}");
                        }
                        return 1;
                    }
                }
            }
        }
        if let Some(client) = &hub
            && !once
            && host.is_empty()
        {
            host.spawn(crate::live::run(environment.codex_home.clone(), Arc::new(client.clone())));
        }
        if let Some(client) = &hub {
            let report = agent.cycle(client).await;
            let pending = agent.pending(&crate::scan::scan(&environment.codex_home));
            agent.write_status(client.base(), client.node(), &report, pending);
            if report.errors.iter().any(|error| error.contains("could not reach the hub")) {
                failures += 1;
                if failures >= 5 {
                    hub = None;
                    host.shutdown().await;
                    failures = 0;
                }
            } else {
                failures = 0;
            }
            if once {
                for error in &report.errors {
                    eprintln!("{error}");
                }
                return i32::from(!report.errors.is_empty());
            }
        }
        if hub.is_none() {
            pause = std::time::Duration::from_secs(30);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_refuses_an_unknown_flag_and_a_stray_word() {
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for command in ["enable", "status", "disable", "forget", "agent"] {
            assert!(unexpected_argument(&words(&[command, "--bogus-flag"])).is_some(), "{command} took an unknown flag");
            assert!(unexpected_argument(&words(&[command, "stray"])).is_some(), "{command} took a stray word");
        }
        assert!(unexpected_argument(&words(&["exclude", "/a", "/b"])).is_some());
        assert!(unexpected_argument(&words(&["exclude"])).is_some());
        assert!(unexpected_argument(&words(&["exclude", "/a"])).is_none());
        assert!(unexpected_argument(&words(&["enable", "--code", "1 2", "--name", "n", "--port", "3100", "--no-unit"])).is_none());
        assert!(unexpected_argument(&words(&["enable", "--code"])).is_some(), "a flag with no value");
        assert!(unexpected_argument(&words(&["status", "--json"])).is_none());
        assert!(unexpected_argument(&words(&["agent", "--once"])).is_none());
    }

    #[tokio::test]
    async fn on_the_node_the_hub_is_loopback_without_asking_the_tiers() {
        let device = DeviceFile { device: "ab12".to_string(), name: "node".to_string(), secret: "s".repeat(64), port: 3101, local: true };
        let environment = Environment {
            codex_home: PathBuf::from("/nonexistent"),
            home: PathBuf::from("/nonexistent"),
            ragon: PathBuf::from("/nonexistent"),
            is_node: true,
            resolve_node: Arc::new(|_| Err("no node found".to_string())),
        };
        assert_eq!(resolve_hub(&device, &environment).await.unwrap().base(), "http://127.0.0.1:3101");
    }

    #[tokio::test]
    async fn live_host_rechecks_the_pairing_before_each_poll() {
        let home = std::env::temp_dir().join(format!("sync-live-pairing-{}", ragon_web_server::auth::random_hex(8)));
        let device = DeviceFile { device: "fixture".into(), name: "node".into(), secret: "first".into(), port: 0, local: true };
        let environment = Environment {
            codex_home: home.clone(), home: home.clone(), ragon: home.join("ragon"), is_node: true,
            resolve_node: Arc::new(|_| Err("unused".into())),
        };
        device.save(&home).unwrap();
        let hub = resolve_hub(&device, &environment).await.unwrap();
        let (host, _events) = crate::live::Host::new(&home);
        // Port zero has no listener. An unchanged pairing reaches the transport check.
        let poll = || host.wait_for_commands(&hub, 0);
        assert!(poll().await.unwrap_err().contains("could not reach the hub"));
        let path = config::device_path(&home);
        std::fs::write(&path, "broken = [").unwrap();
        assert!(poll().await.unwrap_err().contains("pairing"));
        device.save(&home).unwrap();
        assert!(poll().await.unwrap_err().contains("could not reach the hub"));
        DeviceFile { secret: "second".into(), ..device.clone() }.save(&home).unwrap();
        assert!(poll().await.unwrap_err().contains("pairing"));
        std::fs::remove_file(path).unwrap();
        assert!(poll().await.unwrap_err().contains("pairing"));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn agent_rechecks_its_pairing_each_cycle() {
        for replace in [false, true] {
            let home = std::env::temp_dir().join(format!("sync-agent-pairing-{}", ragon_web_server::auth::random_hex(8)));
            let device = DeviceFile { device: "fixture".into(), name: "node".into(), secret: "first".into(), port: 0, local: true };
            device.save(&home).unwrap();
            let environment = Environment {
                codex_home: home.clone(), home: home.clone(), ragon: home.join("ragon"), is_node: true,
                resolve_node: Arc::new(|_| Err("unused".into())),
            };
            let task = tokio::spawn(async move {
                // Model the initial agent task being scheduled after the old readiness limit.
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                run_agent(&environment, false).await
            });
            // #6787 exceeded the old 5 s readiness limit on arm64. Allow the same 30 s
            // as an agent discovery retry; the pairing-cycle checks below keep their own bounds.
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                while !agent::status_path(&home).exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }).await.expect("bug #6787: sync status did not appear");
            let path = config::device_path(&home);
            std::fs::write(&path, "broken = [").unwrap();
            tokio::time::sleep(agent::INTERVAL * 2).await;
            assert!(!task.is_finished());
            device.save(&home).unwrap();
            tokio::time::sleep(agent::INTERVAL * 2).await;
            assert!(!task.is_finished());
            if replace {
                DeviceFile { secret: "second".into(), ..device }.save(&home).unwrap();
            } else {
                std::fs::remove_file(path).unwrap();
            }
            assert_eq!(tokio::time::timeout(agent::INTERVAL * 3, task).await.unwrap().unwrap(), 0);
            std::fs::remove_dir_all(home).unwrap();
        }
    }

    #[test]
    fn the_node_tiers_give_a_url_and_sync_takes_its_host() {
        assert_eq!(host_of("http://192.168.50.105:8000/v1"), "192.168.50.105");
        assert_eq!(host_of("http://gx10-1a2b.local:8000"), "gx10-1a2b.local");
        assert_eq!(host_of("http://[fd00::5]:8000/v1"), "fd00::5");
        assert_eq!(host_of("gx10.local"), "gx10.local");
    }

    #[test]
    fn the_unit_runs_the_agent_bounded() {
        let text = unit_text(Path::new("/home/u/.local/bin/ragon"));
        assert!(text.contains("ExecStart=/home/u/.local/bin/ragon sync agent\n"));
        assert!(text.contains("MemoryMax=256M\n"));
    }

    #[test]
    fn the_unit_treats_an_unpaired_exit_as_success() {
        let text = unit_text(Path::new("/example/ragon"));
        assert!(text.lines().any(|line| line == "Restart=on-failure"));
        assert!(
            text.lines().any(|line| line == "SuccessExitStatus=3"),
            "the sync agent's unpaired exit must leave the unit inactive without restarting",
        );
    }

    #[tokio::test]
    async fn enable_with_no_unit_writes_the_three_files_the_hub_and_host_read_without_installing_a_unit() {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        // Run in a child so a regression can't reach the developer's user service manager.
        const CHILD_HOME: &str = "RAGON_SYNC_ENABLE_TEST_HOME";
        let Some(home) = std::env::var_os(CHILD_HOME).map(PathBuf::from) else {
            let root = std::env::temp_dir().join(format!("ragon-sync-enable-no-unit-{}", auth::random_hex(8)));
            std::fs::create_dir(&root).unwrap();
            let scratch = Scratch(root);
            let home = scratch.0.join("home");
            std::fs::create_dir(&home).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "cli::tests::enable_with_no_unit_writes_the_three_files_the_hub_and_host_read_without_installing_a_unit",
                ])
                .env(CHILD_HOME, &home)
                .env("HOME", &home)
                .env("USERPROFILE", &home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("PATH", &scratch.0)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(result.status.success() && stdout.contains("1 passed"), "{stdout}");
            return;
        };
        let codex_home = home.join(".ragon");
        let environment = Environment {
            codex_home: codex_home.clone(),
            home: home.clone(),
            ragon: PathBuf::from("/nonexistent/ragon"),
            is_node: true,
            resolve_node: Arc::new(|_| Err("no node found".to_string())),
        };
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run_cli(&words(&["enable", "--no-unit", "--port", "3199"]), environment.clone()).await, 0);
        assert!(!unit_path(&home).exists(), "--no-unit must never install the user unit");

        let device_toml: toml::Table = toml::from_str(&std::fs::read_to_string(codex_home.join("sync/device.toml")).unwrap()).unwrap();
        let mut device_keys: Vec<&str> = device_toml.keys().map(String::as_str).collect();
        device_keys.sort_unstable();
        assert_eq!(device_keys, ["device", "local", "name", "port", "secret"]);
        let device_id = device_toml["device"].as_str().unwrap();
        let secret = device_toml["secret"].as_str().unwrap();
        let device_name = device_toml["name"].as_str().unwrap();
        assert_eq!(device_id.len(), 8);
        assert_eq!(secret.len(), 64);
        assert_eq!(device_toml["port"].as_integer(), Some(3199));
        assert_eq!(device_toml["local"].as_bool(), Some(true));

        let hub_json: Value = serde_json::from_str(&std::fs::read_to_string(codex_home.join("sync/hub/hub.json")).unwrap()).unwrap();
        let mut hub_keys: Vec<&str> = hub_json.as_object().unwrap().keys().map(String::as_str).collect();
        hub_keys.sort_unstable();
        assert_eq!(hub_keys, ["changed", "enabled"]);
        assert_eq!(hub_json["enabled"], Value::Bool(true));
        assert!(hub_json["changed"].as_u64().is_some());

        let devices_json: Value = serde_json::from_str(&std::fs::read_to_string(codex_home.join("web/devices.json")).unwrap()).unwrap();
        let records = devices_json.as_array().unwrap();
        assert_eq!(records.len(), 1);
        let mut record_keys: Vec<&str> = records[0].as_object().unwrap().keys().map(String::as_str).collect();
        record_keys.sort_unstable();
        assert_eq!(record_keys, ["created", "id", "kind", "last_used", "name", "scope", "token_sha256"]);
        assert_eq!(records[0]["id"].as_str(), Some(device_id));
        assert_eq!(records[0]["name"].as_str(), Some(device_name));
        assert!(records[0]["token_sha256"].as_str() == Some(auth::sha256_hex(secret).as_str()));
        assert_eq!(records[0]["kind"].as_str(), Some("sync"));
        assert_eq!(records[0]["scope"].as_str(), Some("control"));
        assert!(records[0]["created"].as_u64().is_some());
        assert!(records[0]["last_used"].as_u64().is_some());

        assert!(sync_store::enabled(&codex_home));
        assert!(DeviceFile::load(&codex_home).is_some_and(|device| {
            device.device == device_id && device.name == device_name && device.secret == secret && device.port == 3199 && device.local
        }));

        // Renaming a key in any of the three files breaks the reader that uses it.
        let raw_device = std::fs::read_to_string(codex_home.join("sync/device.toml")).unwrap();
        std::fs::write(codex_home.join("sync/device.toml"), raw_device.replace("\nsecret = ", "\ntoken = ")).unwrap();
        assert!(DeviceFile::load(&codex_home).is_none(), "renamed secret key in device.toml must fail to load");
        std::fs::write(codex_home.join("sync/device.toml"), &raw_device).unwrap();

        let raw_hub = std::fs::read_to_string(codex_home.join("sync/hub/hub.json")).unwrap();
        std::fs::write(codex_home.join("sync/hub/hub.json"), raw_hub.replace("\"enabled\"", "\"on\"")).unwrap();
        assert!(!sync_store::enabled(&codex_home), "renamed enabled key in hub.json must turn the hub off");
        std::fs::write(codex_home.join("sync/hub/hub.json"), &raw_hub).unwrap();

        let raw_devices = std::fs::read_to_string(codex_home.join("web/devices.json")).unwrap();
        std::fs::write(codex_home.join("web/devices.json"), raw_devices.replace("\"token_sha256\"", "\"secret_sha256\"")).unwrap();
        assert!(auth::load_devices(&environment.web_state()).is_empty(), "renamed token_sha256 key in devices.json must fail to load");
    }
}
