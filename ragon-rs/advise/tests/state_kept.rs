//! What a session has saved outlives a file that cannot be read, and one watch counts as passed once. The
//! hooks here are processes of their own, as Codex starts them; the test holds the session's lock to stop
//! one between reading the state and changing it.
#![cfg(unix)]
use ragon_advise::stub::{Mode, Stub};
use ragon_advise::{Env, Event, run_hook};
use serde_json::{Value, json};
use std::fs::{self, File, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TEST: &str = "cargo test";
const LINT: &str = "cargo clippy";
const ADVICE: &str = r#"{"verdict":"revise","findings":[],"next_step":"inspect the failing test"}"#;
const HOOK: &str = "RAGON_TEST_RUNS_HOOK";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "never happened: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Not a test of its own: the hook processes of the tests below.
#[test]
fn a_hook_process_when_told_to() {
    let Ok(told) = std::env::var(HOOK) else { return };
    let told: Value = serde_json::from_str(&told).unwrap();
    let path = |name: &str| PathBuf::from(told[name].as_str().unwrap());
    let mut env = Env::new(&path("home"));
    (env.set_up, env.url) = (true, Some(told["url"].as_str().unwrap().into()));
    let event = if told["input"]["tool_use_id"].is_null() { Event::Stop } else { Event::PostToolUse };
    let said = run_hook(event, &told["input"].to_string(), &env, &|_, _| String::new());
    fs::write(path("said"), said.unwrap_or_default()).unwrap();
}

struct Hook {
    child: Child,
    said: PathBuf,
}

impl Hook {
    fn end(mut self) -> String {
        assert!(self.child.wait().unwrap().success());
        fs::read_to_string(&self.said).unwrap()
    }

    fn signal(&self, name: &str) {
        assert!(Command::new("sh").args(["-c", &format!("kill -{name} {}", self.child.id())]).status().unwrap().success());
    }

    /// Stops the process at the session's lock, which the test holds: it has read the state and changed nothing.
    #[cfg(target_os = "linux")]
    fn stop_at_the_lock(&self) {
        let process = PathBuf::from(format!("/proc/{}", self.child.id()));
        wait_until("the hook opens the session's lock", || {
            fs::read_dir(process.join("fd")).unwrap().flatten().any(|fd| fs::read_link(fd.path()).is_ok_and(|to| to.ends_with("s1.state.lock")))
        });
        self.signal("STOP");
        let stopped = |stat: String| stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with('T'));
        wait_until("the hook stops", || {
            fs::read_dir(process.join("task")).unwrap().flatten().all(|task| fs::read_to_string(task.path().join("stat")).is_ok_and(stopped))
        });
    }
}

struct Session {
    dir: PathBuf,
    node: Stub,
    lines: Vec<String>,
    early: u64,
    runs: AtomicUsize,
}

