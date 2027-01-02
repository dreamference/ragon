//! The chain of Macs (`[features] advisor_mac_chain`): a consult that fails lets the session go on and
//! says so in one sentence, whether a machine was lost before the question or during the answer.
use ragon_advise::setup::{self, Setup};
use ragon_advise::stub::{Mode, Stub};
use ragon_advise::{Env, Event, run_hook, session_skip_file};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PEERS: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPEER\n";
const LOST: &str = "The advisor did not answer, so this session goes on without advice.";

/// What the setup leaves on the machine that sessions ask, for a pair or for the chain.
fn recorded(name: &str, url: &str, machines: Value) -> (PathBuf, Setup) {
    let dir = std::env::temp_dir().join(format!("ragon-advise-chain-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("link.key"), "KEY").unwrap();
    std::fs::write(dir.join("link.peers"), PEERS).unwrap();
    std::fs::write(dir.join("link.bind"), setup::binding_digest("b", url, "", b"", b"KEY", PEERS.as_bytes())).unwrap();
    let state = json!({"installed": true, "half": 0, "peer": "b", "url": url, "ca_file": "", "machines": machines});
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let setup = setup::read(&dir);
    (dir, setup)
}

fn three() -> Value {
    json!(["a", "b", "c"].map(|name| json!({"name": name, "node": name, "key": ""})))
}

fn session(dir: &Path, setup: &Setup) -> Env {
    let handed = setup::exports(setup);
    let mut env = Env::from_vars(Some(setup.clone()), &|name| handed.iter().find(|(key, _)| *key == name).map(|(_, value)| value.clone()));
    assert!(env.set_up);
    env.home = dir.join("advisor-home");
    env.skip_file = dir.join("skip");
    env.wait = Duration::from_millis(900);
    env.queue_wait = Duration::from_millis(300);
    env.probe_timeout = Duration::from_millis(400);
    env
}

/// The hook after the third failure of one command, which is when it asks.
fn ask(dir: &Path, env: &Env) -> Option<String> {
    let item = |payload: Value| json!({"type": "response_item", "payload": payload}).to_string();
    let mut lines = vec![item(json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "fix the parser"}]}))];
    for n in 0..3 {
        let call = format!("c{n}");
        lines.push(item(json!({"type": "function_call", "name": "exec_command", "call_id": call, "arguments": json!({"cmd": "pytest tests/test_parser.py"}).to_string()})));
        lines.push(item(json!({"type": "function_call_output", "call_id": call, "output": "Process exited with code 1\nOutput:\nFAILED tests/test_parser.py::test_empty"})));
        if n < 2 {
            lines.push(item(json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": "p", "input": "*** Begin Patch\n*** Update File: src/parser.py\n@@\n-a\n+b\n*** End Patch"})));
        }
    }
    let rollout = dir.join("rollout.jsonl");
    std::fs::write(&rollout, lines.join("\n")).unwrap();
    let input = json!({"session_id": "s1", "transcript_path": rollout, "cwd": dir, "stop_hook_active": false, "tool_use_id": "c2"});
    run_hook(Event::PostToolUse, &input.to_string(), env, &|_, _| String::new())
}

fn said(answer: Option<String>) -> Value {
    serde_json::from_str(&answer.expect("the session is told")).unwrap()
}

/// An advisor that is ready, takes the question and closes the connection in the middle of its answer.
fn lost_while_answering() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let (mut raw, mut buffer) = (Vec::new(), [0u8; 65536]);
            while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(n) if n > 0 => raw.extend_from_slice(&buffer[..n]),
                    _ => break,
                }
            }
            let models = r#"{"data":[{"id":"chain","state":"ready"}]}"#;
            let _ = if raw.starts_with(b"GET ") {
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{models}", models.len())
            } else {
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 9000\r\n\r\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"{{\"}}}}]}}\n\n")
            };
        }
    });
    url
}

#[test]
fn a_chain_lost_before_the_question_is_said_in_one_sentence() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let (dir, setup) = recorded("closed", &format!("http://{closed}"), three());
    assert_eq!(said(ask(&dir, &session(&dir, &setup))), json!({"systemMessage": LOST}));
}

#[test]
fn a_chain_that_is_not_ready_is_said_in_one_sentence() {
    for (name, mode) in [("loading", Mode::Loading), ("dead", Mode::Dead), ("busy", Mode::Busy), ("never", Mode::Never)] {
        let stub = Stub::start(mode, vec![]);
        let (dir, setup) = recorded(name, &stub.url(), three());
        assert_eq!(said(ask(&dir, &session(&dir, &setup))), json!({"systemMessage": LOST}), "{name}");
    }
}

