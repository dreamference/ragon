//! `ragon delegate ledger` and `ragon delegate classes` run as a user runs them: the built binary
//! over a ledger file in a temporary `CODEX_HOME`.

use std::path::PathBuf;
use std::process::Command;

fn run(codex_home: &PathBuf, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-delegate"))
        .args(args)
        .env("CODEX_HOME", codex_home)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

/// The words of the table row that starts with `first`.
fn row<'a>(table: &'a str, first: &str) -> Vec<&'a str> {
    table
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|words| words.first() == Some(&first))
        .unwrap_or_else(|| panic!("no row {first} in:\n{table}"))
}

#[test]
fn ledger_prints_the_counts_of_the_written_ledger_plain_and_as_json() {
    let home = std::env::temp_dir().join(format!("ragon-delegate-ledger-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("claude-plugin")).unwrap();
    let ledger = [
        r#"{"kind":"task","id":"a","class":"T1","status":"pass"}"#,
        r#"{"kind":"task","id":"b","class":"T1","status":"pass"}"#,
        r#"{"kind":"task","id":"c","class":"T1","status":"pass"}"#,
        r#"{"kind":"task","id":"d","class":"T1","status":"fail"}"#,
        r#"{"kind":"task","id":"e","class":"T1","status":"error"}"#,
        r#"{"kind":"task","id":"f","class":"T2","status":"pass"}"#,
        r#"{"kind":"verdict","id":"a","class":"T1","verdict":"reject"}"#,
        r#"{"kind":"verdict","id":"a","class":"T1","verdict":"accept"}"#,
        r#"{"kind":"verdict","id":"b","class":"T1","verdict":"reject"}"#,
        r#"{"kind":"verdict","id":"f","class":"T2","verdict":"reverted"}"#,
    ];
    std::fs::write(
        home.join("claude-plugin/ledger.jsonl"),
        ledger.join("\n") + "\n",
    )
    .unwrap();

    let (code, table, err) = run(&home, &["ledger"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(row(&table, "CLASS")[1..4], ["TASKS", "ACCEPTED", "PENDING"]);
    // CLASS TASKS ACCEPTED PENDING REJ(verify) REJ(review) REVERTED RATE GATE
    assert_eq!(
        row(&table, "T1"),
        ["T1", "4", "1", "1", "1", "1", "0", "33%", "not", "met"]
    );
    assert_eq!(
        row(&table, "T2"),
        ["T2", "1", "0", "0", "0", "0", "1", "0%", "not", "met"]
    );
    assert_eq!(
        row(&table, "T3"),
        ["T3", "0", "0", "0", "0", "0", "0", "-", "not", "met"]
    );

    let (code, out, err) = run(&home, &["ledger", "--json"]);
    assert_eq!(code, Some(0), "{err}");
    let stats: serde_json::Value = serde_json::from_str(&out).unwrap();
    let t1 = &stats[0];
    assert_eq!(
        [
            &t1["class"],
            &t1["tasks"],
            &t1["accepted"],
            &t1["pending"],
            &t1["rejected_verification"],
            &t1["rejected_review"]
        ],
        [
            &"T1".into(),
            &4.into(),
            &1.into(),
            &1.into(),
            &1.into(),
            &1.into()
        ] as [&serde_json::Value; 6],
        "{stats}"
    );
    assert_eq!(stats.as_array().unwrap().len(), 5, "{stats}");

    // A verdict recorded with `ragon delegate verdict` is in the next reading.
    let (code, _, err) = run(&home, &["verdict", "c", "accept"]);
    assert_eq!(code, Some(0), "{err}");
    let (_, table, _) = run(&home, &["ledger"]);
    assert_eq!(
        row(&table, "T1"),
        ["T1", "4", "2", "0", "1", "1", "0", "50%", "not", "met"]
    );

    let (code, _, err) = run(&home, &["ledger", "--bogus"]);
    assert_eq!(code, Some(2));
    assert!(
        err.contains("usage: ragon delegate ledger [--json]"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn classes_prints_one_row_for_each_class_plain_and_as_json() {
    let home = std::env::temp_dir().join(format!("ragon-delegate-classes-{}", std::process::id()));
    let (code, table, err) = run(&home, &["classes"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(
        row(&table, "CLASS"),
        ["CLASS", "TOOL", "MODEL", "STATUS", "NOTE"]
    );
    assert_eq!(row(&table, "W1")[1..3], ["watch", "no"]);
    assert_eq!(row(&table, "L1")[1..3], ["lookup", "no"]);
    assert_eq!(row(&table, "T1")[1..3], ["task", "yes"]);
    assert_eq!(
        table.lines().count(),
        ragon_delegate::classes::CLASSES.len() + 1,
        "{table}"
    );

    let (code, out, err) = run(&home, &["classes", "--json"]);
    assert_eq!(code, Some(0), "{err}");
    let listed: serde_json::Value = serde_json::from_str(&out).unwrap();
    let codes: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|class| class["code"].as_str())
        .collect();
    for class in ["W1", "L1", "T1", "T5"] {
        assert!(codes.contains(&class), "{class} missing: {codes:?}");
    }
    assert_eq!(
        codes.len(),
        table.lines().count() - 1,
        "the two forms differ: {codes:?}"
    );

    let (code, _, err) = run(&home, &["classes", "--bogus"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("unknown option"), "{err}");
}

/// `ragon update` asks the delegate beside `ragon` for its release (tracker #1905).
#[test]
fn version_names_the_release_the_program_was_built_as() {
    let release = option_env!("RAGON_VERSION").filter(|v| !v.is_empty()).unwrap_or("source");
    let (code, out, err) = run(&std::env::temp_dir(), &["--version"]);
    assert_eq!((code, out), (Some(0), format!("ragon-delegate {release}\n")), "{err}");
}

#[cfg(unix)]
mod stdio_task {
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn send(input: &mut impl Write, msg: Value) {
        writeln!(input, "{msg}").unwrap();
        input.flush().unwrap();
    }

    fn cancellation(eof: bool, during_acceptance: bool) {
        let parent = std::env::var_os("RUN_EVIDENCE")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap());
        let root = Fixture(parent.join(format!("delegate-stdio-{}-{eof}-{during_acceptance}", std::process::id())));
        fs::create_dir(&root.0).unwrap();
        let repo = root.0.join("repo");
        let source = root.0.join("source");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        fs::write(repo.join("message.txt"), "original\n").unwrap();
        fs::write(repo.join("test_check.py"), "def test_check(): pass\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Fixture"]);
        git(&repo, &["worktree", "add", "--detach", source.to_str().unwrap(), "HEAD"]);
        let launcher = root.0.join("fixture-ragon");
        fs::write(&launcher, r#"#!/bin/sh
set -eu
if [ "$1" = sandbox ]; then
    for arg do
        if [ "$arg" = test_check.py::test_check ] && [ "$DURING_ACCEPTANCE" = yes ]; then
            break
        fi
    done
    [ "$arg" = test_check.py::test_check ] && [ "$DURING_ACCEPTANCE" = yes ] || exit 0
else
    [ "$1" = exec ]
    printf 'changed\n' > message.txt
    printf 'new\n' > new.txt
    [ "$DURING_ACCEPTANCE" != yes ] || exit 0
fi
printf '%s\n' "$$" > "$FIXTURE/started"
for n in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    if [ -f "$FIXTURE/release" ]; then
        exit 0
    fi
    sleep 1
done
exit 1
"#).unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let mut server = Command::new(env!("CARGO_BIN_EXE_ragon-delegate"))
            .arg("mcp")
            .env("HOME", &root.0)
            .env("XDG_CONFIG_HOME", root.0.join("config"))
            .env("CODEX_HOME", root.0.join("home"))
            .env("FIXTURE", &root.0)
            .env("DURING_ACCEPTANCE", if during_acceptance { "yes" } else { "no" })
            .env("DREAMFERENCE_DELEGATE_RAGON", &launcher)
            .env("DREAMFERENCE_DELEGATE_ALLOW_CLASSES", "T1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = server.stdin.take().unwrap();
        let (output, replies) = mpsc::channel();
        let stdout = server.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if output.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        send(&mut input, json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "task", "arguments": {
                "class": "T1", "worktree": source, "allowed_files": ["message.txt", "new.txt"],
                "steps": ["Change the fixture message"],
                "acceptance": {"runner": "pytest", "target": "test_check.py::test_check"}
            }}
        }));
        let started = root.0.join("started");
        let deadline = Instant::now() + Duration::from_secs(8);
        let pid = loop {
            if let Some(pid) = fs::read_to_string(&started).ok().and_then(|s| s.trim().parse::<i32>().ok()) {
                break pid;
            }
            assert!(Instant::now() < deadline, "fixture did not start: {:?}", replies.try_recv());
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut other_request_ok = true;
        if !eof {
            send(&mut input, json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}}));
            send(&mut input, json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}));
            other_request_ok = replies.recv_timeout(Duration::from_secs(3))
                .ok()
                .and_then(|line| serde_json::from_str::<Value>(&line).ok())
                .is_some_and(|reply| reply["id"] == 2 && reply["result"] == json!({}));
        }
        let mut input = Some(input);
        if eof {
            input.take();
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        // SAFETY: this is a liveness query for the PID published by the fixture.
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let stopped = unsafe { libc::kill(pid, 0) } != 0;
        fs::write(root.0.join("release"), "").unwrap();
        // Keep stdin open in the explicit-cancel case until the child's liveness has been checked.
        drop(input);
        assert!(server.wait().unwrap().success());
        reader.join().unwrap();
        assert!(other_request_ok, "the unrelated ping did not complete");
        assert_eq!(
            (stopped, fs::read_to_string(source.join("message.txt")).unwrap().as_str()),
            (true, "original\n"),
            "cancellation must end the fixture before release and leave the source clean"
        );
        assert!(!source.join("new.txt").exists());
        let index = Command::new("git").current_dir(&source).args(["ls-files", "new.txt"]).output().unwrap();
        assert!(index.status.success() && index.stdout.is_empty());
    }

    #[test]
    fn cancelled_stdio_task_exits_without_writing_back() {
        cancellation(false, false);
    }

    #[test]
    fn eof_stops_stdio_task_without_writing_back() {
        cancellation(true, false);
    }

    #[test]
    fn cancelled_acceptance_does_not_write_back() {
        cancellation(false, true);
    }

    #[test]
    fn eof_during_acceptance_does_not_write_back() {
        cancellation(true, true);
    }
}
