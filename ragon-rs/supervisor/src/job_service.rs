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

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::cli::{AirgapReader, windows_command_line};
use crate::job_exec;
use crate::jobs::{self, Store};
use crate::json::Value;

/// The service that runs the jobs of the node service `service`.
pub fn name(service: &str) -> String {
    format!("{service}-jobs")
}

/// What the service manager starts for it.
pub fn command_line(service: &str, exe: &Path, jobs_dir: &Path) -> String {
    let words = [exe.display().to_string(), "server".into(), "job".into(), "runner".into(), "--service".into(), name(service), "--jobs-dir".into(), jobs_dir.display().to_string()];
    windows_command_line(&words)
}

/// The program and the jobs folder in the command line of an installed node service; `None` for one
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

/// Whether an installed service is the job service of `service`, whose own program is `program`:
/// exactly the command line [`command_line`] writes, with that program, and the virtual account. For
/// a program in `current\bin` of an install folder, one of its name anywhere below that folder is
/// ours too (an older version). Any other folder, the root of a drive or of a share may hold other
/// programs. Capitals make no difference to Windows, in a path or in a service's name. install.ps1
/// (`Test-NodeJobService`) has the same rule; tests/job-service-cases.json holds the cases of both.
pub fn is_ours(service: &str, program: &str, line: &str, account: &str) -> bool {
    let line = line.trim_start().to_lowercase();
    let words = split_command_line(&line);
    let [exe, server, job, runner, flag, named, dir, _] = words.as_slice() else { return false };
    let own = name(service).to_lowercase();
    let program = program.to_lowercase();
    // `\\server\share` and `C:` are roots, not folders.
    let is_folder = |path: &str| path.split('\\').filter(|part| !part.is_empty()).count() > if path.starts_with(r"\\") { 2 } else { 1 };
    let same_install = || {
        let (folder, file) = program.rsplit_once('\\')?;
        let root = folder.strip_suffix(r"\current\bin").filter(|root| is_folder(root))?;
        Some(exe.strip_prefix(root)?.starts_with('\\') && exe.rsplit('\\').next() == Some(file))
    };
    [server.as_str(), job, runner, flag, named, dir] == ["server", "job", "runner", "--service", own.as_str(), "--jobs-dir"]
        && account.to_lowercase() == format!(r"nt service\{own}")
        && (*exe == program || same_install() == Some(true))
        // Quotes that end inside the path make Windows start another program.
        && (line.starts_with(&format!("\"{exe}\" ")) || line.starts_with(&format!("{exe} ")))
        && !exe.split(['\\', '/']).any(|part| part == "..")
}

/// What is said of a service of that name which is not [`is_ours`].
pub fn foreign(service: &str) -> String {
    format!("the service {} was not made by this node and is left as it is", name(service))
}

/// Why a supervisor that is not the installed service runs no job on Windows.
pub fn no_service(service: &str) -> String {
    format!("this node runs no jobs: its model server was not started as the Windows service, so a job would run as the account that holds the node's keys; {} makes the service", crate::cli::install_advice(service))
}

/// Why no job runs on this node, for the job's record and the supervisor's log.
pub fn missing(service: &str) -> String {
    format!("this node runs no jobs: its service {} is missing; `ragon server start{}` from an elevated shell makes it", name(service), crate::cli::name_flag(service))
}

/// Refuses every queued job with `note`. Returns how many.
pub fn refuse_queued(store: &Store, note: &str) -> usize {
    let queued = |record: &&Value| jobs::status_of(record) == "queued";
    let refuse = |record: &&Value| job_exec::refuse(store, jobs::id_of(record), note);
    store.records().iter().filter(queued).filter(refuse).count()
}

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

/// The job service as its keeper needs it: the service manager on Windows, a stand-in in the tests.
pub trait Control {
    /// Its state (`running`, `stopped`, ...); `Ok(None)` when it is not installed.
    ///
    /// # Errors
    /// `AlreadyExists`: another program's service has the name. Else it could not be read.
    fn state(&self) -> std::io::Result<Option<String>>;
    /// # Errors
    /// It could not be started.
    fn start(&self) -> std::io::Result<()>;
    /// # Errors
    /// It could not be stopped.
    fn stop(&self) -> std::io::Result<()>;
}

