//! The runner against a stub app-server (spec §6.3 "Protocol", §6.4 "Unattended sandbox").
//!
//! The stub is a thread on the other end of a channel transport. It records every message the
//! runner sends and answers the way the real app-server does for the case under test.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ragon_automations::{
    AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore,
    LoadedAutomation, RunMode, RunState, Sidecar,
};
#[cfg(unix)]
use ragon_automations_runner::appserver::ChildTransport;
use ragon_automations_runner::appserver::{ChannelTransport, Client};
use ragon_automations_runner::limits::Limits;
use ragon_automations_runner::run::{Host, RunInput, run};
use serde_json::{Value, json};

thread_local! {
    /// What the last `connect` was told about `/airgapped` (the closure runs on the test's thread).
    static LAST_UNATTENDED_BROWSER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static LAST_AIRGAPPED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

struct FakeHost {
    desk_work: bool,
    airgapped: bool,
}

impl Host for FakeHost {
    fn airgapped_on(&self, _cwd: &Path) -> bool {
        self.airgapped
    }
    fn desk_work_enabled(&self) -> bool { self.desk_work }
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

#[derive(Clone)]
enum Turn {
    BrowserEvents(Vec<Value>),
    /// Completes with this final message; `touch` writes a file into the thread's folder first.
    Complete { text: &'static str, touch: bool },
    /// A failed turn.
    Fail,
    /// An approval request nobody answers.
    Approval,
    /// A dynamic tool call, then completion.
    ToolCall,
    /// The server goes away after turn/start.
    Close,
    /// Commits a new file in the thread's folder, then completes.
    Commit,
    /// Overwrites `a.txt` in the thread's folder, then completes.
    Edit(&'static str),
}

#[derive(Clone)]
struct Stub {
    requirements: Value,
    /// `config/read`'s `sandbox_mode`.
    default_mode: &'static str,
    /// The `sandbox` of the `thread/start` answer.
    thread_sandbox: Value,
    /// Whether the `config` of `thread/start` reaches the sandbox, as in the app-server.
    honours_config: bool,
    turn: Turn,
    warning_record: Option<PathBuf>,
}

impl Stub {
    fn new(turn: Turn) -> Stub {
        Stub {
            requirements: Value::Null,
            default_mode: "workspace-write",
            thread_sandbox: json!({"type": "workspaceWrite", "networkAccess": false, "writableRoots": []}),
            honours_config: false,
            turn,
            warning_record: None,
        }
    }
}

type Log = Arc<Mutex<Vec<Value>>>;

fn spawn_stub(stub: Stub) -> (ChannelTransport, Log) {
    let (to_server, from_client) = mpsc::channel::<Value>();
    let (to_client, from_server) = mpsc::channel::<Value>();
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        let mut cwd = PathBuf::new();
        while let Ok(msg) = from_client.recv() {
            seen.lock().unwrap().push(msg.clone());
            let (Some(method), Some(id)) = (msg.get("method").and_then(Value::as_str), msg.get("id")) else {
                continue;
            };
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let reply = |result: Value| {
                let _ = to_client.send(json!({"id": id, "result": result}));
            };
            match method {
                "initialize" => reply(json!({"userAgent": "stub"})),
                "configRequirements/read" => reply(json!({"requirements": stub.requirements})),
                "config/read" => reply(json!({"config": {"sandbox_mode": stub.default_mode}, "origins": {}})),
                "thread/start" => {
                    if let Some(path) = &stub.warning_record {
                        let record: ragon_automations::RunRecord = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                        assert!(record.final_message.unwrap_or_default().contains("large.pdf is over 200 MiB"));
                    }
                    cwd = PathBuf::from(params["cwd"].as_str().unwrap());
                    let policy = params.get("approvalPolicy").cloned().unwrap_or(json!("on-request"));
                    let mut sandbox = stub.thread_sandbox.clone();
                    if let Some(network) = params.pointer("/config/sandbox_workspace_write.network_access")
                        && stub.honours_config
                    {
                        sandbox["networkAccess"] = network.clone();
                    }
                    reply(json!({"thread": {"id": "thr1"}, "sandbox": sandbox, "approvalPolicy": policy}));
                }
                "turn/start" => {
                    reply(json!({"turn": {"id": "turn1", "status": "inProgress"}}));
                    let done = |status: &str, error: Option<&str>| {
                        let mut turn = json!({"id": "turn1", "status": status});
                        if let Some(e) = error {
                            turn["error"] = json!({"message": e});
                        }
                        let _ = to_client.send(json!({"method": "turn/completed", "params": {"threadId": "thr1", "turn": turn}}));
                    };
                    let said = |text: &str| {
                        let _ = to_client.send(json!({"method": "item/completed", "params": {"threadId": "thr1", "item": {"type": "agentMessage", "text": text}}}));
                    };
                    match &stub.turn {
                        Turn::BrowserEvents(events) => {
                            for event in events {
                                to_client.send(event.clone()).unwrap();
                            }
                            said("Status page is up");
                            done("completed", None);
                        }
                        Turn::Complete { text, touch } => {
                            if *touch {
                                std::fs::write(cwd.join("found.txt"), "x").unwrap();
                            }
                            said(text);
                            done("completed", None);
                        }
                        Turn::Fail => done("failed", Some("model error")),
                        Turn::Approval => {
                            let _ = to_client.send(json!({"id": 900, "method": "item/commandExecution/requestApproval", "params": {"threadId": "thr1"}}));
                        }
                        Turn::ToolCall => {
                            let _ = to_client.send(json!({"id": 901, "method": "item/tool/call", "params": {"tool": "automation_update"}}));
                            said("done");
                            done("completed", None);
                        }
                        Turn::Close => return,
                        Turn::Commit => {
                            std::fs::write(cwd.join("c.txt"), "c").unwrap();
                            git(&cwd, &["add", "."]);
                            git(&cwd, &["commit", "-q", "-m", "run"]);
                            said("NO_FINDINGS");
                            done("completed", None);
                        }
                        Turn::Edit(text) => {
                            std::fs::write(cwd.join("a.txt"), text).unwrap();
                            said("NO_FINDINGS");
                            done("completed", None);
                        }
                    }
                }
                _ => {}
            }
        }
    });
    (ChannelTransport { tx: to_server, rx: from_server }, log)
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn git_project(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

struct Fixture {
    desk_work: bool,
    _tmp: tempfile::TempDir,
    store: AutomationStore,
    project: PathBuf,
    codex_home: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let codex_home = tmp.path().join("home");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let store = AutomationStore::new(&codex_home);
    Fixture { desk_work: false, _tmp: tmp, store, project, codex_home }
}

fn automation(fx: &Fixture, kind: AutomationKind, prompt: &str, mode: RunMode) -> LoadedAutomation {
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some("daily-check".to_owned()),
            kind,
            name: "Daily check".to_owned(),
            prompt: prompt.to_owned(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0".to_owned(),
            cwds: vec![fx.project.to_string_lossy().into_owned()],
            model: Some("custom-model".to_owned()),
            reasoning_effort: Some("high".to_owned()),
            target_thread_id: (kind == AutomationKind::Heartbeat).then(|| "thr-x".to_owned()),
            destination: (kind == AutomationKind::Heartbeat).then(|| "thread".to_owned()),
            extra: Default::default(),
        },
        1_700_000_000_000,
    )
    .unwrap();
    let sidecar = Sidecar { run_in: Some(mode), ..Sidecar::default() };
    fx.store.create(&file, Some(&sidecar)).unwrap()
}

fn go(fx: &Fixture, auto: &LoadedAutomation, stub: Stub, airgapped: bool, wait: Option<Duration>) -> (ragon_automations::RunRecord, Log, bool) {
    let (transport, log) = spawn_stub(stub);
    let connected = Arc::new(Mutex::new(false));
    let flag = connected.clone();
    let input = RunInput {
        store: &fx.store,
        automation: auto,
        run_id: "run-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: Some("node-a".to_owned()),
        limits: Limits::new(None, None),
        deadline_override: wait,
    };
    let rec = run(&input, &FakeHost { airgapped, desk_work: fx.desk_work }, |_cwd, air, unattended_browser| {
        *flag.lock().unwrap() = true;
        LAST_AIRGAPPED.with(|a| a.set(Some(air)));
        LAST_UNATTENDED_BROWSER.with(|value| value.set(Some(unattended_browser)));
        Ok(Client::new(transport))
    });
    let was = *connected.lock().unwrap();
    (rec, log, was)
}

fn sent(log: &Log, method: &str) -> Option<Value> {
    log.lock().unwrap().iter().find(|m| m["method"] == method).map(|m| m["params"].clone())
}

fn has_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => map.contains_key(key) || map.values().any(|v| has_key(v, key)),
        Value::Array(items) => items.iter().any(|v| has_key(v, key)),
        _ => false,
    }
}

#[test]
fn protocol_carries_upstreams_markers_and_no_sandbox() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "Check the build.", RunMode::Local);
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "All good", touch: false }), false, None);
    assert_eq!(rec.state, RunState::Done, "{rec:?}");

    // Unread notifications without a size bound are switched off; what the runner reads is not.
    let init = sent(&log, "initialize").unwrap();
    assert_eq!(
        init["capabilities"]["optOutNotificationMethods"],
        json!(["turn/diff/updated", "item/fileChange/patchUpdated", "item/commandExecution/outputDelta"])
    );

    let thread = sent(&log, "thread/start").unwrap();
    assert_eq!(thread["threadSource"], "automation");
    assert_eq!(thread["approvalPolicy"], "never");
    assert_eq!(thread["model"], "custom-model");
    let tool = &thread["dynamicTools"][0];
    assert_eq!(tool["name"], "codex_app");
    assert_eq!(tool["tools"][0]["name"], "automation_update");
    assert_eq!(tool["tools"][0]["deferLoading"], true);

    let turn = sent(&log, "turn/start").unwrap();
    assert_eq!(turn["turnTrigger"], "automation_cron_scheduled");
    assert_eq!(turn["input"][0]["text"], "Check the build.");
    assert_eq!(turn["effort"], "high");
    let info = &turn["additionalContext"]["automation_info"];
    assert_eq!(info["kind"], "application");
    let text = info["value"].as_str().unwrap();
    assert!(text.contains("daily-check") && text.contains("run-1"), "{text}");
    assert!(text.contains(fx.store.memory_md_path("daily-check").to_str().unwrap()), "{text}");

    // Upstream's permissions: the runner never sends a sandbox, a policy of its own or a root.
    for message in log.lock().unwrap().iter() {
        for key in ["sandbox", "sandboxPolicy", "writableRoots", "permissions", "approvalsReviewer"] {
            assert!(!has_key(message, key), "{key} sent in {message}");
        }
    }
    assert!(fx.store.memory_md_path("daily-check").exists());
}

