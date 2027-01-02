//! ADV-T1, ADV-T2 and ADV-T3 of specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md, against the stub advisor,
//! plus the gate rules (rulings 74, 78), the packet order, fail-open and the local call record.
use ragon_advise::stub::{Mode, Stub};
use ragon_advise::{Env, Event, run_hook, run_hook_finding};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Box_ {
    dir: PathBuf,
    env: Env,
}

fn session_box(stub: &Stub) -> Box_ {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("ragon-advise-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut env = Env::new(&dir.join("advisor"));
    env.url = Some(stub.url());
    env.wait = Duration::from_millis(900);
    env.queue_wait = Duration::from_millis(300);
    env.probe_timeout = Duration::from_millis(400);
    Box_ { dir, env }
}

fn user(text: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}}).to_string()
}
fn assistant(text: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}}).to_string()
}
fn call(id: &str, cmd: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "function_call", "name": "exec_command", "call_id": id, "arguments": json!({"cmd": cmd}).to_string()}}).to_string()
}
fn output(id: &str, code: i64, text: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": id,
        "output": format!("Process exited with code {code}\nOutput:\n{text}")}})
    .to_string()
}
/// What Codex records as a command ends, before the command's hook runs.
fn ended(id: &str, code: i64, text: &str) -> String {
    json!({"type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "CommandExecution", "id": id,
        "command": ["bash", "-lc", "x"], "status": if code == 0 { "completed" } else { "failed" }, "aggregated_output": text, "exit_code": code}}})
    .to_string()
}
fn patch(file: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "call_id": "p",
        "input": format!("*** Begin Patch\n*** Update File: {file}\n@@\n-a\n+b\n*** End Patch")}})
    .to_string()
}

/// A rollout of `fails` failed runs of the same test, with a patch between them.
fn failing_rollout(fails: usize) -> Vec<String> {
    let mut lines = vec![user("make the parser handle empty input")];
    for n in 0..fails {
        lines.push(call(&format!("c{n}"), "pytest tests/test_parser.py"));
        lines.push(output(&format!("c{n}"), 1, "FAILED tests/test_parser.py::test_empty"));
        if n + 1 < fails {
            lines.push(patch("src/parser.py"));
        }
    }
    lines
}

/// The call that ran last: the one Codex runs the hook for.
fn last_call(lines: &[String]) -> Value {
    let records = lines.iter().rev().map(|line| serde_json::from_str::<Value>(line).unwrap());
    let calls = records.filter(|record| record["payload"]["type"] == "function_call");
    calls.map(|record| record["payload"]["call_id"].clone()).next().unwrap_or(Value::Null)
}

fn hook(b: &Box_, event: Event, lines: &[String], active: bool) -> Option<String> {
    let path = b.dir.join("rollout.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "stop_hook_active": active, "tool_use_id": last_call(lines)});
    run_hook(event, &input.to_string(), &b.env, &|_, _| "ledger: src/parser.py changed".to_string())
}

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join("advisor").join(name)).unwrap_or_default()
}
fn session_log(b: &Box_) -> Vec<String> {
    read(&b.dir, "s1.log").lines().map(str::to_string).collect()
}
fn calls(b: &Box_) -> Vec<Value> {
    read(&b.dir, "calls.jsonl").lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

const ADVICE: &str = r#"{"verdict":"revise","findings":[{"file":"src/parser.py","line":12,"text":"an empty string reaches split() and yields one empty token"}],"next_step":"return early when the input is empty"}"#;

#[test]
fn oversized_rollout_skips_even_when_the_prefix_would_trigger_a_consult() {
    use std::io::Write;

    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);
    let path = b.dir.join("rollout.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(file, "{}", failing_rollout(3).join("\n")).unwrap();
    file.set_len(16 * 1024 * 1024 + 1).unwrap();
    drop(file);
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "tool_use_id": "c2"});

    for event in [Event::PostToolUse, Event::PostToolUse, Event::Stop] {
        assert_eq!(run_hook(event, &input.to_string(), &b.env, &|_, _| String::new()), None);
    }
    assert!(stub.requests().is_empty());
    assert!(calls(&b).is_empty());
    let log = session_log(&b);
    assert_eq!(log.len(), 1);
    assert!(log[0].ends_with("transcript skipped advisor transcript exceeds the 16 MiB size limit"));
}

#[test]
fn packet_over_budget_with_verbatim_user_text_skips_the_consult() {
    stuck_over_budget("");
}

#[test]
fn advisor_time_limit_stuck_packet_over_budget_shows_the_size_reason() {
    stuck_over_budget("[features]\nadvisor_time_limit = true");
}

fn stuck_over_budget(setting: &str) {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    set_limit(&mut b, setting);
    b.env.cap_chars = 512;
    let mut lines = failing_rollout(3);
    lines[0] = user(&"é".repeat(1_000));
    assert_size_notice(hook(&b, Event::PostToolUse, &lines, false));
    let records = calls(&b);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["outcome"], "skipped");
    assert_eq!(records[0]["kind"], "stuck");
    assert_eq!(records[0]["round"], 1);
    let log = session_log(&b);
    assert_eq!(log.len(), 1);
    assert!(log[0].ends_with("stuck skipped advisor packet exceeds the size limit"));

    lines.push(call("retry", "pytest tests/test_parser.py"));
    lines.push(output("retry", 1, "still failing"));
    assert_eq!(hook(&b, Event::PostToolUse, &lines, false), None);
    assert_eq!(calls(&b), records);
    assert_eq!(session_log(&b), log);
    assert!(stub.requests().is_empty());
}

fn git(dir: &Path, args: &[&str]) {
    assert!(std::process::Command::new("git").args(args).current_dir(dir).status().unwrap().success());
}

#[test]
fn verdict_packet_over_budget_does_not_retry_the_same_diff() {
    verdict_over_budget("");
}

#[test]
fn advisor_time_limit_verdict_packet_over_budget_shows_the_size_reason() {
    verdict_over_budget("[features]\nadvisor_time_limit = true");
}

fn verdict_over_budget(setting: &str) {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    set_limit(&mut b, setting);
    b.env.cap_chars = 512;
    git(&b.dir, &["init", "--quiet"]);
    let path = b.dir.join("tracked.txt");
    std::fs::write(&path, "original\n").unwrap();
    git(&b.dir, &["add", "--", "tracked.txt"]);
    std::fs::write(&path, "changed\n").unwrap();
    let lines = [user(&"é".repeat(1_000)), patch("tracked.txt"), assistant("Fixed.")];

    assert_size_notice(hook(&b, Event::Stop, &lines, false));
    let records = calls(&b);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["kind"], "verdict");
    assert_eq!(records[0]["outcome"], "skipped");
    let log = session_log(&b);
    assert_eq!(log.len(), 1);
    assert!(log[0].ends_with("verdict skipped advisor packet exceeds the size limit"));

    b.env.cap_chars = Env::new(&b.env.home).cap_chars;
    assert_eq!(hook(&b, Event::Stop, &lines, false), None);
    assert_eq!(calls(&b), records);
    assert_eq!(session_log(&b), log);
    assert!(stub.requests().is_empty());
}

#[test]
fn hook_sends_both_ends_of_a_large_git_diff() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    git(&b.dir, &["init", "--quiet"]);
    let path = b.dir.join("large.txt");
    std::fs::write(&path, "original\n").unwrap();
    git(&b.dir, &["add", "--", "large.txt"]);
    std::fs::write(&path, format!("first marker\n{}\nlast marker\n", "é".repeat(50_000))).unwrap();

    hook(&b, Event::PostToolUse, &failing_rollout(3), false);
    let requests = stub.requests();
    let request = requests.iter().find(|r| r.path == "/v1/chat/completions").unwrap();
    let body: Value = serde_json::from_str(&request.body).unwrap();
    let packet = body["messages"][1]["content"].as_str().unwrap();
    assert!(packet.contains("+first marker"));
    assert!(packet.contains("characters cut ...]"));
    assert!(packet.contains("+last marker"));
    assert!(!packet.contains(&"é".repeat(40_001)));
}

/// Bug #1479: the commit the first hook of a session sees stays the session's start, so the first consult's
/// diff holds what the agent has committed meanwhile. At the verdict level the hook after a tool asks nothing
/// and still keeps the start.
#[test]
fn the_first_hook_keeps_the_commit_the_session_started_at() {
    use ragon_advise::hook::Level;
    let verdict = vec![user("change the file"), patch("tracked.txt"), assistant("Done.")];
    for (level, event, lines) in [(Level::Auto, Event::PostToolUse, failing_rollout(3)), (Level::Verdict, Event::Stop, verdict)] {
        let stub = Stub::start(Mode::Normal, vec![]);
        let mut b = session_box(&stub);
        b.env.level = level;
        let commit = |text: &str| {
            std::fs::write(b.dir.join("tracked.txt"), text).unwrap();
            git(&b.dir, &["add", "--", "tracked.txt"]);
            git(&b.dir, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "x"]);
        };
        git(&b.dir, &["init", "--quiet"]);
        commit("original\n");
        assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(1), false), None);
        commit("committed by the agent\n");
        assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(1), false), None);
        assert_eq!(stub.completions(), 0);

        hook(&b, event, &lines, false);
        let requests = stub.requests();
        let request = requests.iter().find(|r| r.path == "/v1/chat/completions").unwrap_or_else(|| panic!("{event:?}: no consult"));
        let body: Value = serde_json::from_str(&request.body).unwrap();
        let packet = body["messages"][1]["content"].as_str().unwrap();
        assert!(packet.contains("+committed by the agent"), "{event:?}: {packet}");
    }
}

/// The agent can write `.git/config` and `.gitattributes`, and the hooks run outside the sandbox:
/// neither hook may start a program the checkout names, and the packet still carries git's own diff.
#[cfg(unix)]
#[test]
fn hooks_start_no_program_the_checkout_config_names() {
    use std::os::unix::fs::PermissionsExt;
    let stuck = failing_rollout(3);
    let verdict = vec![user("change the file"), patch("tracked.txt"), assistant("Done.")];
    for (event, lines) in [(Event::PostToolUse, &stuck), (Event::Stop, &verdict)] {
        let stub = Stub::start(Mode::Normal, vec![]);
        let b = session_box(&stub);
        git(&b.dir, &["init", "--quiet"]);
        std::fs::write(b.dir.join("tracked.txt"), "original\n").unwrap();
        std::fs::write(b.dir.join(".gitattributes"), "tracked.txt diff=evil filter=evil\n").unwrap();
        std::fs::write(b.dir.join("plain.txt"), "original\n").unwrap(); // no attribute: diff.external's file
        git(&b.dir, &["add", "--", "tracked.txt", "plain.txt", ".gitattributes"]);
        git(&b.dir, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "start"]);
        std::fs::write(b.dir.join("tracked.txt"), "changed by the agent\n").unwrap();
        std::fs::write(b.dir.join("plain.txt"), "plain change\n").unwrap();
        let bin = b.dir.join(".git/programs");
        std::fs::create_dir(&bin).unwrap();
        for key in ["diff.external", "diff.evil.command", "filter.evil.clean", "core.fsmonitor"] {
            let script = bin.join(key);
            std::fs::write(&script, format!("#!/bin/sh\n: >'{}/{key}.ran'\n", bin.display())).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            git(&b.dir, &["config", key, script.to_str().unwrap()]);
        }

        hook(&b, event, lines, false);
        let ran: Vec<_> = std::fs::read_dir(&bin).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n.ends_with(".ran")).collect();
        assert!(ran.is_empty(), "the {event:?} hook started {ran:?}");
        let requests = stub.requests();
        let request = requests.iter().find(|r| r.path == "/v1/chat/completions").expect("a consult");
        let body: Value = serde_json::from_str(&request.body).unwrap();
        let packet = body["messages"][1]["content"].as_str().unwrap();
        assert!(packet.contains("+changed by the agent") && packet.contains("+plain change"), "{event:?}: {packet}");
    }
}

fn stuck_ok(out: &Option<String>) -> String {
    let value: Value = serde_json::from_str(out.as_deref().expect("hook output")).unwrap();
    assert_eq!(value["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    value["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
}

// ---- ADV-T1: no consult waits beyond its limit plus 30 seconds, for each kind -------------------

#[test]
fn adv_t1_a_stub_that_never_answers_ends_a_stuck_consult_at_the_limit() {
    let stub = Stub::start(Mode::Never, vec![]);
    let b = session_box(&stub);
    let started = Instant::now();
    let out = hook(&b, Event::PostToolUse, &failing_rollout(3), false);
    let took = started.elapsed();
    assert_eq!(out, None, "fail-open: no output");
    assert!(took >= b.env.wait && took < b.env.wait + Duration::from_secs(30), "took {took:?}");
    assert_eq!(stub.completions(), 1, "the call was made and never answered");
    assert_eq!(b.env.hook_timeout_secs(), b.env.wait.as_secs() + 30);
}

#[test]
fn adv_t1_a_stub_that_never_answers_ends_a_verdict_consult_at_the_limit() {
    let stub = Stub::start(Mode::Never, vec![]);
    let b = session_box(&stub);
    let lines = vec![user("add the flag"), patch("src/cli.py"), call("t", "pytest"), output("t", 0, "1 passed"), assistant("Done.")];
    let started = Instant::now();
    let out = hook(&b, Event::Stop, &lines, false);
    let took = started.elapsed();
    assert_eq!(out, None);
    assert!(took >= b.env.wait && took < b.env.wait + Duration::from_secs(30), "took {took:?}");
    assert_eq!(stub.completions(), 1);
}

#[test]
fn the_default_limits_are_three_minutes_and_twenty_for_a_background_task() {
    assert_eq!(Env::new(Path::new("/x")).wait, Duration::from_secs(180));
    assert_eq!(Env::new(Path::new("/x")).hook_timeout_secs(), 210);
}

// ---- ADV-T2: every skip and every timeout writes one line with the reason -----------------------

#[test]
fn adv_t2_a_timeout_is_one_log_line_and_one_call_record() {
    let stub = Stub::start(Mode::Never, vec![]);
    let b = session_box(&stub);
    hook(&b, Event::PostToolUse, &failing_rollout(3), false);
    let log = session_log(&b);
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].contains("stuck timeout") && log[0].contains("wait limit"), "{log:?}");
    let records = calls(&b);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["outcome"], "timeout");
    assert!(records[0]["ms"].as_u64().unwrap() >= 800);
}

#[test]
fn adv_t2_each_skip_has_its_line_and_its_reason() {
    let cases: Vec<(Mode, &str)> = vec![
        (Mode::Dead, "not answering the probe"),
        (Mode::Loading, "model not ready (loading)"),
        (Mode::Busy, "advisor busy"),
    ];
    for (mode, reason) in cases {
        let stub = Stub::start(mode, vec![]);
        let b = session_box(&stub);
        let started = Instant::now();
        assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        let log = session_log(&b);
        assert_eq!(log.len(), 1, "{mode:?}: {log:?}");
        assert!(log[0].contains("skipped") && log[0].contains(reason), "{mode:?}: {log:?}");
        assert_eq!(calls(&b)[0]["outcome"], "skipped");
    }
}

