//! `ragon signal …` (specs/DREAMFERENCE_RAGON_SIGNAL.md §6): the one command surface.
//!
//! The launcher routes `ragon signal …` here, and the small `ragon-signal` binary (`main.rs`) calls the
//! same function: one set of commands, two ways in.
//!
//! As the user (`ragon signal …`); every command takes `--name NAME`, the bridge instance (§18):
//! - `setup [--name N] [--number +… [--voice]] [--port N] [--dry-run]`: install, link to the
//!   owner's account (the default, §4.2) or register a dedicated number (§4.1), pair with the
//!   user's own `ragon web`, start. The first instance is `default`; a further one needs `--name`
//! - `setup --refresh [--dry-run]`: after `ragon update`, install the new bridge binary and the
//!   pinned runtime, and refresh and restart every instance
//! - `status`: what the running bridge reports (`/run/ragon-signal/status.json`); with
//!   several instances and no `--name`, one line each
//! - `start`, `stop`: the system unit
//! - `trust`: accept the owner's new safety number after comparing it (§5.3)
//! - `remove [--dry-run]`: undo setup; the Ask threads stay
//! - `unit`: print the unit file
//!
//! With more than one instance, `start`, `stop`, `trust` and `remove` need `--name`. `setup`,
//! `trust` and `remove` of an instance are for the Linux user it serves (§18.3).
//! - `verify-signal-cli --file TARBALL --signature ASC`: setup's check of the downloaded signal-cli
//!   against its maintainer's OpenPGP signature (`release_signature.rs`); run by setup as the user,
//!   through the bridge binary it is about to install
//!
//! As the bridge's own account, only through the `ragon-signal` binary in /usr/local/lib/ragon
//! (setup runs these through `sudo -u ragon-signal`; `ragon signal` refuses them):
//! - `serve --state DIR [--runtime DIR]`: the daemon, what the unit runs
//! - `init --state DIR --account +… --node NAME --port N --signal-cli PATH --version V [--env K=V]… [--vision]
//!   [--instance NAME --user USER]`
//! - `retool --state DIR --signal-cli PATH --version V [--env K=V]…`: `setup --refresh`'s update of
//!   the runtime the bridge starts
//! - `account --state DIR`: the number, the mode, the user served and the account id (§18.4)
//! - `bind --state DIR`: a fresh six-digit code that makes its first sender the owner
//! - `trust-owner --state DIR`: §5.3 on the bridge's data, with the unit stopped
//! - `account-bind --state DIR`: keep the account binding `{username, key, identity}` read from stdin
//!   (`binding.json`, AUTH §14.1); the bridge then reaches `ragon web` with the key, not the cookie
//! - `account-unbind --state DIR`: drop the binding again (a migration rolled back)
//! - `forget-cookie --state DIR`: delete the device cookie once the old device is revoked
//! - `probe --state DIR [--port N]`: what `ragon signal migrate` checks first (agent::probe), with the
//!   binding's key, against `ragon web` on the bridge's port (or `--port`)
//! - `set-port --state DIR --port N`: point the bridge at another `ragon web` (its account's own)

mod arguments;

use self::arguments::{ArgumentError, validate_arguments};
use std::io::BufRead;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use crate::bridge::Delivery;
use crate::gate;
use crate::gate::Binding;
use crate::gate::Mode;
use crate::serve;
use crate::setup;
use crate::state;
use crate::state::Config;
use crate::unit;
use crate::unit::Instance;

const USAGE: &str = "Usage: ragon signal setup [--name NAME] [--number +NUMBER [--voice]] [--port N] [--dry-run] | setup --refresh [--dry-run] | status [--name NAME] | start [--name NAME] | stop [--name NAME] | trust [--name NAME] | remove [--name NAME] [--dry-run] | unit [--name NAME] | delivery [messages|edit] [--name NAME] | group allow GROUP-ID [--label NAME] | group disallow GROUP-ID | group list | group member add|remove GROUP-ID USER-ID | migrate [--name NAME] [--account USER] [--port N] [--wait MINUTES] [--dry-run]";
const BRIDGE_USAGE: &str = "       ragon-signal serve --state DIR [--runtime DIR]   (what the system unit runs; nobody types it)";

/// The commands only the bridge's own account runs, through the `ragon-signal` binary.
pub const BRIDGE_COMMANDS: &[&str] = &[
    "sidecar", "serve", "init", "retool", "bind", "trust-owner", "account", "delivery-set", "group-set", "account-bind", "account-unbind", "forget-cookie", "probe", "set-port", "credential",
];

/// How `run` was reached.
#[derive(Clone, Debug)]
pub struct Invocation {
    /// The `ragon-signal` binary setup installs for the system account: this program when it is
    /// `ragon-signal`, the one installed beside `ragon` when it is `ragon signal`. None when it is not
    /// installed; only `setup` needs it.
    pub bridge: Option<PathBuf>,
    /// Whether the bridge's own commands (`serve`, `init`, …) are accepted: only from the
    /// `ragon-signal` binary, never from `ragon signal`.
    pub bridge_commands: bool,
    /// Where the node's files are read: `/`, or a scratch folder in tests.
    pub host: Host,
    /// The user's home, where this box's role is kept: a paired node refuses `setup` and `start`.
    pub home: Option<PathBuf>,
    /// A Windows node's service home, the other place the role is kept.
    pub service_home: Option<PathBuf>,
}

impl Invocation {
    /// On the node itself.
    pub fn new(bridge: Option<PathBuf>, bridge_commands: bool) -> Invocation {
        Invocation { bridge, bridge_commands, host: Host::system(), home: ragon_node_locator::home_dir(), service_home: ragon_node_locator::this_service_home() }
    }

    /// Where the running bridge reads the role itself: the bridge's system account has no copy of it.
    fn homes(&self) -> Vec<PathBuf> {
        self.home.iter().chain(&self.service_home).cloned().collect()
    }
}

/// What the commands read of the node to find its instances (§18): the state folders under
/// /var/lib, the system accounts, the unit files and the public status files, and the memory left.
/// Reads only; everything that changes the node goes through sudo in a printed plan. `root` is `/`
/// on a node, so the tests can give a scratch folder and never see a real bridge.
#[derive(Clone, Debug)]
pub struct Host {
    pub root: PathBuf,
}

impl Host {
    pub fn system() -> Host {
        Host { root: PathBuf::from("/") }
    }

    pub fn path(&self, absolute: &str) -> PathBuf {
        self.root.join(absolute.trim_start_matches('/'))
    }

    /// The instances on this node, by their state folders under /var/lib (names only: the folders
    /// themselves are 0700), `default` first.
    pub fn instances(&self) -> Vec<Instance> {
        let mut found: Vec<Instance> = std::fs::read_dir(self.path("/var/lib"))
            .map(|entries| entries.filter_map(Result::ok).filter_map(|e| Instance::from_state_folder(&e.file_name().to_string_lossy())).collect())
            .unwrap_or_default();
        found.sort_by_key(|i| (!i.is_first(), i.name().to_string()));
        found
    }

    /// Whether a system account exists (`/etc/passwd`, where `useradd --system` writes it).
    pub fn account_exists(&self, account: &str) -> bool {
        std::fs::read_to_string(self.path("/etc/passwd")).is_ok_and(|text| text.lines().any(|line| line.split(':').next() == Some(account)))
    }

    /// Anything of an instance on this node: its account, its state folder, or its unit (the
    /// first one's file, or a further one's enablement link). A half-removed instance counts.
    pub fn trace_of(&self, instance: &Instance) -> Option<String> {
        if self.path(&instance.state_dir()).exists() {
            return Some(instance.state_dir());
        }
        if self.account_exists(&instance.account()) {
            return Some(format!("the account {}", instance.account()));
        }
        let unit = if instance.is_first() {
            instance.unit_file()
        } else {
            format!("{}/multi-user.target.wants/{}", unit::SYSTEMD_DIR, instance.unit_name())
        };
        self.path(&unit).exists().then_some(unit)
    }

    /// `MemAvailable`, in bytes.
    pub fn mem_available(&self) -> Option<u64> {
        setup::mem_available(&std::fs::read_to_string(self.path("/proc/meminfo")).ok()?)
    }

    /// Whether the instance's unit runs (`systemctl is-active`). A scratch root has no units.
    pub fn unit_active(&self, instance: &Instance) -> bool {
        self.root == Path::new("/")
            && ragon_safegit::programs::start("systemctl").args(["is-active", "--quiet", &instance.unit_name()]).status().map(|s| s.success()).unwrap_or(false)
    }

    /// Whether the instance's unit stopped because Signal refused this device (exit 78, a
    /// configuration hold: it is not restarted and is not a crash). A scratch root has no units.
    pub fn unit_unlinked(&self, instance: &Instance) -> bool {
        self.root == Path::new("/")
            && ragon_safegit::programs::start("systemctl")
                .args(["show", "--property=ExecMainStatus", "--value", &instance.unit_name()])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim() == unit::UNLINKED_EXIT.to_string())
                .unwrap_or(false)
    }

    /// The instance's public `status.json` (0644, no secret and no text, §7), while it runs.
    pub fn status_of(&self, instance: &Instance) -> Option<serde_json::Value> {
        serde_json::from_str(&std::fs::read_to_string(self.path(&instance.runtime_dir()).join("status.json")).ok()?).ok()
    }
}


fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn has(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// The names, for a message.
fn names(instances: &[Instance]) -> String {
    instances.iter().map(Instance::name).collect::<Vec<_>>().join(", ")
}

/// The instance `start`, `stop`, `trust`, `remove`, `status` and `unit` act on (§18.3): `--name`,
/// or the only one there is, or `default` on a node with none. With several and no `--name`,
/// refused with the names. Err is the exit code, the message already printed.
fn chosen(args: &[String], host: &Host) -> Result<Instance, i32> {
    if let Some(name) = flag(args, "--name") {
        return Instance::parse(&name).map_err(|err| {
            eprintln!("{err}");
            2
        });
    }
    let instances = host.instances();
    match instances.as_slice() {
        [] => Ok(Instance::first()),
        [only] => Ok(only.clone()),
        several => {
            eprintln!("This node has {} Signal bridges ({}); say which with --name.", several.len(), names(several));
            Err(2)
        }
    }
}

/// The instance `start`, `stop`, `trust` and `remove` act on: as [`chosen`], and it must be on this
/// node, so a mistyped name is refused here, before any sudo. `start`, `stop` and `trust` need the
/// instance itself (its state folder); `remove` takes any trace of it (`half`), so a half-removed
/// instance can still be cleaned up.
fn chosen_present(args: &[String], host: &Host, half: bool) -> Result<Instance, i32> {
    let instance = chosen(args, host)?;
    let instances = host.instances();
    let present = if half { host.trace_of(&instance).is_some() } else { instances.contains(&instance) };
    if present {
        return Ok(instance);
    }
    if instances.is_empty() {
        eprintln!("Ragon over Signal is not set up here; `ragon signal setup` sets it up.");
    } else {
        eprintln!("There is no Signal bridge `{instance}` here; this node has {}.", names(&instances));
    }
    Err(2)
}

/// The Linux user running this command.
fn current_user() -> String {
    run_command(&["id".to_string(), "-un".to_string()], None).map(|out| out.trim().to_string()).unwrap_or_default()
}

/// Runs one `ragon signal …` (or `ragon-signal …`) command line, without the program name, and
/// returns the exit code. Every command is synchronous; the ones that need an async runtime build
/// their own, which is why the launcher calls this from a blocking thread.
pub fn run(args: &[String], invocation: &Invocation) -> i32 {
    let command = args.first().map(String::as_str).unwrap_or_default();
    if BRIDGE_COMMANDS.contains(&command) && !invocation.bridge_commands {
        eprintln!("`{command}` is run by the bridge's own account, through {}; `ragon signal setup` does that.", unit::BRIDGE_PATH);
        return 2;
    }
    if let Err(ArgumentError::Invalid(problem)) =
        validate_arguments(command, args.get(1..).unwrap_or_default())
    {
        eprintln!("{problem}\n{USAGE}");
        return 2;
    }
    // Before the Windows path below and before any process starts. `ragon signal` also asks in the
    // launcher, which can find the primary's name; this covers `ragon-signal` run by itself.
    if let Some(refusal) = ragon_node_locator::signal_refusal(invocation.home.as_deref(), invocation.service_home.as_deref(), args, &|_| None) {
        eprintln!("{refusal}");
        return 2;
    }
    #[cfg(windows)]
    if invocation.host.root == Path::new("/") && command == "account-bind" {
        let Some(dir) = flag(args, "--state") else {
            eprintln!("provisioning needs the private bridge data directory in --state");
            return 2;
        };
        if let Err(error) = crate::native_link::private_directory(Path::new(&dir)) {
            eprintln!("{error}");
            return 1;
        }
    }
    #[cfg(windows)]
    if invocation.host.root == Path::new("/") && !BRIDGE_COMMANDS.contains(&command) && command != "verify-signal-cli" {
        return match crate::native_link::command(command, args.get(1..).unwrap_or_default()) {
            Ok(()) => 0,
            Err(error) => { eprintln!("{error}"); 1 }
        };
    }
    match args.first().map(String::as_str) {
        Some("sidecar") => {
            let (Some(state), Some(port)) = (flag(args, "--state"), flag(args, "--port").and_then(|p| p.parse::<u16>().ok()).filter(|p| *p != 0)) else {
                eprintln!("sidecar needs --state DIR and --port PORT");
                return 2;
            };
            serve_exit(runtime().block_on(crate::sidecar::run(Path::new(&state), port, &invocation.homes())))
        }
        Some("serve") => run_serve(&args[1..], &invocation.homes()),
        Some("init") => run_init(&args[1..]),
        Some("retool") => run_retool(&args[1..]),
        Some("bind") => run_bind(&args[1..]),
        Some("account-bind") => run_account_bind(&args[1..], std::io::stdin().lock()),
        Some("account-unbind") => match state::remove_binding(&state_flag(&args[1..])) {
            Ok(had) => {
                println!("{}", if had { "✅ The account binding is gone; the bridge answers with its device cookie again." } else { "No account binding to remove." });
                0
            }
            Err(err) => {
                eprintln!("❌ {err}");
                1
            }
        },
        Some("forget-cookie") => match state::remove_cookie(&state_flag(&args[1..])) {
            Ok(_) => 0,
            Err(err) => {
                eprintln!("❌ {err}");
                1
            }
        },
        Some("probe") => run_probe(&args[1..]),
        Some("credential") => run_credential(&args[1..]),
        Some("migrate") => run_migrate(&args[1..], &invocation.host),
        Some("set-port") => run_set_port(&args[1..]),
        Some("trust-owner") => run_trust_owner(&args[1..]),
        Some("account") => match Config::load(Path::new(&flag(&args[1..], "--state").unwrap_or_else(|| unit::STATE_DIR.to_string()))) {
            Ok(config) => {
                let linked = matches!(config.mode, Mode::Linked { .. });
                // The account id is the owner's own in linked mode; a dedicated number's is not kept.
                let aci = if linked { config.own_uuid.clone() } else { None };
                println!("{}", setup::bridge_account_line(&setup::BridgeAccount { number: config.account, linked, user: config.user, aci }));
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        },
        Some("verify-signal-cli") => run_verify_signal_cli(&args[1..]),
        Some("trust") => match chosen_present(&args[1..], &invocation.host, false) {
            Ok(instance) => run_trust(&instance),
            Err(code) => code,
        },
        Some("delivery-set") => run_delivery_set(&args[1..]),
        Some("group") => run_group(&args[1..], &invocation.host, &mut std::io::stdin().lock()),
        Some("group-set") => run_group_set(&args[1..]),
        Some("delivery") => run_delivery(&args[1..], &invocation.host),
        Some("remove") => run_remove(&args[1..], &invocation.host),
        Some("setup") if has(&args[1..], "--refresh") => run_refresh(&args[1..], invocation),
        Some("setup") => run_setup(&args[1..], invocation),
        Some("status") => run_status(&args[1..], &invocation.host),
        Some("start") => match chosen_present(&args[1..], &invocation.host, false) {
            Ok(instance) => systemctl(&["enable", "--now", &instance.unit_name()]),
            Err(code) => code,
        },
        // Disabled as well as stopped, so it stays off across a reboot until `ragon signal start`.
        Some("stop") => match chosen_present(&args[1..], &invocation.host, false) {
            Ok(instance) => systemctl(&["disable", "--now", &instance.unit_name()]),
            Err(code) => code,
        },
        Some("unit") => match chosen(&args[1..], &invocation.host) {
            Ok(instance) => {
                print!("{}", instance.unit_file_text());
                0
            }
            Err(code) => code,
        },
        Some("--help") | Some("-h") | Some("help") => {
            println!("{USAGE}");
            if invocation.bridge_commands {
                println!("{BRIDGE_USAGE}");
            }
            0
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

/// The bridge binary for setup, or a message saying how to get it.
fn bridge_binary(invocation: &Invocation) -> Result<PathBuf, i32> {
    match &invocation.bridge {
        Some(path) if path.is_file() => Ok(path.clone()),
        _ => {
            eprintln!("❌ The bridge binary, `ragon-signal`, is not installed beside `ragon`.");
            eprintln!("💡 `ragon update` installs it from a release; in a checkout, `ragon-admin codex build` builds it.");
            Err(1)
        }
    }
}

pub(crate) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a tokio runtime")
}

fn run_serve(args: &[String], homes: &[PathBuf]) -> i32 {
    let state = PathBuf::from(flag(args, "--state").unwrap_or_else(|| unit::STATE_DIR.to_string()));
    let runtime_dir = flag(args, "--runtime").map(PathBuf::from);
    serve_exit(runtime().block_on(serve::serve_inner(&state, runtime_dir.as_deref(), None, serve::RoleCheck::of(homes))))
}

fn serve_exit(result: Result<(), serve::Stop>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(serve::Stop::Unlinked) => unit::UNLINKED_EXIT,
        Err(serve::Stop::Failed(err)) => {
            eprintln!("ragon-signal: {err}");
            1
        }
    }
}

fn run_init(args: &[String]) -> i32 {
    let (Some(state_dir), Some(account), Some(program)) = (flag(args, "--state"), flag(args, "--account"), flag(args, "--signal-cli")) else {
        eprintln!("init needs --state, --account and --signal-cli");
        return 2;
    };
    let state_dir = PathBuf::from(state_dir);
    let env = env_pairs(args);
    let previous = Config::load(&state_dir).ok();
    let own_uuid = flag(args, "--own-uuid").or_else(|| previous.as_ref().and_then(|p| p.own_uuid.clone()));
    let (mode, owner) = if has(args, "--linked") {
        let (Some(device), Some(uuid)) = (flag(args, "--own-device").and_then(|d| d.parse().ok()), own_uuid.clone()) else {
            eprintln!("--linked needs --own-uuid and --own-device");
            return 2;
        };
        // Linked: the owner is the account itself, and no identity key is compared (gate.rs).
        (Mode::Linked { own_device: device }, Some(gate::Owner { aci: uuid, fingerprint: String::new() }))
    } else {
        (Mode::Dedicated, previous.as_ref().and_then(|p| p.owner.clone()))
    };
    let config = Config {
        mode,
        account,
        own_uuid,
        owner,
        binding: None,
        port: flag(args, "--port").and_then(|p| p.parse().ok()).unwrap_or(3100),
        node: flag(args, "--node").unwrap_or_default(),
        signal_cli: PathBuf::from(program),
        signal_cli_args: Vec::new(),
        signal_cli_env: env,
        signal_cli_version: flag(args, "--version").unwrap_or_default(),
        vision: has(args, "--vision"),
        instance: flag(args, "--instance").or_else(|| previous.as_ref().and_then(|p| p.instance.clone())),
        user: flag(args, "--user").or_else(|| previous.as_ref().and_then(|p| p.user.clone())),
        delivery: previous.as_ref().map(|p| p.delivery).unwrap_or_default(),
    };
    match config.save(&state_dir) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("Could not write bridge.json: {err}");
            1
        }
    }
}

/// `retool`: points the bridge's settings at another signal-cli and Java (`setup --refresh`). The
/// account, the owner and the pairing stay as they are.
fn run_retool(args: &[String]) -> i32 {
    let (Some(state_dir), Some(program), Some(version)) = (flag(args, "--state"), flag(args, "--signal-cli"), flag(args, "--version")) else {
        eprintln!("retool needs --state, --signal-cli and --version");
        return 2;
    };
    let state_dir = PathBuf::from(state_dir);
    let mut config = match Config::load(&state_dir) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };
    config.signal_cli = PathBuf::from(program);
    config.signal_cli_version = version;
    config.signal_cli_args.clear();
    config.signal_cli_env = env_pairs(args);
    match config.save(&state_dir) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("Could not write bridge.json: {err}");
            1
        }
    }
}

/// Every `--env K=V` on a command line.
fn env_pairs(args: &[String]) -> Vec<(String, String)> {
    let mut env = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if arg == "--env"
            && let Some((key, value)) = args.get(i + 1).and_then(|pair| pair.split_once('='))
        {
            env.push((key.to_string(), value.to_string()));
        }
    }
    env
}

/// `setup --refresh` (§3, §18.3): the bridge binary and the pinned runtime again, once, then every
/// instance's settings and unit, restarting each that was running.
fn run_refresh(args: &[String], invocation: &Invocation) -> i32 {
    let _lock = match lifecycle_lock(&invocation.host, has(args, "--dry-run")) {
        Ok(lock) => lock,
        Err(code) => return code,
    };
    let mut instances = invocation.host.instances();
    if instances.is_empty() {
        if !has(args, "--dry-run") {
            eprintln!("Ragon over Signal is not set up here; `ragon signal setup` sets it up.");
            return 1;
        }
        instances.push(Instance::first());
    }
    let bridge = match bridge_binary(invocation) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let arch = std::env::consts::ARCH;
    let work = setup::work_dir(&std::env::temp_dir(), "ragon-signal-refresh");
    let java_present = setup::java_home().join("bin/java").exists();
    let signal_cli_present = setup::signal_cli_program().exists() && (arch != "aarch64" || setup::native_dir().join("libsignal_jni.so").exists());
    let mut plan = setup::refresh_plan(&bridge, &work, arch, java_present, signal_cli_present, &instances);
    if !setup::tesseract_present() {
        plan.insert(0, setup::ocr_step());
    }
    let accounts: Vec<String> = instances.iter().map(|i| format!("`{}`", i.account())).collect();
    println!("This installs the current bridge and the pinned signal-cli {} and Java {} for {},", setup::SIGNAL_CLI_VERSION, setup::JAVA_VERSION, accounts.join(", "));
    println!("then restarts {}. The links, the keys and the pairings stay. It runs:\n", if instances.len() > 1 { "each bridge that runs" } else { "it" });
    for step in &plan {
        if !step.what.is_empty() {
            println!("  • {}", step.what);
        }
        println!("      {}", step.display());
    }
    if has(args, "--dry-run") {
        return 0;
    }
    if prompt("\nGo ahead? [y/N]").to_ascii_lowercase() != "y" {
        println!("Nothing was changed.");
        return 1;
    }
    if let Err(err) = setup::make_work_dir(&work) {
        eprintln!("❌ Could not make the scratch folder {}: {err}. Nothing was changed.", work.display());
        return 1;
    }
    for step in &plan {
        println!("🔑 {}", step.display());
        let mut command = step.command.clone();
        if step.root {
            command.insert(0, "sudo".to_string());
        }
        if let Err(output) = run_command(&command, step.stdin.as_deref()) {
            eprintln!("❌ That step failed:\n{output}");
            let _ = std::fs::remove_dir_all(&work);
            return 1;
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    println!("✅ The bridge is current.");
    0
}

/// `verify-signal-cli`: exit 0 only when the tarball carries a good signature by the pinned key.
fn run_verify_signal_cli(args: &[String]) -> i32 {
    let (Some(file), Some(signature)) = (flag(args, "--file"), flag(args, "--signature")) else {
        eprintln!("verify-signal-cli needs --file and --signature");
        return 2;
    };
    match crate::release_signature::verify_signal_cli(Path::new(&file), Path::new(&signature)) {
        Ok(()) => {
            println!("✅ Good signature by the signal-cli maintainer's pinned key {}.", crate::release_signature::SIGNAL_CLI_KEY_FINGERPRINT);
            0
        }
        Err(err) => {
            eprintln!("❌ signal-cli's signature check failed, so nothing is unpacked: {err}");
            1
        }
    }
}

fn state_flag(args: &[String]) -> PathBuf {
    PathBuf::from(flag(args, "--state").unwrap_or_else(|| unit::STATE_DIR.to_string()))
}

/// `account-bind`: the binding arrives on stdin (a command line is public), as JSON.
fn run_account_bind(args: &[String], mut input: impl std::io::Read) -> i32 {
    let state_dir = state_flag(args);
    let mut text = String::new();
    let binding = input.read_to_string(&mut text).ok().and_then(|_| serde_json::from_str(&text).ok()).and_then(|value| state::AccountBinding::from_json(&value));
    let Some(binding) = binding else {
        eprintln!("❌ account-bind reads {{\"username\", \"key\", \"identity\"}} from stdin");
        return 2;
    };
    if let Ok(config) = Config::load(&state_dir)
        && config.account != binding.identity
    {
        eprintln!("❌ The binding is for {}, but this bridge runs {}.", binding.identity, config.account);
        return 1;
    }
    match state::save_binding(&state_dir, &binding) {
        Ok(()) => {
            println!("✅ Bound to the Ragon account {}; the bridge uses it from its next start.", binding.username);
            0
        }
        Err(err) => {
            eprintln!("❌ Could not keep the binding: {err}");
            1
        }
    }
}

/// `probe`: prints agent::probe's answer as one JSON line; exit 0 only when it succeeded.
fn run_probe(args: &[String]) -> i32 {
    let state_dir = state_flag(args);
    let Some(binding) = state::load_binding(&state_dir) else {
        eprintln!("❌ This bridge has no account binding to probe with.");
        return 1;
    };
    let config = match Config::load(&state_dir) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("❌ {err}");
            return 1;
        }
    };
    let port = flag(args, "--port").and_then(|p| p.parse().ok()).unwrap_or(config.port);
    // A bound bridge's conversation is in the account's home (serve.rs open_conversation).
    let thread = state::Conversation::load(&state_dir).current.or_else(|| {
        runtime()
            .block_on(crate::agent::stored_conversation(port, &binding.credential()))
            .ok()
            .flatten()
            .and_then(|stored| state::Conversation::from_json(&stored).current)
    });
    match runtime().block_on(crate::agent::probe(port, &binding.credential(), thread.as_deref(), Duration::from_secs(60))) {
        Ok(answer) => {
            println!("{answer}");
            0
        }
        Err(err) => {
            eprintln!("❌ {err}");
            1
        }
    }
}

