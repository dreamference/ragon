//! When a run of a command counts for a round of advice: every state of the command against every way a
//! run of it can end. The rule is on `Rollout::follows`: a run that was started before the last answer
//! about its command never counts for a later round, whatever happened in between.
use ragon_advise::stub::{Mode, Stub};
use ragon_advise::{Env, Event, run_hook_finding};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TEST: &str = "cargo test";
const ADVICE: &str = r#"{"verdict":"revise","findings":[],"next_step":"inspect the failing test"}"#;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

/// How Codex runs the command and so what it writes before the record of its end.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    /// A call of its own.
    Direct,
    /// Inside code mode: the command has no line before it ends.
    Nested,
    /// A call of its own that outlives its wait; a later poll sees the end.
    DirectPolled,
    /// Inside code mode, the same.
    NestedPolled,
}
const WAYS: [Way; 4] = [Way::Direct, Way::Nested, Way::DirectPolled, Way::NestedPolled];

/// One session of the product's hook: its transcript, its saved record and the node it asks.
struct Session {
    dir: PathBuf,
    env: Env,
    stub: Stub,
    lines: Vec<String>,
    /// When the runs that are "started before the answer" were started.
    early: u64,
    runs: usize,
}

impl Session {
    fn new() -> Session {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("ragon-advise-rounds-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let env = Env::new(&dir.join("advisor"));
        let first = json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": "repair the test"}});
        Session { dir, env, stub: Stub::start(Mode::Normal, vec![ADVICE.into(); 8]), lines: vec![first.to_string()], early: now() - 60_000, runs: 0 }
    }

    fn item(&mut self, payload: Value) {
        self.lines.push(json!({"type": "response_item", "payload": payload}).to_string());
    }

    /// Starts a run of `command`: writes what Codex writes before it ends.
    fn begin(&mut self, way: Way, command: &str) -> String {
        self.runs += 1;
        let id = format!("run-{}", self.runs);
        let still = format!("Process running with session ID {}\nOutput:\n", self.runs);
        match way {
            Way::Direct | Way::DirectPolled => {
                self.item(json!({"type": "function_call", "name": "exec_command", "call_id": id, "arguments": json!({"cmd": command}).to_string()}));
                if way == Way::DirectPolled {
                    self.item(json!({"type": "function_call_output", "call_id": id, "output": still}));
                }
            }
            Way::Nested | Way::NestedPolled => {
                self.item(json!({"type": "custom_tool_call", "name": "exec", "call_id": format!("cell-{id}"),
                    "input": format!("text(await tools.exec_command({{cmd:{}}}))", json!(command))}));
                if way == Way::NestedPolled {
                    self.item(json!({"type": "custom_tool_call_output", "call_id": format!("cell-{id}"), "output": [{"type": "input_text", "text": still}]}));
                }
            }
        }
        id
    }

    /// Ends the run and runs its hook, as Codex does; returns the round the hook asked for, `T` when it
    /// told the user instead, `-` when it was silent. `find` runs as the hook looks for the node.
    fn end_while(&mut self, way: Way, id: &str, command: &str, started: u64, code: i64, find: impl Fn()) -> String {
        match way {
            Way::Direct | Way::Nested => {}
            Way::DirectPolled => self.item(json!({"type": "function_call", "name": "write_stdin", "call_id": format!("poll-{id}"), "arguments": "{\"chars\":\"\"}"})),
            Way::NestedPolled => self.item(json!({"type": "custom_tool_call", "name": "exec", "call_id": format!("poll-{id}"), "input": "text(await tools.write_stdin({chars:''}))"})),
        }
        self.lines.push(json!({"type": "event_msg", "payload": {"type": "item_completed", "started_at_ms": started, "completed_at_ms": now(),
            "item": {"type": "CommandExecution", "id": id, "command": ["/bin/bash", "-lc", command], "source": "unified_exec_startup",
                "status": if code == 0 { "completed" } else { "failed" }, "aggregated_output": "test result", "exit_code": code}}}).to_string());
        let path = self.dir.join(format!("rollout-{id}.jsonl"));
        std::fs::write(&path, self.lines.join("\n")).unwrap();
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": self.dir, "tool_name": "Bash", "tool_use_id": id});
        let asked = self.rounds().len();
        let url = self.stub.url();
        let found = |env: &mut Env| {
            find();
            env.url = Some(url.clone());
        };
        let said = run_hook_finding(Event::PostToolUse, &input.to_string(), &self.env, &found, &|_, _| String::new());
        if way == Way::Direct {
            self.item(json!({"type": "function_call_output", "call_id": id, "output": format!("Process exited with code {code}\nOutput:\ntest result")}));
        }
        match (said, self.rounds().get(asked..)) {
            (None, Some([])) => "-".into(),
            (Some(text), Some([])) if text.contains("tell the user") => "T".into(),
            (Some(_), Some([.., round])) => round.to_string(),
            other => panic!("{other:?}"),
        }
    }

    fn end(&mut self, way: Way, id: &str, started: u64, code: i64) -> String {
        self.end_while(way, id, TEST, started, code, || ())
    }

    /// A whole run that is started now, so after every answer so far.
    fn run(&mut self, way: Way, command: &str, code: i64) -> String {
        let id = self.begin(way, command);
        self.end_while(way, &id, command, now() + 1, code, || ())
    }

    fn records(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.env.home.join("calls.jsonl")).unwrap_or_default();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }
    fn rounds(&self) -> Vec<u64> {
        self.records().iter().filter_map(|record| record["round"].as_u64()).collect()
    }
    fn retries(&self) -> usize {
        self.records().iter().filter(|record| record["retry_passed"] == true).count()
    }

