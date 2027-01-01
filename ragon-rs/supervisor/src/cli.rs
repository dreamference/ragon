//! `server <start|stop|status|run|install|uninstall>`: the command line of the supervisor, shared by
//! the launcher (`ragon server ...` on Windows) and the `ragon-supervisor` drill binary.
//!
//! - `run [--service] [options] -- <engine> [args]` supervises in the foreground; `--service` is the
//!   form the Windows service starts (src/windows_service.rs). On Unix SIGTERM and SIGINT stop it
//!   cleanly (the engine first), which is how launchd stops the Mac daemon.
//! - `start` starts the `ragon-node` service when it is installed (the Windows service, the macOS
//!   LaunchDaemon), otherwise a detached `run` with the same options; `stop` stops the service,
//!   otherwise asks the running supervisor to stop through a `stop` file in the state directory.
//! - `status` prints stable `key: value` lines (see [`status_report`]); exit 0 when healthy, 3 not.
//!   On macOS two more lines follow the shared ones: `power: mains|battery|unknown` and `chip: <name>`.
//!   On battery the
//!   state of a serving engine is `battery` (exit 0 too) and `charge` and `admission` follow
//!   `updated` (src/macos_power.rs).
//! - `install` / `uninstall` (administrator / root): on Windows the service under
//!   `NT SERVICE\ragon-node`, a virtual account that is not an administrator; on macOS the
//!   LaunchDaemon `ai.dreamference.ragon-node` as the role account `_ragon` (src/macos_launchd.rs),
//!   with the mains power settings (src/macos_power.rs) that `server setup` changed restored at uninstall.
//!
//! The running supervisor writes `status.txt` in the state directory on every tick; the engine's
//! output goes to `engine.log` there, or the sizes of its lines while telemetry is on.
//!
//! - `run --jobs-dir D` (and `start`/`install` with it) also runs the node's job queue in D as a
//!   thread of the supervisor (src/job_runner.rs): jobs outlive the SSH session that sent them. On
//!   Windows only the installed service runs jobs, in a second service (src/job_service.rs).
//! - `job <verb> ...` is the node's job commands (src/job_cli.rs).
//! - With `--jobs-dir` the supervisor also takes in the model copies the forced command stages in
//!   D's inbox (src/model_inbox.rs): a thread copies each into `models` beside the state directory
//!   while the engine serves, and the loop stops the engine only to swap the folders in.

use std::path::{Path, PathBuf};
#[cfg(not(unix))]
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::core::{self, Policy, Snapshot, Supervisor};
#[cfg(windows)]
use crate::job_service::Work;
use crate::probe::HttpProbe;
use crate::process::ChildEngine;

pub const DEFAULT_SERVICE_NAME: &str = "ragon-node";
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8000;
pub const STATUS_FILE: &str = "status.txt";
pub const STOP_FILE: &str = "stop";
const SUPERVISOR_LOCK: &str = "supervisor.lock";
const STOP_LOCK: &str = "supervisor-stop.lock";
const FOLDERS_LOCK: &str = "sidecar-folders.lock";
/// The service's exit after a panic in its loop (the service manager restarts it).
pub const EXIT_PANICKED: i32 = 70;
pub const ENGINE_LOG: &str = "engine.log";
pub const SUPERVISOR_LOG: &str = "supervisor.log";
/// A status file older than this, from a supervisor that did not say it stopped, is stale.
pub const STALE_AFTER_S: u64 = 15;

const USAGE: &str = "usage: server <start|stop|status|run|install|uninstall> [--name N] [--state-dir D] \
[--host H] [--port P] [--wait S] [--start-timeout S] [--account A] [--service] [--jobs-dir D] \
[--advertise NODE_ID] [--launchd daemon|agent] [--sidecars-dir D] [--windows-four-session-batch] \
[-- <engine> [args...]]\n       server job <verb> ... (server job --help)\n       server sidecar <start|stop> <id> [--state-dir D]\n       server sidecar <firewall|prepare|check> [--name N] [--state-dir D] [--sidecars-dir D]\n       server memory [--plan | --set-and-restart]   (Windows)\n       server setup [--plan | --yes]   (what the node needs of this computer; asks once)\n       server setup --restore [--plan | --yes]   (puts back what it changed)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub command: String,
    pub name: String,
    pub state_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub wait_s: u64,
    pub start_timeout_s: Option<u64>,
    pub account: Option<String>,
    pub service: bool,
    /// The node's jobs folder; when set, `run` runs the job queue there too.
    pub jobs_dir: Option<PathBuf>,
    /// macOS `install`: `daemon` (MN4 a) or `agent` (MN4 b); `None` follows `MN4_DAEMON`.
    pub launchd: Option<String>,
    /// The node id to advertise on the LAN while `run` supervises (the launcher's hooks register
    /// it); on Windows `install` with it also makes the node's firewall rules (src/firewall.rs).
    pub advertise: Option<String>,
    /// The installed sidecars' descriptors (src/sidecar.rs); `run` starts and watches each one.
    pub sidecars_dir: Option<PathBuf>,
    /// Opt in to a four-wide native Windows engine batch when four sessions are selected.
    pub windows_four_session_batch: bool,
    pub engine: Vec<String>,
    /// The words [`parse`] read, so that a command we name repeats them.
    pub typed: Vec<String>,
    /// The environment's settings (`NAME=value`) that a command we name sets again.
    pub typed_env: Vec<String>,
}

pub fn default_state_dir() -> PathBuf {
    // macOS: the daemon's directory for root (install) and whenever the daemon is installed.
    #[cfg(target_os = "macos")]
    if mac::is_root() || crate::macos_launchd::installed_kind(DEFAULT_SERVICE_NAME, |p| p.exists(), None).is_some() {
        return PathBuf::from(crate::macos_launchd::STATE_DIR);
    }
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        return base.join("Ragon").join("node");
    }
    if let Some(dir) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join("ragon").join("node");
    }
    let home = ragon_airgapped::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".local").join("state").join("ragon").join("node")
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut it = args.iter();
    let command = it.next().ok_or_else(|| USAGE.to_string())?.clone();
    if !["start", "stop", "status", "run", "install", "uninstall"].contains(&command.as_str()) {
        return Err(format!("unknown server command {command:?}\n{USAGE}"));
    }
    let mut opts = Options {
        command,
        name: DEFAULT_SERVICE_NAME.to_string(),
        state_dir: default_state_dir(),
        host: DEFAULT_HOST.to_string(),
        port: DEFAULT_PORT,
        wait_s: 10,
        start_timeout_s: None,
        account: None,
        service: false,
        jobs_dir: None,
        launchd: None,
        advertise: None,
        sidecars_dir: None,
        windows_four_session_batch: false,
        engine: Vec::new(),
        typed: args.to_vec(),
        typed_env: Vec::new(),
    };
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--" => {
                opts.engine = it.by_ref().cloned().collect();
                break;
            }
            "--name" => {
                let name = value("--name")?;
                // It names the service, its firewall rules and their cleanup prefix.
                if !crate::firewall::service_name_ok(&name) {
                    return Err(format!("--name {name:?}: letters, digits, '_' and '-' only, and no '-SC-'"));
                }
                opts.name = name;
            }
            "--state-dir" => opts.state_dir = PathBuf::from(value("--state-dir")?),
            "--host" => opts.host = value("--host")?,
            "--port" => opts.port = value("--port")?.parse().map_err(|_| "--port needs a number".to_string())?,
            "--wait" => opts.wait_s = value("--wait")?.parse().map_err(|_| "--wait needs seconds".to_string())?,
            "--start-timeout" => {
                opts.start_timeout_s =
                    Some(value("--start-timeout")?.parse().map_err(|_| "--start-timeout needs seconds".to_string())?)
            }
            "--account" => opts.account = Some(value("--account")?),
            "--service" => opts.service = true,
            "--windows-four-session-batch" => opts.windows_four_session_batch = true,
            "--jobs-dir" => opts.jobs_dir = Some(PathBuf::from(value("--jobs-dir")?)),
            "--launchd" => opts.launchd = Some(value("--launchd")?),
            "--sidecars-dir" => opts.sidecars_dir = Some(PathBuf::from(value("--sidecars-dir")?)),
            "--advertise" => {
                let id = value("--advertise")?;
                if id.trim().is_empty() || id.starts_with('-') {
                    return Err(format!("--advertise needs the node id\n{USAGE}"));
                }
                opts.advertise = Some(id.trim().to_string());
            }
            "-h" | "--help" => return Err(USAGE.to_string()),
            other => return Err(format!("unknown option {other:?}\n{USAGE}")),
        }
    }
    let needs_engine = matches!(opts.command.as_str(), "run" | "install");
    if needs_engine && opts.engine.is_empty() {
        return Err(format!("`server {}` needs the engine after `--`\n{USAGE}", opts.command));
    }
    Ok(opts)
}

/// [`parse`] for a caller that added to what was typed (the Mac node's engine after `--`): a command
/// we name repeats `typed`, and sets `env` (`NAME=value`, what the addition was made from) again.
///
/// # Errors
/// As [`parse`].
pub fn parse_typed(args: &[String], typed: &[String], env: &[String]) -> Result<Options, String> {
    Ok(Options { typed: typed.to_vec(), typed_env: env.to_vec(), ..parse(args)? })
}

/// Runs `server <args>` and returns the exit code.
/// What the launcher adds to `server run` on a Mac node (its src/supervisor_macos.rs): the
/// processes held beside the engine and what follows a change of the reported state (the Bonjour
/// registration). The drill binary and the Windows service use [`NoHooks`].
pub trait NodeHooks {
    /// The Mac node's settings home and installed memory, for each engine start.
    fn mac_pictures(&self) -> Option<(PathBuf, Option<u32>)> {
        None
    }

    /// `(name, command line)` of each process held beside the engine (`ragon web serve --lan`):
    /// started with it, under the same guard, restarted with the core's backoff (exit 3 is not
    /// retried), logging to `<name>.log`. Its state never changes the engine's.
    fn sidecars(&self) -> Vec<(String, Vec<String>)> {
        Vec::new()
    }
    /// The reported state (`healthy`, `battery`, `starting`, `waiting`, `refused`, `stopped`) and
    /// whether new sessions are admitted; called once per change, and with `stopped` at the end.
    fn on_state(&mut self, _state: &str, _admitting: bool) {}
    /// How often [`NodeHooks::on_state`] is called again with an unchanged state, for hooks whose
    /// answer depends on more than the state: the Windows node re-reads the network's category,
    /// so a network marked Private while the engine stays healthy is advertised on without a
    /// restart. `None`: only on a change.
    fn recheck(&self) -> Option<Duration> {
        None
    }
    /// Whether to run the tool-call canary ([`crate::canary`]) after each start of the engine: in a
    /// thread, never gating it; the verdict is logged (`server run: canary: ...`).
    fn canary(&self) -> bool {
        false
    }
    /// The node's air-gap state from the one reader (`ragon airgapped --json`), asked every
    /// [`AIRGAP_RECHECK`]; `None` when these hooks do not read it. Shown on the status line of a
    /// sidecar that needs the network; nothing is stopped for it.
    fn airgapped(&self) -> Option<bool> {
        None
    }
    /// What [`NodeHooks::airgapped`] asks, for the job queue's own thread: true at `on`. `None`: these
    /// hooks do not read the level, and no job starts.
    fn airgap_reader(&self) -> Option<AirgapReader> {
        None
    }
    /// A fixed available-memory reading for the standalone sidecar proof. By default the fleet
    /// samples the host.
    fn sidecar_available_memory_override(&self) -> Option<u64> {
        None
    }
    /// The node-record entries of the running sidecars (`(key, port)`: `web`, `search`, `forge`,
    /// `forge-ssh`; [`crate::sidecar_run::record_ports`]), on each change; [`NodeHooks::on_state`]
    /// is called right after, so the record follows at once.
    fn on_sidecars(&mut self, _advertised: &[(String, u16)]) {}
    /// The node's LAN browse, handed to the sidecar that advertises a browsed key
    /// ([`crate::sidecar::BROWSED`]: the forge gets `_ragon-forge._tcp` as `--found <file>`).
    /// `None`: these hooks browse nothing, and that sidecar starts without `--found`.
    fn browser(&self) -> Option<crate::sidecar_run::Browse> {
        None
    }
    /// Where the engine is to listen, on loopback, in place of its public port (a node that follows
    /// a primary, FRONTDOOR R36); `None`: where its command line says. Asked at least every
    /// [`PORTS_RECHECK`]. When the answer changes, the engine is started again at the new place.
    fn engine_port(&mut self) -> Option<u16> {
        None
    }
    /// The Ragon release this supervisor belongs to, which the engine answers at `/ragon/v1/version`
    /// ([`RELEASE_ENV`]); `None`: not known, and the engine says so.
    fn release(&self) -> Option<&str> {
        None
    }
    /// Called after each [`NodeHooks::engine_port`], with the engine at the place it named: `moved`
    /// says that its public port is free, for these hooks to serve.
    fn follow_ports(&mut self, _moved: bool) {}
}

/// The variable that names the release to the engine. An engine that does not know it ignores it. Set
/// at each start: the command line of an installed service is the one of its install, before updates.
pub const RELEASE_ENV: &str = "RAGON_RELEASE";

/// How often the hooks are asked at least where the engine is to listen.
pub const PORTS_RECHECK: Duration = Duration::from_secs(5);

/// How often the sidecars' air-gap state is asked again.
pub const AIRGAP_RECHECK: Duration = Duration::from_secs(30);

/// Reads the node's air-gap level anew at each call: true at `on`.
pub type AirgapReader = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// No sidecars, nothing on a state change.
pub struct NoHooks;

impl NodeHooks for NoHooks {}

pub fn run(args: &[String]) -> i32 {
    run_with(args, &mut NoHooks)
}