/// `credential`: how the bridge reaches `ragon web`, for `migrate`: the account its binding names
/// (never the key), whether it still holds the device cookie, its Signal number and its port.
fn run_credential(args: &[String]) -> i32 {
    let state_dir = state_flag(args);
    match Config::load_with_port_revision(&state_dir) {
        Ok((config, port_revision)) => {
            let bound = state::load_binding_with_revision(&state_dir);
            if has(args, "--strict") && !bound.as_ref().is_some_and(|(binding, _)| binding.identity == config.account) {
                match std::fs::symlink_metadata(state_dir.join("binding.json")) {
                    Ok(_) => {
                        eprintln!("❌ Could not read a valid bridge binding. Its state was kept.");
                        return 1;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        eprintln!("❌ Could not inspect the bridge binding: {err}");
                        return 1;
                    }
                }
            }
            let generation = bound.as_ref().map(|(binding, revision)| {
                state::binding_generation(&config, port_revision.as_deref(), binding, revision.as_deref())
            });
            let binding = bound.map(|(b, _)| serde_json::json!({ "username": b.username, "identity": b.identity }));
            let cookie = state::load_cookie(&state_dir).is_some();
            println!("{}", serde_json::json!({ "binding": binding, "bindingGeneration": generation, "cookie": cookie, "account": config.account, "port": config.port }));
            0
        }
        Err(err) => {
            eprintln!("❌ {err}");
            1
        }
    }
}

/// The node's side of `migrate`: commands through sudo as printed, the instance's status file.
struct SystemOps {
    host: Host,
    instance: Instance,
}

impl crate::migrate::Ops for SystemOps {
    fn run(&mut self, command: &[String], stdin: Option<&str>) -> Result<String, String> {
        run_command(command, stdin)
    }
    fn status(&mut self) -> Option<serde_json::Value> {
        self.host.status_of(&self.instance)
    }
    fn now_ms(&self) -> u64 {
        crate::serve::now_ms()
    }
    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
    fn say(&mut self, line: &str) {
        println!("{line}");
    }
}

/// The account `ragon login status --json` says this machine is signed in as.
fn signed_in_user() -> Option<String> {
    let output = run_command(&["ragon".into(), "login".into(), "status".into(), "--json".into()], None).ok()?;
    let line = output.lines().find(|l| l.trim_start().starts_with('{'))?;
    serde_json::from_str::<serde_json::Value>(line).ok()?.get("user")?.as_str().map(str::to_string)
}

/// `migrate` (crate::migrate): a running bridge from its device cookie onto an account binding.
fn run_migrate(args: &[String], host: &Host) -> i32 {
    let instance = match chosen_present(args, host, false) {
        Ok(instance) => instance,
        Err(code) => return code,
    };
    let Some(username) = flag(args, "--account").or_else(signed_in_user) else {
        eprintln!("❌ Say which account the bridge answers as: --account USER (or sign in with `ragon login`).");
        return 2;
    };
    let port = match flag(args, "--port").map(|p| p.parse::<u16>()) {
        None => None,
        Some(Ok(port)) if port > 0 => Some(port),
        Some(_) => {
            eprintln!("❌ --port takes a port number");
            return 2;
        }
    };
    let Some(wait) = flag(args, "--wait").map_or(Some(15), |m| m.parse::<u64>().ok()) else {
        eprintln!("❌ --wait takes minutes");
        return 2;
    };
    let home = ragon_node_locator::home_dir().unwrap_or_default();
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".ragon"));
    let stamp = run_command(&["date".into(), "-u".into(), "+%Y%m%dT%H%M%SZ".into()], None).unwrap_or_default().trim().to_string();
    let plan = crate::migrate::Plan {
        instance: instance.clone(),
        username,
        port,
        wait: Duration::from_secs(wait * 60),
        dry_run: has(args, "--dry-run"),
        stamp,
        devices: codex_home.join("web/devices.json").display().to_string(),
        user_backups: home.join(".local/share/dreamference/backups").display().to_string(),
        bridge: unit::BRIDGE_PATH.to_string(),
    };
    crate::migrate::migrate(&plan, &mut SystemOps { host: host.clone(), instance })
}

/// `set-port`: the `ragon web` the bridge answers with (another account's own, §14.1).
fn run_set_port(args: &[String]) -> i32 {
    let state_dir = state_flag(args);
    let Some(port) = flag(args, "--port").and_then(|p| p.parse::<u16>().ok()).filter(|p| *p > 0) else {
        eprintln!("❌ set-port needs --port N");
        return 2;
    };
    let mut config = match Config::load(&state_dir) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("❌ {err}");
            return 1;
        }
    };
    config.port = port;
    match config.save(&state_dir) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("❌ {err}");
            1
        }
    }
}

fn run_bind(args: &[String]) -> i32 {
    let state_dir = PathBuf::from(flag(args, "--state").unwrap_or_else(|| unit::STATE_DIR.to_string()));
    let mut config = match Config::load(&state_dir) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };
    let code = gate::pairing_code();
    config.owner = None;
    config.binding = Some(Binding { code: code.clone(), expires_ms: serve::now_ms() + gate::BINDING_MS });
    match config.save(&state_dir) {
        Ok(()) => {
            println!("{code}");
            0
        }
        Err(err) => {
            eprintln!("Could not write bridge.json: {err}");
            1
        }
    }
}

fn systemctl(args: &[&str]) -> i32 {
    let status = ragon_safegit::programs::start("sudo").arg("systemctl").args(args).status();
    status.map(|s| s.code().unwrap_or(1)).unwrap_or(1)
}

/// `status` (§18.3): with `--name`, or with one instance at most, the detail as it always was;
/// with several, one line each, from their public status files.
fn run_status(args: &[String], host: &Host) -> i32 {
    let instances = host.instances();
    if flag(args, "--name").is_none() && instances.len() > 1 {
        println!("Ragon over Signal: {} bridges", instances.len());
        for instance in &instances {
            let status = host.status_of(instance);
            println!("  {}", status_line(instance, status.as_ref(), host.unit_active(instance), !host.unit_active(instance) && host.unit_unlinked(instance), serve::now_ms()));
        }
        println!("`ragon signal status --name NAME` shows one in detail.");
        return 0;
    }
    let instance = match chosen(args, host) {
        Ok(instance) => instance,
        Err(code) => return code,
    };
    let runtime_dir = flag(args, "--runtime").map(PathBuf::from).unwrap_or_else(|| host.path(&instance.runtime_dir()));
    let active = host.unit_active(&instance);
    let label = if instance.is_first() { String::new() } else { format!(" `{instance}`") };
    let Ok(text) = std::fs::read_to_string(runtime_dir.join("status.json")) else {
        let unlinked = !active && host.unit_unlinked(&instance);
        println!("Ragon over Signal{label}: {}", if active { "starting" } else { stopped_text(unlinked) });
        return if active { 0 } else { 3 };
    };
    let status: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let yes = |key: &str| status.get(key).and_then(serde_json::Value::as_bool).unwrap_or(false);
    let state = match (active && yes("running"), status_age(&status, serve::now_ms())) {
        (false, _) => "stopped".to_string(),
        (true, Some(age)) if age < STATUS_FRESH_MS => "running".to_string(),
        (true, Some(age)) => format!("old status: the bridge wrote it {} min {} s ago and may not answer now", age / 60_000, age / 1000 % 60),
        (true, None) => "old status: it does not say when the bridge wrote it".to_string(),
    };
    println!("Ragon over Signal{label}: {state}");
    println!("  mode:              {}", status.get("mode").and_then(|v| v.as_str()).unwrap_or("?"));
    if let Some(user) = status.get("user").and_then(|v| v.as_str()) {
        println!("  answers with:      {user}'s ragon web");
    }
    println!("  owner paired:      {}", if yes("ownerPaired") { "yes" } else { "no (`ragon signal setup` shows a code to send)" });
    println!("  ragon web:          {}", if yes("webConnected") { "connected" } else { "not answering" });
    println!("  air gap:           {}", if yes("airgapped") { "on: nothing is sent or answered" } else { "off" });
    if let Some(ms) = status.get("lastOwnerMessageMs").and_then(serde_json::Value::as_u64) {
        let ago = serve::now_ms().saturating_sub(ms) / 60_000;
        println!("  last message:      {ago} min ago");
    }
    if let Some(ignored) = status.get("strangersIgnored").and_then(serde_json::Value::as_u64) {
        println!("  strangers ignored: {ignored}");
    }
    let refusals = status.get("identityRefusals").and_then(serde_json::Value::as_u64).unwrap_or(0);
    if refusals > 0 {
        println!("  ⚠️  {refusals} message(s) refused: the owner's safety number changed.");
    }
    if let Some(error) = status.get("lastError").and_then(|v| v.as_str()) {
        println!("  last error:        {error}");
    }
    println!(
        "  versions:          bridge {}, signal-cli {}",
        status.get("bridgeVersion").and_then(|v| v.as_str()).unwrap_or("?"),
        status.get("signalCliVersion").and_then(|v| v.as_str()).unwrap_or("?")
    );
    if env!("CARGO_PKG_VERSION") != status.get("bridgeVersion").and_then(|v| v.as_str()).unwrap_or("") {
        println!("  💡 This ragon-signal is {}; `ragon signal setup --refresh` installs it for the bridge.", env!("CARGO_PKG_VERSION"));
    }
    0
}

/// What `status` says of a bridge that is not running: waiting to be linked again after exit 78
/// (a configuration hold with its next step), else not set up.
pub fn stopped_text(unlinked: bool) -> &'static str {
    if unlinked {
        "waiting to be linked again: Signal refused this device (unlinked from the phone, or the account registered again). `ragon signal remove` deletes its old keys, then `ragon signal setup` links it again"
    } else {
        "not running (`ragon signal setup` sets it up)"
    }
}

/// How long a status file counts as what the bridge does now: it writes one every few seconds.
const STATUS_FRESH_MS: u64 = 30_000;

/// How long ago the bridge wrote `status`, when it says so.
fn status_age(status: &serde_json::Value, now_ms: u64) -> Option<u64> {
    status.get("updatedMs").and_then(serde_json::Value::as_u64).map(|written| now_ms.saturating_sub(written))
}

/// One instance's line in `status` with several (§18.3): its name, mode, the user it serves,
/// whether it runs, and its last owner message. The status file holds no account id and no text.
pub fn status_line(instance: &Instance, status: Option<&serde_json::Value>, active: bool, unlinked: bool, now_ms: u64) -> String {
    let text = |key: &str| status.and_then(|s| s.get(key)).and_then(|v| v.as_str()).map(str::to_string);
    let running = active && status.and_then(|s| s.get("running")).and_then(serde_json::Value::as_bool).unwrap_or(false);
    let fresh = status.and_then(|s| status_age(s, now_ms)).is_some_and(|age| age < STATUS_FRESH_MS);
    let last = status
        .and_then(|s| s.get("lastOwnerMessageMs"))
        .and_then(serde_json::Value::as_u64)
        .map(|ms| format!("last message {} min ago", now_ms.saturating_sub(ms) / 60_000))
        .unwrap_or_else(|| "no message yet".to_string());
    format!(
        "{:<12} {:<9} {:<12} {:<11} {last}",
        instance.name(),
        text("mode").unwrap_or_else(|| "?".to_string()),
        text("user").unwrap_or_else(|| "-".to_string()),
        if running && fresh { "running" } else if running { "old status" } else if active { "starting" } else if unlinked { "needs link" } else { "not running" },
    )
}

/// Runs one command and returns its combined output; prints it as it would appear.
fn run_command(command: &[String], stdin: Option<&str>) -> Result<String, String> {
    let mut child = ragon_safegit::programs::given(&command[0]).map_err(|err| format!("{}: {err}", command[0]))?
        .args(&command[1..])
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::inherit() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("{}: {err}", command[0]))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes()).map_err(|err| err.to_string())?;
    }
    let output = child.wait_with_output().map_err(|err| err.to_string())?;
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    if output.status.success() { Ok(text) } else { Err(text) }
}

