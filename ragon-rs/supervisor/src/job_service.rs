//! The account a Windows node runs jobs under (tracker #1390). The node's service keeps private
//! keys (its cluster key, the web folder's), in files whose access lists name its own account. The
//! unelevated sandbox of a job limits writing only, so a job that ran as that account could read
//! them. The job queue therefore runs in a second service, `<service>-jobs`, with a virtual account
//! of its own: Windows refuses it the files, the memory and the pipe of the first one.
//!
//! - It may change the jobs folder and read the node's id beside it (`ragon` in a job then uses this
//!   machine's model); it is named nowhere else. Its account has no password.
//! - `server install` makes it, and so does `server start` from an elevated shell where it is
//!   missing: every update ends with that start, run with the new program.
//! - The node's service starts it, starts it again when it ended, and stops it when it stops itself
//!   ([`hold`]). An older version put back after a failed update leaves it stopped.
//! - Without it no job runs: a queued one is refused and says what makes the service
//!   ([`refuse_queued`]). The node's service never runs a job under its own account, and neither does
//!   a supervisor started without the service manager ([`refuse_all`]).
//! - A job here has the network. The job service asks the node's service for the air-gap level right
//!   before each start, on a pipe of its own ([`pipe`]): at `on` the job is refused, and without an
//!   answer none starts (`job_runner::Runner::level`). Its own account may not read the level.
//! - A service of that name that another program made is not started, stopped or removed ([`is_ours`]).
//! - Where update rollback is set up, each service starts through its guard (src/start_guard.rs), and
//!   one made there gets it too. src/beside.rs has what is done in each state.
//!
//! The Night Shift tasks of other machines have a third service, `<service>-night` ([`Work::Night`],
//! tracker #1441), made, started and removed the same way: a task's files are closed to the jobs'
//! account, so the two do not share one. src/night_service.rs starts and stops it.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::beside::{Held, Manager};
use crate::cli::{AirgapReader, windows_command_line};
use crate::job_exec;
use crate::jobs::{self, Store};
use crate::json::Value;

/// What a service of the node with an account of its own runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// The job queue.
    Jobs,
    /// The Night Shift tasks of other machines.
    Night,
}

impl Work {
    pub const ALL: [Work; 2] = [Work::Jobs, Work::Night];

    /// The service that does this work for the node service `service`.
    pub fn name(self, service: &str) -> String {
        format!("{service}-{}", if self == Work::Jobs { "jobs" } else { "night" })
    }

    /// The words between its program and its jobs folder.
    fn words(self, service: &str) -> Vec<String> {
        let command: &[&str] = if self == Work::Jobs { &["server", "job", "runner"] } else { &["night", "node"] };
        let named = ["--service".to_string(), self.name(service), "--jobs-dir".to_string()];
        command.iter().map(|word| word.to_string()).chain(named).collect()
    }

    /// What a node without the service does not do.
    pub fn undone(self) -> &'static str {
        if self == Work::Jobs { "this node runs no jobs" } else { "this node works no Night Shift tasks" }
    }
}

/// The service that runs the jobs of the node service `service`.
pub fn name(service: &str) -> String {
    Work::Jobs.name(service)
}

/// What the service manager starts for it.
pub fn command_line(work: Work, service: &str, exe: &Path, jobs_dir: &Path) -> String {
    let mut words = vec![exe.display().to_string()];
    words.extend(work.words(service));
    words.push(jobs_dir.display().to_string());
    windows_command_line(&words)
}

/// The program and the jobs folder in the own command line of an installed node service; `None` for one
/// without jobs. The job service runs that program, not the one that makes it: this may be a user's
/// own copy, in a folder the user can write.
pub fn node_of(command_line: &str) -> Option<(PathBuf, PathBuf)> {
    let words = split_command_line(command_line);
    // What follows `--` is the model server's.
    let own = words.split(|word| word == "--").next()?;
    let at = own.iter().position(|word| word == "--jobs-dir")?;
    Some((PathBuf::from(own.first()?), PathBuf::from(own.get(at + 1)?)))
}