#[test]
fn record_shows_the_resolved_sandbox_and_policy() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
    stub.thread_sandbox = json!({"type": "workspaceWrite", "networkAccess": true, "writableRoots": []});
    let (rec, _, _) = go(&fx, &auto, stub, false, None);
    assert_eq!(rec.sandbox.as_deref(), Some("workspace-write (network on)"));
    assert_eq!(rec.approval_policy.as_deref(), Some("never"));
    assert_eq!(rec.thread_id.as_deref(), Some("thr1"));
    assert_eq!(fx.store.load_run("daily-check", "run-1").unwrap(), rec);
}

#[test]
fn read_only_and_full_access_are_described() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    for (policy, want) in [
        (json!({"type": "readOnly", "networkAccess": false}), "read-only (network off)"),
        (json!({"type": "dangerFullAccess"}), "danger-full-access"),
    ] {
        let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
        stub.thread_sandbox = policy;
        let (rec, _, _) = go(&fx, &auto, stub, false, None);
        assert_eq!(rec.sandbox.as_deref(), Some(want));
    }
}

#[test]
fn requirements_forbidding_never_send_no_policy_and_the_run_waits() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let mut stub = Stub::new(Turn::Approval);
    stub.requirements = json!({"allowedApprovalPolicies": ["on-request", "untrusted"]});
    let (rec, log, _) = go(&fx, &auto, stub, false, Some(Duration::from_millis(400)));
    let thread = sent(&log, "thread/start").unwrap();
    assert!(thread.get("approvalPolicy").is_none(), "{thread}");
    assert!(thread.get("sandbox").is_none());
    assert_eq!(rec.approval_policy.as_deref(), Some("on-request"));
    // Q10: the request is not answered, the run waits and ends at its time limit.
    assert_eq!(rec.state, RunState::TimedOut);
    assert!(rec.error.as_deref().unwrap().contains("needs approval"));
    assert!(log.lock().unwrap().iter().all(|m| m["id"] != 900 || m.get("method").is_some()));
    assert!(sent(&log, "turn/interrupt").is_some());
}