fn prompt(question: &str) -> String {
    print!("{question} ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}

/// The instance `setup` makes (§18.3, §18.4 check 1): `--name`, or `default` on a node without
/// one. Refused when the name is taken, even half (an account, a state folder or a unit left by a
/// failed run): setup never writes into another bridge's state.
fn setup_instance(args: &[String], host: &Host) -> Result<Instance, i32> {
    let instance = match flag(args, "--name") {
        Some(name) => Instance::parse(&name).map_err(|err| {
            eprintln!("{err}");
            2
        })?,
        None if host.trace_of(&Instance::first()).is_some() => {
            eprintln!("This node already has a Signal bridge (`default`). To link another Signal account, give it a name:");
            eprintln!("  ragon signal setup --name NAME    (1 to 12 lowercase letters, digits or `-`)");
            eprintln!("To set `default` up again, `ragon signal remove` first.");
            return Err(2);
        }
        None => Instance::first(),
    };
    if let Some(trace) = host.trace_of(&instance) {
        let name = if instance.is_first() { String::new() } else { format!(" --name {instance}") };
        eprintln!("A Signal bridge named `{instance}` is already here ({trace}). `ragon signal remove{name}` removes it first.");
        return Err(2);
    }
    // §18.1 decision 5: the first instance is `default`, so a node with one bridge looks exactly as
    // it always did. It does not say what a name given for the first one means; rather than set
    // `default` up under another name the user typed, or a named bridge with no `default`, refused.
    if !instance.is_first() && host.instances().is_empty() {
        eprintln!("This node has no Signal bridge yet, and the first one is always `default` (it keeps the names a");
        eprintln!("single bridge has). Run plain `ragon signal setup` first; `ragon signal setup --name {instance}` then");
        eprintln!("adds `{instance}` beside it.");
        return Err(2);
    }
    Ok(instance)
}

/// §18.4 check 2: fewer than four instances, and the memory rule.
fn room_for_another(host: &Host) -> Result<(), String> {
    let existing = host.instances();
    if existing.len() >= unit::MAX_INSTANCES {
        return Err(format!("This node already has {} Signal bridges ({}), the most it runs; `ragon signal remove --name NAME` one first.", existing.len(), names(&existing)));
    }
    match host.mem_available() {
        Some(available) if !setup::memory_allows(available, existing.len()) => Err(format!(
            "Only {} MB of memory is available; a bridge needs 2 GB to spare above the {} MB of the {} already here (each is capped at {}).",
            available / (1024 * 1024),
            unit::MEMORY_MAX_BYTES * existing.len() as u64 / (1024 * 1024),
            existing.len(),
            unit::MEMORY_MAX
        )),
        Some(_) => Ok(()),
        None => {
            println!("⚠️  Could not read the memory available (/proc/meminfo); going on.");
            Ok(())
        }
    }
}

/// §18.4 check 3: the invoking user's `ragon web` answers; its port (`--port`, or the one it runs on).
fn own_web_port(args: &[String]) -> Result<u16, String> {
    let output = run_command(&["ragon".to_string(), "web".to_string(), "status".to_string()], None)
        .map_err(|_| "Your `ragon web` is not running; the bridge answers through it. `ragon web start` starts it.".to_string())?;
    match flag(args, "--port") {
        Some(port) => port.parse().map_err(|_| "--port takes a port number".to_string()),
        None => setup::web_port_in(&output).ok_or_else(|| format!("Could not read the port from `ragon web status`:\n{output}")),
    }
}

/// The other instances' accounts, each read through its own account (their state folders are 0700),
/// for §18.4 check 4 and the duplicate number check.
fn other_accounts(instance: &Instance, host: &Host) -> Vec<(Instance, setup::BridgeAccount)> {
    host.instances().into_iter().filter(|other| other != instance).filter_map(|other| bridge_account_of(&other).map(|held| (other, held))).collect()
}

/// A setup that failed half-way leaves no half instance (§18.4): its unit, state and account go,
/// and the shared runtime stays if another instance uses it. Never `unregister`: the number may be
/// the owner's own, or another instance's.
fn abandon(instance: &Instance, host: &Host, linked: bool, made: &Made) {
    let others: Vec<Instance> = host.instances().into_iter().filter(|other| other != instance).collect();
    eprintln!("\nUndoing what this setup made for `{instance}`, so nothing half set up is left:");
    let arch = std::env::consts::ARCH;
    let mut plan = setup::remove_plan(instance, arch, None, true, &others);
    // Both go after the bridge is stopped and before its state is deleted.
    let unlock = made.lock.as_ref().map(|(number, _)| setup::unlock_step(instance, arch, number));
    let unbind = made.bound.as_ref().map(|(number, owner)| setup::unbind_step(number, owner));
    for (at, step) in unbind.iter().cloned().chain(unlock.iter().cloned()).enumerate() {
        plan.insert(1 + at, step);
    }
    for step in plan {
        // The `ragon web` device was never paired if setup stopped before pairing; a failure is fine.
        let mut command = step.command.clone();
        if step.root {
            command.insert(0, "sudo".to_string());
        }
        println!("🔑 {}", step.display());
        if let Err(output) = run_command(&command, None) {
            eprintln!("   ({})", output.trim());
            if let Some((number, owner)) = &made.bound
                && unbind.as_ref().is_some_and(|unbind| unbind.command == step.command)
            {
                eprintln!("Sign in as {owner} and remove Signal {number} on the Account page under Bindings.");
            }
            if let Some((number, pin)) = &made.lock
                && unlock.as_ref().is_some_and(|unlock| unlock.command == step.command)
            {
                keep_the_pin(number, pin);
                eprintln!("The bridge state was kept so you can recover the registration.");
                break;
            }
        }
    }
    if linked {
        eprintln!("If the phone shows a new linked device for this, remove it there too: Signal → Settings → Linked devices.");
    }
}

/// Setup and removal share the state directory's parent and the installed runtime.
fn lifecycle_lock(host: &Host, dry_run: bool) -> Result<Option<std::fs::File>, i32> {
    if dry_run {
        return Ok(None);
    }
    #[cfg(not(windows))]
    let file = std::fs::File::open(host.path("/var/lib"));
    // The alternate-root CLI exercises this path on Windows, where File::open
    // cannot open a directory. Keep one lock file for all lifecycle operations.
    #[cfg(windows)]
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(host.path("/var/lib/.ragon-signal-lifecycle.lock"));
    let file = file.map_err(|err| {
        eprintln!("❌ Could not open the Signal lifecycle lock: {err}");
        1
    })?;
    file.try_lock().map_err(|err| {
        eprintln!("❌ Could not lock Signal state (another Signal setup or removal may be active): {err}");
        1
    })?;
    Ok(Some(file))
}

fn run_setup(args: &[String], invocation: &Invocation) -> i32 {
    let host = &invocation.host;
    // Linked to the owner's own account by default (the user's choice); `--number`
    // registers a dedicated number instead.
    let number = flag(args, "--number");
    let linked = number.is_none();
    if let Some(number) = &number
        && !setup::valid_number(number)
    {
        eprintln!("{number} is not a number in international form, e.g. +15551234567.");
        return 2;
    }
    let dry_run = has(args, "--dry-run");
    let _lock = match lifecycle_lock(host, dry_run) {
        Ok(lock) => lock,
        Err(code) => return code,
    };
    let instance = match setup_instance(args, host) {
        Ok(instance) => instance,
        Err(code) => return code,
    };
    if let Err(err) = room_for_another(host) {
        eprintln!("❌ {err}");
        return 1;
    }
    let arch = std::env::consts::ARCH;
    let bridge = match bridge_binary(invocation) {
        Ok(path) => path,
        Err(code) => return code,
    };
    // A dry run starts nothing: it neither runs `ragon` nor reads another bridge through sudo.
    let port = if dry_run {
        flag(args, "--port").and_then(|p| p.parse().ok()).unwrap_or(3100)
    } else {
        if let Err(err) = setup::require_account(Path::new("ragon")) {
            eprintln!("❌ {err}");
            return 1;
        }
        match own_web_port(args) {
            Ok(port) => port,
            Err(err) => {
                eprintln!("❌ {err}");
                return 1;
            }
        }
    };
    let user = if dry_run { String::new() } else { current_user() };
    let work = setup::work_dir(&std::env::temp_dir(), "ragon-signal-setup");
    let account_exists = host.account_exists(&instance.account());
    let java_present = setup::java_home().join("bin/java").exists();
    let signal_cli_present = setup::signal_cli_program().exists() && (arch != "aarch64" || setup::native_dir().join("libsignal_jni.so").exists());
    let qrencode_present = ragon_safegit::programs::start("sh").args(["-c", "command -v qrencode"]).stdout(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    // The bridges already here run from the installed binary: it is replaced only when it differs.
    let others: Vec<Instance> = host.instances();
    let installed = setup::installed_bridge(&host.path(unit::BRIDGE_PATH), &bridge);
    let mut plan = setup::install_plan(&instance, &bridge, &work, arch, account_exists, java_present, signal_cli_present, linked && !qrencode_present, installed, &others);
    if !setup::tesseract_present() {
        plan.insert(usize::from(!account_exists), setup::ocr_step());
    }

    let named = if instance.is_first() { String::new() } else { format!(" `{instance}`") };
    match &number {
        Some(number) => println!("Ragon over Signal{named}: setup with its own number, {number}\n"),
        None => println!("Ragon over Signal{named}: setup linked to your own Signal account\n"),
    }
    println!("This installs signal-cli and a small bridge that runs as its own system account,");
    println!("`{}`, so the agent can never read the Signal keys. Every download is checked before it is", instance.account());
    println!("unpacked; signal-cli twice, by its pinned SHA-256 and by its maintainer's OpenPGP signature.");
    if !instance.is_first() {
        println!("signal-cli and Java are shared with the other bridges and fetched only if missing; this");
        println!("bridge's account, keys, unit and `ragon web` device ({}) are its own.", instance.device_name());
    }
    if installed == setup::InstalledBridge::Different && !others.is_empty() {
        println!("⚠️  The bridge binary installed here is another build than this one, and {} run{} from it: this", names(&others), if others.len() > 1 { "" } else { "s" });
        println!("   replaces it. `ragon signal setup --refresh` restarts them on it; until then a running one keeps the old.");
    }
    println!("It changes these things:\n");
    for step in &plan {
        if !step.what.is_empty() {
            println!("  • {}", step.what);
        }
        println!("      {}", step.display());
    }
    if linked {
        println!("\nThen it links the bridge to your Signal account as a new device (you scan a QR code");
        println!("with your phone), and you talk to Ragon in Note to Self. Read this first:");
        println!("  • A linked device can read every message your account receives from now on, and send as you.");
        println!("    signal-cli decrypts everything that arrives; the bridge acts on Note to Self only and drops");
        println!("    the rest without storing or answering it. Its keys are keys to your whole account. They");
        println!("    live in {} (0700, its own account),", instance.state_dir());
        println!("    out of the agent's reach. `ragon signal remove` deletes them.");
        println!("  • If your phone offers to transfer your message history, choose \"Don't transfer\".");
        println!("  • Ragon's replies in Note to Self start with {}so you can tell them from your notes.", crate::format::LINKED_MARKER);
    } else {
        println!("\nThen it registers the number with Signal (an SMS or voice code) and asks you to send a");
        println!("pairing code from your phone.");
    }
    println!("\nIt pairs the bridge with your `ragon web` and starts `{}`. The bridge connects to Signal's", instance.unit_name());
    println!("servers only, and acts only while the air gap is off.");
    if dry_run {
        println!("\n(A real run checks your Ragon account, that `ragon web` answers, and that no other bridge here holds the Signal account.)");
        return 0;
    }
    if prompt("\nGo ahead? [y/N]").to_ascii_lowercase() != "y" {
        println!("Nothing was changed.");
        return 1;
    }
    // The other bridges' settings are read through their own accounts (sudo), so only after the
    // owner has seen the plan and said yes; still before anything is changed.
    let others = other_accounts(&instance, host);
    if let Some((other, served)) = setup::serves_someone_else(&user, &others) {
        eprintln!("❌ The bridge `{other}` here answers with {served}'s agent. Bridges for several people on one node");
        eprintln!("   are not turned on yet (specs/DREAMFERENCE_RAGON_SIGNAL.md §18.7); every bridge here serves one user.");
        eprintln!("Nothing was changed.");
        return 1;
    }
    if let Some(number) = &number
        && let Some(holder) = setup::held_by(number, None, &others)
    {
        eprintln!("❌ {number} is already the bridge `{holder}`'s; one Signal account has one bridge. Nothing was changed.");
        return 1;
    }
    if let Err(err) = setup::make_work_dir(&work) {
        eprintln!("❌ Could not make the scratch folder {}: {err}. Nothing was changed.", work.display());
        return 1;
    }
    for step in &plan {
        println!("🔑 {}", step.display());
        let mut command = step.command.clone();
        if step.root {
            command.insert(0, "sudo".to_string());
        }
        if let Err(output) = run_command(&command, step.stdin.as_deref()) {
            eprintln!("❌ That step failed:\n{output}");
            let _ = std::fs::remove_dir_all(&work);
            abandon(&instance, host, false, &Made::default());
            return 1;
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    let mut made = Made::default();
    match finish_setup(&instance, host, args, number, port, &user, &mut made) {
        Ok(()) => 0,
        Err(Abandon { linked_device }) => {
            abandon(&instance, host, linked_device, &made);
            1
        }
    }
}

/// What `finish_setup` has done outside this machine, so that undoing the setup undoes it too.
#[derive(Default)]
struct Made {
    /// The registered number and the PIN of the registration lock set on it.
    lock: Option<(String, String)>,
    /// The Signal account the node now binds to the user.
    bound: Option<(String, String)>,
}

/// The lock is still on the number and its PIN is about to be deleted with the bridge's state.
fn keep_the_pin(number: &str, pin: &str) {
    eprintln!("⚠️  The registration lock PIN of {number} is {pin}. Keep it: registering the number again asks for it.");
}

/// Why `finish_setup` stopped: the instance is then removed again.
struct Abandon {
    /// Whether the phone already shows a linked device for it.
    linked_device: bool,
}

/// After the install: link or register, check that no other instance holds the account, pair
/// with the user's `ragon web`, write the settings and start the unit.
fn finish_setup(instance: &Instance, host: &Host, args: &[String], number: Option<String>, port: u16, user: &str, made: &mut Made) -> Result<(), Abandon> {
    let arch = std::env::consts::ARCH;
    let linked = number.is_none();
    let node = run_command(&["hostname".to_string()], None).unwrap_or_default().trim().to_string();
    let (account, own_uuid, own_device) = if let Some(number) = number {
        if !register(instance, arch, &number, has(args, "--voice"), &mut made.lock) {
            return Err(Abandon { linked_device: false });
        }
        (number, None, None)
    } else {
        match link(instance, arch, &node) {
            Some(linked) => linked,
            None => return Err(Abandon { linked_device: false }),
        }
    };
    // §18.4 check 4: one Signal account, one bridge.
    if let Some(holder) = setup::held_by(&account, own_uuid.as_deref(), &other_accounts(instance, host)) {
        eprintln!("❌ {account} is already linked to the bridge `{holder}` on this node; one Signal account has one bridge.");
        return Err(Abandon { linked_device: linked });
    }
    if linked {
        set_note_to_self_timer(instance, arch, &account);
    }

    let binding = match account_binding(&account) {
        Ok(binding) => binding,
        Err(()) => return Err(Abandon { linked_device: linked }),
    };
    let Some(owner) = serde_json::from_str::<serde_json::Value>(&binding).ok()
        .and_then(|value| state::AccountBinding::from_json(&value))
        .filter(|binding| binding.identity == account)
        .map(|binding| binding.username)
    else {
        eprintln!("❌ The binding response was invalid. Check the original Ragon account under Bindings.");
        return Err(Abandon { linked_device: linked });
    };
    made.bound = Some((account.clone(), owner));
    let bridge_bin = unit::BRIDGE_PATH.to_string();
    let state_dir = instance.state_dir();
    let mut init = vec![
        bridge_bin.clone(),
        "init".into(),
        "--state".into(),
        state_dir.clone(),
        "--account".into(),
        account.clone(),
        "--node".into(),
        node,
        "--port".into(),
        port.to_string(),
        "--signal-cli".into(),
        setup::signal_cli_program().to_string_lossy().into_owned(),
        "--version".into(),
        setup::SIGNAL_CLI_VERSION.into(),
        "--instance".into(),
        instance.name().to_string(),
    ];
    if !user.is_empty() {
        init.extend(["--user".into(), user.to_string()]);
    }
    if let (Some(uuid), Some(device)) = (&own_uuid, own_device) {
        init.extend(["--linked".into(), "--own-uuid".into(), uuid.clone(), "--own-device".into(), device.to_string()]);
    }
    for (key, value) in setup::signal_cli_env(arch) {
        init.push("--env".into());
        init.push(format!("{key}={value}"));
    }
    if let Err(output) = run_command(&setup::as_bridge(instance, &init), None) {
        eprintln!("❌ {output}");
        return Err(Abandon { linked_device: linked });
    }
    let bind = [bridge_bin.clone(), "account-bind".into(), "--state".into(), state_dir.clone()];
    if let Err(output) = run_command(&setup::as_bridge(instance, &bind), Some(&format!("{binding}\n"))) {
        eprintln!("❌ {output}");
        return Err(Abandon { linked_device: linked });
    }
    let unit_name = instance.unit_name();
    if linked {
        if systemctl(&["enable", "--now", &unit_name]) != 0 {
            eprintln!("❌ The unit did not start: `journalctl -u {unit_name}`.");
            return Err(Abandon { linked_device: true });
        }
        println!("\n✅ Linked. In Signal, open Note to Self and write /help. Ragon's replies start with {}", crate::format::LINKED_MARKER);
        return Ok(());
    }
    let owner_code = match run_command(&setup::as_bridge(instance, &[bridge_bin, "bind".into(), "--state".into(), state_dir]), None) {
        Ok(output) => output.trim().to_string(),
        Err(output) => {
            eprintln!("❌ {output}");
            return Err(Abandon { linked_device: false });
        }
    };
    if systemctl(&["enable", "--now", &unit_name]) != 0 {
        eprintln!("❌ The unit did not start: `journalctl -u {unit_name}`.");
        return Err(Abandon { linked_device: false });
    }
    println!("\n📱 From your phone, send this code to {account} in Signal within ten minutes:\n\n      {owner_code}\n");
    println!("The first account to send it becomes Ragon's owner; anyone else is ignored.");
    let deadline = std::time::Instant::now() + Duration::from_millis(gate::BINDING_MS);
    while std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(3));
        let paired = host.status_of(instance).and_then(|v| v.get("ownerPaired").and_then(serde_json::Value::as_bool)).unwrap_or(false);
        if paired {
            println!("✅ Paired. Ask Ragon anything from Signal; /help lists the commands.");
            return Ok(());
        }
    }
    // The bridge is set up and running; only the owner's code is missing, so it stays.
    println!("⚠️  No code arrived in ten minutes. Run `sudo -u {} {} bind --state {}` for a new one, then restart the unit.", instance.account(), unit::BRIDGE_PATH, instance.state_dir());
    Ok(())
}

/// `ragon pair signal` runs on the terminal to ask for the user's password. The account binding
/// comes back through a private file in this user's scratch directory, removed at once.
fn account_binding(number: &str) -> Result<String, ()> {
    account_binding_with(Path::new("ragon"), number, &std::env::temp_dir())
}

pub(crate) fn account_binding_with(program: &Path, number: &str, parent: &Path) -> Result<String, ()> {
    let dir = setup::work_dir(parent, "ragon-signal-bind");
    if let Err(err) = setup::make_work_dir(&dir) {
        eprintln!("❌ {}: {err}", dir.display());
        return Err(());
    }
    let file = dir.join("binding.json");
    let status = ragon_safegit::programs::given(program).and_then(|mut command| command.args(["pair", "signal", "--identity", number, "--out"]).arg(&file).status());
    let text = std::fs::read_to_string(&file).ok();
    let _ = std::fs::remove_dir_all(&dir);
    let code = status.ok().and_then(|s| s.code());
    if code == Some(setup::PAIR_NO_ACCOUNTS) {
        eprintln!("❌ {}", setup::ACCOUNT_REQUIRED);
    }
    setup::binding_outcome(code, text)
}

/// Dedicated mode: registers the number (a CAPTCHA if Signal wants one, then the SMS or voice
/// code), sets the registration lock, the profile name, and number discovery off.
fn register(instance: &Instance, arch: &str, number: &str, voice: bool, lock: &mut Option<(String, String)>) -> bool {
    let mut register: Vec<&str> = vec!["register"];
    if voice {
        register.push("--voice");
    }
    let mut result = run_command(&setup::signal_cli_command(instance, arch, number, &register), None);
    if let Err(output) = &result
        && output.to_ascii_lowercase().contains("captcha")
    {
        println!("\nSignal asks for a CAPTCHA. Open https://signalcaptchas.org/registration/generate.html,");
        println!("solve it, then right-click \"Open Signal\" and copy the link (it starts with signalcaptcha://).");
        let Some(token) = setup::captcha_token(&prompt("Paste the link:")) else {
            eprintln!("That is not a signalcaptcha:// link.");
            return false;
        };
        let mut again = register.clone();
        again.extend(["--captcha", token.as_str()]);
        result = run_command(&setup::signal_cli_command(instance, arch, number, &again), None);
    }
    if let Err(output) = result {
        eprintln!("❌ Signal refused the registration:\n{output}");
        return false;
    }
    let code = prompt(&format!("Signal sent a code to {number}. Type it:"));
    if let Err(output) = run_command(&setup::signal_cli_command(instance, arch, number, &["verify", code.trim()]), None) {
        eprintln!("❌ The code was not accepted:\n{output}");
        return false;
    }
    let pin = format!("{:08}", rand::random_range(0..100_000_000u32));
    let pin_path = format!("{}/pin", instance.state_dir());
    if let Err(output) = run_command(&setup::as_bridge(instance, &["sh".to_string(), "-c".to_string(), format!("umask 077; cat > {pin_path}")]), Some(&pin)) {
        eprintln!("❌ Could not save the registration lock PIN: {output}");
        return false;
    }
    // Noted before `setPin`: a call that reports a failure may still have set the lock.
    *lock = Some((number.to_string(), pin.clone()));
    for (what, args) in [
        ("registration lock", vec!["setPin", pin.as_str()]),
        ("profile name", vec!["updateProfile", "--given-name", "Ragon"]),
        ("number discovery off", vec!["updateAccount", "--discoverable-by-number", "false"]),
    ] {
        if let Err(output) = run_command(&setup::signal_cli_command(instance, arch, number, &args), None) {
            eprintln!("⚠️  Could not set the {what}: {output}");
        }
    }
    true
}

/// Linked mode: `signal-cli link`, its QR code shown here, until the phone has scanned it. Returns
/// the account's number, its id and this device's id.
fn link(instance: &Instance, arch: &str, node: &str) -> Option<(String, Option<String>, Option<u64>)> {
    let name = instance.link_name(node);
    let command = setup::signal_cli_bare(instance, arch, &["link", "-n", &name]);
    let mut child = match ragon_safegit::programs::given(&command[0]).and_then(|mut start| start.args(&command[1..]).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()) {
        Ok(child) => child,
        Err(err) => {
            eprintln!("❌ Could not start signal-cli: {err}");
            return None;
        }
    };
    let stdout = child.stdout.take()?;
    let mut number = None;
    for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
        if line.starts_with("sgnl://") {
            println!("\nOn your phone: Signal → Settings → Linked devices → Link new device, and scan:\n");
            let shown = ragon_safegit::programs::start("qrencode").args(["-t", "ANSIUTF8", "-m", "2", &line]).status().map(|s| s.success()).unwrap_or(false);
            if !shown {
                println!("(qrencode is not installed; make a QR code of this link with any tool:)");
            }
            println!("{line}\n");
            println!("If the phone offers to transfer your message history, choose \"Don't transfer\".");
            println!("Waiting for the phone…");
        } else if let Some(associated) = setup::associated_number(&line) {
            number = Some(associated);
        }
    }
    let _ = child.wait();
    let Some(number) = number else {
        eprintln!("❌ The link was not completed (it times out after a few minutes; run setup again).");
        return None;
    };
    println!("✅ Linked to {number}.");
    let aci = run_command(&setup::signal_cli_bare(instance, arch, &["-o", "json", "listAccounts"]), None).ok().and_then(|out| setup::account_aci(&out, &number));
    let device = run_command(&setup::signal_cli_command(instance, arch, &number, &["listDevices"]), None).ok().and_then(|out| setup::this_device(&out));
    if aci.is_none() || device.is_none() {
        eprintln!("❌ signal-cli did not say this account's id or this device's number.");
        return None;
    }
    Some((number, aci, device))
}

/// Note to Self has one disappearing-message timer, shared by the owner's own notes and
/// Ragon's replies, and it reaches every device of the account (§4.2). Set only with consent.
fn set_note_to_self_timer(instance: &Instance, arch: &str, number: &str) {
    println!("\nDisappearing messages: Ragon's replies can disappear after a week, so code and mail");
    println!("shown in them don't stay on your phone. Note to Self has one timer for the whole");
    println!("conversation: your own notes written there from now on would disappear after a week too");
    println!("(notes already there stay), on every device. You can change it on the phone at any time.");
    if prompt("Set Note to Self to disappear after one week? [Y/n]").to_ascii_lowercase() == "n" {
        println!("Left as it is.");
        return;
    }
    let seconds = 7 * 24 * 3600;
    match run_command(&setup::signal_cli_command(instance, arch, number, &["updateContact", number, "--expiration", &seconds.to_string()]), None) {
        Ok(_) => println!("✅ Note to Self now disappears after one week."),
        Err(output) => eprintln!("⚠️  Could not set it ({output}); set it on the phone: Note to Self → the name at the top → Disappearing messages."),
    }
}

/// An instance's settings, read through its own account (the state folder is 0700).
fn bridge_account_of(instance: &Instance) -> Option<setup::BridgeAccount> {
    let output = run_command(&setup::as_bridge(instance, &[unit::BRIDGE_PATH.to_string(), "account".to_string(), "--state".to_string(), instance.state_dir()]), None).ok()?;
    setup::parse_bridge_account(&output)
}

/// The file names in the instance's private state folder, or `None` when they cannot be read.
fn state_files(instance: &Instance) -> Option<Vec<String>> {
    let command = setup::as_bridge(instance, &["ls".to_string(), "-A".to_string(), instance.state_dir()]);
    Some(run_command(&command, None).ok()?.lines().map(str::to_string).collect())
}

/// What the installed bridge knows about how `number` signs in, or `None` when it may hold a
/// binding that cannot be read: removing the state would then lose it. The installed copy is renewed
/// only by `setup --refresh`, so it can be one without `credential --strict`; the same checks are
/// then made here.
fn removal_credential(instance: &Instance, number: &str) -> Option<crate::migrate::Credential> {
    let mut command = setup::as_bridge(instance, &[unit::BRIDGE_PATH.into(), "credential".into(), "--state".into(), instance.state_dir(), "--strict".into()]);
    let (output, old) = match run_command(&command, None) {
        Ok(output) => (output, false),
        Err(refusal) if refusal.contains("`ragon signal credential` takes no `--strict`") => {
            command.pop();
            (run_command(&command, None).ok()?, true)
        }
        // Releases up to 0.9.9 have no `credential` at all and print only the usage. They never
        // bound a bridge to an account, so only a binding file would be a reason to keep the state.
        Err(answer) if answer.lines().any(|line| line.starts_with("Usage: ragon signal ")) => {
            let bound = state_files(instance)?.iter().any(|file| file == "binding.json");
            return (!bound).then(|| crate::migrate::Credential { bound_to: None, binding_generation: None, cookie: true, number: number.to_string(), port: 0 });
        }
        Err(_) => return None,
    };
    let credential = crate::migrate::Credential::parse(&output).filter(|credential| credential.number == number)?;
    if old {
        // The old command reports an unreadable binding as none, and any number's binding as this one's.
        let answer: serde_json::Value = serde_json::from_str(output.lines().rev().find(|line| line.trim_start().starts_with('{'))?).ok()?;
        match answer.pointer("/binding/identity").and_then(serde_json::Value::as_str) {
            Some(identity) if identity != number => return None,
            None if state_files(instance)?.iter().any(|file| file == "binding.json") => return None,
            _ => (),
        }
    }
    Some(credential)
}

fn run_remove(args: &[String], host: &Host) -> i32 {
    let dry_run = has(args, "--dry-run");
    let _lock = match lifecycle_lock(host, dry_run) {
        Ok(lock) => lock,
        Err(code) => return code,
    };
    let instance = match chosen_present(args, host, true) {
        Ok(instance) => instance,
        Err(code) => return code,
    };
    let others: Vec<Instance> = host.instances().into_iter().filter(|other| *other != instance).collect();
    let arch = std::env::consts::ARCH;
    let state_dir = instance.state_dir();
    let mut found = None;
    let mut credential = None;
    if !dry_run {
        match std::fs::symlink_metadata(host.path(&state_dir)) {
            Ok(_) => match bridge_account_of(&instance) {
                Some(account) => {
                    if let Err(err) = setup::may_act(&instance, account.user.as_deref(), &current_user()) {
                        eprintln!("❌ {err}");
                        return 1;
                    }
                    credential = removal_credential(&instance, &account.number);
                    if credential.is_none() {
                        eprintln!("❌ Could not read the bridge credential. Its state was kept.");
                        return 1;
                    }
                    found = Some(account);
                }
                // A setup killed before the settings were written left nothing that names the
                // number: it goes, unless it holds what only those settings could be used with.
                None => match state_files(&instance) {
                    Some(files) if !files.iter().any(|file| ["bridge.json", "binding.json", "pin"].contains(&file.as_str())) => (),
                    files => {
                        eprintln!("❌ Could not read the bridge settings. Its state was kept.");
                        if files.is_some_and(|files| files.iter().any(|file| file == "pin")) {
                            eprintln!("A registration lock PIN is in {state_dir}/pin.");
                        }
                        return 1;
                    }
                },
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
            Err(err) => {
                eprintln!("❌ Could not inspect the bridge state: {err}");
                return 1;
            }
        }
    }
    let linked = found.as_ref().is_none_or(|found| found.linked);
    let account = found.as_ref().map(|found| found.number.as_str());
    let unlock = account.filter(|_| !linked).map(|account| setup::unlock_step(&instance, arch, account));
    let unbind = credential.as_ref().and_then(|credential| credential.bound_to.as_ref().map(|owner| setup::unbind_step(&credential.number, owner)));
    let mut plan = setup::remove_plan(&instance, arch, account, linked, &others);
    if let Some(step) = &unbind {
        if credential.as_ref().is_some_and(|credential| !credential.cookie) {
            plan.retain(|step| !step.command.starts_with(&["ragon", "web", "revoke"].map(String::from)));
        }
        // Check the binding owner before changing the Signal registration.
        plan.insert(1, step.clone());
    }
    let which = if instance.is_first() && others.is_empty() { String::new() } else { format!(" (the bridge `{instance}`)") };
    println!("This removes Ragon over Signal{which} from this machine. Your Ask threads stay. It runs:\n");
    for step in &plan {
        if !step.what.is_empty() {
            println!("  • {}", step.what);
        }
        println!("      {}", step.display());
    }
    if !others.is_empty() {
        println!("\nThe other bridges ({}) and the signal-cli they share stay.", names(&others));
    }
    if linked {
        println!("\nLinked to your own account: on your phone, also open Signal → Settings → Linked devices and");
        let device = if instance.is_first() { "Ragon".to_string() } else { format!("Ragon (…, {instance})") };
        println!("unlink \"{device}\". Your account itself is never unregistered by this.");
    }
    if dry_run {
        println!("\n(With its own number, a real removal also takes that number off Signal with `unregister`.)");
        return 0;
    }
    if prompt("\nRemove it? [y/N]").to_ascii_lowercase() != "y" {
        println!("Nothing was changed.");
        return 1;
    }
    let mut failed = false;
    for (index, step) in plan.iter().enumerate() {
        let mut command = step.command.clone();
        if step.root {
            command.insert(0, "sudo".to_string());
        }
        if let Err(output) = run_command(&command, None) {
            // A bridge that signs in with an account binding never had a `ragon web` device.
            if step.command.starts_with(&["ragon", "web", "revoke"].map(String::from)) && output.contains("No paired device is called") {
                continue;
            }
            eprintln!("⚠️  {} failed:\n{output}", step.display());
            failed = true;
            if unlock.as_ref().is_some_and(|unlock| unlock.command == step.command) {
                let pin = [String::from("cat"), format!("{}/pin", instance.state_dir())];
                if let Some(number) = account
                    && let Ok(pin) = run_command(&setup::as_bridge(&instance, &pin), None)
                    && !pin.trim().is_empty()
                {
                    keep_the_pin(number, pin.trim());
                }
                eprintln!("The bridge state was kept so you can recover the registration.");
                return 1;
            }
            if index == 0 || unbind.as_ref().is_some_and(|unbind| unbind.command == step.command) {
                eprintln!("The bridge state was kept. Resolve the error and retry removal.");
                return 1;
            }
        }
    }
    if failed { 1 } else { 0 }
}

/// `trust`, as the user the instance serves: stops the bridge, runs `trust-owner` as its account,
/// starts it again.
fn run_trust(instance: &Instance) -> i32 {
    if let Some(found) = bridge_account_of(instance)
        && let Err(err) = setup::may_act(instance, found.user.as_deref(), &current_user())
    {
        eprintln!("❌ {err}");
        return 1;
    }
    let unit_name = instance.unit_name();
    if systemctl(&["stop", &unit_name]) != 0 {
        return 1;
    }
    let status = ragon_safegit::programs::start("sudo")
        .args(["-u", &instance.account(), unit::BRIDGE_PATH, "trust-owner", "--state", &instance.state_dir()])
        .status()
        .map(|s| s.code().unwrap_or(1))
        .unwrap_or(1);
    let started = systemctl(&["start", &unit_name]);
    if status == 0 && started == 0 { 0 } else { 1 }
}

/// `delivery`: shows how this bridge delivers a turn, or sets it (`messages`, the default: every
/// update a new message; `edit`: one message edited as the answer grows, §19.8) and restarts the
/// bridge so it takes effect. The setting lives in the bridge's own bridge.json, so the bridge's
/// account writes it (`delivery-set`).
fn run_delivery(args: &[String], host: &Host) -> i32 {
    let value = args.iter().find(|a| !a.starts_with("--") && Some(a.as_str()) != flag(args, "--name").as_deref());
    if let Some(value) = value
        && Delivery::parse(value).is_none()
    {
        eprintln!("`ragon signal delivery` takes messages or edit, not `{value}`.\n{USAGE}");
        return 2;
    }
    let instance = match chosen_present(args, host, false) {
        Ok(instance) => instance,
        Err(code) => return code,
    };
    if let Some(found) = bridge_account_of(&instance)
        && let Err(err) = setup::may_act(&instance, found.user.as_deref(), &current_user())
    {
        eprintln!("❌ {err}");
        return 1;
    }
    let mut command = ragon_safegit::programs::start("sudo");
    command.args(["-u", &instance.account(), unit::BRIDGE_PATH, "delivery-set", "--state", &instance.state_dir()]);
    let Some(value) = value else {
        return command.status().map(|s| s.code().unwrap_or(1)).unwrap_or(1);
    };
    command.arg(value);
    if command.status().map(|s| s.code().unwrap_or(1)).unwrap_or(1) != 0 {
        return 1;
    }
    systemctl(&["restart", &instance.unit_name()])
}

/// Runs as the bridge's account: prints the delivery mode, or sets it in bridge.json.
fn run_delivery_set(args: &[String]) -> i32 {
    let state_dir = PathBuf::from(flag(args, "--state").unwrap_or_else(|| unit::STATE_DIR.to_string()));
    let mut config = match Config::load(&state_dir) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };
    let value = args.iter().enumerate().find(|(i, a)| !a.starts_with("--") && (*i == 0 || args[*i - 1] != "--state")).map(|(_, a)| a.as_str());
    match value {
        None => println!("delivery: {}", config.delivery.name()),
        Some(value) => {
            let Some(delivery) = Delivery::parse(value) else {
                eprintln!("delivery is messages or edit, not `{value}`");
                return 2;
            };
            config.delivery = delivery;
            if let Err(err) = config.save(&state_dir) {
                eprintln!("Could not write bridge.json: {err}");
                return 1;
            }
            println!("delivery: {}", delivery.name());
        }
    }
    0
}

/// The words of a command line that are not flags or flag values.
fn positionals<'a>(args: &'a [String], valued: &[&str]) -> Vec<&'a str> {
    let mut words = Vec::new();
    let mut skip = false;
    for word in args {
        if skip {
            skip = false;
        } else if valued.contains(&word.as_str()) {
            skip = true;
        } else if !word.starts_with("--") {
            words.push(word.as_str());
        }
    }
    words
}