/// The words of a command line that [`windows_command_line`] wrote.
fn split_command_line(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let (mut quoted, mut backslashes) = (false, 0usize);
    for c in line.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        if backslashes > 0 {
            let kept = if c == '"' { backslashes / 2 } else { backslashes };
            word.get_or_insert_default().push_str(&"\\".repeat(kept));
        }
        let escaped = c == '"' && backslashes % 2 == 1;
        backslashes = 0;
        match c {
            '"' if !escaped => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            ' ' | '\t' if !quoted => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    if backslashes > 0 {
        word.get_or_insert_default().push_str(&"\\".repeat(backslashes));
    }
    words.extend(word);
    words
}

/// Whether an installed service does `work` for `service`, whose own program is `program`:
/// exactly the command line [`command_line`] writes, with that program, and the virtual account. For
/// a program in `current\bin` of an install folder, one of its name anywhere below that folder is
/// ours too (an older version). The guard of update rollback before it, whose program is `rescue`
/// (src/start_guard.rs), changes nothing. Any other folder, the root of a drive or of a share may hold other
/// programs. Capitals make no difference to Windows, in a path or in a service's name. install.ps1
/// (`Test-NodeJobService`) has the same rule; tests/job-service-cases.json holds the cases of both.
pub fn is_ours(work: Work, service: &str, program: &str, rescue: &str, line: &str, account: &str) -> bool {
    let line = crate::start_guard::read(rescue, &work.name(service), line).own.trim_start().to_lowercase();
    let words = split_command_line(&line);
    let [exe, fixed @ .., _] = words.as_slice() else { return false };
    let own = work.name(service).to_lowercase();
    let program = program.to_lowercase();
    // `\\server\share` and `C:` are roots, not folders.
    let is_folder = |path: &str| path.split('\\').filter(|part| !part.is_empty()).count() > if path.starts_with(r"\\") { 2 } else { 1 };
    let same_install = || {
        let (folder, file) = program.rsplit_once('\\')?;
        let root = folder.strip_suffix(r"\current\bin").filter(|root| is_folder(root))?;
        Some(exe.strip_prefix(root)?.starts_with('\\') && exe.rsplit('\\').next() == Some(file))
    };
    fixed == work.words(&service.to_lowercase())
        && account.to_lowercase() == format!(r"nt service\{own}")
        && (*exe == program || same_install() == Some(true))
        // Quotes that end inside the path make Windows start another program.
        && (line.starts_with(&format!("\"{exe}\" ")) || line.starts_with(&format!("{exe} ")))
        && !exe.split(['\\', '/']).any(|part| part == "..")
}

/// What is said of a service of that name which is not [`is_ours`].
pub fn foreign(work: Work, service: &str) -> String {
    format!("the service {} was not made by this node and is left as it is", work.name(service))
}

/// What is said when the name of the node's own service is another program's.
pub fn foreign_node(service: &str) -> String {
    format!("the service {service} was not made by `ragon server install`; nothing is made beside it")
}

/// Why a supervisor that is not the installed service does no such work on Windows.
pub fn no_service(work: Work, service: &str) -> String {
    format!("{}: its model server was not started as the Windows service, so they would run as the account that holds the node's keys; {} makes the service", work.undone(), crate::cli::install_advice(service))
}

/// Why no such work is done on this node, for the job's record and the supervisor's log.
pub fn missing(work: Work, service: &str) -> String {
    format!("{}: its service {} is missing; `ragon server start{}` from an elevated shell makes it", work.undone(), work.name(service), crate::cli::name_flag(service))
}

/// Refuses every queued job with `note`. Returns how many.
pub fn refuse_queued(store: &Store, note: &str) -> usize {
    let queued = |record: &&Value| jobs::status_of(record) == "queued";
    let refuse = |record: &&Value| job_exec::refuse(store, jobs::id_of(record), note);
    store.records().iter().filter(queued).filter(refuse).count()
}

/// The folders of the Night Shift queue that hold one task's own files: its `CODEX_HOME`, its logs and
/// its report. Only the account that works the tasks, SYSTEM and the administrators have them.
pub const NIGHT_PRIVATE: [&str; 3] = ["homes", "logs", "reports"];

/// How often [`hold`] looks whether the service runs, and [`refuse_all`] for a queued job.
const LOOK: Duration = Duration::from_secs(5);

/// Waits for the next look, or until `stop` is set.
fn pause(stop: &AtomicBool) {
    let next = Instant::now() + LOOK;
    while Instant::now() < next && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs no job until `stop` is set: each queued one is refused with `why`, which is told to `log` once.
pub fn refuse_all(jobs_dir: &Path, why: &str, stop: &AtomicBool, log: &dyn Fn(&str)) {
    log(why);
    let store = Store::new(jobs_dir);
    while !stop.load(Ordering::SeqCst) {
        refuse_queued(&store, why);
        pause(stop);
    }
}

/// Why no job runs while the node is at `/airgapped on`.
pub fn airgapped() -> String {
    "this node runs no jobs: it is air-gapped, and it cannot cut a job's network yet".to_string()
}

/// Why one job does not start at `/airgapped on`: said by what would have started it.
pub fn not_started() -> String {
    "the job did not start: air-gapped execution is required and this job mode cannot cut its network".to_string()
}

/// Why a job with the network was ended.
pub fn stopped_airgapped() -> String {
    "the job was stopped: the node was set air-gapped while it ran with the network".to_string()
}

/// Why a job with the network was ended when nobody said the level any more.
pub fn stopped_unknown(why: &str) -> String {
    format!("the job was stopped: nobody says any more whether the node is air-gapped ({why})")
}

/// Whether the node is at `/airgapped on`, asked of what may read it. The error says why nothing answers.
pub type NodeLevel = Box<dyn Fn() -> Result<bool, String> + Send>;

/// How long a job goes without an answer to [`NodeLevel`] before it is refused or stopped: the
/// service that gives it may be starting.
pub const LEVEL_WAIT: Duration = Duration::from_secs(30);

/// One job's permission to run with the network. Whoever starts something for the job asks it first,
/// and asks again for as long as that runs.
pub struct Permit {
    level: Option<NodeLevel>,
    pub wait: Duration,
    /// Whether the host supports the network-denying Seatbelt profile. Execution also requires that mode.
    pub can_cut: bool,
    /// Since when nobody answers.
    silent: Option<Instant>,
}

/// What a [`Permit`] says now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Now {
    Off,
    On,
    /// Nobody answers, and the job still has time.
    Silent,
}

impl Permit {
    /// Without a `level` it is never given.
    pub fn new(level: Option<NodeLevel>) -> Self {
        Permit { level, wait: LEVEL_WAIT, can_cut: cfg!(target_os = "macos"), silent: None }
    }

    /// Asks.
    ///
    /// # Errors
    /// Nobody can say it, or nobody did for [`Permit::wait`]; and why.
    pub fn ask(&mut self) -> Result<Now, String> {
        let Some(level) = &self.level else { return Err("nobody here reads it".to_string()) };
        match level() {
            Ok(on) => {
                self.silent = None;
                Ok(if on { Now::On } else { Now::Off })
            }
            Err(why) => {
                let since = *self.silent.get_or_insert_with(Instant::now);
                if since.elapsed() < self.wait { Ok(Now::Silent) } else { Err(why) }
            }
        }
    }
}

/// Why a job is refused when nobody said which level the node is at.
pub fn level_unknown(why: &str) -> String {
    format!("this node ran no job: its service did not say whether it is air-gapped ({why})")
}

/// The pipe on which the node service `service` says its air-gap level, and nothing else: a job runs
/// as the account that asks here, so this is not the pipe of the pairing.
pub fn pipe(service: &str) -> String {
    format!(r"\\.\pipe\ragon-{service}-level")
}

/// What the node's service answers on [`pipe`]; the level is read for each answer. `known`: the keeper
/// can end the worker that asks ([`Manager::identified`]). "off" lets it begin something, so another one
/// is not told it.
pub fn level_answer(airgapped: Option<&AirgapReader>, known: bool) -> &'static str {
    match airgapped.map(|on| on()) {
        Some(true) => "on\n",
        Some(false) if known => "off\n",
        _ => "unknown\n",
    }
}

