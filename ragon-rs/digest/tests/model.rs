//! The model step (owner's answer 1 of 2026-11-20): off by default; on, the model's line numbers
//! are copied from the raw output, the error lines and the last lines stay, a wrong format is asked
//! once more, a number out of range is dropped, and a reply with no valid number leaves stage A's digest.

use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use ragon_digest::model::{Reply, Selector};
use ragon_digest::{Digester, Options};

fn home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-digest-model-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs a future that never waits (the stand-in answers at once).
fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the stand-in model never waits"),
    }
}

/// A model that answers the prompts it is given from a list, and records them.
#[derive(Clone)]
struct StandIn {
    replies: Arc<Mutex<Vec<Result<String, String>>>>,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl StandIn {
    fn new(replies: &[Result<&str, &str>]) -> Self {
        let replies = replies.iter().rev().map(|reply| reply.map(str::to_string).map_err(str::to_string)).collect();
        Self { replies: Arc::new(Mutex::new(replies)), prompts: Arc::default() }
    }

    fn asked(&self) -> usize {
        self.prompts.lock().unwrap().len()
    }
}

impl Selector for StandIn {
    fn ask<'a>(&'a self, prompt: &'a str) -> Reply<'a> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        let reply = self.replies.lock().unwrap().pop().unwrap_or(Err("no more replies".to_string()));
        Box::pin(async move { reply })
    }
}

const CAUSE: &str = "error[E0308]: mismatched types in src/ledger.rs";
const NOTE: &str = "note: expected `u64`, found `i64` because of the ledger's total";

/// 400 lines: one error at line 100, a note no error search finds at line 250.
fn output() -> Vec<u8> {
    let mut lines: Vec<String> = (1..=400).map(|n| format!("   Compiling crate-{n} v0.1.0")).collect();
    lines[99] = CAUSE.to_string();
    lines[249] = NOTE.to_string();
    (lines.join("\n") + "\n").into_bytes()
}

fn digester(dir: &Path, model: bool, stand_in: &StandIn) -> Digester {
    Digester::with_options(dir, Options { model, ..Options::default() }).with_selector(Box::new(stand_in.clone()))
}

fn run(digester: &Digester) -> String {
    String::from_utf8(ready(digester.process_async("cargo build", output(), Some(101)))).unwrap()
}

#[test]
fn the_model_step_is_off_by_default() {
    assert!(!Options::default().model);
    let dir = home("off");
    let stand_in = StandIn::new(&[Ok("LINES: 250\nSUMMARY: A type error.")]);
    let digest = run(&digester(&dir, false, &stand_in));
    assert_eq!(stand_in.asked(), 0);
    assert!(!digest.contains(NOTE) && digest.contains(CAUSE));
    let stage_a = Digester::new(&dir, ragon_digest::MIN_LINES).process("cargo build", output(), Some(101));
    assert_eq!(digest.as_bytes(), stage_a.as_slice(), "off, the async path is stage A to the byte");
}

#[test]
fn the_picked_lines_are_copied_from_the_raw_output_beside_the_mandatory_ones() {
    let dir = home("on");
    let stand_in = StandIn::new(&[Ok("<think>the note explains it</think>\nLINES: 250\nSUMMARY: The ledger's total is an i64 where a u64 is expected. Nothing else failed.")]);
    let digest = run(&digester(&dir, true, &stand_in));
    assert_eq!(stand_in.asked(), 1);
    let prompt = stand_in.prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("Command: cargo build") && prompt.contains(&format!("250: {NOTE}")));
    assert!(digest.contains(&format!("250: {NOTE}")), "{digest}");
    assert!(digest.contains(&format!("100: {CAUSE}")), "the error line stays (C7)");
    assert!(digest.contains("400:    Compiling crate-400 v0.1.0"), "the last lines stay");
    assert!(digest.contains("not verified: The ledger's total is an i64 where a u64 is expected. Nothing else failed."));
    assert!(digest.lines().count() <= ragon_digest::select::MAX_LINES);
    let journal = std::fs::read_to_string(dir.join("digest/journal.jsonl")).unwrap();
    assert!(journal.contains("\"event\":\"model_used\",\"picked\":1"), "{journal}");
}