#[test]
fn a_chain_lost_while_it_answers_is_said_in_one_sentence() {
    for (name, stream) in [("whole", false), ("words", true)] {
        let (dir, setup) = recorded(name, &lost_while_answering(), three());
        let mut env = session(&dir, &setup);
        env.stream = stream;
        assert_eq!(said(ask(&dir, &env)), json!({"systemMessage": LOST}), "{name}");
    }
}

#[test]
fn a_chain_that_answers_gives_its_advice() {
    let advice = r#"{"verdict":"revise","findings":[{"file":"src/parser.py","line":12,"text":"an empty string is split"}],"next_step":"return early"}"#;
    let stub = Stub::start(Mode::Normal, vec![advice.into()]);
    let (dir, setup) = recorded("answers", &stub.url(), three());
    let answer = ask(&dir, &session(&dir, &setup)).unwrap();
    assert!(answer.contains("src/parser.py:12") && !answer.contains(LOST), "{answer}");
}

#[test]
fn a_question_the_user_skips_is_not_called_lost() {
    let stub = Stub::start(Mode::Never, vec![]);
    let (dir, setup) = recorded("skipped", &stub.url(), three());
    let mut env = session(&dir, &setup);
    env.wait = Duration::from_secs(20);
    let skip = session_skip_file(&env.skip_file, "s1");
    let asked = stub.url();
    let press = std::thread::spawn(move || {
        while stub.completions() == 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::write(skip, "").unwrap();
        stub
    });
    assert_eq!(ask(&dir, &env), None, "{asked}");
    press.join().unwrap();
}

#[test]
fn a_pair_stays_silent_as_before() {
    // Silent, except where every unanswered question is told: `from_vars` sets that on Windows (bug #6794).
    for told in [false, true] {
        let stub = Stub::start(Mode::Loading, vec![]);
        let (dir, setup) = recorded(if told { "pair-told" } else { "pair" }, &stub.url(), json!([]));
        assert!(!setup.chain);
        let mut env = session(&dir, &setup);
        assert_eq!(env.says_failures, cfg!(windows));
        env.says_failures = told;
        let notice = json!({"systemMessage": "The advisor did not answer. Continuing without advice."});
        assert_eq!(ask(&dir, &env), told.then(|| notice.to_string()));
    }
}

/// Makes `dir` a checkout with one change in it, where git stops at a pipe that nothing writes to until
/// `released` is over.
#[cfg(target_os = "linux")]
fn git_stops_at_a_pipe(dir: &Path, released: Duration) {
    let run = |program: &str, args: &[&str]| assert!(std::process::Command::new(program).args(args).current_dir(dir).status().unwrap().success());
    run("git", &["init", "--quiet", "--template="]);
    std::fs::write(dir.join("tracked.txt"), "one\n").unwrap();
    run("git", &["add", "--", "tracked.txt"]);
    std::fs::write(dir.join("tracked.txt"), "two\n").unwrap();
    // git makes this folder only from its template, and a machine can have a template without it.
    std::fs::create_dir_all(dir.join(".git/info")).unwrap();
    let pipe = dir.join(".git/info/attributes");
    let _ = std::fs::remove_file(&pipe);
    run("mkfifo", &[pipe.to_str().unwrap()]);
    std::thread::spawn(move || {
        std::thread::sleep(released);
        // git opens it more than once.
        while pipe.exists() {
            let _ = std::fs::OpenOptions::new().write(true).open(&pipe);
        }
    });
}

/// A hook has one limit for git, the probe and the answer. A chain's consult that ends there is said in the
/// chain's own sentence, whether git took the whole limit or left a part of it to a question that got no answer.
#[cfg(target_os = "linux")]
#[test]
fn a_chain_consult_that_ends_at_the_hooks_shared_limit_is_said_in_one_sentence() {
    const LIMIT: Duration = Duration::from_secs(10);
    for (name, released, asked) in [("git-whole", Duration::from_secs(40), 0), ("git-part", Duration::from_secs(5), 1)] {
        for (switch, settings) in [("off", ""), ("on", "[features]\nadvisor_time_limit = true")] {
            let stub = Stub::start(Mode::Never, vec![]);
            let (dir, setup) = recorded(&format!("{name}-{switch}"), &stub.url(), three());
            git_stops_at_a_pipe(&dir, released);
            let mut env = session(&dir, &setup);
            env.wait = LIMIT;
            env.probe_timeout = Duration::from_secs(2);
            let started = std::time::Instant::now();
            env.set_time_limit(&settings.parse().unwrap(), started);

            let answer = ask(&dir, &env);

            let took = started.elapsed();
            assert_eq!(said(answer), json!({"systemMessage": LOST}), "{name}, time limit {switch}");
            assert_eq!(stub.completions(), asked, "{name}, time limit {switch}");
            // A limit that began again after git would end at 15 s or later.
            assert!(took >= LIMIT && took < LIMIT + Duration::from_secs(5), "{name}, time limit {switch}: {took:?}");
        }
    }
}