/// [`run_with`] for hooks the Windows service thread can own: `run --service` hands them to the
/// service body (which must own what it uses); every other command borrows them as [`run_with`]
/// does. The launcher's Windows node passes its advertisement this way (src/supervisor_windows.rs).
pub fn run_with_owned(args: &[String], mut hooks: Box<dyn NodeHooks + Send>) -> i32 {
    #[cfg(windows)]
    if let Ok(opts) = parse(args)
        && opts.command == "run"
        && opts.service
    {
        return run_service(&opts, hooks);
    }
    run_with(args, hooks.as_mut())
}

/// [`run`] with the launcher's hooks (used by `run` only; the other commands ignore them; `run
/// --service` runs without them: use [`run_with_owned`] for hooks the service should have).
pub fn run_with(args: &[String], hooks: &mut dyn NodeHooks) -> i32 {
    if matches!(args, [flag] if matches!(flag.as_str(), "--help" | "-h")) {
        println!("{USAGE}");
        return 0;
    }
    if args.first().map(String::as_str) == Some("job") {
        return crate::job_cli::run(&args[1..], hooks.airgap_reader());
    }
    if args.first().map(String::as_str) == Some(crate::public_service::COMMAND) {
        return crate::public_service::run_cli(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("memory") {
        return crate::memory_setup::run_cli(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("setup") {
        return crate::host_setup::run_cli(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("sidecar") {
        return crate::sidecar_run::request_cli(&args[1..], default_state_dir());
    }
    let opts = match parse(args) {
        Ok(opts) => opts,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    match opts.command.as_str() {
        "run" => run_command(&opts, hooks),
        _ => run_parsed(&opts),
    }
}

/// Every command but `run`, for options that are read already.
pub fn run_parsed(opts: &Options) -> i32 {
    match opts.command.as_str() {
        "start" => start(opts),
        "stop" => stop(opts),
        "status" => status(opts),
        "install" => install(opts),
        "uninstall" => uninstall(opts),
        _ => 2,
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The options `run` needs, as arguments (what `start` passes to a detached `run` and what the
/// service's command line carries).
pub fn run_args(opts: &Options, service: bool) -> Vec<String> {
    let mut args = vec!["server".to_string(), "run".to_string()];
    if service {
        args.push("--service".into());
    }
    args.extend(["--name".into(), opts.name.clone()]);
    args.extend(["--state-dir".into(), opts.state_dir.display().to_string()]);
    args.extend(["--host".into(), opts.host.clone(), "--port".into(), opts.port.to_string()]);
    if let Some(s) = opts.start_timeout_s {
        args.extend(["--start-timeout".into(), s.to_string()]);
    }
    if let Some(dir) = &opts.jobs_dir {
        args.extend(["--jobs-dir".into(), dir.display().to_string()]);
    }
    if let Some(id) = &opts.advertise {
        args.extend(["--advertise".into(), id.clone()]);
    }
    if let Some(dir) = &opts.sidecars_dir {
        args.extend(["--sidecars-dir".into(), dir.display().to_string()]);
    }
    if opts.windows_four_session_batch {
        args.push("--windows-four-session-batch".into());
    }
    args.push("--".into());
    args.extend(opts.engine.iter().cloned());
    args
}

/// `run --service`: the service body owns `hooks` and supervises with them.
#[cfg(windows)]
fn run_service(opts: &Options, mut hooks: Box<dyn NodeHooks + Send>) -> i32 {
    let owned = opts.clone();
    let log = opts.state_dir.join(SUPERVISOR_LOG);
    // After the set-up's restart this program, which no user can replace, says whether both values hold.
    for line in crate::memory_setup_windows::after_restart() {
        append_log(&log, &format!("memory: {line}"));
    }
    let body = Box::new(move |stop: Arc<AtomicBool>| {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| supervise_with(&owned, &stop, hooks.as_mut()))) {
            Ok(code) => code,
            // The children are gone with the loop's unwind. Ending the process without reporting
            // SERVICE_STOPPED is a failure to the service manager, whose failure actions (install)
            // start a fresh supervisor in 5 s; a service left RUNNING with no loop never comes back.
            Err(_) => {
                append_log(&log, "the supervision loop panicked (the line above says where); exiting so the service manager restarts the node");
                std::process::exit(EXIT_PANICKED)
            }
        }
    });
    match crate::windows_service::run_as_service(&opts.name, body) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("server run --service: not started by the service manager: {e}");
            1
        }
    }
}

fn run_command(opts: &Options, hooks: &mut dyn NodeHooks) -> i32 {
    if opts.service {
        #[cfg(windows)]
        {
            return run_service(opts, Box::new(NoHooks));
        }
        #[cfg(not(windows))]
        {
            eprintln!("server run --service is Windows only; run it without --service");
            return 2;
        }
    }
    #[cfg(unix)]
    {
        serve_as(opts, am_root(), || {
            unix_stop::install();
            supervise_with(opts, &unix_stop::STOP, hooks)
        })
    }
    #[cfg(not(unix))]
    supervise_with(opts, &Arc::new(AtomicBool::new(false)), hooks)
}

/// `serve`, the launcher's `server run`, unless [`serve_as`] refuses it. For hooks that take hold of the
/// running node's files as soon as they are made: a refused run makes none (#2002).
#[cfg(unix)]
pub fn serve_if_allowed(opts: &Options, serve: impl FnOnce() -> i32) -> i32 {
    serve_as(opts, am_root(), serve)
}

/// `server run`, by `root` or another account: `serve` supervises, unless this is root by hand in a
/// folder that another account may change (#1928). The installed daemon runs as the folder's own account
/// and passes.
#[cfg(unix)]
fn serve_as(opts: &Options, root: bool, serve: impl FnOnce() -> i32) -> i32 {
    if refused_by_hand(opts, root, "run") {
        return 1;
    }
    serve()
}

/// SIGTERM (launchd's stop, `kill`) and SIGINT (Ctrl-C) set a flag the supervision loop polls, so
/// the supervisor stops the engine before it exits instead of dying with the engine still running.
#[cfg(unix)]
mod unix_stop {
    use std::sync::atomic::{AtomicBool, Ordering};

    pub static STOP: AtomicBool = AtomicBool::new(false);
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;

    unsafe extern "C" {
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    }

    extern "C" fn on_stop(_sig: i32) {
        // An atomic store is async-signal-safe.
        STOP.store(true, Ordering::SeqCst);
    }

    pub fn install() {
        // SAFETY: the handler only stores to an atomic.
        unsafe {
            signal(SIGTERM, on_stop);
            signal(SIGINT, on_stop);
        }
    }
}

/// The supervision loop: tick, write the status file, sleep until the next tick or a stop request
/// (the flag, set by the service's stop control, or the `stop` file).
pub fn supervise(opts: &Options, stop: &AtomicBool) -> i32 {
    supervise_with(opts, stop, &mut NoHooks)
}

/// [`supervise`] with the processes and the state hook of [`NodeHooks`].
pub fn supervise_with(opts: &Options, stop: &AtomicBool, hooks: &mut dyn NodeHooks) -> i32 {
    if advisor_refuses_start() {
        return 1;
    }
    let _owner = match claim_state_dir(&opts.state_dir) {
        Ok(owner) => owner,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
            eprintln!("server run: a supervisor is already running or starting");
            return 1;
        }
        Err(e) => {
            eprintln!("server run: cannot claim {}: {e}", opts.state_dir.display());
            return 1;
        }
    };
    let _panic_log = log_panics_to(opts.state_dir.join(SUPERVISOR_LOG));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    append_log(&opts.state_dir.join(SUPERVISOR_LOG), &start_line(std::process::id(), now, host_boot_unix(now)));
    let Some(jobs_dir) = opts.jobs_dir.clone() else { return supervise_engine(opts, stop, hooks, None) };
    // The model adopter: not joined at exit, since a copy into `models` may take minutes; one cut
    // short leaves its staged copy ready, and the next start takes it in again.
    let (swap_tx, swap_rx) = std::sync::mpsc::channel::<crate::model_inbox::SwapRequest>();
    let adopter_stop = std::sync::Arc::new(AtomicBool::new(false));
    {
        let (jobs_dir, models, log, adopter_stop) = (jobs_dir.clone(), models_dir(opts), opts.state_dir.join(SUPERVISOR_LOG), adopter_stop.clone());
        std::thread::spawn(move || {
            crate::model_inbox::adopter_loop(
                &jobs_dir,
                &models,
                &adopter_stop,
                &|req| swap_tx.send(req).map_err(|_| "the supervisor is stopping".to_string()),
                &|line| append_log(&log, &line),
            )
        });
    }
    // The job runner stops with the supervisor: the service's stop control or the stop file.
    let runner_stop = AtomicBool::new(false);
    let airgap = hooks.airgap_reader();
    std::thread::scope(|scope| {
        let runner = spawn_jobs(scope, opts, jobs_dir, airgap, &runner_stop);
        // Set on every way out, a panic too: the scope joins the runner before it lets a panic go
        // on, and a runner never told to stop kept a dead loop's process alive (W16, 12-18).
        let threads_stop = StopOnDrop([&runner_stop, &*adopter_stop]);
        let code = supervise_engine(opts, stop, hooks, Some(&swap_rx));
        drop(threads_stop);
        // A swap asked for as the loop ended is answered, so the adopter does not wait for it.
        while let Ok(req) = swap_rx.try_recv() {
            let _ = req.done.send(Err("the supervisor stopped".to_string()));
        }
        if let Some(runner) = runner {
            let _ = runner.join();
        }
        code
    })
}

/// The job queue: a thread of this process. On Windows a job never runs as the account that holds the
/// node's keys (src/job_service.rs): the installed service keeps a second one with an account of its
/// own running, and a supervisor in the foreground, detached or in a scheduled task refuses every job.
fn spawn_jobs<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    opts: &'scope Options,
    jobs_dir: PathBuf,
    airgap: Option<AirgapReader>,
    stop: &'scope AtomicBool,
) -> Option<std::thread::ScopedJoinHandle<'scope, ()>> {
    #[cfg(windows)]
    {
        Some(scope.spawn(move || {
            let log = |line: &str| append_log(&opts.state_dir.join(SUPERVISOR_LOG), line);
            if opts.service {
                crate::job_service::hold(&opts.name, &jobs_dir, airgap.as_ref(), stop, &log);
            } else {
                crate::job_service::refuse_all(&jobs_dir, &crate::job_service::no_service(Work::Jobs, &opts.name), stop, &log);
            }
        }))
    }
    #[cfg(not(windows))]
    {
        let _ = (opts, airgap);
        let installed_state = (cfg!(target_os = "macos")
            && std::env::var_os("HOME").as_deref() == Some(std::ffi::OsStr::new(crate::macos_launchd::NODE_HOME)))
            .then(|| opts.state_dir.clone());
        crate::job_cli::spawn_runner_thread(scope, jobs_dir, installed_state, stop)
    }
}

/// The line `supervise_with` logs at its start, so a restart of the supervisor can be told from a
/// host reboot: the pid, the start time and the host's boot time (omitted where unknown), UTC.
fn start_line(pid: u32, start_unix: u64, boot_unix: Option<u64>) -> String {
    let boot = boot_unix.map(|b| format!(" host_boot={}", crate::core::utc_timestamp(b))).unwrap_or_default();
    format!("supervisor start: pid={pid} started={}{boot}", crate::core::utc_timestamp(start_unix))
}

/// When the host booted, in Unix seconds: `now` minus the tick count on Windows, `btime` of
/// /proc/stat on Linux, unknown elsewhere.
fn host_boot_unix(now_unix: u64) -> Option<u64> {
    #[cfg(windows)]
    {
        // SAFETY: GetTickCount64 takes no arguments and has no failure mode.
        let ms = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
        return now_unix.checked_sub(ms / 1000);
    }
    #[cfg(target_os = "linux")]
    {
        let _ = now_unix;
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        return stat.lines().find_map(|l| l.strip_prefix("btime ")).and_then(|v| v.trim().parse().ok());
    }
    #[allow(unreachable_code)]
    {
        let _ = now_unix;
        None
    }
}

/// Where the engine's model folders are: `models` beside the state directory
/// (`%ProgramData%\Ragon\models` on the Windows node).
pub fn models_dir(opts: &Options) -> PathBuf {
    opts.state_dir.parent().map(|p| p.join("models")).unwrap_or_else(|| opts.state_dir.join("models"))
}

/// Sets its flags when dropped, on a return or a panic's unwind alike.
struct StopOnDrop<'a, const N: usize>([&'a AtomicBool; N]);

impl<const N: usize> Drop for StopOnDrop<'_, N> {
    fn drop(&mut self) {
        for flag in self.0 {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

/// The logs a panic in any thread is written to: those of the running `supervise_with` calls (one
/// in a node; the drills run several in one process).
static PANIC_LOGS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// While held, every panic is written to the log with its place in the code, as well as to stderr:
/// a service's standard error goes nowhere, and a panic that ends the loop must say where it came from.
pub struct PanicLog(PathBuf);

impl Drop for PanicLog {
    fn drop(&mut self) {
        let mut logs = PANIC_LOGS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = logs.iter().position(|l| *l == self.0) {
            logs.remove(i);
        }
    }
}

pub fn log_panics_to(log: PathBuf) -> PanicLog {
    PANIC_LOGS.lock().unwrap_or_else(|e| e.into_inner()).push(log.clone());
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            let logs = PANIC_LOGS.lock().map(|l| l.clone()).unwrap_or_else(|e| e.into_inner().clone());
            let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
            let what = info.to_string().replace(":\n", ": ").replace('\n', "; ");
            for log in logs {
                append_log(&log, &format!("panic in thread {thread}: {what}"));
            }
        }));
    });
    PanicLog(log)
}

