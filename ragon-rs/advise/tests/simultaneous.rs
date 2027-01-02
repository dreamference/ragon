//! Hooks of one session that save at the same moment: each keeps what the other one saved. Codex starts
//! a hook per command that ends, so two of them meet whenever two commands run side by side.
use ragon_advise::store::{Store, slot};
use ragon_advise::{Env, Event, run_hook_finding};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ADVICE: &str = r#"{"verdict":"revise","findings":[],"next_step":"inspect the failing test"}"#;
/// How often each meeting is repeated; one lost update in all of them fails the test.
const MEETINGS: usize = 12;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

/// An advisor node that holds its answers until as many questions wait as it was told to expect.
struct Node {
    port: u16,
    together: Arc<Mutex<Arc<Barrier>>>,
    probe_delay_ms: Arc<AtomicU64>,
}

fn answer(stream: TcpStream, together: &Mutex<Arc<Barrier>>, probe_delay_ms: &AtomicU64) -> Option<()> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let (mut line, mut length) = (String::new(), 0);
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let models = line.contains("/v1/models");
    while line.trim() != "" {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().ok()?;
        }
    }
    reader.read_exact(&mut vec![0; length]).ok()?;
    let body = if models {
        let delay = probe_delay_ms.swap(0, Ordering::SeqCst);
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        json!({"data": [{"id": "stub-advisor", "state": "ready"}]})
    } else {
        let barrier = together.lock().unwrap().clone();
        barrier.wait();
        json!({"choices": [{"message": {"role": "assistant", "content": ADVICE}}]})
    }
    .to_string();
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    (&stream).write_all((head + &body).as_bytes()).ok()
}

impl Node {
    fn start() -> Node {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let together = Arc::new(Mutex::new(Arc::new(Barrier::new(1))));
        let probe_delay_ms = Arc::new(AtomicU64::new(0));
        let (shared, probe_delay) = (together.clone(), probe_delay_ms.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (shared, probe_delay) = (shared.clone(), probe_delay.clone());
                std::thread::spawn(move || answer(stream, &shared, &probe_delay));
            }
        });
        Node { port, together, probe_delay_ms }
    }

    fn answer_together(&self, questions: usize) {
        *self.together.lock().unwrap() = Arc::new(Barrier::new(questions));
    }

    fn delay_next_probe(&self, millis: u64) {
        self.probe_delay_ms.store(millis, Ordering::SeqCst);
    }
}

struct Session {
    dir: PathBuf,
    env: Env,
    node: Node,
    lines: Vec<String>,
    /// Before every answer.
    early: u64,
    runs: usize,
}