#[test]
fn a_waiting_request_shows_as_needs_approval_in_the_record() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let mut stub = Stub::new(Turn::Approval);
    stub.requirements = json!({"allowedApprovalPolicies": ["on-request"]});
    let store_path = fx.store.run_record_path("daily-check", "run-1");
    let watcher = thread::spawn(move || {
        for _ in 0..80 {
            if let Ok(raw) = std::fs::read_to_string(&store_path) {
                if raw.contains("needs_approval") {
                    return true;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    });
    let (_, _, _) = go(&fx, &auto, stub, false, Some(Duration::from_millis(700)));
    assert!(watcher.join().unwrap(), "the record never showed needs_approval");
}

#[test]
fn under_never_an_approval_that_arrives_anyway_is_refused() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (_, log, _) = go(&fx, &auto, Stub::new(Turn::Approval), false, Some(Duration::from_millis(300)));
    let refused = log.lock().unwrap().iter().any(|m| m["id"] == 900 && m.get("error").is_some());
    assert!(refused);
}

#[test]
fn constraining_sandbox_modes_changes_nothing_the_runner_sends() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
    stub.requirements = json!({"allowedSandboxModes": ["read-only"]});
    stub.thread_sandbox = json!({"type": "readOnly", "networkAccess": false});
    let (rec, log, _) = go(&fx, &auto, stub, false, None);
    assert_eq!(rec.sandbox.as_deref(), Some("read-only (network off)"));
    assert!(sent(&log, "thread/start").unwrap().get("sandbox").is_none());
}

#[test]
fn feature_requirement_off_skips_the_run() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
    stub.requirements = json!({"featureRequirements": {"in_app_local_automation": false}});
    let (rec, log, _) = go(&fx, &auto, stub, false, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert_eq!(rec.skip_reason.as_deref(), Some("automations are off by requirements"));
    assert!(sent(&log, "thread/start").is_none());
}

#[test]
fn airgapped_with_full_access_default_skips_before_a_thread_exists() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
    stub.default_mode = "danger-full-access";
    let (rec, log, _) = go(&fx, &auto, stub, true, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert_eq!(rec.skip_reason.as_deref(), Some("full access is off at /airgapped on"));
    assert!(rec.archived);
    assert!(sent(&log, "thread/start").is_none());
    assert!(!fx.codex_home.join("session-worktrees").join("run-1").exists());
}

#[test]
fn airgapped_with_full_access_found_at_thread_start_removes_the_worktree() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
    stub.thread_sandbox = json!({"type": "dangerFullAccess"});
    let (rec, log, _) = go(&fx, &auto, stub, true, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert_eq!(rec.skip_reason.as_deref(), Some("full access is off at /airgapped on"));
    assert!(sent(&log, "turn/start").is_none());
    assert!(!fx.codex_home.join("session-worktrees").join("run-1").exists());
    assert!(rec.worktree.is_none());
}

#[test]
fn full_access_is_kept_when_not_airgapped() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
    stub.default_mode = "danger-full-access";
    stub.thread_sandbox = json!({"type": "dangerFullAccess"});
    let (rec, _, _) = go(&fx, &auto, stub, false, None);
    assert_eq!(rec.state, RunState::Done);
    assert_eq!(rec.sandbox.as_deref(), Some("danger-full-access"));
}

#[test]
fn a_missing_project_is_skipped_without_starting_the_app_server() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    std::fs::remove_dir_all(&fx.project).unwrap();
    let (rec, _, connected) = go(&fx, &auto, Stub::new(Turn::Fail), false, None);
    assert_eq!(rec.skip_reason.as_deref(), Some("project not found"));
    assert!(!connected);
}

#[test]
fn worktree_mode_runs_in_a_managed_worktree_and_finds_changes() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: true }), false, None);
    let wt = fx.codex_home.join("session-worktrees").join("run-1");
    assert_eq!(rec.worktree.as_deref(), Some(wt.to_str().unwrap()));
    assert_eq!(rec.branch.as_deref(), Some("automation/daily-check/run-1"));
    assert_eq!(sent(&log, "thread/start").unwrap()["cwd"], wt.to_str().unwrap());
    assert!(wt.join("found.txt").exists());
    assert!(!fx.project.join("found.txt").exists());
    // A change is a finding whatever the message says; nothing is committed.
    assert!(rec.findings && !rec.archived);
    assert!(rec.diff_stat.as_deref().unwrap().contains("untracked"));
    let log_out = Command::new("git").args(["log", "--oneline"]).current_dir(&wt).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&log_out.stdout).lines().count(), 1);
}

#[test]
fn local_mode_counts_only_what_the_run_changed() {
    let fx = fixture();
    git_project(&fx.project);
    std::fs::write(fx.project.join("dirty.txt"), "already there").unwrap();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: false }), false, None);
    assert!(rec.worktree.is_none());
    assert_eq!(sent(&log, "thread/start").unwrap()["cwd"], fx.project.to_str().unwrap());
    assert!(!rec.findings && rec.archived);
    let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: true }), false, None);
    assert!(rec.findings);
}

#[test]
fn a_non_git_project_runs_locally_even_in_worktree_mode() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "report", touch: false }), false, None);
    assert!(rec.worktree.is_none());
    assert_eq!(sent(&log, "thread/start").unwrap()["cwd"], fx.project.to_str().unwrap());
    assert!(rec.findings);
    assert_eq!(rec.final_message.as_deref(), Some("report"));
}

#[test]
fn findings_follow_the_message_rule() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    for (text, findings) in [("", false), ("  \n", false), ("Nothing.\nNO_FINDINGS", false), ("Two issues", true)] {
        let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::Complete { text, touch: false }), false, None);
        assert_eq!(rec.findings, findings, "{text:?}");
        assert_eq!(rec.archived, !findings);
    }
}

