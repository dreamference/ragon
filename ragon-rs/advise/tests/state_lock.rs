//! The lock around every change of a session's state: a hook waits for it for a short time only, a killed
//! holder leaves none behind, and what is saved meanwhile stays.
use ragon_advise::store::{CommandState, LOCK_LIMIT, State, Store, slot};
use ragon_advise::stub::{Mode, Stub};
use ragon_advise::{Env, Event, run_hook};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TEST: &str = "cargo test";
const ADVICE: &str = r#"{"verdict":"revise","findings":[],"next_step":"inspect the failing test"}"#;
const HOLDER: &str = "RAGON_TEST_HOLDS_STATE_OF";
/// Long enough for a hook to read the state and wait for the lock.
const MEETING: Duration = Duration::from_millis(500);

struct Session {
    dir: PathBuf,
    env: Env,
}

impl Session {
    fn new(name: &str, state: State) -> Session {
        let dir = std::env::temp_dir().join(format!("ragon-advise-lock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stub = Stub::start(Mode::Normal, vec![ADVICE.into(); 4]);
        let mut env = Env::new(&dir.join("advisor"));
        (env.set_up, env.url) = (true, Some(stub.url()));
        let session = Session { dir, env };
        assert!(session.store().update("s1", "", |saved| *saved = state).is_some());
        session
    }

    fn store(&self) -> Store {
        Store::new(&self.env.home)
    }

    fn state(&self) -> State {
        self.store().load("s1").unwrap()
    }

    /// Runs the hook of the last of these runs of the command; each entry is an exit code.
    fn hook(&self, codes: &[i64]) -> Option<String> {
        let runs = codes.iter().enumerate().map(|(n, code)| {
            json!({"type": "event_msg", "payload": {"type": "item_completed", "started_at_ms": 1_000, "item": {"type": "CommandExecution",
                "id": format!("run-{n}"), "command": [TEST], "aggregated_output": "test result", "exit_code": code}}})
            .to_string()
        });
        let path = self.dir.join("rollout.jsonl");
        std::fs::write(&path, runs.collect::<Vec<_>>().join("\n")).unwrap();
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": self.dir, "tool_use_id": format!("run-{}", codes.len() - 1)});
        run_hook(Event::PostToolUse, &input.to_string(), &self.env, &|_, _| String::new())
    }

    /// Runs the hook while another one holds the state, then makes that one's `change`.
    fn hook_during(&self, codes: &[i64], change: impl FnOnce(&mut State) + Send) -> Option<String> {
        let (held, holds) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                self.store().update("s1", "", |saved| {
                    held.send(()).unwrap();
                    std::thread::sleep(MEETING);
                    change(saved);
                })
            });
            holds.recv().unwrap();
            self.hook(codes)
        })
    }

    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.env.home.join(name)).unwrap_or_default()
    }

    fn retries(&self) -> usize {
        self.text("calls.jsonl").lines().filter(|line| serde_json::from_str::<Value>(line).unwrap()["retry_passed"] == true).count()
    }

    /// Another process that holds the lock of the session until it is killed.
    fn holder(&self) -> Child {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_process_that_holds_the_state_when_told_to", "--nocapture"])
            .env(HOLDER, &self.env.home)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|line| line.unwrap().contains("holding")), "the other process never held the state");
        child
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn asked(rounds: u32, at_ms: u64) -> CommandState {
    CommandState { rounds, at: 0, at_ms, advice: "earlier advice".into(), told: false }
}

fn with(command: CommandState) -> State {
    State { commands: [(slot(TEST), command)].into(), ..State::default() }
}

/// Not a test of its own: the other process of the tests below.
#[test]
fn a_process_that_holds_the_state_when_told_to() {
    if let Some(home) = std::env::var_os(HOLDER) {
        Store::new(home.as_ref()).update("s1", "", |saved| {
            saved.consult_at = 99;
            println!("holding");
            std::thread::sleep(Duration::from_secs(120));
        });
    }
}

