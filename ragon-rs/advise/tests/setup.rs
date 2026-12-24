//! The exports and the off-by-default come from the setup
//! state: set up, not set up and removed.
use ragon_advise::setup::{self, Setup};
use ragon_advise::stub::{Mode, Stub};
use serde_json::json;
use ragon_advise::{Env, Event, run_hook};
use std::path::PathBuf;

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-advise-setup-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn state(dir: &PathBuf, json: &str) {
    std::fs::write(dir.join("state.json"), json).unwrap();
}

const PEER_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPEER\n";

/// What `ragon-admin advisor setup` leaves: the pairing's key files, the CA file and `link.bind`.
/// Returns the CA path (empty when `ca` is false).
fn pairing(dir: &PathBuf, peer: &str, url: &str, ca: bool) -> String {
    let ca_file = if ca { dir.join("ca.pem").to_string_lossy().to_string() } else { String::new() };
    if ca {
        std::fs::write(&ca_file, "CA-PEM").unwrap();
    }
    std::fs::write(dir.join("link.key"), "KEY").unwrap();
    std::fs::write(dir.join("link.peers"), PEER_KEY).unwrap();
    let ca_bytes: &[u8] = if ca { b"CA-PEM" } else { b"" };
    let digest = setup::binding_digest(peer, url, &ca_file, ca_bytes, b"KEY", PEER_KEY.as_bytes());
    std::fs::write(dir.join("link.bind"), format!("{digest}\n")).unwrap();
    ca_file
}

/// The state of a finished setup; the CA is a native path, so on Windows it holds backslashes.
fn installed(dir: &PathBuf, peer: &str, url: &str, ca_file: &str) {
    let recorded = json!({"installed": true, "half": 0, "peer": peer, "link": "1 ms", "url": url, "ca_file": ca_file});
    state(dir, &recorded.to_string());
}

fn install(dir: &PathBuf, url: &str, ca: bool) -> String {
    let ca_file = pairing(dir, "b", url, ca);
    installed(dir, "b", url, &ca_file);
    ca_file
}

/// The vector `dreamference/advisor/link_binding.py` also computes (tests/test_advisor_command.py).
const VECTOR: &str = "3478a37988a0a809df30f3abe7c37d3929fba8db10b347fa0af126ffb2fca6a4";
const REMOVED: &str = r#"{"installed": false, "half": null, "peer": "b", "link": "1 ms", "url": "", "ca_file": ""}"#;

#[test]
fn a_set_up_advisor_exports_the_url_the_ca_and_the_pairings_identity() {
    let d = dir("up");
    let ca = install(&d, "https://advisor.test:8730", true);
    let pair = std::fs::read_to_string(d.join("link.bind")).unwrap().trim().to_string();
    let vars = setup::exports(&setup::read(&d));
    assert_eq!(
        vars,
        vec![
            ("RAGON_ADVISOR_URL", "https://advisor.test:8730".to_string()),
            ("RAGON_ADVISOR_PAIR", pair),
            ("RAGON_ADVISOR_CA", ca),
        ]
    );
}

#[test]
fn a_ca_path_with_backslashes_is_read_as_written() {
    // What a Windows path looks like in the state; `\p` is no JSON escape, so it must be written as one.
    let d = dir("back\\path");
    let ca = install(&d, "https://advisor.test:8730", true);
    assert!(ca.contains('\\'));
    assert_eq!(setup::read(&d).ca_file, ca);
    assert_eq!(setup::exports(&setup::read(&d)).len(), 3);
}

#[test]
fn a_box_that_was_never_set_up_exports_nothing() {
    let d = dir("never");
    assert_eq!(setup::read(&d), Setup::default());
    assert!(setup::exports(&setup::read(&d)).is_empty());
    state(&d, "not json");
    assert!(setup::exports(&setup::read(&d)).is_empty());
}

#[test]
fn a_removed_advisor_exports_nothing_even_with_a_stale_address() {
    let d = dir("removed");
    state(&d, REMOVED);
    assert!(setup::exports(&setup::read(&d)).is_empty());
    state(&d, r#"{"installed": false, "url": "https://advisor.test:8730"}"#);
    assert!(setup::exports(&setup::read(&d)).is_empty());
}

#[test]
fn an_address_without_a_ca_exports_no_ca() {
    let d = dir("noca");
    install(&d, "http://127.0.0.1:8730", false);
    let names: Vec<_> = setup::exports(&setup::read(&d)).into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["RAGON_ADVISOR_URL", "RAGON_ADVISOR_PAIR"]);
}

