//! `server job <submit|list|status|logs|fetched|cancel|exec|runner|prune> [--jobs-dir D] ...`:
//! the node's job commands (Python's `NodeJob` on the Linux node, `ragon-admin node job-exec`
//! there). Records and output are the Linux node's, so the sender reads both alike.
//!
//! - `submit` reads the request (JSON) from stdin and prints the record;
//! - `list` prints every record (a JSON array), `status <id>` one;
//! - `logs <id> [--offset N] [--follow]` prints the output, following while the job runs, and
//!   exits with the job's code;
//! - `fetched <id>` starts the short keep, `cancel <id>` stops a job;
//! - `exec [--sandbox none|unelevated] [--ragon P] [--permission-profile N] <id>` runs one job
//!   (the runner starts it in the job's Job Object, with `--service NAME` when it is that service's; on Unix with
//!   `--runner-pid PID`: the job stops when that process is no longer its parent);
//! - `runner [--once]` runs the queue in this process (the supervisor runs it as a thread with
//!   `server run --jobs-dir D`, not on Windows); `--service NAME` runs it as that Windows service (src/job_service.rs);
//! - `prune` removes the jobs whose keep is over.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::cli::AirgapReader;
use crate::job_exec::{self, DEFAULT_PERMISSION_PROFILE, Sandbox};
use crate::job_runner::{self, ProcessSpawner, Runner};
use crate::job_service;
use crate::jobs::{self, NodePolicy, Store};
use crate::json::{self, Value};

const USAGE: &str = "usage: server job <submit|list|status|logs|fetched|cancel|exec|runner|prune> \
[--jobs-dir D] [--offset N] [--follow] [--once] [--sandbox none|unelevated|seatbelt] [--ragon P] \
[--permission-profile N] [--service NAME] [--runner-pid PID] [--xcode-select P] [--socket P] [--job-uid UID] [<id>]";

/// The Mac node's jobs folder (specs/DREAMFERENCE_MAC_NODE.md §4.5).
pub const MAC_JOBS_DIR: &str = "/Library/Application Support/Ragon/jobs";
pub const JOBS_DIR_ENV: &str = "RAGON_JOBS_DIR";

/// The node's jobs folder: `%ProgramData%\Ragon\jobs` on Windows, `/Library/Application Support/Ragon/jobs`
/// on macOS (unless `RAGON_JOBS_DIR` overrides it), `$CODEX_HOME/jobs` or `~/.ragon/jobs` elsewhere.
pub fn default_jobs_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(JOBS_DIR_ENV).filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        return base.join("Ragon").join("jobs");
    }
    if cfg!(target_os = "macos") {
        return PathBuf::from(MAC_JOBS_DIR);
    }
    if let Some(home) = std::env::var_os("CODEX_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(home).join("jobs");
    }
    let home = ragon_airgapped::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".ragon").join("jobs")
}

/// The default sandbox of `exec`: the unelevated `ragon sandbox` when this program is the
/// launcher on Windows, Seatbelt when it is the launcher on macOS, none otherwise (the drill
/// binary; Linux nodes use the Python node).
pub fn default_sandbox() -> Sandbox {
    let exe = std::env::current_exe().unwrap_or_default();
    let is_launcher = exe.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("ragon"));
    if cfg!(windows) && is_launcher {
        Sandbox::Unelevated { ragon: exe, profile: DEFAULT_PERMISSION_PROFILE.into() }
    } else if cfg!(target_os = "macos") && is_launcher {
        Sandbox::Seatbelt
    } else {
        Sandbox::None
    }
}

#[derive(Debug, Default)]
struct JobOptions {
    jobs_dir: Option<PathBuf>,
    offset: u64,
    follow: bool,
    once: bool,
    service: Option<String>,
    #[cfg(unix)]
    runner_pid: Option<u32>,
    sandbox: Option<String>,
    ragon: Option<PathBuf>,
    profile: Option<String>,
    xcode_select: Option<PathBuf>,
    socket: Option<PathBuf>,
    job_uid: Option<u32>,
    id: Option<String>,
}

