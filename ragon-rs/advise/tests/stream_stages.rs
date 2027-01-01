//! A streamed question ends at once at every stage, also while another process holds the locks of the
//! preview (tracker #1729), and a completed answer in the wrong form is asked for once more (#1731).
//!
//! | Stage | skip | killed hook | time over | broken stream |
//! |---|---|---|---|---|
//! | probe | S, open: #1730 | K | T | B |
//! | request, first words, words, metadata, retry | S | K | T | B |
//! | preview lock held, registry held | S | K | T | B |
//! | end: the answer is complete, the display is not | E | the process is gone | D | answered: A |
//!
//! S `a_skip_ends_the_question_at_every_stage`, for the probe `a_skip_ends_a_silent_probe_...`;
//! K `a_killed_hook_leaves_neither_a_question_nor_words_at_every_stage`;
//! T `the_time_budget_ends_the_question_at_every_stage`; B `a_broken_stream_ends_the_question_at_every_stage`;
//! E `a_skip_behind_a_slow_display_discards_the_whole_answer_and_frees_the_pair`;
//! D `a_whole_answer_behind_a_slow_display_respects_the_time_budget`;
//! A `an_answer_goes_on_while_a_lock_of_the_preview_is_held` (its pair hangs up after the last byte).
use ragon_advise::{Env, Event, hook::ask_answer, packet, run_hook, store::Store};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc;
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
const META: &str = "\n{\"verdict\":\"accept\",\"findings\":[],\"next_step\":\"\"}";
const DONE: &str = "data: [DONE]\n\n";
/// Far from every time these tests wait for, so that a wait for the wrong thing is seen.
const LONG: Duration = Duration::from_secs(20);
/// "At once", with room for a busy build machine.
const SOON: Duration = Duration::from_secs(3);

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn words(text: &str) -> String {
    format!("data: {}\n\n", json!({"choices": [{"delta": {"content": text}}]}))
}

fn request(socket: &mut TcpStream) -> String {
    read_request(socket).1
}

fn read_request(socket: &mut TcpStream) -> (String, String) {
    let mut bytes = Vec::new();
    let mut part = [0; 4096];
    loop {
        let read = socket.read(&mut part).unwrap();
        assert!(read > 0, "the request was cut");
        bytes.extend_from_slice(&part[..read]);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| line.to_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                return (text[..end].to_owned(), text[end + 4..].to_owned());
            }
        }
    }
}

fn accept(listener: &TcpListener, within: Duration) -> Option<TcpStream> {
    listener.set_nonblocking(true).unwrap();
    let start = Instant::now();
    while start.elapsed() < within {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                return Some(socket);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => sleep(ms(5)),
            Err(error) => panic!("{error}"),
        }
    }
    None
}

fn send(socket: &mut TcpStream, text: &str) {
    socket.write_all(text.as_bytes()).unwrap();
}

/// Waits for the other side to hang up; how long that took, or `None` when it did not within `limit`.
fn hang_up(socket: &mut TcpStream, limit: Duration) -> Option<Duration> {
    let start = Instant::now();
    while start.elapsed() < limit {
        socket.set_read_timeout(Some(limit)).unwrap();
        match socket.read(&mut [0]) {
            Ok(0) => return Some(start.elapsed()),
            Ok(_) => panic!("more than one question on this connection"),
            Err(error) => match error.kind() {
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => return Some(start.elapsed()),
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => {}
                _ => panic!("{error}"),
            },
        }
    }
    None
}