/// Appends one line to a log in the state directory: a service's standard error goes nowhere.
/// One write for the whole line: threads that log at the same moment never mix their lines.
fn append_log(log: &Path, line: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = f.write_all(format!("server run: {line}\n").as_bytes());
    }
}

/// Whether the hooks hear the reported state now: on a change, and again every `recheck`.
fn on_state_due(changed: bool, recheck: Option<Duration>, since_told: Duration) -> bool {
    changed || recheck.is_some_and(|every| since_told >= every)
}

/// For an opted-in Windows node, default the native engine batch to four for four sessions.
fn engine_launch_args(opts: &Options, windows: bool) -> Vec<String> {
    let mut args = opts.engine[1..].to_vec();
    if !windows || !opts.windows_four_session_batch {
        return args;
    }
    let name = opts.engine[0].rsplit(['/', '\\']).next().unwrap_or_default();
    if !(name.eq_ignore_ascii_case("ragon-serve.exe") || name.eq_ignore_ascii_case("ragon-serve")) {
        return args;
    }

    let mut sessions = None;
    for (i, arg) in args.iter().enumerate() {
        if arg == "--batch" || arg.starts_with("--batch=") {
            return args;
        }
        if arg == "--sessions" {
            sessions = args.get(i + 1).map(String::as_str);
        } else if let Some(value) = arg.strip_prefix("--sessions=") {
            sessions = Some(value);
        }
    }
    if sessions.and_then(|s| s.parse::<u32>().ok()) == Some(4) {
        args.extend(["--batch".into(), "4".into()]);
    }
    args
}

/// The engine's arguments with the address and the port replaced: on loopback, at `port`.
fn loopback_args(mut args: Vec<String>, port: u16) -> Vec<String> {
    for (flag, value) in [("--host", "127.0.0.1".to_string()), ("--port", port.to_string())] {
        let joined = format!("{flag}=");
        while let Some(at) = args.iter().position(|arg| arg == flag || arg.starts_with(&joined)) {
            let last = if args[at] == flag { (at + 2).min(args.len()) } else { at + 1 };
            args.drain(at..last);
        }
        args.extend([flag.to_string(), value]);
    }
    args
}

/// One message to systemd, where it asks for them (`Type=notify`, `WatchdogSec=`): only then is
/// `NOTIFY_SOCKET` set. Never waits: a full socket loses this message, and the next pass sends again.
#[cfg(target_os = "linux")]
fn tell_systemd(message: &str) -> std::io::Result<()> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let Some(name) = std::env::var_os("NOTIFY_SOCKET") else { return Ok(()) };
    let address = match name.as_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(&name)?,
    };
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    socket.send_to_addr(message.as_bytes(), &address).map(drop)
}

#[cfg(not(target_os = "linux"))]
fn tell_systemd(_message: &str) -> std::io::Result<()> {
    Ok(())
}

fn supervise_engine(
    opts: &Options,
    stop: &AtomicBool,
    hooks: &mut dyn NodeHooks,
    swaps: Option<&std::sync::mpsc::Receiver<crate::model_inbox::SwapRequest>>,
) -> i32 {
    let stop_file = opts.state_dir.join(STOP_FILE);
    let program = PathBuf::from(&opts.engine[0]);
    let own_args = engine_launch_args(opts, cfg!(windows));
    let args_at = |port: Option<u16>| port.map_or_else(|| own_args.clone(), |port| loopback_args(own_args.clone(), port));
    let mut engine_port = hooks.engine_port();
    let engine = match ChildEngine::new(program, args_at(engine_port), Some(opts.state_dir.join(ENGINE_LOG))) {
        Ok(mut engine) => {
            engine.mac_pictures = hooks.mac_pictures();
            // Without one, empty: a value from the supervisor's own environment is not its release.
            engine.env = vec![(RELEASE_ENV.to_string(), hooks.release().unwrap_or_default().to_string())];
            engine
        }
        Err(e) => {
            eprintln!("server run: {e}");
            return 1;
        }
    };
    // Windows: the memory watchdog kills the engine's job when memory runs short (src/host_watch.rs).
    // It runs as long as this loop; without it the engine does not start.
    // Its lines go to supervisor.log: a service's stderr goes nowhere.
    let tripped = crate::host_watch::Tripped::default();
    #[cfg(windows)]
    let _watchdog = match engine.watchdog_target().and_then(|job| {
        let log = opts.state_dir.join(SUPERVISOR_LOG);
        crate::host_watch::Watchdog::spawn(
            job,
            Box::new(crate::host_watch::available_memory),
            crate::host_watch::Thresholds::default(),
            crate::host_watch::SAMPLE,
            tripped.clone(),
            Box::new(move |line| {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
                    let _ = writeln!(f, "server run: {line}");
                }
            }),
        )
    }) {
        Ok(watchdog) => watchdog,
        Err(e) => {
            eprintln!("server run: memory watchdog: {e}; the engine is not started without it");
            return 1;
        }
    };
    let engine = crate::host_watch::Guarded::new(
        engine,
        crate::host_watch::Thresholds::default(),
        Box::new(crate::host_watch::available_memory),
        tripped,
    )
    .with_say({
        let log = opts.state_dir.join(SUPERVISOR_LOG);
        Box::new(move |line| {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
                let _ = writeln!(f, "server run: {line}");
            }
        })
    });
    let probe = HttpProbe::models(&opts.host, opts.port);
    let url = probe.url();
    let mut policy = Policy::default();
    if let Some(s) = opts.start_timeout_s {
        policy.start_timeout = Duration::from_secs(s);
    }
    let mut sup = Supervisor::new(engine, probe, policy);
    let me = std::process::id();
    let mut power = PowerWatch::default();
    let log = opts.state_dir.join(SUPERVISOR_LOG);
    let say = move |line: &str| {
        use std::io::Write;
        // Never `eprintln!` in the loop: it panics when stderr refuses the write (a service's stderr
        // after a console it attached to is gone, a closed pipe), and the log line below is the record.
        let _ = writeln!(std::io::stderr(), "server run: {line}");
        append_log(&log, line);
    };
    let mut fleet = crate::sidecar_run::build_with_level(&opts.state_dir, opts.sidecars_dir.as_deref(), hooks.sidecars(), hooks.browser(), hooks.airgap_reader(), &say);
    if let Some(bytes) = hooks.sidecar_available_memory_override() {
        fleet = fleet.with_memory(std::sync::Arc::new(crate::sidecar_run::memory_of), Box::new(move || Some(bytes)));
    }
    let mut fleet_lines = String::new();
    let mut advertised: Vec<(String, u16)> = Vec::new();
    let mut airgap_read_at: Option<Instant> = None;
    let mut reported = (String::new(), true);
    let mut told_at = Instant::now();
    let telemetry = crate::telemetry::Lifecycle::of_the_user(&opts.engine);
    let mut telemetry = crate::telemetry::Worker::start(telemetry, say.clone())
        .map_err(|e| say(&format!("telemetry: not started: {e}")))
        .ok();
    let mut engine_was_healthy = false;
    let mut canary: Option<std::sync::mpsc::Receiver<Result<Duration, String>>> = None;
    if let Err(e) = tell_systemd("READY=1") {
        say(&format!("systemd was not told that the supervisor is ready: {e}"));
    }
    'supervision: loop {
        // From this loop and no other thread: when it hangs, systemd ends the supervisor.
        let _ = tell_systemd("WATCHDOG=1");
        if stop.load(Ordering::SeqCst) || stop_file.exists() {
            fleet.stop_all();
            crate::sidecar_run::write_status(&opts.state_dir, &fleet, Instant::now(), &mut fleet_lines);
            sup.stop();
            // After the engine, whose last spans it still takes.
            if let Some(telemetry) = telemetry.take() {
                telemetry.finish();
            }
            let _ = std::fs::remove_file(&stop_file);
            write_status(opts, &url, &sup.snapshot(Instant::now()), None, None);
            hooks.on_state("stopped", false);
            return 0;
        }
        // A model copy ready to go in place: the engine stops for the swap only.
        while let Some(req) = swaps.and_then(|rx| rx.try_recv().ok()) {
            sup.stop();
            write_status(opts, &url, &sup.snapshot(Instant::now()), Some(me), None);
            let swapped = crate::model_inbox::swap(&req.prepared, &req.tag, Duration::from_secs(60));
            let _ = req.done.send(swapped);
            if stop.load(Ordering::SeqCst) || stop_file.exists() {
                continue 'supervision;
            }
            sup.resume();
        }
        if telemetry.take_if(|worker| worker.has_ended()).is_some() {
            say("telemetry: its thread ended by a panic: off until this server starts again");
        }
        let port = hooks.engine_port();
        if port != engine_port {
            say(&match port {
                Some(port) => format!("this node follows a primary now: the engine starts again on this machine alone, at {port}"),
                None => "this node follows no primary any more: the engine starts again at its public port".to_string(),
            });
            sup.stop();
            // Its public port is given back before the engine takes it again.
            hooks.follow_ports(port.is_some());
            sup.engine().inner.set_args(args_at(port));
            sup.resume();
            engine_port = port;
        }
        hooks.follow_ports(engine_port.is_some());
        let mut wait = sup.tick(Instant::now()).min(PORTS_RECHECK);
        for (start, id) in crate::sidecar_run::take_requests(&opts.state_dir) {
            let answer = if start { fleet.request_start(&id) } else { fleet.request_stop(&id) };
            if let crate::fleet::Answer::Refused(why) = answer {
                say(&format!("sidecar request refused: {why}"));
            }
        }
        if airgap_read_at.is_none_or(|t| t.elapsed() >= AIRGAP_RECHECK) {
            airgap_read_at = Some(Instant::now());
            if let Some(on) = hooks.airgapped() {
                fleet.set_airgapped(on);
            }
        }
        wait = wait.min(fleet.tick(Instant::now()));
        let now_advertised = fleet.advertised();
        if now_advertised != advertised {
            advertised = now_advertised;
            hooks.on_sidecars(&advertised);
            // Heard again below, with the new ports.
            reported = (String::new(), true);
        }
        // A sidecar's change of state goes to supervisor.log once (the service's stderr goes nowhere).
        for line in fleet.changes(Instant::now()) {
            say(&format!("sidecar: {line}"));
        }
        crate::sidecar_run::write_status(&opts.state_dir, &fleet, Instant::now(), &mut fleet_lines);
        let battery = power.poll(Instant::now());
        let snap = sup.snapshot(Instant::now());
        let healthy = snap.state.as_str() == "healthy";
        if healthy && !engine_was_healthy && hooks.canary() && canary.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let (host, port) = (opts.host.clone(), opts.port);
            std::thread::spawn(move || {
                let _ = tx.send(crate::canary::run(&host, port, Duration::from_secs(crate::canary::TIMEOUT_S)));
            });
            canary = Some(rx);
        }
        engine_was_healthy = healthy;
        if let Some(verdict) = canary.as_ref().and_then(|rx| rx.try_recv().ok()) {
            canary = None;
            use std::io::Write;
            let _ = match verdict {
                Ok(took) => writeln!(std::io::stderr(), "server run: canary: ok ({} ms)", took.as_millis()),
                Err(e) => writeln!(std::io::stderr(), "server run: canary: failed: {e}"),
            };
        }
        let now_reported = (
            crate::macos_power::reported_state(snap.state.as_str(), battery.as_ref()).to_string(),
            battery.is_none_or(|b| b.admitting),
        );
        if on_state_due(now_reported != reported, hooks.recheck(), told_at.elapsed()) {
            reported = now_reported;
            hooks.on_state(&reported.0, reported.1);
            told_at = Instant::now();
        }
        write_status(opts, &url, &snap, Some(me), battery.as_ref());
        let due = Instant::now() + wait;
        while Instant::now() < due && !stop.load(Ordering::SeqCst) && !stop_file.exists() {
            std::thread::sleep(due.saturating_duration_since(Instant::now()).min(Duration::from_millis(100)));
        }
    }
}

/// The power source as the supervision loop sees it: `pmset -g batt` every
/// [`POLL_S`](crate::macos_power::POLL_S) on macOS, never elsewhere. A change is logged once.
#[derive(Default)]
struct PowerWatch {
    read_at: Option<Instant>,
    battery: Option<crate::macos_power::Battery>,
}