#[test]
fn a_wrong_format_is_asked_once_more_and_only_a_reply_with_no_valid_number_leaves_stage_a() {
    let stage_a = String::from_utf8(Digester::new(&home("a"), ragon_digest::MIN_LINES).process("cargo build", output(), Some(101))).unwrap();
    let same = |digest: &str| digest.lines().skip(1).eq(stage_a.lines().skip(1));

    let dir = home("retry");
    let stand_in = StandIn::new(&[Ok("The note at line 250 matters."), Ok("LINES: 250\nSUMMARY: A type error.")]);
    let digest = run(&digester(&dir, true, &stand_in));
    assert_eq!(stand_in.asked(), 2);
    assert!(digest.contains(NOTE));

    let dir = home("twice");
    let stand_in = StandIn::new(&[Ok("line 250"), Ok("still line 250"), Ok("LINES: 250\nSUMMARY: x.")]);
    let digest = run(&digester(&dir, true, &stand_in));
    assert_eq!(stand_in.asked(), 2, "one retry, no more");
    assert!(same(&digest), "{digest}");

    let dir = home("range");
    let stand_in = StandIn::new(&[Ok("LINES: 250, 401\nSUMMARY: A type error."), Ok("LINES: 250\nSUMMARY: x.")]);
    let digest = run(&digester(&dir, true, &stand_in));
    assert_eq!(stand_in.asked(), 1, "a number out of range is not asked again");
    assert!(digest.contains(&format!("250: {NOTE}")), "the valid number stands: {digest}");
    assert!(digest.contains("1 line number out of range, dropped"), "{digest}");
    let journal = std::fs::read_to_string(dir.join("digest/journal.jsonl")).unwrap();
    assert!(journal.contains("\"event\":\"model_used\"") && journal.contains("\"dropped\":1"), "{journal}");

    let dir = home("allbad");
    let stand_in = StandIn::new(&[Ok("LINES: 401, 999\nSUMMARY: A type error.")]);
    let digest = run(&digester(&dir, true, &stand_in));
    assert!(same(&digest) && !digest.contains(NOTE), "no valid number: the digest without the model");
    let journal = std::fs::read_to_string(dir.join("digest/journal.jsonl")).unwrap();
    assert!(journal.contains("out of range"), "{journal}");

    let dir = home("silent");
    let stand_in = StandIn::new(&[Err("timed out after 20 s")]);
    assert!(same(&run(&digester(&dir, true, &stand_in))));
}

#[test]
fn the_call_codex_awaits_can_move_between_threads() {
    fn send<T: Send>(_: &T) {}
    let call = ragon_digest::inside("cargo build", output(), Some(101));
    send(&call);
    let dir = home("send");
    let digester = digester(&dir, true, &StandIn::new(&[]));
    send(&digester.process_async("cargo build", output(), Some(101)));
}

/// A model that answers each window's prompt by what it shows, and finishes no answer until every
/// window has been asked: only reading the windows in parallel gets past that.
struct ByWindow {
    windows: usize,
    started: Arc<Mutex<usize>>,
}

impl Selector for ByWindow {
    fn ask<'a>(&'a self, prompt: &'a str) -> Reply<'a> {
        *self.started.lock().unwrap() += 1;
        let reply = if prompt.contains("1003: ") {
            "LINES: 1003, 99999\nSUMMARY: The first window failed."
        } else if prompt.contains("3002: ") {
            "LINES: 3002\nSUMMARY: The second window failed."
        } else {
            "LINES: none\nSUMMARY: Both errors are type errors. Nothing else failed."
        };
        let (started, windows) = (self.started.clone(), self.windows);
        Box::pin(std::future::poll_fn(move |context| {
            if *started.lock().unwrap() < windows {
                context.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Ok(reply.to_string()))
            }
        }))
    }
}

fn long_output() -> Vec<u8> {
    let mut lines: Vec<String> = (1..=5_000).map(|n| format!("   Compiling crate-{n} v0.1.0")).collect();
    lines[999] = "error[E0308]: mismatched types in src/a.rs".to_string();
    lines[1002] = "note: the first window's explanation".to_string();
    lines[2999] = "error[E0308]: mismatched types in src/b.rs".to_string();
    lines[3001] = "note: the second window's explanation".to_string();
    (lines.join("\n") + "\n").into_bytes()
}

#[test]
fn a_very_long_output_is_read_in_windows_in_parallel_and_the_answers_are_merged() {
    // 12-01 answer 13: windows of the output that fit one request each, read in parallel (one
    // simple task each), the picked lines merged; no retelling, as no window can speak for the whole output.
    let big = long_output();
    let lines = ragon_digest::text::lines(&big);
    let windows = ragon_digest::model::windows(&lines);
    assert!((2..=4).contains(&windows.len()), "{} windows", windows.len());
    for window in &windows {
        assert!(window.len() <= ragon_digest::model::PROMPT_LINES);
        assert!(window.windows(2).all(|pair| pair[0] < pair[1]), "sorted");
    }
    let covered = |line: usize| windows.iter().any(|window| window.contains(&line));
    assert!(covered(999) && covered(1002) && covered(2999) && covered(3001) && covered(0) && covered(4_999));
    let one = ragon_digest::model::windows(&ragon_digest::text::lines(&output())).len();
    assert_eq!(one, 1, "an output that fits one request is one window");

    let dir = home("windows");
    let selector = ByWindow { windows: windows.len(), started: Arc::default() };
    let digester = Digester::with_options(&dir, Options { model: true, ..Options::default() }).with_selector(Box::new(selector));
    let mut future = pin!(digester.process_async("cargo build", long_output(), Some(101)));
    let mut context = Context::from_waker(Waker::noop());
    let mut result = None;
    for _ in 0..50 {
        if let Poll::Ready(bytes) = future.as_mut().poll(&mut context) {
            result = Some(bytes);
            break;
        }
    }
    let digest = String::from_utf8(result.expect("every window was asked before any answer was waited for")).unwrap();
    assert!(digest.contains("1003: note: the first window's explanation"), "{digest}");
    assert!(digest.contains("3002: note: the second window's explanation"), "{digest}");
    assert!(!digest.contains("Both errors are type errors."), "no window speaks for the whole output: {digest}");
    assert!(digest.contains("1 line number out of range, dropped"), "{digest}");
    assert!(digest.lines().count() <= ragon_digest::select::MAX_LINES);
}