fn parse(args: &[String]) -> Result<JobOptions, String> {
    let mut opts = JobOptions::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--jobs-dir" => opts.jobs_dir = Some(PathBuf::from(value("--jobs-dir")?)),
            "--offset" => opts.offset = value("--offset")?.parse().map_err(|_| "--offset needs a number".to_string())?,
            "--follow" | "-f" => opts.follow = true,
            "--once" => opts.once = true,
            "--service" => opts.service = Some(value("--service")?),
            #[cfg(unix)]
            "--runner-pid" => opts.runner_pid = Some(value("--runner-pid")?.parse().map_err(|_| "--runner-pid needs a number".to_string())?),
            "--sandbox" => opts.sandbox = Some(value("--sandbox")?),
            "--ragon" => opts.ragon = Some(PathBuf::from(value("--ragon")?)),
            "--permission-profile" => opts.profile = Some(value("--permission-profile")?),
            "--xcode-select" => opts.xcode_select = Some(PathBuf::from(value("--xcode-select")?)),
            "--socket" => opts.socket = Some(PathBuf::from(value("--socket")?)),
            "--job-uid" => opts.job_uid = Some(value("--job-uid")?.parse().map_err(|_| "--job-uid needs a number".to_string())?),
            "-h" | "--help" => return Err(USAGE.to_string()),
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}\n{USAGE}")),
            other if opts.id.is_none() => opts.id = Some(other.to_string()),
            other => return Err(format!("unexpected argument {other:?}\n{USAGE}")),
        }
    }
    Ok(opts)
}

fn sandbox_of(opts: &JobOptions) -> Result<Sandbox, String> {
    match opts.sandbox.as_deref() {
        None => Ok(default_sandbox()),
        Some("none") => Ok(Sandbox::None),
        Some("seatbelt") => Ok(Sandbox::Seatbelt),
        Some("unelevated") => {
            let ragon = match &opts.ragon {
                Some(path) => path.clone(),
                None => std::env::current_exe().map_err(|e| format!("--sandbox unelevated needs --ragon: {e}"))?,
            };
            Ok(Sandbox::Unelevated { ragon, profile: opts.profile.clone().unwrap_or_else(|| DEFAULT_PERMISSION_PROFILE.into()) })
        }
        Some(other) => Err(format!("unknown sandbox {other:?} (none, unelevated or seatbelt)")),
    }
}