/// What `ragon signal group allow` prints and asks (GR-S1, MESSENGER_GROUPS §6.1): the three points
/// of the risk the owner accepted, then a typed `yes`. True only for exactly that word.
pub fn confirm_group_risk(input: &mut impl BufRead, out: &mut impl Write) -> bool {
    let _ = writeln!(out, "Signal groups run through your own account. Before the first group is allowed, read this:\n\n{}", crate::groups::NOTICE);
    let _ = write!(out, "\n{}", crate::groups::CONFIRM_QUESTION);
    let _ = out.flush();
    let mut line = String::new();
    input.read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("yes")
}

/// `ragon signal group allow|disallow|list|member add|member remove …` (GR7): what the owner types.
/// Allowing a group prints the §6.1 notice and needs a typed `yes`; the change itself is made by
/// the bridge's own account (`group-set`), which refuses an allow that was not confirmed.
fn run_group(args: &[String], host: &Host, input: &mut impl BufRead) -> i32 {
    let words = positionals(args, &["--name", "--label"]);
    let (change, rest): (&str, &[&str]) = match words.as_slice() {
        ["allow", rest @ ..] if rest.len() == 1 => ("allow", rest),
        ["disallow", rest @ ..] if rest.len() == 1 => ("disallow", rest),
        ["list"] => ("list", &[]),
        ["member", "add", rest @ ..] if rest.len() == 2 => ("member-add", rest),
        ["member", "remove", rest @ ..] if rest.len() == 2 => ("member-remove", rest),
        _ => {
            eprintln!("Usage: ragon signal group allow GROUP-ID [--label NAME] | disallow GROUP-ID | list | member add GROUP-ID USER-ID | member remove GROUP-ID USER-ID [--name NAME]");
            return 2;
        }
    };
    let instance = match chosen_present(args, host, false) {
        Ok(instance) => instance,
        Err(code) => return code,
    };
    if let Some(found) = bridge_account_of(&instance)
        && let Err(err) = setup::may_act(&instance, found.user.as_deref(), &current_user())
    {
        eprintln!("❌ {err}");
        return 1;
    }
    if change == "allow" && !confirm_group_risk(input, &mut std::io::stdout()) {
        eprintln!("\nNot allowed: nothing was changed.");
        return 1;
    }
    let mut command = ragon_safegit::programs::start("sudo");
    command.args(["-u", &instance.account(), unit::BRIDGE_PATH, "group-set", "--state", &instance.state_dir(), change]);
    command.args(rest);
    if let Some(label) = flag(args, "--label") {
        command.args(["--label", &label]);
    }
    if change == "allow" {
        command.arg("--confirmed");
    }
    command.status().map(|s| s.code().unwrap_or(1)).unwrap_or(1)
}