/// Whether the node is at `on`, from its service's answer.
///
/// # Errors
/// The answer is neither of the two levels.
pub fn read_level_answer(answer: &str) -> Result<bool, String> {
    match answer {
        "on\n" => Ok(true),
        "off\n" => Ok(false),
        _ => Err("it does not know the level, or not yet this worker".to_string()),
    }
}

/// What [`remove`] did.
#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    Absent,
    /// It was ours, so it ran as the virtual account of its own name.
    Removed,
    /// Another program's service of that name stays; the text says so.
    Foreign(String),
}

/// Keeps the job service running until `stop` is set, then stops it. A change is told to `log`.
pub fn hold_with<M: Manager>(manager: &M, held: &mut Held<M::Service>, own: &str, store: &Store, airgapped: Option<&AirgapReader>, stop: &AtomicBool, log: &dyn Fn(&str)) {
    hold_until(manager, held, own, store, airgapped, &|| stop.load(Ordering::SeqCst), &|| pause(stop), log);
}

#[allow(clippy::too_many_arguments)]
fn hold_until<M: Manager>(manager: &M, held: &mut Held<M::Service>, own: &str, store: &Store, airgapped: Option<&AirgapReader>, ended: &dyn Fn() -> bool, pause: &dyn Fn(), log: &dyn Fn(&str)) {
    let permit = || match airgapped.map(|on| on()) {
        Some(false) => Ok(()),
        Some(true) => Err(crate::beside::waits(self::airgapped())),
        None => Err(crate::beside::waits(level_unknown("nobody here reads it"))),
    }.inspect_err(|why| { refuse_queued(store, &why.to_string()); });
    // A runner that was ended by its process, or crashed, recorded no end for its job.
    let settle = |held: &mut Held<M::Service>| {
        if held.orphaned(manager) {
            store.settle_running(&crate::job_exec::now(), "the job was stopped without a result: the job service that ran it was ended");
            if !store.records().iter().any(|record| jobs::status_of(record) == "running") {
                held.settled();
            }
        }
    };
    let mut said = String::new();
    while !ended() {
        let started = match permit() {
            Ok(()) => held.runs(manager, &permit, false).and_then(|runs| {
                if runs { Ok(false) } else { held.start(manager, &permit, permit).map(|_| true) }
            }),
            Err(why) => held.stop(manager, &permit).and(Err(why)),
        };
        settle(held);
        let line = match started {
            Ok(true) => format!("job service {own}: started"),
            Ok(false) => String::new(),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::AlreadyExists) => {
                let why = if e.kind() == io::ErrorKind::WouldBlock { e.to_string() } else { format!("{}: {e}", Work::Jobs.undone()) };
                refuse_queued(store, &why);
                why
            }
            Err(e) => format!("job service {own}: {e}"),
        };
        if !line.is_empty() && line != said {
            log(&line);
            said = line;
        }
        pause();
    }
    if let Err(e) = held.stop(manager, &permit) {
        log(&format!("job service {own}: {e}"));
    }
    settle(held);
}

#[cfg(windows)]
pub use windows::{Installed, ensure, hold, node_level, program, remove};

#[cfg(windows)]
mod windows {
    use std::collections::BTreeMap;
    use std::io;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::{Removal, Work, hold_with, level_answer, name, pipe, read_level_answer, split_command_line};
    use crate::beside::{Beside, Done, Held, Manager, Registration};
    use crate::cli::AirgapReader;
    use crate::jobs::Store;
    use crate::model_inbox::service_sid;
    use crate::named_pipe::{self, Listener, access_list};
    use crate::night_service::refuse_link;
    use crate::start_guard;
    use crate::windows_service as services;

    /// The worker services that this process can end now ([`Manager::identified`]), for the level's pipe.
    static KNOWN: Mutex<BTreeMap<String, (u32, u64)>> = Mutex::new(BTreeMap::new());

    /// Whether the worker that runs as `service` now is the one that the keeper identified, and the caller
    /// is it, or the process that the job service's worker started for a job, which asks for itself (tracker
    /// #4725). The Night Shift worker asks for its tasks: nothing it starts is told.
    fn is_known(service: &str, caller: &named_pipe::Caller<'_>, manager: &impl Manager) -> bool {
        let known = KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(service).copied();
        let Some((pid, created)) = known else { return false };
        let started = |client| Installed.created(client).and_then(|birth| Ok(started_by((pid, created), crate::windows_job::parent(client)?, birth)));
        caller.process().is_ok_and(|client| client == pid || (service.ends_with("-jobs") && started(client).unwrap_or(false)))
            && manager.process(service).is_ok_and(|now| now == Some(pid))
            && Installed.created(pid).is_ok_and(|birth| birth == created)
    }