/// One look at a job service that is to run: starts it when it stopped; without it, refuses the queue.
/// Returns what there is to say, if anything.
fn keep_running(control: &dyn Control, service: &str, own: &str, store: &Store) -> String {
    match control.state() {
        Ok(Some(state)) if state == "stopped" => match control.start() {
            Ok(()) => format!("job service {own}: started"),
            Err(e) => format!("job service {own}: {e}"),
        },
        Ok(Some(_)) => String::new(),
        Ok(None) => {
            let why = missing(service);
            refuse_queued(store, &why);
            why
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let why = format!("this node runs no jobs: {e}");
            refuse_queued(store, &why);
            why
        }
        Err(e) => format!("job service {own}: {e}"),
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

/// What the node's service answers on [`pipe`]; the level is read for each answer.
pub fn level_answer(airgapped: Option<&AirgapReader>) -> &'static str {
    match airgapped.map(|on| on()) {
        Some(true) => "on\n",
        Some(false) => "off\n",
        None => "unknown\n",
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
        _ => Err("it does not know the level".to_string()),
    }
}

/// Stops the job service, and what runs in it, and refuses every queued job. The account that takes a
/// job may not read the level that Admin set, so a job is queued before the node's service, which may,
/// sees it (tracker #3657). What is queued after this look is refused when it would start.
fn refuse_airgapped(control: &dyn Control, own: &str, store: &Store, why: String) -> String {
    let stopped = match control.state() {
        Ok(Some(state)) if state != "stopped" => control.stop(),
        // Not installed, or another program's: nothing of ours runs.
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    };
    refuse_queued(store, &why);
    match stopped {
        Ok(()) => why,
        Err(e) => format!("{why}; job service {own}: {e}"),
    }
}

/// Keeps the job service of `service` running until `stop` is set, then stops it; while `airgapped`
/// says that the node is at `on`, or nobody can say it, it is kept stopped. A change is told to `log`.
pub fn hold_with(
    control: &dyn Control,
    service: &str,
    store: &Store,
    airgapped: Option<&AirgapReader>,
    stop: &AtomicBool,
    log: &dyn Fn(&str),
) {
    let own = name(service);
    let mut said = String::new();
    while !stop.load(Ordering::SeqCst) {
        let line = match airgapped.map(|on| on()) {
            Some(false) => keep_running(control, service, &own, store),
            Some(true) => refuse_airgapped(control, &own, store, self::airgapped()),
            None => refuse_airgapped(control, &own, store, level_unknown("nobody here reads it")),
        };
        if !line.is_empty() && line != said {
            log(&line);
            said = line;
        }
        pause(stop);
    }
    if let Ok(Some(state)) = control.state()
        && state != "stopped"
        && let Err(e) = control.stop()
    {
        log(&format!("job service {own}: {e}"));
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

#[cfg(windows)]
pub use windows::{ensure, hold, node_level, program, remove};

#[cfg(windows)]
mod windows {
    use std::io;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::{
        Control, Removal, command_line, foreign, hold_with, is_ours, level_answer, name, node_of,
        pipe, read_level_answer, split_command_line,
    };
    use crate::cli::AirgapReader;
    use crate::jobs::Store;
    use crate::model_inbox::service_sid;
    use crate::named_pipe::{self, Listener, access_list};
    use crate::windows_service as services;

    /// How long a stop may take: the runner kills what runs and records it.
    const STOP: Duration = Duration::from_secs(25);

    /// The program of the installed node service `service`; this one when it is not installed (an
    /// uninstall that comes back after a half-done one). Asked before the node's service is removed.
    pub fn program(service: &str) -> String {
        let installed = services::command_line(service).ok().flatten().and_then(|line| split_command_line(&line).into_iter().next());
        installed.unwrap_or_else(|| {
            // The folder on PATH is a link to the install folder.
            let exe = std::env::current_exe().and_then(|exe| exe.canonicalize()).unwrap_or_default().display().to_string();
            exe.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(exe)
        })
    }

    /// The command line of the installed job service of `service`, a node service that runs
    /// `program`; `Ok(None)` when there is none.
    ///
    /// # Errors
    /// `AlreadyExists`: a service of that name is not ours ([`is_ours`]). Else it could not be read.
    fn installed(service: &str, program: &str) -> io::Result<Option<String>> {
        let own = name(service);
        let account = services::account(&own)?.unwrap_or_default();
        match services::command_line(&own)? {
            Some(line) if !is_ours(service, program, &line, &account) => Err(io::Error::new(io::ErrorKind::AlreadyExists, foreign(service))),
            line => Ok(line),
        }
    }

    /// Makes the job service of the installed node service `service`, or sets one right that starts
    /// something else. `Ok(None)` when there was nothing to do; the text says what was made.
    ///
    /// # Errors
    /// It could not be made; needs an administrator. None is left behind half made. `AlreadyExists`:
    /// another program's service has the name, and nothing was changed.
    pub fn ensure(service: &str) -> io::Result<Option<String>> {
        let Some((exe, jobs_dir)) = services::command_line(service)?.as_deref().and_then(node_of) else { return Ok(None) };
        let own = name(service);
        let wanted = command_line(service, &exe, &jobs_dir);
        let account = format!(r"NT SERVICE\{own}");
        let there = installed(service, &exe.display().to_string())?;
        if there.as_ref().is_some_and(|line| line.to_lowercase() == wanted.to_lowercase()) {
            return Ok(None);
        }
        let node = services::account(service)?.unwrap_or_default();
        let node = if node.eq_ignore_ascii_case(&format!(r"NT SERVICE\{service}")) {
            service_sid(service)
        } else {
            crate::sidecar_run::account_sid(&crate::sidecar_run::service_account_name(&node)).map_err(io::Error::other)?
        };
        if there.is_some() {
            services::uninstall(&own)?;
        }
        services::install_jobs(&own, &account, &wanted, &node)?;
        let sid = service_sid(&own);
        let id = jobs_dir.with_file_name("node-id");
        let granted = std::fs::create_dir_all(&jobs_dir)
            .and_then(|()| grant(&jobs_dir, &format!("*{sid}:(OI)(CI)M")))
            .and_then(|()| if id.is_file() { grant(&id, &format!("*{sid}:R")) } else { Ok(()) });
        if let Err(e) = granted {
            let _ = services::uninstall(&own);
            return Err(e);
        }
        Ok(Some(format!("jobs: service {own} as {account}, which may change {} and nothing else of the node", jobs_dir.display())))
    }

    fn grant(path: &Path, entry: &str) -> io::Result<()> {
        let out = std::process::Command::new(ragon_safegit::programs::system("icacls.exe")).arg(path).args(["/grant", entry]).output()?;
        if out.status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!("icacls {}: {}", path.display(), String::from_utf8_lossy(&out.stdout).trim())))
    }

    /// Stops and removes the job service of `service`, whose program was `program` ([`program`]); not
    /// there is no error. Another program's service of that name stays.
    ///
    /// # Errors
    /// It is still there.
    pub fn remove(service: &str, program: &str) -> io::Result<Removal> {
        match installed(service, program) {
            Ok(None) => Ok(Removal::Absent),
            Ok(Some(_)) => services::uninstall(&name(service)).map(|()| Removal::Removed),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(Removal::Foreign(e.to_string())),
            Err(e) => Err(e),
        }
    }

    /// The job service of `service`, whose program is `program`.
    struct Installed<'a> {
        service: &'a str,
        own: String,
        program: String,
    }

    impl Control for Installed<'_> {
        fn state(&self) -> io::Result<Option<String>> {
            match installed(self.service, &self.program)? {
                Some(_) => Ok(services::query(&self.own)?.map(|found| found.state.to_string())),
                None => Ok(None),
            }
        }

        fn start(&self) -> io::Result<()> {
            services::start(&self.own)
        }

        fn stop(&self) -> io::Result<()> {
            services::stop(&self.own, STOP).map(|_| ())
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
        let service = own.strip_suffix("-jobs").ok_or_else(|| format!("{own} is no job service"))?;
        let node = service.to_string();
        let runs_it = move || {
            let running = services::query(&node)?.filter(|found| found.state == "running" && found.pid != 0);
            Ok(running.ok_or(io::ErrorKind::NotConnected)?.pid)
        };
        read_level_answer(&named_pipe::call(&pipe(service), runs_it, "level\n", ANSWER).map_err(|e| e.to_string())?)
    }

    /// Answers [`node_level`] in a thread of its own, for as long as the process runs.
    fn tell_level(service: &str, airgapped: Option<&AirgapReader>) -> io::Result<()> {
        let list = access_list(&[service_sid(&name(service))]).map_err(io::Error::other)?;
        let listener = Listener::open(&pipe(service), &list)?;
        let airgapped = airgapped.cloned();
        let answer = move || {
            loop {
                let told = listener.serve_next(ANSWER, |caller| {
                    // The caller's one line comes first; what it says makes no difference.
                    io::Read::read(caller, &mut [0; 64])?;
                    io::Write::write_all(caller, level_answer(airgapped.as_ref()).as_bytes())
                });
                if told.is_err() {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        std::thread::Builder::new().name("node-level".into()).spawn(answer).map(|_| ())
    }

    /// [`hold_with`] on the installed job service of `service`, which is told the level when it asks.
    pub fn hold(
        service: &str,
        jobs_dir: &Path,
        airgapped: Option<&AirgapReader>,
        stop: &AtomicBool,
        log: &dyn Fn(&str),
    ) {
        let control = Installed {
            service,
            own: name(service),
            program: program(service),
        };
        if let Err(e) = tell_level(service, airgapped) {
            log(&super::level_unknown(&e.to_string()));
        }
        hold_with(
            &control,
            service,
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
            command_line("ragon-node", exe, Path::new(jobs)),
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
        assert_eq!(made, command_line("ragon-node", Path::new(program), Path::new(r"C:\ProgramData\Ragon\jobs")));
        let mut wrong = Vec::new();
        for case in cases {
            let service = text(case, "service").unwrap_or("ragon-node".into());
            let program = text(case, "program").unwrap_or(program.into());
            let line = text(case, "line").unwrap_or(made.clone());
            let account = text(case, "account").unwrap_or(r"NT SERVICE\ragon-node-jobs".into());
            let ours = case.get("ours").is_some_and(|ours| matches!(ours, Value::Bool(true)));
            if is_ours(&service, &program, &line, &account) != ours {
                wrong.push(case.to_json());
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // A program outside an installed tree: its own folder.
        let line = command_line("n", Path::new(r"C:\drill\ragon.exe"), Path::new("jobs"));
        assert!(is_ours("n", r"C:\drill\ragon.exe", &line, r"NT SERVICE\n-jobs"));
        assert!(!is_ours("n", r"C:\other\ragon.exe", &line, r"NT SERVICE\n-jobs"));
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
        assert_eq!(refuse_queued(&store, &missing("ragon-node")), 1);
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
        assert!(missing("my-node").contains("`ragon server start --name my-node`"), "{}", missing("my-node"));
    }

    /// #1931: an install that is advised can be run: the installer, or the engine is asked for.
    #[test]
    fn advice_to_install_names_the_installer_or_asks_for_the_engine() {
        assert!(no_service("ragon-node").contains("/install.ps1))) -Role node`"), "{}", no_service("ragon-node"));
        assert!(no_service("my-node").contains("`ragon server install --name my-node -- <engine> [args...]`"), "{}", no_service("my-node"));
        assert!(!no_service("ragon-node").contains("ragon server install"), "{}", no_service("ragon-node"));
    }

    /// The service manager for one look of [`hold_with`]: the look that asks first is the last one.
    struct OneLook<'a> {
        state: std::cell::Cell<Option<&'static str>>,
        did: std::cell::RefCell<Vec<&'static str>>,
        stop: &'a AtomicBool,
    }

    impl Control for OneLook<'_> {
        fn state(&self) -> std::io::Result<Option<String>> {
            self.stop.store(true, Ordering::SeqCst);
            Ok(self.state.get().map(str::to_string))
        }

        fn start(&self) -> std::io::Result<()> {
            self.did.borrow_mut().push("start");
            self.state.set(Some("running"));
            Ok(())
        }

        fn stop(&self) -> std::io::Result<()> {
            self.did.borrow_mut().push("stop");
            self.state.set(Some("stopped"));
            Ok(())
        }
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
            let control = OneLook {
                state: std::cell::Cell::new(Some(at)),
                did: Default::default(),
                stop: &stop,
            };
            let reader = on.map(|on| -> AirgapReader { std::sync::Arc::new(move || on) });
            hold_with(
                &control,
                "ragon-node",
                &store,
                reader.as_ref(),
                &stop,
                &|_| {},
            );
            let record = store.read(id).unwrap();
            assert_eq!(jobs::status_of(&record), wanted, "{at}, air-gapped {on:?}");
            assert_eq!(
                control.did.borrow().as_slice(),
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
        assert_eq!(read_level_answer(level_answer(Some(&at(true)))), Ok(true));
        assert_eq!(read_level_answer(level_answer(Some(&at(false)))), Ok(false));
        assert!(read_level_answer(level_answer(None)).is_err(), "these hooks do not read it");
        for cut in ["", "o", "of", "off", "OFF\n", "off\noff\n", "1 off\n"] {
            assert!(read_level_answer(cut).is_err(), "{cut:?}");
        }
        // A job runs as the account that asks: the pairing's pipe stays closed to it.
        assert_ne!(pipe("ragon-node"), crate::named_pipe::name("ragon-node"));
        assert_ne!(pipe("ragon-node"), crate::named_pipe::name("ragon-node-jobs"));
    }
}