fn answer_probe(listener: &TcpListener) {
    let mut socket = accept(listener, LONG).expect("a probe");
    request(&mut socket);
    let models = r#"{"data":[{"id":"fixture","state":"ready"}]}"#;
    send(&mut socket, &format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{models}", models.len()));
}

fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

/// A pair that gives these replies, one per request, and returns the questions it was asked.
fn replies(replies: Vec<String>) -> (String, JoinHandle<Vec<String>>) {
    let (listener, url) = listener();
    let worker = thread::spawn(move || {
        answer_probe(&listener);
        let mut asked = Vec::new();
        for reply in &replies {
            // A question that is not repeated is seen by the count, not by a long wait.
            let Some(mut socket) = accept(&listener, ms(1500)) else { return asked };
            let body: Value = serde_json::from_str(&request(&mut socket)).unwrap();
            asked.push(body["messages"][1]["content"].as_str().unwrap().to_owned());
            send(&mut socket, reply);
        }
        assert!(accept(&listener, ms(300)).is_none(), "one question too many");
        asked
    });
    (url, worker)
}

fn env(home: &Path, url: &str, wait: Duration, limited: bool) -> Env {
    let mut env = Env::new(home);
    env.url = Some(url.into());
    env.stream = true;
    env.wait = wait;
    env.probe_timeout = LONG;
    env.set_time_limit(&format!("[features]\nadvisor_time_limit = {limited}").parse().unwrap(), Instant::now());
    env
}

/// The input of a hook whose session failed the same command three times: it asks the advisor.
fn hook_input(home: &Path) -> String {
    let path = home.join("rollout.jsonl");
    let mut items = Vec::new();
    for round in 0..3 {
        let id = round.to_string();
        items.push(json!({"type": "function_call", "call_id": id, "name": "exec_command", "arguments": "{\"cmd\":\"make check\"}"}));
        items.push(json!({"type": "function_call_output", "call_id": id, "output": "Process exited with code 1\nOutput:\nfailed"}));
        if round < 2 {
            items.push(json!({"type": "custom_tool_call", "name": "apply_patch",
                "input": "*** Begin Patch\n*** Update File: fixture\n@@\n-a\n+b\n*** End Patch"}));
        }
    }
    let lines: Vec<String> = items.into_iter().map(|item| json!({"type": "response_item", "payload": item}).to_string()).collect();
    std::fs::write(&path, lines.join("\n")).unwrap();
    json!({"session_id": "s", "transcript_path": path, "cwd": home, "tool_use_id": "2"}).to_string()
}

fn hook(env: &Env) -> Option<String> {
    run_hook(Event::PostToolUse, &hook_input(&env.home), env, &|_, _| String::new())
}

/// The recorded outcome of the one question that was asked.
fn outcome(home: &Path) -> String {
    let calls = std::fs::read_to_string(home.join("calls.jsonl")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    serde_json::from_str::<Value>(&calls).unwrap()["outcome"].as_str().unwrap().to_owned()
}

fn locked(home: &Path, name: &str) -> File {
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(home.join(name)).unwrap();
    file.lock().unwrap();
    file
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    /// The readiness probe is not answered.
    Probe,
    /// The question is sent; no byte came back.
    Request,
    /// The first words came.
    FirstWords,
    /// More words came.
    Words,
    /// The advice line is complete, the JSON line is not.
    Metadata,
    /// The first answer had the wrong form; the second question is not answered.
    Retry,
    /// Words came while another process holds this session's preview.
    DisplayLock,
    /// Words came while another process holds the registry of the previews.
    Registry,
}

const AFTER_THE_PROBE: [Stage; 7] =
    [Stage::Request, Stage::FirstWords, Stage::Words, Stage::Metadata, Stage::DisplayLock, Stage::Registry, Stage::Retry];

/// Brings a question to `stage` and returns the open connection.
fn reach(listener: &TcpListener, stage: Stage) -> TcpStream {
    if stage == Stage::Probe {
        let mut socket = accept(listener, LONG).expect("a probe");
        request(&mut socket);
        return socket;
    }
    answer_probe(listener);
    let mut socket = accept(listener, LONG).expect("a question");
    request(&mut socket);
    match stage {
        Stage::Probe | Stage::Request => {}
        Stage::FirstWords | Stage::DisplayLock | Stage::Registry => send(&mut socket, &format!("{HEAD}{}", words("first"))),
        Stage::Words => send(&mut socket, &format!("{HEAD}{}{}", words("first"), words(" second"))),
        Stage::Metadata => send(&mut socket, &format!("{HEAD}{}{}", words("first"), words("\n{\"verdict\":"))),
        Stage::Retry => {
            send(&mut socket, &format!("{HEAD}{}{}{DONE}", words("first"), words("\n{}")));
            drop(socket);
            socket = accept(listener, SOON).expect("the question asked again");
            request(&mut socket);
        }
    }
    // The hook has read what was sent, and tried to show it.
    sleep(ms(100));
    socket
}

/// Holds, for the whole test, the lock that the stage is about.
fn hold(home: &Path, stage: Stage) -> Option<File> {
    match stage {
        Stage::DisplayLock => Some(locked(home, "s.preview-lock")),
        Stage::Registry => Some(locked(home, "preview-registry.lock")),
        _ => None,
    }
}

fn skipped(stage: Stage, limited: bool, stream: bool) {
    let home = tempfile::tempdir().unwrap();
    let held = hold(home.path(), stage);
    let (listener, url) = listener();
    let mut env = env(home.path(), &url, LONG, limited);
    env.stream = stream;
    if stage == Stage::Probe {
        env.probe_timeout = SOON * 2;
    }
    let skip = env.skip_file.clone();
    let pair = thread::spawn(move || {
        let mut socket = reach(&listener, stage);
        std::fs::write(skip, "").unwrap();
        (Instant::now(), hang_up(&mut socket, SOON))
    });
    let output = hook(&env);
    let end = Instant::now();
    let (pressed, closed) = pair.join().unwrap();
    let returned = end.saturating_duration_since(pressed);
    assert!(closed.is_some(), "{stage:?}, limit {limited}: the pair is still asked after the skip");
    assert!(returned < SOON, "{stage:?}, limit {limited}: the hook returned {returned:?} after the skip");
    assert_eq!((output, outcome(home.path()).as_str()), (None, "skipped"), "{stage:?}, limit {limited}");
    drop(held);
}

#[test]
fn a_skip_ends_the_question_at_every_stage() {
    for stage in AFTER_THE_PROBE {
        for limited in [false, true] {
            skipped(stage, limited, true);
        }
    }
}

#[test]
fn a_skip_ends_a_silent_probe_with_the_time_limit() {
    skipped(Stage::Probe, true, true);
}

#[test]
fn a_skip_ends_a_silent_probe_without_the_time_limit() {
    skipped(Stage::Probe, false, true);
}

#[test]
fn a_skip_ends_a_silent_probe_for_a_whole_reply_with_the_time_limit() {
    skipped(Stage::Probe, true, false);
}

#[test]
fn a_skip_ends_a_silent_probe_for_a_whole_reply_without_the_time_limit() {
    skipped(Stage::Probe, false, false);
}

#[test]
fn the_time_budget_ends_the_question_at_every_stage() {
    for (stage, limited) in AFTER_THE_PROBE.into_iter().flat_map(|stage| [(stage, false), (stage, true)]).chain([(Stage::Probe, true)]) {
        check_timeout_at(stage, limited, Duration::ZERO);
    }
}

#[test]
fn the_time_budget_ends_a_retry_after_slow_setup() {
    check_timeout_at(Stage::Retry, true, ms(1200));
}

fn check_timeout_at(stage: Stage, limited: bool, spent_in_setup: Duration) {
    let home = tempfile::tempdir().unwrap();
    let held = hold(home.path(), stage);
    let (listener, url) = listener();
    // Allow time to reach each stage under load. The hook and socket still have
    // to finish by the configured deadline plus the same scheduling allowance.
    let budget = Duration::from_secs(4);
    let mut env = env(home.path(), &url, budget, limited);
    let began = Instant::now() - spent_in_setup;
    let guard = began + budget + SOON;
    let pair = thread::spawn(move || {
        let mut socket = reach(&listener, stage);
        // An answer after the budget: nobody may take it.
        let closed = hang_up(&mut socket, guard.saturating_duration_since(Instant::now()));
        let _ = socket.write_all(format!("{HEAD}{}{}{DONE}", words("late"), words(META)).as_bytes());
        closed.is_some() && Instant::now() < guard
    });
    env.set_time_limit(&format!("[features]\nadvisor_time_limit = {limited}").parse().unwrap(), began);
    let output = hook(&env).unwrap();
    let took = began.elapsed();
    assert!(took < budget + SOON, "{stage:?}, limit {limited}: {took:?}");
    assert!(!output.contains("late") && output.contains("did not answer"), "{stage:?}, limit {limited}, {took:?}: {output}");
    assert_eq!(outcome(home.path()), "timeout", "{stage:?}, limit {limited}");
    assert!(pair.join().unwrap(), "{stage:?}, limit {limited}: the pair did not disconnect by the deadline");
    drop(held);
}

#[test]
fn a_broken_stream_ends_the_question_at_every_stage() {
    for stage in [Stage::Probe].into_iter().chain(AFTER_THE_PROBE) {
        for limited in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let held = hold(home.path(), stage);
            let (listener, url) = listener();
            let pair = thread::spawn(move || {
                drop(reach(&listener, stage));
                assert!(accept(&listener, ms(300)).is_none(), "{stage:?}: a broken stream is not asked again");
            });
            let began = Instant::now();
            let output = hook(&env(home.path(), &url, LONG, limited));
            assert!(began.elapsed() < SOON, "{stage:?}, limit {limited}: {:?}", began.elapsed());
            pair.join().unwrap();
            let expected = if stage == Stage::Probe { "skipped" } else { "error" };
            assert_eq!(outcome(home.path()), expected, "{stage:?}, limit {limited}");
            // Without the time limit a failed probe is silent, as it is for a whole answer.
            assert_eq!(output.is_some_and(|text| text.contains("did not answer")), stage != Stage::Probe || limited, "{stage:?}");
            drop(held);
        }
    }
}

/// Not a test of its own: the hook process that `a_killed_hook_...` starts and kills.
#[test]
fn killed_hook_process() {
    if let Some(url) = std::env::var_os("STREAM_STAGES_URL") {
        let home = std::env::var_os("STREAM_STAGES_HOME").unwrap();
        hook(&env(Path::new(&home), url.to_str().unwrap(), LONG, true));
    }
}

#[test]
fn a_killed_hook_leaves_neither_a_question_nor_words_at_every_stage() {
    for stage in [Stage::Probe].into_iter().chain(AFTER_THE_PROBE) {
        let home = tempfile::tempdir().unwrap();
        let held = hold(home.path(), stage);
        let (listener, url) = listener();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "killed_hook_process"])
            .env("STREAM_STAGES_URL", &url)
            .env("STREAM_STAGES_HOME", home.path())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut socket = reach(&listener, stage);
        let store = Store::new(home.path());
        if stage == Stage::Words {
            assert_eq!(shown(&store, "first second"), "first second");
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(hang_up(&mut socket, SOON).is_some(), "{stage:?}: the pair is still asked");
        drop(held);
        assert_eq!(store.current_preview("s"), None, "{stage:?}");
    }
}

