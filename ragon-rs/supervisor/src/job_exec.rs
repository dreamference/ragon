//! Runs one job (`server job exec <id>`, started by the runner inside the job's Job Object): a
//! worktree of the job repository at the job's commit, the setup command, the command, the test,
//! and a commit of what changed on `job/<id>`. The port of `NodeJob.execute` in
//! `dreamference/node/node_job.py`; platform-neutral, so the Mac node reuses it.
//!
//! The commands run in the node's job sandbox ([`Sandbox`]). On Windows that is the launcher's
//! `ragon sandbox` at the UNELEVATED level (a restricted token of the account that runs it, here
//! `NT SERVICE\ragon-node-jobs`, which owns none of the node's keys: src/job_service.rs; the token
//! limits writing only): it never provisions the shared `CodexSandbox*` accounts,
//! whose passwords every user's elevated setup resets, which is how W11 (the owner's sandbox and
//! the job account's sandbox breaking each other) is avoided rather than fixed.
//!
//! The runner asks a job to stop by writing the `stop` file in its folder (the text is the note
//! to record); this process then ends its command and records the job without a commit. If it
//! does not finish within the grace, the runner kills the whole Job Object and records it itself.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::job_service::{self, Now, Permit};
use crate::jobs::{self, JOB_STOP_FILE, OUTPUT_LOG, Store, TREE_DIR};
use crate::json::Value;

/// The pause while a job waits for an answer to its [`Permit`].
const LOOK: Duration = Duration::from_millis(250);

/// How often a job with the network asks for its [`Permit`] again.
const ASK_EVERY: Duration = Duration::from_secs(1);

/// How a job's commands are contained beside the Job Object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sandbox {
    /// As they are (tests; the drill binary, which has no sandbox of its own).
    None,
    /// `<ragon> -c windows.sandbox="unelevated" sandbox -P <profile> -C <tree> -- <command>`.
    Unelevated { ragon: PathBuf, profile: String },
    /// `/usr/bin/sandbox-exec -f <job>/sandbox.sb -- <command>` (macOS; src/seatbelt.rs).
    Seatbelt,
}

pub const DEFAULT_PERMISSION_PROFILE: &str = ":workspace";

impl Sandbox {
    pub fn name(&self) -> &'static str {
        match self {
            Sandbox::None => "none",
            Sandbox::Unelevated { .. } => "unelevated",
            Sandbox::Seatbelt => "seatbelt",
        }
    }

    /// The argv that runs `command` in `tree` under this sandbox.
    pub fn wrap(&self, tree: &Path, command: &[String]) -> Vec<String> {
        match self {
            Sandbox::None => command.to_vec(),
            Sandbox::Unelevated { ragon, profile } => {
                let mut argv = vec![
                    ragon.display().to_string(),
                    "-c".into(),
                    "windows.sandbox=\"unelevated\"".into(),
                    "sandbox".into(),
                    "-P".into(),
                    profile.clone(),
                    "-C".into(),
                    tree.display().to_string(),
                    "--".into(),
                ];
                argv.extend(command.iter().cloned());
                argv
            }
            Sandbox::Seatbelt => {
                let profile = tree.parent().unwrap_or(tree).join("sandbox.sb");
                crate::seatbelt::wrap(&profile, command)
            }
        }
    }

    /// The `--sandbox` argument that names it again (what the runner passes to `exec`).
    pub fn to_args(&self) -> Vec<String> {
        match self {
            Sandbox::None => vec!["--sandbox".into(), "none".into()],
            Sandbox::Unelevated { ragon, profile } => vec![
                "--sandbox".into(),
                "unelevated".into(),
                "--ragon".into(),
                ragon.display().to_string(),
                "--permission-profile".into(),
                profile.clone(),
            ],
            Sandbox::Seatbelt => vec!["--sandbox".into(), "seatbelt".into()],
        }
    }
}

/// A shell command (the setup and the test) as an argv. On Windows the command is written to the
/// batch file `script` and the argv is `cmd.exe /d /c <script>`: `ragon sandbox` (like Rust's
/// `Command`) quotes each argument for the C runtime, with `\"` for a quote, which cmd.exe does not
/// read, so a command with quotes in it would break on the way; the script's path carries none.
/// `script` lies in the job's folder, outside the tree, so it is never committed.
pub fn shell(command: &str, script: &Path) -> io::Result<Vec<String>> {
    if cfg!(windows) {
        std::fs::write(script, format!("@echo off\r\n{command}\r\nexit /b %ERRORLEVEL%\r\n"))?;
        Ok(vec![path_str(&ragon_safegit::programs::shell()), "/d".into(), "/c".into(), path_str(script)])
    } else {
        let _ = script;
        Ok(vec![path_str(&ragon_safegit::programs::find("bash")?), "-c".into(), command.into()])
    }
}

/// `shlex.join`: what the commit message shows of the command.
pub fn shlex_join(words: &[String]) -> String {
    words
        .iter()
        .map(|w| {
            let safe = !w.is_empty() && w.bytes().all(|c| c.is_ascii_alphanumeric() || b"@%+=:,./-_".contains(&c));
            if safe { w.clone() } else { format!("'{}'", w.replace('\'', "'\"'\"'")) }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// git with the node's own settings only: no hooks, no prompt, the job repository trusted
/// explicitly (another account pushes to it, so its owner is not this account).
pub fn git_command() -> ragon_safegit::programs::Given {
    let hooks = if cfg!(windows) { "core.hooksPath=NUL" } else { "core.hooksPath=/dev/null" };
    let mut command = ragon_safegit::programs::start("git");
    command
        .args(["-c", hooks, "-c", "safe.directory=*", "-c", "core.fsmonitor=false"])
        .env("GIT_TERMINAL_PROMPT", "0");
    remove_git_repo_env(&mut command);
    command
}

/// Keeps a command's Git repository selection independent of the node's inherited environment.
pub fn remove_git_repo_env(command: &mut ragon_safegit::programs::Given) {
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_INDEX_FILE",
        "GIT_NAMESPACE",
    ] {
        command.env_remove(name);
    }
}

/// Runs git as [`git_command`] sets it up and collects its output. In the process of a job git ends with
/// the job's runner ([`stop_with_runner`]).
pub fn git(args: &[&str]) -> Output {
    let mut command = git_command();
    command.args(args).stdin(Stdio::null());
    #[cfg(unix)]
    let result = if watches_runner() { output_while_the_runner_lives(&mut command) } else { command.output() };
    #[cfg(windows)]
    let result = command.output();
    match result {
        Ok(out) => Output {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Err(e) => Output { code: 127, stdout: String::new(), stderr: format!("could not run git: {e}") },
    }
}

/// `Command::output`, but the command and what it started are ended once the runner is gone.
///
/// # Errors
/// The command could not run, or the runner is gone.
#[cfg(unix)]
fn output_while_the_runner_lives(command: &mut ragon_safegit::programs::Given) -> io::Result<std::process::Output> {
    use std::io::Read;
    fn read(stream: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_end(&mut text);
            }
            text
        })
    }
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    // Read beside the wait: git stops at a full pipe.
    let (stdout, stderr) = (read(child.stdout.take()), read(child.stderr.take()));
    let mut pause = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if runner_gone() {
            end(&mut child);
            // What the command said is not waited for: a program that left it can hold the pipes.
            return Err(io::Error::other(RUNNER_ENDED));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    };
    let text = |reader: std::thread::JoinHandle<Vec<u8>>| reader.join().unwrap_or_default();
    Ok(std::process::Output { status, stdout: text(stdout), stderr: text(stderr) })
}

fn tail(text: &str, n: usize) -> String {
    let t = text.trim();
    let start = t.char_indices().rev().nth(n.saturating_sub(1)).map(|(i, _)| i).unwrap_or(0);
    t[start..].to_string()
}

fn path_str(path: &Path) -> String {
    path.display().to_string()
}