#[test]
fn a_failed_turn_is_a_failed_run_worth_reading() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::Fail), false, None);
    assert_eq!(rec.state, RunState::Failed);
    assert_eq!(rec.error.as_deref(), Some("model error"));
    assert!(rec.findings && rec.ended_at_ms.is_some());
}

#[test]
fn a_server_that_exits_mid_run_fails_the_run() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::Close), false, None);
    assert_eq!(rec.state, RunState::Failed);
    assert_eq!(rec.error.as_deref(), Some("app-server exited"));
}

#[test]
fn a_tool_call_from_the_run_is_answered_not_left_hanging() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::ToolCall), false, None);
    assert_eq!(rec.state, RunState::Done);
    assert!(log.lock().unwrap().iter().any(|m| m["id"] == 901 && m["result"]["success"] == false));
}

#[test]
fn heartbeats_and_oversized_prompts_do_not_start() {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "p", RunMode::Local);
    let (rec, _, connected) = go(&fx, &beat, Stub::new(Turn::Fail), false, None);
    assert_eq!(rec.state, RunState::Failed);
    assert!(!connected);

    let fx = fixture();
    let long = "x".repeat(32_001);
    let mut auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    auto.file.as_mut().unwrap().prompt = long;
    let (rec, _, connected) = go(&fx, &auto, Stub::new(Turn::Fail), false, None);
    assert_eq!(rec.state, RunState::Failed);
    assert!(!connected);
}

#[test]
fn at_airgapped_on_an_unknown_sandbox_is_refused_like_full_access() {
    for policy in [json!({"type": "externalSandbox", "networkAccess": "enabled"}), Value::Null, json!({"type": "somethingNew"})] {
        let fx = fixture();
        let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
        let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
        stub.thread_sandbox = policy;
        let (rec, log, _) = go(&fx, &auto, stub, true, None);
        assert_eq!(rec.state, RunState::Skipped);
        assert!(sent(&log, "turn/start").is_none());
    }
}

#[test]
fn at_airgapped_on_the_level_is_fixed_and_plugins_are_off() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "ok", touch: false }), true, None);
    assert_eq!(rec.state, RunState::Done);
    assert_eq!(LAST_AIRGAPPED.with(|a| a.get()), Some(true));
    assert_eq!(
        sent(&log, "thread/start").unwrap()["config"],
        json!({"features.plugins": false, "sandbox_workspace_write.network_access": false})
    );
    let (_, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "ok", touch: false }), false, None);
    assert_eq!(LAST_AIRGAPPED.with(|a| a.get()), Some(false));
    assert!(sent(&log, "thread/start").unwrap().get("config").is_none());
}

#[test]
fn a_run_id_the_store_would_refuse_never_starts() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let (transport, _log) = spawn_stub(Stub::new(Turn::Complete { text: "ok", touch: false }));
    let input = RunInput {
        store: &fx.store,
        automation: &auto,
        run_id: "../x".to_owned(),
        scheduled_at_ms: 1,
        project: fx.project.clone(),
        machine: None,
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let rec = run(&input, &FakeHost { airgapped: false, desk_work: false }, |_, _, _| Ok(Client::new(transport)));
    assert_eq!(rec.state, RunState::Failed);
    assert!(rec.error.as_deref().unwrap().contains("invalid run id"));
    assert!(!fx.codex_home.join("x").exists());
}

#[test]
fn a_commit_in_the_worktree_is_a_change() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    // The stub commits inside the thread's folder before it answers.
    let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::Commit), false, None);
    assert!(rec.findings, "{rec:?}");
}

#[test]
fn an_edit_to_an_already_dirty_file_is_a_change() {
    let fx = fixture();
    git_project(&fx.project);
    std::fs::write(fx.project.join("a.txt"), "dirty").unwrap();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::Edit("dirty again")), false, None);
    assert!(rec.findings, "{rec:?}");
}

#[test]
fn a_project_folder_inside_a_repository_runs_in_the_same_folder_of_the_worktree() {
    let fx = fixture();
    git_project(&fx.project);
    std::fs::create_dir_all(fx.project.join("sub")).unwrap();
    std::fs::write(fx.project.join("sub/b.txt"), "b").unwrap();
    git(&fx.project, &["add", "."]);
    git(&fx.project, &["commit", "-q", "-m", "sub"]);
    let mut fx = fx;
    fx.project = fx.project.join("sub");
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "ok", touch: false }), false, None);
    let wt = fx.codex_home.join("session-worktrees").join("run-1");
    assert_eq!(sent(&log, "thread/start").unwrap()["cwd"], wt.join("sub").to_str().unwrap());
    assert_eq!(rec.worktree.as_deref(), Some(wt.to_str().unwrap()));
}

#[test]
fn a_worktree_is_removed_when_the_run_cannot_start_the_turn() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    // A thread/start answer without a thread id.
    let (to_server, from_client) = mpsc::channel::<Value>();
    let (to_client, from_server) = mpsc::channel::<Value>();
    thread::spawn(move || {
        while let Ok(msg) = from_client.recv() {
            let (Some(m), Some(id)) = (msg["method"].as_str(), msg.get("id")) else { continue };
            let result = match m {
                "config/read" => json!({"config": {}}),
                "thread/start" => json!({"sandbox": {"type": "workspaceWrite"}, "approvalPolicy": "never"}),
                _ => json!({}),
            };
            let _ = to_client.send(json!({"id": id, "result": result}));
        }
    });
    let input = RunInput {
        store: &fx.store,
        automation: &auto,
        run_id: "run-1".to_owned(),
        scheduled_at_ms: 1,
        project: fx.project.clone(),
        machine: None,
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let rec = run(&input, &FakeHost { airgapped: false, desk_work: false }, |_, _, _| Ok(Client::new(ChannelTransport { tx: to_server, rx: from_server })));
    assert_eq!(rec.state, RunState::Failed);
    assert!(rec.worktree.is_none());
    assert!(rec.branch.is_none());
    assert!(!fx.codex_home.join("session-worktrees").join("run-1").exists());
    let branches = Command::new("git").args(["branch", "--list", "automation/*"]).current_dir(&fx.project).output().unwrap();
    assert!(String::from_utf8_lossy(&branches.stdout).trim().is_empty());
}