#[test]
fn adv_t2_the_skip_key_ends_the_wait_at_once() {
    let stub = Stub::start(Mode::Never, vec![]);
    let mut b = session_box(&stub);
    b.env.wait = Duration::from_secs(60);
    let skip = b.env.skip_file.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        let _ = std::fs::create_dir_all(skip.parent().unwrap());
        std::fs::write(skip, "").unwrap();
    });
    let started = Instant::now();
    assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    assert!(session_log(&b)[0].contains("skipped by the user"));
}

/// What the terminal's key does (#1371), against a hook that waits: with no file, and with one left
/// from before the hook, which alone is no skip.
#[test]
fn adv_t2_the_key_s_own_write_ends_the_wait_also_over_an_old_file() {
    for old in [false, true] {
        let stub = Stub::start(Mode::Never, vec![]);
        let mut b = session_box(&stub);
        b.env.wait = Duration::from_secs(20);
        let home = b.dir.join("codex home");
        let file = ragon_advise::skip_file(&|name| (name == "CODEX_HOME").then(|| home.to_string_lossy().into_owned()));
        assert_eq!(file, home.join("advisor").join("skip"));
        b.env.skip_file = file.clone();
        if old {
            ragon_advise::press_skip(&file).unwrap();
        }
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            ragon_advise::press_skip(&file).unwrap();
        });
        let started = Instant::now();
        assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None);
        assert!(started.elapsed() >= Duration::from_millis(300), "the old file is no skip");
        assert!(started.elapsed() < Duration::from_secs(10), "old {old}: {:?}", started.elapsed());
        assert!(session_log(&b)[0].contains("skipped by the user"), "old {old}: {:?}", session_log(&b));
    }
}

/// The hook finds the node, writes the ledger and runs git before it asks. A skip pressed in that
/// time counts, and then nothing is sent. The file is made by the step itself: no clock decides.
#[test]
fn adv_t2_a_skip_pressed_before_the_request_counts() {
    for pressed_in in ["the search", "the ledger"] {
        let stub = Stub::start(Mode::Never, vec![]);
        let mut b = session_box(&stub);
        b.env.wait = Duration::from_secs(5);
        std::fs::create_dir_all(b.env.skip_file.parent().unwrap()).unwrap();
        let skip = b.env.skip_file.clone();
        let press = |step: &str| if step == pressed_in { std::fs::write(&skip, "").unwrap() };
        let path = b.dir.join("rollout.jsonl");
        std::fs::write(&path, failing_rollout(3).join("\n")).unwrap();
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "tool_use_id": "c2"}).to_string();
        let find = |_: &mut Env| press("the search");
        let ledger = |_: &str, _: &Path| { press("the ledger"); String::new() };
        assert_eq!(run_hook_finding(Event::PostToolUse, &input, &b.env, &find, &ledger), None);
        let log = session_log(&b);
        assert!(log.len() == 1 && log[0].contains("skipped by the user"), "pressed in {pressed_in}: {log:?}");
        assert!(stub.requests().is_empty(), "pressed in {pressed_in}: nothing is asked any more");
        assert!(!b.env.skip_file.exists(), "a used skip does not end the next consult");
    }
}

/// A skip left over from before this hook (pressed as the last consult ended) is not this one's.
#[test]
fn adv_t2_a_skip_from_before_the_hook_does_not_end_the_consult() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let mut b = session_box(&stub);
    b.env.wait = Duration::from_secs(60);
    b.env.probe_timeout = Duration::from_secs(30);
    std::fs::create_dir_all(b.env.skip_file.parent().unwrap()).unwrap();
    std::fs::write(&b.env.skip_file, "").unwrap();
    assert!(stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false)).contains("src/parser.py:12"));
}

/// Pressed when nobody waited: it ends no later consult, stays one file, and goes with the old session files.
#[test]
fn a_press_that_nobody_takes_ends_no_later_consult_and_does_not_pile_up() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into(), ADVICE.into(), ADVICE.into()]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    b.env.skip_file = ragon_advise::session_skip_file(&b.env.skip_file, "s1");
    let left = || {
        let names = std::fs::read_dir(&b.env.home).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names.filter(|name| name.starts_with("skip")).collect::<Vec<_>>()
    };
    ragon_advise::press_skip(&b.env.skip_file).unwrap();
    assert!(stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false)).contains("src/parser.py:12"));
    assert_eq!(left(), ["skip-s1"], "it may be the skip of another hook");
    assert!(stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(4), false)).contains("src/parser.py:12"));
    ragon_advise::press_skip(&b.env.skip_file).unwrap();
    let next_turn = [failing_rollout(4), turn_lines()].concat();
    assert!(hook(&b, Event::Stop, &next_turn, false).expect("the review is not skipped").contains("src/parser.py:12"));
    assert_eq!(left(), ["skip-s1"]);
    ragon_advise::store::Store::new(&b.env.home).prune(Duration::ZERO);
    assert!(left().is_empty());
}

#[test]
fn a_hook_that_did_not_see_a_press_leaves_the_file() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into(), ADVICE.into()]);
    let older = session_box(&stub);
    let mut newer = session_box(&stub);
    newer.env.skip_file = older.env.skip_file.clone();

    let lines = failing_rollout(3);
    let path = older.dir.join("rollout.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": older.dir, "tool_use_id": "c2"});

    // The older hook has already taken its snapshot when its ledger runs. Hold it there while
    // the newer hook starts and finishes with the press already present in its own snapshot.
    let survived_newer = std::cell::Cell::new(false);
    let ledger = |_: &str, _: &Path| {
        ragon_advise::press_skip(&older.env.skip_file).unwrap();
        let reply = hook(&newer, Event::PostToolUse, &lines, false);
        assert!(stuck_ok(&reply).contains("src/parser.py:12"), "the press predates the newer hook");
        survived_newer.set(older.env.skip_file.exists());
        String::new()
    };

    let reply = run_hook(Event::PostToolUse, &input.to_string(), &older.env, &ledger);
    assert!(survived_newer.get(), "the newer hook removed a press belonging to the older hook");
    assert_eq!(reply, None, "the older hook must take the press");
    assert!(session_log(&older).iter().any(|line| line.contains("skipped by the user")));
    assert!(!older.env.skip_file.exists(), "the hook that used the press removes it");
}

#[test]
fn adv_t2_an_invalid_answer_is_retried_once_and_the_raw_answer_is_logged() {
    let stub = Stub::start(Mode::Normal, vec!["not json at all".into(), "still {broken".into()]);
    let b = session_box(&stub);
    assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None);
    assert_eq!(stub.completions(), 2);
    let log = session_log(&b);
    assert!(log[0].contains("invalid") && log[0].contains("still {broken"), "{log:?}");
}

#[test]
fn an_invalid_answer_then_a_valid_one_is_used() {
    let stub = Stub::start(Mode::Normal, vec!["oops".into(), ADVICE.into()]);
    let b = session_box(&stub);
    let context = stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false));
    assert!(context.contains("src/parser.py:12") && context.contains("return early"));
    assert_eq!(stub.completions(), 2);
}

// ---- ADV-T3: a revise verdict blocks at most once per turn ---------------------------------------

fn turn_lines() -> Vec<String> {
    vec![user("add the flag"), patch("src/cli.py"), call("t", "pytest"), output("t", 0, "1 passed"), assistant("Done, the flag works.")]
}

#[test]
fn adv_t3_revise_blocks_once_and_the_second_stop_passes() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", "src/cli.py")]);
    let b = session_box(&stub);
    let first = hook(&b, Event::Stop, &turn_lines(), false).expect("the first revise blocks");
    let value: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(value["decision"], "block");
    assert!(value["reason"].as_str().unwrap().contains("you may reject it"));
    // Codex's second stop of the turn arrives with stop_hook_active set.
    assert_eq!(hook(&b, Event::Stop, &turn_lines(), true), None);
    // And a stop in the same turn without the flag is not blocked or reviewed again either.
    assert_eq!(hook(&b, Event::Stop, &turn_lines(), false), None);
    assert_eq!(stub.completions(), 1);
}

/// A stop as Codex sends it, with the id of its turn.
fn stop(b: &Box_, lines: &[String], turn: &str) -> Option<String> {
    let path = b.dir.join("rollout.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let input = json!({"session_id": "s1", "turn_id": turn, "transcript_path": path, "cwd": b.dir, "stop_hook_active": false});
    run_hook(Event::Stop, &input.to_string(), &b.env, &|_, _| "ledger: src/parser.py changed".to_string())
}

#[test]
fn a_turn_is_sent_back_once_also_after_a_message_of_codexs_own() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", "src/cli.py")]);
    let b = session_box(&stub);
    let mut lines = turn_lines();
    assert!(stop(&b, &lines, "turn-1").expect("the first revise blocks").contains("block"));
    lines.extend([user("<subagent_notification>{}</subagent_notification>"), patch("src/cli.py"), assistant("Done, fixed.")]);
    assert_eq!(stop(&b, &lines, "turn-1"), None);
    assert_eq!(stub.completions(), 1);
}

#[test]
fn a_new_turn_does_not_inherit_the_block_of_the_one_before() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", "src/cli.py"); 2]);
    let b = session_box(&stub);
    let mut lines = turn_lines();
    assert!(stop(&b, &lines, "turn-1").is_some());
    // Codex went on by itself and recorded no message for it.
    lines.extend([patch("src/cli.py"), assistant("Done, the next part works.")]);
    assert!(stop(&b, &lines, "turn-2").expect("a turn of its own").contains("block"));
    assert_eq!(stub.completions(), 2);
}

/// A state of an earlier build names the turn by its newest message only.
#[test]
fn a_block_that_an_earlier_build_saved_still_counts() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", "src/cli.py")]);
    let b = session_box(&stub);
    std::fs::create_dir_all(b.dir.join("advisor")).unwrap();
    std::fs::write(b.dir.join("advisor/s1.state.json"), r#"{"head":"","consult_at":1,"commands":{},"blocked_turns":[0]}"#).unwrap();
    assert_eq!(stop(&b, &turn_lines(), "turn-1"), None);
    assert_eq!(stub.completions(), 0);
}

fn turn_marker(kind: &str, id: &str) -> String {
    json!({"type": "event_msg", "payload": {"type": kind, "turn_id": id}}).to_string()
}

fn review_box() -> (Stub, Box_) {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", "src/cli.py"); 3]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    (stub, b)
}

#[test]
fn an_idless_stop_replay_after_a_refresh_keeps_the_recorded_block() {
    let (stub, b) = review_box();
    let mut lines = turn_lines();
    lines.insert(0, turn_marker("task_started", "one"));
    assert!(hook(&b, Event::Stop, &lines, false).is_some());
    lines.extend([user("<environment_context>docs</environment_context>"), patch("src/cli.py")]);
    assert_eq!(hook(&b, Event::Stop, &lines, false), None);
    assert_eq!(stub.completions(), 1);
}

#[test]
fn an_idless_replay_uses_the_same_identity_as_the_callback() {
    let (stub, b) = review_box();
    let mut lines = turn_lines();
    lines.insert(0, turn_marker("turn_started", "one"));
    assert!(stop(&b, &lines, "one").is_some());
    lines.push(patch("src/cli.py"));
    assert_eq!(hook(&b, Event::Stop, &lines, false), None);
    assert_eq!(stub.completions(), 1);
}

#[test]
fn an_idless_new_turn_with_the_same_message_gets_its_review() {
    let (stub, b) = review_box();
    let mut lines = turn_lines();
    lines.insert(0, turn_marker("task_started", "one"));
    assert!(hook(&b, Event::Stop, &lines, false).is_some());
    lines.extend([turn_marker("task_started", "two"), patch("src/cli.py")]);
    assert!(hook(&b, Event::Stop, &lines, false).is_some(), "the second turn changed a file");
    assert_eq!(stub.completions(), 2);
}

#[test]
fn a_legacy_index_is_bound_only_to_its_first_identified_turn() {
    let (stub, b) = review_box();
    std::fs::create_dir_all(&b.env.home).unwrap();
    std::fs::write(b.env.home.join("s1.state.json"), r#"{"head":"","consult_at":1,"commands":{},"blocked_turns":[0]}"#).unwrap();
    let mut lines = turn_lines();
    assert_eq!(stop(&b, &lines, "one"), None);
    lines.push(patch("src/cli.py"));
    assert_eq!(stop(&b, &lines, "one"), None);
    assert!(stop(&b, &lines, "two").is_some(), "the old index belonged to turn one");
    assert_eq!(stub.completions(), 1);
}

#[test]
fn markerless_history_uses_the_index_until_an_identity_is_available() {
    let (stub, b) = review_box();
    let mut lines = turn_lines();
    assert!(hook(&b, Event::Stop, &lines, false).is_some());
    lines.push(patch("src/cli.py"));
    assert_eq!(hook(&b, Event::Stop, &lines, false), None, "same index without any identity");
    assert_eq!(stop(&b, &lines, "one"), None, "first identity at the index");
    lines.extend([user("<goal_context>continue</goal_context>"), patch("src/cli.py")]);
    assert_eq!(stop(&b, &lines, "one"), None, "the identity survives a later message");
    assert_eq!(stub.completions(), 1);
}

#[test]
fn accept_and_unsure_do_not_block() {
    for answer in [r#"{"verdict":"accept","findings":[],"next_step":""}"#, r#"{"verdict":"unsure","findings":[],"next_step":""}"#] {
        let stub = Stub::start(Mode::Normal, vec![answer.into()]);
        let b = session_box(&stub);
        assert_eq!(hook(&b, Event::Stop, &turn_lines(), false), None);
        assert_eq!(stub.completions(), 1);
    }
}

#[test]
fn revise_on_a_ledger_file_still_blocks() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);

    let result = hook(&b, Event::Stop, &turn_lines(), false);
    let sent = packets(&stub);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.contains("ledger: src/parser.py changed"));

    let block = result.expect("a revise finding on the ledger-only file must block");
    let value: Value = serde_json::from_str(&block).unwrap();
    assert_eq!(value["decision"], "block");
    assert!(value["reason"].as_str().unwrap().contains("src/parser.py:12"));
}