/// The worktree's administrative folder in `repo` (`worktrees/<name>`), as the `.git` file that
/// `git worktree add` just wrote names it; None when it names anything else. Read before the job
/// runs: the job can rewrite the worktree's `.git`.
pub fn admin_dir(tree: &Path, repo: &Path) -> Option<PathBuf> {
    let line = std::fs::read_to_string(tree.join(".git")).ok()?;
    let target = line.trim().strip_prefix("gitdir: ")?;
    let admin = plain(std::fs::canonicalize(tree.join(target)).ok()?);
    let worktrees = plain(std::fs::canonicalize(repo).ok()?).join("worktrees");
    (admin.parent() == Some(worktrees.as_path()) && admin.is_dir()).then_some(admin)
}

/// `canonicalize` on Windows returns a verbatim path (`\\?\C:\...`, `\\?\UNC\host\share\...`),
/// which git refuses as `--git-dir` ("not a git repository"); this is the same path without the
/// prefix. Other paths are returned as they are.
fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// Removes a job's worktree, also when the job replaced its `.git`: git clears the entry once the folder is
/// gone. Not with `git worktree prune`, which drops every worktree whose folder is elsewhere.
pub fn remove_tree(repo: &Path, tree: &Path) {
    let (r, t) = (path_str(repo), path_str(tree));
    git(&["--git-dir", &r, "worktree", "remove", "--force", &t]);
    if tree.exists() {
        let _ = std::fs::remove_dir_all(tree);
        git(&["--git-dir", &r, "worktree", "remove", "--force", &t]);
    }
}

