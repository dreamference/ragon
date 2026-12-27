#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use ragon_automations::{
    AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, RunMode,
    RunRecord, RunState, Sidecar,
};
use serde_json::{Value, json};

const MODEL: &str = "fixture/automation-model";
const PROMPT: &str = "Change the tracked note to updated.";
const PATCH: &str =
    "*** Begin Patch\n*** Update File: note.txt\n@@\n-original\n+updated\n*** End Patch";
const PATCH_CALL: &str = "edit-note";

#[test]
#[ignore = "requires a built ragon (on Linux also a systemd user session, on Windows the sandbox set up)"]
fn scheduled_cron_edits_its_worktree_through_the_real_app_server() {
    let ragon =
        fs::canonicalize(std::env::var_os("RAGON_BIN").expect("set RAGON_BIN to built ragon"))
            .expect("built ragon must exist");
    // The launcher needs to run helper binaries from its home. Keep the fixture off /tmp,
    // which can be mounted noexec.
    let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let home = fixture.path().join("home");
    let project = fixture.path().join("project");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&project).unwrap();
    fs::write(
        home.join("config.toml"),
        "approval_policy = \"never\"\nsandbox_mode = \"danger-full-access\"\n[features]\nplugins = false\n[windows]\nsandbox = \"elevated\"\n",
    )
    .unwrap();

    git(&home, &project, &["init", "-q"]);
    fs::write(project.join("note.txt"), "original\n").unwrap();
    git(&home, &project, &["add", "note.txt"]);
    git(&home, &project, &["commit", "-qm", "Initial fixture"]);

    let scheduled_at = 1_767_258_000_000;
    let store = AutomationStore::new(&home);
    let definition = AutomationFile::new(
        AutomationCreate {
            id: Some("cron-edit".into()),
            kind: AutomationKind::Cron,
            name: "Edit note".into(),
            prompt: PROMPT.into(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0".into(),
            cwds: vec![project.to_str().unwrap().into()],
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        scheduled_at - 60_000,
    )
    .unwrap();
    let automation = store
        .create(
            &definition,
            Some(&Sidecar {
                run_in: Some(RunMode::Worktree),
                max_minutes: Some(1),
                ..Sidecar::default()
            }),
        )
        .unwrap();
    // The scheduler hands run-one an admitted Starting record and just its ID.
    let run_id = format!("cron-test-{}", std::process::id());
    store
        .save_run(&RunRecord::starting(
            run_id.clone(),
            automation.id.clone(),
            scheduled_at,
            scheduled_at + 1_000,
            None,
        ))
        .unwrap();

    let model = MockModel::start();
    let mut command = runner(&run_id, &home);
    command
        .current_dir(&project)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("CODEX_HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("RAGON_BIN", ragon)
        .env("DREAMFERENCE_VLLM_HOST", format!("http://{}", model.addr))
        .env("DREAMFERENCE_CONFIG_PATH", home.join("dreamference.toml"))
        .env("DREAMFERENCE_RAGON_GMAIL", "false");
    let output = command.output().unwrap();

    let record = store.load_run(&automation.id, &run_id).unwrap();
    assert!(
        output.status.success() && record.state == RunState::Done,
        "{record:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(record.scheduled_at_ms, scheduled_at);
    assert!(record.thread_id.is_some(), "{record:?}");
    assert_eq!(record.final_message.as_deref(), Some("Note updated."));
    let worktree = home.join("session-worktrees").join(&run_id);
    assert_eq!(
        record.worktree.as_deref().map(Path::new),
        Some(worktree.as_path())
    );
    assert_eq!(
        fs::read_to_string(worktree.join("note.txt")).unwrap(),
        "updated\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("note.txt")).unwrap(),
        "original\n"
    );
    assert!(
        record
            .diff_stat
            .as_deref()
            .is_some_and(|stat| stat.contains("note.txt")),
        "missing tracked change in diff_stat: {record:?}"
    );

    let request = model
        .finish()
        .expect("no /v1/responses request carried the cron prompt");
    let input = request["input"].to_string();
    assert!(
        input.contains("<automation_info>automation_id: cron-edit")
            && input.contains(&format!("run_id: {run_id}")),
        "turn/start additionalContext did not reach the model"
    );
}

/// The runner of `run_id`, ended after 150 s. A Mac has no `timeout`; perl's alarm stays over the exec.
#[cfg(unix)]
fn runner(run_id: &str, _home: &Path) -> Command {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("/usr/bin/perl");
        command.args(["-e", "alarm shift; exec @ARGV", "150"]);
        command
    } else {
        let mut command = Command::new("timeout");
        command.arg("150s");
        command
    };
    command.args([env!("CARGO_BIN_EXE_ragon-automation-run-one"), run_id]);
    command.env_clear().env("PATH", "/usr/bin:/bin");
    if cfg!(target_os = "linux") {
        command.env(
            "XDG_RUNTIME_DIR",
            std::env::var_os("XDG_RUNTIME_DIR").expect("systemd user session"),
        );
    }
    command
}

/// The runner of `run_id`, in a home that has this PC's sandbox: its setup needs an administrator.
#[cfg(windows)]
fn runner(run_id: &str, home: &Path) -> Command {
    let own = Path::new(&std::env::var_os("USERPROFILE").unwrap()).join(".ragon");
    for file in [".sandbox/setup_marker.json", ".sandbox-secrets/sandbox_users.json"] {
        fs::create_dir_all(home.join(file).parent().unwrap()).unwrap();
        fs::copy(own.join(file), home.join(file)).expect("set the Windows sandbox up first");
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-automation-run-one"));
    command.arg(run_id);
    command
}

/// `git` with only the settings given here.
fn plain_git() -> Command {
    let mut command = Command::new("git");
    if cfg!(unix) {
        command.env_clear().env("PATH", "/usr/bin:/bin");
    }
    command
}

fn git(home: &Path, project: &Path, args: &[&str]) {
    let result = plain_git()
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(project)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

struct MockModel {
    addr: SocketAddr,
    worker: Option<thread::JoinHandle<io::Result<Option<Value>>>>,
}

impl MockModel {
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let mut first_turn = None;
            let mut response_number = 0;
            for stream in listener.incoming() {
                let mut stream = stream?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                // Closing an empty connection wakes accept when the fixture is dropped.
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let request = line
                    .split_whitespace()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut length = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("Content-Length")
                    {
                        length = value.trim().parse().map_err(io::Error::other)?;
                    }
                }
                match request.as_str() {
                    "GET /v1/models" => {
                        let models = json!({"object": "list", "data": [{
                            "id": MODEL, "object": "model", "owned_by": "ragon-engine", "max_model_len": 65536
                        }]});
                        respond(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            &models.to_string(),
                        )?;
                    }
                    "POST /v1/responses" => {
                        use std::io::Read;
                        let mut body = vec![0; length];
                        reader.read_exact(&mut body)?;
                        let body: Value = serde_json::from_slice(&body)?;
                        let input = &body["input"];
                        let item = if input.as_array().is_some_and(|items| {
                            items.iter().any(|item| {
                                item["type"] == "custom_tool_call_output"
                                    && item["call_id"] == PATCH_CALL
                            })
                        }) {
                            json!({"type": "message", "id": "message", "role": "assistant",
                                "content": [{"type": "output_text", "text": "Note updated."}]})
                        } else if input.to_string().contains(PROMPT) {
                            first_turn.get_or_insert(body);
                            json!({"type": "custom_tool_call", "call_id": PATCH_CALL,
                                "name": "apply_patch", "input": PATCH})
                        } else {
                            // Auxiliary model calls, such as memory, are independent of this turn.
                            json!({"type": "message", "id": "aux", "role": "assistant",
                                "content": [{"type": "output_text", "text": "No findings."}]})
                        };
                        response_number += 1;
                        let response_id = format!("fixture-{response_number}");
                        let events = [
                            json!({"type": "response.created", "response": {"id": response_id}}),
                            json!({"type": "response.output_item.done", "item": item}),
                            json!({"type": "response.completed", "response": {
                                "id": response_id, "status": "completed",
                                "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
                            }}),
                        ];
                        let sse: String = events
                            .iter()
                            .map(|event| format!("data: {event}\n\n"))
                            .collect();
                        respond(&mut stream, "200 OK", "text/event-stream", &sse)?;
                    }
                    _ => respond(&mut stream, "404 Not Found", "text/plain", "")?,
                }
            }
            Ok(first_turn)
        });
        Self {
            addr,
            worker: Some(worker),
        }
    }

    fn finish(mut self) -> Option<Value> {
        self.stop().unwrap().join().unwrap().unwrap()
    }

    fn stop(&mut self) -> Option<thread::JoinHandle<io::Result<Option<Value>>>> {
        let worker = self.worker.take()?;
        let _ = TcpStream::connect(self.addr);
        Some(worker)
    }
}

impl Drop for MockModel {
    fn drop(&mut self) {
        if let Some(worker) = self.stop() {
            let _ = worker.join();
        }
    }
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}