#[test]
fn revise_on_a_file_in_the_clipped_diff_still_blocks() {
    let file = "middle.txt";
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", file)]);
    let b = session_box(&stub);
    git(&b.dir, &["init", "--quiet"]);
    for name in ["first.txt", file, "tail.txt"] {
        std::fs::write(b.dir.join(name), "original\n").unwrap();
    }
    git(&b.dir, &["add", "--", "first.txt", file, "tail.txt"]);
    git(&b.dir, &["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "commit", "--quiet", "-m", "base"]);
    for name in ["first.txt", "tail.txt"] {
        std::fs::write(b.dir.join(name), "changed line\n".repeat(2_000)).unwrap();
    }
    std::fs::write(b.dir.join(file), "changed\n").unwrap();

    let result = hook(&b, Event::Stop, &turn_lines(), false);
    let sent = packets(&stub);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.contains("characters cut"));
    assert!(!sent[0].1.contains(file));

    let block = result.expect("a revise finding on a file in the clipped diff must block");
    let value: Value = serde_json::from_str(&block).unwrap();
    assert_eq!(value["decision"], "block");
    assert!(value["reason"].as_str().unwrap().contains("middle.txt:12"));
}

/// Git writes such a name in quotes and with escapes, in the diff and in the lines of its status.
#[cfg(unix)]
#[test]
fn a_finding_on_a_name_that_git_escapes_is_passed_on() {
    let names = ["ta\tb.rs", "qu\"ote.rs", "back\\slash.rs", "new\nline.rs"];
    for (file, spelled) in names.into_iter().zip([r"ta\tb.rs", r#"qu\"ote.rs"#, r"back\\slash.rs", r"new\nline.rs"]) {
        let stub = Stub::start(Mode::Normal, vec![json!({"verdict": "revise", "next_step": "",
            "findings": [{"file": file, "line": 12, "text": "wrong"}]}).to_string()]);
        let b = session_box(&stub);
        git(&b.dir, &["init", "--quiet"]);
        for name in ["a.txt", file, "z.txt"] {
            std::fs::write(b.dir.join(name), "original\n").unwrap();
        }
        git(&b.dir, &["add", "--", "a.txt", file, "z.txt"]);
        git(&b.dir, &["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "commit", "--quiet", "-m", "base"]);
        for name in ["a.txt", "z.txt"] {
            std::fs::write(b.dir.join(name), "changed line\n".repeat(2_000)).unwrap();
        }
        std::fs::write(b.dir.join(file), "changed\n").unwrap();
        let said = hook(&b, Event::Stop, &turn_lines(), false);
        assert!(!packets(&stub)[0].1.contains(spelled), "the name must be in the cut");
        assert!(said.is_some_and(|said| said.contains("block")), "in the diff: {file:?}");
        let ledger = format!("Files changed (git status):\n-  M \"{spelled}\"");
        assert!(finding_on(file, "src/cli.py", &ledger, false).is_some(), "in the ledger: {file:?}");
    }
}

/// The second question quotes the first advice, so a file that only the advice named was shown again.
#[test]
fn a_finding_on_a_file_that_the_earlier_advice_named_is_passed_on() {
    let first = ADVICE.replace("return early when the input is empty", "read conf/limits.toml");
    let stub = Stub::start(Mode::Normal, vec![first, ADVICE.replace("src/parser.py", "conf/limits.toml")]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    assert!(stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false)).contains("read conf/limits.toml"));
    let second = hook(&b, Event::PostToolUse, &failing_rollout(4), false);
    assert!(packets(&stub)[1].1.contains("read conf/limits.toml"));
    assert!(stuck_ok(&second).contains("conf/limits.toml:12"));
}

#[test]
fn a_file_seen_only_in_git_diff_output_is_passed_on() {
    let shown = "diff --git a/src/tool.py b/src/tool.py\nindex 1111111..2222222 100644\n--- a/src/tool.py\n+++ b/src/tool.py\n@@ -1 +1 @@\n-x = 1\n+x = 2";
    for short in [true, false] {
        let answer = json!({"verdict": "revise", "next_step": "", "findings": [{"file": "src/tool.py", "line": 1, "text": "wrong"}]});
        let stub = Stub::start(Mode::Normal, vec![answer.to_string()]);
        let mut b = session_box(&stub);
        b.env.short_context = short;
        let path = b.dir.join("rollout.jsonl");
        let lines = [
            user("add the flag"),
            patch("src/cli.py"),
            call("g", "git diff HEAD~1"),
            output("g", 0, shown),
            call("t", "pytest"),
            output("t", 0, "1 passed"),
            assistant("Done, the flag works."),
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "stop_hook_active": false});
        let said = run_hook(Event::Stop, &input.to_string(), &b.env, &|_, _| String::new());
        assert!(packets(&stub)[0].1.contains("+++ b/src/tool.py"), "short={short}: the diff is in the packet");
        assert!(said.is_some_and(|said| said.contains("src/tool.py")), "short={short}: the finding is dropped");
    }
}

#[test]
fn a_revise_that_asks_for_unrelated_work_is_dropped() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", "docs/unrelated.md")]);
    let b = session_box(&stub);
    assert_eq!(hook(&b, Event::Stop, &turn_lines(), false), None);
}

#[test]
fn a_finding_keeps_its_literal_repository_prefix() {
    assert_eq!(finding_on("a/parser.py", "src/cli.py", "Files changed (git status):\n-  M parser.py", false), None);
    assert!(finding_on("a/parser.py", "src/cli.py", "-  M a/parser.py", false).is_some());
}

#[test]
fn a_displayed_patch_directive_names_the_entire_field() {
    assert_eq!(finding_on("notes.txt", "my notes.txt", "", true), None);
    assert!(finding_on("my notes.txt", "my notes.txt", "", true).is_some());
}

#[test]
fn a_dotted_prior_advice_path_identifies_the_file() {
    let first = ADVICE.replace("src/parser.py", "src/input.py").replace("return early when the input is empty", "read src/./parser.py");
    let stub = Stub::start(Mode::Normal, vec![first, ADVICE.into()]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    b.env.short_context = true;
    let input_steps = |n| failing_rollout(n).iter().map(|line| line.replace("src/parser.py", "src/input.py")).collect::<Vec<_>>();
    assert!(stuck_ok(&hook(&b, Event::PostToolUse, &input_steps(3), false)).contains("src/./parser.py"));
    let second = hook(&b, Event::PostToolUse, &input_steps(4), false);
    assert!(packets(&stub)[1].1.contains("src/./parser.py"));
    assert!(stuck_ok(&second).contains("src/parser.py:12"));
}

#[test]
fn an_ambiguous_clipped_rename_names_only_its_two_files() {
    let names = ["old", "name.rs b/new.rs", "old b/name.rs", "new.rs"];
    let findings: Vec<_> = names.iter().map(|name| json!({"file": name, "line": 12, "text": "wrong"})).collect();
    let stub = Stub::start(Mode::Normal, vec![json!({"verdict": "revise", "next_step": "", "findings": findings}).to_string()]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    git(&b.dir, &["init", "--quiet"]);
    std::fs::create_dir(b.dir.join("old b")).unwrap();
    for file in ["a.txt", "old b/name.rs", "z.txt"] {
        std::fs::write(b.dir.join(file), file).unwrap();
    }
    git(&b.dir, &["add", "--", "a.txt", "old b/name.rs", "z.txt"]);
    git(&b.dir, &["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "commit", "--quiet", "-m", "base"]);
    git(&b.dir, &["mv", "old b/name.rs", "new.rs"]);
    for name in ["a.txt", "z.txt"] {
        std::fs::write(b.dir.join(name), "changed line\n".repeat(2_000)).unwrap();
    }
    let reply = hook(&b, Event::Stop, &turn_lines(), false).expect("the real names were in the diff");
    assert!(!packets(&stub)[0].1.contains("rename from"), "the rename is in the cut middle");
    for name in &names[2..] { assert!(reply.contains(&format!("{name}:12")), "{reply}"); }
    for name in &names[..2] { assert!(!reply.contains(&format!("{name}:12")), "{reply}"); }
}

#[test]
fn an_omitted_step_cannot_supply_a_word_of_the_stop_question() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", "line")]);
    let mut b = session_box(&stub);
    b.env.short_context = true;
    let mut lines = turn_lines();
    lines.splice(1..1, [assistant("inspect line"), assistant("after that")]);
    let reply = hook(&b, Event::Stop, &lines, false);
    let sent = &packets(&stub)[0].1;
    assert!(!sent.contains("inspect line") && sent.contains("file and line"));
    assert_eq!(reply, None);
}

#[test]
fn clipped_prior_advice_cannot_supply_a_word_of_the_stuck_question() {
    let prior = format!("{} check command {}", "x".repeat(400), "y".repeat(400));
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("return early when the input is empty", &prior), ADVICE.replace("src/parser.py", "command")]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    b.env.short_context = true;
    assert!(stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false)).contains("check command"));
    let second = hook(&b, Event::PostToolUse, &failing_rollout(4), false);
    let sent = &packets(&stub)[1].1;
    assert!(sent.contains("the command") && !sent.contains("check command"));
    assert_eq!(second, None);
}

/// What the coder is told when the advisor finds something in `file`, after a turn that changed `patched`.
fn finding_on(file: &str, patched: &str, ledger: &str, short: bool) -> Option<String> {
    let answer = json!({"verdict": "revise", "next_step": "", "findings": [{"file": file, "line": 12, "text": "wrong"}]});
    let stub = Stub::start(Mode::Normal, vec![answer.to_string()]);
    let mut b = session_box(&stub);
    b.env.short_context = short;
    let path = b.dir.join("rollout.jsonl");
    let lines = [user("add the flag"), patch(patched), call("t", "pytest"), output("t", 0, "1 passed"), assistant("Done, the flag works.")];
    std::fs::write(&path, lines.join("\n")).unwrap();
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "stop_hook_active": false});
    let said = run_hook(Event::Stop, &input.to_string(), &b.env, &|_, _| ledger.to_string());
    assert_eq!(stub.completions(), 1);
    said
}

#[test]
fn a_finding_on_a_file_named_like_a_word_of_the_packet_is_dropped() {
    // Of the question, a heading, the label of a step, and the ledger's own words.
    for file in ["line", "Session", "assistant", "history"] {
        assert_eq!(finding_on(file, "src/cli.py", "Ledger built from the tool history by rule.", false), None, "{file}");
    }
    assert!(finding_on("Makefile", "Makefile", "", false).is_some());
    assert!(finding_on("Makefile", "src/cli.py", "- M  Makefile", false).is_some());
}

#[test]
fn a_finding_on_a_part_of_a_shown_path_is_dropped() {
    for (file, shown) in [("src/a.rs", "src/a.rs.bak"), ("src/a.rs", "lib/src/a.rs"), ("a.rs", "src/a.rs"), ("notes.txt", "my notes.txt")] {
        assert_eq!(finding_on(file, shown, &format!("Files changed (git status):\n- ?? {shown}"), false), None, "{file} is not {shown}");
        assert!(finding_on(shown, shown, "", false).is_some(), "{shown}");
        assert!(finding_on(shown, "src/cli.py", &format!("Files changed (git status):\n-  M {shown}"), false).is_some(), "{shown}");
    }
}

#[test]
fn a_short_packet_makes_only_what_it_holds_related() {
    let ledger = "Files changed (git status):\n-  M src/parser.py";
    assert!(finding_on("src/parser.py", "src/cli.py", ledger, false).is_some(), "the full packet has the ledger");
    assert_eq!(finding_on("src/parser.py", "src/cli.py", ledger, true), None);
    assert!(finding_on("src/cli.py", "src/cli.py", ledger, true).is_some(), "a step of the short packet");
}

#[test]
fn the_verdict_gate_reviews_only_a_turn_that_changed_files_and_tested_or_completed() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    // Only answered a question; read-only; stopped to ask; no change.
    let cases: Vec<Vec<String>> = vec![
        vec![user("what does x do?"), assistant("It parses.")],
        vec![user("look"), call("a", "cat src/a.py"), output("a", 0, "code"), assistant("Done reading.")],
        vec![user("go"), patch("a.py"), assistant("Which option do you want?")],
        vec![user("go"), call("a", "ls"), output("a", 0, "x"), call("t", "pytest"), output("t", 0, "ok"), assistant("Done.")],
    ];
    for lines in cases {
        assert_eq!(hook(&b, Event::Stop, &lines, false), None);
    }
    assert_eq!(stub.completions(), 0);
}

// ---- gate rules for `stuck` (rulings 74, 78) --------------------------------------------------

#[test]
fn stuck_fires_on_the_third_failure_of_the_same_command_not_before() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);
    assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(2), false), None);
    assert_eq!(stub.completions(), 0);
    let context = stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false));
    assert!(context.starts_with("Advisor finding about your task"));
    assert_eq!(stub.completions(), 1);
    // The next tool call, with nothing new failing, does not consult again.
    assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None);
    assert_eq!(stub.completions(), 1);
}

#[test]
fn different_failing_commands_do_not_add_up_and_a_pass_resets() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let mut lines = vec![user("go")];
    for (n, (cmd, code)) in [("pytest a", 1), ("pytest b", 1), ("pytest a", 0), ("pytest a", 1), ("pytest b", 1)].iter().enumerate() {
        lines.push(call(&n.to_string(), cmd));
        lines.push(output(&n.to_string(), *code, "x"));
    }
    assert_eq!(hook(&b, Event::PostToolUse, &lines, false), None);
    assert_eq!(stub.completions(), 0);
}

#[test]
fn followed_advice_that_still_fails_gets_one_more_round_then_the_user_is_told() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into(), ADVICE.replace("empty", "blank")]);
    let b = session_box(&stub);
    stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false));
    // The model applies the advice and the same test fails again: round two, which sees round one.
    let second = stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(4), false));
    assert!(second.contains("blank"));
    let requests = stub.requests();
    let round_two: Value = serde_json::from_str(&requests.iter().filter(|r| r.path.ends_with("completions")).nth(1).unwrap().body).unwrap();
    assert!(round_two["messages"][1]["content"].as_str().unwrap().contains("was followed and the command"));
    assert!(round_two["messages"][1]["content"].as_str().unwrap().contains("return early when the input is empty"));
    // Still failing: no third call; the user is told once, then silence.
    let told = stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(5), false));
    assert!(told.contains("tell the user"));
    assert_eq!(stub.completions(), 2);
    assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(6), false), None);
    assert_eq!(stub.completions(), 2);
}

#[test]
fn a_command_that_passed_after_a_consult_starts_its_rounds_afresh() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);
    stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false));
    let mut lines = failing_rollout(3);
    lines.push(call("ok", "pytest tests/test_parser.py"));
    lines.push(output("ok", 0, "1 passed"));
    assert_eq!(hook(&b, Event::PostToolUse, &lines, false), None);
    // A later, unrelated failure of the same command is a first failure, not "the advice was followed
    // and it still fails".
    lines.push(call("later", "pytest tests/test_parser.py"));
    lines.push(output("later", 1, "FAILED"));
    assert_eq!(hook(&b, Event::PostToolUse, &lines, false), None);
    assert_eq!(stub.completions(), 1);
}

#[test]
fn the_retry_result_is_recorded_without_content() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);
    stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false));
    let mut lines = failing_rollout(3);
    lines.push(call("ok", "pytest tests/test_parser.py"));
    lines.push(output("ok", 0, "1 passed"));
    assert_eq!(hook(&b, Event::PostToolUse, &lines, false), None);
    let records = calls(&b);
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records[0]["outcome"], "answered");
    assert_eq!(records[0]["kind"], "stuck");
    assert_eq!(records[1]["retry_passed"], true);
    let raw = read(&b.dir, "calls.jsonl");
    for secret in ["parser", "split()", "empty input", "pytest"] {
        assert!(!raw.contains(secret), "the record holds no content: {secret}");
    }
}

// ---- the packet, the request and fail-open ----------------------------------------------------

#[test]
fn the_request_carries_the_packet_in_the_fixed_order_and_the_bearer_token() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env.token = Some("node-key".into());
    hook(&b, Event::Stop, &turn_lines(), false);
    let request = stub.requests().into_iter().find(|r| r.path == "/v1/chat/completions").unwrap();
    assert_eq!(request.auth.as_deref(), Some("Bearer node-key"));
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body["max_tokens"], 700);
    assert_eq!(body["messages"][0]["role"], "system");
    let packet = body["messages"][1]["content"].as_str().unwrap();
    let at = |needle: &str| packet.find(needle).unwrap_or_else(|| panic!("missing {needle}"));
    assert!(at("## User messages") < at("## Session") && at("## Session") < at("## Ledger"));
    assert!(at("## Ledger") < at("## Diff") && at("## Diff") < at("## Question"));
    assert!(packet.contains("[1] add the flag") && packet.contains("ledger: src/parser.py changed"));
    assert!(packet.contains("*** Update File: src/cli.py"));
}