/// What the session's preview shows, once it is `expected` or the wait is over.
fn shown(store: &Store, expected: &str) -> String {
    let start = Instant::now();
    loop {
        let text = store.current_preview("s").unwrap_or_default();
        if text == expected || start.elapsed() > SOON {
            return text;
        }
        sleep(ms(5));
    }
}

#[test]
fn an_answer_goes_on_while_a_lock_of_the_preview_is_held() {
    for stage in [Stage::DisplayLock, Stage::Registry] {
        let home = tempfile::tempdir().unwrap();
        let held = hold(home.path(), stage);
        let (url, pair) = replies(vec![format!("{HEAD}{}{}{}{DONE}", words("first"), words(" second"), words(META))]);
        // The lock is held until after the hook has returned: only a hook that never waits ends.
        let (done, returned) = mpsc::channel();
        let e = env(home.path(), &url, LONG, true);
        let worker = thread::spawn(move || done.send(hook(&e)).unwrap());
        let output = returned.recv_timeout(SOON).unwrap_or_else(|_| panic!("{stage:?}: the hook waits for the lock"));
        drop(held);
        worker.join().unwrap();
        pair.join().unwrap();
        assert!(output.unwrap().contains("first second"), "{stage:?}");
        assert_eq!(outcome(home.path()), "answered");
    }
}