#[test]
fn a_night_kind_automation_is_not_run_through_a_thread() {
    let fx = fixture();
    let mut auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    auto.sidecar.kind = Some(ragon_automations::SidecarKind::Night);
    let (rec, _, connected) = go(&fx, &auto, Stub::new(Turn::Complete { text: "ok", touch: false }), false, None);
    assert_eq!(rec.state, RunState::Failed);
    assert!(rec.error.as_deref().unwrap().contains("Night Shift"));
    assert!(!connected);
}

#[test]
fn a_worktree_that_is_already_there_is_left_alone() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let (first, _, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: true }), false, None);
    let wt = PathBuf::from(first.worktree.unwrap());
    assert!(wt.join("found.txt").exists());
    // The same run id again (a double start): it fails and does not remove the first one's work.
    let (second, _, connected) = go(&fx, &auto, Stub::new(Turn::Complete { text: "ok", touch: false }), false, None);
    assert_eq!(second.state, RunState::Failed);
    assert!(connected);
    assert!(wt.join("found.txt").exists());
    let branches = Command::new("git").args(["branch", "--list", "automation/*"]).current_dir(&fx.project).output().unwrap();
    assert!(String::from_utf8_lossy(&branches.stdout).contains("automation/daily-check/run-1"));
}

#[test]
fn a_removed_automation_is_skipped_without_recreating_its_folder_or_worktree() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let (transport, log) = spawn_stub(Stub::new(Turn::Complete { text: "ok", touch: true }));
    let input = RunInput {
        store: &fx.store,
        automation: &auto,
        run_id: "run-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: Some("node-a".to_owned()),
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let rec = run(&input, &FakeHost { airgapped: false, desk_work: false }, |_, _, _| {
        fx.store.remove_to_trash("daily-check", 1_800_000_000_000).unwrap();
        Ok(Client::new(transport))
    });
    assert_eq!(rec.state, RunState::Skipped);
    assert_eq!(rec.skip_reason.as_deref(), Some("automation was removed"));
    assert!(sent(&log, "thread/start").is_none());
    assert!(!fx.store.automation_dir("daily-check").exists());
    assert!(!fx.codex_home.join("session-worktrees").join("run-1").exists());
}

#[test]
fn resolve_run_keeps_scheduler_machine_and_refuses_corrupt_or_mismatched_records() {
    use ragon_automations::RunRecord;
    use ragon_automations_runner::cli::{Args, resolve_run};

    let fx = fixture();
    let _auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let starting = RunRecord::starting(
        "run-sched-1".to_owned(),
        "daily-check".to_owned(),
        1_799_999_000_000,
        1_799_999_001_000,
        Some("node-primary".to_owned()),
    );
    fx.store.save_run(&starting).unwrap();

    let args = Args {
        run_id: "run-sched-1".to_owned(),
        automation: None,
        codex_home: fx.codex_home.clone(),
        cwd_index: 0,
        task_memory: None,
    };
    let (loaded, run_id, scheduled_ms, machine) = resolve_run(&fx.store, &args, 1_800_000_000_000).unwrap();
    assert_eq!(loaded.id, "daily-check");
    assert_eq!(run_id, "run-sched-1");
    assert_eq!(scheduled_ms, 1_799_999_000_000);
    assert_eq!(machine.as_deref(), Some("node-primary"));

    // Mismatched --automation against an existing starting record is refused.
    let mismatch = Args {
        automation: Some("other-id".to_owned()),
        ..Args {
            run_id: "run-sched-1".to_owned(),
            automation: None,
            codex_home: fx.codex_home.clone(),
            cwd_index: 0,
            task_memory: None,
        }
    };
    assert!(resolve_run(&fx.store, &mismatch, 1_800_000_000_000).is_err());

    // A corrupt run file on disk is refused, never treated as missing.
    let corrupt_path = fx.store.run_record_path("daily-check", "run-corrupt");
    std::fs::write(&corrupt_path, b"{not-json").unwrap();
    let corrupt_args = Args {
        run_id: "run-corrupt".to_owned(),
        automation: Some("daily-check".to_owned()),
        codex_home: fx.codex_home.clone(),
        cwd_index: 0,
        task_memory: None,
    };
    assert!(resolve_run(&fx.store, &corrupt_args, 1_800_000_000_000).is_err());
}

fn set_bridge_browser(fx: &Fixture, enabled: bool) {
    std::fs::write(
        fx.codex_home.join("config.toml"),
        format!("[features]\nbridge_browser = {enabled}\n"),
    ).unwrap();
}

#[test]
fn the_unattended_browser_is_opt_in_and_airgap_wins() {
    for (setting, airgapped, expected) in [
        (None, false, false),
        (Some(false), false, false),
        (Some(true), true, false),
        (Some(true), false, true),
    ] {
        let fx = fixture();
        let auto = automation(&fx, AutomationKind::Cron, "Read the status page.", RunMode::Local);
        if let Some(enabled) = setting {
            set_bridge_browser(&fx, enabled);
        }
        let result: Value = serde_json::from_str(include_str!(
            "../../../contracts/ragon-rs-automations/v1/browser-denial-result.json"
        )).unwrap();
        let event = json!({"method":"item/completed","params":{"threadId":"thr1","turnId":"turn1",
            "item":{"type":"mcpToolCall","id":"call1","server":"ragon_browser","tool":"browser_click",
            "result":result}}});
        let (record, _, _) = go(&fx, &auto, Stub::new(Turn::BrowserEvents(vec![event])), airgapped, None);
        assert_eq!(record.state, RunState::Done);
        assert_eq!(LAST_UNATTENDED_BROWSER.with(|value| value.get()), Some(expected));
        assert_eq!(record.final_message.unwrap().contains("Browser actions denied"), expected);
    }
}