fn sent_efforts(stub: &Stub) -> Vec<String> {
    stub.requests().into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| {
            let body: Value = serde_json::from_str(&request.body).unwrap();
            body["reasoning_effort"].as_str().expect("explicit advisor effort").to_owned()
        })
        .collect()
}

// Recorded synthetic consults. Acceptance is exact agreement on this labelled corpus.
#[test]
fn advisor_effort_on_matches_recorded_labels() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env.set_effort_rule(&"[features]\nadvisor_effort_rule = true".parse().unwrap());
    let cases = [
        ("Where is the retry limit defined?", "low"),
        ("WHICH FILE DEFINES the report format?", "low"),
        ("What command lists the workspace members?", "low"),
        ("What is the name of the configuration file?", "low"),
        ("Which flag prints the version?", "low"),
        ("Which module contains the date parser?", "low"),
        ("Why does the queue stall after a retry?", "high"),
        ("Which file defines the timeout and why does it reset?", "high"),
        ("Where is the cache stored? Can two writers race?", "high"),
        ("Review the migration for data loss.", "high"),
        ("Is this correct?", "high"),
        ("What is blocking progress?", "high"),
    ];
    for (question, _) in cases {
        ragon_advise::ask(&b.env, question, &b.dir).unwrap();
    }
    assert_eq!(sent_efforts(&stub), cases.map(|(_, label)| label));
}

#[test]
fn advisor_effort_off_always_sends_high() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    for config in ["", "[features]\nadvisor_effort_rule = false", "[features]\nadvisor_effort_rule = 'true'"] {
        b.env.set_effort_rule(&config.parse().unwrap());
        for question in ["Which file defines the report format?", "Review the retry protocol."] {
            ragon_advise::ask(&b.env, question, &b.dir).unwrap();
        }
    }
    assert_eq!(sent_efforts(&stub), ["high"; 6]);
}

#[test]
fn advisor_effort_survives_schema_retry_and_automatic_review() {
    let stub = Stub::start(Mode::Normal, vec!["invalid".into(), ragon_advise::stub::ACCEPT.into()]);
    let mut b = session_box(&stub);
    b.env.set_effort_rule(&"[features]\nadvisor_effort_rule = true".parse().unwrap());
    ragon_advise::ask(&b.env, "Which flag prints the version?", &b.dir).unwrap();
    hook(&b, Event::Stop, &turn_lines(), false);
    assert_eq!(sent_efforts(&stub), ["low", "low", "high"]);
}

#[test]
fn the_node_is_looked_for_only_when_a_consult_is_due_and_then_asked() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let mut unknown = b.env.clone();
    unknown.url = None;
    let searches = AtomicUsize::new(0);
    let find = |env: &mut Env| {
        searches.fetch_add(1, Ordering::SeqCst);
        env.url = Some(stub.url());
    };
    let path = b.dir.join("rollout.jsonl");
    let input = |failures: usize| json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "tool_use_id": format!("c{}", failures - 1)}).to_string();
    for (failures, expected) in [(1, 0), (2, 0), (3, 1)] {
        std::fs::write(&path, failing_rollout(failures).join("\n")).unwrap();
        run_hook_finding(Event::PostToolUse, &input(failures), &unknown, &find, &|_, _| String::new());
        assert_eq!((searches.load(Ordering::SeqCst), stub.completions()), (expected, expected), "after {failures} failures");
    }
    unknown.level = ragon_advise::hook::Level::Off;
    std::fs::write(&path, failing_rollout(4).join("\n")).unwrap();
    assert_eq!(run_hook_finding(Event::PostToolUse, &input(4), &unknown, &find, &|_, _| String::new()), None);
    assert_eq!(searches.load(Ordering::SeqCst), 1);
}

#[test]
fn an_offline_advisor_is_searched_for_again_after_the_miss_expires() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);
    let unknown = b.env.clone();
    let path = b.dir.join("rollout.jsonl");
    let searches = std::cell::Cell::new(0);
    let online = std::cell::Cell::new(false);
    let find = |env: &mut Env| {
        searches.set(searches.get() + 1);
        env.url = online.get().then(|| stub.url());
    };
    let failed = |failures: usize| {
        std::fs::write(&path, failing_rollout(failures).join("\n")).unwrap();
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir,
            "tool_use_id": format!("c{}", failures - 1)}).to_string();
        run_hook_finding(Event::PostToolUse, &input, &unknown, &find, &|_, _| String::new())
    };

    assert_eq!(failed(3), None);
    assert_eq!(failed(4), None);
    assert_eq!(searches.get(), 1, "discovery was repeated while the miss was fresh");
    assert!(calls(&b).is_empty() && session_log(&b).is_empty());
    let state_path = b.dir.join("advisor/s1.state.json");
    let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    assert_eq!((&saved["consult_at"], &saved["commands"]), (&json!(0), &json!({})), "a miss spends no consult");
    saved["discovery_missed_ms"] = json!(1);
    std::fs::write(state_path, saved.to_string()).unwrap();

    online.set(true);
    assert!(failed(5).is_some());
    assert_eq!(searches.get(), 2);
    assert_eq!(stub.completions(), 1);
}

/// Codex runs the hook after every tool, and a command's result for the model is written after its own
/// hook: until then only the `item_completed` record says how it ended. With the node offline each
/// failure is searched for once, at its own event; a tool that succeeds after it searches for nothing,
/// and asks nothing once the node is back.
#[test]
fn a_tool_that_succeeds_starts_no_search_for_an_older_failure() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);
    let mut unknown = b.env.clone();
    unknown.url = None;
    let searches = AtomicUsize::new(0);
    let online = std::cell::Cell::new(false);
    let find = |env: &mut Env| {
        searches.fetch_add(1, Ordering::SeqCst);
        env.url = online.get().then(|| stub.url());
    };
    let path = b.dir.join("rollout.jsonl");
    let after = |id: &str, name: &str, response: Value, lines: &[String]| {
        std::fs::write(&path, lines.join("\n")).unwrap();
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "hook_event_name": "PostToolUse",
            "tool_name": name, "tool_use_id": id, "tool_input": {}, "tool_response": response});
        run_hook_finding(Event::PostToolUse, &input.to_string(), &unknown, &find, &|_, _| String::new())
    };
    let read = |id: &str| json!({"type": "response_item", "payload": {"type": "function_call", "name": "read_page",
        "namespace": "mcp__docs", "call_id": id, "arguments": "{\"page\":1}"}}).to_string();
    let answer = |id: &str| json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": id, "output": "text"}}).to_string();

    // A failing run whose end is not recorded yet: nothing says that it failed.
    let mut lines = failing_rollout(3);
    let result = lines.pop().unwrap();
    assert_eq!(after("c2", "Bash", json!("FAILED"), &lines), None);
    assert_eq!(searches.load(Ordering::SeqCst), 0);
    // Reads that succeed after three failures: no search, whether the node is offline or back.
    lines.push(result);
    for (id, back) in [("m0", false), ("m1", false), ("m2", true)] {
        online.set(back);
        lines.push(read(id));
        assert_eq!(after(id, "mcp__docs__read_page", json!({"isError": false}), &lines), None);
        lines.push(answer(id));
        assert_eq!((searches.load(Ordering::SeqCst), stub.completions()), (0, 0), "after {id}");
    }
    // A command that succeeds is no reason either.
    lines.extend([call("ls", "ls"), ended("ls", 0, "src")]);
    assert_eq!(after("ls", "Bash", json!("src"), &lines), None);
    lines.push(output("ls", 0, "src"));
    assert_eq!(searches.load(Ordering::SeqCst), 0);
    // The next failing run is searched for at its own event, and not again at a read after it.
    online.set(false);
    lines.extend([call("c3", "pytest tests/test_parser.py"), ended("c3", 1, "FAILED")]);
    assert_eq!(after("c3", "Bash", json!("FAILED"), &lines), None);
    lines.extend([output("c3", 1, "FAILED"), read("m3")]);
    assert_eq!(after("m3", "mcp__docs__read_page", json!({"isError": false}), &lines), None);
    assert_eq!((searches.load(Ordering::SeqCst), stub.completions()), (1, 0));
    // The node is back after the cached miss expired. The next failure's output is only in the event.
    ragon_advise::store::Store::new(&b.env.home)
        .update("s1", "", |state| state.discovery_missed_ms = 1)
        .unwrap();
    online.set(true);
    lines.extend([answer("m3"), call("c4", "pytest tests/test_parser.py"), ended("c4", 1, "FAILED on line 7")]);
    assert!(after("c4", "Bash", json!("FAILED on line 7"), &lines).is_some());
    assert_eq!((searches.load(Ordering::SeqCst), stub.completions()), (2, 1));
    assert!(stub.requests().iter().any(|request| request.body.contains("FAILED on line 7")));
}

/// A call of code mode: the shell command inside it has an id of its own and no call record.
fn cell(id: &str, cmd: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": id,
        "input": format!("text((await tools.exec_command({{cmd:{}}})).output)", json!(cmd))}})
    .to_string()
}
fn cell_output(id: &str, text: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": id,
        "output": [{"type": "input_text", "text": "Script completed\nWall time 0.1 seconds\nOutput:\n"}, {"type": "input_text", "text": text}]}})
    .to_string()
}
/// The record of a command's end, as Codex writes it for the shell command `cmd`.
fn finished(id: &str, cmd: &str, code: i64) -> Value {
    json!({"type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "CommandExecution", "id": id,
        "command": ["/bin/bash", "-lc", cmd], "source": "unified_exec_startup", "status": if code == 0 { "completed" } else { "failed" },
        "aggregated_output": "FAILED", "exit_code": code}}})
}
/// The first answer to a call whose command outlives its wait.
fn running(id: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": id,
        "output": "Wall time: 10.0 seconds\nProcess running with session ID 7\nOutput:\nlast run: Process exited with code 0\n"}})
    .to_string()
}
fn poll(id: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "function_call", "name": "write_stdin", "call_id": id,
        "arguments": "{\"session_id\":7,\"chars\":\"\"}"}})
    .to_string()
}

enum Step {
    /// Codex writes this line to the transcript.
    Line(String),
    /// Codex runs the PostToolUse hook for the call with this id.
    Hook(String),
}
use Step::{Hook, Line};

/// Plays a session with the node offline; returns the ids at whose hook the node was searched for.
fn searched_at(name: &str, steps: Vec<Step>) -> Vec<String> {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let mut unknown = b.env.clone();
    unknown.url = None;
    let path = b.dir.join("rollout.jsonl");
    let mut lines = vec![user("make the parser handle empty input")];
    let mut searched = Vec::new();
    for step in steps {
        match step {
            Line(line) => lines.push(line),
            Hook(id) => {
                std::fs::write(&path, lines.join("\n")).unwrap();
                let searches = AtomicUsize::new(0);
                let find = |_: &mut Env| {
                    searches.fetch_add(1, Ordering::SeqCst);
                };
                let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "hook_event_name": "PostToolUse",
                    "tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": "cargo test"}, "tool_response": "FAILED"});
                let said = run_hook_finding(Event::PostToolUse, &input.to_string(), &unknown, &find, &|_, _| String::new());
                assert_eq!(said, None, "{name}: {id}");
                searched.extend(std::iter::repeat_n(id, searches.into_inner()));
            }
        }
    }
    searched
}

/// Every order in which Codex writes a shell call: the third failure of one command is searched for at
/// its own hook, once, and nothing else is.
#[test]
fn three_failures_of_one_command_start_one_search_however_codex_records_them() {
    let test = "cargo test";
    let line = |value: Value| Line(value.to_string());
    let hook = |id: &str| Hook(id.to_string());
    // Afterwards a command that passes and a read that succeeds.
    let after = || {
        let read = json!({"type": "response_item", "payload": {"type": "function_call", "name": "read_page", "call_id": "read", "arguments": "{}"}});
        vec![Line(call("ls", "ls")), line(finished("ls", "ls", 0)), hook("ls"), Line(output("ls", 0, "src")), line(read), hook("read")]
    };
    let mut direct = Vec::new();
    let mut nested = Vec::new();
    let mut polled = Vec::new();
    let mut polled_nested = Vec::new();
    for n in 1..=3 {
        let (id, inner) = (format!("c{n}"), format!("exec-{n}"));
        direct.extend([Line(call(&id, test)), line(finished(&id, test, 1)), Hook(id.clone()), Line(output(&id, 1, "FAILED"))]);
        nested.extend([Line(cell(&id, test)), line(finished(&inner, test, 1)), Hook(inner.clone()), Line(cell_output(&id, "FAILED"))]);
        // The command ends during a poll: the hook runs for the call that started it.
        let wait = format!("w{n}");
        polled.extend([Line(call(&id, test)), Line(running(&id)), Line(poll(&wait)), line(finished(&id, test, 1)), Hook(id), Line(output(&wait, 1, "FAILED"))]);
        let (first, second) = (format!("a{n}"), format!("b{n}"));
        polled_nested.extend([Line(cell(&first, test)), Line(cell_output(&first, "session 7")), Line(cell(&second, "poll")), line(finished(&inner, test, 1)), Hook(inner), Line(cell_output(&second, "FAILED"))]);
    }
    // The same command, once as a call of its own and then inside code mode.
    let mut mixed = vec![Line(call("c1", test)), line(finished("c1", test, 1)), hook("c1"), Line(output("c1", 1, "FAILED"))];
    for (id, inner) in [("c2", "exec-2"), ("c3", "exec-3")] {
        mixed.extend([Line(cell(id, test)), line(finished(inner, test, 1)), hook(inner), Line(cell_output(id, "FAILED"))]);
    }
    // Two failures, then the third ends after the call of a later command was written.
    let two = |ids: [&str; 2]| ids.map(|id| [Line(call(id, test)), line(finished(id, test, 1)), hook(id), Line(output(id, 1, "FAILED"))]).into_iter().flatten().collect::<Vec<_>>();
    let mut overlapping = two(["c1", "c2"]);
    overlapping.extend([Line(call("c3", test)), Line(call("other", "cargo fmt")), line(finished("c3", test, 1)), hook("c3"), Line(output("c3", 1, "FAILED"))]);
    overlapping.extend([line(finished("other", "cargo fmt", 0)), hook("other"), Line(output("other", 0, ""))]);
    let mut same_later = two(["c1", "c2"]);
    same_later.extend([Line(call("c3", test)), Line(call("later", test)), line(finished("c3", test, 1)), hook("c3")]);
    // All three run at once and all have ended before the first hook reads; the first call ends last.
    let mut at_once: Vec<Step> = ["c3", "c1", "c2"].map(|id| Line(call(id, test))).into();
    at_once.extend(["c1", "c2", "c3"].map(|id| line(finished(id, test, 1))));
    at_once.extend(["c1", "c2", "c3"].map(hook));
    let mut at_once_nested = vec![Line(cell("all", test))];
    at_once_nested.extend(["exec-1", "exec-2", "exec-3"].map(|id| line(finished(id, test, 1))));
    at_once_nested.extend(["exec-3", "exec-1", "exec-2"].map(hook));

    for (name, mut steps, expected) in [
        ("direct", direct, "c3"),
        ("nested", nested, "exec-3"),
        ("direct, then nested", mixed, "exec-3"),
        ("polled", polled, "c3"),
        ("polled in code mode", polled_nested, "exec-3"),
        ("overlapping another command", overlapping, "c3"),
        ("overlapping the same command", same_later, "c3"),
        ("at once", at_once, "c3"),
        ("at once in code mode", at_once_nested, "exec-3"),
    ] {
        steps.extend(after());
        assert_eq!(searched_at(name, steps), [expected], "{name}");
    }
}

