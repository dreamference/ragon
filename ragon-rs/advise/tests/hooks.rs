//! ADV-T1, ADV-T2 and ADV-T3 of specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md, against the stub advisor,
//! plus the gate rules (rulings 74, 78), the packet order, fail-open and the local call record.
use ragon_advise::stub::{Mode, Stub};
use ragon_advise::{Env, Event, run_hook};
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

// ---- AD1 F2: https to a paired node's pinned identity; plain http for this machine only ----------

#[test]
fn ad1_f2_no_hostname_makes_an_address_local_and_no_token_goes_in_clear() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let port = stub.url().rsplit(':').next().unwrap().trim_end_matches('/').to_string();
    for host in ["localhost", "169.254.169.254", "metadata", "evil.internal", "attacker.lan", "10.1.2.3", "192.168.1.9"] {
        let mut b = session_box(&stub);
        b.env.url = Some(format!("http://{host}:{port}"));
        b.env.token = Some("secret".into());
        let started = Instant::now();
        assert_eq!(hook(&b, Event::PostToolUse, &failing_rollout(3), false), None, "{host}");
        assert!(started.elapsed() < Duration::from_secs(1), "{host}: refused before any connection");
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

// ---- AD1 F2: the node's identity is its pinned CA, nothing else ------------------------------------

struct Ca {
    cert: rcgen::Certificate,
    issuer: rcgen::Issuer<'static, rcgen::KeyPair>,
}

fn new_ca(name: &str) -> Ca {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec![]).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.distinguished_name.push(rcgen::DnType::CommonName, name);
    let cert = params.self_signed(&key).unwrap();
    Ca { cert, issuer: rcgen::Issuer::new(params, key) }
}

/// A one-purpose TLS node on loopback with a certificate `ca` issued for 127.0.0.1; answers
/// `GET /v1/models` as a ready advisor. Serves until the process ends.
fn tls_node(ca: &Ca) -> u16 {
    use std::io::{Read, Write};
    let key = rcgen::KeyPair::generate().unwrap();
    let leaf = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap().signed_by(&key, &ca.issuer).unwrap();
    let chain = vec![leaf.der().clone()];
    let private = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    let config = std::sync::Arc::new(
        rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, private)
            .unwrap(),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let config = config.clone();
            std::thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::StreamOwned::new(conn, stream);
                let mut seen = Vec::new();
                let mut buf = [0u8; 512];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                let body = r#"{"data":[{"id":"advisor-model","state":"ready"}]}"#;
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = tls.write_all(reply.as_bytes());
                let _ = tls.flush();
                tls.conn.send_close_notify();
                let _ = tls.flush();
            });
        }
    });
    port
}

#[test]
fn ad1_f2_a_node_is_trusted_only_through_the_ca_that_issued_its_certificate() {
    use ragon_advise::client::{self, Probe};
    let (pinned, other) = (new_ca("the paired node's CA"), new_ca("some other CA"));
    let port = tls_node(&pinned);
    let endpoint = |ca: &Ca| {
        let mut ep = client::parse_url(&format!("https://127.0.0.1:{port}"), None).unwrap();
        ep.ca_pem = Some(ca.cert.pem());
        ep
    };
    // the control: the CA that issued the node's certificate
    match client::probe(&endpoint(&pinned), Duration::from_secs(5)) {
        Probe::Ready(model) => assert_eq!(model, "advisor-model"),
        other => panic!("the issuing CA must be trusted: {other:?}"),
    }
    // a different, perfectly valid CA is not the node's identity
    match client::probe(&endpoint(&other), Duration::from_secs(5)) {
        Probe::Down(why) => assert!(!why.is_empty()),
        other => panic!("a certificate from another CA must be refused: {other:?}"),
    }
}

// ---- AD1 F4: what the advisor keeps is owner-only, an existing folder or file included ------------

#[cfg(unix)]
#[test]
fn ad1_f4_the_advisor_folder_and_files_are_owner_only_even_when_they_already_exist() {
    use std::os::unix::fs::PermissionsExt;
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let b = session_box(&stub);
    let home = b.env.home.clone();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(home.join("calls.jsonl"), "").unwrap();
    std::fs::set_permissions(home.join("calls.jsonl"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let _ = hook(&b, Event::PostToolUse, &failing_rollout(3), false);
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&home), 0o700);
    let mut seen = 0;
    for entry in std::fs::read_dir(&home).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            seen += 1;
            assert_eq!(mode(&path), 0o600, "{path:?}");
        }
    }
    assert!(seen >= 2, "calls.jsonl, a state file and a log were written");
}
