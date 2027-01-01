//! The job drills against the real binaries, on Linux and on the Windows node:
//! - a job sent through a process that exits (the SSH session) is run by the detached supervisor, or
//!   on Windows refused by it: only the installed service runs jobs there (drills.rs, `registered`);
//! - a job runs in a worktree, its test runs, what it changed is committed on `job/<id>`;
//! - lanes: one job per lane, the next in a lane only after the first;
//! - the time limit and the memory cap: the stop file first (the job's process ends its command
//!   and records the reason), the kill of the whole job after the grace when it does not;
//! - `cancel` and `fetched` as on the Linux node.
//!
//! The job's commands are the fake `ragon` (ragon-job-standin); a job process that does not stop
//! is the same binary in place of `server job exec`.

// Not on macOS: the Mac node runs no jobs yet (`server run` refuses `--jobs-dir` there).
#![cfg(not(target_os = "macos"))]

use std::io::{self, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ragon_supervisor::beside::{Beside, Held, Manager, Opened, Query, Registration};
use ragon_supervisor::cli::AirgapReader;
use ragon_supervisor::job_exec::Sandbox;
use ragon_supervisor::job_runner::{self, ProcessSpawner, Runner};
use ragon_supervisor::job_service::{self, Work};
use ragon_supervisor::jobs::{self, Store};
use ragon_supervisor::json::{self, Value};

const SUPERVISOR: &str = env!("CARGO_BIN_EXE_ragon-supervisor");
const STANDIN: &str = env!("CARGO_BIN_EXE_ragon-job-standin");
const ENGINE: &str = env!("CARGO_BIN_EXE_ragon-standin-engine");

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-jobs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Drill", "-c", "user.email=drill@localhost", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A jobs folder with `repos/demo.git` holding one commit; returns (jobs dir, commit).
fn jobs_dir(name: &str) -> (PathBuf, String) {
    let root = temp(name);
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q"]);
    std::fs::write(work.join("README"), "demo\n").unwrap();
    git(&work, &["add", "README"]);
    git(&work, &["commit", "-q", "-m", "init"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let jobs = root.join("jobs");
    std::fs::create_dir_all(jobs.join("repos")).unwrap();
    git(&root, &["clone", "-q", "--bare", work.to_str().unwrap(), jobs.join("repos").join("demo.git").to_str().unwrap()]);
    (jobs, commit)
}

fn quote(path: &str) -> String {
    if cfg!(windows) { format!("\"{path}\"") } else { format!("'{path}'") }
}

static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn request(commit: &str, command: &[&str], extra: &[(&str, &str)]) -> Value {
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let mut request = Value::Object(vec![
        ("id".into(), Value::str(format!("20261125-2000-{:03x}", n + 0x100 * (std::process::id() % 15)))),
        ("repo".into(), Value::str("demo")),
        ("commit".into(), Value::str(commit)),
        ("command".into(), Value::Array(command.iter().map(|w| Value::str(*w)).collect())),
        ("memory".into(), Value::str("1G")),
    ]);
    for (key, value) in extra {
        request.set(key, Value::str(*value));
    }
    request
}

fn job_cmd(jobs: &Path, words: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(SUPERVISOR)
        .args(["server", "job"])
        .args(words)
        .arg("--jobs-dir")
        .arg(jobs)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(text) = stdin {
        child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    }
    child.wait_with_output().unwrap()
}

/// Submits through `server job submit` (a process that exits, like the SSH session); returns the id.
fn submit(jobs: &Path, request: &Value) -> String {
    let out = job_cmd(jobs, &["submit"], Some(&request.to_json()));
    assert!(out.status.success(), "submit: {}", String::from_utf8_lossy(&out.stderr));
    let record = json::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
    jobs::id_of(&record).to_string()
}

fn record(jobs: &Path, id: &str) -> Value {
    Store::new(jobs).read(id).unwrap()
}

fn text<'a>(record: &'a Value, key: &str) -> &'a str {
    record.get(key).and_then(Value::as_str).unwrap_or("")
}

fn wait_until(secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < until, "timed out after {secs} s waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn final_record(jobs: &Path, id: &str, secs: u64) -> Value {
    wait_until(secs, &format!("job {id} to finish"), || jobs::is_final(jobs::status_of(&record(jobs, id))));
    record(jobs, id)
}

/// Windows `git worktree add` and `remove` run under Defender/NTFS during parallel drills: give
/// `server job exec` enough grace to finish its own teardown before the runner hard-kills it.
const EXEC_GRACE: Duration = if cfg!(windows) { Duration::from_secs(15) } else { Duration::from_secs(5) };

fn exec_runner(jobs: &Path) -> Runner<ProcessSpawner> {
    let mut runner =
        Runner::new(Store::new(jobs), ProcessSpawner, job_runner::exec_prefix(PathBuf::from(SUPERVISOR)), Sandbox::None);
    runner.grace = EXEC_GRACE;
    runner.level = Some(Box::new(|| Ok(false)));
    runner.start();
    runner
}

/// Ticks until `done`, as the supervisor's thread does.
fn drive(runner: &mut Runner<ProcessSpawner>, secs: u64, what: &str, mut done: impl FnMut(&Runner<ProcessSpawner>) -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        runner.tick();
        if done(runner) {
            return;
        }
        assert!(Instant::now() < until, "timed out after {secs} s waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Tracker #1390: on Windows a supervisor that is not the installed service runs as the account that
/// holds the node's keys, so it runs no job, detached or in the foreground, and says why.
#[cfg(windows)]
#[test]
fn a_supervisor_outside_the_service_refuses_jobs() {
    for start in ["start", "run"] {
        let (jobs, commit) = jobs_dir(&format!("refused-{start}"));
        let root = jobs.parent().unwrap().to_path_buf();
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
        let name = format!("drill-refused-{}-{port}", std::process::id());
        let server = |word: &str| {
            let mut command = Command::new(SUPERVISOR);
            command.args(["server", word, "--name", &name, "--port", &port, "--state-dir"]).arg(root.join("state"));
            command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            command
        };
        let mut command = server(start);
        command.arg("--jobs-dir").arg(&jobs).args(["--", ENGINE, "--port", &port]);
        let mut supervisor = command.spawn().unwrap();
        let id = submit(&jobs, &request(&commit, &[STANDIN, "print", "it ran"], &[]));
        let rec = final_record(&jobs, &id, 60);
        let said = std::fs::read_to_string(jobs.join(&id).join("output.log")).unwrap_or_default();
        wait_until(30, "the supervisor's status", || root.join("state").join("status.txt").is_file());
        let stopped = server("stop").status().unwrap();
        supervisor.wait().unwrap();
        assert_eq!(text(&rec, "status"), "refused", "{start}: {}", rec.to_json());
        assert!(text(&rec, "note").contains(&format!("`ragon server install --name {name} -- <engine> [args...]`")), "{start}: {}", rec.to_json());
        assert!(!said.contains("it ran"), "{start}: {said}");
        assert!(stopped.success(), "{start}: stop");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(not(windows))]
#[test]
fn a_job_outlives_the_session_that_sent_it() {
    let (jobs, commit) = jobs_dir("detached");
    let state = jobs.parent().unwrap().join("state");
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let server = |words: &[&str], engine: bool| {
        let mut command = Command::new(SUPERVISOR);
        let name = format!("drill-jobs-{}-{port}", std::process::id());
        command.arg("server").args(words).args(["--name", &name]).arg("--state-dir").arg(&state).args(["--port", &port.to_string()]);
        if engine {
            command.arg("--jobs-dir").arg(&jobs).args(["--", ENGINE, "--port", &port.to_string()]);
        }
        command.output().unwrap()
    };
    let out = server(&["start", "--wait", "20"], true);
    assert!(out.status.success(), "start: {}", String::from_utf8_lossy(&out.stderr));
    // The sender is gone once submit returns; the supervisor runs the job.
    let id = submit(&jobs, &request(&commit, &[STANDIN, "sleep", "1500"], &[]));
    let rec = final_record(&jobs, &id, 60);
    assert_eq!(text(&rec, "status"), "done", "{}", rec.to_json());
    let out = server(&["stop"], false);
    assert!(out.status.success(), "stop: {}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// The job service as a real process: the runner of this node, whose hard end takes its jobs with it, as
/// its Job Object does on Windows.
struct RealWorker {
    jobs: PathBuf,
    registered: Mutex<Option<Registration>>,
    child: Arc<Mutex<Option<Child>>>,
}

struct RealService(Registration, Arc<Mutex<Option<Child>>>, PathBuf);

fn child_pid(child: &Mutex<Option<Child>>) -> Option<u32> {
    let mut child = child.lock().unwrap();
    let child = child.as_mut()?;
    child.try_wait().unwrap().is_none().then(|| child.id())
}

impl Opened for RealService {
    fn registration(&self) -> io::Result<Registration> {
        Ok(self.0.clone())
    }
    fn query(&self) -> io::Result<Query> {
        Ok(child_pid(&self.1).map_or(Query { state: "stopped", pid: 0 }, |pid| Query { state: "running", pid }))
    }
    fn stop(&self) -> io::Result<Option<Query>> {
        panic!("a service that is not this node's was sent a stop")
    }
    fn start(&self) -> io::Result<()> {
        let mut command = Command::new(SUPERVISOR);
        command.args(["server", "job", "runner", "--sandbox", "none", "--jobs-dir"]).arg(&self.2);
        *self.1.lock().unwrap() = Some(command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?);
        Ok(())
    }
}

/// The processes that `pid` started, and theirs. Windows ends them itself.
fn descendants(pid: u32) -> Vec<String> {
    if cfg!(windows) { return Vec::new() }
    let out = Command::new("ps").args(["-o", "pid=", "--ppid", &pid.to_string()]).output().unwrap();
    let mut all = Vec::new();
    for child in String::from_utf8_lossy(&out.stdout).split_whitespace() {
        all.push(child.to_string());
        all.extend(descendants(child.parse().unwrap()));
    }
    all
}

impl Manager for RealWorker {
    type Service = RealService;
    fn registration(&self, _: &str) -> io::Result<Option<Registration>> {
        self.registered.lock().unwrap().clone().map(Some).ok_or_else(|| io::ErrorKind::PermissionDenied.into())
    }
    fn process(&self, _: &str) -> io::Result<Option<u32>> {
        Ok(child_pid(&self.child))
    }
    fn created(&self, pid: u32) -> io::Result<u64> {
        Ok(u64::from(pid))
    }
    fn stop_worker(&self, pid: u32, created: u64) -> io::Result<()> {
        assert_eq!((Some(pid), created), (child_pid(&self.child), u64::from(pid)));
        let jobs = descendants(pid);
        let mut child = self.child.lock().unwrap().take().unwrap();
        child.kill()?;
        child.wait()?;
        if !jobs.is_empty() {
            Command::new("kill").arg("-9").args(jobs).status()?;
        }
        Ok(())
    }
    fn identified(&self, _: &str, _: Option<(u32, u64)>) {}
    fn start(&self, _: &str) -> io::Result<()> {
        unreachable!("the keeper starts the open service")
    }
    fn open(&self, service: &str) -> io::Result<Option<RealService>> {
        Ok(self.registration(service)?.map(|found| RealService(found, self.child.clone(), self.jobs.clone())))
    }
    fn make(&self, _: &Beside) -> io::Result<()> {
        unreachable!()
    }
    fn remove(&self, _: &str) -> io::Result<()> {
        unreachable!()
    }
    fn guard(&self, _: &str) -> io::Result<()> {
        unreachable!()
    }
}

/// Tracker #4391: the job service becomes another program's, or nobody can read whose it is, while a
/// job runs. The keeper ends the runner by its process, so the runner records nothing, and no other
/// runner comes to settle it.
#[test]
fn a_running_job_gets_an_end_when_its_runner_is_ended_by_its_process() {
    for (case, unreadable) in [("foreign", false), ("unreadable", true)] {
        let (jobs, commit) = jobs_dir(&format!("ended-{case}"));
        let program = std::env::temp_dir().join("ragon-node").join("ragon.exe");
        let own = job_service::name("ragon-node");
        let account = format!(r"NT SERVICE\{own}");
        let line = job_service::command_line(Work::Jobs, "ragon-node", &program, &jobs);
        let worker = RealWorker { jobs: jobs.clone(), registered: Mutex::new(Some(Registration { line, account: account.clone() })), child: Arc::default() };
        let id = submit(&jobs, &request(&commit, &[STANDIN, "sleep", "300000"], &[]));
        let mut held = Held::new(Work::Jobs, "ragon-node", program.display().to_string(), "ragon-rescue".into());
        let off: AirgapReader = Arc::new(|| false);
        let (stop, lines) = (AtomicBool::new(false), std::cell::RefCell::new(Vec::new()));
        job_service::hold_with(&worker, &mut held, &own, &Store::new(&jobs), Some(&off), &stop, &|line| {
            lines.borrow_mut().push(line.to_string());
            if lines.borrow().len() > 1 {
                return stop.store(true, Ordering::SeqCst);
            }
            // The runner that the keeper started has the job.
            wait_until(60, "the job to run", || jobs::status_of(&record(&jobs, &id)) == "running");
            *worker.registered.lock().unwrap() = (!unreadable).then(|| Registration { line: r"C:\other\svc.exe".into(), account: account.clone() });
        });
        assert_eq!(child_pid(&worker.child), None, "{case}: the runner goes on: {lines:?}");
        let rec = record(&jobs, &id);
        assert_eq!(text(&rec, "status"), "failed", "{case}: {} {lines:?}", rec.to_json());
        assert!(text(&rec, "note").contains("stopped without a result") && !text(&rec, "finished").is_empty(), "{}", rec.to_json());
        let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
    }
}

#[test]
fn a_job_commits_its_changes_and_lanes_queue() {
    let (jobs, commit) = jobs_dir("lanes");
    let test = format!("{} print tested", quote(STANDIN));
    let a1 = submit(&jobs, &request(&commit, &[STANDIN, "write", "out.txt", "hello"], &[("lane", "a"), ("test", &test)]));
    let a2 = submit(&jobs, &request(&commit, &[STANDIN, "exit", "3"], &[("lane", "a")]));
    let b1 = submit(&jobs, &request(&commit, &[STANDIN, "sleep", "300"], &[("lane", "b")]));
    let mut runner = exec_runner(&jobs);
    runner.tick();
    let mut active = runner.active_ids();
    active.sort();
    let mut first = vec![a1.clone(), b1.clone()];
    first.sort();
    assert_eq!(active, first, "one job per lane");
    assert_eq!(jobs::status_of(&record(&jobs, &a2)), "queued");
    drive(&mut runner, 120, "every job", |r| {
        r.active_ids().is_empty() && Store::new(&jobs).records().iter().all(|r| jobs::is_final(jobs::status_of(r)))
    });
    let r1 = record(&jobs, &a1);
    assert_eq!(text(&r1, "status"), "done", "{}", r1.to_json());
    assert_eq!(text(&r1, "branch"), format!("job/{a1}"));
    assert_eq!(r1.get("test_exit_code").and_then(Value::as_u64), Some(0));
    let repo = jobs.join("repos").join("demo.git");
    let shown = git(&repo, &["show", &format!("job/{a1}:out.txt")]);
    assert_eq!(shown, "hello");
    let log = git(&repo, &["log", "-1", "--format=%an <%ae>|%s", &format!("job/{a1}")]);
    assert!(log.starts_with("Ragon Job <ragon-job@localhost>|job: "), "{log}");
    assert!(!jobs.join(&a1).join("tree").exists(), "the worktree was left behind");
    let r2 = record(&jobs, &a2);
    assert_eq!(text(&r2, "status"), "failed");
    assert_eq!(r2.get("exit_code").and_then(Value::as_u64), Some(3));
    assert!(text(&r2, "started") >= text(&r1, "finished"), "a2 started before a1 finished");
    let out = job_cmd(&jobs, &["logs", &a1, "--follow"], None);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("tested"));
    let out = job_cmd(&jobs, &["logs", &a2, "--follow"], None);
    assert_eq!(out.status.code(), Some(3));
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

#[test]
fn the_time_limit_stops_the_job_then_kills_what_does_not_stop() {
    let (jobs, commit) = jobs_dir("time");
    // The job's process ends its command on the stop file and records the limit itself.
    let soft = submit(&jobs, &request(&commit, &[STANDIN, "sleep", "600000"], &[("time", "2s"), ("lane", "soft")]));
    let mut runner = exec_runner(&jobs);
    let started = Instant::now();
    drive(&mut runner, 60, "the soft stop", |r| r.active_ids().is_empty());
    let took = started.elapsed();
    let rec = record(&jobs, &soft);
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert_eq!(text(&rec, "stop_reason"), "time limit");
    assert!(text(&rec, "note").contains("time limit (2s)"), "{}", rec.to_json());
    let kept = jobs.join(&soft).join("tree");
    assert!(kept.is_dir() && text(&rec, "note").contains(kept.to_str().unwrap()), "{}", rec.to_json());
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(2) + EXEC_GRACE, "stopped after {took:?}");

    // A job process that ignores the stop file is killed whole after the grace.
    let hung = submit(&jobs, &request(&commit, &["hung"], &[("time", "1s"), ("lane", "hard")]));
    let mut runner = Runner::new(Store::new(&jobs), ProcessSpawner, vec![STANDIN.into(), "hang".into()], Sandbox::None);
    runner.level = Some(Box::new(|| Ok(false)));
    runner.grace = Duration::from_secs(2);
    let started = Instant::now();
    drive(&mut runner, 60, "the kill", |r| r.active_ids().is_empty());
    let took = started.elapsed();
    let rec = record(&jobs, &hung);
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert_eq!(text(&rec, "stop_reason"), "time limit");
    assert_eq!(rec.get("stopped"), Some(&Value::Bool(true)));
    assert!(took >= Duration::from_secs(3) && took < Duration::from_secs(3) + EXEC_GRACE, "killed after {took:?}");

    // A shell step whose program runs under the shell (`cmd.exe` on Windows, as in production
    // where it also runs under `ragon sandbox`): the stop ends the program too, and the job's
    // process records the limit itself, before the runner's grace, with the tree removed.
    let setup = format!("{q} hang && {q} print after", q = quote(STANDIN));
    let nested =
        submit(&jobs, &request(&commit, &[STANDIN, "print", "unreached"], &[("time", "2s"), ("lane", "shell"), ("setup", &setup)]));
    let mut runner = exec_runner(&jobs);
    let started = Instant::now();
    drive(&mut runner, 60, "the shell step's stop", |r| r.active_ids().is_empty());
    let took = started.elapsed();
    let rec = record(&jobs, &nested);
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert_eq!(text(&rec, "stop_reason"), "time limit");
    assert!(text(&rec, "note").contains("time limit (2s)"), "{}", rec.to_json());
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(2) + EXEC_GRACE, "stopped after {took:?}");
    assert!(!jobs.join(&nested).join("tree").exists(), "the worktree was left behind");
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// The job's process is killed while the test runs, after the command wrote its result.
#[test]
fn a_service_stop_keeps_what_the_command_wrote() {
    let (jobs, commit) = jobs_dir("service-stop");
    let test = format!("{} sleep 600000", quote(STANDIN));
    let id = submit(&jobs, &request(&commit, &[STANDIN, "write", "out.txt", "hello"], &[("test", &test)]));
    let mut runner = exec_runner(&jobs);
    let log = jobs.join(&id).join("output.log");
    drive(&mut runner, 60, "the test to start", |_| std::fs::read_to_string(&log).is_ok_and(|text| text.contains("--- test:")));
    // While it runs, nothing is reported as lost.
    let listed = ragon_supervisor::job_cli::list_entry(&record(&jobs, &id));
    assert_ne!(listed.get("result_unsaved"), Some(&Value::Bool(true)));
    runner.shutdown();
    let rec = record(&jobs, &id);
    let tree = jobs.join(&id).join("tree");
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert_eq!(std::fs::read_to_string(tree.join("out.txt")).ok().as_deref().map(str::trim), Some("hello"), "{}", rec.to_json());
    let note = text(&rec, "note");
    assert!(note.contains("the node's service stopped") && note.contains(tree.to_str().unwrap()), "{note}");
    assert_eq!(job_cmd(&jobs, &["fetched", &id], None).status.code(), Some(1));
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

#[test]
fn the_memory_cap_stops_the_job_then_kills_what_does_not_stop() {
    let (jobs, commit) = jobs_dir("memory");
    let soft = submit(&jobs, &request(&commit, &[STANDIN, "alloc", "1024"], &[("memory", "256M"), ("lane", "soft")]));
    let mut runner = exec_runner(&jobs);
    drive(&mut runner, 120, "the soft stop", |r| r.active_ids().is_empty());
    let rec = record(&jobs, &soft);
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert_eq!(text(&rec, "stop_reason"), "memory cap");
    assert!(text(&rec, "note").contains("memory cap (256M)"), "{}", rec.to_json());
    let peak = rec.get("peak_memory_bytes").and_then(Value::as_u64).unwrap_or(0);
    assert!(peak >= 200 << 20, "peak {peak}");
    if cfg!(windows) {
        // The Job Object refuses the allocations past the cap. Its peak can still pass the cap by
        // a few MiB (260.2 MiB at 256M on the drill box, two processes in nested jobs), never by
        // another 16 MiB chunk of the stand-in's.
        assert!(peak < (256 + 16) << 20, "peak {peak} over the cap");
    }

    let hung = submit(&jobs, &request(&commit, &["hog"], &[("memory", "128M"), ("lane", "hard")]));
    let mut runner =
        Runner::new(Store::new(&jobs), ProcessSpawner, vec![STANDIN.into(), "alloc".into(), "1024".into()], Sandbox::None);
    runner.level = Some(Box::new(|| Ok(false)));
    runner.grace = Duration::from_secs(2);
    drive(&mut runner, 120, "the kill", |r| r.active_ids().is_empty());
    let rec = record(&jobs, &hung);
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert_eq!(text(&rec, "stop_reason"), "memory cap");
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

#[test]
fn cancelled_and_fetched_behave_as_on_linux() {
    let (jobs, commit) = jobs_dir("cancel");
    let id = submit(&jobs, &request(&commit, &[STANDIN, "sleep", "600000"], &[]));
    let mut runner = exec_runner(&jobs);
    drive(&mut runner, 30, "the job to run", |_| jobs::status_of(&record(&jobs, &id)) == "running");
    // Not finished: no fetch yet.
    assert_eq!(job_cmd(&jobs, &["fetched", &id], None).status.code(), Some(1));
    let out = job_cmd(&jobs, &["cancel", &id], None);
    assert!(out.status.success(), "cancel: {}", String::from_utf8_lossy(&out.stderr));
    drive(&mut runner, 30, "the cancel", |r| r.active_ids().is_empty());
    let rec = record(&jobs, &id);
    assert_eq!(text(&rec, "status"), "cancelled", "{}", rec.to_json());
    assert_eq!(text(&rec, "note"), "the job was cancelled");
    assert!(rec.get("branch").is_none_or(Value::is_null));
    assert!(!jobs.join(&id).join("tree").exists());
    // A second cancel finds it finished.
    assert_eq!(job_cmd(&jobs, &["cancel", &id], None).status.code(), Some(1));
    assert!(job_cmd(&jobs, &["fetched", &id], None).status.success());
    let fetched = text(&record(&jobs, &id), "fetched").to_string();
    assert!(!fetched.is_empty());
    std::thread::sleep(Duration::from_millis(1100));
    assert!(job_cmd(&jobs, &["fetched", &id], None).status.success());
    assert_eq!(text(&record(&jobs, &id), "fetched"), fetched, "the first fetch wins");
    let out = job_cmd(&jobs, &["list"], None);
    let listed = json::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert_eq!(listed.as_array().map(Vec::len), Some(1));
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// URL-safe base64 with padding, as the sender's `base64.urlsafe_b64encode`.
fn base64_url(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= chunk.len() { DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[test]
fn the_senders_operations_reach_the_same_jobs() {
    let (jobs, commit) = jobs_dir("wire");
    let stop = std::sync::atomic::AtomicBool::new(false);
    let store = Store::new(&jobs);
    let request = request(&commit, &[STANDIN, "print", "over the wire"], &[]);
    let id = jobs::id_of(&request).to_string();
    let encoded = base64_url(request.to_json().as_bytes());
    std::thread::scope(|scope| {
        // The supervisor's runner thread (job_cli::spawn_runner_thread, with this binary's `exec`).
        let runner = scope.spawn(|| exec_runner(&jobs).run(&stop));
        // job-submit queues the job, follows its output and exits with its code.
        let code = ragon_supervisor::job_cli::serve(&store, "job-submit", std::slice::from_ref(&encoded));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        runner.join().unwrap();
        assert_eq!(code, Some(0));
    });
    assert_eq!(text(&record(&jobs, &id), "status"), "done");
    let serve = |op: &str, args: &[&str]| {
        ragon_supervisor::job_cli::serve(&store, op, &args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    };
    assert_eq!(serve("job-submit", &[&encoded]), Some(2), "the same id twice");
    assert_eq!(serve("job-list", &[]), Some(0));
    assert_eq!(serve("job-logs", &[&id, "3"]), Some(0));
    assert_eq!(serve("job-cancel", &[&id]), Some(1), "already finished");
    assert_eq!(serve("job-out", &[&id]), Some(1));
    assert_eq!(serve("job-fetched", &[&id]), Some(0));
    assert!(!text(&record(&jobs, &id), "fetched").is_empty());
    assert_eq!(serve("job-logs", &[&id, "x"]), None);
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// `git` against the drill binary as the forced command runs it: the `ext::` transport starts
/// `ragon-supervisor <service> <path>` with the pack on its stdin and stdout, as sshd does with
/// `ragon server <service> <path>` on the node. The jobs folder is the default one, under
/// `CODEX_HOME` (Linux) or `ProgramData` (Windows), both set to `root`.
fn git_through_node(root: &Path, work: &Path, args: &[&str], path: &str) -> Output {
    let program = SUPERVISOR.replace('%', "%%").replace(' ', "% ");
    let remote = format!("ext::{program} %S {path}");
    Command::new("git")
        .args(["-c", "protocol.ext.allow=always"])
        .args(args.iter().map(|a| if *a == "REMOTE" { remote.as_str() } else { a }))
        .current_dir(work)
        .env("CODEX_HOME", root)
        .env("ProgramData", root)
        .output()
        .unwrap()
}

#[test]
fn a_push_creates_the_job_repository_and_a_fetch_reads_it_back() {
    let root = temp("git-service");
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q"]);
    std::fs::write(work.join("README"), "demo\n").unwrap();
    git(&work, &["add", "README"]);
    git(&work, &["commit", "-q", "-m", "init"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let jobs = if cfg!(windows) { root.join("Ragon").join("jobs") } else { root.join("jobs") };
    let repo = Store::new(&jobs).repo_path("demo-1a2b").unwrap();

    let fetched = git_through_node(&root, &work, &["fetch", "-q", "REMOTE", "refs/jobs/x"], "jobs/demo-1a2b.git");
    assert!(!fetched.status.success(), "a fetch does not create the repository");
    assert!(!repo.exists());

    let pushed = git_through_node(&root, &work, &["push", "-q", "REMOTE", &format!("{commit}:refs/jobs/x")], "/jobs/demo-1a2b.git");
    assert!(pushed.status.success(), "push: {}", String::from_utf8_lossy(&pushed.stderr));
    assert_eq!(git(&root, &["--git-dir", repo.to_str().unwrap(), "rev-parse", "refs/jobs/x"]), commit);

    git(&root, &["--git-dir", repo.to_str().unwrap(), "update-ref", "refs/heads/job/x", &commit]);
    let fetched = git_through_node(&root, &work, &["fetch", "-q", "REMOTE", "refs/heads/job/x:refs/heads/job/x"], "jobs/demo-1a2b.git");
    assert!(fetched.status.success(), "fetch: {}", String::from_utf8_lossy(&fetched.stderr));
    assert_eq!(git(&work, &["rev-parse", "job/x"]), commit);

    for path in ["jobs/../x.git", "x.git", "jobs/a/b.git", "jobs/-x.git", "jobs/demo"] {
        let refused = git_through_node(&root, &work, &["push", "-q", "REMOTE", &format!("{commit}:refs/jobs/y")], path);
        assert!(!refused.status.success(), "{path} is refused");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("only a job repository"), "{path}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_git_job_without_the_command_line_tools_is_refused_with_the_command_to_run() {
    let (jobs, commit) = jobs_dir("xcode");
    let req = request(&commit, &[STANDIN, "print", "unreached"], &[]);
    let id = jobs::id_of(&req).to_string();
    // STANDIN exits 2 on `-p`, standing in for an `xcode-select -p` with no developer folder.
    let out = job_cmd(&jobs, &["submit", "--xcode-select", STANDIN], Some(&req.to_json()));
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("xcode-select --install"), "{stderr}");
    assert!(!jobs.join(&id).exists());
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

#[cfg(unix)]
fn alive(pid: i32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: signal 0 checks process existence without sending a signal.
    unsafe { kill(pid, 0) == 0 }
}

#[cfg(unix)]
#[test]
fn a_job_that_ignores_sigterm_gets_sigkill_after_the_grace() {
    let (jobs, commit) = jobs_dir("stubborn");
    let id = submit(&jobs, &request(&commit, &[STANDIN, "stubborn", "60000"], &[("time", "1s")]));
    let mut runner = exec_runner(&jobs);
    let started = Instant::now();
    drive(&mut runner, 30, "SIGTERM then SIGKILL", |r| r.active_ids().is_empty());
    let took = started.elapsed();
    let rec = record(&jobs, &id);
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert_eq!(text(&rec, "stop_reason"), "time limit");
    // 1 s limit + 3 s SIGTERM grace in job_exec::end before SIGKILL.
    assert!(took >= Duration::from_secs(4) && took < Duration::from_secs(12), "took {took:?}");
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

#[cfg(unix)]
#[test]
fn cancel_stops_the_whole_group_and_stays_cancelled() {
    let (jobs, commit) = jobs_dir("group");
    let id = submit(&jobs, &request(&commit, &[STANDIN, "spawn", "60000"], &[]));
    let mut runner = exec_runner(&jobs);
    let mut child_pid: i32 = 0;
    drive(&mut runner, 20, "the grandchild", |_| {
        let log = std::fs::read_to_string(jobs.join(&id).join("output.log")).unwrap_or_default();
        child_pid = log.lines().find_map(|l| l.strip_prefix("child ")?.trim().parse().ok()).unwrap_or(0);
        child_pid > 0
    });
    assert!(job_cmd(&jobs, &["cancel", &id], None).status.success());
    drive(&mut runner, 20, "the cancel", |r| r.active_ids().is_empty());
    assert_eq!(text(&record(&jobs, &id), "status"), "cancelled");
    wait_until(5, "the grandchild to exit", || !alive(child_pid));
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// Tracker #3657: the answer changes at one step of a job's start, or while it runs, and everything
/// else stands still meanwhile. Whatever the step, the job is refused or stopped.
#[test]
fn a_job_that_starts_beside_the_switch_is_refused_or_stopped() {
    use ragon_supervisor::job_runner::{InProcessSpawner, RunningJob, Spawner};
    use ragon_supervisor::job_service::{NodeLevel, Permit};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    type Said = Result<bool, String>;
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Step {
        Never,
        BeforeTheQuestion,
        BeforeTheClaim,
        BeforeTheProcess,
        AfterItsQuestion,
        BesideTheCommand,
        WhileItRuns,
    }
    struct Hooked<F: Fn() + Send>(InProcessSpawner, F);
    impl<F: Fn() + Send> Spawner for Hooked<F> {
        fn spawn(&self, argv: &[String], memory: u64, log: &Path) -> std::io::Result<Box<dyn RunningJob>> {
            (self.1)();
            self.0.spawn(argv, memory, log)
        }
    }

    let (on, silent): (Said, Said) = (Ok(true), Err("no answer".into()));
    let steps =
        [Step::BeforeTheQuestion, Step::BeforeTheClaim, Step::BeforeTheProcess, Step::AfterItsQuestion, Step::BesideTheCommand, Step::WhileItRuns];
    let mut cases = vec![(Step::Never, &on, false), (Step::WhileItRuns, &on, true)];
    cases.extend(steps.iter().flat_map(|step| [(*step, &on, false), (*step, &silent, false)]));
    // Every row is run, in a folder of its own that no other row's job keeps busy, so that a failure
    // names all the steps it is about.
    let mut failed = Vec::new();
    for (row, (step, then, can_cut)) in cases.into_iter().enumerate() {
        let what = format!("{step:?}, then {then:?}, can cut {can_cut}");
        let test = std::panic::AssertUnwindSafe(|| {
            let (jobs, commit) = jobs_dir(&format!("beside-{row}"));
            let store = Store::new(&jobs);
            let level: Arc<Mutex<Said>> = Arc::new(Mutex::new(Ok(false)));
            let change = {
                let (level, then) = (level.clone(), then.clone());
                move || *level.lock().unwrap() = then.clone()
            };
            // Each question gets its answer, and only then does the level change.
            let asked = |at: Option<u32>| -> NodeLevel {
                let (level, change, count) = (level.clone(), change.clone(), AtomicU32::new(0));
                Box::new(move || {
                    let said = level.lock().unwrap().clone();
                    if at == Some(count.fetch_add(1, Ordering::SeqCst)) {
                        change();
                    }
                    said
                })
            };
            let of_the_process = Mutex::new(Some(asked(match step {
                Step::AfterItsQuestion => Some(0),
                Step::BesideTheCommand => Some(1),
                _ => None,
            })));
            let permit = move || {
                let mut permit = Permit::new(of_the_process.lock().unwrap().take());
                permit.can_cut = can_cut;
                permit.wait = Duration::ZERO;
                permit
            };
            let process = InProcessSpawner { store: store.clone(), sandbox: Sandbox::None, permit: Arc::new(permit) };
            let at_spawn = change.clone();
            let spawner = Hooked(process, move || {
                if step == Step::BeforeTheProcess {
                    at_spawn();
                }
            });
            let mut runner = Runner::new(store.clone(), spawner, vec!["x".into()], Sandbox::None);
            runner.level = Some(asked((step == Step::BeforeTheClaim).then_some(0)));
            runner.level_wait = Duration::ZERO;

            let command: &[&str] = if step == Step::Never { &[STANDIN, "print", "ran"] } else { &[STANDIN, "spawn", "60000"] };
            let id = submit(&jobs, &request(&commit, command, &[("airgapped", "off")]));
            let said = || std::fs::read_to_string(jobs.join(&id).join("output.log")).unwrap_or_default();
            if step == Step::BeforeTheQuestion {
                change();
            }
            let until = Instant::now() + Duration::from_secs(20);
            while !jobs::is_final(jobs::status_of(&record(&jobs, &id))) {
                assert!(Instant::now() < until, "{what}: still {}", record(&jobs, &id).to_json());
                runner.tick();
                if step == Step::WhileItRuns && said().contains("child ") {
                    change();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            while !runner.active_ids().is_empty() {
                runner.tick();
                std::thread::sleep(Duration::from_millis(20));
            }
            let ended = record(&jobs, &id);
            let started = !matches!(step, Step::BeforeTheQuestion | Step::BeforeTheClaim | Step::BeforeTheProcess);
            let wanted = match step {
                Step::Never => "done",
                _ if started => "failed",
                _ => "refused",
            };
            assert_eq!(text(&ended, "status"), wanted, "{what}: {}", ended.to_json());
            if step == Step::Never {
                assert!(said().contains("ran"), "{what}");
                return;
            }
            assert!(text(&ended, "note").contains("air-gapped"), "{what}: {}", ended.to_json());
            if !matches!(step, Step::BesideTheCommand | Step::WhileItRuns) {
                assert!(!said().contains("child "), "{what}: its command was started");
            }
            #[cfg(target_os = "linux")]
            if let Some(pid) = said().lines().find_map(|line| line.strip_prefix("child ")?.trim().parse().ok()) {
                wait_until(5, "what the command started to end", || !alive(pid));
            }
            let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
        });
        let held = std::panic::catch_unwind(test).is_ok();
        println!("row {what}: {}", if held { "as meant" } else { "FAILED" });
        if !held {
            failed.push(what);
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[cfg(unix)]
#[test]
fn the_job_socket_serves_the_supervisor() {
    use ragon_supervisor::job_socket;
    // Short path under /tmp so sun_path fits on macOS (104 bytes).
    let root = PathBuf::from("/tmp").join(format!("rsj-sk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let work = root.join("w");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q"]);
    std::fs::write(work.join("README"), "socket\n").unwrap();
    git(&work, &["add", "README"]);
    git(&work, &["commit", "-q", "-m", "init"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let jobs = root.join("j");
    std::fs::create_dir_all(jobs.join("repos")).unwrap();
    git(&root, &["clone", "-q", "--bare", work.to_str().unwrap(), jobs.join("repos/demo.git").to_str().unwrap()]);
    let sock = jobs.join(job_socket::SOCKET_NAME);

    let mut child = Command::new(SUPERVISOR)
        .args(["server", "job", "runner", "--jobs-dir"])
        .arg(&jobs)
        .arg("--socket")
        .arg(&sock)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    wait_until(10, "the job socket", || sock.exists());

    let req = request(&commit, &[STANDIN, "print", "via socket"], &[]);
    let id = jobs::id_of(&req).to_string();
    let encoded = base64_url(req.to_json().as_bytes());
    let submitted = job_socket::parse_json_answer(&job_socket::request(&sock, &format!("submit off {encoded}")).unwrap()).unwrap();
    assert_eq!(jobs::id_of(&submitted), id);

    wait_until(20, "socket job to finish", || {
        let ans = job_socket::request(&sock, &format!("status {id}")).unwrap();
        let rec = job_socket::parse_json_answer(&ans).unwrap();
        jobs::is_final(jobs::status_of(&rec))
    });
    let logs_ans = job_socket::request(&sock, &format!("logs {id} 0")).unwrap();
    let logs = String::from_utf8_lossy(job_socket::parse_logs_answer(&logs_ans).unwrap());
    assert!(logs.contains("via socket"), "{logs}");
    let listed = job_socket::parse_lines_answer(&job_socket::request(&sock, "list").unwrap()).unwrap();
    assert_eq!(listed.len(), 1);
    job_socket::parse_unit_answer(&job_socket::request(&sock, &format!("fetched {id}")).unwrap()).unwrap();

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "macos")]
#[test]
fn the_runner_sandboxes_the_job() {
    use std::os::unix::fs::PermissionsExt;
    // Outside /Users: the Seatbelt profile hides every home.
    let root = PathBuf::from("/private/tmp").join(format!("rsj-sb-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q"]);
    std::fs::write(work.join("README"), "demo\n").unwrap();
    git(&work, &["add", "README"]);
    git(&work, &["commit", "-q", "-m", "init"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let jobs = root.join("jobs");
    std::fs::create_dir_all(jobs.join("repos")).unwrap();
    git(&root, &["clone", "-q", "--bare", work.to_str().unwrap(), jobs.join("repos/demo.git").to_str().unwrap()]);
    let standin = root.join("standin");
    std::fs::copy(STANDIN, &standin).unwrap();
    std::fs::set_permissions(&standin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let standin_str = standin.to_str().unwrap();

    let mut runner = Runner::new(
        Store::new(&jobs),
        ProcessSpawner,
        job_runner::exec_prefix(PathBuf::from(SUPERVISOR)),
        Sandbox::Seatbelt,
    );
    runner.start();
    let home = std::env::var("HOME").unwrap();
    let denied_id = submit(&jobs, &request(&commit, &[standin_str, "list", &home], &[]));
    drive(&mut runner, 20, "sandboxed home denial", |r| r.active_ids().is_empty());
    let rec = record(&jobs, &denied_id);
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert_eq!(text(&rec, "sandbox"), "seatbelt");
    let log = std::fs::read_to_string(jobs.join(&denied_id).join("output.log")).unwrap_or_default();
    assert!(log.contains("denied: list"), "{log}");
    let profile = std::fs::read_to_string(jobs.join(&denied_id).join("sandbox.sb")).unwrap();
    assert!(profile.contains("(deny default)"));

    let ok_id = submit(&jobs, &request(&commit, &[standin_str, "write", "inside.txt", "sandboxed"], &[]));
    drive(&mut runner, 20, "sandboxed write and commit", |r| r.active_ids().is_empty());
    assert_eq!(text(&record(&jobs, &ok_id), "status"), "done");
    assert_eq!(git(&jobs.join("repos/demo.git"), &["show", &format!("job/{ok_id}:inside.txt")]), "sandboxed");
    let _ = std::fs::remove_dir_all(&root);
}


/// `server job runner` as a process of its own, killed when the test ends.
#[cfg(unix)]
struct RunnerProcess(Child);

#[cfg(unix)]
impl RunnerProcess {
    fn start(jobs: &Path, path: &std::ffi::OsStr) -> Self {
        let mut command = Command::new(SUPERVISOR);
        command.args(["server", "job", "runner", "--sandbox", "none", "--jobs-dir"]).arg(jobs).env("PATH", path);
        RunnerProcess(command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap())
    }
}

#[cfg(unix)]
impl Drop for RunnerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Tracker #6830: the job's process dies while it removes the worktree of a result that is committed.
/// `git worktree remove` itself kills it here, once.
#[cfg(unix)]
#[test]
fn a_job_killed_while_its_worktree_is_removed_keeps_its_committed_result() {
    use std::os::unix::fs::PermissionsExt;
    let (jobs, commit) = jobs_dir("killed-removal");
    let root = jobs.parent().unwrap().to_path_buf();
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path).map(|dir| dir.join("git")).find(|file| file.is_file()).unwrap();
    let (bin, killed) = (root.join("bin"), root.join("killed"));
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *' worktree remove '*) mkdir '{}' 2>/dev/null && kill -9 $PPID && exit 1 ;; esac\nexec '{}' \"$@\"\n",
        killed.display(),
        real.display()
    );
    std::fs::write(bin.join("git"), script).unwrap();
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();

    let id = submit(&jobs, &request(&commit, &[STANDIN, "write", "out.txt", "hello"], &[]));
    let runner = RunnerProcess::start(&jobs, &path);
    wait_until(60, "the kill", || killed.is_dir());
    let rec = final_record(&jobs, &id, 60);
    assert_eq!(text(&rec, "status"), "done", "{}", rec.to_json());
    assert_eq!(text(&rec, "branch"), format!("job/{id}"));
    assert!(!jobs::result_unsaved(&rec), "{}", rec.to_json());
    wait_until(30, "the runner to remove the worktree", || !jobs.join(&id).join("tree").exists());
    drop(runner);
    assert_eq!(record(&jobs, &id).to_json(), rec.to_json());
    assert_eq!(git(&jobs.join("repos").join("demo.git"), &["show", &format!("job/{id}:out.txt")]), "hello");
    assert!(job_cmd(&jobs, &["fetched", &id], None).status.success());
    let _ = std::fs::remove_dir_all(&root);
}

/// Tracker #6828: a runner that is killed leaves its job's process in a process group of its own.
#[cfg(unix)]
#[test]
fn a_job_ends_with_its_killed_runner_and_stays_as_the_next_runner_settled_it() {
    let (jobs, commit) = jobs_dir("orphan");
    let id = submit(&jobs, &request(&commit, &[STANDIN, "spawn", "300000"], &[]));
    let first = RunnerProcess::start(&jobs, &std::env::var_os("PATH").unwrap());
    let log = jobs.join(&id).join("output.log");
    wait_until(60, "the command's child", || std::fs::read_to_string(&log).is_ok_and(|text| text.contains("child ")));
    let left: Vec<i32> = descendants(first.0.id()).iter().map(|pid| pid.parse().unwrap()).collect();
    assert!(left.len() >= 3, "the job's process, its command and the child: {left:?}");
    drop(first);
    let next = exec_runner(&jobs);
    let settled = record(&jobs, &id);
    let until = Instant::now() + Duration::from_secs(15);
    while left.iter().any(|pid| alive(*pid)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    let running: Vec<String> = left.iter().filter(|pid| alive(**pid)).map(i32::to_string).collect();
    if !running.is_empty() {
        let _ = Command::new("kill").arg("-9").args(&running).status();
    }
    assert!(running.is_empty(), "still running without a runner: {running:?} of {left:?}");
    drop(next);
    assert_eq!(text(&settled, "status"), "failed", "{}", settled.to_json());
    assert_eq!(record(&jobs, &id).to_json(), settled.to_json());
    assert!(jobs.join(&id).join("tree").is_dir(), "{}", settled.to_json());
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// Tracker #6827: the shell that leads the step ends at once on SIGTERM; the programs under it still
/// have the grace, also one in a session of its own, and what ignores the signal is killed after it.
#[cfg(target_os = "linux")]
#[test]
fn a_stopped_step_gives_the_programs_under_its_shell_the_grace() {
    let (jobs, commit) = jobs_dir("grace");
    let slow = |file: &str| format!("trap \"sleep 1; echo flushed > {file}; exit 0\" TERM; echo ready; while :; do sleep 0.1; done");
    let line = format!(
        "sh -c '{}' & setsid sh -c '{}' & setsid {} stubborn 300000 & echo stubborn $!; wait",
        slow("group.txt"),
        slow("session.txt"),
        STANDIN
    );
    let id = submit(&jobs, &request(&commit, &["/bin/sh", "-c", &line], &[]));
    let mut runner = exec_runner(&jobs);
    let said = || std::fs::read_to_string(jobs.join(&id).join("output.log")).unwrap_or_default();
    drive(&mut runner, 60, "the programs to be ready", |_| said().lines().filter(|line| *line == "ready").count() == 2);
    let stubborn: i32 = said().lines().find_map(|line| line.strip_prefix("stubborn ")?.trim().parse().ok()).unwrap();
    std::fs::write(jobs.join(&id).join("stop"), "stopped by the test\n").unwrap();
    drive(&mut runner, 30, "the stop", |r| r.active_ids().is_empty());
    let outlived = alive(stubborn);
    if outlived {
        let _ = Command::new("kill").arg("-9").arg(stubborn.to_string()).status();
    }
    let rec = record(&jobs, &id);
    let flushed = |file: &str| std::fs::read_to_string(jobs.join(&id).join("tree").join(file)).unwrap_or_default();
    assert_eq!((flushed("group.txt").as_str(), flushed("session.txt").as_str()), ("flushed\n", "flushed\n"), "{}", rec.to_json());
    assert!(!outlived, "the program that ignores SIGTERM still runs");
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// Tracker #6828: the job sees for itself that its runner is gone, so a full disk, or here a folder in
/// the stop file's place, does not keep it running.
#[cfg(unix)]
#[test]
fn a_job_ends_with_its_killed_runner_when_no_stop_file_can_be_written() {
    let (jobs, commit) = jobs_dir("orphan-no-file");
    let id = submit(&jobs, &request(&commit, &[STANDIN, "spawn", "300000"], &[]));
    std::fs::create_dir(jobs.join(&id).join("stop")).unwrap();
    let runner = RunnerProcess::start(&jobs, &std::env::var_os("PATH").unwrap());
    let log = jobs.join(&id).join("output.log");
    wait_until(60, "the command's child", || std::fs::read_to_string(&log).is_ok_and(|text| text.contains("child ")));
    let left: Vec<i32> = descendants(runner.0.id()).iter().map(|pid| pid.parse().unwrap()).collect();
    assert!(left.len() >= 3, "the job's process, its command and the child: {left:?}");
    drop(runner);
    let until = Instant::now() + Duration::from_secs(15);
    while left.iter().any(|pid| alive(*pid)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    let running: Vec<String> = left.iter().filter(|pid| alive(**pid)).map(i32::to_string).collect();
    if !running.is_empty() {
        let _ = Command::new("kill").arg("-9").args(&running).status();
    }
    assert!(running.is_empty(), "still running without a runner: {running:?} of {left:?}");
    let rec = record(&jobs, &id);
    assert_eq!(text(&rec, "status"), "failed", "{}", rec.to_json());
    assert!(text(&rec, "note").contains("its runner ended"), "{}", rec.to_json());
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// Tracker #6828: the runner is gone before its job's process does anything: the job stays queued for
/// the next runner, which starts it.
#[cfg(unix)]
#[test]
fn a_job_whose_runner_is_gone_at_its_start_stays_queued() {
    let (jobs, commit) = jobs_dir("orphan-start");
    let id = submit(&jobs, &request(&commit, &[STANDIN, "write", "out.txt", "hello"], &[]));
    let before = record(&jobs, &id).to_json();
    // The parent of this process is the test, not process 1.
    let out = job_cmd(&jobs, &["exec", &id, "--sandbox", "none", "--runner-pid", "1"], None);
    assert!(!out.status.success());
    assert_eq!(record(&jobs, &id).to_json(), before, "{}", String::from_utf8_lossy(&out.stderr));
    let mut runner = exec_runner(&jobs);
    drive(&mut runner, 60, "the job", |r| r.active_ids().is_empty());
    assert_eq!(text(&record(&jobs, &id), "status"), "done");
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// Tracker #6830: the time limit passes while the worktree of a job that is recorded done is removed.
#[cfg(unix)]
#[test]
fn a_job_that_is_done_stays_done_when_its_limit_passes_during_the_removal() {
    use std::os::unix::fs::PermissionsExt;
    let (jobs, commit) = jobs_dir("slow-removal");
    let root = jobs.parent().unwrap().to_path_buf();
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path).map(|dir| dir.join("git")).find(|file| file.is_file()).unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!("#!/bin/sh\ncase \" $* \" in *' worktree remove '*) sleep 9 ;; esac\nexec '{}' \"$@\"\n", real.display());
    std::fs::write(bin.join("git"), script).unwrap();
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();

    let id = submit(&jobs, &request(&commit, &[STANDIN, "write", "out.txt", "hello"], &[("time", "6s")]));
    let runner = RunnerProcess::start(&jobs, &path);
    let rec = final_record(&jobs, &id, 60);
    assert_eq!(text(&rec, "status"), "done", "{}", rec.to_json());
    let stop = jobs.join(&id).join("stop");
    wait_until(30, "the limit", || stop.is_file());
    wait_until(30, "the end of the job's process", || !stop.exists());
    drop(runner);
    let rec = record(&jobs, &id);
    assert_eq!((text(&rec, "status"), text(&rec, "stop_reason")), ("done", ""), "{}", rec.to_json());
    assert!(!jobs.join(&id).join("tree").exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// Tracker #6827: the stop is there, and the shell that leads the step has ended by itself, before the job's
/// process looks again: what the shell left running still has the grace. The process is halted meanwhile.
#[cfg(target_os = "linux")]
#[test]
fn a_stop_beside_the_end_of_the_shell_gives_its_programs_the_grace() {
    let (jobs, commit) = jobs_dir("grace-ended");
    let line = "sh -c 'trap \"sleep 1; echo flushed > group.txt; exit 0\" TERM; echo ready; while :; do sleep 0.1; done' & \
                echo shell $$; until [ -e ../go ]; do sleep 0.05; done";
    let id = submit(&jobs, &request(&commit, &["/bin/sh", "-c", line], &[]));
    let mut runner = exec_runner(&jobs);
    let said = || std::fs::read_to_string(jobs.join(&id).join("output.log")).unwrap_or_default();
    drive(&mut runner, 60, "the program to be ready", |_| said().lines().any(|line| line == "ready"));
    let shell = said().lines().find_map(|line| line.strip_prefix("shell ").map(str::to_owned)).unwrap();
    // State and parent, the fields after the name.
    let stat = |pid: &str| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let mut fields = stat[stat.rfind(')').unwrap() + 2..].split(' ').map(str::to_owned);
        (fields.next().unwrap(), fields.next().unwrap())
    };
    let signal = |name: &str, pid: &str| assert!(Command::new("kill").args([name, pid]).status().unwrap().success());
    let exec = stat(&shell).1;
    signal("-STOP", &exec);
    wait_until(10, "the job's process to halt", || stat(&exec).0 == "T");
    std::fs::write(jobs.join(&id).join("go"), "").unwrap();
    wait_until(10, "the shell to end", || stat(&shell).0 == "Z");
    std::fs::write(jobs.join(&id).join("stop"), "stopped by the test\n").unwrap();
    signal("-CONT", &exec);
    drive(&mut runner, 30, "the stop", |r| r.active_ids().is_empty());
    let rec = record(&jobs, &id);
    let flushed = std::fs::read_to_string(jobs.join(&id).join("tree").join("group.txt")).unwrap_or_default();
    assert_eq!(flushed, "flushed\n", "{}", rec.to_json());
    assert_eq!((text(&rec, "status"), text(&rec, "note").contains("stopped by the test")), ("failed", true), "{}", rec.to_json());
    let _ = std::fs::remove_dir_all(jobs.parent().unwrap());
}

/// Tracker #6828: the runner is killed while its job's process waits for git before the command.
#[cfg(unix)]
#[test]
fn a_job_that_waits_for_git_in_its_setup_ends_with_its_killed_runner() {
    ends_while_git_hangs("setup", "worktree add");
}

/// Tracker #6828: the same after the command, whose result is then only in the worktree.
#[cfg(unix)]
#[test]
fn a_job_that_waits_for_git_in_its_commit_ends_with_its_killed_runner() {
    ends_while_git_hangs("commit", "commit -q");
}

/// Kills the runner of a job whose git hangs at `step`.
#[cfg(unix)]
fn ends_while_git_hangs(name: &str, step: &str) {
    use std::os::unix::fs::PermissionsExt;
    let (jobs, commit) = jobs_dir(&format!("orphan-git-{name}"));
    let root = jobs.parent().unwrap().to_path_buf();
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path).map(|dir| dir.join("git")).find(|file| file.is_file()).unwrap();
    let (bin, hangs) = (root.join("bin"), root.join("hangs"));
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *' {step} '*) sleep 300 & : > '{}'; wait ;; esac\nexec '{}' \"$@\"\n",
        hangs.display(),
        real.display()
    );
    std::fs::write(bin.join("git"), script).unwrap();
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();

    let id = submit(&jobs, &request(&commit, &[STANDIN, "write", "out.txt", "hello"], &[]));
    let runner = RunnerProcess::start(&jobs, &path);
    wait_until(60, "git to hang", || hangs.exists());
    let left: Vec<i32> = descendants(runner.0.id()).iter().map(|pid| pid.parse().unwrap()).collect();
    assert!(left.len() >= 3, "{name}: the job's process, git and its child: {left:?}");
    drop(runner);
    let until = Instant::now() + Duration::from_secs(15);
    while left.iter().any(|pid| alive(*pid)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    let running: Vec<String> = left.iter().filter(|pid| alive(**pid)).map(i32::to_string).collect();
    if !running.is_empty() {
        let _ = Command::new("kill").arg("-9").args(&running).status();
    }
    assert!(running.is_empty(), "{name}: still running without a runner: {running:?} of {left:?}");
    let rec = record(&jobs, &id);
    assert_eq!(text(&rec, "status"), "failed", "{name}: {}", rec.to_json());
    assert_eq!(rec.get("stopped"), Some(&Value::Bool(true)), "{name}: {}", rec.to_json());
    assert!(text(&rec, "note").contains("its runner ended"), "{name}: {}", rec.to_json());
    let kept = std::fs::read_to_string(jobs.join(&id).join("tree").join("out.txt")).unwrap_or_default();
    assert_eq!(kept == "hello", name == "commit", "{name}: {kept:?} {}", rec.to_json());
    let _ = std::fs::remove_dir_all(&root);
}