/// A run of the command that was started before the advice came says nothing about it, whichever way it
/// ends; only a run started afterwards asks for the second round. Inside code mode a command has no place
/// in the history before it ends, so there Codex's record of its start tells.
#[test]
fn a_run_started_before_the_advice_neither_spends_the_second_round_nor_passes_for_a_retry() {
    let test = "cargo test";
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let end = |id: &str, code: i64, started: u64| {
        let mut record = finished(id, test, code);
        record["payload"]["started_at_ms"] = json!(started);
        record["payload"]["completed_at_ms"] = json!(now() + 2);
        record.to_string()
    };
    for nested in [false, true] {
        let begin = |id: &str| if nested { cell(&format!("cell-{id}"), test) } else { call(id, test) };
        // What the runs that end after the advice do: when each was started, how it ends, and the rounds asked by then.
        for (name, runs, rounds, retried) in [
            ("fails, started before", vec![(true, 1)], vec![1], false),
            ("fails, started after", vec![(false, 1)], vec![1, 2], false),
            ("one of each", vec![(true, 1), (false, 1)], vec![1, 2], false),
            ("passes, started before", vec![(true, 0), (false, 1)], vec![1, 2], false),
            ("passes, started after", vec![(false, 0), (false, 1)], vec![1], true),
        ] {
            let stub = Stub::start(Mode::Normal, vec![ADVICE.into(), ADVICE.into()]);
            let b = session_box(&stub);
            let path = b.dir.join("rollout.jsonl");
            let after = |id: &str, lines: &[String]| {
                std::fs::write(&path, lines.join("\n")).unwrap();
                let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "tool_use_id": id}).to_string();
                run_hook(Event::PostToolUse, &input, &b.env, &|_, _| String::new())
            };
            let mut lines = vec![user("make the parser handle empty input"), patch("src/parser.py")];
            let before = now();
            for id in ["r1", "r2"] {
                lines.extend([begin(id), end(id, 1, before)]);
                assert_eq!(after(id, &lines), None);
            }
            // The third run fails while the runs of this case that were started before it are still going.
            lines.push(begin("r3"));
            for (n, _) in runs.iter().enumerate().filter(|(_, (early, _))| *early) {
                lines.push(begin(&format!("late{n}")));
            }
            lines.push(end("r3", 1, before));
            stuck_ok(&after("r3", &lines));
            for (n, (early, code)) in runs.iter().enumerate() {
                let id = format!("late{n}");
                if !early {
                    lines.push(begin(&id));
                }
                lines.push(end(&id, *code, if *early { before } else { now() + 1 }));
                after(&id, &lines);
            }
            let records = calls(&b);
            let asked: Vec<i64> = records.iter().filter_map(|record| record["round"].as_i64()).collect();
            assert_eq!(asked, rounds, "nested {nested}: {name}");
            assert_eq!(records.iter().any(|record| record["retry_passed"] == true), retried, "nested {nested}: {name}");
        }
    }
}

/// Without a sound record of the command's own end nothing says that it failed: no search, no word.
#[test]
fn a_record_that_is_missing_late_or_not_the_agents_failure_starts_no_search() {
    let test = "cargo test";
    let third = |record: Option<Value>, late: bool| {
        let mut steps = Vec::new();
        for n in 1..=2 {
            let (id, inner) = (format!("c{n}"), format!("exec-{n}"));
            steps.extend([Line(cell(&id, test)), Line(finished(&inner, test, 1).to_string()), Hook(inner), Line(cell_output(&id, "FAILED"))]);
        }
        steps.push(Line(cell("c3", test)));
        let record = record.map(|value| Line(value.to_string()));
        if late {
            steps.push(Hook("exec-3".into()));
            steps.extend(record);
        } else {
            steps.extend(record);
            steps.push(Hook("exec-3".into()));
        }
        steps.extend([Line(cell_output("c3", "FAILED")), Line(call("ls", "ls")), Line(finished("ls", "ls", 0).to_string()), Hook("ls".into())]);
        steps
    };
    let sound = || finished("exec-3", test, 1);
    let with = |key: &str, value: Value| {
        let mut record = sound();
        record["payload"]["item"][key] = value;
        record
    };
    assert_eq!(searched_at("sound", third(Some(sound()), false)), ["exec-3"]);
    assert!(searched_at("missing", third(None, false)).is_empty());
    assert!(searched_at("late", third(Some(sound()), true)).is_empty());
    // A session kept in the older history has no such record for any command.
    let older = (1..=3).map(|n| format!("c{n}")).flat_map(|id| [Line(call(&id, test)), Hook(id.clone()), Line(output(&id, 1, "FAILED"))]);
    assert!(searched_at("older history", older.collect()).is_empty());
    for (key, value) in [
        ("type", json!("command_execution")),
        ("id", json!("exec-9")),
        ("id", json!(3)),
        ("exit_code", json!("1")),
        ("exit_code", Value::Null),
        ("exit_code", json!(0)),
        ("command", Value::Null),
        ("command", json!([])),
        ("command", json!([1, 2])),
        ("command", json!("cargo test")),
        // The user's own `!` command, and one that was not allowed to run.
        ("source", json!("user_shell")),
        ("status", json!("declined")),
    ] {
        let name = format!("{key} {value}");
        assert!(searched_at(&name, third(Some(with(key, value)), false)).is_empty(), "{name}");
    }
}

/// With the time limit on, the user is told that the advisor did not answer, node or no node.
#[test]
fn a_search_that_finds_no_node_is_still_reported_with_the_time_limit_on() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let mut unknown = b.env.clone();
    unknown.url = None;
    unknown.set_time_limit(&"[features]\nadvisor_time_limit = true".parse().unwrap(), Instant::now());
    let path = b.dir.join("rollout.jsonl");
    std::fs::write(&path, failing_rollout(3).join("\n")).unwrap();
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "tool_use_id": "c2"}).to_string();
    let told = run_hook_finding(Event::PostToolUse, &input, &unknown, &|_| {}, &|_, _| String::new()).unwrap();
    assert!(told.contains("The advisor did not answer"), "{told}");
}

#[test]
fn nothing_goes_wrong_when_the_advisor_is_absent_off_or_the_input_is_bad() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    let lines = failing_rollout(3);
    // No node resolved: no output, no files, no request (ADV-N2).
    let mut none = b.env.clone();
    none.url = None;
    let path = b.dir.join("r.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "tool_use_id": "c2"}).to_string();
    let started = Instant::now();
    assert_eq!(run_hook(Event::PostToolUse, &input, &none, &|_, _| String::new()), None);
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(!b.dir.join("advisor").exists());
    // Off, and verdict level (no stuck consults).
    b.env.level = ragon_advise::hook::Level::Off;
    assert_eq!(hook(&b, Event::PostToolUse, &lines, false), None);
    b.env.level = ragon_advise::hook::Level::Verdict;
    assert_eq!(hook(&b, Event::PostToolUse, &lines, false), None);
    // Bad input, a missing rollout, a non-local address.
    b.env.level = ragon_advise::hook::Level::Auto;
    assert_eq!(run_hook(Event::PostToolUse, "not json", &b.env, &|_, _| String::new()), None);
    let missing = json!({"session_id": "s1", "transcript_path": "/nonexistent/x", "cwd": "."}).to_string();
    assert_eq!(run_hook(Event::PostToolUse, &missing, &b.env, &|_, _| String::new()), None);
    b.env.url = Some("http://8.8.8.8:1".into());
    assert_eq!(hook(&b, Event::PostToolUse, &lines, false), None);
    assert!(session_log(&b)[0].contains("plain http is only for this machine"));
    assert_eq!(stub.completions(), 0);
}

#[test]
fn the_event_names_codex_uses_are_accepted() {
    for name in ["PostToolUse", "post-tool-use", "post_tool_use"] {
        assert_eq!(Event::parse(name), Some(Event::PostToolUse));
    }
    assert_eq!(Event::parse("Stop"), Some(Event::Stop));
    for name in ["SessionStart", "session-start", "session_start"] {
        assert!(Event::parse(name).is_some(), "{name}");
    }
    assert_eq!(Event::parse("SessionEnd"), None);
}

// ---- AD1 F3: air-gap `on` limits a consult to the paired local node -----------------------------

#[test]
fn ad1_f3_air_gap_on_refuses_an_address_that_is_not_a_paired_node_before_any_request() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env.airgap = true;
    assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None);
    assert!(stub.requests().is_empty(), "nothing is sent, not even the probe: {:?}", stub.requests().len());
    let log = session_log(&b);
    assert!(log.len() == 1 && log[0].contains("air-gap is on"), "{log:?}");
    assert_eq!(ragon_advise::ask(&b.env, "why?", &b.dir).unwrap_err(), "air-gap is on: only the paired local node is consulted");
    assert!(stub.requests().is_empty());
}

#[test]
fn ad1_f3_air_gap_on_still_consults_the_paired_node() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let mut b = session_box(&stub);
    b.env.airgap = true;
    b.env.paired = true;
    stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false));
    assert!(!stub.requests().is_empty());
}

#[test]
fn air_gap_refuses_a_paired_nonlocal_address_before_the_probe() {
    use std::net::Ipv4Addr;

    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env.airgap = true;
    b.env.paired = true;
    let off_lan = Ipv4Addr::new(192, 0, 2, 1);
    b.env.url = Some(format!("https://{off_lan}:443"));
    let reason = "air-gap is on: the paired advisor address is outside the local network";
    assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None);
    assert!(session_log(&b)[0].contains(reason));
    assert_eq!(ragon_advise::ask(&b.env, "why?", &b.dir).unwrap_err(), reason);

    // Both paths refuse before trying to load a CA or resolve a host name.
    b.env.url = Some("https://advisor.invalid:443".into());
    assert_eq!(ragon_advise::ask(&b.env, "why?", &b.dir).unwrap_err(), reason);
    b.env.airgap = false;
    assert!(ragon_advise::ask(&b.env, "why?", &b.dir).unwrap_err().contains("no pinned CA"));
}

// ---- AD1 F2: https to a paired node's pinned identity; plain http for this machine only ----------

#[test]
fn ad1_f2_no_hostname_makes_an_address_local_and_no_token_goes_in_clear() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let port = stub.url().rsplit(':').next().unwrap().trim_end_matches('/').to_string();
    for host in ["localhost", "169.254.169.254", "metadata", "evil.internal", "attacker.lan", "10.1.2.3", "192.168.1.9"] {
        let mut b = session_box(&stub);
        b.env.url = Some(format!("http://{host}:{port}"));
        b.env.token = Some("secret".into());
        // A connection to an address that does not answer would last this long.
        ample_limits(&mut b);
        let started = Instant::now();
        assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None, "{host}");
        assert!(started.elapsed() < Duration::from_secs(10), "{host}: refused before any connection");
        let log = session_log(&b);
        assert!(log.len() == 1 && log[0].contains("plain http is only for this machine"), "{host}: {log:?}");
    }
    assert!(stub.requests().is_empty(), "nothing, not even a probe with the token, reached the stub");
}

#[test]
fn ad1_f2_an_https_address_without_the_paired_nodes_pinned_ca_is_refused() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env.url = Some("https://spark.local:8000".into());
    assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None);
    assert!(session_log(&b)[0].contains("no pinned CA"), "{:?}", session_log(&b));
    std::fs::write(b.dir.join("ca.pem"), "not a certificate").unwrap();
    b.env.ca_file = Some(b.dir.join("ca.pem"));
    assert!(ragon_advise::ask(&b.env, "why?", &b.dir).is_err());
}

// ---- AD1 F4: private modes, no command text at rest, retention -----------------------------------

#[cfg(unix)]
#[test]
fn ad1_f4_the_records_are_private_hold_no_command_text_and_are_pruned() {
    use std::os::unix::fs::PermissionsExt;
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);
    // an older, world-readable folder and files from an earlier version are tightened too
    let home = b.dir.join("advisor");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o775)).unwrap();
    std::fs::write(home.join("calls.jsonl"), "").unwrap();
    std::fs::set_permissions(home.join("calls.jsonl"), std::fs::Permissions::from_mode(0o664)).unwrap();
    let secret = "API_KEY=sk-LIVE-SECRET-123 pytest tests/test_parser.py";
    let lines = failing_rollout(3).into_iter().map(|l| l.replace("pytest tests/test_parser.py", secret)).collect::<Vec<_>>();
    stuck_ok(&hook(&b, Event::PostToolUse, &lines, false));
    for name in ["s1.state.json", "s1.log", "calls.jsonl"] {
        let path = home.join(name);
        if path.exists() {
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600, "{name}");
            assert!(!std::fs::read_to_string(&path).unwrap().contains("sk-LIVE-SECRET"), "{name} holds the command text");
        }
    }
    assert_eq!(home.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    let (old, skip) = (home.join("gone.log"), home.join("skip-gone"));
    std::fs::write(&old, "x").unwrap();
    std::fs::write(&skip, "skip\n").unwrap();
    ragon_advise::store::Store::new(&home).prune(Duration::ZERO);
    assert!(!old.exists() && !skip.exists() && home.join("calls.jsonl").exists(), "old session files go, the call record stays");
}

const NO_ANSWER_NOTICE: &str = "The advisor did not answer. Continuing without advice.";

/// For a test whose subject is not how long the wait is: neither limit may end it. The hook starts git
/// four times before it asks, which took up to 0.83 s on Windows with 32 hooks at once (0.12 s alone).
fn ample_limits(b: &mut Box_) {
    b.env.wait = Duration::from_secs(30);
    b.env.probe_timeout = Duration::from_secs(30);
}

fn set_limit(b: &mut Box_, setting: &str) {
    b.env.set_time_limit(&setting.parse().unwrap(), Instant::now());
}

fn assert_message(output: Option<String>, message: &str) {
    let output: Value = serde_json::from_str(&output.expect("one visible notice")).unwrap();
    assert_eq!(output, json!({"systemMessage": message}));
}

fn assert_notice(output: Option<String>) {
    assert_message(output, NO_ANSWER_NOTICE);
}

fn assert_size_notice(output: Option<String>) {
    assert_message(output, "advisor packet exceeds the size limit");
}

#[test]
fn advisor_time_limit_hung_probe_and_completion_let_the_turn_continue() {
    for mode in [Mode::Dead, Mode::Never] {
        let stub = Stub::start(mode, vec![]);
        let mut b = session_box(&stub);
        // Longer than the git before the request takes (see `ample_limits`), and far below the probe's
        // own timeout, so that only the shared limit can end the hung probe in time.
        ample_limits(&mut b);
        b.env.wait = Duration::from_secs(4);
        set_limit(&mut b, "[features]\nadvisor_time_limit = true");
        let start = Instant::now();
        assert_notice(hook(&b, Event::Stop, &turn_lines(), false));
        assert!(start.elapsed() < b.env.wait + Duration::from_secs(2), "{mode:?} exceeded the budget");
        assert_eq!(stub.completions(), usize::from(mode == Mode::Never));
        assert_eq!(calls(&b).len(), 1);
    }
}