/// Runs `server job <args>` and returns the exit code. `airgapped` says whether the node is at `on`;
/// asked when a job is submitted and when it starts. Without it no job starts here.
pub fn run(args: &[String], airgapped: Option<AirgapReader>) -> i32 {
    let Some((verb, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    let opts = match parse(rest) {
        Ok(opts) => opts,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    let store = Store::new(opts.jobs_dir.clone().unwrap_or_else(default_jobs_dir));
    let needs_id = matches!(verb.as_str(), "status" | "logs" | "fetched" | "cancel" | "exec");
    let id = opts.id.clone().unwrap_or_default();
    if needs_id && !jobs::is_job_id(&id) {
        eprintln!("server job {verb} needs a job id\n{USAGE}");
        return 2;
    }
    match verb.as_str() {
        "submit" => submit(
            &store,
            &mut std::io::stdin(),
            opts.xcode_select,
            airgapped.is_some_and(|on| on()),
        ),
        "list" => {
            let mut records = store.records();
            records.sort_by(|a, b| {
                let key = |r: &Value| r.get("submitted").and_then(Value::as_str).unwrap_or("").to_string();
                key(a).cmp(&key(b))
            });
            println!("{}", Value::Array(records).to_json_pretty().trim_end());
            0
        }
        "status" => match store.read(&id) {
            Some(record) => {
                print!("{}", record.to_json_pretty());
                0
            }
            None => {
                eprintln!("no job {id}");
                1
            }
        },
        "logs" => logs(&store, &id, opts.offset, opts.follow),
        "fetched" => done(store.mark_fetched(&id, &job_exec::now()), &id, "is not finished"),
        "cancel" => done(store.cancel(&id, &job_exec::now()), &id, "has already finished"),
        "exec" => match sandbox_of(&opts) {
            Ok(sandbox) => {
                #[cfg(windows)]
                if let Some(Err(e)) = opts.service.as_deref().map(crate::windows_service::allow_identify) {
                    eprintln!("cannot let the node's service identify this job: {e}");
                }
                #[cfg(unix)]
                if let Some(runner) = opts.runner_pid {
                    job_exec::stop_with_runner(&store, &id, runner);
                }
                let mut permit = job_service::Permit::new(level_of(opts.service.clone(), airgapped));
                job_exec::execute(&store, &id, &sandbox, &mut permit)
            }
            Err(message) => {
                eprintln!("{message}");
                2
            }
        },
        "runner" => runner(store, &opts, airgapped),
        "prune" => {
            for id in job_exec::prune(&store, job_exec::unix_now()) {
                println!("{id}");
            }
            0
        }
        other => {
            eprintln!("unknown job command {other:?}\n{USAGE}");
            2
        }
    }
}

fn done(result: Result<bool, String>, id: &str, otherwise: &str) -> i32 {
    match result {
        Ok(true) => 0,
        Ok(false) => {
            eprintln!("job {id} {otherwise}");
            1
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn submit(
    store: &Store,
    input: &mut dyn Read,
    xcode_select: Option<PathBuf>,
    airgapped: bool,
) -> i32 {
    let mut text = String::new();
    if let Err(e) = input.read_to_string(&mut text) {
        eprintln!("cannot read the request: {e}");
        return 2;
    }
    let request = match json::parse(&text) {
        Ok(request) => request,
        Err(e) => {
            eprintln!("the request is not JSON: {e}");
            return 2;
        }
    };
    let mut policy = NodePolicy::default();
    if xcode_select.is_some() {
        policy.xcode_select = xcode_select;
    }
    if airgapped {
        policy.airgap = "on".into();
    }
    match store.submit(&request, &policy, &job_exec::now()) {
        Ok(record) => {
            print!("{}", record.to_json_pretty());
            0
        }
        Err(reason) => {
            eprintln!("{reason}");
            1
        }
    }
}

fn logs(store: &Store, id: &str, offset: u64, follow: bool) -> i32 {
    let mut position = offset;
    let mut stdout = std::io::stdout();
    loop {
        let record = store.read(id);
        let finished = record.as_ref().is_none_or(|r| jobs::is_final(jobs::status_of(r)));
        let before = position;
        match job_exec::copy_output(store, id, position, &mut stdout) {
            Ok(next) => position = next,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
        if !follow || (finished && position == before) {
            let Some(record) = record else {
                eprintln!("no job {id}");
                return 1;
            };
            if !follow {
                return 0;
            }
            if let Some(note) = record.get("note").and_then(Value::as_str) {
                let _ = stdout.flush();
                eprintln!("\n{note}");
            }
            return job_exec::result_code(&record);
        }
        if !finished {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

/// Who says the level of the node: to the Windows service `service` and the jobs it starts, whose
/// account may not read it, the node's service; to everything else its own reader.
fn level_of(service: Option<String>, airgapped: Option<AirgapReader>) -> Option<job_service::NodeLevel> {
    #[cfg(windows)]
    if let Some(own) = service {
        return Some(Box::new(move || job_service::node_level(&own)));
    }
    let _ = service;
    let on = airgapped?;
    Some(Box::new(move || Ok(on())))
}

fn runner(store: Store, opts: &JobOptions, airgapped: Option<AirgapReader>) -> i32 {
    let sandbox = match sandbox_of(opts) {
        Ok(sandbox) => sandbox,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    if let Err(e) = std::fs::create_dir_all(&store.root) {
        eprintln!("cannot create {}: {e}", store.root.display());
        return 1;
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut runner = Runner::new(store.clone(), ProcessSpawner, job_runner::exec_prefix(exe), sandbox);
    // Elsewhere `exec` alone asks: it can start the job without the network.
    runner.level = level_of(opts.service.clone(), airgapped).filter(|_| cfg!(windows));
    runner.service = opts.service.clone();
    if opts.once {
        runner.start();
        loop {
            runner.tick();
            if runner.active_ids().is_empty() {
                return 0;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    if let Some(name) = &opts.service {
        #[cfg(windows)]
        {
            let body = Box::new(move |stop: std::sync::Arc<AtomicBool>| {
                runner.run(&stop);
                0
            });
            return crate::windows_service::run_worker_as_service(name, body).unwrap_or_else(|e| {
                eprintln!("server job runner --service: not started by the service manager: {e}");
                1
            });
        }
        #[cfg(not(windows))]
        {
            eprintln!("server job runner --service {name} is Windows only");
            return 2;
        }
    }
    let stop = AtomicBool::new(false);
    #[cfg(unix)]
    {
        run_with_socket(&mut runner, store, opts.socket.clone(), opts.job_uid, None, opts.xcode_select.clone(), &stop)
    }
    #[cfg(not(unix))]
    {
        let _ = (&opts.socket, opts.job_uid, &opts.xcode_select);
        runner.run(&stop);
        0
    }
}

#[cfg(unix)]
fn run_with_socket(
    runner: &mut Runner<ProcessSpawner>,
    store: Store,
    explicit_socket: Option<PathBuf>,
    job_uid: Option<u32>,
    installed_state: Option<PathBuf>,
    xcode_select: Option<PathBuf>,
    stop: &AtomicBool,
) -> i32 {
    use crate::job_socket::{MAX_SOCKET_PATH_LEN, SOCKET_NAME, SocketServer};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    let socket = explicit_socket.clone().unwrap_or_else(|| store.root.join(SOCKET_NAME));
    if explicit_socket.is_none() && socket.as_os_str().len() > MAX_SOCKET_PATH_LEN {
        runner.run(stop);
        return 0;
    }
    let mut server = SocketServer::new(store);
    server.job_uid = job_uid;
    server.installed_state = installed_state;
    if xcode_select.is_some() {
        server.xcode_select = xcode_select;
    }
    let server = Arc::new(server);
    let wake = Arc::clone(&server.wake);
    let sock_stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let server_ref = Arc::clone(&server);
        let sock_path = socket.clone();
        let sock_stop_ref = &sock_stop;
        let listener = scope.spawn(move || server_ref.serve(&sock_path, sock_stop_ref));
        runner.run_with_wake(stop, &wake);
        sock_stop.store(true, Ordering::SeqCst);
        if let Err(e) = listener.join().unwrap_or(Ok(()))
            && explicit_socket.is_some()
        {
            eprintln!("job socket {}: {e}", socket.display());
            return 1;
        }
        0
    })
}

/// Starts the runner as a thread of the supervisor; it stops with `stop`.
pub fn spawn_runner_thread<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    jobs_dir: PathBuf,
    installed_state: Option<PathBuf>,
    stop: &'scope AtomicBool,
) -> Option<std::thread::ScopedJoinHandle<'scope, ()>> {
    if let Err(e) = std::fs::create_dir_all(&jobs_dir) {
        eprintln!("server run: no job runner, cannot create {}: {e}", jobs_dir.display());
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let sandbox = default_sandbox();
    Some(scope.spawn(move || {
        let store = Store::new(jobs_dir);
        let mut runner = Runner::new(store.clone(), ProcessSpawner, job_runner::exec_prefix(exe), sandbox);
        #[cfg(unix)]
        {
            let socket = installed_state.as_ref().map(|state| state.join(crate::job_socket::SOCKET_NAME));
            let _ = run_with_socket(&mut runner, store, socket, None, installed_state, None, stop);
        }
        #[cfg(not(unix))]
        runner.run(stop);
    }))
}

/// What the node says to an operation it does not carry out (the Linux node's `serve-job` refusal,
/// for the job operations).
pub const REFUSAL: &str = "ragon server: this key may only ask for Ragon node operations \
(job-submit, job-list, job-logs, job-fetched, job-cancel, and git's push and fetch of jobs/<name>.git).";

/// The keys `job-list` shows of each record, as the Linux node's `serve-job job-list`.
const LISTED: [&str; 10] =
    ["id", "status", "command", "branch", "submitted", "finished", "exit_code", "note", "fetched", "out_files"];

/// Carries out a job operation as the sender asks for it over SSH (`NodeJobSender`; the Linux
/// node's `ragon-admin node serve-job`), so the sender talks to a Windows node unchanged:
/// `job-submit <request, JSON in URL-safe base64>` (then follows the output), `job-list` (one JSON
/// line per job), `job-logs <id> [<offset>]`, `job-fetched <id>`, `job-cancel <id>` and
/// `job-out <id>` (refused: this node keeps no `--out` folders yet), and `git-receive-pack` and
/// `git-upload-pack` of `jobs/<name>.git` (the sender's push and fetch). Returns None for anything
/// else, an unknown id included; the caller prints [`REFUSAL`] and exits 2.
pub fn serve(store: &Store, operation: &str, args: &[String]) -> Option<i32> {
    match (operation, args) {
        ("job-submit", [encoded]) => return Some(serve_submit(store, encoded)),
        ("job-list", []) => return Some(serve_list(store)),
        (service, [path]) if GIT_SERVICES.contains(&service) => return serve_git(store, service, path),
        _ => {}
    }
    let (id, rest) = args.split_first()?;
    if !jobs::is_job_id(id) || store.read(id).is_none() {
        return None;
    }
    match (operation, rest) {
        ("job-fetched", []) => Some(if store.mark_fetched(id, &job_exec::now()) == Ok(true) { 0 } else { 1 }),
        ("job-cancel", []) => {
            let cancelled = store.cancel(id, &job_exec::now()) == Ok(true);
            println!("{}", if cancelled { "cancelled" } else { "the job is not running" });
            Some(if cancelled { 0 } else { 1 })
        }
        ("job-out", []) => {
            eprintln!("this node does not keep --out folders yet");
            Some(1)
        }
        ("job-logs", []) => Some(logs(store, id, 0, true)),
        ("job-logs", [offset]) if !offset.is_empty() && offset.bytes().all(|b| b.is_ascii_digit()) => {
            Some(logs(store, id, offset.parse().ok()?, true))
        }
        _ => None,
    }
}

/// The git services a sender's `git push` and `git fetch` ask for through the forced command
/// (`NodeJobSender`: the job's commit; Night Shift: a task's base), as the Linux node serves them.
pub const GIT_SERVICES: [&str; 2] = ["git-receive-pack", "git-upload-pack"];

/// The repository name in the path a sender's git names, `jobs/<slug>.git` with or without a
/// leading slash (an `ssh://` URL sends it with one); None for any other path.
pub fn job_repo_slug(path: &str) -> Option<&str> {
    let slug = path.strip_prefix('/').unwrap_or(path).strip_prefix("jobs/")?.strip_suffix(".git")?;
    jobs::is_slug(slug).then_some(slug)
}

/// Runs git's own server side on a job repository of the store (the pattern gitolite uses): a
/// push creates the bare repository the first time, a fetch needs it to exist. Any other path
/// is refused, so a paired key reaches no other repository on this machine. git's stdin and
/// stdout are this process's: they carry the pack, so nothing else may be printed on stdout.
fn serve_git(store: &Store, service: &str, path: &str) -> Option<i32> {
    let Some(repo) = job_repo_slug(path).and_then(|slug| store.repo_path(slug).ok()) else {
        eprintln!("ragon server: only a job repository (jobs/<name>.git) can be pushed to or fetched from.");
        return Some(2);
    };
    if !repo.is_dir() {
        if service != "git-receive-pack" {
            eprintln!("ragon server: no such job repository.");
            return Some(2);
        }
        if let Some(parent) = repo.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            eprintln!("could not create {}: {e}", parent.display());
            return Some(1);
        }
        let created = job_exec::git(&["init", "--quiet", "--bare", &repo.display().to_string()]);
        if created.code != 0 {
            eprintln!("could not create the job repository: {}", created.stderr.trim());
            return Some(1);
        }
    }
    // `git receive-pack`, not `git-receive-pack`: Git for Windows keeps the dashed programs off PATH.
    let verb = service.trim_start_matches("git-");
    match job_exec::git_command().arg(verb).arg(&repo).status() {
        Ok(status) => Some(status.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("ragon server: could not run git ({e}); a node that serves jobs needs Git for Windows on its PATH.");
            Some(1)
        }
    }
}

/// The sender's account may not read the level of a Windows node (its web home is closed to it), so the
/// record has the level that was asked for; the job service asks the node's service for the level before
/// it starts the job, and refuses it at `on` (`job_service::node_level`).
fn serve_submit(store: &Store, encoded: &str) -> i32 {
    let request = base64_url_decode(encoded)
        .and_then(|bytes| String::from_utf8(bytes).map_err(|_| "the request is not UTF-8".to_string()))
        .and_then(|text| json::parse(&text).map_err(|e| format!("the request is not JSON: {e}")))
        .and_then(|request| store.submit(&request, &NodePolicy::default(), &job_exec::now()));
    let record = match request {
        Ok(record) => record,
        Err(reason) => {
            eprintln!("❌ The node refused the job: {reason}");
            return 2;
        }
    };
    let id = jobs::id_of(&record).to_string();
    let field = |key: &str| record.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let host = crate::host::host_name().unwrap_or_else(|| "the node".into());
    let network = if field("airgapped") == "on" { "off" } else { "on" };
    println!(
        "🚀 Job {id} queued on {host} (memory {}, time {}, network {network}, lane {}).",
        field("memory"),
        field("time"),
        jobs::lane_of(&record)
    );
    logs(store, &id, 0, true)
}

fn serve_list(store: &Store) -> i32 {
    job_exec::prune(store, job_exec::unix_now());
    let mut records = store.records();
    records.sort_by(|a, b| {
        let key = |r: &Value| r.get("submitted").and_then(Value::as_str).unwrap_or("").to_string();
        key(a).cmp(&key(b))
    });
    for record in records {
        println!("{}", list_entry(&record).to_json());
    }
    0
}

/// One record projected to the keys `job-list` prints (`LISTED` + `prune_after`).
pub fn list_entry(record: &Value) -> Value {
    let mut listed: Vec<(String, Value)> =
        LISTED.iter().map(|key| (key.to_string(), record.get(key).cloned().unwrap_or(Value::Null))).collect();
    // Nothing is lost while the job still runs.
    if jobs::result_unsaved(record) && jobs::is_final(jobs::status_of(record)) {
        listed.push(("result_unsaved".into(), Value::Bool(true)));
    }
    let after = prune_after(record).map(Value::str).unwrap_or(Value::Null);
    listed.push(("prune_after".into(), after));
    Value::Object(listed)
}

/// When a finished job may be pruned (`fetched` + a day, `finished` + 14 days); None while it runs.
pub fn prune_after(record: &Value) -> Option<String> {
    if !jobs::is_final(jobs::status_of(record)) {
        return None;
    }
    let at = |key: &str| record.get(key).and_then(Value::as_str).and_then(jobs::parse_utc_timestamp);
    let when = match (at("fetched"), at("finished").or_else(|| at("submitted"))) {
        (Some(fetched), _) => fetched + jobs::KEEP_AFTER_FETCH_S,
        (None, Some(finished)) => finished + jobs::KEEP_UNFETCHED_S,
        (None, None) => return None,
    };
    Some(crate::core::utc_timestamp(when))
}

/// Decodes URL-safe base64, padded or not (Python's `urlsafe_b64encode`).
pub fn base64_url_decode(text: &str) -> Result<Vec<u8>, String> {
    let digits = text.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(digits.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in digits {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return Err("the request is not URL-safe base64".into()),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if digits.len() % 4 == 1 {
        return Err("the request is not URL-safe base64".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn options_parse() {
        let opts = parse(&args(&["--jobs-dir", "/j", "--follow", "--offset", "7", "abc"])).unwrap();
        assert_eq!(opts.jobs_dir, Some(PathBuf::from("/j")));
        assert!(opts.follow);
        assert_eq!(opts.offset, 7);
        assert_eq!(opts.id.as_deref(), Some("abc"));
        assert!(parse(&args(&["a", "b"])).is_err());
        assert!(parse(&args(&["--bogus"])).is_err());
        let opts = parse(&args(&["--sandbox", "unelevated", "--ragon", "r.exe", "x"])).unwrap();
        assert_eq!(
            sandbox_of(&opts).unwrap(),
            Sandbox::Unelevated { ragon: PathBuf::from("r.exe"), profile: DEFAULT_PERMISSION_PROFILE.into() }
        );
        assert!(sandbox_of(&parse(&args(&["--sandbox", "elevated"])).unwrap()).is_err());
    }

    #[test]
    fn verbs_need_an_id() {
        assert_eq!(
            run(
                &args(&["status", "--jobs-dir", "/nonexistent-ragon-jobs"]),
                None
            ),
            2
        );
        assert_eq!(run(&args(&["bogus"]), None), 2);
        assert_eq!(run(&[], None), 2);
    }

    #[test]
    fn base64_decodes_as_python_encodes() {
        // base64.urlsafe_b64encode(b'{"a": "\xff~?"}') and the same without padding.
        assert_eq!(base64_url_decode("eyJhIjogIsO_fj8ifQ==").unwrap(), "{\"a\": \"\u{ff}~?\"}".as_bytes());
        assert_eq!(base64_url_decode("eyJhIjogIsO_fj8ifQ").unwrap(), "{\"a\": \"\u{ff}~?\"}".as_bytes());
        assert_eq!(base64_url_decode("").unwrap(), b"");
        assert!(base64_url_decode("ab+c").is_err());
        assert!(base64_url_decode("abcde").is_err());
    }

    #[test]
    fn operations_outside_the_job_ones_are_refused() {
        let store = Store::new(std::env::temp_dir().join(format!("ragon-serve-{}", std::process::id())));
        let a = |items: &[&str]| args(items);
        assert_eq!(serve(&store, "job-cancel", &a(&["20261125-1000-abc"])), None, "unknown id");
        assert_eq!(serve(&store, "job-cancel", &a(&["../x"])), None);
        assert_eq!(serve(&store, "job-list", &a(&["x"])), None);
        assert_eq!(serve(&store, "set-model", &a(&["k"])), None);
        assert_eq!(serve(&store, "job-submit", &a(&["%%%"])), Some(2));
        assert_eq!(serve(&store, "job-submit", &a(&["e30"])), Some(2), "{{}} is no job");
        // The git services: a path outside jobs/<name>.git, and a fetch of a missing repository,
        // are refused before git runs; a second argument is no git request.
        assert_eq!(serve(&store, "git-receive-pack", &a(&["jobs/../x.git"])), Some(2));
        assert_eq!(serve(&store, "git-upload-pack", &a(&["jobs/missing.git"])), Some(2));
        assert_eq!(serve(&store, "git-upload-pack", &a(&["jobs/x.git", "y"])), None);
        assert_eq!(serve(&store, "git-upload-archive", &a(&["jobs/x.git"])), None);
        assert!(!store.root.exists(), "a refused request creates nothing");
    }

    #[test]
    fn job_repository_paths() {
        assert_eq!(job_repo_slug("jobs/demo-1a2b.git"), Some("demo-1a2b"));
        assert_eq!(job_repo_slug("/jobs/my.repo_x-0123456789ab.git"), Some("my.repo_x-0123456789ab"));
        for path in ["jobs/.git", "jobs/../x.git", "jobs/a..b.git", "jobs/a/b.git", "jobs\\a.git", "jobs/-a.git",
            "x.git", "jobs/a", "//jobs/a.git", "C:/jobs/a.git", "jobs/a b.git"] {
            assert_eq!(job_repo_slug(path), None, "{path}");
        }
    }

    #[test]
    fn prune_after_follows_the_keep() {
        let mut r = json::parse(r#"{"status": "running", "finished": "2026-11-25T10:00:00Z"}"#).unwrap();
        assert_eq!(prune_after(&r), None);
        r.set("status", Value::str("done"));
        assert_eq!(prune_after(&r).as_deref(), Some("2026-12-09T10:00:00Z"));
        r.set("fetched", Value::str("2026-11-25T12:00:00Z"));
        assert_eq!(prune_after(&r).as_deref(), Some("2026-11-26T12:00:00Z"));
    }

    #[test]
    fn options_that_need_a_value_or_a_number_say_so() {
        for flag in ["--jobs-dir", "--offset", "--sandbox", "--ragon", "--permission-profile", "--xcode-select", "--socket", "--job-uid"] {
            let err = parse(&args(&[flag])).unwrap_err();
            assert_eq!(err, format!("{flag} needs a value"));
        }
        assert_eq!(parse(&args(&["--offset", "x"])).unwrap_err(), "--offset needs a number");
        assert_eq!(parse(&args(&["--job-uid", "-1"])).unwrap_err(), "--job-uid needs a number");
        assert_eq!(parse(&args(&["--help"])).unwrap_err(), USAGE);
        let none = parse(&args(&["--sandbox", "none"])).unwrap();
        assert!(matches!(sandbox_of(&none), Ok(Sandbox::None)));
        let seatbelt = parse(&args(&["--sandbox", "seatbelt"])).unwrap();
        assert!(matches!(sandbox_of(&seatbelt), Ok(Sandbox::Seatbelt)));
        let un = parse(&args(&["--sandbox", "unelevated", "--ragon", "/r"])).unwrap();
        match sandbox_of(&un) {
            Ok(Sandbox::Unelevated { ragon, profile }) => {
                assert_eq!(ragon, PathBuf::from("/r"));
                assert_eq!(profile, DEFAULT_PERMISSION_PROFILE);
            }
            other => panic!("{other:?}"),
        }
    }

    /// Tracker #3657: the node's own level counts, not only the one the job asks for.
    #[test]
    fn a_job_submitted_on_an_air_gapped_node_has_no_network() {
        let request = r#"{"id": "20261225-2000-001", "repo": "demo", "commit": "COMMIT", "command": ["true"], "memory": "1G", "airgapped": "off"}"#
            .replace("COMMIT", &"a".repeat(40));
        for on in [true, false] {
            let root = std::env::temp_dir().join(format!("ragon-job-level-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let store = Store::new(root.clone());
            let code = submit(&store, &mut request.as_bytes(), None, on);
            let level = store.read("20261225-2000-001").map(|r| {
                r.get("airgapped")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            });
            // Windows cannot cut a job's network, so it takes none.
            let wanted = if !on {
                (0, Some("off"))
            } else if cfg!(windows) {
                (1, None)
            } else {
                (0, Some("on"))
            };
            assert_eq!((code, level.as_deref()), wanted, "air-gapped {on}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// Tracker #3701: the level counts when the job starts, not only when it was sent. Windows refuses
    /// it then (`job_exec::execute`).
    #[cfg(unix)]
    #[test]
    fn a_job_that_waited_while_the_node_was_set_airgapped_starts_without_the_network() {
        let id = "20261225-2000-002";
        let request = r#"{"id": "ID", "repo": "demo", "commit": "COMMIT", "command": ["true"], "memory": "1G", "airgapped": "off"}"#
            .replace("ID", id)
            .replace("COMMIT", &"a".repeat(40));
        for on in [true, false] {
            let root =
                std::env::temp_dir().join(format!("ragon-job-waited-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let store = Store::new(root.clone());
            assert_eq!(submit(&store, &mut request.as_bytes(), None, false), 0);
            let args = ["exec", id, "--jobs-dir", &root.display().to_string(), "--sandbox", "seatbelt"].map(String::from);
            // Without a repository an admitted job reaches worktree setup and fails there.
            run(&args, Some(std::sync::Arc::new(move || on)));
            let record = store.read(id).unwrap();
            let refused = on && !cfg!(target_os = "macos");
            assert_eq!(jobs::status_of(&record), if refused { "refused" } else { "failed" });
            if !refused {
                assert_eq!(record.get("sandbox").and_then(Value::as_str), Some("seatbelt"));
            }
            assert_eq!(
                record.get("airgapped").and_then(Value::as_str),
                Some(if on { "on" } else { "off" })
            );
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[cfg(unix)]
    #[test]
    fn job_exec_requires_a_mode_that_can_enforce_the_level() {
        let root = std::env::temp_dir().join(format!("ragon-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let work = root.join("work");
        let jobs = root.join("jobs");
        let repos = jobs.join("repos");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&repos).unwrap();
        let git = |args: &[&str]| {
            let out = job_exec::git_command().current_dir(&work)
                .args(["-c", "user.name=Tests", "-c", "user.email=tests@example.invalid"])
                .args(args).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "fixture"]);
        let commit = git(&["rev-parse", "HEAD"]);
        git(&["clone", "-q", "--bare", ".", repos.join("demo.git").to_str().unwrap()]);
        let store = Store::new(&jobs);
        for (row, (requested, on)) in [("off", false), ("off", true), ("on", false)].into_iter().enumerate() {
            let id = format!("20261226-0200-{row:03}");
            let request = format!(r#"{{"id":"{id}","repo":"demo","commit":"{commit}","command":["true"],"memory":"1G","airgapped":"{requested}"}}"#);
            assert_eq!(submit(&store, &mut request.as_bytes(), None, false), 0);
            let args = ["exec", &id, "--jobs-dir", jobs.to_str().unwrap(), "--sandbox", "none"].map(String::from);
            let code = run(&args, Some(std::sync::Arc::new(move || on)));
            let record = store.read(&id).unwrap();
            let refused = on || requested == "on";
            assert_eq!(jobs::status_of(&record), if refused { "refused" } else { "done" }, "{record:?}");
            assert_eq!(code, i32::from(refused));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Tracker #3657: `server job exec`, by hand or by the runner, where a job cannot run without the
    /// network. What the record says by then gives no permission.
    #[test]
    fn a_job_started_directly_needs_a_plain_off() {
        let root = std::env::temp_dir().join(format!("ragon-job-admit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(root.clone());
        let id = "20261226-0100-001";
        let request = r#"{"id": "ID", "repo": "demo", "commit": "COMMIT", "command": ["true"], "memory": "1G"}"#
            .replace("ID", id)
            .replace("COMMIT", &"a".repeat(40));
        assert_eq!(submit(&store, &mut request.as_bytes(), None, false), 0);
        let record = store.read(id).unwrap();
        for from in ["queued", "running"] {
            for (answer, starts) in [(Some(Ok(false)), true), (Some(Ok(true)), false), (Some(Err("no answer".to_string())), false), (None, false)] {
                let mut record = record.clone();
                record.set("status", Value::str(from));
                store.write(&record).unwrap();
                let said = answer.clone();
                let mut permit = job_service::Permit::new(said.map(|said| -> job_service::NodeLevel { Box::new(move || said.clone()) }));
                permit.can_cut = false;
                permit.wait = Duration::ZERO;
                job_exec::execute(&store, id, &Sandbox::None, &mut permit);
                let now = store.read(id).unwrap();
                // There is no such repository: what starts fails at once.
                assert_eq!(jobs::status_of(&now), if starts { "failed" } else { "refused" }, "{from}, {answer:?}: {}", now.to_json());
            }
            // The command itself, where nobody reads the level.
            let mut record = record.clone();
            record.set("status", Value::str(from));
            store.write(&record).unwrap();
            let args = ["exec", id, "--jobs-dir", &root.display().to_string()].map(String::from);
            assert_eq!(run(&args, None), 1);
            assert_eq!(jobs::status_of(&store.read(id).unwrap()), "refused", "{from}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