impl Session {
    fn new() -> Session {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("ragon-advise-kept-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Session { dir, node: Stub::start(Mode::Normal, vec![ADVICE.into(); 9]), lines: Vec::new(), early: now() - 60_000, runs: AtomicUsize::new(0) }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join("advisor").join(name)
    }

    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.file(name)).unwrap_or_default()
    }

    fn state(&self) -> Value {
        serde_json::from_str(&self.text("s1.state.json")).unwrap()
    }

    fn retries(&self) -> usize {
        self.text("calls.jsonl").lines().filter(|line| serde_json::from_str::<Value>(line).unwrap()["retry_passed"] == true).count()
    }

    /// Writes a whole run of `command` that ended with `code`; returns its id. Its hook has not run yet.
    fn ran(&mut self, command: &str, started: u64, code: i64) -> String {
        let id = format!("run-{}", self.runs.fetch_add(1, Ordering::SeqCst));
        self.lines.push(
            json!({"type": "event_msg", "payload": {"type": "item_completed", "started_at_ms": started, "completed_at_ms": now(),
                "item": {"type": "CommandExecution", "id": id, "command": ["/bin/bash", "-lc", command], "source": "unified_exec_startup",
                    "status": if code == 0 { "completed" } else { "failed" }, "aggregated_output": "test result", "exit_code": code}}})
            .to_string(),
        );
        id
    }

    /// Starts the hook of the run `id`, or the stop hook for `None`, over the transcript as it is now.
    fn start(&self, id: Option<&str>) -> Hook {
        let name = format!("{}-{}", id.unwrap_or("stop"), self.runs.fetch_add(1, Ordering::SeqCst));
        let (transcript, said) = (self.dir.join(format!("{name}.jsonl")), self.dir.join(format!("{name}.said")));
        fs::write(&transcript, self.lines.join("\n")).unwrap();
        let told = json!({"home": self.dir.join("advisor"), "url": self.node.url(), "said": said,
            "input": {"session_id": "s1", "transcript_path": transcript, "cwd": self.dir, "tool_use_id": id}});
        // Only the test that counts git's starts puts a program there.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(self.dir.join("bin")).chain(std::env::split_paths(&path))).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_hook_process_when_told_to"])
            .env(HOOK, told.to_string())
            .env("PATH", path)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Hook { child, said }
    }

    fn runs(&mut self, command: &str, code: i64) -> String {
        let id = self.ran(command, now() + 1, code);
        self.start(Some(&id)).end()
    }

    /// Lets the command fail until the node has been asked about it once more.
    fn asks(&mut self, command: &str) {
        let before = self.node.completions();
        for _ in 0..3 {
            if self.node.completions() == before {
                self.runs(command, 1);
            }
        }
        assert_eq!(self.node.completions(), before + 1, "{command}");
    }

    fn held(&self) -> File {
        let lock = File::options().write(true).open(self.file("s1.state.lock")).unwrap();
        lock.lock().unwrap();
        lock
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Two ways to make a file that is there unreadable while its folder can be written.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Broken {
    /// No permission to read it. This does not stop root.
    Permission,
    /// The way to it is a link to itself; the file waits beside it. This stops root too.
    Link,
}

impl Broken {
    const KEPT: &str = "kept-by-the-test";

    fn breaks(self, path: &Path) {
        match self {
            Broken::Permission => fs::set_permissions(path, Permissions::from_mode(0o0)).unwrap(),
            Broken::Link => {
                fs::rename(path, path.with_extension(Self::KEPT)).unwrap();
                symlink(path, path).unwrap();
            }
        }
    }

    /// Makes the file readable again, unless a hook has replaced it.
    fn mends(self, path: &Path) {
        match self {
            Broken::Permission => fs::set_permissions(path, Permissions::from_mode(0o600)).unwrap(),
            Broken::Link if path.is_symlink() => fs::rename(path.with_extension(Self::KEPT), path).unwrap(),
            Broken::Link => {}
        }
    }
}

/// Runs the test for each way that works for this user, and says so when one does not.
fn for_each_broken(test: impl Fn(Broken)) {
    let probe = std::env::temp_dir().join(format!("ragon-advise-kept-probe-{}-{:?}", std::process::id(), std::thread::current().id()));
    fs::write(&probe, "x").unwrap();
    fs::set_permissions(&probe, Permissions::from_mode(0o0)).unwrap();
    let permission_counts = File::open(&probe).is_err();
    fs::remove_file(&probe).unwrap();
    if permission_counts {
        test(Broken::Permission);
    } else {
        eprintln!("SKIPPED for {:?}: this user (root) reads a file without permission; {:?} still runs", Broken::Permission, Broken::Link);
    }
    test(Broken::Link);
}

/// The answer about one command arrives while the state cannot be read. What was saved about another
/// command stays, so a run of it from before its answer asks nothing.
#[test]
fn an_answer_never_replaces_a_state_that_cannot_be_read() {
    for_each_broken(|broken| {
        let mut s = Session::new();
        let path = s.file("s1.state.json");
        s.asks(TEST);
        let (_, _, id) = (s.runs(LINT, 1), s.runs(LINT, 1), s.ran(LINT, now() + 1, 1));
        let before = s.text("s1.state.json");
        // The hook reads the state, asks, and waits for the lock with its answer.
        let lock = s.held();
        let hook = s.start(Some(&id));
        wait_until("the node is asked", || s.node.completions() == 2);
        broken.breaks(&path);
        drop(lock);
        let said = hook.end();
        broken.mends(&path);
        assert!(said.contains("inspect the failing test"), "{broken:?}: the advice is still passed on: {said}");
        assert_eq!(s.text("s1.state.json"), before, "{broken:?}: the file stays as it is");
        let log = s.text("s1.log");
        assert_eq!(log.matches(" state not-saved the state file cannot be read: ").count(), 1, "{broken:?}: {log}");
        let early = s.early;
        let old = s.ran(TEST, early, 1);
        assert_eq!(s.start(Some(&old)).end(), "", "{broken:?}");
        assert_eq!(s.node.completions(), 2, "{broken:?}: a run from before the answer asked again");
    });
}

/// A hook that cannot read the state asks nothing, changes nothing and says so once; the next one that can
/// goes on where the session was.
#[test]
fn a_hook_that_cannot_read_the_state_asks_nothing() {
    for_each_broken(|broken| {
        let mut s = Session::new();
        let path = s.file("s1.state.json");
        s.asks(TEST);
        let (before, calls) = (s.text("s1.state.json"), s.text("calls.jsonl"));
        s.lines.push(json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "call_id": "patch",
            "input": "*** Begin Patch\n*** Update File: a.rs\n+x\n*** End Patch"}}).to_string());
        s.lines.push(json!({"type": "response_item", "payload": {"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": "All done."}]}}).to_string());
        broken.breaks(&path);
        for hooks in 1..=5 {
            let said = if hooks == 5 { s.start(None).end() } else { s.runs(LINT, 1) };
            assert_eq!((said.as_str(), s.node.completions()), ("", 1), "{broken:?}: hook {hooks}");
            let log = s.text("s1.log");
            assert_eq!((log.matches(" state not-read the state file cannot be read: ").count(), log.lines().count()), (hooks, hooks), "{broken:?}: {log}");
        }
        broken.mends(&path);
        assert_eq!((s.text("s1.state.json"), s.text("calls.jsonl")), (before, calls), "{broken:?}");
        s.runs(LINT, 1);
        assert_eq!((s.node.completions(), s.state()["commands"].as_object().unwrap().len()), (2, 2), "{broken:?}");
    });
}