/// Runs as the bridge's account: the group changes. Linked mode only (a dedicated number is in none
/// of the owner's groups), and an allow only with `--confirmed`, which `group allow` passes after
/// the typed `yes`. The change takes effect with the next group message; no restart.
fn run_group_set(args: &[String]) -> i32 {
    let state_dir = state_flag(args);
    let words = positionals(args, &["--state", "--label"]);
    let linked = Config::load(&state_dir).is_ok_and(|config| matches!(config.mode, Mode::Linked { .. }));
    if !linked && words.first() != Some(&"list") {
        eprintln!("Signal groups need the linked mode: the bridge must be a linked device of your own account.");
        return 1;
    }
    let label = flag(args, "--label").unwrap_or_default();
    let change = match words.as_slice() {
        ["list"] => {
            for (id, group) in crate::groups::Groups::load(&state_dir).list() {
                println!("{id}\t{}\t{} named member(s)", group.name, group.members.len());
            }
            return 0;
        }
        ["allow", group] if has(args, "--confirmed") => crate::groups::Change::Allow { group, name: &label },
        ["allow", _] => {
            eprintln!("A group is only allowed after the §6.1 notice is confirmed: use `ragon signal group allow`.");
            return 2;
        }
        ["disallow", group] => crate::groups::Change::Disallow { group },
        ["member-add", group, user] => crate::groups::Change::AddMember { group, user },
        ["member-remove", group, user] => crate::groups::Change::RemoveMember { group, user },
        _ => {
            eprintln!("group-set: allow ID | disallow ID | member-add ID USER | member-remove ID USER | list");
            return 2;
        }
    };
    match crate::groups::Groups::apply(&state_dir, &change) {
        Ok(true) => {
            println!("done");
            0
        }
        Ok(false) => {
            eprintln!("nothing changed (already so, an unknown group, or not an id)");
            1
        }
        Err(err) => {
            eprintln!("could not save the groups: {err}");
            1
        }
    }
}