/// Commits what the job changed on `job/<id>`, git pointed at the administrative folder and never
/// at the worktree's `.git` (which the job could have replaced). A clean tree has no result branch.
fn commit(record: &Value, tree: &Path, admin: &Path) -> Result<Option<String>, String> {
    let (a, t) = (path_str(admin), path_str(tree));
    let location = ["--git-dir", a.as_str(), "--work-tree", t.as_str()];
    let run = |rest: &[&str]| git(&[&location[..], rest].concat());
    let status = run(&["status", "--porcelain"]);
    if status.code != 0 {
        return Err(format!("git status failed: {}", tail(&status.stderr, 200)));
    }
    if status.stdout.trim().is_empty() {
        return Ok(None);
    }
    let id = jobs::id_of(record).to_string();
    let branch = format!("job/{id}");
    let author = record.get("author").cloned().unwrap_or(Value::Null);
    let field = |key: &str, default: &str| author.get(key).and_then(Value::as_str).unwrap_or(default).to_string();
    let name = format!("user.name={}", field("name", "Ragon Job"));
    let email = format!("user.email={}", field("email", "ragon-job@localhost"));
    let words: Vec<String> = record
        .get("command")
        .and_then(Value::as_array)
        .map(|c| c.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default();
    let first_line: String = shlex_join(&words).chars().take(72).collect();
    let message = format!("job: {first_line}");
    let steps: [(&str, Vec<&str>); 3] = [
        ("checkout", vec!["checkout", "-q", "-b", &branch]),
        ("add", vec!["add", "-A"]),
        ("commit", vec!["-c", &name, "-c", &email, "commit", "-q", "-m", &message]),
    ];
    for (step, args) in steps {
        let out = run(&args);
        if out.code != 0 {
            return Err(format!("git {step} failed: {}", tail(&out.stderr, 200)));
        }
    }
    Ok(Some(branch))
}

/// What ended a command.
enum Ended {
    Exited(i32),
    /// The runner asked the job to stop; the text is its note.
    Stopped(String),
    /// [`Ended::Stopped`] before the command was started.
    NotStarted(String),
}

fn exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

/// Asks a command's processes to end, then kills what is left of them after 3 s. On Unix the command leads its own process
/// group; on Windows its Job Object of its own was terminated before (see `run`).
fn end(child: &mut Child) {
    #[cfg(unix)]
    {
        use crate::footprint::{Footprint, SIGKILL, SIGTERM, SystemFootprint, has_ended, signal_job};
        let pid = child.id() as i32;
        let pids = SystemFootprint.pids(pid, pid);
        // With its start, because the pid of one that ended can be given to another process.
        let asked: Vec<_> = pids.iter().map(|&p| (p, SystemFootprint.started(p))).collect();
        signal_job(pid, &pids, SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            // A shell that leads the step ends at once; the programs under it have the same time.
            // It is reaped last, below: until then the group's number is not given to another one.
            let mut left = SystemFootprint.pids(pid, pid);
            if has_ended(pid).unwrap_or(true) {
                left.remove(&pid);
            }
            left.extend(asked.iter().filter(|(p, at)| *p != pid && at.is_some() && SystemFootprint.started(*p) == *at).map(|(p, _)| *p));
            if left.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                signal_job(pid, &left, SIGKILL);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn run(argv: &[String], tree: &Path, tmpdir: Option<&Path>, log: &File, job_id: &str, stop_file: &Path, network: &mut Network) -> Ended {
    let mut command = match ragon_safegit::programs::given_in(&argv[0], tree, std::env::var_os("PATH").as_deref()) {
        Ok(command) => command,
        Err(e) => {
            let _ = writeln!(&*log, "could not start {}: {e}", argv[0]);
            return Ended::Exited(127);
        }
    };
    command
        .args(&argv[1..])
        .current_dir(tree)
        .stdin(Stdio::null())
        .env("RAGON_JOB", job_id)
        .env("GIT_TERMINAL_PROMPT", "0")
        // CPU-only: a job that reached the GPU would be outside its memory cap.
        .env("CUDA_VISIBLE_DEVICES", "")
        .env("NVIDIA_VISIBLE_DEVICES", "none")
        .env("HIP_VISIBLE_DEVICES", "");
    remove_git_repo_env(&mut command);
    if let Some(tmp) = tmpdir {
        command.env("TMPDIR", tmp);
    }
    let streams = log.try_clone().and_then(|out| Ok((out, log.try_clone()?)));
    let Ok((out, err)) = streams else { return Ended::Exited(127) };
    command.stdout(out).stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.configure(|command| {
            command.process_group(0);
        });
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Suspended until it is in its own Job Object (below).
        command.configure(|command| {
            command.creation_flags(crate::windows_job::ENGINE_CREATION_FLAGS);
        });
    }
    if let Err(note) = before_a_command(network, stop_file) {
        return Ended::NotStarted(note);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            let _ = writeln!(&*log, "could not start {}: {e}", argv[0]);
            return Ended::Exited(127);
        }
    };
    // On Windows the command and everything it starts (the program behind `cmd.exe` or `ragon
    // sandbox`) are in a Job Object of their own, nested in the runner's: a stop ends them all, and
    // what the command leaves running dies with the job when the step ends, so nothing holds the
    // tree that is removed afterwards.
    #[cfg(windows)]
    let step_job = match crate::windows_job::Job::new().and_then(|job| job.adopt_suspended(&child).map(|()| job)) {
        Ok(job) => job,
        Err(e) => {
            end(&mut child);
            return Ended::Stopped(format!("cannot contain the command: {e}"));
        }
    };
    // At once, before it is looked whether the command ended: the level may have changed while it was
    // being started.
    let mut ask_at = Instant::now();
    loop {
        let mut lost = None;
        if Instant::now() >= ask_at {
            lost = while_a_command_runs(network).err();
            ask_at = Instant::now() + ASK_EVERY;
        }
        // What the command left running ends with it, as the step's Job Object does on Windows; the
        // command is reaped after that. Ended beside a change or a stop, it is ended below with what it left.
        #[cfg(unix)]
        {
            use crate::footprint::{Footprint, SIGKILL, SystemFootprint, given_away, has_ended, signal_job};
            let pid = child.id() as i32;
            let ended = has_ended(pid);
            // Looked for after that: a stop that was there when the command ended is a stop, and what the
            // command left has the grace.
            lost = lost.or_else(|| stop_requested(stop_file));
            match ended {
                Ok(true) if lost.is_none() => {
                    signal_job(pid, &SystemFootprint.pids(pid, 0), SIGKILL);
                    return Ended::Exited(child.wait().map_or(-1, exit_code));
                }
                Ok(_) => {}
                Err(_) => {
                    if !given_away(pid) {
                        end(&mut child);
                    }
                    return Ended::Exited(-1);
                }
            }
        }
        #[cfg(windows)]
        match child.try_wait() {
            // Ended by itself, but beside the change: what it leaves running is ended below.
            Ok(Some(_)) if lost.is_some() => {}
            Ok(Some(status)) => return Ended::Exited(exit_code(status)),
            Ok(None) => {}
            Err(_) => return Ended::Exited(-1),
        }
        if let Some(note) = lost.or_else(|| stop_requested(stop_file)) {
            #[cfg(windows)]
            let _ = step_job.terminate(1);
            end(&mut child);
            return Ended::Stopped(note);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The runner whose job this process is, 0 for none ([`stop_with_runner`]).
#[cfg(unix)]
static RUNNER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Ends the job of this process once it is no longer the child of its runner `runner`: a runner that is
/// killed takes nothing with it on Unix, and nobody would apply the job's limits any more.
#[cfg(unix)]
pub fn stop_with_runner(runner: u32) {
    RUNNER.store(runner, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(unix)]
fn watches_runner() -> bool {
    RUNNER.load(std::sync::atomic::Ordering::SeqCst) != 0
}

const CANCELLED: &str = "the job was cancelled";
const RUNNER_ENDED: &str = "the job was stopped without a result: its runner ended";

fn runner_gone() -> bool {
    #[cfg(unix)]
    {
        let runner = RUNNER.load(std::sync::atomic::Ordering::SeqCst);
        runner != 0 && std::os::unix::process::parent_id() != runner
    }
    #[cfg(windows)]
    false
}

/// Why the job has to stop. That its runner is gone is seen here, without a file that somebody writes.
fn stop_requested(stop_file: &Path) -> Option<String> {
    stop_written(stop_file).or_else(|| runner_gone().then(|| RUNNER_ENDED.into()))
}

/// The note in the stop file.
fn stop_written(stop_file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(stop_file).ok()?;
    let note = text.trim();
    Some(if note.is_empty() || note == "cancelled" { CANCELLED.into() } else { note.into() })
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn now() -> String {
    crate::core::utc_timestamp(unix_now())
}

/// Refuses the job `id` with `why` if it is still queued; whether it was.
pub fn refuse(store: &Store, id: &str, why: &str) -> bool {
    let mut refused = false;
    let _ = store.update(id, |r| {
        if jobs::status_of(r) == "queued" {
            r.set("status", Value::str("refused"));
            r.set("note", Value::str(why));
            r.set("finished", Value::str(now()));
            refused = true;
        }
    });
    refused
}

/// Asked before the process of a job does anything for it: at `on` the job starts without the network
/// where that can be cut, and is refused elsewhere, whoever started this process and whatever the
/// record says by then.
///
/// # Errors
/// Why the job does not start.
fn admit(store: &Store, id: &str, sandbox: &Sandbox, permit: &mut Permit) -> Result<Value, String> {
    let node_on = loop {
        match permit.ask() {
            Ok(Now::On) => break Ok(true),
            Ok(Now::Off) => break Ok(false),
            Err(why) => break Err(job_service::level_unknown(&why)),
            Ok(Now::Silent) if store.read(id).is_none_or(|r| jobs::is_final(jobs::status_of(&r))) => {
                return Err(format!("job {id} was cancelled before it started"));
            }
            Ok(Now::Silent) if runner_gone() => break Ok(false),
            Ok(Now::Silent) => std::thread::sleep(LOOK),
        }
    };
    let mut decision = Ok(());
    let record = store.update(id, |record| {
        // Left as it is: the next runner starts it.
        if runner_gone() {
            decision = Err(format!("the runner of job {id} ended before the job started"));
            return;
        }
        if !matches!(jobs::status_of(record), "queued" | "running") {
            decision = Err(format!("job {id} is {}, not queued", jobs::status_of(record)));
            return;
        }
        let why = match node_on {
            Ok(false) if record.get("airgapped").and_then(Value::as_str) == Some("off") => return,
            Ok(_) => {
                record.set("airgapped", Value::str("on"));
                if permit.can_cut && sandbox == &Sandbox::Seatbelt {
                    return;
                }
                job_service::not_started()
            }
            Err(why) => why,
        };
        record.set("status", Value::str("refused"));
        record.set("note", Value::str(&why));
        record.set("finished", Value::str(now()));
        decision = Err(why);
    })?.ok_or_else(|| format!("no job {id}"))?;
    decision.map(|()| record)
}

/// The permission of a job's commands: `None` for a job that has no network to lose.
type Network<'a> = Option<&'a mut Permit>;

/// Waits for an answer before a command starts, and lets none start after a stop.
///
/// # Errors
/// Why it does not start.
fn before_a_command(network: &mut Network, stop_file: &Path) -> Result<(), String> {
    loop {
        let answer = while_a_command_runs(network)?;
        if let Some(note) = stop_requested(stop_file) {
            return Err(note);
        }
        if answer != Now::Silent {
            return Ok(());
        }
        std::thread::sleep(LOOK);
    }
}

/// # Errors
/// Why it is ended.
fn while_a_command_runs(network: &mut Network) -> Result<Now, String> {
    let Some(permit) = network else { return Ok(Now::Off) };
    match permit.ask() {
        Ok(Now::On) => Err(job_service::stopped_airgapped()),
        Err(why) => Err(job_service::stopped_unknown(&why)),
        answer => answer,
    }
}

/// Runs the job and returns its exit code (the test's when the command passed and the test failed;
/// 1 when it could not run or was stopped).
pub fn execute(store: &Store, id: &str, sandbox: &Sandbox, permit: &mut Permit) -> i32 {
    let Some(record) = store.read(id) else {
        eprintln!("no job {id}");
        return 1;
    };
    if !matches!(jobs::status_of(&record), "queued" | "running") {
        eprintln!("job {id} is {}, not queued", jobs::status_of(&record));
        return 1;
    }
    let mut record = match admit(store, id, sandbox, permit) {
        Ok(record) => record,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    if let Err(reason) = jobs::recheck(&record) {
        #[cfg(test)]
        jobs::fixture::reached();
        let _ = store.update(id, |r| {
            // A cancel or the next runner ended the job meanwhile: that record stays as it is.
            if jobs::is_final(jobs::status_of(r)) {
                return;
            }
            r.set("status", Value::str("refused"));
            r.set("note", Value::str(reason.clone()));
            r.set("finished", Value::str(now()));
        });
        eprintln!("{reason}");
        return 1;
    }
    let Ok(directory) = store.job_dir(id) else { return 1 };
    let tree = directory.join(TREE_DIR);
    let stop_file = directory.join(JOB_STOP_FILE);
    let repo = match store.repo_path(record.get("repo").and_then(Value::as_str).unwrap_or_default()) {
        Ok(repo) => repo,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let started = Instant::now();
    let started_at = now();
    let mut changed = false;
    let _ = store.update(id, |r| {
        if matches!(jobs::status_of(r), "queued" | "running") {
            r.set("status", Value::str("running"));
            if r.get("started").is_none_or(Value::is_null) {
                r.set("started", Value::str(started_at.clone()));
            }
            r.set("sandbox", Value::str(sandbox.name()));
            changed = true;
        }
    });
    if !changed {
        eprintln!("job {id} was cancelled before it started");
        return 1;
    }
    record.set("sandbox", Value::str(sandbox.name()));
    let log = match OpenOptions::new().create(true).append(true).open(directory.join(OUTPUT_LOG)) {
        Ok(log) => log,
        Err(e) => {
            record.set("note", Value::str(format!("cannot open the output log: {e}")));
            let _ = finish(store, id, &mut record, 1, started);
            return 1;
        }
    };
    let cut = record.get("airgapped").and_then(Value::as_str) == Some("on");
    let code = steps(store, &mut record, &repo, &tree, &log, &stop_file, sandbox, (!cut).then_some(permit));
    if store.read(id).is_some_and(|r| jobs::status_of(&r) == "cancelled") {
        record.set("result_unsaved", Value::Null);
    }
    if jobs::result_unsaved(&record) {
        jobs::note_kept_tree(&mut record, &tree);
    }
    // Recorded before the worktree goes: this process can be killed while it removes it, and the runner
    // then removes what is left.
    match finish(store, id, &mut record, code, started) {
        Ok(Some(written)) if jobs::result_unsaved(&written) => {}
        Ok(Some(_)) => remove_tree(&repo, &tree),
        // Nothing on disk says that the result is saved elsewhere.
        Ok(None) => eprintln!("job {id}: its record cannot be read; its files are kept in {}", tree.display()),
        Err(e) => eprintln!("job {id}: {e}"),
    }
    code
}

#[allow(clippy::too_many_arguments)]
fn steps(store: &Store, record: &mut Value, repo: &Path, tree: &Path, log: &File, stop_file: &Path, sandbox: &Sandbox, mut network: Network) -> i32 {
    let id = jobs::id_of(record).to_string();
    let commit_sha = record.get("commit").and_then(Value::as_str).unwrap_or_default().to_string();
    let added = git(&["--git-dir", &path_str(repo), "worktree", "add", "--detach", &path_str(tree), &commit_sha]);
    let admin = if added.code == 0 { admin_dir(tree, repo) } else { None };
    let Some(admin) = admin else {
        if runner_gone() {
            return stopped(record, RUNNER_ENDED.into());
        }
        let note = if added.code != 0 {
            format!("git worktree add failed: {}", tail(&added.stderr, 200))
        } else {
            "git worktree add left no administrative folder in the repository".to_string()
        };
        record.set("note", Value::str(note));
        return 1;
    };
    if sandbox == &Sandbox::None && cfg!(windows) {
        let _ = writeln!(&*log, "--- note: no sandbox beside the Job Object (the drill binary)");
    }
    let job_tmp = if sandbox == &Sandbox::Seatbelt {
        let tmp = stop_file.with_file_name("tmp");
        if let Err(e) = std::fs::create_dir_all(&tmp) {
            record.set("note", Value::str(format!("cannot create the job's temporary folder: {e}")));
            return 1;
        }
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let real_tmp = real(&tmp);
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/var/empty"));
        let network = record.get("airgapped").and_then(Value::as_str) == Some("off");
        let profile = crate::seatbelt::profile(&crate::seatbelt::JobSandbox {
            tree: real(tree),
            tmp: real_tmp.clone(),
            home: real(&home),
            readable: Vec::new(),
            network,
        });
        if let Err(e) = std::fs::write(stop_file.with_file_name("sandbox.sb"), profile) {
            record.set("note", Value::str(format!("cannot write the sandbox profile: {e}")));
            return 1;
        }
        Some(real_tmp)
    } else {
        None
    };
    let mut run_step = |label: &str, argv: Vec<String>| {
        if !label.is_empty() {
            let _ = writeln!(&*log, "\n--- {label}");
        }
        run(&sandbox.wrap(tree, &argv), tree, job_tmp.as_deref(), log, &id, stop_file, &mut network)
    };
    let script = |name: &str, command: &str| {
        shell(command, &stop_file.with_file_name(name)).map_err(|e| format!("cannot write the {name} script: {e}"))
    };
    if let Some(setup) = record.get("setup").and_then(Value::as_str).map(String::from) {
        let argv = match script("setup.cmd", &setup) {
            Ok(argv) => argv,
            Err(note) => {
                record.set("note", Value::str(note));
                return 1;
            }
        };
        match run_step(&format!("setup: {setup}"), argv) {
            Ended::Exited(0) => {}
            Ended::Exited(code) => {
                record.set("setup_exit_code", Value::num(code));
                record.set("note", Value::str(format!("the setup command failed (exit {code})")));
                return code;
            }
            Ended::Stopped(note) | Ended::NotStarted(note) => return stopped(record, note),
        }
    }
    let command: Vec<String> = record
        .get("command")
        .and_then(Value::as_array)
        .map(|c| c.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default();
    // On disk before the command starts: this process can be killed at any time from here on.
    let mut open = false;
    let mut cancelled = false;
    let noted = store.update(&id, |r| {
        // A cancel or the next runner ended the job meanwhile: that record stays as it is.
        open = !jobs::is_final(jobs::status_of(r));
        cancelled = jobs::status_of(r) == "cancelled";
        if open {
            r.set("result_unsaved", Value::Bool(true));
        }
    });
    if let Err(e) = noted {
        record.set("note", Value::str(format!("cannot write the job's record: {e}")));
        return 1;
    }
    if !open {
        let note = if cancelled { CANCELLED } else { "the job was ended before its command started" };
        return stopped(record, note.into());
    }
    record.set("result_unsaved", Value::Bool(true));
    let mut code = match run_step("", command) {
        Ended::Exited(code) => code,
        Ended::Stopped(note) => return stopped(record, note),
        Ended::NotStarted(note) => {
            record.set("result_unsaved", Value::Null);
            return stopped(record, note);
        }
    };
    record.set("exit_code", Value::num(code));
    if code == 0
        && let Some(test) = record.get("test").and_then(Value::as_str).map(String::from)
    {
        let argv = match script("test.cmd", &test) {
            Ok(argv) => argv,
            Err(note) => {
                record.set("note", Value::str(note));
                return 1;
            }
        };
        match run_step(&format!("test: {test}"), argv) {
            Ended::Exited(test_code) => {
                record.set("test_exit_code", Value::num(test_code));
                code = test_code;
            }
            Ended::Stopped(note) | Ended::NotStarted(note) => return stopped(record, note),
        }
    }
    match commit(record, tree, &admin) {
        Ok(branch) => {
            record.set("branch", Value::opt_str(branch));
            record.set("result_unsaved", Value::Null);
            code
        }
        Err(_) if runner_gone() => stopped(record, RUNNER_ENDED.into()),
        Err(why) => {
            record.set("note", Value::str(why));
            if code == 0 { 1 } else { code }
        }
    }
}

fn stopped(record: &mut Value, note: String) -> i32 {
    record.set("note", Value::str(note));
    record.set("stopped", Value::Bool(true));
    1
}

/// Writes the job's final state: `cancelled` stays (a cancel raced the end), otherwise done or
/// failed by the code. A job that the next runner settled stays as it is, with the files its note
/// names. A stop that was asked before this counts, so the runner has nothing to change in the end
/// that is read from here on. Returns the record as it is on disk.
///
/// # Errors
/// The record could not be written.
fn finish(store: &Store, id: &str, record: &mut Value, code: i32, started: Instant) -> Result<Option<Value>, String> {
    let wall = started.elapsed().as_secs();
    let finished = now();
    let stop_file = store.job_dir(id)?.join(JOB_STOP_FILE);
    store.update(id, |current| {
        if jobs::is_final(jobs::status_of(current)) && jobs::status_of(current) != "cancelled" {
            return;
        }
        let cancelled = jobs::status_of(current) == "cancelled";
        let asked = stop_written(&stop_file).filter(|_| !cancelled);
        let status = if cancelled {
            "cancelled"
        } else if code == 0 && asked.is_none() {
            "done"
        } else {
            "failed"
        };
        let mut merged = record.clone();
        // What the runner or a cancel wrote meanwhile stays (the started time, a fetch, a note).
        for key in ["started", "fetched"] {
            if let Some(value) = current.get(key) {
                merged.set(key, value.clone());
            }
        }
        if merged.get("note").is_none_or(Value::is_null)
            && let Some(note) = current.get("note").filter(|n| !n.is_null())
        {
            merged.set("note", note.clone());
        }
        if let Some(note) = asked {
            merged.set("stopped", Value::Bool(true));
            if merged.get("note").is_none_or(Value::is_null) {
                merged.set("note", Value::str(note));
            }
        }
        merged.set("status", Value::str(status));
        merged.set("finished", Value::str(finished.clone()));
        merged.set("wall_s", Value::num(wall as f64));
        *current = merged;
    })
}

/// Removes finished jobs whose keep is over: the folder, a worktree left behind, `refs/jobs/<id>`
/// and the branch `job/<id>` in the job repository. Returns the ids removed.
pub fn prune(store: &Store, now_unix: u64) -> Vec<String> {
    let mut removed = Vec::new();
    for record in store.records() {
        if !Store::expired(&record, now_unix) {
            continue;
        }
        let id = jobs::id_of(&record).to_string();
        let Ok(dir) = store.job_dir(&id) else { continue };
        if let Ok(repo) = store.repo_path(record.get("repo").and_then(Value::as_str).unwrap_or_default())
            && repo.is_dir()
        {
            let r = path_str(&repo);
            remove_tree(&repo, &dir.join(TREE_DIR));
            git(&["--git-dir", &r, "update-ref", "-d", &format!("refs/jobs/{id}")]);
            git(&["--git-dir", &r, "branch", "-D", &format!("job/{id}")]);
        }
        if std::fs::remove_dir_all(&dir).is_ok() {
            removed.push(id);
        }
    }
    removed
}

/// Appends the output from `offset` to `sink`; returns the new offset.
pub fn copy_output(store: &Store, id: &str, offset: u64, sink: &mut dyn Write) -> io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let path = store.job_dir(id).map_err(io::Error::other)?.join(OUTPUT_LOG);
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(offset),
        Err(e) => return Err(e),
    };
    file.seek(SeekFrom::Start(offset))?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)?;
    sink.write_all(&buffer)?;
    sink.flush()?;
    Ok(offset + buffer.len() as u64)
}

/// The exit code `logs --follow` ends with: 0 for done, otherwise the job's (the test's) code.
pub fn result_code(record: &Value) -> i32 {
    if jobs::status_of(record) == "done" {
        return 0;
    }
    let code = |key: &str| record.get(key).and_then(Value::as_f64).map(|c| c as i32);
    let chosen = if code("exit_code") == Some(0) { code("test_exit_code") } else { code("exit_code") };
    chosen.filter(|c| *c != 0).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shlex_join_quotes_like_python() {
        let words: Vec<String> = ["python", "-c", "print('hi')", "a b", ""].iter().map(|s| s.to_string()).collect();
        assert_eq!(shlex_join(&words), r#"python -c 'print('"'"'hi'"'"')' 'a b' ''"#);
    }

    /// git run for a job repository takes no repository location from the caller's environment.
    #[test]
    fn git_for_a_job_repository_inherits_no_repository_location() {
        let mut removed: Vec<String> = Vec::new();
        git_command().configure(|command| {
            removed = command
                .get_envs()
                .filter(|(_, value)| value.is_none())
                .map(|(name, _)| name.to_string_lossy().into_owned())
                .collect();
        });
        let inherited = [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_INDEX_FILE",
            "GIT_NAMESPACE",
        ];
        for name in inherited {
            assert!(removed.iter().any(|r| r == name), "{name} is passed on to git");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_job_stage_does_not_inherit_git_repository_variables() {
        const TREE: &str = "RAGON_TEST_JOB_TREE";
        if let Some(tree) = std::env::var_os(TREE) {
            let tree = PathBuf::from(tree);
            let log_path = tree.join("stage.log");
            let log = File::create(&log_path).unwrap();
            let argv = ["git", "rev-parse", "--show-toplevel"].map(str::to_string);
            assert!(matches!(
                run(&argv, &tree, None, &log, "env-test", &tree.join("stop"), &mut None),
                Ended::Exited(0)
            ));
            let actual = std::fs::read_to_string(log_path).unwrap();
            assert_eq!(Path::new(actual.trim()).canonicalize().unwrap(), tree);
            return;
        }

        let dir = std::env::temp_dir().join(format!("ragon-job-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let tree = dir.join("job");
        let other = dir.join("other");
        for repo in [&tree, &other] {
            let output = git(&["init", "--quiet", repo.to_str().unwrap()]);
            assert_eq!(output.code, 0, "{}", output.stderr);
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "job_exec::tests::a_job_stage_does_not_inherit_git_repository_variables", "--include-ignored"])
            .env(TREE, &tree)
            .env("GIT_DIR", other.join(".git"))
            .env("GIT_WORK_TREE", &other)
            .output()
            .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}");
    }

    #[test]
    fn verbatim_paths_become_plain_for_git() {
        assert_eq!(plain(PathBuf::from(r"\\?\C:\jobs\repos\d.git")), PathBuf::from(r"C:\jobs\repos\d.git"));
        assert_eq!(plain(PathBuf::from(r"\\?\UNC\host\share\d.git")), PathBuf::from(r"\\host\share\d.git"));
        assert_eq!(plain(PathBuf::from("/srv/jobs/d.git")), PathBuf::from("/srv/jobs/d.git"));
    }

    /// A step that starts a background process and exits leaves nothing running: as on Windows,
    /// where the step's Job Object ends with the step, what the command left ends with it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_step_takes_what_it_left_running_with_it() {
        let dir = std::env::temp_dir().join(format!("ragon-leftover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = File::create(dir.join("log")).unwrap();
        let script = format!("sleep 300 & echo $! > {}", dir.join("pid").display());
        let argv = vec!["/bin/sh".to_string(), "-c".to_string(), script];
        assert!(matches!(run(&argv, &dir, None, &log, "t", &dir.join("stop"), &mut None), Ended::Exited(0)));
        let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        // Gone, or a zombie waiting for its new parent.
        let gone = || match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
            Err(_) => true,
        };
        let until = Instant::now() + Duration::from_secs(3);
        while !gone() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let left = !gone();
        let _ = std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!left, "process {pid} still runs after its step ended");
    }

    /// Tracker #6827: a group is signalled only while its leader, ended or not, still holds its number.
    /// The step that is stopped has a program in a session of its own that ignores SIGTERM, so the
    /// group is signalled again after the grace, long after its last member ended.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_step_signals_no_group_whose_number_is_free_again() {
        let dir = std::env::temp_dir().join(format!("ragon-freed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = File::create(dir.join("log")).unwrap();
        let stop = dir.join("stop");
        let step = |script: String| {
            crate::footprint::fixture::FREED.take();
            let ended = run(&["/bin/sh".into(), "-c".into(), script], &dir, None, &log, "t", &stop, &mut None);
            (ended, crate::footprint::fixture::FREED.take())
        };
        let (ended, by_itself) = step("sleep 300 & exit 3".into());
        assert!(matches!(ended, Ended::Exited(3)));
        let (ended, stopped) =
            step(format!("setsid sh -c 'trap \"\" TERM; echo limit > {}; exec sleep 300' & wait", stop.display()));
        assert!(matches!(ended, Ended::Stopped(note) if note == "limit"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((by_itself, stopped), (vec![], vec![]), "signalled after the leader was reaped");
    }

    /// Whether the process `pid` ended, or ends within 3 s: gone, or a zombie waiting for its new parent.
    #[cfg(target_os = "linux")]
    fn ends_soon(pid: i32) -> bool {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
            if stat.map_or(true, |stat| stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Tracker #6827: a wait that a signal interrupts says nothing about the step.
    #[cfg(unix)]
    #[test]
    fn a_step_whose_wait_is_interrupted_goes_on() {
        const EINTR: i32 = 4;
        let dir = std::env::temp_dir().join(format!("ragon-interrupted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = File::create(dir.join("log")).unwrap();
        let mut left = 3;
        crate::footprint::fixture::WAIT_ERROR.set(Some(Box::new(move || {
            left -= 1;
            (left >= 0).then_some(EINTR)
        })));
        let argv = ["/bin/sh", "-c", "sleep 0.5; exit 3"].map(String::from);
        let ended = run(&argv, &dir, None, &log, "t", &dir.join("stop"), &mut None);
        crate::footprint::fixture::WAIT_ERROR.take();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(ended, Ended::Exited(3)));
    }

    /// Tracker #6827: a step that cannot be waited for is ended, not left running. Only when somebody
    /// else reaped it and its number is another process's by now is nothing signalled.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_step_that_cannot_be_waited_for_is_ended() {
        const ECHILD: i32 = 10;
        const EINVAL: i32 = 22;
        for (error, ends) in [(EINVAL, true), (ECHILD, false)] {
            let dir = std::env::temp_dir().join(format!("ragon-unwaitable-{error}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let log = File::create(dir.join("log")).unwrap();
            let pids = dir.join("pids");
            let written = pids.clone();
            crate::footprint::fixture::WAIT_ERROR
                .set(Some(Box::new(move || written.exists().then_some(error))));
            let script = format!("sleep 300 & echo $$ $! > {0}.new; mv {0}.new {0}; wait", pids.display());
            let ended = run(&["/bin/sh".into(), "-c".into(), script], &dir, None, &log, "t", &dir.join("stop"), &mut None);
            crate::footprint::fixture::WAIT_ERROR.take();
            let text = std::fs::read_to_string(&pids).unwrap();
            let pids: Vec<i32> = text.split_whitespace().map(|pid| pid.parse().unwrap()).collect();
            let gone: Vec<bool> = pids.iter().map(|pid| ends_soon(*pid)).collect();
            let _ = std::process::Command::new("kill").arg("-KILL").args(text.split_whitespace()).status();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(matches!(ended, Ended::Exited(-1)));
            assert_eq!(gone, [ends, ends], "error {error}: whether the shell and its program ended");
        }
    }

    /// Tracker #6828: the next runner settles the job after it was admitted and before the worker refuses
    /// what its record asks for.
    #[test]
    fn a_job_settled_before_its_refusal_stays_as_it_was_settled() {
        let root = std::env::temp_dir().join(format!("rsj-settled-refusal-{}", std::process::id()));
        let id = "20261231-0000-005";
        let store = queued_job(&root, id, r#""lane":"a""#);
        store
            .update(id, |r| {
                r.set("status", Value::str("running"));
                r.set("commit", Value::str("main"));
            })
            .unwrap();
        let (seen, settled) = (store.clone(), std::rc::Rc::new(std::cell::RefCell::new(None)));
        let first = std::rc::Rc::clone(&settled);
        jobs::fixture::BETWEEN.set(Some(Box::new(move || {
            assert_eq!(seen.settle_orphans("2026-12-31T00:00:00Z"), [id]);
            *first.borrow_mut() = seen.read(id);
        })));
        let code = execute(&store, id, &Sandbox::None, &mut Permit::new(Some(Box::new(|| Ok(false)))));
        let settled = settled.take().expect("settled before the refusal");
        assert_eq!(store.read(id).unwrap().to_json(), settled.to_json());
        assert_ne!(code, 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Tracker #6828: the stop is there before the command, and nothing else holds the command back.
    #[test]
    fn a_command_is_not_started_after_the_stop() {
        let dir = std::env::temp_dir().join(format!("rsj-stopped-before-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = File::create(dir.join("log")).unwrap();
        let stop = dir.join("stop");
        std::fs::write(&stop, "limit\n").unwrap();
        let argv = ["git", "config", "--file", "ran.txt", "a.b", "c"].map(String::from);
        let ended = run(&argv, &dir, None, &log, "t", &stop, &mut None);
        let ran = dir.join("ran.txt").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(ended, Ended::NotStarted(note) if note == "limit") && !ran);
    }

    #[cfg(windows)]
    #[test]
    fn containment_failure_stops_the_suspended_command() {
        let dir = std::env::temp_dir().join(format!("ragon-step-start-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = File::create(dir.join("log")).unwrap();
        let argv = ["cmd.exe", "/d", "/c", "echo step-started"].map(String::from);
        crate::windows_job::fixture::REFUSE_CREATION.set(true);
        let result = run(&argv, &dir, None, &log, "step", &dir.join("stop"), &mut None);
        crate::windows_job::fixture::REFUSE_CREATION.set(false);
        drop(log);
        let output = std::fs::read_to_string(dir.join("log")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!output.lines().any(|line| line.trim() == "step-started"));
        assert!(matches!(result, Ended::Stopped(_)));
    }

    #[test]
    fn the_unelevated_sandbox_wraps_the_command() {
        let sandbox = Sandbox::Unelevated { ragon: PathBuf::from("ragon"), profile: ":workspace".into() };
        let argv = sandbox.wrap(Path::new("tree"), &["cmd".into(), "/c".into(), "dir".into()]);
        assert_eq!(
            argv,
            ["ragon", "-c", "windows.sandbox=\"unelevated\"", "sandbox", "-P", ":workspace", "-C", "tree", "--", "cmd", "/c", "dir"]
        );
        assert_eq!(Sandbox::None.wrap(Path::new("t"), &["x".into()]), ["x"]);
        assert_eq!(sandbox.to_args()[..2], ["--sandbox", "unelevated"]);
        assert_eq!(Sandbox::Seatbelt.name(), "seatbelt");
        assert_eq!(Sandbox::Seatbelt.to_args(), ["--sandbox", "seatbelt"]);
        assert_eq!(
            Sandbox::Seatbelt.wrap(Path::new("/j/tree"), &["make".into(), "test".into()]),
            ["/usr/bin/sandbox-exec", "-f", Path::new("/j").join("sandbox.sb").to_str().unwrap(), "--", "make", "test"]
        );
    }

    #[test]
    fn result_codes_follow_the_linux_node() {
        let rec = |status: &str, exit: Value, test: Value| {
            Value::Object(vec![
                ("status".into(), Value::str(status)),
                ("exit_code".into(), exit),
                ("test_exit_code".into(), test),
            ])
        };
        assert_eq!(result_code(&rec("done", Value::num(0), Value::Null)), 0);
        assert_eq!(result_code(&rec("failed", Value::num(3), Value::Null)), 3);
        assert_eq!(result_code(&rec("failed", Value::num(0), Value::num(5))), 5);
        assert_eq!(result_code(&rec("failed", Value::Null, Value::Null)), 1);
        assert_eq!(result_code(&rec("cancelled", Value::Null, Value::Null)), 1);
    }

    #[test]
    fn tail_keeps_the_last_characters_of_the_trimmed_text() {
        assert_eq!(tail("  abcdef\n", 3), "def");
        assert_eq!(tail("ab", 10), "ab");
        assert_eq!(tail("\u{e9}\u{e9}\u{e9}x", 2), "\u{e9}x");
        assert_eq!(tail("", 5), "");
    }

    #[test]
    fn a_stop_file_gives_the_note_or_the_cancelled_default() {
        let dir = std::env::temp_dir().join(format!("rsj-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("stop");
        assert_eq!(stop_requested(&file), None);
        std::fs::write(&file, "").unwrap();
        assert_eq!(stop_requested(&file).as_deref(), Some("the job was cancelled"));
        std::fs::write(&file, "cancelled\n").unwrap();
        assert_eq!(stop_requested(&file).as_deref(), Some("the job was cancelled"));
        std::fs::write(&file, " out of memory \n").unwrap();
        assert_eq!(stop_requested(&file).as_deref(), Some("out of memory"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn admin_dir_accepts_only_a_worktree_folder_of_the_repo() {
        let dir = std::env::temp_dir().join(format!("rsj-admin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("repo.git");
        let tree = dir.join("tree");
        std::fs::create_dir_all(repo.join("worktrees").join("w1")).unwrap();
        std::fs::create_dir_all(repo.join("other")).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        assert_eq!(admin_dir(&tree, &repo), None, "no .git file");
        let point = |target: &Path| std::fs::write(tree.join(".git"), format!("gitdir: {}\n", target.display())).unwrap();
        point(&repo.join("worktrees").join("w1"));
        assert_eq!(admin_dir(&tree, &repo), Some(plain(std::fs::canonicalize(repo.join("worktrees/w1")).unwrap())));
        point(&repo.join("other"));
        assert_eq!(admin_dir(&tree, &repo), None, "not under worktrees/");
        point(&repo.join("worktrees").join("missing"));
        assert_eq!(admin_dir(&tree, &repo), None, "folder does not exist");
        std::fs::write(tree.join(".git"), "not a gitdir line").unwrap();
        assert_eq!(admin_dir(&tree, &repo), None, "wrong format");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tail_keeps_the_last_characters_and_trims() {
        assert_eq!(tail("  abcdef\n", 3), "def");
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("", 5), "");
        // Counted in characters, never cutting a multi-byte one.
        assert_eq!(tail("aéé€", 2), "é€");
    }

    #[test]
    fn copy_output_resumes_from_the_offset() {
        let root = std::env::temp_dir().join(format!("rsj-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(&root);
        let id = "20261201-0000-003";
        let mut sink = Vec::new();
        // No output yet: nothing copied and the offset is kept.
        assert_eq!(copy_output(&store, id, 7, &mut sink).unwrap(), 7);
        assert!(sink.is_empty());
        std::fs::create_dir_all(root.join(id)).unwrap();
        std::fs::write(root.join(id).join(OUTPUT_LOG), b"first\nsecond\n").unwrap();
        let off = copy_output(&store, id, 0, &mut sink).unwrap();
        assert_eq!((off, sink.as_slice()), (13, &b"first\nsecond\n"[..]));
        std::fs::OpenOptions::new().append(true).open(root.join(id).join(OUTPUT_LOG)).unwrap().write_all(b"third\n").unwrap();
        let off = copy_output(&store, id, off, &mut sink).unwrap();
        assert_eq!(off, 19);
        assert!(sink.ends_with(b"third\n"));
        assert!(copy_output(&store, "not-an-id", 0, &mut sink).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A jobs folder in `root` with the job `id` queued: its command writes `result.txt`.
    fn queued_job(root: &Path, id: &str, step: &str) -> Store {
        let _ = std::fs::remove_dir_all(root);
        let work = root.join("work");
        let store = Store::new(root.join("jobs"));
        let repo = store.repo_path("demo").unwrap();
        std::fs::create_dir_all(repo.parent().unwrap()).unwrap();
        let checked = |args: &[&str]| {
            let out = git(args);
            assert_eq!(out.code, 0, "{}", out.stderr);
            out.stdout.trim().to_owned()
        };
        let work = path_str(&work);
        checked(&["init", "-q", &work]);
        checked(&["-C", &work, "-c", "user.name=Tests", "-c", "user.email=tests@example.invalid",
            "commit", "-q", "--allow-empty", "-m", "fixture"]);
        let commit = checked(&["-C", &work, "rev-parse", "HEAD"]);
        checked(&["clone", "-q", "--bare", &work, &path_str(&repo)]);
        let request = crate::json::parse(&format!(r#"{{"id":"{id}","repo":"demo","commit":"{commit}",
            {step},"command":["git","config","--file","result.txt","result.value","saved"],"memory":"1G","airgapped":"off"}}"#)).unwrap();
        store.submit(&request, &Default::default(), &now()).unwrap();
        store
    }

    /// The job ended failed, says where its files are, and keeps them until the ordinary expiry.
    fn assert_result_kept(store: &Store, id: &str, why: &str) {
        let record = store.read(id).unwrap();
        assert_eq!(record.get("exit_code").and_then(Value::as_u64), Some(0), "{record:?}");
        assert_eq!(jobs::status_of(&record), "failed", "{record:?}");
        let note = record.get("note").and_then(Value::as_str).unwrap();
        assert!(note.contains(why), "{note}");
        let tree = store.job_dir(id).unwrap().join(TREE_DIR);
        assert!(std::fs::read_to_string(tree.join("result.txt")).is_ok_and(|text| text.contains("saved")), "{record:?}");
        assert_eq!(note.matches(&path_str(&tree)).count(), 1, "{note}");
        assert!(!store.mark_fetched(id, &now()).unwrap());
    }

    #[test]
    fn unsaved_result_survives_runner_cleanup() {
        use crate::job_runner::{InProcessSpawner, Runner};

        let root = std::env::temp_dir().join(format!("rsj-unsaved-{}", std::process::id()));
        let id = "20261227-0000-001";
        let store = queued_job(&root, id, r#""setup":"git init -q sub""#);
        let spawner = InProcessSpawner {
            store: store.clone(),
            sandbox: Sandbox::None,
            permit: std::sync::Arc::new(|| Permit::new(Some(Box::new(|| Ok(false))))),
        };
        let mut runner = Runner::new(store.clone(), spawner, Vec::new(), Sandbox::None);
        runner.level = Some(Box::new(|| Ok(false)));
        runner.tick();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !runner.active_ids().is_empty() {
            assert!(Instant::now() < deadline, "job did not finish");
            std::thread::sleep(Duration::from_millis(25));
            runner.tick();
        }
        let record = store.read(id).unwrap();
        assert_eq!(record.get("exit_code").and_then(Value::as_u64), Some(0), "{record:?}");
        assert_eq!(jobs::status_of(&record), "failed", "{record:?}");
        let tree = store.job_dir(id).unwrap().join(TREE_DIR);
        let note = record.get("note").and_then(Value::as_str).unwrap();
        assert!(note.contains("git add failed") && note.contains(&path_str(&tree)), "{note}");
        assert!(std::fs::read_to_string(tree.join("result.txt")).unwrap().contains("saved"));
        assert_ne!(result_code(&record), 0);
        assert!(!store.mark_fetched(id, &now()).unwrap());
        assert_eq!(crate::job_cli::list_entry(&record).get("result_unsaved"), Some(&Value::Bool(true)));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The command has written its result when the script of the test cannot be made. A process of its
    /// own runs the job, because on Unix that takes a `PATH` without bash.
    #[test]
    fn a_test_script_that_cannot_be_written_keeps_the_result() {
        const ROOT: &str = "RSJ_TEST_SCRIPT_ROOT";
        let id = "20261228-0000-001";
        if let Some(root) = std::env::var_os(ROOT) {
            let store = Store::new(Path::new(&root).join("jobs"));
            execute(&store, id, &Sandbox::None, &mut Permit::new(Some(Box::new(|| Ok(false)))));
            return;
        }
        let root = std::env::temp_dir().join(format!("rsj-test-script-{}", std::process::id()));
        let store = queued_job(&root, id, r#""test":"exit 0""#);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["job_exec::tests::a_test_script_that_cannot_be_written_keeps_the_result", "--exact"]).env(ROOT, &root);
        #[cfg(windows)]
        std::fs::create_dir_all(store.job_dir(id).unwrap().join("test.cmd")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin = root.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let git = ragon_safegit::programs::find("git").unwrap();
            std::fs::write(bin.join("git"), format!("#!/bin/sh\nexec '{}' \"$@\"\n", git.display())).unwrap();
            std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
            child.env("PATH", &bin);
        }
        let out = child.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_result_kept(&store, id, "cannot write the test.cmd script");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The command has written its result when the node is set airgapped beside the test.
    #[test]
    fn a_stopped_test_keeps_the_result() {
        let root = std::env::temp_dir().join(format!("rsj-stopped-test-{}", std::process::id()));
        let id = "20261228-0000-002";
        let wait = if cfg!(windows) { "ping -n 600 127.0.0.1" } else { "sleep 600" };
        let store = queued_job(&root, id, &format!(r#""test":"{wait}""#));
        let log = store.job_dir(id).unwrap().join(OUTPUT_LOG);
        let level = move || Ok(std::fs::read_to_string(&log).is_ok_and(|text| text.contains("--- test:")));
        let code = execute(&store, id, &Sandbox::None, &mut Permit::new(Some(Box::new(level))));
        assert_ne!(code, 0);
        assert_result_kept(&store, id, &job_service::stopped_airgapped());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Tracker #6828: the next runner settles the job while its test still runs, and the test passes.
    #[test]
    fn a_settled_job_stays_as_it_was_settled() {
        let root = std::env::temp_dir().join(format!("rsj-settled-{}", std::process::id()));
        let id = "20261231-0000-001";
        let store = queued_job(&root, id, r#""test":"exit 0""#);
        let (seen, log) = (store.clone(), store.job_dir(id).unwrap().join(OUTPUT_LOG));
        let level = move || {
            if std::fs::read_to_string(&log).is_ok_and(|text| text.contains("--- test:")) {
                seen.settle_orphans("2026-12-31T00:00:00Z");
            }
            Ok(false)
        };
        execute(&store, id, &Sandbox::None, &mut Permit::new(Some(Box::new(level))));
        let record = store.read(id).unwrap();
        assert_eq!(jobs::status_of(&record), "failed", "{record:?}");
        assert_eq!(record.get("finished").and_then(Value::as_str), Some("2026-12-31T00:00:00Z"), "{record:?}");
        let tree = store.job_dir(id).unwrap().join(TREE_DIR);
        assert!(record.get("note").and_then(Value::as_str).unwrap().contains(&path_str(&tree)), "{record:?}");
        assert!(std::fs::read_to_string(tree.join("result.txt")).is_ok_and(|text| text.contains("saved")), "{record:?}");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Tracker #6828: the next runner settles the job during its setup, before the worker notes that its
    /// command starts.
    #[test]
    fn a_job_settled_during_its_setup_starts_no_command() {
        let root = std::env::temp_dir().join(format!("rsj-settled-setup-{}", std::process::id()));
        let id = "20261231-0000-002";
        let store = queued_job(&root, id, r#""setup":"exit 0""#);
        let (seen, log) = (store.clone(), store.job_dir(id).unwrap().join(OUTPUT_LOG));
        let settled = std::sync::Arc::new(std::sync::Mutex::new(None));
        let first = std::sync::Arc::clone(&settled);
        let level = move || {
            if std::fs::read_to_string(&log).is_ok_and(|text| text.contains("--- setup:"))
                && !seen.settle_orphans("2026-12-31T00:00:00Z").is_empty()
            {
                *first.lock().unwrap() = seen.read(id);
            }
            Ok(false)
        };
        let code = execute(&store, id, &Sandbox::None, &mut Permit::new(Some(Box::new(level))));
        let settled = settled.lock().unwrap().take().expect("settled during the setup");
        assert_eq!(store.read(id).unwrap().to_json(), settled.to_json());
        assert_ne!(code, 0);
        assert!(!store.job_dir(id).unwrap().join(TREE_DIR).join("result.txt").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Tracker #6828: a cancel is in the record a moment before its stop file, and here the worker looks at
    /// the record in between, right before its command: the job still says that it was cancelled.
    #[test]
    fn a_job_cancelled_during_its_setup_says_that_it_was_cancelled() {
        let root = std::env::temp_dir().join(format!("rsj-cancelled-setup-{}", std::process::id()));
        let id = "20261231-0000-006";
        let store = queued_job(&root, id, r#""setup":"exit 0""#);
        let (seen, log) = (store.clone(), store.job_dir(id).unwrap().join(OUTPUT_LOG));
        let level = move || {
            if std::fs::read_to_string(&log).is_ok_and(|text| text.contains("--- setup:")) {
                seen.update(id, |r| r.set("status", Value::str("cancelled"))).unwrap();
            }
            Ok(false)
        };
        execute(&store, id, &Sandbox::None, &mut Permit::new(Some(Box::new(level))));
        let record = store.read(id).unwrap();
        assert_eq!(jobs::status_of(&record), "cancelled", "{record:?}");
        assert_eq!(record.get("note").and_then(Value::as_str), Some("the job was cancelled"), "{record:?}");
        assert!(!store.job_dir(id).unwrap().join(TREE_DIR).exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Tracker #6830: the changes could not be committed and the record cannot be read: the worktree is
    /// their only copy.
    #[test]
    fn an_unreadable_record_keeps_the_worktree() {
        let root = std::env::temp_dir().join(format!("rsj-unreadable-{}", std::process::id()));
        let id = "20261231-0000-003";
        let store = queued_job(&root, id, r#""setup":"git init -q sub","test":"exit 0""#);
        let dir = store.job_dir(id).unwrap();
        let (log, file) = (dir.join(OUTPUT_LOG), dir.join(jobs::RECORD_FILE));
        let level = move || {
            if std::fs::read_to_string(&log).is_ok_and(|text| text.contains("--- test:")) {
                std::fs::write(&file, "{").unwrap();
            }
            Ok(false)
        };
        execute(&store, id, &Sandbox::None, &mut Permit::new(Some(Box::new(level))));
        assert!(store.read(id).is_none());
        assert!(std::fs::read_to_string(dir.join(TREE_DIR).join("result.txt")).is_ok_and(|text| text.contains("saved")));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Tracker #6830: a limit that came before the end is on disk is in the first end that is recorded.
    #[test]
    fn a_stop_before_the_end_is_recorded_counts_at_once() {
        let root = std::env::temp_dir().join(format!("rsj-stop-first-{}", std::process::id()));
        let id = "20261231-0000-004";
        let store = queued_job(&root, id, r#""lane":"a""#);
        let mut record = store.update(id, |r| r.set("status", Value::str("running"))).unwrap().unwrap();
        std::fs::write(store.job_dir(id).unwrap().join(JOB_STOP_FILE), "the time limit\n").unwrap();
        let written = finish(&store, id, &mut record, 0, Instant::now()).unwrap().unwrap();
        assert_eq!(jobs::status_of(&written), "failed", "{written:?}");
        assert_eq!(written.get("stopped"), Some(&Value::Bool(true)));
        assert_eq!(written.get("note").and_then(Value::as_str), Some("the time limit"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prune_removes_only_expired_finished_jobs() {
        let root = std::env::temp_dir().join(format!("rsj-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(&root);
        let rec = |id: &str, status: &str, finished: Option<&str>| {
            let mut v = vec![("id".to_string(), Value::str(id)), ("status".to_string(), Value::str(status))];
            if let Some(f) = finished {
                v.push(("finished".to_string(), Value::str(f)));
            }
            Value::Object(v)
        };
        let old = "20261101-0000-001";
        let fresh = "20261101-0000-002";
        let live = "20261101-0000-003";
        store.write(&rec(old, "done", Some("2026-11-01T00:00:00Z"))).unwrap();
        store.write(&rec(fresh, "done", Some("2026-11-20T00:00:00Z"))).unwrap();
        store.write(&rec(live, "running", None)).unwrap();
        let now = jobs::parse_utc_timestamp("2026-11-21T00:00:00Z").unwrap();
        assert_eq!(prune(&store, now), [old]);
        assert!(!root.join(old).exists());
        assert!(root.join(fresh).exists() && root.join(live).exists());
        assert!(prune(&store, now).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