#[test]
fn words_held_back_by_a_lock_are_shown_when_it_is_free() {
    for stage in [Stage::DisplayLock, Stage::Registry] {
        let home = tempfile::tempdir().unwrap();
        let held = hold(home.path(), stage);
        let (listener, url) = listener();
        let e = env(home.path(), &url, LONG, true);
        let worker = thread::spawn(move || hook(&e));
        let mut socket = reach(&listener, stage);
        let store = Store::new(home.path());
        assert_eq!(store.current_preview("s"), None, "{stage:?}");
        drop(held);
        // The pair says nothing more: the words do not depend on the ones that follow.
        assert_eq!(shown(&store, "first"), "first", "{stage:?}");
        send(&mut socket, &words(" second"));
        assert_eq!(shown(&store, "first second"), "first second", "{stage:?}");
        send(&mut socket, &format!("{}{DONE}", words(META)));
        assert!(worker.join().unwrap().unwrap().contains("first second"));
        assert_eq!(store.current_preview("s"), None);
    }
}

#[test]
fn a_whole_answer_behind_a_slow_display_respects_the_time_budget() {
    for limited in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let (url, pair) = replies(vec![format!("{HEAD}{}{}{}{DONE}", words("first"), words(" second"), words(META))]);
        let mut seen = Vec::new();
        let result = ask_answer(&env(home.path(), &url, ms(800), limited), "q", home.path(), |text| {
            seen.push(text.to_owned());
            sleep(ms(1200));
            Ok(())
        });
        pair.join().unwrap();
        assert!(result.is_err(), "a late answer was taken: {result:?}");
        assert_eq!(seen, ["first"], "words were shown after the budget");
        assert_eq!(outcome(home.path()), "timeout");
    }
}