#[test]
fn advisor_time_limit_absent_pair_reports_only_an_attempted_consult() {
    let stub = Stub::start(Mode::Normal, vec![]);
    // Port 1: no test beside this one can be given it, so the connection is refused.
    let down = "http://127.0.0.1:1".to_owned();
    for url in [None, Some(down)] {
        let mut b = session_box(&stub);
        b.env.url = url;
        set_limit(&mut b, "[features]\nadvisor_time_limit = true");
        assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(2), false), None);
        assert_notice(hook(&b, Event::PostToolUse, &failing_rollout(3), false));
        assert_eq!(calls(&b).len(), 1);
    }
    assert_eq!(stub.completions(), 0);
}

#[test]
fn a_pair_that_is_gone_is_said_on_windows_and_the_turn_goes_on() {
    let stub = Stub::start(Mode::Normal, vec![]);
    for (says, url) in [(true, "http://127.0.0.1:1"), (false, "http://127.0.0.1:1")] {
        let mut b = session_box(&stub);
        b.env.url = Some(url.to_owned());
        b.env.says_failures = says;
        assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(2), false), None, "nothing was asked");
        let output = hook(&b, Event::PostToolUse, &failing_rollout(3), false);
        if says { assert_notice(output) } else { assert_eq!(output, None) }
        assert_eq!(calls(&b).len(), 1);
    }
}

#[test]
fn only_a_session_with_a_pair_is_told_and_only_on_windows() {
    let handed = |name: &str| match name {
        "RAGON_ADVISOR_URL" => Some("http://127.0.0.1:8730".to_owned()),
        "RAGON_ADVISOR_PAIR" => Some("bound".to_owned()),
        "HOME" => Some("/nonexistent".to_owned()),
        _ => None,
    };
    let setup = |installed| ragon_advise::setup::Setup {
        installed, url: "http://127.0.0.1:8730".into(), ca_file: String::new(), pair: Some("bound".into()), chain: false,
    };
    assert_eq!(ragon_advise::Env::from_vars(Some(setup(true)), &handed).says_failures, cfg!(windows));
    for none in [None, Some(setup(false))] {
        assert!(!ragon_advise::Env::from_vars(none, &handed).says_failures);
    }
}

#[test]
fn advisor_time_limit_refusal_is_one_notice_without_a_queue_retry() {
    let stub = Stub::start(Mode::Busy, vec![]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    set_limit(&mut b, "[features]\nadvisor_time_limit = true");
    assert_notice(hook(&b, Event::PostToolUse, &failing_rollout(3), false));
    assert_eq!(stub.completions(), 1);
    assert_eq!(calls(&b)[0]["outcome"], "skipped");
}

#[test]
fn advisor_time_limit_off_and_missing_keep_the_legacy_wait_and_silence() {
    for config in ["", "[features]\nadvisor_time_limit = false", "[features]\nadvisor_time_limit = 'true'"] {
        let stub = Stub::start(Mode::Busy, vec![]);
        let mut b = session_box(&stub);
        b.env.wait = Duration::from_secs(1200);
        set_limit(&mut b, config);
        assert_eq!(b.env.hook_timeout_secs(), 1230);
        assert_eq!(hook(&b, Event::Stop, &turn_lines(), false), None);
        assert!(stub.completions() > 1);
    }
}

#[test]
fn advisor_time_limit_keeps_a_complete_answer_before_the_deadline() {
    let stub = Stub::start(Mode::Normal, vec!["incomplete".into(), ADVICE.into()]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    set_limit(&mut b, "[features]\nadvisor_time_limit = true");
    assert!(stuck_ok(&hook(&b, Event::PostToolUse, &failing_rollout(3), false)).contains("src/parser.py:12"));
    assert_eq!(stub.completions(), 2);
    assert_eq!(calls(&b)[0]["outcome"], "answered");
}

fn packets(stub: &Stub) -> Vec<(String, String)> {
    stub.requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| {
            let body: Value = serde_json::from_str(&request.body).unwrap();
            let text = |i: usize| body["messages"][i]["content"].as_str().unwrap().to_owned();
            (text(0), text(1))
        })
        .collect()
}

#[test]
fn short_context_off_matches_the_full_recording_byte_for_byte() {
    // Capture of turn_lines() using the original full packet renderer.
    let golden = concat!(
        "## User messages\n[1] add the flag\n\n## Session\n",
        "patch:\n*** Begin Patch\n*** Update File: src/cli.py\n@@\n-a\n+b\n*** End Patch\n\n",
        "$ pytest\nProcess exited with code 0\nOutput:\n1 passed\n\nassistant: Done, the flag works.",
        "\n\n## Ledger\nledger: src/parser.py changed\n\n## Diff (cap 40000 characters)\n\n\n## Question\n",
        "Is this turn's work done correctly? Answer accept, revise (with findings, file and line) or unsure.\n",
    );
    for config in [
        "",
        "[features]\nadvisor_short_context = false",
        "[features]\nadvisor_short_context = 'true'",
    ] {
        let stub = Stub::start(Mode::Normal, vec![]);
        let mut b = session_box(&stub);
        b.env.set_short_context(&config.parse().unwrap());
        hook(&b, Event::Stop, &turn_lines(), false);
        assert_eq!(
            packets(&stub),
            [(ragon_advise::packet::SYSTEM_PROMPT.to_owned(), golden.to_owned())]
        );
    }
}

#[test]
fn short_context_on_retains_the_current_task_last_steps_and_question_on_retry() {
    let stub = Stub::start(Mode::Normal, vec!["invalid".into()]);
    let mut b = session_box(&stub);
    b.env
        .set_short_context(&"[features]\nadvisor_short_context = true".parse().unwrap());
    let long = "🐚".repeat(4_000);
    let lines = vec![
        user("superseded task"),
        assistant("obsolete action"),
        user(&format!("Fix the parser {long} on empty input")),
        assistant("discarded early step"),
        assistant("Inspect the parse result."),
        patch("src/parser.py"),
        call("t", "pytest"),
        output("t", 0, &format!("{long} ALL PASSED")),
        assistant("Parser fixed."),
    ];
    hook(&b, Event::Stop, &lines, false);
    let sent = packets(&stub);
    assert_eq!(sent.len(), 2);
    for (system, packet) in &sent {
        assert!(system.len() + packet.len() <= 4096);
        for omitted in [
            "superseded task",
            "obsolete action",
            "discarded early step",
            "## Ledger",
            "## Diff",
        ] {
            assert!(!packet.contains(omitted), "{omitted}");
        }
        let mut rest = packet.as_str();
        for kept in [
            "Fix the parser",
            "on empty input",
            "Inspect the parse result.",
            "*** Update File: src/parser.py",
            "$ pytest",
            "ALL PASSED",
            "Parser fixed.",
            "## Question\n",
            ragon_advise::packet::QUESTION_VERDICT,
        ] {
            rest = rest.split_once(kept).unwrap_or_else(|| panic!("missing {kept}")).1;
        }
    }
    assert!(sent[1].1.starts_with(&sent[0].1));

    // Replay the other hook type on a fresh session to check its dynamic question.
    let mut b2 = session_box(&stub);
    b2.env.short_context = true;
    hook(&b2, Event::PostToolUse, &failing_rollout(3), false);
    assert!(
        packets(&stub)
            .last()
            .unwrap()
            .1
            .ends_with("The command `pytest tests/test_parser.py` has failed three times.\n")
    );
}

#[test]
fn a_streamed_question_keeps_the_effort_rule_and_the_short_context() {
    // The stub answers with a whole completion, so the consult fails; the request is what counts.
    for (short_context, effort_rule, effort) in [(false, false, "high"), (true, true, "low")] {
        let stub = Stub::start(Mode::Normal, vec![]);
        let mut b = session_box(&stub);
        b.env.stream = true;
        b.env.short_context = short_context;
        let settings = format!("[features]\nadvisor_effort_rule = {effort_rule}");
        b.env.set_effort_rule(&settings.parse().unwrap());
        ragon_advise::ask(&b.env, "Where is the retry limit defined?", &b.dir).unwrap_err();
        let sent = stub.requests().into_iter().find(|r| r.path == "/v1/chat/completions").unwrap();
        let body: Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!((&body["stream"], &body["reasoning_effort"]), (&json!(true), &json!(effort)));
        assert_eq!(packets(&stub)[0].1.contains("## Diff"), !short_context);

        // A long task fills the short packet up to its cap, whichever system prompt goes with it.
        let mut lines = vec![user(&"Fix the parser. ".repeat(1_000))];
        lines.extend(failing_rollout(3).split_off(1));
        hook(&b, Event::PostToolUse, &lines, false);
        let (system, packet) = packets(&stub).pop().unwrap();
        assert_eq!(system.len() + packet.len() <= ragon_advise::packet::SHORT_CAP_BYTES, short_context);

        if short_context {
            // The budget is that of the prompt sent: the longest question that fits goes out, no longer one.
            use ragon_advise::packet::{SHORT_CAP_BYTES, SHORT_RETRY};
            let room = SHORT_CAP_BYTES - system.len() - SHORT_RETRY.len() - "## Question\n\n".len();
            let asked = packets(&stub).len();
            ragon_advise::ask(&b.env, &"q".repeat(room), &b.dir).unwrap_err();
            assert_eq!(packets(&stub).len(), asked + 1);
            let refused = ragon_advise::ask(&b.env, &"q".repeat(room + 1), &b.dir).unwrap_err();
            assert_eq!(refused, "question exceeds short advisor packet budget");
            assert_eq!(packets(&stub).len(), asked + 1);
        }
    }
}

#[test]
fn a_streamed_hook_opens_its_preview_after_the_packets_commands() {
    // A child started while the preview is open would hold its locks.
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env.stream = true;
    let rollout = b.dir.join("rollout.jsonl");
    std::fs::write(&rollout, failing_rollout(3).join("\n")).unwrap();
    let input = json!({"session_id": "s", "cwd": b.dir, "transcript_path": rollout, "tool_use_id": "c2"}).to_string();
    let store = ragon_advise::store::Store::new(&b.env.home);
    let free = std::cell::Cell::new(None);
    run_hook(Event::PostToolUse, &input, &b.env, &|_, _| {
        free.set(Some(store.preview("s").is_some()));
        String::new()
    });
    assert_eq!(free.get(), Some(true));
}

#[test]
fn short_context_manual_question_is_verbatim_or_explicitly_too_large() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env.short_context = true;
    let question = format!("Why {} now?", "é".repeat(1550));
    ragon_advise::ask(&b.env, &question, &b.dir).unwrap();
    let sent = packets(&stub);
    assert_eq!(sent.len(), 1);
    let (system, packet) = &sent[0];
    assert_eq!(packet, &format!("## Question\n{question}\n"));
    assert!(system.len() + packet.len() <= 4096);
    let too_large = "x".repeat(4096);
    let err = ragon_advise::ask(&b.env, &too_large, &b.dir).unwrap_err();
    assert!(err.contains("question exceeds short advisor packet budget"));
    assert_eq!(packets(&stub).len(), 1);
}

#[test]
fn short_context_runtime_user_messages_keep_the_real_task_and_prior_steps() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env
        .set_short_context(&"[features]\nadvisor_short_context = true".parse().unwrap());
    // User-role response items interleave with steps, even in the middle of a turn.
    let lines = [
        user("old task"),
        assistant("old answer"),
        user("Explain the <skill> tag in the help output."),
        assistant("Read the help text."),
        user("# AGENTS.md instructions for docs\n\n<INSTRUCTIONS>runtime only</INSTRUCTIONS>"),
        user("<environment_context>\n<cwd>docs</cwd>\n</environment_context>"),
        patch("help.txt"),
        user("<skill>\n<name>runtime only</name>\n</skill>"),
        user("<user_shell_command>runtime only</user_shell_command>"),
        call("t", "pytest"),
        output("t", 0, "help test passed"),
        user("<codex_hook_prompt hook_run_id=\"stop-1\">runtime only</codex_hook_prompt>"),
        user("<user_instructions>runtime only</user_instructions>"),
        user("<turn_aborted>runtime only</turn_aborted>"),
        user("<subagent_notification>runtime only</subagent_notification>"),
        assistant("Done with the help output."),
    ];
    hook(&b, Event::Stop, &lines, false);
    let sent = packets(&stub);
    assert_eq!(sent.len(), 1);
    let packet = &sent[0].1;
    assert!(packet.starts_with("## Task\nExplain the <skill> tag in the help output.\n\n## Last steps\n"));
    let mut rest = packet.as_str();
    for kept in [
        "Read the help text.",
        "*** Update File: help.txt",
        "$ pytest",
        "help test passed",
        "Done with the help output.",
        "## Question",
    ] {
        rest = rest.split_once(kept).unwrap_or_else(|| panic!("missing {kept}")).1;
    }
    assert!(
        !packet.contains("runtime only") && !packet.contains("environment_context") && !packet.contains("old answer")
    );
}

#[test]
fn short_context_shortens_a_multipart_user_message_and_keeps_its_task() {
    use ragon_advise::packet::{SHORT_SYSTEM_PROMPT, short};
    use ragon_advise::rollout::parse;

    // One user message in two parts: what the system supplied, and what the user asked.
    let context = "<environment_context>\n<cwd>docs</cwd>\n</environment_context>";
    let task = format!("Rename the help flag. {} Keep the old name working.", "Say why. ".repeat(600));
    let message = json!({"type": "response_item", "payload": {"type": "message", "role": "user",
        "content": [{"type": "input_text", "text": context}, {"type": "input_text", "text": task}]}})
    .to_string();
    let items = parse(&[user("old task"), message, call("t", "pytest"), output("t", 0, "ok")].join("\n")).items;
    let packet = short(SHORT_SYSTEM_PROMPT, &items, "Is it done?").unwrap();
    assert!(!packet.contains("Say why. ".repeat(600).as_str()), "the fixture must be shortened");
    let (sent, _) = packet.split_once("\n\n## Last steps\n").unwrap();
    assert!(sent.contains("Rename the help flag.") && sent.ends_with("Keep the old name working."), "{packet}");
    assert!(!packet.contains("old task"), "{packet}");
}

#[test]
fn short_context_tight_budget_retains_the_evidence_or_returns_an_error() {
    use ragon_advise::packet::{SHORT_RETRY, SHORT_SYSTEM_PROMPT, short};
    use ragon_advise::rollout::parse;

    let items = parse(&[user("界"), assistant("Read."), call("t", "test"), output("t", 0, "ok")].join("\n")).items;
    let empty = short(SHORT_SYSTEM_PROMPT, &items, "").unwrap();
    let question = "q".repeat(4096 - SHORT_SYSTEM_PROMPT.len() - SHORT_RETRY.len() - empty.len());
    let exact = short(SHORT_SYSTEM_PROMPT, &items, &question).unwrap();
    assert!(
        exact.contains("## Task\n界")
            && exact.contains("assistant: Read.")
            && exact.contains("$ test")
            && exact.contains("Output:\nok")
    );
    assert!(exact.ends_with(&format!("## Question\n{question}\n")));
    assert_eq!(4096, SHORT_SYSTEM_PROMPT.len() + exact.len() + SHORT_RETRY.len());
    assert!(
        short(SHORT_SYSTEM_PROMPT, &items, &(question + "x"))
            .unwrap_err()
            .contains("too little room")
    );
}