    /// Whether a process created at `birth` by the process number `parent` was started by `worker` (its
    /// number and creation time). Windows uses a number again: what was there before the worker was
    /// started by an earlier process of that number.
    fn started_by(worker: (u32, u64), parent: u32, birth: u64) -> bool {
        parent == worker.0 && birth >= worker.1
    }

    /// The service manager of this machine.
    pub struct Installed;

    impl Manager for Installed {
        type Service = services::Sc;

        fn registration(&self, service: &str) -> io::Result<Option<Registration>> {
            services::registration(service)
        }

        fn process(&self, service: &str) -> io::Result<Option<u32>> {
            // Until a guarded one runs, its process is that of `ragon-rescue`.
            Ok(services::query(service)?.and_then(|found| found.process()))
        }

        fn created(&self, pid: u32) -> io::Result<u64> {
            services::worker_process(pid, None)
        }

        fn stop_worker(&self, pid: u32, created: u64) -> io::Result<()> {
            services::worker_process(pid, Some(created)).map(|_| ())
        }

        fn identified(&self, service: &str, worker: Option<(u32, u64)>) {
            let mut all = KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match worker { Some(pid) => all.insert(service.to_lowercase(), pid), None => all.remove(&service.to_lowercase()) };
        }

        fn start(&self, service: &str) -> io::Result<()> {
            services::start(service)
        }

        fn open(&self, service: &str) -> io::Result<Option<Self::Service>> {
            services::opened(service)
        }

        fn make(&self, beside: &Beside) -> io::Result<()> {
            let own = &beside.name;
            let account = format!(r"NT SERVICE\{own}");
            let node = if beside.node_account.eq_ignore_ascii_case(&format!(r"NT SERVICE\{}", beside.node)) {
                service_sid(beside.node)
            } else {
                crate::sidecar_run::account_sid(&crate::sidecar_run::service_account_name(beside.node_account)).map_err(io::Error::other)?
            };
            services::install_beside(beside.work, own, &account, &beside.line, &node)?;
            let (sid, jobs_dir) = (service_sid(own), beside.jobs_dir);
            let granted = match beside.work {
                Work::Jobs => std::fs::create_dir_all(jobs_dir).and_then(|()| icacls(jobs_dir, &["/grant", &format!("*{sid}:(OI)(CI)M")])),
                Work::Night => grant_night(jobs_dir, &sid, &node),
            };
            let id = jobs_dir.with_file_name("node-id");
            let granted = granted.and_then(|()| if id.is_file() { icacls(&id, &["/grant", &format!("*{sid}:R")]) } else { Ok(()) });
            granted.inspect_err(|_| {
                let _ = services::uninstall(own);
            })
        }

        fn remove(&self, service: &str) -> io::Result<()> {
            services::uninstall(service)
        }

        /// Asks `ragon-rescue` itself: it alone writes what its guard, an update and its undo read.
        fn guard(&self, service: &str) -> io::Result<()> {
            let out = std::process::Command::new(start_guard::rescue()).arg(format!("--guard={service}")).output()?;
            if out.status.success() {
                return Ok(());
            }
            Err(io::Error::other(String::from_utf8_lossy(&out.stdout).trim().to_string()))
        }
    }

    /// The program of the installed node service `service`; this one when it is not installed (an
    /// uninstall that comes back after a half-done one). Asked before the node's service is removed.
    pub fn program(service: &str) -> String {
        let line = services::command_line(service).ok().flatten();
        let installed = line.and_then(|line| split_command_line(start_guard::read(&start_guard::rescue(), service, &line).own).into_iter().next());
        installed.unwrap_or_else(|| {
            // The folder on PATH is a link to the install folder.
            let exe = std::env::current_exe().and_then(|exe| exe.canonicalize()).unwrap_or_default().display().to_string();
            exe.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(exe)
        })
    }

    /// [`crate::beside::ensure`] on this machine. `Ok(None)` when there was nothing to do; the text says
    /// what was made.
    ///
    /// # Errors
    /// As there.
    pub fn ensure(work: Work, service: &str) -> io::Result<Option<String>> {
        let own = work.name(service);
        let done = crate::beside::ensure(&Installed, &start_guard::rescue(), &crate::installed_node::own_program(), work, service)?;
        Ok(match (done, work) {
            (Done::Nothing, _) => None,
            (Done::Guarded, _) => Some(format!("service {own} starts through the update record")),
            (Done::Made, Work::Jobs) => Some(format!(r"jobs: service {own} as NT SERVICE\{own}, which may change the jobs folder and nothing else of the node")),
            (Done::Made, Work::Night) => Some(format!(r"Night Shift: service {own} as NT SERVICE\{own}, which may change the tasks' folders and nothing else of the node")),
        })
    }

    /// The folders of the Night Shift tasks for the account `sid`: the queue, with what one task
    /// keeps closed to every other account (an earlier version closed it to the node's own), and of
    /// the jobs folder the senders' repositories, their requests and the attempts' worktrees.
    fn grant_night(jobs_dir: &Path, sid: &str, node: &str) -> io::Result<()> {
        let queue = jobs_dir.with_file_name("night");
        // An earlier service's tasks, and the jobs, write in these folders.
        let folder = |dir: &Path| std::fs::create_dir_all(dir).and_then(|()| refuse_link(dir));
        folder(&queue)?;
        folder(jobs_dir)?;
        icacls(&queue, &["/grant", &format!("*{sid}:(OI)(CI)M")])?;
        for name in super::NIGHT_PRIVATE {
            let dir = queue.join(name);
            folder(&dir)?;
            let own = format!("*{sid}:(OI)(CI)F");
            icacls(&dir, &["/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "/grant:r", "*S-1-5-32-544:(OI)(CI)F", "/grant:r", &own])?;
            icacls(&dir, &["/remove:g", &format!("*{node}")])?;
        }
        for name in ["repos", "night-inbox", "night-worktrees"] {
            let dir = jobs_dir.join(name);
            folder(&dir)?;
            icacls(&dir, &["/grant", &format!("*{sid}:(OI)(CI)M")])?;
        }
        // The folder itself, for a path that is followed through it; not what is in it.
        icacls(jobs_dir, &["/grant", &format!("*{sid}:RX")])
    }

    fn icacls(path: &Path, args: &[&str]) -> io::Result<()> {
        // `/L`: a link put in the folder's place meanwhile takes the change itself, not what it leads to.
        let out = std::process::Command::new(ragon_safegit::programs::system("icacls.exe")).arg(path).args(args).arg("/L").output()?;
        if out.status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!("icacls {}: {}", path.display(), String::from_utf8_lossy(&out.stdout).trim())))
    }