#[test]
fn a_skip_behind_a_slow_display_discards_the_whole_answer_and_frees_the_pair() {
    let home = tempfile::tempdir().unwrap();
    let (listener, url) = listener();
    let e = env(home.path(), &url, LONG, true);
    let (closed, hung_up) = mpsc::channel();
    let hung_up = std::sync::Mutex::new(hung_up);
    let pair = thread::spawn(move || {
        let mut socket = reach(&listener, Stage::FirstWords);
        closed.send(hang_up(&mut socket, LONG)).unwrap();
    });
    // The display returns only after the pair saw the hang-up.
    let result = ask_answer(&e, "q", home.path(), |_| {
        std::fs::write(&e.skip_file, "")?;
        assert!(hung_up.lock().unwrap().recv_timeout(SOON).expect("the skip waits for the display").is_some());
        Ok(())
    });
    pair.join().unwrap();
    assert_eq!(result.unwrap_err(), "skipped by the user");

    // The same with an answer that is complete before the skip.
    let home = tempfile::tempdir().unwrap();
    let (url, pair) = replies(vec![format!("{HEAD}{}{}{}{DONE}", words("first"), words(" second"), words(META))]);
    let e = env(home.path(), &url, LONG, true);
    let mut seen = Vec::new();
    let result = ask_answer(&e, "q", home.path(), |text| {
        seen.push(text.to_owned());
        std::fs::write(&e.skip_file, "")
    });
    pair.join().unwrap();
    assert_eq!((result.unwrap_err().as_str(), seen), ("skipped by the user", vec!["first".to_owned()]));
}

