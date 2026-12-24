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

fn hook(b: &Box_, event: Event, lines: &[String], active: bool) -> Option<String> {
    let path = b.dir.join("rollout.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir, "stop_hook_active": active});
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
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir});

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
        let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir}).to_string();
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
    assert!(!b.env.skip_file.exists(), "the old skip is cleared");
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
fn a_revise_that_asks_for_unrelated_work_is_dropped() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.replace("src/parser.py", "docs/unrelated.md")]);
    let b = session_box(&stub);
    assert_eq!(hook(&b, Event::Stop, &turn_lines(), false), None);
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
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir}).to_string();
    for (failures, expected) in [(1, 0), (2, 0), (3, 1)] {
        std::fs::write(&path, failing_rollout(failures).join("\n")).unwrap();
        run_hook_finding(Event::PostToolUse, &input, &unknown, &find, &|_, _| String::new());
        assert_eq!((searches.load(Ordering::SeqCst), stub.completions()), (expected, expected), "after {failures} failures");
    }
    unknown.level = ragon_advise::hook::Level::Off;
    std::fs::write(&path, failing_rollout(4).join("\n")).unwrap();
    assert_eq!(run_hook_finding(Event::PostToolUse, &input, &unknown, &find, &|_, _| String::new()), None);
    assert_eq!(searches.load(Ordering::SeqCst), 1);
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
    let input = json!({"session_id": "s1", "transcript_path": path, "cwd": b.dir}).to_string();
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
    assert_eq!(Event::parse("SessionStart"), None);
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
    let old = home.join("gone.log");
    std::fs::write(&old, "x").unwrap();
    ragon_advise::store::Store::new(&home).prune(Duration::ZERO);
    assert!(!old.exists() && home.join("calls.jsonl").exists(), "old session files go, the call record stays");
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
    let input = json!({"session_id": "s", "cwd": b.dir, "transcript_path": rollout}).to_string();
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
fn short_context_tight_budget_retains_the_evidence_or_returns_an_error() {
    use ragon_advise::packet::{SHORT_RETRY, SHORT_SYSTEM_PROMPT, short};
    use ragon_advise::rollout::parse;

    let items = parse(&[user("界"), assistant("Read."), call("t", "test"), output("t", 0, "ok")].join("\n"));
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