impl Session {
    fn new() -> Session {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("ragon-advise-together-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut env = Env::new(&dir.join("advisor"));
        env.wait = std::time::Duration::from_secs(20);
        env.probe_timeout = env.wait;
        let mut session = Session { dir, env, node: Node::start(), lines: Vec::new(), early: now() - 60_000, runs: 0 };
        session.item(json!({"type": "message", "role": "user", "content": "repair the tests"}));
        session
    }

    fn item(&mut self, payload: Value) {
        self.lines.push(json!({"type": "response_item", "payload": payload}).to_string());
    }

    /// Writes a whole run of `command` that ended with `code`; returns its id. Its hook has not run yet.
    fn ran(&mut self, command: &str, started: u64, code: i64) -> String {
        self.runs += 1;
        let id = format!("run-{}", self.runs);
        self.lines.push(
            json!({"type": "event_msg", "payload": {"type": "item_completed", "started_at_ms": started, "completed_at_ms": now(),
                "item": {"type": "CommandExecution", "id": id, "command": ["/bin/bash", "-lc", command], "source": "unified_exec_startup",
                    "status": if code == 0 { "completed" } else { "failed" }, "aggregated_output": "test result", "exit_code": code}}})
            .to_string(),
        );
        id
    }

    /// Runs the hook of the run `id`, or the stop hook for `None`, over the transcript as it is now.
    fn hook(&self, id: Option<&str>) -> Option<String> {
        let path = self.dir.join(format!("rollout-{}.jsonl", id.unwrap_or("stop")));
        std::fs::write(&path, self.lines.join("\n")).unwrap();
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": self.dir, "tool_name": "Bash", "tool_use_id": id});
        let url = format!("http://127.0.0.1:{}", self.node.port);
        let event = if id.is_some() { Event::PostToolUse } else { Event::Stop };
        run_hook_finding(event, &input.to_string(), &self.env, &|env: &mut Env| env.url = Some(url.clone()), &|_, _| String::new())
    }

    fn fails(&mut self, command: &str, times: usize) {
        for _ in 0..times {
            let id = self.ran(command, now() + 1, 1);
            self.hook(Some(&id));
        }
    }

    /// Runs the two hooks at the same moment.
    fn both(&self, hooks: [Option<&str>; 2]) -> [Option<String>; 2] {
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            hooks
                .map(|id| {
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        self.hook(id)
                    })
                })
                .map(|hook| hook.join().unwrap())
        })
    }

    /// The records in `calls.jsonl`, also where two of them share a line (another test's subject).
    fn records(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.env.home.join("calls.jsonl")).unwrap_or_default();
        serde_json::Deserializer::from_str(&text).into_iter().map(Result::unwrap).collect()
    }
    fn rounds(&self) -> Vec<u64> {
        self.records().iter().filter_map(|record| record["round"].as_u64()).collect()
    }
    /// How each consult ended and why, for a red meeting.
    fn told(&self) -> String {
        let read = |name: &str| std::fs::read_to_string(self.env.home.join(name)).unwrap_or_default();
        format!("{}{}", read("calls.jsonl"), read("s1.log"))
    }
    fn retries(&self) -> usize {
        self.records().iter().filter(|record| record["retry_passed"] == true).count()
    }

    /// Fills the saved record with other commands. Reading and writing it takes some milliseconds then, as
    /// on a slow disk, so hooks that start together also meet in it.
    fn long_record(&self) {
        let path = self.env.home.join("s1.state.json");
        let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for n in 0..600 {
            saved["commands"][format!("cmd-{n}")] = json!({"rounds": 1, "at": 1, "at_ms": 1, "advice": "x".repeat(1_500), "told": false});
        }
        std::fs::write(&path, saved.to_string()).unwrap();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Two consults are answered together. Two runs from before the answers then fail and ask nothing; two new
/// ones get round two.
#[test]
fn two_answers_at_the_same_moment_both_count() {
    let mut wrong = Vec::new();
    for meeting in 0..MEETINGS {
        let mut s = Session::new();
        let early = s.early;
        for command in ["cargo test", "cargo clippy"] {
            s.fails(command, 2);
        }
        let last = ["cargo test", "cargo clippy"].map(|command| s.ran(command, early, 1));
        if meeting == 0 {
            // Model one readiness probe stalling under whole-crate load beyond Env::new's 2 s default.
            s.node.delay_next_probe(2_200);
        }
        s.node.answer_together(2);
        s.both([Some(&last[0]), Some(&last[1])]);
        s.node.answer_together(1);
        for command in ["cargo test", "cargo clippy"] {
            let old = s.ran(command, early, 1);
            s.hook(Some(&old));
        }
        let after_old = s.rounds();
        for command in ["cargo test", "cargo clippy"] {
            s.fails(command, 1);
        }
        if (&after_old[..], &s.rounds()[..]) != (&[1, 1], &[1, 1, 2, 2]) {
            wrong.push(format!("meeting {meeting}: {after_old:?} after the old failures, {:?} after the new ones\n{}", s.rounds(), s.told()));
        }
    }
    assert!(wrong.is_empty(), "{} of {MEETINGS}:\n{}", wrong.len(), wrong.join("\n"));
}

/// The events that change the saved record.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Save {
    /// The retry after an answer passed.
    Pass,
    /// Two rounds are spent: the user is told.
    Notice,
    /// The answer about a failing command.
    Consult,
    /// The review at the end of the turn.
    Stop,
}