/// The skip is pressed as a reply leaves the pair, so the reply is there before the next look at the skip.
#[test]
fn a_skip_pressed_just_before_the_last_reply_counts() {
    let whole = json!({"choices": [{"message": {"content": META.trim()}}]}).to_string();
    let whole = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{whole}", whole.len());
    let streamed = format!("{HEAD}{}{}{DONE}", words("first"), words(META));
    let failed = "HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    for (stage, stream, reply) in [
        (Stage::Request, false, whole.as_str()),
        (Stage::Request, false, failed),
        (Stage::Request, true, streamed.as_str()),
        (Stage::Request, true, failed),
        (Stage::Probe, false, failed),
        (Stage::Probe, true, failed),
    ] {
        for limited in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let (listener, url) = listener();
            let mut env = env(home.path(), &url, LONG, limited);
            env.stream = stream;
            let (skip, bytes) = (env.skip_file.clone(), reply.to_owned());
            let pair = thread::spawn(move || {
                let mut socket = reach(&listener, stage);
                std::fs::write(skip, "").unwrap();
                // The question may have ended at the skip already.
                let _ = socket.write_all(bytes.as_bytes());
            });
            let result = ask_answer(&env, "q", home.path(), |_| Ok(()));
            pair.join().unwrap();
            let case = format!("{stage:?}, stream {stream}, limit {limited}: {reply:.20}");
            assert_eq!(result.err().as_deref(), Some("skipped by the user"), "{case}");
            assert!(!env.skip_file.exists(), "{case}: the used skip is not cleared");
        }
    }
}

fn asked_twice(short: bool, first: &str, busy: bool) {
    let home = tempfile::tempdir().unwrap();
    let mut script = vec![format!("{HEAD}{first}{DONE}")];
    if busy {
        script.push("HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into());
    }
    script.push(format!("{HEAD}{}{}{DONE}", words("new advice"), words(META)));
    let (url, pair) = replies(script);
    let mut e = env(home.path(), &url, LONG, true);
    e.short_context = short;
    let mut seen = String::new();
    let result = ask_answer(&e, "q", home.path(), |text| {
        seen.push_str(text);
        Ok(())
    });
    let asked = pair.join().unwrap();
    assert_eq!(result.map(|answer| answer.next_step), Ok("new advice".to_owned()));
    // The person sees the second answer on a line of its own.
    assert_eq!(seen.rsplit('\n').next(), Some("new advice"));
    assert_eq!(asked.len(), if busy { 3 } else { 2 });
    assert_eq!(outcome(home.path()), "answered");
    let added = asked[1].strip_prefix(asked[0].as_str()).expect("the same question, with the request for the form");
    assert!(added.contains("dvice line, then the JSON"), "{added}");
    if short {
        assert!(added.len() <= packet::SHORT_RETRY.len(), "a short packet has no room for this: {added}");
    }
}

#[test]
fn a_completed_answer_in_the_wrong_form_is_asked_for_once_more() {
    let long = words(&format!("advice{META}{}", " ".repeat(3_500)));
    for first in [words("old advice\n{}"), words("old advice"), words("{\"verdict\":\"accept\"}"), long, String::new()] {
        for short in [false, true] {
            asked_twice(short, &first, false);
        }
    }
}

#[test]
fn a_pair_that_still_closes_the_first_answer_gets_the_second_question_again() {
    asked_twice(false, &words("old advice\n{}"), true);
}

#[test]
fn a_second_answer_in_the_wrong_form_ends_the_question() {
    for limited in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let reply = |text: &str| format!("{HEAD}{}{DONE}", words(&format!("{text}\n{{}}")));
        let (url, pair) = replies(vec![reply("one"), reply("two")]);
        let output = hook(&env(home.path(), &url, LONG, limited)).unwrap();
        assert_eq!(pair.join().unwrap().len(), 2);
        assert!(output.contains("did not answer") && !output.contains("two"), "{output}");
        assert_eq!(outcome(home.path()), "invalid");
        let log = std::fs::read_to_string(home.path().join("s.log")).unwrap();
        assert!(log.contains("invalid answer after one retry: two"), "{log}");
    }
}

