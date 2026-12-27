//! Bug #4751: sessions of one node share the advisor's folder. A skip belongs to the session whose user
//! pressed the key, and the consult of another session waits on.
use ragon_advise::stub::{Mode, Stub};
use ragon_advise::{Env, Event, press_skip, run_hook};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(6);
/// Between the skip and the end of the wait.
const MIDDLE: Duration = Duration::from_secs(5);

/// A session's rollout whose test failed three times, which asks the advisor.
fn failed_three_times() -> String {
    let record = |payload: Value| json!({"type": "response_item", "payload": payload}).to_string();
    let mut lines = vec![record(json!({"type": "message", "role": "user", "content": "make the parser handle empty input"}))];
    for n in 0..3 {
        lines.push(record(json!({"type": "function_call", "call_id": format!("c{n}"), "arguments": json!({"cmd": "pytest"}).to_string()})));
        lines.push(record(json!({"type": "function_call_output", "call_id": format!("c{n}"), "output": "Process exited with code 1\nOutput:\nFAILED"})));
        lines.push(record(json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": format!("p{n}"), "input": "*** Begin Patch"})));
    }
    lines.join("\n")
}

/// Runs the hook as the launcher does for one session of the node, and says how long it took.
fn consult(codex_home: &Path, stub: &Stub, ids: Value) -> Duration {
    let home = codex_home.to_string_lossy().into_owned();
    let mut env = Env::from_vars(None, &|name| (name == "CODEX_HOME").then(|| home.clone()));
    env.set_up = true;
    env.url = Some(stub.url());
    env.wait = WAIT;
    let mut input = ids;
    input["transcript_path"] = json!(codex_home.join("rollout.jsonl"));
    input["cwd"] = json!(codex_home);
    input["tool_use_id"] = json!("c2");
    let started = Instant::now();
    assert_eq!(run_hook(Event::PostToolUse, &input.to_string(), &env, &|_, _| String::new()), None);
    started.elapsed()
}

#[test]
fn a_skip_ends_the_wait_of_the_session_that_asked_for_it_only() {
    // The second session is one of its own, or an agent that the first one started.
    let sessions = [
        (json!({"session_id": "one"}), "skip-one", json!({"session_id": "two"}), "skip-two"),
        (json!({"session_id": "one", "agent_id": "child"}), "skip-child", json!({"session_id": "one"}), "skip-one"),
    ];
    for (skips, file, waits, other_file) in sessions {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("rollout.jsonl"), failed_three_times()).unwrap();
        let advisor = home.path().join("advisor");
        // Left from an earlier press, when nobody waited: no skip of what comes later.
        press_skip(&advisor.join(other_file)).unwrap();
        let stub = Stub::start(Mode::Never, vec![]);
        std::thread::scope(|scope| {
            let skipped = scope.spawn(|| consult(home.path(), &stub, skips.clone()));
            let waited = scope.spawn(|| consult(home.path(), &stub, waits.clone()));
            std::thread::sleep(Duration::from_millis(1_500));
            press_skip(&advisor.join(file)).unwrap();
            let (skipped, waited) = (skipped.join().unwrap(), waited.join().unwrap());
            assert!(skipped < MIDDLE, "{file} did not end the wait of {skips}: {skipped:?}");
            assert!(waited >= MIDDLE, "{file} ended the wait of {waits}: {waited:?}");
        });
    }
}