#[test]
fn a_hook_waits_for_the_state_only_so_long_and_a_killed_holder_leaves_no_lock() {
    let s = Session::new("killed", with(asked(2, 0)));
    let mut holder = s.holder();
    let started = Instant::now();
    let said = s.hook(&[1]);
    let waited = started.elapsed();
    let log = s.text("s1.log");
    let held = s.state();
    holder.kill().unwrap();
    holder.wait().unwrap();
    assert!(said.is_some_and(|text| text.contains("tell the user")), "the hook still says what it has to say");
    assert!(waited >= LOCK_LIMIT && waited < LOCK_LIMIT + Duration::from_secs(5), "waited {waited:?}");
    assert_eq!(held, with(asked(2, 0)), "nothing was saved without the lock");
    assert_eq!(log.matches(" state not-saved another hook held the session's state for 2 s\n").count(), 1, "{log}");

    let started = Instant::now();
    assert!(s.hook(&[1]).is_some());
    assert!(started.elapsed() < LOCK_LIMIT, "the killed process still holds the state: {:?}", started.elapsed());
    let state = s.state();
    assert!(state.commands[&slot(TEST)].told);
    assert_eq!(state.consult_at, 0, "the killed process saved nothing");
}

#[test]
fn the_state_is_free_while_a_hook_waits_for_its_answer() {
    let mut s = Session::new("consult", State::default());
    let silent = Stub::start(Mode::Never, Vec::new());
    (s.env.url, s.env.wait) = (Some(silent.url()), Duration::from_secs(3));
    std::thread::scope(|scope| {
        let hook = scope.spawn(|| s.hook(&[1, 1, 1]));
        while silent.completions() == 0 && !hook.is_finished() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let started = Instant::now();
        assert!(s.store().update("s1", "", |saved| saved.blocked_turns.push(7)).is_some());
        assert!(!hook.is_finished() && started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    });
    assert_eq!((s.state().blocked_turns, s.state().consult_at), (vec![7], 3));
}

/// Two runs of one command are answered side by side. The answer saved last gives no round back, whether
/// it is an answer or a consult that failed.
#[test]
fn a_later_answer_about_the_same_command_gives_no_round_back() {
    for (mode, saved_rounds, told) in [(Mode::Normal, 2, true), (Mode::Busy, 1, false)] {
        let mut s = Session::new("same", State::default());
        let stub = Stub::start(mode, vec![ADVICE.into(); 4]);
        (s.env.url, s.env.queue_wait) = (Some(stub.url()), Duration::ZERO);
        s.hook_during(&[1, 1, 1], |saved| {
            *saved = with(CommandState { told, at: 9, ..asked(saved_rounds, u64::MAX) });
            saved.consult_at = 9;
            saved.diff_hash = "newer".into();
        });
        let state = s.state();
        let entry = &state.commands[&slot(TEST)];
        assert_eq!((entry.rounds, entry.told, entry.at, entry.at_ms), (saved_rounds, told, 9, u64::MAX), "{mode:?}");
        assert_eq!((state.consult_at, state.diff_hash.as_str()), (9, "newer"), "{mode:?}: the consult that had seen more is the last one");
    }
}

#[test]
fn the_user_is_told_once_when_two_runs_fail_together() {
    let s = Session::new("told", with(asked(2, 0)));
    let said = s.hook_during(&[1], |saved| saved.commands.get_mut(&slot(TEST)).unwrap().told = true);
    assert_eq!(said, None);
    assert!(s.state().commands[&slot(TEST)].told);
}

#[test]
fn a_retry_that_passed_is_recorded_once_and_a_newer_answer_keeps_its_own_watch() {
    let watched = |key: &str| Some((String::new(), slot(key), 0));
    for (meanwhile, retries) in [(None, 0), (watched("cargo clippy"), 1), (watched(TEST), 1)] {
        let s = Session::new("retry", State { pending: watched(TEST), ..with(asked(1, 0)) });
        s.hook_during(&[0], |saved| saved.pending.clone_from(&meanwhile));
        assert_eq!(s.retries(), retries, "{meanwhile:?}");
        assert_eq!(s.state().pending, meanwhile.filter(|(_, key, _)| *key != slot(TEST)));
    }
}

#[test]
fn the_lock_of_a_session_goes_with_its_other_files() {
    let s = Session::new("prune", State::default());
    let lock = s.env.home.join("s1.state.lock");
    s.store().prune(Duration::from_secs(3_600));
    assert!(lock.exists());
    let old = std::time::SystemTime::now() - Duration::from_secs(7_200);
    std::fs::File::options().write(true).open(&lock).unwrap().set_modified(old).unwrap();
    s.store().update("s1", "", |_| ()).unwrap();
    s.store().prune(Duration::from_secs(3_600));
    assert!(lock.exists(), "a session in use keeps its lock");
    std::fs::File::options().write(true).open(&lock).unwrap().set_modified(old).unwrap();
    s.store().prune(Duration::from_secs(3_600));
    assert!(!lock.exists());
}