#[test]
fn the_preview_of_a_second_answer_replaces_the_first() {
    let home = tempfile::tempdir().unwrap();
    let (listener, url) = listener();
    let e = env(home.path(), &url, LONG, true);
    let worker = thread::spawn(move || hook(&e));
    let mut socket = reach(&listener, Stage::Retry);
    let store = Store::new(home.path());
    send(&mut socket, &format!("{HEAD}{}", words("new")));
    assert_eq!(shown(&store, "new"), "new");
    send(&mut socket, &format!("{}{}{DONE}", words(" advice"), words(META)));
    assert!(worker.join().unwrap().unwrap().contains("new advice"));
}


fn check_failed_stage(stream: bool) {
    let home = tempfile::tempdir().unwrap();
    let body = r#"{"error":"the stage program exited 1"}"#;
    let reply = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    let (url, pair) = replies(vec![reply.clone(), reply]);
    let mut env = env(home.path(), &url, LONG, false);
    env.stream = stream;
    env.queue_wait = Duration::from_secs(2);
    let _ = hook(&env);
    assert_eq!(pair.join().unwrap().len(), 1, "a failed stage was retried");
    assert_eq!(outcome(home.path()), "error");
    let log = std::fs::read_to_string(home.path().join("s.log")).unwrap();
    assert!(log.contains("engine error: the stage program exited 1"), "{log}");
}

#[test]
fn a_failed_whole_answer_is_logged_without_retrying() {
    check_failed_stage(false);
}

#[test]
fn a_failed_streamed_answer_is_logged_without_retrying() {
    check_failed_stage(true);
}

fn check_incomplete_reasoning(stream: bool, as_event: bool) {
    let home = tempfile::tempdir().unwrap();
    // Only the reason code is public. A peer's diagnostic must never become the notice.
    let body = r#"{"reason":"incomplete_reasoning","error":"private stage output"}"#;
    let reply = if as_event {
        format!("{HEAD}data: {body}\n\n")
    } else {
        format!("HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
    };
    let (url, pair) = replies(vec![reply]);
    let mut env = env(home.path(), &url, LONG, true);
    env.stream = stream;
    let output = hook(&env);
    assert_eq!(pair.join().unwrap().len(), 1);
    let log = std::fs::read_to_string(home.path().join("s.log")).unwrap();
    let message = "The advisor was still reasoning when its response ended.";
    assert!(log.contains(message) && !log.contains("private stage output"), "{log}");
    let notice: Value = serde_json::from_str(&output.expect("a notice")).unwrap();
    assert_eq!(notice, json!({"systemMessage": message}));
    assert_eq!(outcome(home.path()), "error");
}

#[test]
fn the_hook_explains_unclosed_reasoning_in_a_whole_answer() {
    check_incomplete_reasoning(false, false);
}

#[test]
fn the_stream_client_explains_unclosed_reasoning_in_a_refusal() {
    check_incomplete_reasoning(true, false);
}

#[test]
fn the_stream_client_explains_unclosed_reasoning_after_headers() {
    check_incomplete_reasoning(true, true);
}

#[test]
fn a_busy_stage_still_reports_busy_with_either_client() {
    for stream in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let body = r#"{"error":"busy"}"#;
        let reply = format!("HTTP/1.1 429 Too Many Requests\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let (url, pair) = replies(vec![reply]);
        let mut env = env(home.path(), &url, LONG, false);
        env.queue_wait = Duration::ZERO;
        env.stream = stream;
        let failure = ask_answer(&env, "q", home.path(), |_| Ok(())).unwrap_err();
        assert_eq!(failure, "advisor busy: queue wait limit reached");
        assert_eq!(pair.join().unwrap().len(), 1);
        assert_eq!(outcome(home.path()), "skipped");
    }
}

/// A front that says at `/v1/models` how far the load for a question is, as the pair's front does: it
/// loads for `loading` after the question came, then takes `answering` for the answer.
fn loading_front(loading: Duration, answering: Duration, other_loaded: bool) -> String {
    let (listener, url) = listener();
    let state = std::sync::Arc::new(std::sync::Mutex::new((None::<String>, "idle")));
    thread::spawn(move || {
        for socket in listener.incoming() {
            let (mut socket, state) = (socket.unwrap(), state.clone());
            thread::spawn(move || {
                let (head, request_body) = read_request(&mut socket);
                let consult = head.lines().filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("x-ragon-advisor-consult"))
                    .map(|(_, value)| value.trim().to_owned());
                let body = if head.starts_with("POST ") {
                    *state.lock().unwrap() = (consult.clone(), "loading");
                    sleep(loading);
                    *state.lock().unwrap() = (consult, "loaded");
                    sleep(answering);
                    *state.lock().unwrap() = (None, "idle");
                    if serde_json::from_str::<serde_json::Value>(&request_body).unwrap()["stream"] == true {
                        let _ = write!(socket, "{HEAD}{}{DONE}", words(&format!("Advice.{META}")));
                        return;
                    }
                    json!({"choices": [{"message": {"content": META.trim()}}]})
                } else {
                    let state = state.lock().unwrap();
                    let mut model = json!({"id": "fixture", "state": "ready", "consult_load": true});
                    if consult.is_some() && consult == state.0 {
                        model["consult"] = json!(consult);
                        model["load"] = json!(state.1);
                    } else if other_loaded || consult.is_none() {
                        // An old or differently routed answer can describe someone else's load.
                        model["load"] = json!(if other_loaded { "loaded" } else { state.1 });
                    }
                    json!({"data": [model]})
                }
                .to_string();
                let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            });
        }
    });
    url
}