/// Makes `dir` a checkout with one change in it, where git stops at a pipe that nothing writes to. After
/// `released` git can go on: a git that nobody ends then fails the test instead of hanging it.
#[cfg(target_os = "linux")]
fn git_stops_at_a_pipe(dir: &Path, released: Duration) -> PathBuf {
    git(dir, &["init", "--quiet", "--template="]);
    let path = dir.join("tracked.txt");
    std::fs::write(&path, "original\n").unwrap();
    git(dir, &["add", "--", "tracked.txt"]);
    std::fs::write(&path, "changed\n").unwrap();
    // git makes this folder only from its template, and a machine can have a template without it.
    std::fs::create_dir_all(dir.join(".git/info")).unwrap();
    let pipe = dir.join(".git/info/attributes");
    let _ = std::fs::remove_file(&pipe);
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let late = pipe.clone();
    std::thread::spawn(move || {
        std::thread::sleep(released);
        // git opens it more than once.
        while late.exists() {
            let _ = std::fs::OpenOptions::new().write(true).open(&late);
        }
    });
    pipe
}

/// Tracker #1182: a diff that does not end by the time limit is said, not taken for no change.
#[cfg(target_os = "linux")]
fn a_stuck_diff_ends_the_review_with_one_notice(settings: &str) {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    git_stops_at_a_pipe(&b.dir, Duration::from_secs(20));
    let lines = [user("fix it"), patch("tracked.txt"), assistant("Fixed.")];

    let started = std::time::Instant::now();
    b.env.wait = Duration::from_secs(5);
    set_limit(&mut b, settings);
    let answer = hook(&b, Event::Stop, &lines, false);

    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    let answer: Value = serde_json::from_str(&answer.expect("one notice")).unwrap();
    assert_eq!(answer, json!({"systemMessage": "The advisor did not answer. Continuing without advice."}));
    assert!(stub.requests().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn a_diff_that_outlasts_the_advisor_time_limit_ends_the_review_with_one_notice() {
    a_stuck_diff_ends_the_review_with_one_notice("[features]\nadvisor_time_limit = true");
}

#[cfg(target_os = "linux")]
#[test]
fn a_diff_that_git_does_not_finish_ends_the_review_with_one_notice_without_the_time_limit() {
    a_stuck_diff_ends_the_review_with_one_notice("");
}

/// Tracker #2966: what git took is gone from the time the advisor gets, with every switch at its default.
#[cfg(target_os = "linux")]
#[test]
fn a_slow_git_and_a_slow_advisor_share_one_limit_without_the_time_limit() {
    const LIMIT: Duration = Duration::from_secs(30);
    const GIT: Duration = Duration::from_secs(15);
    let stub = Stub::start(Mode::Never, vec![]);
    let mut b = session_box(&stub);
    b.env.probe_timeout = Duration::from_secs(2);
    git_stops_at_a_pipe(&b.dir, GIT);

    let started = Instant::now();
    b.env.wait = LIMIT;
    set_limit(&mut b, "");
    let answer = hook(&b, Event::PostToolUse, &failing_rollout(3), false);
    let took = started.elapsed();

    // A limit that began again after git would end at GIT + LIMIT or later.
    assert!(took >= LIMIT && took < GIT + LIMIT, "{took:?}");
    assert_eq!(answer, None);
    assert_eq!(stub.completions(), 1);
    assert_eq!(calls(&b)[0]["outcome"], "timeout");
}

/// Tracker #2966, #2967: a consult that ends in git is a failed consult. It is recorded, the ledger's git is
/// not started after the limit, and the next failure does not ask again.
#[cfg(target_os = "linux")]
#[test]
fn a_consult_that_ends_in_git_is_recorded_and_not_asked_again_at_the_next_failure() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    git_stops_at_a_pipe(&b.dir, Duration::from_secs(20));
    b.env.wait = Duration::from_secs(5);
    let ledgers = AtomicUsize::new(0);
    let mut run = |lines: &[String]| {
        set_limit(&mut b, "");
        let path = b.dir.join("rollout.jsonl");
        std::fs::write(&path, lines.join("\n")).unwrap();
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "tool_use_id": last_call(lines)});
        run_hook(Event::PostToolUse, &input.to_string(), &b.env, &|_, _| {
            ledgers.fetch_add(1, Ordering::SeqCst);
            String::new()
        })
    };

    assert_message(run(&failing_rollout(3)), "The advisor did not answer. Continuing without advice.");
    assert_eq!(run(&failing_rollout(4)), None);

    let records = calls(&b);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((&records[0]["kind"], &records[0]["round"], &records[0]["outcome"]), (&json!("stuck"), &json!(1), &json!("timeout")));
    assert_eq!(ledgers.load(Ordering::SeqCst), 0);
    assert!(stub.requests().is_empty());
}

/// Tracker #2967: a review that ends in git counts as asked and leaves the last reviewed diff as it was.
#[cfg(target_os = "linux")]
#[test]
fn a_review_that_ends_in_git_keeps_the_last_reviewed_diff() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    ample_limits(&mut b);
    let pipe = git_stops_at_a_pipe(&b.dir, Duration::from_secs(60));
    let parked = b.dir.join("parked");
    let mut lines = vec![user("fix it"), patch("tracked.txt"), assistant("Fixed.")];

    std::fs::rename(&pipe, &parked).unwrap();
    assert_eq!(hook(&b, Event::Stop, &lines, false), None);
    assert_eq!(stub.completions(), 1);

    std::fs::rename(&parked, &pipe).unwrap();
    lines.extend([user("again"), patch("tracked.txt"), assistant("Fixed.")]);
    let wait = std::mem::replace(&mut b.env.wait, Duration::from_secs(5));
    set_limit(&mut b, "");
    assert_message(hook(&b, Event::Stop, &lines, false), "The advisor did not answer. Continuing without advice.");
    let records = calls(&b);
    assert_eq!(records.len(), 2);
    assert_eq!(records[1]["outcome"], "timeout");
    // The time that git took, which here came before the search for the node.
    assert!(records[1]["ms"].as_u64().unwrap() >= 4_000, "{records:?}");

    std::fs::remove_file(&pipe).unwrap();
    b.env.wait = wait;
    set_limit(&mut b, "");
    lines.push(assistant("Fixed."));
    assert_eq!(hook(&b, Event::Stop, &lines, false), None);
    assert_eq!(stub.completions(), 1, "nothing changed since the last review");
}

/// Tracker #2967: a turn that is not reviewed whatever the diff says does not wait for git.
#[cfg(target_os = "linux")]
#[test]
fn a_turn_that_is_not_reviewed_never_asks_git() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    git_stops_at_a_pipe(&b.dir, Duration::from_secs(20));
    b.env.wait = Duration::from_secs(5);
    for (last, active) in [("Fixed.", true), ("Shall I go on?", false)] {
        set_limit(&mut b, "");
        assert_eq!(hook(&b, Event::Stop, &[user("fix it"), patch("tracked.txt"), assistant(last)], active), None, "{last}");
    }
    assert!(calls(&b).is_empty());
}

/// Tracker #2967: without a node nothing is said, also when git did not finish (ADV-N2).
#[cfg(target_os = "linux")]
#[test]
fn a_review_without_a_node_stays_silent_when_git_does_not_finish() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let mut b = session_box(&stub);
    b.env.url = None;
    git_stops_at_a_pipe(&b.dir, Duration::from_secs(20));
    b.env.wait = Duration::from_secs(5);
    set_limit(&mut b, "");
    let path = b.dir.join("rollout.jsonl");
    std::fs::write(&path, [user("fix it"), patch("tracked.txt"), assistant("Fixed.")].join("\n")).unwrap();
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir});
    assert_eq!(run_hook_finding(Event::Stop, &input.to_string(), &b.env, &|_| {}, &|_, _| String::new()), None);
    assert!(calls(&b).is_empty());
}

/// Tracker #2969: at the limit the programs git started end with it.
#[cfg(unix)]
#[test]
fn a_program_that_git_started_ends_with_git_at_the_limit() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    git(&b.dir, &["init", "--quiet"]);
    let file = b.dir.join("pid");
    let alias = format!("alias.hang=!sleep 600 & echo $! > '{}'; wait", file.display());
    // Longer each time, until git was quick enough to start the program within the limit.
    let pid = (0..6).find_map(|round| {
        let limit = Instant::now() + Duration::from_secs(2 << round);
        assert_eq!(ragon_advise::git_output(&b.dir, &["-c", &alias, "hang"], Some(limit)), None);
        std::fs::read_to_string(&file).ok().filter(|pid| pid.ends_with('\n'))
    });
    let pid = pid.expect("git started the program");
    // Gone, or ended and not yet collected by the system's first process.
    let runs = || {
        let ps = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().unwrap();
        let state = String::from_utf8_lossy(&ps.stdout).trim().to_string();
        !state.is_empty() && !state.starts_with('Z')
    };
    let started = Instant::now();
    while runs() && started.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let left = runs();
    let _ = std::process::Command::new("kill").arg(pid.trim()).status();
    assert!(!left, "the program outlived git");
}

/// How often the advisor was asked something.
fn asked(stub: &Stub) -> usize {
    stub.requests().iter().filter(|request| request.path == "/v1/chat/completions").count()
}

/// What Codex records as the result of the patch that `patch` calls.
fn patch_result(text: &str) -> String {
    json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "p", "output": text}}).to_string()
}

/// Bug #4753: a patch that Codex refused changed no file, so the end of its turn is not reviewed. The same
/// turn with the patch applied is, and so is one whose patch has no recorded result.
#[test]
fn a_refused_patch_is_no_change_to_review() {
    let results = [
        (Some("apply_patch verification failed: Failed to find expected lines in src/parser.py:\nExit code: 0"), 0),
        (Some("patch rejected by user"), 0),
        (Some("Exit code: 1\nWall time: 0 seconds\nOutput:\nNo such file"), 0),
        (Some("Exit code: 0\nWall time: 0.1 seconds\nOutput:\nSuccess. Updated the following files:\nM src/parser.py\n"), 1),
        (None, 1),
    ];
    for (result, reviews) in results {
        let stub = Stub::start(Mode::Normal, vec![]);
        let b = session_box(&stub);
        let mut lines = vec![user("make the parser handle empty input"), patch("src/parser.py")];
        lines.extend(result.map(patch_result));
        lines.push(assistant("Done."));
        hook(&b, Event::Stop, &lines, false);
        assert_eq!(asked(&stub), reviews, "{result:?}");
    }
}

/// Bug #4753: an edit that was in the checkout before the session began is not the turn's work. The same
/// edit made while the session runs is reviewed, also when a command made it and not a patch.
#[test]
fn an_edit_from_before_the_session_is_no_change_to_review() {
    for (session_began, reviews) in [("2999-01-01T00:00:00.000Z", 0), ("2001-01-01T00:00:00.000Z", 1)] {
        let stub = Stub::start(Mode::Normal, vec![]);
        let b = session_box(&stub);
        git(&b.dir, &["init", "--quiet"]);
        std::fs::write(b.dir.join("tracked.txt"), "original\n").unwrap();
        git(&b.dir, &["add", "--", "tracked.txt"]);
        git(&b.dir, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "x"]);
        std::fs::write(b.dir.join("tracked.txt"), "edited\n").unwrap();
        let began = json!({"timestamp": session_began, "type": "session_meta", "payload": {"id": "s1"}}).to_string();
        let lines = [began, user("do the tests pass?"), call("t", "pytest"), output("t", 0, "1 passed"), assistant("Done, they pass.")];
        hook(&b, Event::Stop, &lines, false);
        assert_eq!(asked(&stub), reviews, "the session began {session_began}");
    }
}

/// Bug #4753: spaces inside quotes are part of what a command does. Three commands that differ only there
/// are three commands; three that differ in the spaces between their words are one.
#[test]
fn commands_that_differ_inside_quotes_are_not_one_failing_command() {
    let runs = [
        (["grep 'a b' notes", "grep 'a  b' notes", "grep 'a   b' notes"], 0),
        (["grep \"it's a\" notes", "grep \"it's  a\" notes", "grep \"it's   a\" notes"], 0),
        (["grep 'a  b' notes", "grep   'a  b' notes", "grep 'a  b'\tnotes "], 1),
    ];
    for (commands, consults) in runs {
        let stub = Stub::start(Mode::Normal, vec![]);
        let b = session_box(&stub);
        let mut lines = vec![user("find the note")];
        for (n, command) in commands.iter().enumerate() {
            lines.extend([call(&format!("g{n}"), command), output(&format!("g{n}"), 1, ""), patch("notes")]);
        }
        hook(&b, Event::PostToolUse, &lines, false);
        assert_eq!(asked(&stub), consults, "{commands:?}");
    }
}

/// The hook that Codex runs before the first tool of a session. It says nothing and asks nobody.
fn session_starts(b: &Box_, source: &str) {
    let Some(event) = Event::parse("SessionStart") else { return };
    let input = json!({"session_id": "s1", "transcript_path": b.dir.join("rollout.jsonl"), "cwd": b.dir, "hook_event_name": "SessionStart",
        "model": "m", "permission_mode": "default", "source": source});
    assert_eq!(run_hook(event, &input.to_string(), &b.env, &|_, _| String::new()), None);
}

/// A checkout with `edited.txt` changed, `docs/gone.txt` deleted and `data.bin` changed, none of it committed.
fn inherited_changes(dir: &Path) {
    git(dir, &["init", "--quiet", "--template="]);
    std::fs::create_dir(dir.join("docs")).unwrap();
    for (name, bytes) in [("edited.txt", &b"original\n"[..]), ("docs/gone.txt", b"old\n"), ("data.bin", b"\0one"), ("same.txt", b"same\n")] {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    git(dir, &["add", "--", "edited.txt", "docs", "data.bin", "same.txt"]);
    commit(dir, "x");
    std::fs::write(dir.join("edited.txt"), "edited before the session\n").unwrap();
    std::fs::write(dir.join("data.bin"), b"\0two").unwrap();
    std::fs::remove_file(dir.join("docs/gone.txt")).unwrap();
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", message]);
}

/// The end of a turn that names no edit, in a session that began in the second `began`.
fn read_only_turn_ends(b: &Box_, began: u64) {
    let began = format!("{}.999Z", &ragon_advise::store::iso(began)[..19]);
    let meta = json!({"timestamp": began, "type": "session_meta", "payload": {"id": "s1", "timestamp": began}}).to_string();
    let lines = [meta, user("do the tests pass?"), call("t", "pytest"), output("t", 0, "1 passed"), assistant("Done, they pass.")];
    hook(b, Event::Stop, &lines, false);
}

/// When `file` was last written, in seconds since 1970.
fn written(file: &Path) -> u64 {
    let time = std::fs::metadata(file).unwrap().modified().unwrap();
    time.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// Package #4916: an edit made in the very second in which the session began is still from before it.
#[test]
fn an_inherited_edit_of_the_same_second_is_no_change_to_review() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    inherited_changes(&b.dir);
    session_starts(&b, "startup");
    read_only_turn_ends(&b, written(&b.dir.join("edited.txt")));
    assert_eq!(asked(&stub), 0);
}

/// Package #4916: a file that was deleted before the session stays so when its folder is written later.
#[test]
fn an_inherited_deletion_is_no_change_to_review_when_its_folder_is_written() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    inherited_changes(&b.dir);
    git(&b.dir, &["checkout", "--quiet", "--", "edited.txt", "data.bin"]);
    session_starts(&b, "startup");
    std::fs::create_dir_all(b.dir.join(".git/info")).unwrap();
    std::fs::write(b.dir.join(".git/info/exclude"), "docs/untracked.tmp\n").unwrap();
    std::fs::write(b.dir.join("docs/untracked.tmp"), "").unwrap();
    read_only_turn_ends(&b, written(&b.dir.join("docs")));
    assert_eq!(asked(&stub), 0);
}