/// §5.3 on the bridge's data: shows the owner's current safety number, and after the user has
/// compared it with their phone, trusts that key and records its fingerprint.
fn run_trust_owner(args: &[String]) -> i32 {
    let state_dir = PathBuf::from(flag(args, "--state").unwrap_or_else(|| unit::STATE_DIR.to_string()));
    let mut config = match Config::load(&state_dir) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };
    if let Mode::Linked { .. } = config.mode {
        println!("Linked to your own account, there is no safety number to trust: if the account is registered");
        println!("again, Signal unlinks this device, and `ragon signal setup` links it anew.");
        return 0;
    }
    let Some(owner) = config.owner.clone() else {
        eprintln!("No owner is paired yet; `ragon signal setup` pairs one.");
        return 1;
    };
    let base = |extra: &[&str]| -> Vec<String> {
        let mut command = vec!["env".to_string()];
        command.extend(config.signal_cli_env.iter().map(|(k, v)| format!("{k}={v}")));
        command.push(config.signal_cli.to_string_lossy().into_owned());
        command.extend(["--config".to_string(), state_dir.join("signal-cli").to_string_lossy().into_owned(), "-o".to_string(), "json".to_string()]);
        command.extend(["-a".to_string(), config.account.clone()]);
        command.extend(extra.iter().map(|s| s.to_string()));
        command
    };
    let identities = match run_command(&base(&["listIdentities", "-n", &owner.aci]), None) {
        Ok(output) => serde_json::from_str::<serde_json::Value>(output.trim()).unwrap_or_default(),
        Err(output) => {
            eprintln!("❌ {output}");
            return 1;
        }
    };
    let Some(current) = identities.as_array().and_then(|list| list.iter().find(|i| i.get("uuid").and_then(|u| u.as_str()) == Some(owner.aci.as_str()))) else {
        eprintln!("signal-cli knows no key for the owner.");
        return 1;
    };
    let safety = current.get("safetyNumber").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let fingerprint = current.get("fingerprint").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    if fingerprint == owner.fingerprint {
        println!("The owner's key has not changed; nothing to do.");
        return 0;
    }
    println!("The owner's safety number is now:\n\n    {safety}\n");
    println!("On your phone: Signal → the conversation with Ragon → View safety number.");
    if prompt("Do the numbers match? [y/N]").to_ascii_lowercase() != "y" {
        println!("Not trusted. Messages from that account stay refused.");
        return 1;
    }
    if let Err(output) = run_command(&base(&["trust", &owner.aci, "-v", &safety]), None) {
        eprintln!("❌ {output}");
        return 1;
    }
    config.owner = Some(gate::Owner { aci: owner.aci, fingerprint });
    match config.save(&state_dir) {
        Ok(()) => {
            println!("✅ Trusted. The bridge accepts the owner's messages again.");
            0
        }
        Err(err) => {
            eprintln!("Could not write bridge.json: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The argv `ragon web`'s Admin actions run (`dreamference/admin/signal_server_actions.py`; its
    /// Python test asserts the same fixture), parsed by the real `ragon signal` parser: every command
    /// is known (a bogus flag is refused only for a command with an argument table) and every flag is
    /// one that command takes.
    #[test]
    fn admin_argv_is_accepted_by_the_real_parser() {
        let cases: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/admin_argv.json")).unwrap();
        let cases = cases.as_array().unwrap();
        assert!(cases.len() >= 6);
        for case in cases {
            let argv: Vec<String> = case["argv"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect();
            let (command, rest) = (argv[0].as_str(), &argv[1..]);
            assert!(validate_arguments(command, rest).is_ok(), "{argv:?}");
            let mut probe = rest.to_vec();
            probe.push("--no-such-flag".to_string());
            assert!(
                matches!(validate_arguments(command, &probe), Err(ArgumentError::Invalid(_))),
                "`{command}` is not a command of `ragon signal`"
            );
        }
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    /// A node of its own for one test: state folders, system accounts, unit files and memory in a
    /// scratch folder, so no test ever sees (or acts on) a real bridge.
    struct Node(PathBuf);

    impl Drop for Node {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Node {
        fn new(tag: &str) -> Node {
            // Two tests may share a tag in one process: a counter keeps their folders apart.
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("ragon-signal-node-{tag}-{}-{serial}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for dir in ["var/lib", "etc/systemd/system/multi-user.target.wants", "proc", "run"] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
            std::fs::write(root.join("etc/passwd"), "root:x:0:0::/root:/bin/bash\n").unwrap();
            std::fs::write(root.join("proc/meminfo"), "MemTotal: 127535892 kB\nMemAvailable: 40000000 kB\n").unwrap();
            // Unrelated folders are not bridges.
            std::fs::create_dir_all(root.join("var/lib/ragon-chat")).unwrap();
            std::fs::create_dir_all(root.join("var/lib/ragon-signalx")).unwrap();
            Node(root)
        }

        /// An instance as setup leaves it: its state folder and its account.
        fn with(self, name: &str) -> Node {
            let instance = Instance::parse(name).unwrap();
            std::fs::create_dir_all(self.0.join(instance.state_dir().trim_start_matches('/'))).unwrap();
            self.account(&instance.account())
        }

        fn account(self, account: &str) -> Node {
            let passwd = self.0.join("etc/passwd");
            let text = std::fs::read_to_string(&passwd).unwrap() + &format!("{account}:x:990:990::/nonexistent:/usr/sbin/nologin\n");
            std::fs::write(passwd, text).unwrap();
            self
        }

        fn memory_kib(self, available: u64) -> Node {
            std::fs::write(self.0.join("proc/meminfo"), format!("MemAvailable: {available} kB\n")).unwrap();
            self
        }

        fn host(&self) -> Host {
            Host { root: self.0.clone() }
        }

        fn invocation(&self) -> Invocation {
            Invocation { bridge: std::env::current_exe().ok(), bridge_commands: false, host: self.host(), home: None, service_home: None }
        }
    }

    #[test]
    fn every_command_refuses_an_unknown_flag_and_a_stray_word() {
        let node = Node::new("command-arguments");
        let invocation = Invocation { bridge_commands: true, ..node.invocation() };
        let commands = [
            "serve", "init", "retool", "bind", "trust-owner", "account", "verify-signal-cli", "trust", "start", "stop", "unit",
            "status", "remove", "setup",
        ];
        for command in commands {
            for extra in ["--bogus-flag", "stray"] {
                assert_eq!(run(&args(&[command, extra]), &invocation), 2, "{command} {extra}");
                assert_eq!(run(&args(&[command, "--dry-run", extra]), &invocation), 2, "{command} --dry-run {extra}");
            }
        }
        assert_eq!(run(&args(&["setup", "--refresh", "--bogus-flag"]), &invocation), 2);
        assert!(validate_arguments("remove", &args(&["--name"])).is_err(), "a flag with no value");
        assert!(validate_arguments("remove", &args(&["--name", "work", "--dry-run"])).is_ok());
        assert!(validate_arguments("setup", &args(&["--number", "+15551234567", "--voice", "--port", "3100"])).is_ok());
        assert!(validate_arguments("delivery", &args(&["edit", "--name", "work"])).is_ok(), "the mode is a word");
        assert!(validate_arguments("delivery", &args(&["--bogus-flag"])).is_err());
        assert_eq!(run(&args(&["delivery", "stream"]), &invocation_for_delivery()), 2, "only messages or edit");
    }

    fn invocation_for_delivery() -> Invocation {
        Node::new("delivery").with("work").invocation()
    }

    #[test]
    fn ragon_signal_refuses_the_bridges_own_commands() {
        let node = Node::new("own");
        let from_ragon = Invocation { bridge: None, ..node.invocation() };
        for command in BRIDGE_COMMANDS {
            assert_eq!(run(&args(&[command, "--state", "/nonexistent"]), &from_ragon), 2, "{command}");
        }
    }

    #[test]
    fn setup_without_the_bridge_binary_says_how_to_get_it_and_changes_nothing() {
        let node = Node::new("missing");
        let missing = Invocation { bridge: Some(PathBuf::from("/nonexistent/ragon-signal")), ..node.invocation() };
        assert_eq!(run(&args(&["setup", "--dry-run"]), &missing), 1);
        assert_eq!(run(&args(&["setup", "--refresh", "--dry-run"]), &missing), 1);
        let none = Invocation { bridge: None, ..node.invocation() };
        assert_eq!(run(&args(&["setup", "--dry-run"]), &none), 1);
    }

    #[test]
    fn a_dry_run_with_the_binary_present_only_prints() {
        let node = Node::new("dry");
        let present = node.invocation();
        assert_eq!(run(&args(&["setup", "--dry-run"]), &present), 0);
        assert_eq!(run(&args(&["setup", "--refresh", "--dry-run"]), &present), 0);
        // No bridge here: nothing to remove, so no removal plan either.
        assert_eq!(run(&args(&["remove", "--dry-run"]), &present), 2);
        assert_eq!(run(&args(&["unknown"]), &present), 2);
        assert_eq!(run(&args(&["help"]), &present), 0);
        // Nothing was made.
        assert!(node.host().instances().is_empty());
    }

    #[test]
    fn setup_is_refused_on_a_paired_node_and_unchanged_on_a_single_box_and_the_primary() {
        let node = Node::new("role").with("default");
        let home = node.0.join("home");
        let role = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(role.parent().unwrap()).unwrap();
        let invocation = Invocation { home: Some(home), ..node.invocation() };
        let setup = args(&["setup", "--name", "work", "--dry-run"]);
        assert_eq!(run(&setup, &invocation), 0, "no role file: a single box");
        std::fs::write(&role, r#"{"auth": "primary"}"#).unwrap();
        assert_eq!(run(&setup, &invocation), 0, "the primary");
        std::fs::write(&role, r#"{"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#).unwrap();
        assert_eq!(run(&setup, &invocation), 2);
        assert_eq!(run(&args(&["setup", "--refresh", "--dry-run"]), &invocation), 2);
        assert_eq!(run(&args(&["start"]), &invocation), 2);
        assert_eq!(run(&args(&["help"]), &invocation), 0);
    }

    #[test]
    fn instances_are_found_by_their_state_folders_default_first() {
        let node = Node::new("list").with("work").with("default").with("home");
        let found: Vec<String> = node.host().instances().iter().map(|i| i.name().to_string()).collect();
        assert_eq!(found, ["default", "home", "work"]);
        assert!(node.host().account_exists("ragon-signal-work"));
        assert!(!node.host().account_exists("ragon-signal-other"));
    }

    #[test]
    fn setup_beside_the_first_bridge_needs_a_name_and_a_free_one() {
        let node = Node::new("name").with("default");
        let invocation = node.invocation();
        assert_eq!(run(&args(&["setup", "--dry-run"]), &invocation), 2, "default is taken: --name");
        assert_eq!(run(&args(&["setup", "--name", "default", "--dry-run"]), &invocation), 2);
        assert_eq!(run(&args(&["setup", "--name", "bridge", "--dry-run"]), &invocation), 2, "reserved");
        assert_eq!(run(&args(&["setup", "--name", "Work", "--dry-run"]), &invocation), 2, "invalid");
        assert_eq!(run(&args(&["setup", "--name", "work", "--dry-run"]), &invocation), 0);
        assert_eq!(run(&args(&["setup", "--name", "work", "--number", "+15551234567", "--dry-run"]), &invocation), 0);
        // A first bridge left half removed (its account only) still takes the name.
        let half = Node::new("half").account("ragon-signal");
        assert_eq!(run(&args(&["setup", "--dry-run"]), &half.invocation()), 2);
        // So does a further one whose unit is still enabled.
        let enabled = Node::new("enabled").with("default");
        std::fs::write(enabled.0.join("etc/systemd/system/multi-user.target.wants/ragon-signal@work.service"), "").unwrap();
        assert_eq!(run(&args(&["setup", "--name", "work", "--dry-run"]), &enabled.invocation()), 2);
        assert_eq!(run(&args(&["setup", "--name", "home", "--dry-run"]), &enabled.invocation()), 0);
    }

    #[test]
    fn the_first_bridge_is_default_so_a_named_first_one_is_refused() {
        // §18.1 decision 5: on a node with no bridge, `--name work` would make a named first bridge
        // and no `default`; refused, pointing at plain `setup`. Nothing is made.
        let empty = Node::new("first-named");
        assert_eq!(run(&args(&["setup", "--name", "work", "--dry-run"]), &empty.invocation()), 2);
        assert_eq!(run(&args(&["setup", "--name", "work", "--number", "+15551234567", "--dry-run"]), &empty.invocation()), 2);
        assert!(empty.host().instances().is_empty());
        // Plain `setup`, or naming `default` itself, sets up the first one.
        assert_eq!(run(&args(&["setup", "--dry-run"]), &empty.invocation()), 0);
        assert_eq!(run(&args(&["setup", "--name", "default", "--dry-run"]), &empty.invocation()), 0);
        // Beside `default` a name is what is wanted.
        let first = Node::new("first-there").with("default");
        assert_eq!(run(&args(&["setup", "--name", "work", "--dry-run"]), &first.invocation()), 0);
        // With `default` removed and a further bridge left, the node is not empty: another name is fine.
        let left = Node::new("first-gone").with("work");
        assert_eq!(run(&args(&["setup", "--name", "home", "--dry-run"]), &left.invocation()), 0);
        // A half-removed further bridge still gets the `remove` hint, not this one.
        let half = Node::new("first-half").account("ragon-signal-work");
        assert_eq!(run(&args(&["setup", "--name", "work", "--dry-run"]), &half.invocation()), 2);
    }

    #[test]
    fn setup_reads_the_installed_bridge_binary_under_the_nodes_root() {
        let node = Node::new("binary").with("default");
        let installed = node.0.join(unit::BRIDGE_PATH.trim_start_matches('/'));
        let invocation = node.invocation();
        let bridge = invocation.bridge.clone().unwrap();
        let host = node.host();
        assert_eq!(setup::installed_bridge(&host.path(unit::BRIDGE_PATH), &bridge), setup::InstalledBridge::Missing);
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::copy(&bridge, &installed).unwrap();
        assert_eq!(setup::installed_bridge(&host.path(unit::BRIDGE_PATH), &bridge), setup::InstalledBridge::Same);
        assert_eq!(run(&args(&["setup", "--name", "work", "--dry-run"]), &invocation), 0);
        std::fs::write(&installed, b"an older build").unwrap();
        assert_eq!(setup::installed_bridge(&host.path(unit::BRIDGE_PATH), &bridge), setup::InstalledBridge::Different);
        assert_eq!(run(&args(&["setup", "--name", "work", "--dry-run"]), &invocation), 0);
    }

    #[test]
    fn a_fifth_bridge_and_a_short_memory_are_refused() {
        let four = Node::new("four").with("default").with("a").with("b").with("c");
        assert_eq!(run(&args(&["setup", "--name", "d", "--dry-run"]), &four.invocation()), 1);
        let three = Node::new("three").with("default").with("a").with("b");
        assert_eq!(run(&args(&["setup", "--name", "d", "--dry-run"]), &three.invocation()), 0);
        // 2 GB above two caps of 768 MB is 3,670,016 kB.
        let tight = Node::new("tight").with("default").with("a").memory_kib(3_670_015);
        assert_eq!(run(&args(&["setup", "--name", "b", "--dry-run"]), &tight.invocation()), 1);
        let enough = Node::new("enough").with("default").with("a").memory_kib(3_670_016);
        assert_eq!(run(&args(&["setup", "--name", "b", "--dry-run"]), &enough.invocation()), 0);
        // The rule holds for the first bridge too: 2 GB to spare.
        let first = Node::new("first").memory_kib(1_000_000);
        assert_eq!(run(&args(&["setup", "--dry-run"]), &first.invocation()), 1);
    }

    #[test]
    fn lifecycle_operations_share_a_lock_until_the_holder_releases_it() {
        let node = Node::new("lifecycle-lock");
        let host = node.host();
        assert!(lifecycle_lock(&host, true).unwrap().is_none());
        let held = lifecycle_lock(&host, false).expect("the first operation can lock the state parent").unwrap();
        assert!(matches!(lifecycle_lock(&host, false), Err(1)));
        drop(held);
        assert!(lifecycle_lock(&host, false).unwrap().is_some());
    }

    #[test]
    fn with_several_bridges_the_commands_need_a_name() {
        let node = Node::new("several").with("default").with("work");
        let invocation = node.invocation();
        // Refused before anything runs: no sudo, no systemctl.
        for command in ["start", "stop", "trust", "remove", "unit"] {
            assert_eq!(run(&args(&[command]), &invocation), 2, "{command}");
        }
        assert_eq!(run(&args(&["remove", "--dry-run"]), &invocation), 2);
        assert_eq!(run(&args(&["remove", "--name", "work", "--dry-run"]), &invocation), 0);
        assert_eq!(run(&args(&["unit", "--name", "work"]), &invocation), 0);
        assert_eq!(run(&args(&["start", "--name", "Bad"]), &invocation), 2);
        // `status` lists them; one in detail reads its status file under the node's /run.
        assert_eq!(run(&args(&["status"]), &invocation), 0);
        assert_eq!(run(&args(&["status", "--name", "work"]), &invocation), 3, "not running");
        let run_dir = node.0.join("run/ragon-signal-work");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::write(run_dir.join("status.json"), r#"{"running":true,"mode":"linked","instance":"work","user":"owner"}"#).unwrap();
        assert_eq!(run(&args(&["status", "--name", "work"]), &invocation), 0);
        // One bridge: no name needed, as before.
        let one = Node::new("one").with("work");
        assert_eq!(run(&args(&["remove", "--dry-run"]), &one.invocation()), 0);
        assert_eq!(run(&args(&["unit"]), &one.invocation()), 0);
    }

    #[test]
    fn a_bridge_that_is_not_here_is_refused_before_any_sudo() {
        // Only names that match no unit on any real node go through `run`: if the check were
        // missing, the sudo after it would act on a unit that does not exist.
        let node = Node::new("ghost").with("default").with("work");
        let invocation = node.invocation();
        for command in ["start", "stop", "trust", "remove"] {
            assert_eq!(run(&args(&[command, "--name", "ghost"]), &invocation), 2, "{command}");
        }
        assert_eq!(run(&args(&["remove", "--name", "ghost", "--dry-run"]), &invocation), 2);
        assert_eq!(run(&args(&["remove", "--name", "work", "--dry-run"]), &invocation), 0);
        // One bridge, another name.
        let one = Node::new("ghost-one").with("default");
        assert_eq!(run(&args(&["remove", "--name", "ghost", "--dry-run"]), &one.invocation()), 2);
        assert_eq!(run(&args(&["start", "--name", "ghost"]), &one.invocation()), 2);
        // No bridge at all: nothing to act on, with or without a name. Checked on the choice
        // itself, so no test can reach the sudo for `default` that a real node's bridge answers to.
        let empty = Node::new("ghost-empty");
        for half in [false, true] {
            assert_eq!(chosen_present(&[], &empty.host(), half), Err(2));
            assert_eq!(chosen_present(&args(&["--name", "default"]), &empty.host(), half), Err(2));
            assert_eq!(chosen_present(&args(&["--name", "work"]), &empty.host(), half), Err(2));
        }
        assert_eq!(run(&args(&["remove", "--name", "work", "--dry-run"]), &empty.invocation()), 2);
        // A half-removed bridge (its account left, its state gone) can still be removed,
        // but not started.
        let half = Node::new("ghost-half").with("default").account("ragon-signal-old");
        assert_eq!(chosen_present(&args(&["--name", "old"]), &half.host(), true), Ok(Instance::parse("old").unwrap()));
        assert_eq!(chosen_present(&args(&["--name", "old"]), &half.host(), false), Err(2));
        assert_eq!(run(&args(&["remove", "--name", "old", "--dry-run"]), &half.invocation()), 0);
    }

    #[test]
    fn the_status_line_names_no_account() {
        let work = Instance::parse("work").unwrap();
        let status = serde_json::json!({"running": true, "mode": "linked", "instance": "work", "user": "owner", "lastOwnerMessageMs": 1_000, "updatedMs": 5 * 60_000});
        let line = status_line(&work, Some(&status), true, false, 1_000 + 5 * 60_000);
        assert!(line.starts_with("work") && line.contains("linked") && line.contains("owner") && line.contains("running") && line.contains("5 min ago"), "{line}");
        let line = status_line(&work, None, false, false, 0);
        assert!(line.contains("not running") && line.contains("no message yet"), "{line}");
        let line = status_line(&work, None, false, true, 0);
        assert!(line.contains("needs link") && !line.contains("not running"), "{line}");
    }

    /// The bridge writes its status every 5 s. What an old file says of a bridge is not shown as if it
    /// were so now (tracker #6864).
    #[test]
    fn an_old_status_does_not_read_as_running() {
        let work = Instance::parse("work").unwrap();
        let line = |updated: serde_json::Value, active: bool| {
            let status = serde_json::json!({"running": true, "mode": "linked", "updatedMs": updated});
            status_line(&work, Some(&status), active, false, 10 * 60_000)
        };
        assert!(line((10 * 60_000 - 6_000).into(), true).contains(" running"));
        for old in [line(60_000.into(), true), line(serde_json::Value::Null, true)] {
            assert!(!old.contains("running") && old.contains("old status"), "{old}");
        }
        assert!(line(60_000.into(), false).contains("not running"));
    }

    #[test]
    fn an_unlinked_bridge_reads_as_a_configuration_hold_with_its_next_step() {
        let held = stopped_text(true);
        assert!(held.contains("waiting to be linked again") && held.contains("ragon signal setup"), "{held}");
        for word in ["crash", "failed", "restarting"] {
            assert!(!held.contains(word), "{held}");
        }
        assert!(stopped_text(false).starts_with("not running"));
    }

    #[test]
    fn the_signature_check_fails_closed() {
        let invocation = Invocation { bridge: None, bridge_commands: true, host: Host::system(), home: None, service_home: None };
        assert_eq!(run(&args(&["verify-signal-cli", "--file", "/nonexistent/a.tar.gz"]), &invocation), 2);
        assert_eq!(run(&args(&["verify-signal-cli", "--file", "/nonexistent/a.tar.gz", "--signature", "/nonexistent/a.tar.gz.asc"]), &invocation), 1);
        // The real signature over anything but the real tarball.
        let dir = std::env::temp_dir().join(format!("ragon-signal-verify-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tarball = dir.join("signal-cli.tar.gz");
        std::fs::write(&tarball, b"not signal-cli").unwrap();
        let asc = dir.join("signal-cli.tar.gz.asc");
        std::fs::write(&asc, include_str!("../testdata/signal-cli-0.14.9.tar.gz.asc")).unwrap();
        let code = run(&args(&["verify-signal-cli", "--file", &tarball.to_string_lossy(), "--signature", &asc.to_string_lossy()]), &invocation);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 1);
    }

    #[test]
    fn the_account_command_says_who_is_served() {
        let node = Node::new("account");
        let state = node.0.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let bridge = Invocation { bridge: None, bridge_commands: true, host: node.host(), home: None, service_home: None };
        let init = [
            "init", "--state", &state.to_string_lossy(), "--account", "+15550000", "--signal-cli", "/x/signal-cli", "--version", "0.14.9",
            "--linked", "--own-uuid", "aci-1", "--own-device", "4", "--instance", "work", "--user", "owner",
        ];
        assert_eq!(run(&args(&init), &bridge), 0);
        let config = Config::load(&state).unwrap();
        assert_eq!((config.instance.as_deref(), config.user.as_deref()), (Some("work"), Some("owner")));
        // `retool` keeps them.
        assert_eq!(run(&args(&["retool", "--state", &state.to_string_lossy(), "--signal-cli", "/y/signal-cli", "--version", "0.15.0"]), &bridge), 0);
        let config = Config::load(&state).unwrap();
        assert_eq!((config.instance.as_deref(), config.user.as_deref(), config.signal_cli_version.as_str()), (Some("work"), Some("owner"), "0.15.0"));
    }
    fn group_state(tag: &str, mode: Mode) -> PathBuf {
        let state = std::env::temp_dir().join(format!("ragon-signal-group-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        let config = Config {
            mode,
            account: "+15550000".to_string(),
            own_uuid: Some("aci-owner".to_string()),
            owner: None,
            binding: None,
            port: 3100,
            node: "n".to_string(),
            signal_cli: PathBuf::from("/x/signal-cli"),
            signal_cli_args: Vec::new(),
            signal_cli_env: Vec::new(),
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: Delivery::Messages,
        };
        config.save(&state).unwrap();
        state
    }

    #[test]
    fn group_allow_prints_the_three_points_and_needs_a_typed_yes() {
        for (typed, allowed) in [("yes\n", true), ("YES\n", true), ("y\n", false), ("\n", false), ("no\n", false), ("", false)] {
            let mut out = Vec::new();
            assert_eq!(confirm_group_risk(&mut typed.as_bytes(), &mut out), allowed, "{typed:?}");
            let shown = String::from_utf8(out).unwrap();
            assert!(shown.contains(crate::groups::NOTICE.trim()) && shown.ends_with(crate::groups::CONFIRM_QUESTION), "{shown}");
        }
    }

    #[test]
    fn the_bridges_group_change_refuses_an_allow_that_was_not_confirmed_and_a_dedicated_bridge() {
        let state = group_state("set", Mode::Linked { own_device: 2 });
        let s = state.to_string_lossy().into_owned();
        assert_eq!(run_group_set(&args(&["--state", &s, "allow", "g1"])), 2);
        assert!(!crate::groups::Groups::load(&state).is_allowed("g1"));
        assert_eq!(run_group_set(&args(&["--state", &s, "allow", "g1", "--label", "Team", "--confirmed"])), 0);
        assert!(crate::groups::Groups::load(&state).is_allowed("g1"));
        assert_eq!(run_group_set(&args(&["--state", &s, "member-add", "g1", "aci-friend"])), 0);
        assert_eq!(run_group_set(&args(&["--state", &s, "disallow", "g1"])), 0);
        assert!(!crate::groups::Groups::load(&state).is_allowed("g1"));
        let dedicated = group_state("dedicated", Mode::Dedicated);
        let d = dedicated.to_string_lossy().into_owned();
        assert_eq!(run_group_set(&args(&["--state", &d, "allow", "g1", "--confirmed"])), 1);
        assert!(!crate::groups::Groups::load(&dedicated).is_allowed("g1"));
        let _ = std::fs::remove_dir_all(state);
        let _ = std::fs::remove_dir_all(dedicated);
    }

    #[test]
    fn group_commands_are_checked_before_anything_runs() {
        let node = Node::new("group-usage");
        assert_eq!(run(&args(&["group"]), &node.invocation()), 2);
        assert_eq!(run(&args(&["group", "allow"]), &node.invocation()), 2);
        assert_eq!(run(&args(&["group", "allow", "g1", "--bogus"]), &node.invocation()), 2);
    }
}