/// Asks by hand with the time limit on and an answer limit of 2 s; also what was shown meanwhile.
fn ask_a_loading_front(loading: Duration, answering: Duration, other_loaded: bool, stream: bool) -> (bool, Duration, String) {
    let home = tempfile::tempdir().unwrap();
    let mut env = env(home.path(), &loading_front(loading, answering, other_loaded), ms(2000), true);
    env.stream = stream;
    let (mut shown, began) = (String::new(), Instant::now());
    let answered = ask_answer(&env, "q", home.path(), |text| {
        shown.push_str(text);
        Ok(())
    });
    (answered.is_ok(), began.elapsed(), shown)
}

#[test]
fn the_time_to_answer_starts_once_the_pair_has_loaded() {
    let (answered, took, shown) = ask_a_loading_front(ms(3500), ms(300), false, false);
    assert!(answered, "a load of 3.5 s and an answer of 0.3 s under a limit of 2 s to answer: ended after {took:?}");
    assert!(shown.contains("loading"), "the load is not said: {shown:?}");
}

#[test]
fn a_load_that_outlasts_its_limit_ends_the_question() {
    let home = tempfile::tempdir().unwrap();
    let mut env = env(home.path(), &loading_front(LONG, ms(100), false), ms(1000), true);
    env.load_limit = ms(2500);
    env.stream = false;
    let began = Instant::now();
    assert!(ask_answer(&env, "q", home.path(), |_| Ok(())).is_err());
    let took = began.elapsed();
    assert!(took >= ms(2000) && took < ms(2500) + SOON, "{took:?}");
    // The hook's own timeout holds the load and the answer behind it.
    assert_eq!(env.hook_timeout_secs(), 33);
}

#[test]
fn an_answer_that_outlasts_its_limit_after_the_load_ends_the_question() {
    let (answered, took, _) = ask_a_loading_front(ms(1000), LONG, false, false);
    assert!(!answered && took >= ms(2000) && took < ms(3000) + SOON, "{took:?}");
}

#[test]
fn an_overlapping_consults_load_cannot_start_this_streams_answer_clock() {
    let (answered, took, shown) = ask_a_loading_front(ms(3500), ms(300), true, true);
    assert!(answered, "another consult was already loaded; this stream ended after {took:?}");
    assert!(shown.contains("loading"), "{shown:?}");
}

#[test]
fn an_overlapping_consults_load_cannot_start_this_completion_answer_clock() {
    let (answered, took, shown) = ask_a_loading_front(ms(3500), ms(300), true, false);
    assert!(answered, "another consult was already loaded; this completion ended after {took:?}");
    assert!(shown.contains("loading"), "{shown:?}");
}