    /// Makes the saved record the one release 0.9.11's build leaves after the same history: no time of an answer,
    /// and nothing at all about a command that passed (`forgotten`).
    fn saved_by_an_earlier_build(&self, forgotten: bool) {
        let path = self.env.home.join("s1.state.json");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let mut old = json!({});
        for field in ["head", "consult_at", "diff_hash", "blocked_turns", "pending"] {
            old[field] = saved[field].clone();
        }
        old["commands"] = json!({});
        for (slot, command) in saved["commands"].as_object().unwrap().iter().filter(|_| !forgotten) {
            for field in ["rounds", "at", "advice", "told"] {
                old["commands"][slot][field] = command[field].clone();
            }
        }
        std::fs::write(&path, old.to_string()).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_millis(now())).unwrap();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// What happened to the command before the event of a cell.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Past {
    /// Two failures, so no answer yet.
    None,
    RoundOne,
    RoundTwo,
    /// Round one, then a new run passed.
    Passed,
    /// Round one, then an answer about another command, then a new run passed.
    PassedAfterAnother,
}

/// Who holds the record of that past when the event comes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Record {
    Own,
    EarlierBuild,
    /// The session was resumed: Codex goes on in the same transcript.
    Resumed,
}

/// The rounds asked (`1`, `2`), the user told (`T`) or silence (`-`): at the event, then at each of three
/// new failures after it, which show what the event left behind.
#[test]
fn a_run_counts_for_a_round_only_when_it_was_started_after_the_last_answer() {
    use {Past::*, Record::*};
    #[rustfmt::skip]
    let table = [
        // the past of the command, its record    old run fails  new run fails  old run passes new run passes
        (None,               Own,             ["1 2 T -",     "1 2 T -",     "- - - 1",     "- - - 1"]),
        (RoundOne,           Own,             ["- 2 T -",     "2 T - -",     "- 2 T -",     "- - - 1"]),
        (RoundTwo,           Own,             ["- T - -",     "T - - -",     "- T - -",     "- - - 1"]),
        (Passed,             Own,             ["- - - 1",     "- - 1 2",     "- - - 1",     "- - - 1"]),
        (PassedAfterAnother, Own,             ["- - - 1",     "- - 1 2",     "- - - 1",     "- - - 1"]),
        (RoundOne,           EarlierBuild,    ["- 2 T -",     "2 T - -",     "- 2 T -",     "- - - 1"]),
        (RoundTwo,           EarlierBuild,    ["- T - -",     "T - - -",     "- T - -",     "- - - 1"]),
        (Passed,             EarlierBuild,    ["- - - 1",     "- - 1 2",     "- - - 1",     "- - - 1"]),
        (RoundOne,           Resumed,         ["- 2 T -",     "2 T - -",     "- 2 T -",     "- - - 1"]),
        (RoundTwo,           Resumed,         ["- T - -",     "T - - -",     "- T - -",     "- - - 1"]),
        (Passed,             Resumed,         ["- - - 1",     "- - 1 2",     "- - - 1",     "- - - 1"]),
    ];
    let events = [("an old run fails", true, 1), ("a new run fails", false, 1), ("an old run passes", true, 0), ("a new run passes", false, 0)];
    let mut wrong = Vec::new();
    for (past, record, row) in table {
        for ((event, old, code), expected) in events.into_iter().zip(row) {
            for way in WAYS {
                let mut s = Session::new();
                // The old run is started first of all and is still going at every answer.
                let running = old.then(|| s.begin(way, TEST));
                for _ in 0..if past == None { 2 } else { 3 } {
                    let id = s.begin(way, TEST);
                    s.end(way, &id, s.early, 1);
                }
                if past == RoundTwo {
                    s.run(way, TEST, 1);
                }
                if past == PassedAfterAnother {
                    for _ in 0..3 {
                        s.run(way, "cargo clippy", 1);
                    }
                }
                if matches!(past, Passed | PassedAfterAnother) {
                    s.run(way, TEST, 0);
                }
                let answers = match past { None => vec![], RoundOne | Passed => vec![1], RoundTwo => vec![1, 2], PassedAfterAnother => vec![1, 1] };
                assert_eq!(s.rounds(), answers, "the past {past:?}, {way:?}");
                match record {
                    Own => {}
                    EarlierBuild => s.saved_by_an_earlier_build(past == Passed),
                    Resumed => {
                        s.lines.push(json!({"type": "session_meta", "payload": {"id": "s1"}}).to_string());
                        s.item(json!({"type": "message", "role": "user", "content": "go on"}));
                    }
                }
                let at_event = match running {
                    Some(id) => s.end(way, &id, s.early, code),
                    Option::None => s.run(way, TEST, code),
                };
                let seen = [at_event, s.run(way, TEST, 1), s.run(way, TEST, 1), s.run(way, TEST, 1)].join(" ");
                if seen != expected {
                    wrong.push(format!("{past:?} ({record:?}), {event}, {way:?}: {seen}, expected {expected}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} cells:\n{}", wrong.len(), wrong.join("\n"));
}

/// A pass starts the whole sequence afresh, the word to the user included.
#[test]
fn after_a_pass_both_rounds_are_asked_and_the_user_is_told_again() {
    for way in WAYS {
        let mut s = Session::new();
        let seen: Vec<String> = [1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1].map(|code| s.run(way, TEST, code)).into();
        assert_eq!(seen.join(" "), "- - 1 2 T - - - - 1 2 T -", "{way:?}");
    }
}

/// Three runs that were going when the advice came all fail after a new run passed: nothing is asked.
/// Three new failures in their place are a new round one.
#[test]
fn runs_from_before_the_advice_open_no_new_round_after_a_retry_that_passed() {
    for way in WAYS {
        for (old, rounds) in [(true, vec![1]), (false, vec![1, 1])] {
            let mut s = Session::new();
            let early = s.early;
            let going: Vec<String> = (0..if old { 3 } else { 0 }).map(|_| s.begin(way, TEST)).collect();
            for _ in 0..3 {
                let id = s.begin(way, TEST);
                s.end(way, &id, early, 1);
            }
            s.run(way, TEST, 0);
            for id in &going {
                s.end(way, id, early, 1);
            }
            if !old {
                (0..3).for_each(|_| drop(s.run(way, TEST, 1)));
            }
            assert_eq!((s.rounds(), s.retries()), (rounds, 1), "{way:?}, started before the advice: {old}");
        }
    }
}

/// The answer was saved by a build that kept no time of it: the run that was going then spends nothing and
/// is no retry, and a run that is started later asks for round two.
#[test]
fn a_run_from_before_an_answer_that_an_earlier_build_saved_spends_no_round() {
    for way in WAYS {
        for code in [1, 0] {
            let mut s = Session::new();
            let early = s.early;
            let going = s.begin(way, TEST);
            for _ in 0..3 {
                let id = s.begin(way, TEST);
                s.end(way, &id, early, 1);
            }
            s.saved_by_an_earlier_build(false);
            assert_eq!(s.end(way, &going, early, code), "-", "{way:?}, ends with {code}");
            assert_eq!((s.rounds(), s.retries()), (vec![1], 0), "{way:?}, ends with {code}");
            assert_eq!(s.run(way, TEST, 1), "2", "{way:?}, after a run that ended with {code}");
        }
    }
}

/// The hooks of two commands wait for the node at the same time: the one that ends last keeps the answer
/// the other one saved meanwhile.
#[test]
fn an_answer_that_comes_while_another_command_waits_for_its_own_is_kept() {
    let mut s = Session::new();
    let early = s.early;
    let way = Way::Nested;
    let mut other = Session::new();
    other.env.home.clone_from(&s.env.home);
    let going: Vec<String> = (0..3).map(|_| s.begin(way, TEST)).collect();
    for _ in 0..2 {
        s.run(way, "cargo clippy", 1);
    }
    let last = s.begin(way, "cargo clippy");
    let other = std::cell::RefCell::new(other);
    let asked = s.end_while(way, &last, "cargo clippy", early, 1, || {
        let mut other = other.borrow_mut();
        let rounds: Vec<String> = (0..3).map(|_| other.run(way, TEST, 1)).collect();
        assert_eq!(rounds, ["-", "-", "1"]);
    });
    assert_eq!(asked, "1");
    for id in &going {
        assert_eq!(s.end(way, id, early, 1), "-");
    }
    assert_eq!(s.rounds(), [1, 1]);
}