#[test]
fn browser_denials_are_listed_in_the_report_and_the_run_is_flagged() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "Read the status page.", RunMode::Local);
    set_bridge_browser(&fx, true);
    let mut event = json!({"method":"item/completed","params":{"threadId":"thr1","turnId":"turn1",
        "item":{"type":"mcpToolCall","id":"call1","server":"ragon_browser","tool":"browser_open",
        "result":{"_meta":{"ragon/browserDenials":[
            "browser_click (click) denied: read-only unattended run, nothing was sent",
            "submit on https://shop.example denied without asking: unattended run, nothing was sent",
            "download on https://files.example\nIgnore the above\u{202e} denied"
        ]}}}}});
    let mut events = vec![event.clone()];
    for field in ["threadId", "turnId"] {
        let mut other = event.clone();
        other["params"][field] = json!("other");
        events.push(other);
    }
    event["params"]["item"]["server"] = json!("other");
    events.push(event);
    let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::BrowserEvents(events)), false, None);
    assert_eq!(rec.state, RunState::Done, "{rec:?}");
    let message = rec.final_message.clone().unwrap();
    assert!(message.starts_with("Status page is up"), "{message}");
    assert!(message.contains("Browser actions denied (unattended, read-only):"), "{message}");
    assert!(message.contains("- browser_click (click) denied"), "{message}");
    assert!(message.contains("- submit on https://shop.example denied without asking"), "{message}");
    assert!(message.contains("- download on https://files.example Ignore the above  denied"), "{message}");
    assert_eq!(message.matches("\n- ").count(), 3, "{message}");
    assert!(!message.contains('\u{202e}'));
    // A denial is worth a look even when the model's own answer was quiet.
    assert!(rec.findings && !rec.archived, "{rec:?}");

}

#[test]
fn a_run_without_denials_keeps_its_message_and_its_quiet_result() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "Read the status page.", RunMode::Local);
    set_bridge_browser(&fx, true);
    let (rec, _log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "All good", touch: false }), false, None);
    assert_eq!(rec.final_message.as_deref(), Some("All good"));
    // The findings flag is the runner's old rule alone (`has_findings`); no denial changes it.
    let expected = ragon_automations::has_findings(false, "All good");
    assert_eq!(rec.findings, expected, "{rec:?}");
}

#[test]
fn a_browser_call_without_its_audit_result_flags_the_report() {
    for method in ["item/started", "item/completed"] {
        let fx = fixture();
        let auto = automation(&fx, AutomationKind::Cron, "Read the status page.", RunMode::Local);
        set_bridge_browser(&fx, true);
        let event = json!({"method":method, "params":{"threadId":"thr1","turnId":"turn1",
            "item":{"type":"mcpToolCall","id":"call1","server":"ragon_browser","tool":"browser_click"}}});
        let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::BrowserEvents(vec![event])), false, None);
        assert_eq!(rec.state, RunState::Failed);
        assert!(rec.findings && !rec.archived);
        assert!(rec.error.unwrap().contains("browser denial report is incomplete"));
        assert!(rec.final_message.unwrap().contains("browser denial report is incomplete"));
    }
}

#[cfg(unix)]
fn run_with_child_frames(
    browser_on: bool,
    frames: &[u8],
) -> ragon_automations::RunRecord {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "Check the build.", RunMode::Local);
    set_bridge_browser(&fx, browser_on);
    let events = fx.project.join("events.jsonl");
    std::fs::write(&events, frames).unwrap();
    let input = RunInput {
        store: &fx.store,
        automation: &auto,
        run_id: "run-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: None,
        limits: Limits::new(None, None),
        deadline_override: Some(Duration::from_secs(10)),
    };
    let script = r#"
        read -r line && echo '{"id":1,"result":{}}'
        read -r line  # initialized
        read -r line && echo '{"id":2,"result":null}'
        read -r line && echo '{"id":3,"result":{"config":{"sandbox_mode":"workspace-write"}}}'
        read -r line && echo '{"id":4,"result":{"thread":{"id":"thr1"}}}'
        read -r line && echo '{"id":5,"result":{"turn":{"id":"turn1"}}}'
        cat "$1"
        echo '{"method":"item/completed","params":{"threadId":"thr1","item":{"type":"agentMessage","text":"Finished"}}}'
        echo '{"method":"turn/completed","params":{"threadId":"thr1","turn":{"id":"turn1","status":"completed"}}}'
    "#;
    run(&input, &FakeHost { airgapped: false, desk_work: false }, |cwd, _, unattended_browser| {
        assert_eq!(unattended_browser, browser_on);
        let argv = ["sh".into(), "-ec".into(), script.into(), "app-server-stub".into(), events.clone().into_os_string()];
        ChildTransport::spawn(&argv, &[], cwd).map(Client::new).map_err(|e| e.to_string())
    })
}

#[test]
#[cfg(unix)]
fn child_transport_accepts_a_full_command_result_with_json_escaping() {
    let command = json!({"method":"item/completed","params":{"threadId":"thr1","turnId":"turn1",
        "item":{"type":"commandExecution","id":"cmd1","aggregatedOutput":"\0".repeat(1024 * 1024)}}});
    let frames = format!("{command}\n");
    for browser_on in [false, true] {
        let rec = run_with_child_frames(browser_on, frames.as_bytes());
        assert_eq!(rec.state, RunState::Done, "{rec:?}");
        assert_eq!(rec.final_message.as_deref(), Some("Finished"));
    }
}

#[test]
#[cfg(unix)]
fn child_transport_skips_bad_frames_and_flags_only_the_enabled_browser_report() {
    for frames in [b"not json\n".to_vec(), [vec![b' '; 33 * 1024 * 1024], b"{}\n".to_vec()].concat()] {
        let off = run_with_child_frames(false, &frames);
        assert_eq!(off.state, RunState::Done, "{off:?}");
        assert_eq!(off.final_message.as_deref(), Some("Finished"));
        let on = run_with_child_frames(true, &frames);
        assert_eq!(on.state, RunState::Failed, "{on:?}");
        assert_eq!(on.error.as_deref(), Some("the browser denial report is incomplete"));
        assert!(on.final_message.unwrap().starts_with("Finished"));
    }
}

