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
//! - A service of that name that another program made is not started, stopped or removed ([`is_ours`]).
//!
//! The Night Shift tasks of other machines have a third service, `<service>-night` ([`Work::Night`],
//! tracker #1441), made, started and removed the same way: a task's files are closed to the jobs'
//! account, so the two do not share one. src/night_service.rs starts and stops it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::cli::windows_command_line;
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

/// Whether an installed service does `work` for `service`, whose own program is `program`:
/// exactly the command line [`command_line`] writes, with that program, and the virtual account. For
/// a program in `current\bin` of an install folder, one of its name anywhere below that folder is
/// ours too (an older version). Any other folder, the root of a drive or of a share may hold other
/// programs. Capitals make no difference to Windows, in a path or in a service's name. install.ps1
/// (`Test-NodeJobService`) has the same rule; tests/job-service-cases.json holds the cases of both.
pub fn is_ours(work: Work, service: &str, program: &str, line: &str, account: &str) -> bool {
    let line = line.trim_start().to_lowercase();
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
    let mut refused = 0;
    for record in store.records() {
        if jobs::status_of(&record) != "queued" {
            continue;
        }
        let _ = store.update(jobs::id_of(&record), |r| {
            if jobs::status_of(r) == "queued" {
                r.set("status", Value::str("refused"));
                r.set("note", Value::str(note));
                r.set("finished", Value::str(job_exec::now()));
                refused += 1;
            }
        });
    }
    refused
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
pub use windows::{ensure, ensure_for, hold, installed, program, remove, undone};

#[cfg(windows)]
mod windows {
    use std::io;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::{Removal, Work, command_line, foreign, is_ours, missing, name, node_of, pause, refuse_queued, split_command_line};
    use crate::jobs::Store;
    use crate::model_inbox::service_sid;
    use crate::night_inbox;
    use crate::night_service::refuse_link;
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

    /// The command line of the installed service that does `work` for `service`, a node service that runs
    /// `program`; `Ok(None)` when there is none.
    ///
    /// # Errors
    /// `AlreadyExists`: a service of that name is not ours ([`is_ours`]). Else it could not be read.
    pub fn installed(work: Work, service: &str, program: &str) -> io::Result<Option<String>> {
        let own = work.name(service);
        let account = services::account(&own)?.unwrap_or_default();
        match services::command_line(&own)? {
            Some(line) if !is_ours(work, service, program, &line, &account) => Err(io::Error::new(io::ErrorKind::AlreadyExists, foreign(work, service))),
            line => Ok(line),
        }
    }

    /// Makes the service that does `work` for the installed node service `service`, or sets one right that starts
    /// something else; of one that is right, the folder of the Night Shift requests. `Ok(None)` when
    /// there was nothing to do; the text says what was made.
    ///
    /// # Errors
    /// It could not be made; needs an administrator. None is left behind half made. `AlreadyExists`:
    /// another program's service has the name, and nothing was changed.
    pub fn ensure(work: Work, service: &str) -> io::Result<Option<String>> {
        ensure_for(work, service, || night_inbox::account(night_inbox::JOB_ACCOUNT))
    }

    /// [`ensure`], with the SID of the account that sends the requests from `lookup`: `Ok(None)` when there is no
    /// such account.
    ///
    /// # Errors
    /// Those of [`ensure`]; when `lookup` fails, nothing was changed.
    pub fn ensure_for(work: Work, service: &str, lookup: impl FnOnce() -> io::Result<Option<String>>) -> io::Result<Option<String>> {
        let Some((exe, jobs_dir)) = services::command_line(service)?.as_deref().and_then(node_of) else { return Ok(None) };
        let own = work.name(service);
        let wanted = command_line(work, service, &exe, &jobs_dir);
        let account = format!(r"NT SERVICE\{own}");
        let there = installed(work, service, &exe.display().to_string())?;
        let right = there.as_ref().is_some_and(|line| line.to_lowercase() == wanted.to_lowercase());
        if right && work == Work::Jobs {
            return Ok(None);
        }
        // Before anything is changed: without an answer the folder would be closed to that account.
        let job = if work == Work::Night { lookup().map_err(not_looked_up)? } else { None };
        let node = services::account(service)?.unwrap_or_default();
        let node = if node.eq_ignore_ascii_case(&format!(r"NT SERVICE\{service}")) {
            service_sid(service)
        } else {
            crate::sidecar_run::account_sid(&crate::sidecar_run::service_account_name(&node)).map_err(io::Error::other)?
        };
        if right {
            let repaired = close_inbox(&jobs_dir, &[&service_sid(&own), &node], job.as_deref())?;
            return Ok(repaired.then(|| "Night Shift: the folder of the requests has its access list again".to_string()));
        }
        if there.is_some() {
            services::uninstall(&own)?;
        }
        services::install_beside(work, &own, &account, &wanted, &node)?;
        let sid = service_sid(&own);
        let granted = match work {
            Work::Jobs => std::fs::create_dir_all(&jobs_dir).and_then(|()| icacls(&jobs_dir, &["/grant", &format!("*{sid}:(OI)(CI)M")])),
            Work::Night => grant_night(&jobs_dir, &sid, &node, job.as_deref()),
        };
        let id = jobs_dir.with_file_name("node-id");
        let granted = granted.and_then(|()| if id.is_file() { icacls(&id, &["/grant", &format!("*{sid}:R")]) } else { Ok(()) });
        if let Err(e) = granted {
            let _ = services::uninstall(&own);
            return Err(e);
        }
        Ok(Some(match work {
            Work::Jobs => format!("jobs: service {own} as {account}, which may change {} and nothing else of the node", jobs_dir.display()),
            Work::Night => format!("Night Shift: service {own} as {account}, which may change the tasks' folders and nothing else of the node"),
        }))
    }

    /// The folders of the Night Shift tasks for the account `sid`: the queue, with what one task
    /// keeps closed to every other account (an earlier version closed it to the node's own), and of
    /// the jobs folder the senders' repositories, their requests and the attempts' worktrees.
    fn grant_night(jobs_dir: &Path, sid: &str, node: &str, job: Option<&str>) -> io::Result<()> {
        let queue = jobs_dir.with_file_name("night");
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
        for name in ["repos", "night-worktrees"] {
            let dir = jobs_dir.join(name);
            folder(&dir)?;
            icacls(&dir, &["/grant", &format!("*{sid}:(OI)(CI)M")])?;
        }
        // The node's service keeps its right: a version before this one works the queue itself.
        close_inbox(jobs_dir, &[sid, node], job)?;
        // The folder itself, for a path that is followed through it; not what is in it.
        icacls(jobs_dir, &["/grant", &format!("*{sid}:RX")])
    }

    /// An earlier service's tasks, and the jobs, write in these folders.
    fn folder(dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir).and_then(|()| refuse_link(dir))
    }

    fn not_looked_up(error: io::Error) -> io::Error {
        io::Error::new(error.kind(), format!("the account {} could not be looked up, and its requests need it: {error}", night_inbox::JOB_ACCOUNT))
    }

    /// The jobs folder's own entries stop before the requests (#4139). Whether something was changed.
    fn close_inbox(jobs_dir: &Path, services: &[&str], job: Option<&str>) -> io::Result<bool> {
        let inbox = jobs_dir.join("night-inbox");
        folder(jobs_dir)?;
        folder(&inbox)?;
        let directory = night_inbox::Directory::open(&inbox)?;
        let required = || {
            let (owner, protected, aces) = crate::sidecar_run::folder_acl(&directory).map_err(io::Error::other)?;
            Ok::<_, io::Error>(night_inbox::repair(&owner, protected, &aces, services, job))
        };
        let calls = required()?;
        for args in &calls {
            icacls(&inbox, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
        }
        if !calls.is_empty() && !required()?.is_empty() {
            return Err(io::Error::other("the night inbox does not have the required access list"));
        }
        Ok(!calls.is_empty())
    }

    /// Why [`ensure`] left `work` undone, for the one who starts the node.
    pub fn undone(work: Work, service: &str, error: &io::Error) -> String {
        // One that is there is not made by another start, and what keeps it from its work is the error.
        let there = error.kind() == io::ErrorKind::AlreadyExists || installed(work, service, &program(service)).is_ok_and(|line| line.is_some());
        if there { format!("{}: {error}", work.undone()) } else { format!("{}: {error}", missing(work, service)) }
    }

    fn icacls(path: &Path, args: &[&str]) -> io::Result<()> {
        // `/L`: a link put in the folder's place meanwhile takes the change itself, not what it leads to.
        let out = std::process::Command::new("icacls").arg(path).args(args).arg("/L").output()?;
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
        match installed(work, service, program) {
            Ok(None) => Ok(Removal::Absent),
            Ok(Some(_)) => services::uninstall(&work.name(service)).map(|()| Removal::Removed),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(Removal::Foreign(e.to_string())),
            Err(e) => Err(e),
        }
    }

    /// Keeps the job service running until `stop` is set, then stops it. A change is told to `log`.
    pub fn hold(service: &str, jobs_dir: &Path, stop: &AtomicBool, log: &dyn Fn(&str)) {
        let (own, program) = (name(service), program(service));
        let store = Store::new(jobs_dir);
        let mut said = String::new();
        while !stop.load(Ordering::SeqCst) {
            let line = match installed(Work::Jobs, service, &program).and_then(|line| line.map_or(Ok(None), |_| services::query(&own))) {
                Ok(Some(found)) if found.state == "stopped" => match services::start(&own) {
                    Ok(()) => format!("job service {own}: started"),
                    Err(e) => format!("job service {own}: {e}"),
                },
                Ok(Some(_)) => String::new(),
                Ok(None) => {
                    let why = missing(Work::Jobs, service);
                    refuse_queued(&store, &why);
                    why
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let why = format!("this node runs no jobs: {e}");
                    refuse_queued(&store, &why);
                    why
                }
                Err(e) => format!("job service {own}: {e}"),
            };
            if !line.is_empty() && line != said {
                log(&line);
                said = line;
            }
            pause(stop);
        }
        if let Ok(Some(_)) = installed(Work::Jobs, service, &program)
            && let Ok(Some(found)) = services::query(&own)
            && found.state != "stopped"
            && let Err(e) = services::stop(&own, STOP)
        {
            log(&format!("job service {own}: {e}"));
        }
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
        assert_eq!(made, command_line(Work::Jobs, "ragon-node", Path::new(program), Path::new(r"C:\ProgramData\Ragon\jobs")));
        let mut wrong = Vec::new();
        for case in cases {
            let service = text(case, "service").unwrap_or("ragon-node".into());
            let program = text(case, "program").unwrap_or(program.into());
            let work = if text(case, "work").as_deref() == Some("night") { Work::Night } else { Work::Jobs };
            let line = text(case, "line").unwrap_or(made.clone());
            let account = text(case, "account").unwrap_or(r"NT SERVICE\ragon-node-jobs".into());
            let ours = case.get("ours").is_some_and(|ours| matches!(ours, Value::Bool(true)));
            if is_ours(work, &service, &program, &line, &account) != ours {
                wrong.push(case.to_json());
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // A program outside an installed tree: its own folder.
        let line = command_line(Work::Jobs, "n", Path::new(r"C:\drill\ragon.exe"), Path::new("jobs"));
        assert!(is_ours(Work::Jobs, "n", r"C:\drill\ragon.exe", &line, r"NT SERVICE\n-jobs"));
        assert!(!is_ours(Work::Jobs, "n", r"C:\other\ragon.exe", &line, r"NT SERVICE\n-jobs"));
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
}