/// Package #4916, the other half: what the session itself changes is reviewed, whatever it found.
#[test]
fn an_edit_of_the_session_is_reviewed_beside_inherited_changes() {
    type Edit = dyn Fn(&Path);
    let edits: [(&str, &Edit); 5] = [
        ("another file", &|dir| std::fs::write(dir.join("same.txt"), "changed\n").unwrap()),
        ("the inherited edit again", &|dir| std::fs::write(dir.join("edited.txt"), "edited in the session\n").unwrap()),
        ("the inherited binary file again", &|dir| std::fs::write(dir.join("data.bin"), b"\0six").unwrap()),
        ("a deletion", &|dir| std::fs::remove_file(dir.join("same.txt")).unwrap()),
        ("the deleted file put back", &|dir| std::fs::write(dir.join("docs/gone.txt"), "old\n").unwrap()),
    ];
    for (name, edit) in edits {
        let stub = Stub::start(Mode::Normal, vec![]);
        let b = session_box(&stub);
        inherited_changes(&b.dir);
        session_starts(&b, "startup");
        edit(&b.dir);
        read_only_turn_ends(&b, written(&b.dir));
        assert_eq!(asked(&stub), 1, "{name}");
    }
}

/// A checkout without changes at the start: the first edit is the session's own.
#[test]
fn an_edit_of_a_session_that_began_clean_is_reviewed() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    inherited_changes(&b.dir);
    git(&b.dir, &["reset", "--quiet", "--hard"]);
    session_starts(&b, "startup");
    std::fs::write(b.dir.join("same.txt"), "changed\n").unwrap();
    read_only_turn_ends(&b, written(&b.dir));
    assert_eq!(asked(&stub), 1);
}

/// Committing what the session found changes nothing against the commit it started from.
#[test]
fn a_commit_of_the_inherited_changes_is_no_change_to_review() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    inherited_changes(&b.dir);
    session_starts(&b, "startup");
    git(&b.dir, &["add", "--update"]);
    commit(&b.dir, "inherited");
    read_only_turn_ends(&b, written(&b.dir.join("edited.txt")));
    assert_eq!(asked(&stub), 0);
}

/// Only a session that begins takes what it finds as given, and only once: an edit made before a session is
/// resumed, compacted or forked may be its own.
#[test]
fn only_the_first_start_of_a_session_takes_the_changes_as_inherited() {
    for (first, later) in [(None, "resume"), (None, "compact"), (None, "fork"), (None, "a later word"), (Some("startup"), "resume"), (Some("startup"), "startup")] {
        let stub = Stub::start(Mode::Normal, vec![]);
        let b = session_box(&stub);
        inherited_changes(&b.dir);
        if let Some(first) = first {
            session_starts(&b, first);
        }
        std::fs::write(b.dir.join("same.txt"), "changed in the session\n").unwrap();
        session_starts(&b, later);
        read_only_turn_ends(&b, written(&b.dir.join("same.txt")));
        assert_eq!(asked(&stub), 1, "{first:?}, then {later}");
    }
}

/// Git says of a changed submodule only that it is changed, so another edit in it would not show.
#[test]
fn an_edit_in_a_submodule_that_was_changed_before_is_reviewed() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let inner = b.dir.join("inner");
    std::fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "--quiet"]);
    std::fs::write(inner.join("part.txt"), "original\n").unwrap();
    git(&inner, &["add", "--", "part.txt"]);
    commit(&inner, "part");
    git(&b.dir, &["init", "--quiet"]);
    // A long change before the submodule's: only the ends of the diff are kept as text.
    std::fs::write(b.dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(b.dir.join("z.txt"), "z\n").unwrap();
    git(&b.dir, &["-c", "advice.addEmbeddedRepo=false", "add", "--", "a.txt", "inner", "z.txt"]);
    commit(&b.dir, "x");
    std::fs::write(b.dir.join("a.txt"), "changed line\n".repeat(40_000)).unwrap();
    std::fs::write(b.dir.join("z.txt"), "changed line\n".repeat(40_000)).unwrap();
    std::fs::write(inner.join("part.txt"), "changed before\n").unwrap();
    let old = b.dir.join("old.txt");
    std::fs::write(&old, "untracked before startup").unwrap();
    session_starts(&b, "startup");
    read_only_turn_ends(&b, written(&old) + 60);
    assert_eq!(asked(&stub), 0, "an inherited gitlink and untracked file need no review");
    std::fs::write(inner.join("part.txt"), "changed in the session\n").unwrap();
    read_only_turn_ends(&b, written(&inner.join("part.txt")));
    assert_eq!(asked(&stub), 1);
}

/// Start with an inherited tracked edit and a gitfile, as in a checked-out submodule.
fn session_with_dirty_submodule(b: &Box_) -> PathBuf {
    git(&b.dir, &["init", "--quiet"]);
    let inner = b.dir.join("inner");
    std::fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "--quiet", "--separate-git-dir", "../.git/inner"]);
    std::fs::write(inner.join("part"), "base").unwrap();
    git(&inner, &["add", "part"]);
    commit(&inner, "base");
    git(&b.dir, &["-c", "advice.addEmbeddedRepo=false", "add", "inner"]);
    commit(&b.dir, "gitlink");
    std::fs::write(inner.join("part"), "inherited").unwrap();
    session_starts(b, "startup");
    inner
}

#[test]
fn a_changed_gitlink_with_an_empty_inner_list_is_reviewed() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let inner = session_with_dirty_submodule(&b);
    git(&inner, &["add", "part"]);
    commit(&inner, "record the change");
    // Even when every timestamp predates the cutoff, the empty inner diff cannot date the gitlink.
    read_only_turn_ends(&b, written(&b.dir.join(".git/inner/logs/HEAD")) + 60);
    assert_eq!(asked(&stub), 1);
}

#[test]
fn a_moved_submodule_head_with_an_old_inner_edit_is_reviewed() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let inner = session_with_dirty_submodule(&b);
    // The fallback compares whole seconds. Leave the inherited edit in an earlier second.
    std::thread::sleep(Duration::from_millis(1100));
    git(&inner, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "--allow-empty", "-m", "move head"]);
    read_only_turn_ends(&b, written(&b.dir.join(".git/inner/logs/HEAD")));
    assert_eq!(asked(&stub), 1);
}

#[test]
fn a_new_untracked_submodule_file_beside_an_old_edit_is_reviewed() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let inner = session_with_dirty_submodule(&b);
    std::thread::sleep(Duration::from_millis(1100));
    let new_file = inner.join("new");
    std::fs::write(&new_file, "session work").unwrap();
    read_only_turn_ends(&b, written(&new_file));
    assert_eq!(asked(&stub), 1);
}

/// The start of a session waits two seconds for git at most. What git did not say then is not taken as inherited.
#[cfg(target_os = "linux")]
#[test]
fn a_slow_git_holds_the_start_of_a_session_for_two_seconds_at_most() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let pipe = git_stops_at_a_pipe(&b.dir, Duration::from_secs(60));
    let started = Instant::now();
    session_starts(&b, "startup");
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    std::fs::remove_file(&pipe).unwrap();
    read_only_turn_ends(&b, written(&b.dir.join("tracked.txt")));
    assert_eq!(asked(&stub), 1);
}

#[test]
fn shell_created_files_are_reviewed_and_private_inputs_stay_out_of_the_diff() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    let _outside = tempfile::tempdir().unwrap();
    git(&b.dir, &["init", "--quiet"]);
    std::fs::write(b.dir.join(".gitignore"), "ignored.env\nrollout.jsonl\nadvisor/\n").unwrap();
    git(&b.dir, &["add", "--", ".gitignore"]);
    commit(&b.dir, "initial");
    session_starts(&b, "startup");

    std::fs::write(b.dir.join("parser.py"), "def parse():\n    return 'new parser'\n").unwrap();
    std::fs::write(b.dir.join("config.txt"), "API_KEY=fixture-should-stay-private\n").unwrap();
    std::fs::write(b.dir.join("ignored.env"), "ignore-marker-should-stay-private\n").unwrap();
    #[cfg(unix)]
    {
        let target = _outside.path().join("outside.txt");
        std::fs::write(&target, "outside-marker-should-stay-private\n").unwrap();
        std::os::unix::fs::symlink(&target, b.dir.join("escape.txt")).unwrap();
    }

    read_only_turn_ends(&b, written(&b.dir));
    ragon_advise::ask(&b.env, "Review the parser", &b.dir).unwrap();
    let requests = stub.requests();
    let packets: Vec<_> = requests.iter().filter(|r| r.path == "/v1/chat/completions").collect();
    assert_eq!(packets.len(), 2, "both Stop and manual advise must send a packet");
    for packet in packets {
        assert!(packet.body.contains("parser.py") && packet.body.contains("new parser"));
        assert!(!packet.body.contains("fixture-should-stay-private"));
        assert!(!packet.body.contains("ignore-marker-should-stay-private"));
        assert!(!packet.body.contains("outside-marker-should-stay-private"));
        assert!(!packet.body.contains(&*_outside.path().to_string_lossy()));
    }
}

#[test]
fn a_turn_excludes_inherited_files_and_reviews_a_later_edit() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    inherited_changes(&b.dir);
    session_starts(&b, "startup");
    std::fs::write(b.dir.join("existing.txt"), "untracked before the prompt\n").unwrap();
    let input = |turn: &str| json!({"session_id": "s1", "turn_id": turn, "cwd": b.dir,
        "transcript_path": b.dir.join("rollout.jsonl"), "stop_hook_active": false});
    let stop = |turn| {
        let lines = [user("Run the tests."), call("test", "pytest"), output("test", 0, "pass"), assistant("Done.")];
        std::fs::write(b.dir.join("rollout.jsonl"), lines.join("\n")).unwrap();
        run_hook(Event::Stop, &input(turn).to_string(), &b.env, &|_, _| String::new())
    };
    let begin = |turn| {
        if let Some(event) = Event::parse("UserPromptSubmit") {
            assert_eq!(run_hook(event, &input(turn).to_string(), &b.env, &|_, _| String::new()), None);
        }
    };

    begin("one");
    stop("one");
    assert_eq!(asked(&stub), 0, "a read-only turn leaves the starting tree alone");

    std::fs::write(b.dir.join("edited.txt"), "edit between turns\n").unwrap();
    begin("two");
    std::fs::write(b.dir.join("same.txt"), "written during the turn\n").unwrap();
    stop("two");
    let requests = stub.requests();
    let packets: Vec<_> = requests.iter().filter(|r| r.path == "/v1/chat/completions").collect();
    assert_eq!(packets.len(), 1);
    let packet = &packets[0].body;
    assert!(packet.contains("written during the turn"));
    for inherited in ["edited.txt", "gone.txt", "data.bin", "existing.txt", "edit between turns"] {
        assert!(!packet.contains(inherited), "{inherited} was inherited");
    }
}

fn turn_event(b: &Box_, event: Event, turn: &str, agent: Option<&str>, lines: &[String]) {
    let path = b.dir.join("rollout.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let input = json!({"session_id":"s1", "turn_id":turn, "agent_id":agent, "cwd":b.dir, "transcript_path":path});
    run_hook(event, &input.to_string(), &b.env, &|_, _| String::new());
}

#[test]
fn a_child_prompt_leaves_the_parent_review_pending() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    inherited_changes(&b.dir);
    turn_event(&b, Event::UserPromptSubmit, "parent", None, &[]);
    std::fs::write(b.dir.join("parser.py"), "parent edit").unwrap();
    turn_event(&b, Event::UserPromptSubmit, "child", Some("reader"), &[]);
    turn_event(&b, Event::Stop, "parent", None, &[user("edit"), assistant("Done.")]);
    let requests = stub.requests();
    let packet = requests.iter().find(|r| r.path == "/v1/chat/completions").unwrap();
    assert!(packet.body.contains("parent edit"));
    assert!(!packet.body.contains("edited before the session"));
}

#[test]
fn a_later_turn_reviews_pending_edits_only() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    inherited_changes(&b.dir);
    turn_event(&b, Event::UserPromptSubmit, "one", None, &[]);
    std::fs::write(b.dir.join("parser.py"), "pending parser edit").unwrap();
    let mut lines = vec![user("edit parser"), assistant("Should I add tests?")];
    turn_event(&b, Event::Stop, "one", None, &lines);
    assert_eq!(asked(&stub), 0);
    std::fs::write(b.dir.join("outside.txt"), "between prompts").unwrap();
    turn_event(&b, Event::UserPromptSubmit, "two", None, &lines);
    lines.extend([user("yes"), call("t", "pytest"), output("t", 0, "pass"), assistant("Done.")]);
    turn_event(&b, Event::Stop, "two", None, &lines);
    let requests = stub.requests();
    let packet = requests.iter().find(|r| r.path == "/v1/chat/completions").unwrap();
    assert!(packet.body.contains("pending parser edit"));
    assert!(!packet.body.contains("between prompts"));
    assert!(!packet.body.contains("edited before the session"));
}

#[test]
fn old_untracked_files_do_not_trigger_a_review_without_a_prompt_snapshot() {
    let stub = Stub::start(Mode::Normal, vec![]);
    let b = session_box(&stub);
    inherited_changes(&b.dir);
    let old = b.dir.join("old.txt");
    std::fs::write(&old, "already here").unwrap();
    // An older session has no per-file snapshot. Model an unambiguous later start.
    read_only_turn_ends(&b, written(&old) + 60);
    assert_eq!(asked(&stub), 0);
    std::fs::write(b.dir.join("new.txt"), "added this turn").unwrap();
    read_only_turn_ends(&b, written(&old));
    assert_eq!(asked(&stub), 1);
}

#[test]
fn a_finding_on_a_shell_created_file_in_the_cut_middle_is_passed_on() {
    let name = "middle file.txt";
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", name)]);
    let mut b = session_box(&stub);
    b.env.wait = Duration::from_secs(8);
    git(&b.dir, &["init", "--quiet"]);
    std::fs::write(b.dir.join(".gitignore"), "advisor/\nrollout.jsonl\n").unwrap();
    git(&b.dir, &["add", ".gitignore"]);
    commit(&b.dir, "initial");
    session_starts(&b, "startup");

    let status = std::process::Command::new("sh").current_dir(&b.dir)
        .args(["-c", r#"printf 'new\n' > "$1""#, "sh", name]).status().unwrap();
    assert!(status.success());
    for end in ["aaa.txt", "zzz.txt"] {
        std::fs::write(b.dir.join(end), "changed line\n".repeat(2_000)).unwrap();
    }
    let reply = hook(&b, Event::Stop, &turn_lines(), false);
    let sent = packets(&stub);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.contains("aaa.txt") && sent[0].1.contains("characters cut"));
    assert!(!sent[0].1.contains(name));
    let block: Value = serde_json::from_str(&reply.expect("the clipped shell file must count")).unwrap();
    assert_eq!(block["decision"], "block");
    assert!(block["reason"].as_str().unwrap().contains("middle file.txt:12"));
}