#[test]
fn off_comes_from_the_setup_state_not_from_the_url_being_unset() {
    // An address is set, but the state says not set up: the hook consults nothing.
    let d = dir("gate");
    let mut env = Env::new(&d.join("advisor"));
    env.url = Some("http://127.0.0.1:9".to_string());
    env.set_up = false;
    let input = r#"{"hook_event_name":"Stop","transcript_path":"/nonexistent"}"#;
    let ledger = |_: &str, _: &std::path::Path| String::new();
    assert!(run_hook(Event::Stop, input, &env, &ledger).is_none());
    assert!(!d.join("advisor/calls.jsonl").exists(), "nothing is recorded: no consult was made");
    // The time-limit switch reports a pair that does not answer; a box without a setup has no pair.
    env.set_time_limit(&"[features]\nadvisor_time_limit = true".parse().unwrap(), std::time::Instant::now());
    let rollout = d.join("rollout.jsonl");
    stuck_transcript(&rollout);
    let stuck = json!({"session_id": "s1", "transcript_path": rollout, "cwd": d, "stop_hook_active": false, "tool_use_id": "c2"}).to_string();
    assert_eq!(run_hook(Event::PostToolUse, &stuck, &env, &ledger), None);
    env.set_up = true;
    env.url = None;
    let shown = run_hook(Event::PostToolUse, &stuck, &env, &ledger).expect("a set-up pair that is not found is reported");
    assert!(shown.contains("did not answer"), "{shown}");
}

#[test]
fn the_binding_digest_is_the_vector_the_python_setup_computes() {
    let digest = setup::binding_digest("b", "https://advisor.test:8730", "/x/ca.pem", b"CA-PEM", b"KEY", b"ssh-ed25519 AAAA");
    assert_eq!(digest, VECTOR);
}

#[test]
fn an_address_without_a_pairing_provenance_exports_nothing() {
    // AD1 F1: installed and a URL alone (a hand-written or copied state, or an environment-selected
    // folder) do not make the endpoint paired.
    let d = dir("noprov");
    let url = "https://advisor.test:8730";
    let ca = install(&d, url, true);
    assert_eq!(setup::exports(&setup::read(&d)).len(), 3, "the control: a real pairing");
    for name in ["link.key", "link.peers", "link.bind"] {
        let saved = std::fs::read(d.join(name)).unwrap();
        std::fs::remove_file(d.join(name)).unwrap();
        assert!(setup::exports(&setup::read(&d)).is_empty(), "{name} missing");
        std::fs::write(d.join(name), saved).unwrap();
    }
    installed(&d, "", url, &ca);
    assert!(setup::exports(&setup::read(&d)).is_empty(), "no peer recorded");
}

#[test]
fn an_endpoint_that_is_not_the_one_the_pairing_was_bound_to_exports_nothing() {
    // AD1 F1: the binding ties the address and the CA to the peer's key files.
    let d = dir("bound");
    let ca = install(&d, "https://advisor.test:8730", true);
    assert_eq!(setup::exports(&setup::read(&d)).len(), 3);
    // another address in the state
    installed(&d, "b", "https://other.test:8730", &ca);
    assert!(setup::exports(&setup::read(&d)).is_empty(), "address edited");
    // another peer name
    installed(&d, "c", "https://advisor.test:8730", &ca);
    assert!(setup::exports(&setup::read(&d)).is_empty(), "peer renamed");
    // another CA path with the same bytes, and the same path with other bytes
    install(&d, "https://advisor.test:8730", true);
    std::fs::write(d.join("ca.pem"), "OTHER-CA").unwrap();
    assert!(setup::exports(&setup::read(&d)).is_empty(), "CA replaced");
    std::fs::remove_file(d.join("ca.pem")).unwrap();
    assert!(setup::exports(&setup::read(&d)).is_empty(), "CA gone");
    // the pairing keys re-written (another peer key) without a new setup
    install(&d, "https://advisor.test:8730", true);
    std::fs::write(d.join("link.peers"), "ssh-ed25519 AAAAOTHER\n").unwrap();
    assert!(setup::exports(&setup::read(&d)).is_empty(), "peer key replaced");
    // a peers file that is not a key
    pairing(&d, "b", "https://advisor.test:8730", true);
    std::fs::write(d.join("link.peers"), "p").unwrap();
    assert!(setup::exports(&setup::read(&d)).is_empty(), "placeholder peers file");
}

// ---- the hook's own reader (Env::from_vars, what Env::from_process calls) --------------------------

const ADVICE: &str = r#"{"verdict":"revise","findings":[{"file":"src/parser.py","line":12,"text":"an empty string reaches split() and yields one empty token"}],"next_step":"return early when the input is empty"}"#;

/// What a session was handed: the pairing's identity from `setup`, the address and CA as given.
fn lookup(setup: Option<&Setup>, url: Option<String>, ca: Option<String>) -> impl Fn(&str) -> Option<String> + use<> {
    let handed = setup.map(setup::exports).unwrap_or_default();
    move |name: &str| match name {
        "RAGON_ADVISOR_URL" => url.clone(),
        "RAGON_ADVISOR_CA" => ca.clone(),
        _ => handed.iter().find(|(key, _)| *key == name).map(|(_, value)| value.clone()),
    }
}