impl PowerWatch {
    fn poll(&mut self, now: Instant) -> Option<crate::macos_power::Battery> {
        #[cfg(target_os = "macos")]
        if self.read_at.is_none_or(|t| now.duration_since(t).as_secs() >= crate::macos_power::POLL_S) {
            use crate::macos_power as power;
            self.read_at = Some(now);
            let read = mac::output("pmset", &["-g".into(), "batt".into()])
                .and_then(|text| power::battery(&text, power::MIN_CHARGE_PCT));
            if read != self.battery {
                match read {
                    Some(b) => eprintln!(
                        "server run: on battery ({}%): admission {}",
                        b.charge.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
                        if b.admitting { "open" } else { "closed" }
                    ),
                    None => eprintln!("server run: off battery"),
                }
            }
            self.battery = read;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (now, &mut self.read_at);
        self.battery
    }
}

fn opt<T: ToString>(value: Option<T>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

/// The status file's text.
pub fn status_file_text(name: &str, url: &str, snap: &Snapshot, supervisor_pid: Option<u32>, now_unix: u64) -> String {
    core::render_status(&[
        ("name", name.to_string()),
        ("state", snap.state.as_str().to_string()),
        ("supervisor_pid", opt(supervisor_pid)),
        ("engine_pid", opt(snap.engine_pid)),
        ("url", url.to_string()),
        ("restarts", snap.restarts.to_string()),
        ("last_exit", opt(snap.last_exit)),
        ("next_start_s", opt(snap.next_start_s)),
        ("last_error", snap.last_error.clone().unwrap_or_default().replace(['\r', '\n'], " ")),
        ("updated", core::utc_timestamp(now_unix)),
        ("updated_unix", now_unix.to_string()),
    ])
}

fn write_status(
    opts: &Options,
    url: &str,
    snap: &Snapshot,
    supervisor_pid: Option<u32>,
    battery: Option<&crate::macos_power::Battery>,
) {
    let mut text = status_file_text(&opts.name, url, snap, supervisor_pid, unix_now());
    if let Some(b) = battery {
        text = crate::macos_power::status_on_battery(&text, b);
    }
    let path = opts.state_dir.join(STATUS_FILE);
    let tmp = opts.state_dir.join(format!("{STATUS_FILE}.tmp"));
    if std::fs::write(&tmp, text).is_ok() {
        // On Windows a reader holding the file open can make the rename fail; the next tick retries.
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// What `server status` prints. `service_state` is the service manager's view (`not installed`,
/// or `n/a` off Windows), `file` the supervisor's status file, `probe` a live probe's HTTP code.
/// Always the same 13 keys in the same order; a running supervisor on battery adds `charge` and
/// `admission` after them. Exit code 0 when the engine is healthy (or serving on battery), 3 otherwise.
pub fn status_report(
    name: &str,
    service_state: &str,
    file: Option<&str>,
    now_unix: u64,
    probe: Option<u16>,
    default_url: &str,
) -> (String, i32) {
    let fields = file.map(core::parse_status).unwrap_or_default();
    let get = |key: &str| -> String {
        fields.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).filter(|v| v != "none").unwrap_or_default()
    };
    let updated_unix: Option<u64> = get("updated_unix").parse().ok();
    let supervisor = match (file, get("supervisor_pid").is_empty(), updated_unix) {
        (None, _, _) => "absent",
        (Some(_), true, _) => "stopped",
        (Some(_), false, Some(t)) if now_unix.saturating_sub(t) <= STALE_AFTER_S => "running",
        _ => "stale",
    };
    let running = supervisor == "running";
    let state = if running { get("state") } else { "stopped".to_string() };
    let url = Some(get("url")).filter(|u| !u.is_empty()).unwrap_or_else(|| default_url.to_string());
    let probe_text = match probe {
        Some(200) => "ok".to_string(),
        Some(code) => format!("http {code}"),
        None => "no answer".to_string(),
    };
    let pick = |key: &str| if running { get(key) } else { String::new() };
    let text = core::render_status(&[
        ("service", name.to_string()),
        ("service_state", service_state.to_string()),
        ("supervisor", supervisor.to_string()),
        ("state", state.clone()),
        ("supervisor_pid", pick("supervisor_pid")),
        ("engine_pid", pick("engine_pid")),
        ("url", url),
        ("probe", probe_text),
        ("restarts", get("restarts")),
        ("last_exit", get("last_exit")),
        ("next_start_s", pick("next_start_s")),
        ("last_error", get("last_error")),
        ("updated", get("updated")),
    ]);
    let mut text = text;
    if running && fields.iter().any(|(k, _)| k == "admission") {
        text.push_str(&core::render_status(&[("charge", get("charge")), ("admission", get("admission"))]));
    }
    let serving = state == "healthy" || state == "battery";
    let code = if serving && probe == Some(200) { 0 } else { 3 };
    (text, code)
}

fn read_status_file(opts: &Options) -> Option<String> {
    read_in_state(&opts.state_dir, STATUS_FILE, am_root())
}

fn am_root() -> bool {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: a plain system call.
        unsafe { geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// A file of the state folder, as text. Root reads it too (`start`, `stop`), and the folder is the
/// service account's: for root no link on the whole way is followed, and no pipe waited for. Another
/// account has no more than its own rights, and may reach the folder through a link of its own.
fn read_in_state(state_dir: &Path, name: &str, root: bool) -> Option<String> {
    #[cfg(unix)]
    {
        if root {
            return crate::held_folder::Folder::open(state_dir).ok()?.read(name).ok()?.map(|(text, _)| text);
        }
        std::io::read_to_string(crate::state_folder::open_unfollowed(&state_dir.join(name)).ok()?.0).ok()
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        std::fs::read_to_string(state_dir.join(name)).ok()
    }
}

/// Asks the supervisor that was started by hand to stop: a new file in one rename, so a link at the
/// name is replaced, never written through; for root, in the folder reached without any link.
fn ask_stop(state_dir: &Path, root: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        if root {
            return crate::held_folder::Folder::open(state_dir)?.write_public(STOP_FILE, b"stop\n");
        }
        crate::private_file::write_public(&state_dir.join(STOP_FILE), b"stop\n")
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        std::fs::write(state_dir.join(STOP_FILE), b"stop\n")
    }
}

/// Whether `server <verb>` is refused because it would start a supervisor by hand, as `root`, in a
/// folder where another account could place links for root to write through; says so if it is.
#[cfg(unix)]
fn refused_by_hand(opts: &Options, root: bool, verb: &str) -> bool {
    if !root {
        return false;
    }
    let Err(why) = crate::state_folder::only_roots(&opts.state_dir, crate::state_folder::look) else { return false };
    eprintln!(
        "server {verb}: {why}, and root starts no server by hand where another account may change the state folder: sudo {}",
        server_command(opts, "install")
    );
    true
}

/// What an ordinary account is told where only root can do `verb`; `label` names the installed daemon.
#[cfg_attr(not(any(target_os = "macos", all(test, unix))), allow(dead_code))]
fn only_root(opts: &Options, verb: &str, label: &str) -> String {
    let command = server_command(opts, verb);
    match verb {
        "install" | "uninstall" => format!("needs root: sudo {command}"),
        _ => format!("the {label} daemon is installed and only root can {verb} it: sudo {command}"),
    }
}

/// ` --name X` for a service that is not the default one, so that a command we name acts on it.
pub(crate) fn name_flag(name: &str) -> String {
    if name == DEFAULT_SERVICE_NAME { String::new() } else { format!(" --name {name}") }
}

/// A word as a shell takes it back.
fn shell_word(word: &str) -> String {
    if !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b)) {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// `ragon server <verb>` as it is to be typed to do what `opts` asked for: every word that was typed,
/// also one that names what looks like the default, as under `sudo` another default may hold.
pub fn server_command(opts: &Options, verb: &str) -> String {
    let typed: String = opts.typed.iter().skip(1).map(|word| format!(" {}", shell_word(word))).collect();
    let set: String = opts
        .typed_env
        .iter()
        .filter_map(|setting| setting.split_once('='))
        .map(|(name, value)| format!("{name}={} ", shell_word(value)))
        .collect();
    format!("{set}ragon server {verb}{typed}")
}

/// What to run where the node's service is missing: the installer, which knows the engine; for a
/// service it does not make, `server install`, which has to be given one.
pub(crate) fn install_advice(name: &str) -> String {
    if name == DEFAULT_SERVICE_NAME {
        "`& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node` in an elevated PowerShell".into()
    } else {
        format!("`ragon server install{} -- <engine> [args...]` from an elevated shell, with your engine's command line after `--`,", name_flag(name))
    }
}

fn service_state(opts: &Options) -> String {
    #[cfg(windows)]
    {
        match crate::windows_service::query(&opts.name) {
            Ok(Some(q)) => q.state.to_string(),
            Ok(None) => "not installed".to_string(),
            Err(e) => format!("unknown ({e})"),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let Some(kind) = mac::installed(opts) else {
            return "not installed".to_string();
        };
        match mac::output("launchctl", &crate::macos_launchd::print_args(kind, &opts.name)) {
            Some(text) => crate::macos_launchd::parse_print_state(&text).to_string(),
            None => "unknown".to_string(),
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = opts;
        "n/a".to_string()
    }
}

fn status(opts: &Options) -> i32 {
    let probe = HttpProbe::models(&opts.host, opts.port);
    let file = read_status_file(opts);
    // Probe the port the running supervisor watches, when it says which.
    let url_port = file
        .as_deref()
        .map(core::parse_status)
        .and_then(|f| f.into_iter().find(|(k, _)| k == "url"))
        .and_then(|(_, url)| url.rsplit(':').next().and_then(|tail| tail.split('/').next()?.parse::<u16>().ok()));
    let live = HttpProbe { port: url_port.unwrap_or(opts.port), ..probe.clone() };
    let (text, code) =
        status_report(&opts.name, &service_state(opts), file.as_deref(), unix_now(), live.status_code(), &probe.url());
    print!("{text}");
    // One line per sidecar, as the running supervisor last wrote them (src/fleet.rs).
    if let Some(lines) = read_in_state(&opts.state_dir, crate::sidecar_run::STATUS_LINES, am_root()) {
        for line in lines.lines().filter(|l| !l.is_empty()) {
            println!("sidecar: {line}");
        }
    }
    #[cfg(windows)]
    for line in crate::memory_setup_windows::after_restart() {
        println!("memory: {line}");
    }
    #[cfg(target_os = "macos")]
    {
        let source = mac::output("pmset", &["-g".into(), "batt".into()])
            .map(|t| crate::macos_power::parse_batt(&t))
            .unwrap_or(crate::macos_power::PowerSource::Unknown);
        println!("power: {}", source.as_str());
        println!("{}", crate::mac_chip::status_line(crate::mac_chip::brand().as_deref()));
    }
    code
}

/// True when the service is installed (the Windows service, the macOS LaunchDaemon's plist);
/// `start`/`stop` then go through the service manager.
fn service_installed(opts: &Options) -> bool {
    #[cfg(windows)]
    {
        matches!(crate::windows_service::query(&opts.name), Ok(Some(_)))
    }
    #[cfg(target_os = "macos")]
    {
        mac::installed(opts).is_some()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = opts;
        false
    }
}

/// A lock in the state folder, held until this is dropped.
pub struct StateLock(std::fs::File);

impl Drop for StateLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn lock_state(dir: &Path, name: &str, write: bool, create: bool) -> std::io::Result<StateLock> {
    #[cfg(unix)]
    let file = {
        let folder = if am_root() {
            crate::held_folder::Folder::open(dir)?
        } else {
            crate::held_folder::Folder::of_root(dir)?
        };
        folder.open_lock(name, write, create)?
    };
    #[cfg(not(unix))]
    let file = {
        let mut options = std::fs::File::options();
        options.read(true).write(write).create(create);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(dir.join(name))?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "lock is not a regular file"));
        }
        file
    };
    if write {
        file.try_lock()?;
    } else {
        file.try_lock_shared()?;
    }
    Ok(StateLock(file))
}

/// Holds the folders of the node's sidecars for one run: making them anew sets each aside for a while,
/// and who undoes an update would take that for a run that was cut off. A run that undoes one holds them
/// until the service has started, as from then on nobody makes them anew. Ends with the run that has it.
///
/// # Errors
/// Another run holds them (it is not waited for), or the lock cannot be made.
pub fn hold_folders(state_dir: &Path) -> Result<StateLock, String> {
    let held = std::fs::create_dir_all(state_dir).and_then(|()| lock_state(state_dir, FOLDERS_LOCK, true, true));
    held.map_err(|e| {
        let lock = state_dir.join(FOLDERS_LOCK);
        if e.kind() == std::io::ErrorKind::WouldBlock {
            format!("{}: another install or update is at work on the sidecars' folders. Wait until it has finished, then install or update again", lock.display())
        } else {
            format!("{}: {e}", lock.display())
        }
    })
}

fn claim_state_dir(dir: &Path) -> std::io::Result<StateLock> {
    std::fs::create_dir_all(dir)?;
    // Serialize the initial removal of an old stop file with new stop requests.
    let _stop_request = lock_state(dir, STOP_LOCK, true, true)?;
    let owner = lock_state(dir, SUPERVISOR_LOCK, true, true)?;
    match std::fs::remove_file(dir.join(STOP_FILE)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(owner)
}

fn supervisor_active(opts: &Options) -> std::io::Result<bool> {
    match lock_state(&opts.state_dir, SUPERVISOR_LOCK, false, false) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(supervisor_heartbeat(opts)),
        Err(e) => Err(e),
    }
}

fn supervisor_heartbeat(opts: &Options) -> bool {
    let (text, _) = status_report(&opts.name, "", read_status_file(opts).as_deref(), unix_now(), None, "");
    text.contains("\nsupervisor: running\n")
}

fn supervisor_running(opts: &Options) -> bool {
    supervisor_active(opts).unwrap_or_else(|_| supervisor_heartbeat(opts))
}

/// Waits up to `secs` for `done`, checking every 200 ms.
fn wait_for(secs: u64, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Starts the installed Windows service, after `doors` ([`crate::firewall::apply_doors`]) made the
/// rules of the ports a paired node holds where they are missing or changed. Every version's `ragon update`
/// starts the new tree with this command, elevated, and an older one runs no other command of a
/// tree without sidecars. A rule that cannot be made is said and stops no start.
#[cfg_attr(not(windows), allow(dead_code))]
fn start_service(name: &str, doors: impl FnOnce(&str) -> Result<(), String>, start: impl FnOnce(&str) -> Result<(), String>) -> Result<(), String> {
    if let Err(e) = doors(name) {
        eprintln!("server start: the paired node's {e} (run `ragon server start{}` once as an administrator)", name_flag(name));
    }
    start(name)
}

/// The daemon must see the hold even if a setup was interrupted. Never follow
/// the profile link from a process running as the service account.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn mac_advisor_half(marker: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(marker) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// A service start after an update can run as another account. Check the box-wide
/// registration as well as an in-progress setup in the calling profile.
fn advisor_half() -> Result<bool, String> {
    #[cfg(windows)]
    if crate::windows_service::query(crate::advisor_stage::SERVICE)
        .map_err(|error| error.to_string())?.is_some()
    {
        return Ok(true);
    }
    #[cfg(target_os = "macos")]
    if mac_advisor_half(Path::new("/Library/Application Support/Ragon/advisor-half")).map_err(|error| error.to_string())? {
        return Ok(true);
    }
    let Some(home) = ragon_airgapped::home_dir() else {
        return Ok(false);
    };
    let path = home.join(".local/share/dreamference/advisor/state.json");
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let state = crate::json::parse(&text)?;
            match state.get("half") {
                None | Some(crate::json::Value::Null) => Ok(false),
                Some(half) if half.as_u64().is_some() => Ok(true),
                _ => Err("invalid half in the Advisor setup".into()),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

fn advisor_refuses_start() -> bool {
    match advisor_half() {
        Ok(false) => return false,
        Ok(true) => eprintln!("This machine holds an Advisor half; run `ragon-admin advisor remove` before starting the model server."),
        Err(error) => eprintln!("Cannot check this machine's Advisor setup: {error}; the model server stays stopped."),
    }
    true
}

fn start(opts: &Options) -> i32 {
    if advisor_refuses_start() {
        return 1;
    }
    if service_installed(opts) {
        // A node from before one of the services beside it gets it here: an update ends with this
        // start, elevated and from the new program. The model is served without them too; no job or
        // no Night Shift task runs then.
        #[cfg(windows)]
        for work in Work::ALL {
            match crate::job_service::ensure(work, &opts.name) {
                Ok(made) => made.iter().for_each(|line| println!("{line}")),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => eprintln!("server start: {}: {e}", work.undone()),
                Err(e) => eprintln!("server start: {}: {e}", crate::job_service::missing(work, &opts.name)),
            }
        }
        #[cfg(windows)]
        if let Err(e) = start_service(&opts.name, crate::firewall::apply_doors, |n| crate::windows_service::start(n).map_err(|e| e.to_string())) {
            eprintln!("server start: {e}");
            return 1;
        }
        #[cfg(target_os = "macos")]
        if let Err(code) = mac::start_daemon(opts) {
            return code;
        }
    } else {
        if supervisor_running(opts) {
            println!("server start: already running");
            return status(opts);
        }
        if opts.engine.is_empty() {
            eprintln!("server start: the {} service is not installed; give the engine after `--`", opts.name);
            return 2;
        }
        #[cfg(unix)]
        if refused_by_hand(opts, am_root(), "start") {
            return 1;
        }
        if let Err(e) = spawn_detached(opts) {
            eprintln!("server start: {e}");
            return 1;
        }
    }
    wait_for(opts.wait_s.max(5), || supervisor_running(opts));
    let healthy = wait_for(opts.wait_s, || {
        read_status_file(opts).is_some_and(|t| t.contains("\nstate: healthy\n") || t.contains("\nstate: battery\n"))
    });
    let code = status(opts);
    if healthy || supervisor_running(opts) { 0 } else { code.max(1) }
}

fn spawn_detached(opts: &Options) -> std::io::Result<()> {
    std::fs::create_dir_all(&opts.state_dir)?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(opts.state_dir.join(SUPERVISOR_LOG))?;
    let exe = std::env::current_exe()?;
    let mut command = std::process::Command::new(exe);
    command
        .args(run_args(opts, false))
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
        keep_std_handles_from_children();
        if command.spawn().is_ok() {
            return Ok(());
        }
        // The caller's job forbids breakaway (some remote shells): start inside it.
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command.spawn().map(|_| ())
}

/// Windows hands every inheritable handle to a child, not only its standard ones: the detached
/// supervisor would hold the caller's stdout pipe open for as long as it runs, so a caller reading
/// `server start`'s output to the end (a script, `$x = ragon server start`) would wait for the
/// server to stop. Our own standard handles are made non-inheritable before the spawn.
#[cfg(windows)]
pub fn keep_std_handles_from_children() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain Win32 calls on this process's own standard handles.
        unsafe {
            let handle = GetStdHandle(which);
            if handle != 0 && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

fn stop(opts: &Options) -> i32 {
    if service_installed(opts) {
        #[cfg(windows)]
        if let Err(e) = crate::windows_service::stop(&opts.name, Duration::from_secs(opts.wait_s.max(30))) {
            eprintln!("server stop: {e}");
            return 1;
        }
        #[cfg(target_os = "macos")]
        if let Err(code) = mac::stop_daemon(opts) {
            return code;
        }
    } else {
        let requested = (|| {
            let request_guard = match lock_state(&opts.state_dir, STOP_LOCK, true, false) {
                Ok(lock) => Some(lock),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            let running = if request_guard.is_some() {
                supervisor_active(opts)?
            } else {
                supervisor_heartbeat(opts)
            };
            if !running {
                return Ok(false);
            }
            ask_stop(&opts.state_dir, am_root()).map(|()| true)
        })();
        match requested {
            Ok(true) => {}
            Ok(false) => {
                println!("server stop: not running");
                status(opts);
                return 0;
            }
            Err(e) => {
                eprintln!("server stop: {e}");
                return 1;
            }
        }
        if !wait_for(opts.wait_s.max(30), || matches!(supervisor_active(opts), Ok(false))) {
            eprintln!("server stop: the supervisor did not stop");
            return 1;
        }
    }
    status(opts);
    0
}

fn install(opts: &Options) -> i32 {
    #[cfg(windows)]
    {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                eprintln!("server install: {e}");
                return 1;
            }
        };
        let mut words = vec![exe.display().to_string()];
        words.extend(run_args(opts, true));
        let command_line = windows_command_line(&words);
        let account = opts.account.clone().unwrap_or_else(|| format!(r"NT SERVICE\{}", opts.name));
        let plans = match crate::sidecar_run::install_plans(
            &opts.state_dir,
            opts.sidecars_dir.as_deref(),
            &exe,
        ) {
            Ok(plans) => plans,
            Err(e) => {
                eprintln!("server install: sidecar folders: {e}");
                return 1;
            }
        };
        let own_folders =
            crate::sidecar_run::own_folders(&opts.state_dir, plans.as_deref().unwrap_or_default());
        if let Err(e) = crate::windows_service::install(&opts.name, &account, &command_line, &opts.state_dir, &own_folders) {
            eprintln!("server install: {e}");
            return 1;
        }
        println!("installed service {} as {account}", opts.name);
        println!("command line: {command_line}");
        // The engine's memory check before a load reads the GPU Adapter Memory counter, which a
        // virtual service account may not read: Performance Monitor Users grants that and nothing
        // else (counters.rs). Another account (`--account`) is the administrator's to set up.
        let virtual_account = account.eq_ignore_ascii_case(&format!(r"NT SERVICE\{}", opts.name));
        if virtual_account {
            if let Err(e) = crate::counters::grant(&opts.name) {
                eprintln!("server install: {e}; the service is removed again");
                let _ = crate::windows_service::uninstall(&opts.name);
                return 1;
            }
            println!("performance counters: {account} is a member of Performance Monitor Users (the engine's memory check reads the GPU's)");
        }
        for work in Work::ALL {
            use crate::job_service::{ensure, program, remove};
            // One an earlier node left behind is made anew: the installer has reset the folders' rights.
            match remove(work, &opts.name, &program(&opts.name)).and_then(|_| ensure(work, &opts.name)) {
                Ok(made) => made.iter().for_each(|line| println!("{line}")),
                Err(e) => {
                    eprintln!("server install: the service {}: {e}; the service is removed again", work.name(&opts.name));
                    if virtual_account {
                        let _ = crate::counters::revoke(&opts.name);
                    }
                    remove_beside(&opts.name);
                    let _ = crate::windows_service::uninstall(&opts.name);
                    return 1;
                }
            }
        }
        // An advertising node is reached from the LAN: the model server's port, the web UI's and
        // mDNS, for their own programs, on Private and Domain networks only (WINDOWS_NODE §7).
        if opts.advertise.is_some() {
            let engine = opts.engine.first().map(String::as_str).unwrap_or_default();
            if let Err(e) = crate::firewall::apply(&opts.name, &exe.display().to_string(), engine, opts.port) {
                eprintln!("server install: {e}; the service is removed again");
                if virtual_account {
                    let _ = crate::counters::revoke(&opts.name);
                }
                remove_beside(&opts.name);
                let _ = crate::windows_service::uninstall(&opts.name);
                return 1;
            }
            println!("firewall: {} (UDP 5353, ragon), {} (TCP {}, ragon web), {} (TCP {}, the engine), {} and {} (TCP {} and {}, ragon once paired), Private and Domain only",
                crate::firewall::mdns_rule_name(&opts.name), crate::firewall::web_rule_name(&opts.name), crate::firewall::WEB_PORT,
                crate::firewall::tcp_rule_name(&opts.name), opts.port,
                crate::firewall::front_rule_name(&opts.name), crate::firewall::link_rule_name(&opts.name), opts.port,
                crate::firewall::port_beside(opts.port, crate::firewall::LINK_PORT_OFFSET));
        }
        // The sidecars' LAN ports (a descriptor's `bind: lan`), for their own programs, Private and
        // Domain only (Q16). The service account cannot make rules, so they are made here; after a
        // port change in the settings, `server sidecar firewall` makes them again.
        if let Some(plans) = plans {
            // Each sidecar's own folder, private to the service (a bridge's keys live there), read
            // back after it is set. A folder that is not private stops the install: the service is
            // removed again before it ever runs, so no sidecar writes a key into an open folder.
            match crate::sidecar_run::make_first_private_dirs(&opts.state_dir, &plans, &account) {
                Ok(dirs) => {
                    for (d, said) in &dirs {
                        said.iter().for_each(|line| println!("{line}"));
                        println!("sidecar folder: {} (SYSTEM, Administrators, {account}; checked)", d.display());
                    }
                }
                Err(e) => {
                    eprintln!("server install: sidecar folders: {e}; the service is removed again");
                    if opts.advertise.is_some() {
                        let _ = crate::firewall::remove(&opts.name);
                    }
                    if virtual_account {
                        let _ = crate::counters::revoke(&opts.name);
                    }
                    remove_beside(&opts.name);
                    let _ = crate::windows_service::uninstall(&opts.name);
                    return 1;
                }
            }
            match sidecar_rules_step(&opts.name, Ok(plans), crate::firewall::apply_sidecars) {
                Ok(lines) => {
                    for line in &lines {
                        println!("{line}");
                    }
                }
                // Not a node without them: a confined sidecar's blocks are part of what the install
                // promises (I1), so the install fails and is undone, as for the folders above.
                Err(e) => {
                    eprintln!("server install: {e}; the service is removed again");
                    let _ = crate::firewall::remove(&opts.name);
                    if virtual_account {
                        let _ = crate::counters::revoke(&opts.name);
                    }
                    remove_beside(&opts.name);
                    let _ = crate::windows_service::uninstall(&opts.name);
                    return 1;
                }
            }
        }
        0
    }
    #[cfg(target_os = "macos")]
    {
        mac::install(opts)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = opts;
        eprintln!("server install is Windows and macOS only");
        2
    }
}

/// Takes the services beside the node's away again, when an install is undone.
#[cfg(windows)]
fn remove_beside(name: &str) {
    let program = crate::job_service::program(name);
    for work in Work::ALL {
        let _ = crate::job_service::remove(work, name, &program);
    }
}

fn uninstall(opts: &Options) -> i32 {
    #[cfg(windows)]
    {
        use crate::installed_node::{Registered, registered};
        use crate::job_service::Removal;
        use crate::service_profile;

        // Whose service it is, before anything of it is touched (#2846).
        let read = crate::windows_service::command_line(&opts.name).and_then(|line| Ok((line, crate::windows_service::account(&opts.name)?)));
        let (line, account) = match read {
            Ok(read) => read,
            Err(e) => {
                eprintln!("server uninstall: {e}; nothing was changed");
                return 1;
            }
        };
        let found = registered(&opts.name, &crate::installed_node::own_program(), &crate::start_guard::rescue(), line.as_deref(), account.as_deref());
        if found == Registered::Foreign {
            eprintln!("server uninstall: the service {} was not made by `ragon server install`; it and its account's profile are left as they are, nothing was changed", opts.name);
            return 1;
        }
        // The rules go whether or not the service is still there (an earlier uninstall that
        // stopped half-way, or a hand-made removal of the service).
        let rules = crate::firewall::remove(&opts.name);
        if let Err(e) = &rules {
            eprintln!("server uninstall: {e}");
        }
        // What `server setup` changed for this node, where the value is still the one it set (tracker #4443).
        let set_up = opts.name != DEFAULT_SERVICE_NAME || crate::host_setup_windows::uninstalled();
        // The membership goes too, also when the service is already gone (its SID is computed).
        let counters = crate::counters::revoke(&opts.name);
        if let Err(e) = &counters {
            eprintln!("server uninstall: {e}");
        }
        // The services beside it second: the node's service starts them again while it runs.
        let program = crate::job_service::program(&opts.name);
        if let Err(e) = crate::windows_service::uninstall(&opts.name) {
            eprintln!("server uninstall: {e}");
            return 1;
        }
        let beside = Work::ALL.map(|work| (work, crate::job_service::remove(work, &opts.name, &program)));
        for (_, removed) in &beside {
            match removed {
                Ok(Removal::Foreign(left)) => println!("{left}"),
                Ok(_) => {}
                Err(e) => eprintln!("server uninstall: {e}"),
            }
        }
        let what = if found == Registered::Nothing { "is not installed; removed" } else { "removed, with" };
        println!("service {} {what} its firewall rules and its Performance Monitor Users membership", opts.name);
        // The profiles of the accounts that were a removed service's own (#2365). Without that service
        // nothing says whose a profile is, so it stays.
        let root = service_profile::system_root();
        let mut own = Vec::new();
        match found {
            Registered::Node { own_account: true } => own.push(opts.name.clone()),
            Registered::Node { own_account: false } => {
                println!("the service ran as {}; that account's profile is left as it is", account.unwrap_or_default());
            }
            Registered::Nothing | Registered::Foreign => {
                if let Some(path) = service_profile::profile_path(&root, &opts.name).filter(|path| std::path::Path::new(path).exists()) {
                    println!("{path} stays: no service {} is installed that says whose profile it is", opts.name);
                }
            }
        }
        own.extend(beside.iter().filter(|(_, removed)| matches!(removed, Ok(Removal::Removed))).map(|(work, _)| work.name(&opts.name)));
        for service in &own {
            service_profile::message(&root, service, &service_profile::remove(service)).iter().for_each(|line| println!("{line}"));
        }
        if set_up && rules.is_ok() && counters.is_ok() && beside.iter().all(|(_, removed)| removed.is_ok()) { 0 } else { 1 }
    }
    #[cfg(target_os = "macos")]
    {
        mac::uninstall(opts)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = opts;
        eprintln!("server uninstall is Windows and macOS only");
        2
    }
}

/// Whether this is root, which alone changes a Mac's settings.
#[cfg(target_os = "macos")]
pub fn is_root() -> bool {
    mac::is_root()
}

/// macOS: the LaunchDaemon and the power settings through `launchctl` and `pmset`. Changing either
/// needs root; reading them (`server status`) does not.
#[cfg(target_os = "macos")]
mod mac {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::{Options, run_args, supervisor_running, wait_for};
    use crate::common_folder;
    use crate::macos_launchd::{self as launchd, Kind, Step};
    use crate::macos_power as power;

    unsafe extern "C" {
        fn geteuid() -> u32;
        fn kill(pid: i32, sig: i32) -> i32;
    }

    pub fn is_root() -> bool {
        // SAFETY: a plain system call.
        unsafe { geteuid() == 0 }
    }

    /// A command's stdout and stderr together, or `None` when it cannot be run.
    pub fn output(program: &str, args: &[String]) -> Option<String> {
        let out = ragon_safegit::programs::given(program).ok()?.args(args).output().ok()?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Some(text)
    }

    /// A command's exit status (`None` when a signal ended it) and its stdout and stderr together.
    fn status_output(program: &str, args: &[String]) -> Option<(Option<i32>, String)> {
        let out = ragon_safegit::programs::given(program).ok()?.args(args).output().ok()?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Some((out.status.code(), text))
    }

    /// Runs a command; on failure its exit status and what it said.
    fn run_status(program: &str, args: &[String]) -> Result<(), launchd::Failed> {
        match ragon_safegit::programs::given(program).and_then(|mut command| command.args(args).output()) {
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => Err(launchd::Failed {
                status: out.status.code(),
                said: format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
            }),
            Err(e) => Err(launchd::Failed { status: None, said: format!("{program}: {e}") }),
        }
    }

    fn run(program: &str, args: &[String]) -> Result<(), String> {
        run_status(program, args).map_err(|f| format!("{program} {} failed: {}", args.join(" "), f.said.trim()))
    }

    /// The uid of the account logged in at the console (an agent's session), if any.
    fn console_uid() -> Option<u32> {
        output("stat", &["-f".into(), "%u".into(), "/dev/console".into()])?.trim().parse().ok()
    }

    /// The installed kind (MN4 a or b), from the plist that exists.
    pub fn installed(opts: &Options) -> Option<Kind> {
        launchd::installed_kind(&opts.name, |p| p.exists(), console_uid())
    }

    fn uid_of(account: &str) -> Option<u32> {
        output("id", &["-u".into(), account.to_string()])?.trim().parse().ok()
    }

    fn loaded(kind: Kind, opts: &Options) -> bool {
        status_output("launchctl", &launchd::print_args(kind, &opts.name))
            .is_some_and(|(status, text)| launchd::print_says_loaded(status, &text))
    }

    fn disabled(kind: Kind, opts: &Options) -> bool {
        output("launchctl", &launchd::print_disabled_args(kind))
            .is_some_and(|t| launchd::parse_disabled(&t, &opts.name))
    }

    fn state_of(kind: Kind, opts: &Options) -> launchd::ServiceState {
        let loaded = loaded(kind, opts);
        launchd::ServiceState::from_launchctl(loaded, !loaded && disabled(kind, opts))
    }

    fn pid_alive(pid: u32) -> bool {
        // SAFETY: signal 0 only checks that the process exists. EPERM (another user's) is alive too.
        let rc = unsafe { kill(pid as i32, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
    }

    /// `launchctl bootout`, then wait (bounded) until launchd no longer has the service and the
    /// old supervisor, which stops its engine first, has exited: a `bootstrap` before that fails
    /// with error 5 (rel10-drill-prep 09:38Z, the old supervisor was alive 20 s after the bootout).
    fn bootout_and_wait(kind: Kind, opts: &Options) -> Result<(), String> {
        let pid = bootout(kind, opts)?;
        wait_unloaded(kind, opts, pid);
        Ok(())
    }

    /// `launchctl bootout`; the pid the service ran with, if it was running.
    fn bootout(kind: Kind, opts: &Options) -> Result<Option<u32>, String> {
        let pid =
            output("launchctl", &launchd::print_args(kind, &opts.name)).and_then(|t| launchd::parse_print_pid(&t));
        let args = launchd::bootout_args(kind, &opts.name);
        if let Err(f) = run_status("launchctl", &args) {
            // 36, "Operation now in progress": launchd is still stopping it; the wait covers it.
            if f.status != Some(36) {
                return Err(format!("launchctl {} failed: {}", args.join(" "), f.said.trim()));
            }
        }
        Ok(pid)
    }

    /// Waits up to [`launchd::UNLOAD_WAIT_S`] until launchd no longer has the service and `pid` exited.
    fn wait_unloaded(kind: Kind, opts: &Options, pid: Option<u32>) {
        let gone = wait_for(launchd::UNLOAD_WAIT_S, || !loaded(kind, opts) && !pid.is_some_and(pid_alive));
        if !gone {
            eprintln!(
                "{} is still {} {} s after the bootout; going on",
                launchd::label_for(&opts.name),
                pid.filter(|&p| pid_alive(p)).map_or("loaded".to_string(), |p| format!("running (pid {p})")),
                launchd::UNLOAD_WAIT_S
            );
        }
    }

    /// `launchctl enable`: a disabled service refuses `bootstrap`. A failure here is only reported;
    /// the bootstrap that follows says what is wrong.
    fn enable(kind: Kind, opts: &Options) {
        if let Err(e) = run("launchctl", &launchd::enable_args(kind, &opts.name)) {
            eprintln!("{e}");
        }
    }

    /// `launchctl bootstrap`, retried once after 5 s on error 5, with a message naming the state.
    fn bootstrap(kind: Kind, opts: &Options, state: launchd::ServiceState) -> Result<(), String> {
        launchd::bootstrap_retrying(
            || run_status("launchctl", &launchd::bootstrap_args(kind, &opts.name)),
            || std::thread::sleep(std::time::Duration::from_secs(launchd::BOOTSTRAP_RETRY_S)),
        )
        .map_err(|f| launchd::bootstrap_failure(kind, &opts.name, state, &f))
    }

    fn need_root(kind: Kind, opts: &Options, what: &str) -> Result<(), String> {
        // SAFETY: a plain system call.
        let me = unsafe { geteuid() };
        if me == 0 || kind == Kind::Agent(me) {
            return Ok(());
        }
        Err(super::only_root(opts, what, &launchd::label_for(&opts.name)))
    }

    /// `server start` with the daemon installed: load it (RunAtLoad starts it), or start a loaded one.
    pub fn start_daemon(opts: &Options) -> Result<(), i32> {
        let kind = installed(opts).unwrap_or(Kind::Daemon);
        let started = need_root(kind, opts, "start").and_then(|()| {
            let state = state_of(kind, opts);
            for step in launchd::start_plan(state == launchd::ServiceState::Loaded) {
                match step {
                    Step::Enable => enable(kind, opts),
                    Step::Kickstart => run("launchctl", &launchd::kickstart_args(kind, &opts.name))?,
                    Step::Bootstrap => bootstrap(kind, opts, state)?,
                    _ => {}
                }
            }
            Ok(())
        });
        started.map_err(|e| {
            eprintln!("server start: {e}");
            1
        })
    }

    /// `server stop` with the daemon installed: unload it. launchd sends the supervisor SIGTERM and
    /// it stops the engine; the daemon stays stopped until `server start` or the next boot.
    pub fn stop_daemon(opts: &Options) -> Result<(), i32> {
        let kind = installed(opts).unwrap_or(Kind::Daemon);
        let stopped = need_root(kind, opts, "stop").and_then(|()| {
            if loaded(kind, opts) { bootout_and_wait(kind, opts) } else { Ok(()) }
        });
        if let Err(e) = stopped {
            eprintln!("server stop: {e}");
            return Err(1);
        }
        if !wait_for(opts.wait_s.max(30), || !supervisor_running(opts)) {
            eprintln!("server stop: the supervisor did not stop");
            return Err(1);
        }
        Ok(())
    }

    pub fn install(opts: &Options) -> i32 {
        match install_steps(opts) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("server install: {e}");
                1
            }
        }
    }

    /// Gives [`launchd::COMMON_DIR`] to the service's account, whoever had it before.
    fn give_common_folder(uid: u32) -> Result<(), String> {
        let own = |at: &Path, uid: u32| std::os::unix::fs::lchown(at, Some(uid), None);
        common_folder::give(Path::new(launchd::NODE_HOME), uid, own).map_err(|e| format!("cannot give {} to the service's account: {e}", launchd::COMMON_DIR))
    }

    fn install_steps(opts: &Options) -> Result<(), String> {
        if !is_root() {
            return Err(super::only_root(opts, "install", ""));
        }
        // MN4 (a): the role account, never a person's (the installer creates it, a hidden system
        // user). MN4 (b): the login account whose session runs the agent (automatic login).
        let agent = opts.launchd.as_deref() == Some("agent") || (opts.launchd.is_none() && !launchd::MN4_DAEMON);
        let default_account =
            if agent { std::env::var("SUDO_USER").unwrap_or_default() } else { launchd::ROLE_ACCOUNT.to_string() };
        let account = opts.account.clone().unwrap_or(default_account);
        let Some(uid) = uid_of(&account) else {
            return Err(format!("the account {account:?} does not exist; the installer creates the role account"));
        };
        let kind = launchd::kind_to_install(opts.launchd.as_deref(), Some(uid))?;
        let state = &opts.state_dir;
        // First: a refusal leaves the installed node as it is.
        let before = match installed(opts) {
            Some(Kind::Agent(uid)) => Some(uid),
            Some(Kind::Daemon) => std::fs::read_to_string(launchd::plist_path(Kind::Daemon, &opts.name))
                .ok()
                .and_then(|text| uid_of(&launchd::user_name(&text)?)),
            None => None,
        };
        let folder = crate::state_folder::close(state, uid, before)?;
        if kind == Kind::Daemon {
            give_common_folder(uid)?;
        }
        let exe = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
        let mut words = vec![exe.display().to_string()];
        words.extend(run_args(opts, false));
        let state_text = state.display().to_string();
        let daemon = match kind {
            Kind::Daemon => launchd::Daemon { user_name: account.clone(), ..launchd::Daemon::new(&opts.name, words, &state_text) },
            Kind::Agent(_) => launchd::Daemon::agent(&opts.name, words, &state_text),
        };
        // A reinstall, also from the other kind: unload what is there (and wait until it is gone),
        // enable (a disabled service refuses bootstrap), then load (absent / loaded / disabled).
        let old = installed(opts).unwrap_or(kind);
        let state = state_of(old, opts);
        let load_now = kind != Kind::Agent(uid) || console_uid() == Some(uid);
        let path = launchd::plist_path(kind, &opts.name);
        let mut old_pid = None;
        for step in launchd::install_plan(state, load_now) {
            match step {
                Step::Bootout => old_pid = bootout(old, opts)?,
                Step::WaitUnloaded => wait_unloaded(old, opts, old_pid),
                Step::WritePlist => {
                    if old != kind {
                        let _ = std::fs::remove_file(launchd::plist_path(old, &opts.name));
                    }
                    std::fs::write(&path, launchd::plist(&daemon))
                        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                        .map_err(|e| format!("cannot chmod {}: {e}", path.display()))?;
                }
                Step::Enable => enable(kind, opts),
                Step::Bootstrap => bootstrap(kind, opts, state)?,
                Step::Kickstart => {}
            }
        }
        if !load_now {
            println!("{account} is not logged in: the agent starts at its next (automatic) login");
        }
        println!("installed {} as {account}: {}", daemon.label, path.display());
        // The power settings are the person's to agree to: `server setup` asks (src/host_setup_mac.rs).
        println!("what the node needs of this Mac's settings: ragon server setup");
        Ok(())
    }

    pub fn uninstall(opts: &Options) -> i32 {
        match uninstall_steps(opts) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("server uninstall: {e}");
                1
            }
        }
    }

    fn uninstall_steps(opts: &Options) -> Result<(), String> {
        if !is_root() {
            return Err(super::only_root(opts, "uninstall", ""));
        }
        // Whichever kind is installed (MN4 a or b); the saved power settings are restored either way.
        if let Some(kind) = installed(opts) {
            if loaded(kind, opts) {
                bootout_and_wait(kind, opts)?;
            }
            let path = launchd::plist_path(kind, &opts.name);
            std::fs::remove_file(&path).map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
        }
        // One look for the folder: what is read and what is deleted lie in the same one. Settings
        // that cannot be restored are said, and the rest of the uninstall is done.
        let mut restored = true;
        match crate::held_folder::Folder::open(&opts.state_dir) {
            Ok(folder) => {
                let saved = opts.state_dir.join(power::SAVED_FILE);
                let now = || output("pmset", &["-g".into(), "custom".into()]).ok_or("pmset -g custom failed".to_string());
                match power::restore_saved(&folder, &saved, 0, now, |args| run("pmset", args)) {
                    Ok(Some(said)) => println!("{said}"),
                    Ok(None) => {}
                    Err(why) => {
                        eprintln!("server uninstall: {why}");
                        restored = false;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                eprintln!("server uninstall: power settings not restored: {}: {e}", opts.state_dir.display());
                restored = false;
            }
        }
        // The pairing stays in the state folder; its service says it again when it is installed again.
        common_folder::uninstalled(Path::new(launchd::NODE_HOME), &opts.state_dir)
            .map_err(|e| format!("cannot delete {} in {}: {e}", launchd::FACT_FILE, launchd::COMMON_DIR))?;
        println!("removed {}; the state directory {} is kept", launchd::label_for(&opts.name), opts.state_dir.display());
        if restored { Ok(()) } else { Err("done, but for the power settings".into()) }
    }
}

/// One argument quoted the way `CommandLineToArgvW` and the MSVC runtime read it back.
pub fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// A service command line: the program path always quoted (a path with spaces and no quotes is the
/// classic unquoted-service-path hole), the arguments quoted when they need it.
pub fn windows_command_line(words: &[String]) -> String {
    let mut out = String::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if i == 0 {
            out.push('"');
            out.push_str(word);
            out.push('"');
        } else {
            out.push_str(&quote_windows_arg(word));
        }
    }
    out
}

/// The state directory of a supervisor, for the drills.
pub fn status_path(state_dir: &Path) -> PathBuf {
    state_dir.join(STATUS_FILE)
}

/// The sidecars' firewall rules at install, made through APPLY (`firewall::apply_sidecars`): the
/// lines to print, or why the install must fail (the plans could not be read, or a rule could not
/// be made; the script then leaves the rules of the last good run as they were).
#[cfg_attr(not(windows), allow(dead_code))]
fn sidecar_rules_step(
    service: &str,
    plans: Result<Vec<crate::sidecar::Plan>, String>,
    apply: impl FnOnce(&str, &[crate::firewall::SidecarRule]) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let rules = crate::sidecar_run::firewall_rules(&plans.map_err(|e| format!("sidecar firewall rules: {e}"))?);
    apply(service, &rules).map_err(|e| format!("sidecar firewall rules: {e}"))?;
    Ok(rules.iter().map(|r| r.describe(service)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::State;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[cfg(unix)]
    #[test]
    fn mac_daemon_keeps_the_hold_until_the_setup_releases_it() {
        let marker = std::env::temp_dir().join(format!("ragon-advisor-hold-{}", std::process::id()));
        assert!(!mac_advisor_half(&marker).unwrap());
        std::os::unix::fs::symlink("a-profile-the-daemon-cannot-read", &marker).unwrap();
        assert!(mac_advisor_half(&marker).unwrap());
        std::fs::remove_file(&marker).unwrap();
        assert!(!mac_advisor_half(&marker).unwrap());
    }

    /// #1432: what every updater runs from the new tree, whatever sidecars that tree describes.
    #[test]
    fn a_start_makes_the_paired_nodes_rules_first_and_a_refused_rule_stops_no_start() {
        for refused in [false, true] {
            let calls = std::cell::RefCell::new(Vec::new());
            let step = |what: &str, name: &str| calls.borrow_mut().push(format!("{what} {name}"));
            let doors = |n: &str| {
                step("doors", n);
                if refused { Err("firewall rules: Access is denied.".to_string()) } else { Ok(()) }
            };
            start_service("ragon-node", doors, |n| {
                step("start", n);
                Ok(())
            })
            .unwrap();
            assert_eq!(*calls.borrow(), ["doors ragon-node", "start ragon-node"]);
        }
        assert_eq!(start_service("n", |_| Ok(()), |_| Err("no such service".into())), Err("no such service".into()));
    }

    #[test]
    fn an_engine_that_moves_keeps_every_other_argument() {
        let args = |text: &str| text.split(' ').map(String::from).collect::<Vec<_>>();
        let mac = args("RAGON_METAL_PROJ=fp8 /x/ragon-serve --model m --host 0.0.0.0 --port 8000 --sessions 2");
        assert_eq!(super::loopback_args(mac, 18000), args("RAGON_METAL_PROJ=fp8 /x/ragon-serve --model m --sessions 2 --host 127.0.0.1 --port 18000"));
        let joined = args("--host=0.0.0.0 --port=8000 --port 1 --hosts x");
        assert_eq!(super::loopback_args(joined, 18000), args("--hosts x --host 127.0.0.1 --port 18000"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_mac_node_accepts_a_jobs_dir() {
        let args: Vec<String> =
            ["run", "--jobs-dir", "/j", "--", "/e"].iter().map(|a| a.to_string()).collect();
        assert_eq!(parse(&args).unwrap().jobs_dir, Some(PathBuf::from("/j")));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn an_install_without_root_changes_nothing() {
        assert!(!super::mac::is_root(), "run the tests as an ordinary user");
        let state = std::env::temp_dir().join(format!("install-without-root-{}", std::process::id()));
        let words = ["install", "--state-dir", state.to_str().unwrap(), "--", "/x/ragon-serve"].map(String::from);
        assert_eq!(super::mac::install(&parse(&words).unwrap()), 1);
        assert!(!state.exists());
    }

    #[test]
    fn four_windows_sessions_keep_engine_default_without_opt_in() {
        let opts = parse(&args(&["run", "--", r"C:\Ragon\engine\RAGON-SERVE.EXE", "--sessions", "4"])).unwrap();
        assert_eq!(engine_launch_args(&opts, true), opts.engine[1..]);
        for service in [true, false] {
            let line = run_args(&opts, service);
            assert!(!line.iter().any(|a| a == "--windows-four-session-batch"));
            assert!(!parse(&line[1..]).unwrap().windows_four_session_batch);
        }
    }

    #[test]
    fn windows_batch_opt_in_reaches_direct_detached_and_service_runs() {
        let engine = r"C:\Ragon\engine\RAGON-SERVE.EXE";
        let engine_args = [engine, "--max-context", "131072", "--sessions", "4", "--kv-pool-mb", "8192"];
        let mut expected = args(&engine_args[1..]);
        expected.extend(args(&["--batch", "4"]));

        for command in ["run", "start", "install"] {
            let mut words = args(&[command, "--windows-four-session-batch", "--"]);
            words.extend(args(&engine_args));
            let opts = parse(&words).unwrap();
            let run = if command == "run" {
                opts
            } else {
                parse(&run_args(&opts, command == "install")[1..]).unwrap()
            };
            assert_eq!(engine_launch_args(&run, true), expected, "{command}");
            assert_eq!(engine_launch_args(&run, false), engine_args[1..], "{command}");
        }
    }

    #[test]
    fn windows_batch_opt_in_preserves_explicit_batch_and_other_engine_invocations() {
        let engine = r"C:\Ragon\engine\RAGON-SERVE.EXE";
        for engine_args in [
            vec![engine, "--sessions", "4", "--batch", "1"],
            vec![engine, "--batch=2", "--sessions=4"],
            vec![engine, "--sessions", "2"],
            vec![engine, "--sessions", "8"],
            vec![engine],
            vec!["other.exe", "--sessions", "4"],
        ] {
            let mut words = args(&["run", "--windows-four-session-batch", "--"]);
            words.extend(args(&engine_args));
            let opts = parse(&words).unwrap();
            assert_eq!(engine_launch_args(&opts, true), opts.engine[1..]);
        }
    }

    #[test]
    fn parses_options_and_the_engine_after_the_separator() {
        let o = parse(&args(&["run", "--state-dir", "/tmp/s", "--port", "18123", "--", "engine", "--port", "18123"]))
            .unwrap();
        assert_eq!(o.command, "run");
        assert_eq!(o.name, "ragon-node");
        assert_eq!(o.port, 18123);
        assert_eq!(o.state_dir, PathBuf::from("/tmp/s"));
        assert_eq!(o.engine, args(&["engine", "--port", "18123"]));
        assert!(parse(&args(&["run", "--port", "1"])).unwrap_err().contains("needs the engine"));
        assert!(parse(&args(&["bogus"])).is_err());
        assert!(parse(&args(&["status", "--port"])).unwrap_err().contains("needs a value"));
        assert!(parse(&args(&["status"])).is_ok());
    }

    #[test]
    fn run_args_round_trip_through_parse() {
        let jobs = Some(PathBuf::from("/j d"));
        let mut words = vec!["start", "--state-dir", "/x y/s", "--port", "9", "--start-timeout", "20"];
        words.extend(["--jobs-dir", "/j d"]);
        words.extend(["--", "e", "a b"]);
        let o = parse(&args(&words)).unwrap();
        let again = parse(&run_args(&o, true)[1..]).unwrap();
        assert_eq!(again.jobs_dir, jobs);
        assert_eq!(again.command, "run");
        assert!(again.service);
        assert_eq!(again.state_dir, o.state_dir);
        assert_eq!(again.port, 9);
        assert_eq!(again.start_timeout_s, Some(20));
        assert_eq!(again.engine, o.engine);
        assert_eq!(again.advertise, None);
    }

    #[test]
    fn the_node_id_to_advertise_reaches_the_service_command_line() {
        // install.ps1 passes `--advertise <node id>` when the usage names it; the installed
        // service's `run` must carry it, or nothing advertises the node.
        let o = parse(&args(&["install", "--port", "8000", "--advertise", " 7c1e-id ", "--", "e"])).unwrap();
        assert_eq!(o.advertise.as_deref(), Some("7c1e-id"));
        let line = run_args(&o, true);
        let again = parse(&line[1..]).unwrap();
        assert_eq!((again.command.as_str(), again.service), ("run", true));
        assert_eq!(again.advertise.as_deref(), Some("7c1e-id"));
        assert!(USAGE.contains("--advertise"), "install.ps1 reads the usage for --advertise");
        for bad in [vec!["run", "--advertise"], vec!["run", "--advertise", "", "--", "e"], vec!["run", "--advertise", "--port", "--", "e"]] {
            assert!(parse(&args(&bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_hooks_hear_an_unchanged_state_again_only_when_they_ask() {
        let minute = Some(Duration::from_secs(60));
        assert!(on_state_due(true, None, Duration::ZERO));
        assert!(!on_state_due(false, None, Duration::from_secs(3600)));
        assert!(!on_state_due(false, minute, Duration::from_secs(59)));
        assert!(on_state_due(false, minute, Duration::from_secs(60)));
        assert_eq!(NoHooks.recheck(), None);
    }

    #[test]
    fn the_firewall_rules_follow_the_port_and_name_their_programs() {
        let s = crate::firewall::install_script("ragon-node", r"C:\R\bin\ragon.exe", r"C:\R\engine\ragon-serve.exe", 8123);
        assert!(s.contains(r"-Protocol TCP -LocalPort 8123 -Program 'C:\R\engine\ragon-serve.exe' -Profile Private,Domain"));
        assert!(s.contains(r"-Protocol UDP -LocalPort 5353 -Program 'C:\R\bin\ragon.exe' -Profile Private,Domain"));
        assert!(s.contains(r"-Protocol TCP -LocalPort 3100 -Program 'C:\R\bin\ragon.exe' -Profile Private,Domain"));
        assert!(!s.contains("Public") && !s.contains("Ragon-mDNS-"));
    }

    #[test]
    fn windows_quoting() {
        assert_eq!(quote_windows_arg("plain"), "plain");
        assert_eq!(quote_windows_arg(""), "\"\"");
        assert_eq!(quote_windows_arg("a b"), "\"a b\"");
        assert_eq!(quote_windows_arg(r"C:\Program Data\x\"), r#""C:\Program Data\x\\""#);
        assert_eq!(quote_windows_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(
            windows_command_line(&args(&[r"C:\Ragon\bin\ragon.exe", "server", "run", "--state-dir", r"C:\Program Data\R"])),
            r#""C:\Ragon\bin\ragon.exe" server run --state-dir "C:\Program Data\R""#
        );
    }

    fn file(state: State, supervisor_pid: Option<u32>, updated: u64) -> String {
        let snap = Snapshot {
            state,
            engine_pid: Some(4242),
            restarts: 2,
            last_exit: Some(-1),
            next_start_s: None,
            last_error: None,
        };
        status_file_text("ragon-node", "http://127.0.0.1:18123/v1/models", &snap, supervisor_pid, updated)
    }

    const NOW: u64 = 1_795_600_800;

    #[test]
    fn status_output_is_stable() {
        let (text, code) =
            status_report("ragon-node", "running", Some(&file(State::Healthy, Some(77), NOW - 2)), NOW, Some(200), "unused");
        assert_eq!(
            text,
            "service: ragon-node\n\
             service_state: running\n\
             supervisor: running\n\
             state: healthy\n\
             supervisor_pid: 77\n\
             engine_pid: 4242\n\
             url: http://127.0.0.1:18123/v1/models\n\
             probe: ok\n\
             restarts: 2\n\
             last_exit: -1\n\
             next_start_s: none\n\
             last_error: none\n\
             updated: 2026-11-25T09:59:58Z\n"
        );
        assert_eq!(code, 0);
    }

    #[test]
    fn the_start_line_names_pid_start_and_boot() {
        assert_eq!(
            start_line(4242, 1_766_160_000, Some(1_766_100_000)),
            format!(
                "supervisor start: pid=4242 started={} host_boot={}",
                crate::core::utc_timestamp(1_766_160_000),
                crate::core::utc_timestamp(1_766_100_000)
            )
        );
        assert!(!start_line(1, 1_766_160_000, None).contains("host_boot"));
    }

    #[test]
    fn status_without_a_supervisor_has_the_same_keys() {
        let keys = |t: &str| core::parse_status(t).into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        let (live, _) = status_report("ragon-node", "n/a", Some(&file(State::Healthy, Some(77), NOW)), NOW, Some(200), "u");
        let (absent, code) = status_report("ragon-node", "not installed", None, NOW, None, "http://127.0.0.1:8000/v1/models");
        assert_eq!(keys(&live), keys(&absent));
        assert_eq!(code, 3);
        assert!(absent.contains("\nsupervisor: absent\nstate: stopped\nsupervisor_pid: none\nengine_pid: none\n"));
        assert!(absent.contains("\nurl: http://127.0.0.1:8000/v1/models\nprobe: no answer\n"));
        let (stale, code) = status_report("ragon-node", "n/a", Some(&file(State::Healthy, Some(77), NOW - 60)), NOW, None, "u");
        assert!(stale.contains("\nsupervisor: stale\nstate: stopped\n"));
        assert_eq!(code, 3);
        let (stopped, _) = status_report("ragon-node", "n/a", Some(&file(State::Stopped, None, NOW)), NOW, None, "u");
        assert!(stopped.contains("\nsupervisor: stopped\nstate: stopped\n"));
        let (unhealthy_probe, code) =
            status_report("ragon-node", "n/a", Some(&file(State::Healthy, Some(77), NOW)), NOW, Some(401), "u");
        assert!(unhealthy_probe.contains("\nprobe: http 401\n"));
        assert_eq!(code, 3);
    }

    #[test]
    fn on_battery_the_engine_still_serves_and_the_status_says_so() {
        use crate::macos_power::{Battery, status_on_battery};
        let low = Battery { charge: Some(12), admitting: false };
        let on_battery = status_on_battery(&file(State::Healthy, Some(77), NOW), &low);
        let (text, code) = status_report("ragon-node", "running", Some(&on_battery), NOW, Some(200), "u");
        assert_eq!(code, 0, "serving on battery is not a failure");
        assert!(text.contains("\nsupervisor: running\nstate: battery\n"), "{text}");
        assert!(text.ends_with("\nupdated: 2026-11-25T10:00:00Z\ncharge: 12\nadmission: closed\n"), "{text}");
        let (_, code) = status_report("ragon-node", "running", Some(&on_battery), NOW, None, "u");
        assert_eq!(code, 3, "the probe still decides");
        // A stale file from a supervisor on battery: the 13 shared keys only.
        let (stale, _) = status_report("ragon-node", "n/a", Some(&on_battery), NOW + 60, None, "u");
        assert!(stale.ends_with("\nupdated: 2026-11-25T10:00:00Z\n"), "{stale}");
    }

    #[test]
    fn an_install_fails_when_a_sidecar_rule_cannot_be_made() {
        use crate::sidecar::{Descriptor, Folders, Policy, Settings, Tier};
        let folders = Folders { install: PathBuf::from("/i"), data_root: PathBuf::from("/d"), state: PathBuf::from("/d/node") };
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        let text = r#"{"schema": 1, "id": "netbird-server", "program": "netbird-server.exe", "network": "confined"}"#;
        let plan = Descriptor::parse(text, "netbird-server").unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders).unwrap();
        // Made: both blocks are printed, for a sidecar that is still off.
        let mut asked = Vec::new();
        let lines = sidecar_rules_step("ragon-node", Ok(vec![plan.clone()]), |service, rules| {
            asked.extend(rules.iter().map(|r| (service.to_string(), r.port_name.clone())));
            Ok(())
        })
        .unwrap();
        assert_eq!(asked, [("ragon-node".to_string(), "block-inbound".to_string()), ("ragon-node".to_string(), "block-outbound".to_string())]);
        assert!(lines.len() == 2 && lines[0].contains("every inbound connection") && lines[1].contains("every outbound connection"), "{lines:?}");
        // Refused by the firewall, or no plans: the install fails with the reason.
        let refused = sidecar_rules_step("ragon-node", Ok(vec![plan]), |_, _| Err("Access is denied".into())).unwrap_err();
        assert_eq!(refused, "sidecar firewall rules: Access is denied");
        let unread = sidecar_rules_step("ragon-node", Err("policy.json: no budget".into()), |_, _| panic!("nothing to apply")).unwrap_err();
        assert!(unread.contains("no budget"), "{unread}");
    }

    #[test]
    fn the_service_name_is_checked_when_the_options_are_read() {
        for bad in ["", "a b", "x-SC-y", "x-sc-y", "node-SC", "a/b", "caf\u{e9}"] {
            let e = parse(&args(&["status", "--name", bad])).unwrap_err();
            assert!(e.contains("--name") && e.contains("no '-SC-'"), "{bad:?}: {e}");
        }
        assert!(parse(&args(&["status", "--name", &"a".repeat(65)])).is_err());
        assert_eq!(parse(&args(&["status", "--name", "node_2-a"])).unwrap().name, "node_2-a");
    }

    #[test]
    fn the_sidecars_dir_is_read_and_reaches_the_service_command_line() {
        assert_eq!(parse(&args(&["status"])).unwrap().sidecars_dir, None);
        assert!(parse(&args(&["status", "--sidecars-dir"])).unwrap_err().contains("needs a value"));
        let o = parse(&args(&["start", "--sidecars-dir", "/s d/sc", "--", "e"])).unwrap();
        assert_eq!(o.sidecars_dir, Some(PathBuf::from("/s d/sc")));
        let run = run_args(&o, true);
        let at = run.iter().position(|a| a == "--sidecars-dir").expect("the flag is passed on");
        assert_eq!(run[at + 1], "/s d/sc");
        assert_eq!(parse(&run[1..]).unwrap().sidecars_dir, o.sidecars_dir);
        let none = parse(&args(&["start", "--", "e"])).unwrap();
        assert!(!run_args(&none, true).iter().any(|a| a == "--sidecars-dir"));
    }

    #[test]
    fn stop_on_drop_sets_every_flag_on_a_return_and_on_a_panic() {
        let (a, b) = (AtomicBool::new(false), AtomicBool::new(false));
        drop(StopOnDrop([&a, &b]));
        assert!(a.load(Ordering::SeqCst) && b.load(Ordering::SeqCst));
        let (c, d) = (AtomicBool::new(false), AtomicBool::new(false));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = StopOnDrop([&c, &d]);
            panic!("stop_on_drop test panic");
        }));
        assert!(r.is_err());
        assert!(c.load(Ordering::SeqCst) && d.load(Ordering::SeqCst), "an unwinding loop must still stop its threads");
    }

    #[test]
    fn a_panic_is_written_to_the_log_while_the_guard_is_held_and_not_after() {
        let dir = std::env::temp_dir().join(format!("ragon-cli-panic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join(SUPERVISOR_LOG);
        let guard = log_panics_to(log.clone());
        let _ = std::thread::Builder::new().name("loop-under-test".into()).spawn(|| panic!("first\nsecond")).unwrap().join();
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("server run: panic in thread loop-under-test:"), "{text}");
        assert!(text.contains("first; second") && !text.contains("first\nsecond"), "{text}");
        drop(guard);
        let _ = std::thread::spawn(|| panic!("after the guard")).join();
        // Only this panic counts: another test's panic that began under the guard may still be on its way into the file.
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(!text.contains("after the guard"), "a dropped guard stops logging: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lines_written_at_the_same_moment_stay_whole() {
        let dir = std::env::temp_dir().join(format!("ragon-cli-lines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join(SUPERVISOR_LOG);
        std::thread::scope(|s| {
            for t in 0..8 {
                let log = &log;
                s.spawn(move || (0..200).for_each(|n| append_log(log, &format!("writer {t} line {n} end"))));
            }
        });
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(text.lines().count(), 1600);
        for line in text.lines() {
            assert!(line.starts_with("server run: writer ") && line.ends_with(" end") && line.matches("server run").count() == 1, "{line}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder of the test's own with a file outside of it that no one is to change.
    #[cfg(unix)]
    fn state_and_outside(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("ragon-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let state = base.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let outside = base.join("outside");
        std::fs::write(&outside, "theirs\nstate: healthy\n").unwrap();
        (base, state, outside)
    }

    /// #1827: root reads the status in `stop` and `start`, and writes the stop file, in a folder
    /// that the service's account owns.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_state_folder_is_neither_read_nor_written_through() {
        use std::os::unix::fs::symlink;
        let (base, state, outside) = state_and_outside("links");
        symlink(&outside, state.join(STATUS_FILE)).unwrap();
        assert_eq!(read_in_state(&state, STATUS_FILE, false), None);
        symlink(&outside, state.join(STOP_FILE)).unwrap();
        ask_stop(&state, false).unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "theirs\nstate: healthy\n");
        assert_eq!(read_in_state(&state, STOP_FILE, false).as_deref(), Some("stop\n"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// #1827: the state folder lies below a folder of the service's account, which puts a link to
    /// another one in its place. As root nothing is read or written through it.
    #[cfg(unix)]
    #[test]
    fn root_follows_no_link_on_the_way_to_the_state_folder() {
        let (base, state, _) = state_and_outside("way");
        let base = base.canonicalize().unwrap();
        let (state, elsewhere, theirs) = (base.join(state.file_name().unwrap()), base.join("elsewhere"), base.join("theirs"));
        std::fs::create_dir_all(elsewhere.join("state")).unwrap();
        std::fs::write(elsewhere.join("state").join(STATUS_FILE), "secret\n").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &theirs).unwrap();
        assert_eq!(read_in_state(&theirs.join("state"), STATUS_FILE, true), None);
        assert!(ask_stop(&theirs.join("state"), true).is_err());
        assert!(!elsewhere.join("state").join(STOP_FILE).exists());
        ask_stop(&state, true).unwrap();
        assert_eq!(read_in_state(&state, STOP_FILE, true).as_deref(), Some("stop\n"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// #1928: `server run` by hand makes the check `server start` makes, and the installed daemon,
    /// which runs its command as the folder's own account, is served. No root here: the account
    /// that asks is given.
    #[cfg(unix)]
    #[test]
    fn root_runs_nothing_by_hand_in_another_accounts_state_folder() {
        let (base, state, _) = state_and_outside("run");
        if am_root() {
            std::os::unix::fs::chown(&state, Some(4242), None).unwrap();
        }
        let by_hand = parse(&args(&["run", "--state-dir", state.to_str().unwrap(), "--", "/x/engine"])).unwrap();
        // What `install` writes into the daemon's plist, after the program and `server`.
        let daemon = parse(&run_args(&by_hand, false)[1..]).unwrap();
        let served = |opts: &Options, root: bool| {
            let mut served = false;
            let code = serve_as(opts, root, || {
                served = true;
                0
            });
            (code, served)
        };
        assert_eq!(served(&by_hand, true), (1, false), "root by hand");
        assert_eq!(served(&daemon, false), (0, true), "the daemon's own account");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// #1946: the Mac node's launcher adds the engine it found for this account; under sudo it has to
    /// be found again, from the same settings.
    #[cfg(unix)]
    #[test]
    fn a_refusal_repeats_what_was_typed_and_not_what_the_caller_added() {
        let typed = args(&["install", "--port", "4100"]);
        let mut line = typed.clone();
        line.extend(args(&["--", "/usr/bin/env", "/home/user/engine/bin/ragon-serve"]));
        let opts = parse_typed(&line, &typed, &[]).unwrap();
        assert_eq!(opts.engine, line[4..], "what is run has the engine");
        assert_eq!(only_root(&opts, "install", ""), "needs root: sudo ragon server install --port 4100");
        let env = args(&["RAGON_MAC_MODE=slower", "RAGON_METAL_PROJ=it's"]);
        assert_eq!(
            only_root(&parse_typed(&line, &typed, &env).unwrap(), "install", ""),
            r"needs root: sudo RAGON_MAC_MODE=slower RAGON_METAL_PROJ='it'\''s' ragon server install --port 4100"
        );
    }

    /// #1891 #1929 #1932: what is told to run is what was typed, every flag of it, also one that
    /// names what looks like the default: under sudo another default may hold.
    #[cfg(unix)]
    #[test]
    fn a_refusal_repeats_every_flag_that_was_typed() {
        let here = default_state_dir().display().to_string();
        let flags: [&[&str]; 16] = [
            &[],
            &["--name", "my-node"],
            &["--name", DEFAULT_SERVICE_NAME],
            &["--state-dir", &here],
            &["--state-dir", "/tmp/it's a $HOME; `here`"],
            &["--host", "192.0.2.7"],
            &["--host", DEFAULT_HOST],
            &["--port", "4100"],
            &["--wait", "120"],
            &["--wait", "10"],
            &["--start-timeout", "30"],
            &["--account", "me"],
            &["--launchd", "agent"],
            &["--advertise", "node-1"],
            &["--jobs-dir", "/tmp/j o b s", "--sidecars-dir", "/tmp/s"],
            &["--service", "--name", "my-node", "--wait", "120", "--host", "192.0.2.7"],
        ];
        for verb in ["start", "stop", "install", "uninstall"] {
            for flags in flags {
                let mut line = args(&[verb]);
                line.extend(args(flags));
                if verb == "install" {
                    line.extend(args(&["--", "/opt/ragon serve", "--model", "q", ""]));
                }
                let told = only_root(&parse(&line).unwrap(), verb, "ai.dreamference.x");
                let command = told.split_once("sudo ragon server ").map(|(_, command)| command).unwrap();
                // As the shell the administrator pastes it into reads it.
                let words = std::process::Command::new("sh").args(["-c", &format!("printf '%s\\0' {command}")]).output().unwrap();
                assert!(words.status.success(), "{command}");
                let words: Vec<String> = String::from_utf8(words.stdout).unwrap().split_terminator('\0').map(String::from).collect();
                assert_eq!(words, line, "{command}");
            }
        }
    }
}