    /// Stops and removes the service that does `work` for `service`, whose program was `program` ([`program`]); not
    /// there is no error. Another program's service of that name stays.
    ///
    /// # Errors
    /// It is still there.
    pub fn remove(work: Work, service: &str, program: &str) -> io::Result<Removal> {
        match crate::beside::installed(&Installed, &start_guard::rescue(), work, service, program) {
            Ok(None) => Ok(Removal::Absent),
            Ok(Some(_)) => Installed.remove(&work.name(service)).map(|()| Removal::Removed),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(Removal::Foreign(e.to_string())),
            Err(e) => Err(e),
        }
    }

    /// How long one question for the level may take; the runner asks again a second later.
    const ANSWER: Duration = Duration::from_secs(1);

    /// The level of the node whose job service is `own`, asked of the process that the service manager
    /// runs as the node's service, before the question and after the answer.
    ///
    /// # Errors
    /// There is no answer, and why.
    pub fn node_level(own: &str) -> Result<bool, String> {
        let service = own.strip_suffix("-jobs").or_else(|| own.strip_suffix("-night")).ok_or_else(|| format!("{own} is no worker service"))?;
        let node = service.to_string();
        let runs_it = move || {
            let running = services::query(&node)?.filter(|found| found.state == "running" && found.pid != 0);
            Ok(running.ok_or(io::ErrorKind::NotConnected)?.pid)
        };
        read_level_answer(&named_pipe::call(&pipe(service), runs_it, &format!("level {own}\n"), ANSWER).map_err(|e| e.to_string())?)
    }