/// Three failures of one command: the hook's stuck gate fires on the third.
fn stuck_transcript(path: &std::path::Path) {
    let mut lines = vec![json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "make the parser handle empty input"}]}}).to_string()];
    for n in 0..3 {
        lines.push(json!({"type": "response_item", "payload": {"type": "function_call", "name": "exec_command", "call_id": format!("c{n}"), "arguments": json!({"cmd": "pytest tests/test_parser.py"}).to_string()}}).to_string());
        lines.push(json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": format!("c{n}"), "output": "Process exited with code 1\nOutput:\nFAILED tests/test_parser.py::test_empty"}}).to_string());
        if n < 2 {
            lines.push(json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "call_id": "p",
                "input": "*** Begin Patch\n*** Update File: src/parser.py\n@@\n-a\n+b\n*** End Patch"}}).to_string());
        }
    }
    std::fs::write(path, lines.join("\n")).unwrap();
}

fn consult(d: &PathBuf, setup: Option<Setup>, url: Option<String>, ca: Option<String>) -> (bool, Option<String>) {
    let handed = lookup(setup.as_ref(), url, ca);
    let mut env = Env::from_vars(setup, &handed);
    let set_up = env.set_up;
    env.wait = std::time::Duration::from_millis(900);
    env.queue_wait = std::time::Duration::from_millis(300);
    env.probe_timeout = std::time::Duration::from_millis(400);
    env.skip_file = d.join("skip");
    let rollout = d.join("rollout.jsonl");
    stuck_transcript(&rollout);
    let input = json!({"session_id": "s1", "transcript_path": rollout, "cwd": d, "stop_hook_active": false, "tool_use_id": "c2"});
    let mut with_home = env;
    with_home.home = d.join("advisor-home");
    (set_up, run_hook(Event::PostToolUse, &input.to_string(), &with_home, &|_, _| "ledger".to_string()))
}

#[test]
fn the_hooks_reader_consults_only_the_endpoint_the_verified_pairing_recorded() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.to_string()]);
    let url = stub.url();
    let d = dir("hookreader");
    install(&d, &url, false);
    // control: the recorded address, verified binding: the consult reaches the stub.
    let (set_up, out) = consult(&d, Some(setup::read(&d)), Some(url.clone()), None);
    assert!(set_up, "the verified state is set up");
    assert!(out.is_some(), "the control consults: {out:?}");
    assert_eq!(stub.completions(), 1);
    // the same verified state, but the session was handed another destination: nothing is sent there.
    let other = Stub::start(Mode::Normal, vec![ADVICE.to_string()]);
    let (set_up, out) = consult(&d, Some(setup::read(&d)), Some(other.url()), None);
    assert!(!set_up && out.is_none(), "an exported address the pairing did not record is refused");
    assert!(other.requests().is_empty(), "nothing reached the other destination");
    // a CA the state did not record
    let (set_up, _) = consult(&d, Some(setup::read(&d)), Some(url.clone()), Some("/tmp/other-ca.pem".to_string()));
    assert!(!set_up, "an exported CA the pairing did not record is refused");
    // a state whose binding does not verify (address edited to the stub's): the hook is off
    installed(&d, "b", &other.url(), "");
    let (set_up, out) = consult(&d, Some(setup::read(&d)), Some(other.url()), None);
    assert!(!set_up && out.is_none(), "an unverifiable state is not set up");
    assert!(other.requests().is_empty());
    // no state at all
    assert!(!consult(&d, None, Some(url), None).0);
}

#[test]
fn a_session_does_not_follow_the_setup_to_another_peer_at_the_same_address() {
    let d = dir("repaired");
    let url = "http://127.0.0.1:8730";
    install(&d, url, false);
    let session = setup::exports(&setup::read(&d));
    let handed = |name: &str| session.iter().find(|(key, _)| *key == name).map(|(_, value)| value.clone());
    assert!(Env::from_vars(Some(setup::read(&d)), &handed).set_up);
    // The same pair set up again keeps its identity: an open session goes on.
    install(&d, url, false);
    assert!(Env::from_vars(Some(setup::read(&d)), &handed).set_up);

    // Another box is paired and set up, under a new name or the old one; the address stays the fixed one.
    let other_key = b"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOTHER\n";
    for peer in ["other", "b"] {
        std::fs::write(d.join("link.peers"), other_key).unwrap();
        std::fs::write(d.join("link.bind"), setup::binding_digest(peer, url, "", b"", b"KEY", other_key)).unwrap();
        installed(&d, peer, url, "");
        assert_eq!(setup::exports(&setup::read(&d)).len(), 2, "the new setup itself is good");
        assert!(!Env::from_vars(Some(setup::read(&d)), &handed).set_up, "an old session would ask the new peer {peer}");
    }
}