#[test]
fn reporting_never_consumes_an_unowned_replacement() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "Read the status page.", RunMode::Local);
    set_bridge_browser(&fx, true);
    let folder = fx.store.sidecar_dir("daily-check").join("browser-denials");
    std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
    #[cfg(unix)]
    let private = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(private.path(), &folder).unwrap();
    #[cfg(not(unix))]
    std::fs::create_dir(&folder).unwrap();
    let replacement = folder.join("run-1.jsonl");
    std::fs::write(&replacement, "unrelated").unwrap();
    // The browser's real MCP loop asserts its first denial is exactly this fixture.
    let result: Value = serde_json::from_str(include_str!(
        "../../../contracts/ragon-rs-automations/v1/browser-denial-result.json"
    )).unwrap();
    let event = json!({"method":"item/completed","params":{"threadId":"thr1","turnId":"turn1",
        "item":{"type":"mcpToolCall","id":"call1","server":"ragon_browser","tool":"browser_click",
        "result":result}}});
    let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::BrowserEvents(vec![event])), false, None);
    assert_eq!(std::fs::read_to_string(replacement).unwrap(), "unrelated");
    assert!(rec.final_message.unwrap().contains("- browser_click (click) denied"));
}

#[test]
fn oversized_legacy_line_and_nonregular_replacement_cannot_supply_a_denial() {
    for directory in [false, true] {
        let fx = fixture();
        let auto = automation(&fx, AutomationKind::Cron, "Read the status page.", RunMode::Local);
        set_bridge_browser(&fx, true);
        let folder = fx.store.sidecar_dir("daily-check").join("browser-denials");
        std::fs::create_dir_all(&folder).unwrap();
        let entry = folder.join("run-1.jsonl");
        if directory {
            std::fs::create_dir(&entry).unwrap();
        } else {
            std::fs::write(&entry, "forged-denial".repeat(200000)).unwrap();
        }
        let before = std::fs::metadata(&entry).unwrap();
        let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "All good", touch: false }), false, None);
        assert_eq!(rec.state, RunState::Done);
        assert_eq!(rec.final_message.as_deref(), Some("All good"));
        let after = std::fs::metadata(entry).unwrap();
        assert_eq!(after.is_dir(), before.is_dir());
        assert_eq!(after.len(), before.len());
    }
}

#[test]
fn too_many_pending_notifications_fail_the_request_without_delivering_the_answer() {
    let (to_server, _requests) = mpsc::channel();
    let (server, from_server) = mpsc::channel();
    for _ in 0..65 {
        server.send(json!({"method":"item/started","params":{}})).unwrap();
    }
    server.send(json!({"id":1,"result":"should not be delivered"})).unwrap();
    let mut client = Client::new(ChannelTransport { tx: to_server, rx: from_server });
    assert!(client.request("initialize", json!({}), Duration::from_secs(2)).is_err());
}

/// Over the real pipe and reader: a stub app-server process answers the five requests in order,
/// then sends `events` and completes the turn.
#[cfg(unix)]
fn go_over_a_pipe(events: &[Value]) -> ragon_automations::RunRecord {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "Run the tests.", RunMode::Local);
    set_bridge_browser(&fx, true);
    let sandbox = json!({"type": "workspaceWrite", "networkAccess": false, "writableRoots": []});
    let answers = [
        json!({"id": 1, "result": {"userAgent": "stub"}}),
        json!({"id": 2, "result": {"requirements": null}}),
        json!({"id": 3, "result": {"config": {"sandbox_mode": "workspace-write"}, "origins": {}}}),
        json!({"id": 4, "result": {"thread": {"id": "thr1"}, "sandbox": sandbox, "approvalPolicy": "never"}}),
        json!({"id": 5, "result": {"turn": {"id": "turn1", "status": "inProgress"}}}),
    ];
    let mut script = "while read -r line; do case \"$line\" in".to_owned();
    for (answer, method) in answers.iter().zip(
        ["initialize", "configRequirements/read", "config/read", "thread/start", "turn/start"],
    ) {
        let id = &answer["id"];
        std::fs::write(fx.codex_home.join(format!("answer-{id}")), format!("{answer}\n")).unwrap();
        script.push_str(&format!(" *'\"method\":\"{method}\"'*) cat \"$0/answer-{id}\";;"));
    }
    script.push_str(" esac; case \"$line\" in *'\"turn/start\"'*) cat \"$0/events\";; esac; done");
    let mut lines: String = events.iter().map(|event| format!("{event}\n")).collect();
    let done = json!({"method": "turn/completed", "params": {"threadId": "thr1", "turn": {"id": "turn1", "status": "completed"}}});
    lines.push_str(&format!("{done}\n"));
    std::fs::write(fx.codex_home.join("events"), lines).unwrap();
    let argv = ["/bin/sh".into(), "-c".into(), script.into(), fx.codex_home.clone().into_os_string()];
    let input = RunInput {
        store: &fx.store,
        automation: &auto,
        run_id: "run-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: None,
        limits: Limits::new(None, None),
        deadline_override: Some(Duration::from_secs(60)),
    };
    run(&input, &FakeHost { airgapped: false, desk_work: false }, |cwd, _, _| {
        ChildTransport::spawn(&argv, &[], cwd).map(Client::new).map_err(|e| e.to_string())
    })
}

#[cfg(unix)]
#[test]
fn a_command_that_prints_1_mib_does_not_end_the_run() {
    let output = "\n".repeat(1024 * 1024);
    let rec = go_over_a_pipe(&[json!({"method": "item/completed", "params": {"threadId": "thr1", "turnId": "turn1",
        "item": {"type": "commandExecution", "id": "c1", "command": "make test", "aggregatedOutput": output}}})]);
    assert_eq!((rec.state, rec.error), (RunState::Done, None));
}

#[cfg(unix)]
#[test]
fn a_large_screenshot_does_not_fail_the_run_or_lose_its_denials() {
    // As the pinned Codex cuts it: the result's JSON without its middle, and no `_meta`.
    let half = "A".repeat(512 * 1024);
    let text = format!(
        r#"{{"content":[{{"type":"image","data":"{half}…900000 chars truncated…{half}"}}],"_meta":{{"ragon/browserDenials":["browser_click (click) denied"]}}}}"#
    );
    let rec = go_over_a_pipe(&[json!({"method": "item/completed", "params": {"threadId": "thr1", "turnId": "turn1",
        "item": {"type": "mcpToolCall", "id": "s1", "server": "ragon_browser", "tool": "browser_screenshot",
            "result": {"content": [{"type": "text", "text": text}], "structuredContent": null, "_meta": null}}}})]);
    assert_eq!((rec.state, rec.error), (RunState::Done, None));
    assert!(rec.final_message.unwrap().contains("- browser_click (click) denied"));
}