/// A file that can be read and holds no state is no error: the session starts afresh, as without a file.
#[test]
fn a_file_that_holds_no_state_is_replaced() {
    for content in [&b""[..], b"{\"commands\":", b"\xff\xfe"] {
        let mut s = Session::new();
        fs::create_dir_all(s.dir.join("advisor")).unwrap();
        fs::write(s.file("s1.state.json"), content).unwrap();
        s.asks(TEST);
        assert_eq!(s.state()["commands"].as_object().unwrap().len(), 1, "{content:?}");
        assert!(!s.text("s1.log").contains(" state "), "{content:?}: {}", s.text("s1.log"));
    }
}

/// The hook of a passing retry has read the state and stops. It goes on before or after the hook that is
/// answered about another command, which also sees the pass.
#[cfg(target_os = "linux")]
#[test]
fn a_pass_that_two_hooks_see_is_recorded_once() {
    for after_the_answer in [false, true] {
        let mut s = Session::new();
        s.asks(TEST);
        let pass = s.ran(TEST, now() + 1, 0);
        let lock = s.held();
        let slow = s.start(Some(&pass));
        slow.stop_at_the_lock();
        drop(lock);
        if after_the_answer {
            s.asks(LINT);
            slow.signal("CONT");
            slow.end();
        } else {
            slow.signal("CONT");
            slow.end();
            s.asks(LINT);
        }
        assert_eq!(s.retries(), 1, "after the answer: {after_the_answer}");
        let pending = s.state()["pending"].clone();
        s.runs(LINT, 0);
        assert!(pending.is_object() && s.state()["pending"].is_null());
        assert_eq!(s.retries(), 2, "the other command's own watch counts too");
    }
}