    /// Answers [`node_level`] in a thread of its own, for as long as the process runs.
    fn tell_level(service: &str, airgapped: Option<&AirgapReader>) -> io::Result<()> {
        let list = access_list(&[service_sid(&name(service)), service_sid(&Work::Night.name(service))]).map_err(io::Error::other)?;
        let listener = Listener::open(&pipe(service), &list)?;
        let airgapped = airgapped.cloned();
        let answer = move || {
            loop {
                let told = listener.serve_next(ANSWER, |caller| answer_level(caller, airgapped.as_ref(), &Installed));
                if told.is_err() {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        std::thread::Builder::new().name("node-level".into()).spawn(answer).map(|_| ())
    }

    fn answer_level(caller: &mut named_pipe::Caller<'_>, airgapped: Option<&AirgapReader>, manager: &impl Manager) -> io::Result<()> {
        let mut line = [0; 1024];
        let read = io::Read::read(caller, &mut line)?;
        let line = String::from_utf8_lossy(&line[..read]).to_lowercase();
        let asks = line.strip_prefix("level ").unwrap_or_default().trim_end();
        let reply = level_answer(airgapped, is_known(asks, caller, manager));
        io::Write::write_all(caller, reply.as_bytes())
    }

    #[cfg(test)]
    #[test]
    fn the_level_pipe_checks_the_connected_process() {
        use crate::beside::tests::Stand;
        let pid = std::process::id();
        let node = format!("level-test-{pid}");
        let endpoint = pipe(&node);
        let listener = Listener::open(&endpoint, &access_list(&["S-1-5-11".into()]).unwrap()).unwrap();
        let created = Installed.created(pid).unwrap();
        let off: AirgapReader = std::sync::Arc::new(|| false);
        let stand = Stand::default();
        let cases = [(pid, created, "off\n"), (pid, created ^ 1, "unknown\n"), (pid ^ 1, created, "unknown\n")];
        for (service, (worker, birth, expected)) in Work::ALL.iter().flat_map(|work| cases.map(|case| (work.name(&node), case))) {
            stand.running.borrow_mut().insert(service.clone(), worker);
            Installed.identified(&service, Some((worker, birth)));
            std::thread::scope(|scope| {
                let client = scope.spawn(|| named_pipe::call(&endpoint, move || Ok(pid), &format!("level {service}\n"), ANSWER));
                listener.serve_next(ANSWER, |caller| answer_level(caller, Some(&off), &stand)).unwrap();
                assert_eq!(client.join().unwrap().unwrap(), expected, "{service}");
            });
            Installed.identified(&service, None);
        }
    }

    /// Tracker #4725: the process that the job service's worker started for a job asks, and is told. What
    /// the job's own command starts is not, nor what another program or the Night Shift worker started.
    #[cfg(test)]
    #[test]
    fn the_level_pipe_answers_what_the_worker_started_for_a_job_and_nothing_else() {
        use crate::beside::tests::Stand;
        use std::process::{Child, Command, Stdio};
        const ASKS: &str = "RAGON_TEST_ASKS_LEVEL";
        let own = "job_service::windows::the_level_pipe_answers_what_the_worker_started_for_a_job_and_nothing_else";
        // The caller: `<service> <process of the listener> <processes to start in between>`.
        if let Ok(words) = std::env::var(ASKS) {
            let words: Vec<&str> = words.split(' ').collect();
            let (service, server, between) = (words[0], words[1].parse::<u32>().unwrap(), words[2].parse::<u32>().unwrap());
            if between > 0 {
                let next = format!("{service} {server} {}", between - 1);
                let ended = Command::new(std::env::current_exe().unwrap()).args([own, "--exact", "--nocapture"]).env(ASKS, next).status().unwrap();
                assert!(ended.success());
                return;
            }
            let answer = named_pipe::call(&pipe(service), move || Ok(server), &format!("level {service}\n"), Duration::from_secs(20));
            println!("told: {answer:?}");
            return;
        }
        let me = std::process::id();
        let created = Installed.created(me).unwrap();
        let mut sibling = Command::new(ragon_safegit::programs::system("cmd.exe")).args(["/d", "/c", "set /p waiting="]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let other = (sibling.id(), Installed.created(sibling.id()).unwrap());
        let off: AirgapReader = std::sync::Arc::new(|| false);
        let stand = Stand::default();
        let cases = [
            ("a job's process", Work::Jobs, (me, created), 0, "off"),
            ("what a job's command starts", Work::Jobs, (me, created), 1, "unknown"),
            ("another program's process", Work::Jobs, other, 0, "unknown"),
            ("what the Night Shift worker starts", Work::Night, (me, created), 0, "unknown"),
        ];
        for (n, (who, work, worker, between, expected)) in cases.into_iter().enumerate() {
            let service = work.name(&format!("level-child-{me}-{n}"));
            let listener = Listener::open(&pipe(&service), &access_list(&["S-1-5-11".into()]).unwrap()).unwrap();
            stand.running.borrow_mut().insert(service.clone(), worker.0);
            Installed.identified(&service, Some(worker));
            let child: Child = Command::new(std::env::current_exe().unwrap())
                .args([own, "--exact", "--nocapture"])
                .env(ASKS, format!("{service} {me} {between}"))
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            listener.serve_next(Duration::from_secs(20), |caller| answer_level(caller, Some(&off), &stand)).unwrap();
            let said = String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned();
            assert!(said.contains(&format!(r#"told: Ok("{expected}\n")"#)), "{who}: {said}");
            Installed.identified(&service, None);
        }
        drop(sibling.stdin.take());
        sibling.wait().unwrap();
    }

    #[cfg(test)]
    #[test]
    fn a_process_from_before_the_worker_was_not_started_by_it() {
        let worker = (7, 100);
        for (parent, birth, expected) in [(7, 100, true), (7, 101, true), (7, 99, false), (8, 101, false)] {
            assert_eq!(started_by(worker, parent, birth), expected, "{parent} {birth}");
        }
    }

    /// [`hold_with`] on the installed job service of `service`, which is told the level when it asks.
    pub fn hold(
        service: &str,
        jobs_dir: &Path,
        airgapped: Option<&AirgapReader>,
        stop: &AtomicBool,
        log: &dyn Fn(&str),
    ) {
        let mut held = Held::new(Work::Jobs, service, program(service), start_guard::rescue());
        if let Err(e) = tell_level(service, airgapped) {
            log(&super::level_unknown(&e.to_string()));
        }
        hold_with(
            &Installed,
            &mut held,
            &name(service),
            &Store::new(jobs_dir),
            airgapped,
            stop,
            log,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_job_service_is_started_with_the_jobs_folder_of_the_node_service() {
        let exe = Path::new(r"C:\Program Files\Ragon\current\bin\ragon.exe");
        let jobs = r"C:\Program Data\Ragon\jobs";
        assert_eq!(
            command_line(Work::Jobs, "ragon-node", exe, Path::new(jobs)),
            r#""C:\Program Files\Ragon\current\bin\ragon.exe" server job runner --service ragon-node-jobs --jobs-dir "C:\Program Data\Ragon\jobs""#
        );
        let node = |words: &[&str]| windows_command_line(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        let line = node(&[r"C:\r\ragon.exe", "server", "run", "--jobs-dir", jobs, "--", r"C:\e\ragon-serve.exe", "--jobs-dir", "other"]);
        assert_eq!(node_of(&line), Some((PathBuf::from(r"C:\r\ragon.exe"), PathBuf::from(jobs))));
        // The model server's own words are not the node's.
        assert_eq!(node_of(&node(&["ragon.exe", "server", "run", "--", "e.exe", "--jobs-dir", "other"])), None);
        assert_eq!(node_of(""), None);
    }

    /// Trackers #1463 and #1480: a service is started, stopped and deleted only when it is the one this
    /// node made, in whatever capitals it is named.
    #[test]
    fn only_the_service_this_node_made_is_ours() {
        let table = crate::json::parse(include_str!("../tests/job-service-cases.json")).unwrap();
        let cases = table.get("cases").and_then(Value::as_array).unwrap();
        assert!(cases.len() > 10);
        let text = |case: &Value, key: &str| case.get(key).and_then(Value::as_str).map(str::to_string);
        let made = text(&cases[0], "line").unwrap();
        let program = r"C:\Program Files\Ragon\current\bin\ragon.exe";
        let rescue = r"C:\Program Files\Ragon-Generations\ragon-rescue.exe";
        assert_eq!(made, command_line(Work::Jobs, "ragon-node", Path::new(program), Path::new(r"C:\ProgramData\Ragon\jobs")));
        let mut wrong = Vec::new();
        for case in cases {
            let service = text(case, "service").unwrap_or("ragon-node".into());
            let program = text(case, "program").unwrap_or(program.into());
            let work = if text(case, "work").as_deref() == Some("night") { Work::Night } else { Work::Jobs };
            let line = text(case, "line").unwrap_or(made.clone());
            let account = text(case, "account").unwrap_or(r"NT SERVICE\ragon-node-jobs".into());
            let ours = case.get("ours").is_some_and(|ours| matches!(ours, Value::Bool(true)));
            if is_ours(work, &service, &program, rescue, &line, &account) != ours {
                wrong.push(case.to_json());
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // A program outside an installed tree: its own folder.
        let line = command_line(Work::Jobs, "n", Path::new(r"C:\drill\ragon.exe"), Path::new("jobs"));
        assert!(is_ours(Work::Jobs, "n", r"C:\drill\ragon.exe", rescue, &line, r"NT SERVICE\n-jobs"));
        assert!(!is_ours(Work::Jobs, "n", r"C:\other\ragon.exe", rescue, &line, r"NT SERVICE\n-jobs"));
    }

    #[test]
    fn a_written_command_line_is_read_back_word_for_word() {
        let words: Vec<String> =
            ["C:\\a b\\c.exe", "", "plain", r"C:\ends in\", r"C:\ends\", "a \"quoted\" word", r#"back\"slash"#, "tab\tin"].map(String::from).to_vec();
        assert_eq!(split_command_line(&windows_command_line(&words)), words);
    }

    #[test]
    fn without_the_job_service_a_queued_job_is_refused_and_says_what_to_run() {
        let root = std::env::temp_dir().join(format!("ragon-job-service-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(root.clone());
        for (id, status) in [("20261223-2000-001", "queued"), ("20261223-2000-002", "done")] {
            let record = Value::Object(vec![("id".into(), Value::str(id)), ("status".into(), Value::str(status))]);
            std::fs::create_dir_all(store.job_dir(id).unwrap()).unwrap();
            store.write(&record).unwrap();
        }
        assert_eq!(refuse_queued(&store, &missing(Work::Jobs, "ragon-node")), 1);
        let refused = store.read("20261223-2000-001").unwrap();
        assert_eq!(jobs::status_of(&refused), "refused");
        let note = refused.get("note").and_then(Value::as_str).unwrap();
        assert!(note.contains("ragon-node-jobs") && note.contains("`ragon server start` from an elevated shell"), "{note}");
        assert_eq!(jobs::status_of(&store.read("20261223-2000-002").unwrap()), "done");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// #1891: the command a refusal names acts on the service it speaks of.
    #[test]
    fn a_missing_job_service_names_the_command_with_the_nodes_name() {
        assert!(missing(Work::Jobs, "my-node").contains("`ragon server start --name my-node`"), "{}", missing(Work::Jobs, "my-node"));
    }

    /// #1931: an install that is advised can be run: the installer, or the engine is asked for.
    #[test]
    fn advice_to_install_names_the_installer_or_asks_for_the_engine() {
        assert!(no_service(Work::Jobs, "ragon-node").contains("/install.ps1))) -Role node`"), "{}", no_service(Work::Jobs, "ragon-node"));
        assert!(no_service(Work::Jobs, "my-node").contains("`ragon server install --name my-node -- <engine> [args...]`"), "{}", no_service(Work::Jobs, "my-node"));
        assert!(!no_service(Work::Jobs, "ragon-node").contains("ragon server install"), "{}", no_service(Work::Jobs, "ragon-node"));
    }

    /// Trackers #1463 and #3882: also through the guard of update rollback, and never another program's.
    #[test]
    fn the_job_service_is_held_until_its_name_is_anothers() {
        use crate::beside::tests::{Stand, State, held, set};
        let root = std::env::temp_dir().join(format!("ragon-job-hold-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for state in [State::Plain, State::Guarded] {
            let stand = Stand::default();
            set(&stand, Work::Jobs, state);
            let (stop, said) = (AtomicBool::new(false), std::cell::RefCell::new(Vec::new()));
            hold_with(&stand, &mut held(Work::Jobs), "ragon-node-jobs", &Store::new(root.clone()), Some(&(std::sync::Arc::new(|| false) as AirgapReader)), &stop, &|line| {
                said.borrow_mut().push(line.to_string());
                match said.borrow().len() {
                    1 => set(&stand, Work::Jobs, State::Foreign),
                    _ => stop.store(true, Ordering::SeqCst),
                }
            });
            assert_eq!(stand.take(), ["start ragon-node-jobs", "end process ragon-node-jobs"], "{state:?}");
            let foreign = format!("{}: {}", Work::Jobs.undone(), foreign(Work::Jobs, "ragon-node"));
            assert_eq!(said.take(), ["job service ragon-node-jobs: started".to_string(), foreign], "{state:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn permission_is_asked_again_at_an_ordinary_or_recovery_start() {
        use crate::beside::tests::{Stand, State, held, set};
        use std::sync::atomic::AtomicUsize;
        let root = std::env::temp_dir().join(format!("ragon-keeper-start-level-{}", std::process::id()));
        for mode in ["ordinary", "immediate", "deferred"] {
            let stand = Stand::default();
            let own = "ragon-node-jobs";
            set(&stand, Work::Jobs, State::Guarded);
            let mut worker = held(Work::Jobs);
            if mode != "ordinary" {
                worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
                stand.take();
                stand.replace_at_control.set(true);
            }
            if mode == "deferred" {
                stand.no_stop.set(true);
                assert!(worker.stop(&stand, &|| Ok(())).is_err());
                assert_eq!(stand.take(), [format!("stop {own}")]);
                stand.no_stop.set(false);
                stand.running.borrow_mut().clear();
            }
            let reads = std::sync::Arc::new(AtomicUsize::new(0));
            let count = reads.clone();
            let level: AirgapReader = std::sync::Arc::new(move || {
                let read = count.fetch_add(1, Ordering::SeqCst);
                mode == "immediate" || read != 0
            });
            let ended = AtomicBool::new(false);
            let store = Store::new(root.join(mode));
            let id = "20261225-2000-001";
            std::fs::create_dir_all(store.job_dir(id).unwrap()).unwrap();
            store.write(&Value::Object(vec![("id".into(), Value::str(id)), ("status".into(), Value::str("queued"))])).unwrap();
            hold_until(&stand, &mut worker, own, &store, Some(&level),
                &|| ended.swap(true, Ordering::SeqCst), &|| {}, &|_| {});
            assert!(reads.load(Ordering::SeqCst) >= 2, "{mode}");
            assert_eq!(jobs::status_of(&store.read(id).unwrap()), "refused", "{mode}");
            let expected = if mode == "immediate" { vec![format!("stop {own}")] } else { Vec::new() };
            assert_eq!(stand.take(), expected, "{mode}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_foreign_registration_never_receives_a_service_control_at_any_level() {
        use crate::beside::tests::{Stand, State, held, set};
        let root = std::env::temp_dir().join(format!("ragon-foreign-job-level-{}", std::process::id()));
        for level in [Some(false), Some(true), None] {
            for observed in [false, true] {
                for shutdown in [false, true] {
                    let stand = Stand::default();
                    let mut worker = held(Work::Jobs);
                    let own = "ragon-node-jobs";
                    set(&stand, Work::Jobs, State::Plain);
                    stand.run(own);
                    if observed { assert!(worker.runs(&stand, &|| Ok(()), false).unwrap()); }
                    set(&stand, Work::Jobs, State::Foreign);
                    let reader = level.map(|on| -> AirgapReader { std::sync::Arc::new(move || on) });
                    let ended = AtomicBool::new(shutdown);
                    hold_until(&stand, &mut worker, own, &Store::new(root.clone()), reader.as_ref(),
                        &|| ended.swap(true, Ordering::SeqCst), &|| {}, &|_| {});
                    assert_eq!(stand.process(own).unwrap().is_none(), observed);
                    let expected = if observed { vec![format!("end process {own}")] } else { Vec::new() };
                    assert_eq!(stand.take(), expected);
                }
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// Tracker #3657: a job of this node has the network and the account that takes it may not read
    /// what Admin set, so the node's service, which reads it, lets none run while the node is at `on`.
    #[test]
    fn an_air_gapped_node_runs_no_job_and_refuses_the_queued_ones() {
        for (at, on, wanted, did) in [
            ("stopped", Some(true), "refused", &[][..]),
            ("running", Some(true), "refused", &["stop"]),
            ("stopped", Some(false), "queued", &["start", "stop"]),
            ("running", Some(false), "queued", &["stop"]),
            // Nobody reads it: as at `on`.
            ("stopped", None, "refused", &[]),
            ("running", None, "refused", &["stop"]),
        ] {
            let root = std::env::temp_dir()
                .join(format!("ragon-job-service-airgap-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let store = Store::new(root.clone());
            let id = "20261225-2000-001";
            std::fs::create_dir_all(store.job_dir(id).unwrap()).unwrap();
            store
                .write(&Value::Object(vec![
                    ("id".into(), Value::str(id)),
                    ("status".into(), Value::str("queued")),
                ]))
                .unwrap();
            let stop = AtomicBool::new(false);
            use crate::beside::tests::{Stand, State, held, set};
            let stand = Stand::default();
            set(&stand, Work::Jobs, State::Plain);
            if at == "running" { stand.run("ragon-node-jobs"); }
            let reader = on.map(|on| -> AirgapReader { std::sync::Arc::new(move || on) });
            // Complete one keeper poll, then shut down.
            hold_until(&stand, &mut held(Work::Jobs), "ragon-node-jobs", &store, reader.as_ref(), &|| stop.swap(true, Ordering::SeqCst), &|| {}, &|_| {});
            let record = store.read(id).unwrap();
            assert_eq!(jobs::status_of(&record), wanted, "{at}, air-gapped {on:?}");
            assert_eq!(
                stand.take().iter().map(|line| line.split_whitespace().next().unwrap()).collect::<Vec<_>>(),
                did,
                "{at}, air-gapped {on:?}"
            );
            let note = record
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert_eq!(note.contains("air-gapped"), on != Some(false), "{note}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// Tracker #3657: the job service starts a job only on a plain "off" of the node's service.
    #[test]
    fn only_a_plain_off_lets_a_job_start() {
        let at = |on: bool| -> AirgapReader { std::sync::Arc::new(move || on) };
        assert_eq!(read_level_answer(level_answer(Some(&at(true)), true)), Ok(true));
        assert_eq!(read_level_answer(level_answer(Some(&at(false)), true)), Ok(false));
        // The keeper could not end this worker once its registration is lost (trackers #3699, #4391).
        assert!(read_level_answer(level_answer(Some(&at(false)), false)).is_err());
        assert_eq!(read_level_answer(level_answer(Some(&at(true)), false)), Ok(true));
        assert!(read_level_answer(level_answer(None, true)).is_err(), "these hooks do not read it");
        for cut in ["", "o", "of", "off", "OFF\n", "off\noff\n", "1 off\n"] {
            assert!(read_level_answer(cut).is_err(), "{cut:?}");
        }
        // A job runs as the account that asks: the pairing's pipe stays closed to it.
        assert_ne!(pipe("ragon-node"), crate::named_pipe::name("ragon-node"));
        assert_ne!(pipe("ragon-node"), crate::named_pipe::name("ragon-node-jobs"));
    }
}