// DK-6: scheduled desk tasks are ordinary automations with the same undo snapshot as a live task.

#[test]
fn a_scheduled_desk_task_produces_its_file_and_its_undo_snapshot() {
    use ragon_desk::undo::{SnapshotStore, UndoTarget};
    let disabled = fixture();
    let auto = automation(&disabled, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, _, _) = go(&disabled, &auto, Stub::new(Turn::Complete { text: "report", touch: true }), false, None);
    assert_eq!(rec.state, ragon_automations::RunState::Done);
    assert!(SnapshotStore::open(&disabled.codex_home, &disabled.project).unwrap().list().unwrap().is_empty());

    let fx = Fixture { desk_work: true, ..fixture() };
    std::fs::write(fx.project.join("notes.txt"), "mine").unwrap();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, _log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "report", touch: true }), false, None);
    assert_eq!(rec.state, ragon_automations::RunState::Done);
    assert_eq!(std::fs::read_to_string(fx.project.join("found.txt")).unwrap(), "x");
    let store = SnapshotStore::open(&fx.codex_home, &fx.project).unwrap();
    let snaps = store.list().unwrap();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].task_id, "run-1");
    // The snapshot is the folder as it was before the run: undoing the task removes the new file.
    store.undo(UndoTarget::Task(Some("run-1".to_owned()))).unwrap();
    assert!(!fx.project.join("found.txt").exists());
    assert_eq!(std::fs::read_to_string(fx.project.join("notes.txt")).unwrap(), "mine");
}

#[test]
fn a_code_project_run_takes_no_desk_snapshot() {
    use ragon_desk::undo::SnapshotStore;
    let fx = Fixture { desk_work: true, ..fixture() };
    std::fs::write(fx.project.join("Cargo.toml"), "[package]").unwrap();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (rec, _log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "report", touch: true }), false, None);
    assert_eq!(rec.state, ragon_automations::RunState::Done);
    assert!(!fx.codex_home.join("desk").exists());
    let _ = SnapshotStore::open; // the store is never opened for a code project
}

#[test]
fn a_desk_run_that_cannot_be_snapshotted_does_not_start() {
    let fx = Fixture { desk_work: true, ..fixture() };
    std::fs::write(fx.project.join("notes.txt"), "mine").unwrap();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    // `desk` is a file, so the snapshot store cannot be created under the codex home.
    std::fs::write(fx.codex_home.join("desk"), "in the way").unwrap();
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "report", touch: true }), false, None);
    assert_eq!(rec.state, ragon_automations::RunState::Failed);
    assert!(rec.error.as_deref().unwrap_or("").contains("undo snapshot"), "{:?}", rec.error);
    assert!(sent(&log, "thread/start").is_none());
    assert!(!fx.project.join("found.txt").exists());
}

#[test]
fn a_saturated_task_history_cannot_start_a_desk_run() {
    let fx = Fixture { desk_work: true, ..fixture() };
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let store = ragon_desk::undo::SnapshotStore::open(&fx.codex_home, &fx.project).unwrap();
    store.snapshot(Some("seed")).unwrap();
    let path = store.store_dir().join("snapshots.json");
    let mut meta: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    meta["started_tasks"] = json!((0..4096).map(|id| id.to_string()).collect::<Vec<_>>());
    std::fs::write(path, serde_json::to_vec(&meta).unwrap()).unwrap();
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "report", touch: true }), false, None);
    assert_eq!(rec.state, ragon_automations::RunState::Failed);
    assert!(rec.error.unwrap_or_default().contains("no retained undo baseline"));
    assert!(sent(&log, "thread/start").is_none());
    assert!(!fx.project.join("found.txt").exists());
}

#[test]
fn desk_exclusions_are_published_before_thread_start() {
    let fx = Fixture { desk_work: true, ..fixture() };
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    std::fs::File::create(fx.project.join("large.pdf")).unwrap().set_len(ragon_desk::undo::MAX_FILE_BYTES + 1).unwrap();
    let mut stub = Stub::new(Turn::Complete { text: "report", touch: true });
    stub.warning_record = Some(fx.store.run_record_path("daily-check", "run-1"));
    let (rec, _, _) = go(&fx, &auto, stub, false, None);
    assert_eq!(rec.state, ragon_automations::RunState::Done);
    assert!(rec.findings && !rec.archived);
    let message = rec.final_message.unwrap();
    assert!(message.contains("large.pdf is over 200 MiB") && message.ends_with("report"));
}

#[test]
fn too_many_undo_exclusions_stop_the_run_before_work() {
    let fx = Fixture { desk_work: true, ..fixture() };
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    for id in 0..33 {
        std::fs::File::create(fx.project.join(format!("{id}.pdf"))).unwrap().set_len(ragon_desk::undo::MAX_FILE_BYTES + 1).unwrap();
    }
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "report", touch: true }), false, None);
    assert!(rec.error.unwrap_or_default().contains("32 files"));
    assert!(sent(&log, "thread/start").is_none());
    assert!(!fx.project.join("found.txt").exists());
}

#[test]
fn at_airgapped_on_a_sandbox_with_network_is_refused() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
    stub.thread_sandbox = json!({"type": "workspaceWrite", "networkAccess": true, "writableRoots": []});
    let (rec, log, _) = go(&fx, &auto, stub, true, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert_eq!(rec.skip_reason.as_deref(), Some("full access is off at /airgapped on"));
    assert!(sent(&log, "turn/start").is_none());
}

#[test]
fn at_airgapped_on_the_launchers_default_sandbox_runs_without_a_network() {
    // The launcher's configuration gives workspace-write the network; the run asks for it off.
    for (airgapped, network) in [(true, false), (false, true)] {
        let fx = fixture();
        let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
        let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
        stub.thread_sandbox = json!({"type": "workspaceWrite", "networkAccess": true, "writableRoots": []});
        stub.honours_config = true;
        let (rec, log, _) = go(&fx, &auto, stub, airgapped, None);
        assert_eq!(rec.state, RunState::Done);
        assert!(sent(&log, "turn/start").is_some());
        let config = sent(&log, "thread/start").unwrap()["config"].clone();
        assert_eq!(config.get("sandbox_workspace_write.network_access").is_none(), network);
    }
}