#[test]
fn every_two_events_that_save_at_the_same_moment_both_keep_their_change() {
    use Save::*;
    // One turn ends once, so no two stop hooks meet; two passes are two runs of the one watched command.
    let pairs = [
        [Pass, Pass], [Pass, Notice], [Pass, Consult], [Pass, Stop], [Notice, Notice],
        [Notice, Consult], [Notice, Stop], [Consult, Consult], [Consult, Stop],
    ];
    let mut wrong = Vec::new();
    for pair in pairs {
        let mut lost = Vec::new();
        for _ in 0..MEETINGS {
            let mut s = Session::new();
            let command = |event: Save, side: usize| if event == Pass { "make watched".to_owned() } else { format!("make {event:?}-{side}") };
            // The watched command is the one asked about last.
            for (side, event) in pair.into_iter().enumerate() {
                match event {
                    Notice => s.fails(&command(event, side), 4),
                    Consult => s.fails(&command(event, side), 2),
                    Pass | Stop => {}
                }
            }
            if !s.env.home.join("s1.state.json").exists() {
                // Something is saved already in every pair, so that both hooks have a record to read.
                s.fails("make other", 3);
            }
            if pair.contains(&Pass) {
                s.fails("make watched", 3);
            }
            if pair.contains(&Stop) {
                s.item(json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": "patch",
                    "input": "*** Begin Patch\n*** Update File: a.rs\n+x\n*** End Patch"}));
                s.item(json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "All done."}]}));
            }
            s.long_record();
            let ids = [0, 1].map(|side| match pair[side] {
                Stop => None,
                event => Some(s.ran(&command(event, side), now() + 1, i64::from(event != Pass))),
            });
            s.node.answer_together(pair.iter().filter(|event| matches!(event, Consult | Stop)).count().max(1));
            let said = s.both([ids[0].as_deref(), ids[1].as_deref()]);
            let saved = Store::new(&s.env.home).load("s1").unwrap();
            for (side, event) in pair.into_iter().enumerate() {
                let entry = saved.commands.get(&slot(&command(event, side))).cloned().unwrap_or_default();
                let kept = match event {
                    // The answer may be saved before the other hook has read what it waits for.
                    Pass => (s.retries() == 1 || (pair.contains(&Consult) && s.retries() == 0)) && saved.pending.as_ref().is_none_or(|(_, key, _)| *key != slot("make watched")),
                    Notice => entry.told && said[side].is_some(),
                    Consult => entry.rounds == 1 && entry.at_ms > 0 && !entry.advice.is_empty(),
                    Stop => saved.blocked_turns.len() == 1 && saved.consult_at > 0,
                };
                if !kept {
                    lost.push(event);
                }
            }
            if saved.commands.len() < 600 {
                lost.push(pair[0]);
            }
        }
        if !lost.is_empty() {
            wrong.push(format!("{pair:?}: lost {lost:?} in {MEETINGS} meetings"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} pairs:\n{}", wrong.len(), pairs.len(), wrong.join("\n"));
}

/// Many hooks write to the call record and the session's log at once: every record has its own line.
#[test]
fn records_written_at_the_same_moment_each_have_a_line() {
    const WRITERS: usize = 16;
    const EACH: usize = 200;
    let s = Session::new();
    let start = Barrier::new(WRITERS);
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (start, home) = (&start, &s.env.home);
            scope.spawn(move || {
                let store = Store::new(home);
                start.wait();
                for n in 0..EACH {
                    if n % 2 == 0 { store.record_call("s1", "stuck", 1, "answered", n as u128) } else { store.record_retry("s1", "stuck", true) }
                    store.log("s1", "stuck", "timeout", &format!("writer-{writer}"));
                }
            });
        }
    });
    let read = |name: &str| std::fs::read_to_string(s.env.home.join(name)).unwrap();
    let calls = read("calls.jsonl");
    let broken = calls.lines().filter(|line| serde_json::from_str::<Value>(line).is_err()).count();
    assert_eq!((calls.lines().count(), broken), (WRITERS * EACH, 0), "calls.jsonl: lines, and lines that are not one record");
    let log = read("s1.log");
    let whole = log.lines().filter(|line| line.split(' ').count() == 4 && line.contains(" stuck timeout writer-")).count();
    assert_eq!((log.lines().count(), whole), (WRITERS * EACH, WRITERS * EACH), "s1.log: lines, and whole lines");
}