/// The other hook has not seen the pass when its answer takes the place of the watch. The hook of the pass
/// still records it, also when the newer watch has passed and is gone by then.
#[cfg(target_os = "linux")]
#[test]
fn a_pass_whose_watch_was_replaced_unrecorded_is_recorded_once() {
    for newer_has_passed in [false, true] {
        let mut s = Session::new();
        s.asks(TEST);
        let pass = s.ran(TEST, now() + 1, 0);
        let lock = s.held();
        let slow = s.start(Some(&pass));
        slow.stop_at_the_lock();
        drop(lock);
        let line = s.lines.pop().unwrap();
        s.asks(LINT);
        assert_eq!(s.retries(), 0);
        if newer_has_passed {
            s.runs(LINT, 0);
        }
        let others = usize::from(newer_has_passed);
        assert_eq!(s.retries(), others);
        slow.signal("CONT");
        slow.end();
        assert_eq!(s.retries(), others + 1, "the newer watch has passed: {newer_has_passed}");
        s.lines.push(line);
        s.runs("ls", 0);
        assert_eq!(s.retries(), others + 1);
        assert_eq!(s.state()["pending"].is_null(), newer_has_passed, "the newer watch stays as it was");
    }
}

/// Every watch of a command counts, each once: a hook that is still busy with the first one adds nothing
/// after the second one has passed.
#[cfg(target_os = "linux")]
#[test]
fn a_second_watch_of_the_same_command_is_recorded_too() {
    let mut s = Session::new();
    s.asks(TEST);
    let pass = s.ran(TEST, now() + 1, 0);
    let lock = s.held();
    let slow = s.start(Some(&pass));
    slow.stop_at_the_lock();
    drop(lock);
    s.runs("ls", 0);
    assert_eq!(s.retries(), 1);
    s.asks(TEST);
    assert_eq!(s.retries(), 1, "the second watch has not passed yet");
    s.runs(TEST, 0);
    assert_eq!(s.retries(), 2);
    slow.signal("CONT");
    slow.end();
    assert_eq!(s.retries(), 2);
    assert!(s.state()["pending"].is_null());
}

/// The record follows the save. When the save fails nothing is recorded and the watch stays, so the next
/// hook records the pass.
#[test]
fn a_pass_that_could_not_be_saved_is_recorded_by_the_next_hook() {
    let mut s = Session::new();
    s.asks(TEST);
    let lock = s.held();
    s.runs(TEST, 0);
    assert_eq!(s.retries(), 0, "{}", s.text("s1.log"));
    drop(lock);
    s.runs("ls", 0);
    s.runs("ls", 0);
    assert_eq!(s.retries(), 1);
}

/// Bug #1479: Codex runs the hook after every tool. The first one saves the session's start; the later ones
/// that ask nothing start no git.
#[test]
fn only_the_first_hook_of_a_session_starts_git() {
    let mut s = Session::new();
    let started = s.dir.join("git-started");
    let script = s.dir.join("bin/git");
    fs::create_dir(s.dir.join("bin")).unwrap();
    fs::write(&script, format!("#!/bin/sh\necho \"$*\" >>'{}'\necho 1111\n", started.display())).unwrap();
    fs::set_permissions(&script, Permissions::from_mode(0o755)).unwrap();
    s.runs("ls", 0);
    let first = fs::read_to_string(&started).unwrap();
    assert!(first.contains("rev-parse HEAD"), "{first}");
    assert_eq!(s.state()["head"], "1111");
    for _ in 0..3 {
        s.runs("ls", 0);
    }
    assert_eq!(fs::read_to_string(&started).unwrap(), first);
}
