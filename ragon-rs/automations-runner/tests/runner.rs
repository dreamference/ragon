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
use ragon_automations_runner::appserver::{ChannelTransport, Client, Recv, Transport};
use ragon_automations_runner::limits::Limits;
use ragon_automations_runner::run::{Host, RunInput, run, run_attempts};
use serde_json::{Value, json};

thread_local! {
    /// What the last `connect` was told about `/airgapped` (the closure runs on the test's thread).
    static LAST_UNATTENDED_BROWSER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// The chat whose own `/airgapped` level is `on`.
    static AIRGAPPED_CHAT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    static LAST_AIRGAPPED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

struct FakeHost {
    no_browser: bool,
    desk_work: bool,
    airgapped: bool,
}

impl Host for FakeHost {
    fn airgapped_on(&self, _cwd: &Path) -> bool {
        self.airgapped
    }
    fn airgapped_in_thread(&self, thread: &str, _cwd: &Path) -> bool {
        AIRGAPPED_CHAT.with(|chat| chat.get() == Some(thread))
    }
    fn desk_work_enabled(&self, _codex_home: &Path) -> bool { self.desk_work }
    fn can_drive_browser(&self) -> bool { !self.no_browser }
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

#[derive(Clone)]
enum Turn {
    BrowserEvents(Vec<Value>),
    /// Only these events, and no end: the heartbeat's message joined a turn that was already running.
    Joined(Vec<Value>),
    /// Completes with this final message; `touch` writes a file into the thread's folder first.
    Complete { text: &'static str, touch: bool },
    /// A failed turn.
    Fail,
    /// An approval request nobody answers.
    Approval,
    /// A dynamic tool call, then completion.
    ToolCall,
    /// `automation_update` calls with these arguments, each answered before the next, then completion.
    Updates(Vec<Value>),
    /// Each model call waits this long for a seat: one before a command, one before the answer.
    Queued(Duration),
    /// A command that never ends.
    Stuck,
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
    initialize_delay: Duration,
    /// `config/read`'s `sandbox_mode`.
    default_mode: &'static str,
    /// `[windows] sandbox` and what `windowsSandbox/readiness` says; asked on Windows only.
    windows: (&'static str, &'static str),
    /// The `sandbox` of the `thread/start` or `thread/resume` answer.
    thread_sandbox: Value,
    /// Whether the `config` of `thread/start` reaches the sandbox, as in the app-server.
    honours_config: bool,
    /// Optional `account/read` result.
    account: Value,
    /// Optional `thread/read` `thread` object override (or `Err` message when string).
    thread_read: Result<Value, &'static str>,
    /// Optional `cwd` reported on `thread/resume`.
    resume_cwd: Option<PathBuf>,
    /// Approval policy reported on `thread/resume`.
    resume_approval: Value,
    /// The policies announced with `thread/settings/updated` while the turn runs.
    policies_announced: Vec<&'static str>,
    /// Somebody starts a turn in the chat right after `thread/resume`.
    busy_after_resume: bool,
    turn: Turn,
    warning_record: Option<PathBuf>,
    /// The store and the turn that a person's tab claims before `turn/start` is answered.
    person_claims: Option<(PathBuf, &'static str)>,
    /// An event the app-server sends after a delay once it receives the named approval reply.
    event_after_reply: Option<(u64, Duration, Value)>,
}

impl Stub {
    fn new(turn: Turn) -> Stub {
        Stub {
            requirements: Value::Null,
            initialize_delay: Duration::ZERO,
            default_mode: "workspace-write",
            windows: ("elevated", "ready"),
            thread_sandbox: json!({"type": "workspaceWrite", "networkAccess": false, "writableRoots": []}),
            honours_config: false,
            account: Value::Null,
            thread_read: Ok(json!({"id": "thr-x", "status": {"type": "idle"}})),
            resume_cwd: None,
            resume_approval: json!("never"),
            policies_announced: Vec::new(),
            busy_after_resume: false,
            turn,
            warning_record: None,
            person_claims: None,
            event_after_reply: None,
        }
    }
}

type Log = Arc<Mutex<Vec<Value>>>;

/// What the app-server tells of a message that entered a turn; `client_id` is its sender's own.
fn user_message(thread: &str, turn: &str, client_id: &str) -> Value {
    json!({"method": "item/started", "params": {"threadId": thread, "turnId": turn, "item": {
        "type": "userMessage", "id": "m", "clientId": client_id, "content": []}}})
}

fn asks(id: u64, thread: &str) -> Value {
    json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {"threadId": thread, "turnId": "turn1"}})
}

fn finished_item(thread: &str, turn: &str, item: Value) -> Value {
    json!({"method": "item/completed", "params": {"threadId": thread, "turnId": turn, "item": item}})
}

/// A command that never ends: only work uses up a heartbeat's time limit, not a wait for the model.
fn command_runs(thread: &str) -> Value {
    json!({"method": "item/started", "params": {"threadId": thread, "turnId": "turn1", "item": {
        "type": "commandExecution", "id": "cmd1", "status": "inProgress"}}})
}

/// The requests the runner answered, all of them with "no one is available to answer".
fn declined(log: &Log) -> Vec<u64> {
    everything_sent(log).iter().filter(|m| m.get("method").is_none()).map(|m| {
        assert_eq!(m["error"]["message"], "no one is available to answer", "{m}");
        m["id"].as_u64().unwrap()
    }).collect()
}

fn spawn_stub(stub: Stub) -> (ChannelTransport, Log) {
    let (to_server, from_client) = mpsc::channel::<Value>();
    let (to_client, from_server) = mpsc::channel::<Value>();
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        let mut cwd = PathBuf::new();
        let mut active_thread_id = "thr1".to_owned();
        let mut resumed = false;
        while let Ok(msg) = from_client.recv() {
            seen.lock().unwrap().push(msg.clone());
            let (Some(method), Some(id)) = (msg.get("method").and_then(Value::as_str), msg.get("id")) else {
                if let Some((id, delay, event)) = &stub.event_after_reply
                    && msg["id"].as_u64() == Some(*id)
                {
                    let (send, delay, event) = (to_client.clone(), *delay, event.clone());
                    thread::spawn(move || {
                        thread::sleep(delay);
                        let _ = send.send(event);
                    });
                }
                continue;
            };
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let reply = |result: Value| {
                let _ = to_client.send(json!({"id": id, "result": result}));
            };
            match method {
                "initialize" => {
                    if !stub.initialize_delay.is_zero() {
                        thread::sleep(stub.initialize_delay);
                    }
                    reply(json!({"userAgent": "stub"}));
                }
                "configRequirements/read" => reply(json!({"requirements": stub.requirements})),
                "account/read" => reply(stub.account.clone()),
                "config/read" => {
                    if cwd.as_os_str().is_empty()
                        && let Some(c) = params.get("cwd").and_then(Value::as_str)
                    {
                        cwd = PathBuf::from(c);
                    }
                    reply(json!({"config": {"sandbox_mode": stub.default_mode, "windows": {"sandbox": stub.windows.0}}, "origins": {}}));
                }
                "windowsSandbox/readiness" => reply(json!({"status": stub.windows.1})),
                "thread/read" if resumed && stub.busy_after_resume => {
                    reply(json!({"thread": {"id": active_thread_id, "status": {"type": "active", "activeFlags": []}}}));
                }
                "thread/read" => match &stub.thread_read {
                    Ok(thread_val) => reply(json!({"thread": thread_val})),
                    Err(err_msg) => {
                        let _ = to_client.send(json!({"id": id, "error": {"code": -32000, "message": err_msg}}));
                    }
                },
                "thread/resume" => {
                    active_thread_id = params["threadId"].as_str().unwrap_or("thr-x").to_owned();
                    resumed = true;
                    let thread_obj = match &stub.thread_read {
                        Ok(v) if v.is_object() => v.clone(),
                        _ => json!({"id": active_thread_id, "status": {"type": "idle"}}),
                    };
                    let mut res = json!({
                        "thread": thread_obj,
                        "sandbox": stub.thread_sandbox,
                        "approvalPolicy": stub.resume_approval,
                    });
                    if let Some(rcwd) = &stub.resume_cwd {
                        cwd = rcwd.clone();
                        res["cwd"] = json!(rcwd.to_string_lossy());
                    }
                    reply(res);
                }
                "thread/settings/update" => reply(json!({})),
                "thread/backgroundTerminals/list" => reply(json!({"data": [
                    {"itemId": "cmd-of-an-earlier-turn", "processId": "6"}, {"itemId": "cmd1", "processId": "7"}
                ], "nextCursor": null})),
                "thread/start" => {
                    if let Some(path) = &stub.warning_record {
                        let record: ragon_automations::RunRecord = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                        assert!(record.final_message.unwrap_or_default().contains("large.pdf is over 200 MiB"));
                    }
                    cwd = PathBuf::from(params["cwd"].as_str().unwrap());
                    active_thread_id = "thr1".to_owned();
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
                    if let Some((home, turn)) = &stub.person_claims {
                        assert!(AutomationStore::new(home).claim_turn_for_person("daily-check", "run-1", turn).unwrap());
                    }
                    if let Some(tid) = params.get("threadId").and_then(Value::as_str) {
                        active_thread_id = tid.to_owned();
                    }
                    reply(json!({"turn": {"id": "turn1", "status": "inProgress"}}));
                    if let (Some(client_id), false) = (params["clientUserMessageId"].as_str(), matches!(stub.turn, Turn::Joined(_))) {
                        // The message is complete at once: what follows is a wait for the model.
                        let shown = user_message(&active_thread_id, "turn1", client_id);
                        let whole = finished_item(&active_thread_id, "turn1", shown["params"]["item"].clone());
                        let _ = to_client.send(shown);
                        let _ = to_client.send(whole);
                    }
                    let tid = active_thread_id.clone();
                    for policy in &stub.policies_announced {
                        let _ = to_client.send(json!({"method": "thread/settings/updated", "params": {"threadId": tid, "threadSettings": {"approvalPolicy": policy}}}));
                    }
                    let done = |status: &str, error: Option<&str>| {
                        let mut turn = json!({"id": "turn1", "status": status});
                        if let Some(e) = error {
                            turn["error"] = json!({"message": e});
                        }
                        let _ = to_client.send(json!({"method": "turn/completed", "params": {"threadId": tid, "turn": turn}}));
                    };
                    let said = |text: &str| {
                        let _ = to_client.send(json!({"method": "item/completed", "params": {"threadId": active_thread_id, "item": {"type": "agentMessage", "text": text}}}));
                    };
                    let command = |method: &str| {
                        let item = json!({"type": "commandExecution", "id": "cmd1", "status": "inProgress"});
                        let _ = to_client.send(json!({"method": method, "params": {"threadId": active_thread_id, "turnId": "turn1", "item": item}}));
                    };
                    match &stub.turn {
                        Turn::Queued(wait) => {
                            thread::sleep(*wait);
                            command("item/started");
                            command("item/completed");
                            thread::sleep(*wait);
                            said("Late but done");
                            done("completed", None);
                        }
                        Turn::Stuck => command("item/started"),
                        Turn::BrowserEvents(events) => {
                            for event in events {
                                let _ = to_client.send(event.clone());
                            }
                            said("Status page is up");
                            done("completed", None);
                        }
                        Turn::Joined(events) => {
                            for event in events {
                                let _ = to_client.send(event.clone());
                            }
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
                            command("item/started");
                            let _ = to_client.send(json!({"id": 900, "method": "item/commandExecution/requestApproval", "params": {"threadId": active_thread_id}}));
                        }
                        Turn::ToolCall => {
                            let _ = to_client.send(json!({"id": 901, "method": "item/tool/call", "params": {"tool": "automation_update"}}));
                            // The turn ends only after the answer, so the log holds it when the run returns.
                            let Ok(answer) = from_client.recv() else { return };
                            seen.lock().unwrap().push(answer);
                            said("done");
                            done("completed", None);
                        }
                        Turn::Updates(calls) => {
                            for (n, arguments) in calls.iter().enumerate() {
                                let id = 920 + n;
                                let _ = to_client.send(json!({"id": id, "method": "item/tool/call", "params": {
                                    "threadId": active_thread_id, "namespace": "codex_app",
                                    "tool": "automation_update", "arguments": arguments,
                                }}));
                                let Ok(answer) = from_client.recv() else { return };
                                assert_eq!(answer["id"], id);
                                seen.lock().unwrap().push(answer);
                            }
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
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("config.toml"), "[features]\nchat_heartbeats = true\n").unwrap();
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

const fn scales_runner_limits(os: &str) -> bool {
    matches!(os.as_bytes(), b"windows" | b"macos")
}

/// A run's time limit and the waits measured against it. The runner's own steps count too, and on
/// Windows and macOS (file scans, timer ticks) they alone can take the few hundred milliseconds.
fn ms(limit: u64) -> Duration {
    let scaled = cfg!(any(windows, target_os = "macos"));
    assert_eq!(scaled, scales_runner_limits(std::env::consts::OS));
    Duration::from_millis(if scaled { limit * 5 } else { limit })
}

fn go(fx: &Fixture, auto: &LoadedAutomation, stub: Stub, airgapped: bool, wait: Option<Duration>) -> (ragon_automations::RunRecord, Log, bool) {
    go_with_host(fx, auto, stub, &FakeHost { airgapped, desk_work: fx.desk_work, no_browser: false }, wait)
}

fn go_with_host(fx: &Fixture, auto: &LoadedAutomation, stub: Stub, host: &dyn Host, wait: Option<Duration>) -> (ragon_automations::RunRecord, Log, bool) {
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
    let rec = run(&input, host, |_cwd, air, unattended_browser| {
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
    stub.initialize_delay = ms(750);
    stub.requirements = json!({"allowedApprovalPolicies": ["on-request", "untrusted"]});
    let (rec, log, _) = go(&fx, &auto, stub, false, Some(ms(1600)));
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
            thread::sleep(ms(10));
        }
        false
    });
    let (_, _, _) = go(&fx, &auto, stub, false, Some(ms(700)));
    assert!(watcher.join().unwrap(), "the record never showed needs_approval");
}

#[test]
fn under_never_an_approval_that_arrives_anyway_is_refused() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    // Long enough that a busy machine gets to the refusal before the run's end.
    let (_, log, _) = go(&fx, &auto, Stub::new(Turn::Approval), false, Some(ms(3000)));
    let refused = log.lock().unwrap().iter().any(|m| m["id"] == 900 && m.get("error").is_some());
    assert!(refused);
}

/// At a primary with nodes a model call may wait for a seat longer than the run may work: that wait
/// is not the run's (ragon-tracker #1111).
#[test]
fn a_run_that_waits_for_a_seat_is_not_ended_by_its_time_limit() {
    for kind in [AutomationKind::Cron, AutomationKind::Heartbeat] {
        let fx = fixture();
        let auto = automation(&fx, kind, "p", RunMode::Local);
        let mut queued = Stub::new(Turn::Queued(ms(2400)));
        queued.initialize_delay = ms(750);
        let (rec, log, _) = go(&fx, &auto, queued, false, Some(ms(1600)));
        assert_eq!(rec.state, RunState::Done, "{kind:?}: {rec:?}");
        assert_eq!(rec.final_message.as_deref(), Some("Late but done"), "{kind:?}");
        assert!(sent(&log, "turn/interrupt").is_none(), "{kind:?}");
    }
}

#[test]
fn a_run_that_works_past_its_time_limit_is_ended() {
    for kind in [AutomationKind::Cron, AutomationKind::Heartbeat] {
        let fx = fixture();
        let auto = automation(&fx, kind, "p", RunMode::Local);
        let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Stuck), false, Some(ms(600)));
        assert_eq!(rec.state, RunState::TimedOut, "{kind:?}: {rec:?}");
        assert_eq!(rec.error.as_deref(), Some("time limit reached"), "{kind:?}");
        assert!(sent(&log, "turn/interrupt").is_some(), "{kind:?}");
    }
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
    // A switch that is there and is not a plain `true` is off, `null` too.
    for switch in [json!(false), Value::Null, json!("true")] {
        let fx = fixture();
        let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
        let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
        stub.requirements = json!({"featureRequirements": {"in_app_local_automation": switch}});
        let (rec, log, _) = go(&fx, &auto, stub, false, None);
        assert_eq!(rec.state, RunState::Skipped, "{switch}");
        assert_eq!(rec.skip_reason.as_deref(), Some("automations are off by requirements"));
        assert!(sent(&log, "thread/start").is_none());
        assert!(sent(&log, "turn/start").is_none());
    }
}

/// `/airgapped` at the start of a run, and once its record names its chat.
struct Levels {
    start: bool,
    end: bool,
    record: PathBuf,
}

impl Host for Levels {
    fn airgapped_on(&self, _cwd: &Path) -> bool {
        let begun = std::fs::read_to_string(&self.record).is_ok_and(|text| text.contains("\"thread_id\": \""));
        if begun { self.end } else { self.start }
    }
    fn airgapped_in_thread(&self, _thread: &str, _cwd: &Path) -> bool { false }
    fn desk_work_enabled(&self, _codex_home: &Path) -> bool { false }
    fn now_ms(&self) -> i64 { 1_800_000_000_000 }
}

#[test]
fn a_result_goes_to_a_messenger_only_when_the_whole_run_was_off_the_air_gap() {
    for (start, end, eligible) in [(false, true, false), (true, false, false), (false, false, true)] {
        let fx = fixture();
        let auto = automation(&fx, AutomationKind::Cron, "Check.", RunMode::Local);
        let host = Levels { start, end, record: fx.store.run_record_path(&auto.id, "run-1") };
        let stub = Stub::new(Turn::Complete { text: "result", touch: false });
        let (record, _, _) = go_with_host(&fx, &auto, stub, &host, None);
        assert_eq!(record.state, RunState::Done);
        let saved = AutomationStore::new(&fx.codex_home).load_run(&auto.id, "run-1").unwrap();
        assert_eq!(serde_json::to_value(&saved).unwrap()["report_eligible"], json!(eligible), "start {start}, end {end}");
    }
}

/// Puts a folder where the run's record is, so that its result cannot be saved.
struct BlockRecord(PathBuf);

impl Host for BlockRecord {
    fn airgapped_on(&self, _cwd: &Path) -> bool {
        if self.0.is_file() {
            std::fs::remove_file(&self.0).unwrap();
            std::fs::create_dir(&self.0).unwrap();
        }
        false
    }
    fn airgapped_in_thread(&self, _thread: &str, _cwd: &Path) -> bool { false }
    fn desk_work_enabled(&self, _codex_home: &Path) -> bool { false }
    fn now_ms(&self) -> i64 { 1_800_000_000_000 }
}

#[test]
fn a_result_that_cannot_be_saved_fails_the_run() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "Check.", RunMode::Local);
    let host = BlockRecord(fx.store.run_record_path(&auto.id, "run-1"));
    let stub = Stub::new(Turn::Complete { text: "result", touch: false });
    let (record, _, _) = go_with_host(&fx, &auto, stub, &host, None);
    assert_eq!(record.state, RunState::Failed);
    assert!(record.error.as_deref().unwrap().contains("cannot save the run result"), "{:?}", record.error);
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

/// Neither a project's nor a chat's automation starts anything where nothing would hold its commands.
#[cfg(windows)]
#[test]
fn a_run_needs_the_elevated_sandbox_on_windows() {
    for kind in [AutomationKind::Cron, AutomationKind::Heartbeat] {
        let fx = fixture();
        let auto = automation(&fx, kind, "p", RunMode::Local);
        for windows in [("unelevated", "ready"), ("mxc", "ready"), ("elevated", "updateRequired"), ("", "notConfigured")] {
            let mut stub = Stub::new(Turn::Complete { text: "ok", touch: false });
            stub.windows = windows;
            let (rec, log, _) = go(&fx, &auto, stub, false, None);
            assert_eq!(rec.state, RunState::Skipped, "{windows:?}");
            assert!(rec.skip_reason.as_deref().unwrap_or_default().contains("elevated Windows sandbox"), "{rec:?}");
            assert!(sent(&log, "thread/start").is_none() && sent(&log, "turn/start").is_none(), "{windows:?}");
        }
    }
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
fn quiet_worktree_run_releases_clean_checkout_and_branch() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let (rec, _, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: false }), false, None);

    assert_eq!(rec.state, RunState::Done);
    assert!(!rec.findings && rec.archived);
    let checkout = fx.codex_home.join("session-worktrees/run-1");
    assert!(!checkout.exists(), "quiet run left its checkout behind");
    let branch = Command::new("git")
        .args(["show-ref", "--verify", "--quiet", "refs/heads/automation/daily-check/run-1"])
        .current_dir(&fx.project)
        .status()
        .unwrap();
    assert_eq!(branch.code(), Some(1), "quiet run left its branch behind");
    assert!(rec.worktree.is_none() && rec.branch.is_none());

    let (changed, _, _) = go(&fx, &auto, Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: true }), false, None);
    assert!(changed.findings && !changed.archived);
    assert!(checkout.join("found.txt").is_file());
}

/// One worktree run under its own id, `minute` minutes after the first.
fn kept_run(fx: &Fixture, auto: &LoadedAutomation, minute: i64, touch: bool) -> ragon_automations::RunRecord {
    let (transport, _log) = spawn_stub(Stub::new(Turn::Complete { text: "look at this", touch }));
    let input = RunInput {
        store: &fx.store,
        automation: auto,
        run_id: format!("run-{minute:02}"),
        scheduled_at_ms: 1_799_999_000_000 + minute * 60_000,
        project: fx.project.clone(),
        machine: Some("node-a".to_owned()),
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let host = FakeHost { airgapped: false, desk_work: fx.desk_work, no_browser: false };
    run(&input, &host, |_cwd, _air, _browser| Ok(Client::new(transport)))
}

#[test]
fn kept_worktrees_are_capped_at_fifteen_without_losing_work() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let checkout = |n: i64| fx.codex_home.join(format!("session-worktrees/run-{n:02}"));
    let branch_exists = |n: i64| {
        Command::new("git")
            .args(["show-ref", "--verify", "--quiet", &format!("refs/heads/automation/daily-check/run-{n:02}")])
            .current_dir(&fx.project)
            .status()
            .unwrap()
            .success()
    };
    for n in 0..20 {
        // Runs 0 to 4 end up older than the newest fifteen: pinned, unsaved work, still running,
        // nothing to lose, and a commit that only its branch holds.
        let rec = kept_run(&fx, &auto, n, n == 1);
        assert_eq!(rec.state, RunState::Done, "{rec:?}");
        assert!(rec.findings && checkout(n).is_dir(), "{rec:?}");
        let mut rec = fx.store.load_run(&auto.id, &rec.run_id).unwrap();
        match n {
            2 => rec.state = RunState::Running,
            4 => {
                std::fs::write(checkout(n).join("committed.txt"), "kept").unwrap();
                git(&checkout(n), &["add", "committed.txt"]);
                git(&checkout(n), &["commit", "-q", "-m", "work of the run"]);
            }
            _ => {}
        }
        fx.store.save_run(&rec).unwrap();
        if n == 0 {
            // A run's own save never changes the pin (#6299), which a person sets.
            let path = fx.store.run_record_path(&rec.automation_id, &rec.run_id);
            let mut stored: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            stored["pinned"] = json!(true);
            std::fs::write(&path, stored.to_string()).unwrap();
            assert!(fx.store.load_run(&rec.automation_id, &rec.run_id).unwrap().pinned);
        }
    }

    assert!(!checkout(3).exists(), "a clean checkout beyond the newest fifteen is left behind");
    assert!(!checkout(4).exists());
    for n in [0, 1, 2].into_iter().chain(5..20) {
        assert!(checkout(n).is_dir(), "run {n} lost its checkout");
    }
    assert!(checkout(1).join("found.txt").is_file());
    for n in [3, 4] {
        git(&fx.project, &["show-ref", "--verify", "--quiet", &format!("refs/ragon/snapshots/run-{n:02}")]);
        let rec = fx.store.load_run(&auto.id, &format!("run-{n:02}")).unwrap();
        assert!(rec.worktree.is_none(), "{rec:?}");
        assert_eq!(rec.branch.is_some(), n == 4, "{rec:?}");
    }
    assert!(!branch_exists(3), "a branch with nothing of its own is left behind");
    assert!(branch_exists(4), "the run's commit lost its branch");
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
fn oversized_standalone_and_heartbeat_prompts_do_not_start() {
    let fx = fixture();
    let mut beat = automation(&fx, AutomationKind::Heartbeat, "p", RunMode::Local);
    beat.file.as_mut().unwrap().prompt = "h".repeat(4_000);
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
    let rec = run(&input, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, |_, _, _| Ok(Client::new(transport)));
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
                "config/read" => json!({"config": {"windows": {"sandbox": "elevated"}}}),
                "windowsSandbox/readiness" => json!({"status": "ready"}),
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
    let rec = run(&input, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, |_, _, _| Ok(Client::new(ChannelTransport { tx: to_server, rx: from_server })));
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
    let rec = run(&input, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, |_, _, _| {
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
fn a_machine_that_cannot_drive_a_browser_gets_no_unattended_browser() {
    // #2960: every call of a declared browser tool would fail there.
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Cron, "Read the status page.", RunMode::Local);
    set_bridge_browser(&fx, true);
    let host = FakeHost { airgapped: false, desk_work: false, no_browser: true };
    let (record, _, _) = go_with_host(&fx, &auto, Stub::new(Turn::BrowserEvents(Vec::new())), &host, None);
    assert_eq!(record.state, RunState::Done);
    assert_eq!(LAST_UNATTENDED_BROWSER.with(|value| value.get()), Some(false));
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
        // This run's app-server is its own, so another conversation on it is a helper of the run and
        // its refusals count. Another turn of the run's own conversation does not.
        if field == "threadId" {
            other["params"]["item"]["result"]["_meta"]["ragon/browserDenials"] =
                json!(["download on https://helper.example denied"]);
        }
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
    assert!(message.contains("- download on https://helper.example denied"), "{message}");
    assert_eq!(message.matches("\n- ").count(), 4, "{message}");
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
    run(&input, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, |cwd, _, unattended_browser| {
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
    run(&input, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, |cwd, _, _| {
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

#[test]
fn heartbeat_run_is_disabled_without_opt_in() {
    let fx = fixture();
    let heartbeat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    std::fs::remove_file(fx.codex_home.join("config.toml")).unwrap();

    let (record, _, connected) = go(&fx, &heartbeat, Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: false }), false, None);

    assert_eq!(record.state, RunState::Skipped);
    assert_eq!(record.skip_reason.as_deref(), Some("chat heartbeats are disabled"));
    assert!(!connected);
}

#[test]
fn heartbeat_resumes_bound_same_machine_thread_sends_envelope_and_tracks_no_findings() {
    let fx = fixture();
    git_project(&fx.project);
    let beat = automation(&fx, AutomationKind::Heartbeat, "Watch CI status.", RunMode::Worktree);

    let mut quiet_stub = Stub::new(Turn::Complete { text: "Checked CI.\nNO_FINDINGS", touch: false });
    quiet_stub.resume_cwd = Some(fx.project.clone());
    quiet_stub.thread_read = Ok(json!({
        "id": "thr-x",
        "cwd": fx.project.to_string_lossy(),
        "status": {"type": "idle"},
        "environments": [{"environmentId": "local", "cwd": fx.project.to_string_lossy(), "runtimeWorkspaceRoots": []}]
    }));
    let (rec, log, connected) = go(&fx, &beat, quiet_stub, false, None);
    assert!(connected);
    assert_eq!(rec.state, RunState::Done, "{rec:?}");
    assert_eq!(rec.thread_id.as_deref(), Some("thr-x"));
    assert!(!rec.findings && rec.archived, "NO_FINDINGS without edits stays quiet: {rec:?}");
    // Heartbeats never create a standalone automation worktree, even if sidecar says Worktree.
    assert!(rec.worktree.is_none() && rec.branch.is_none());
    assert!(!fx.codex_home.join("session-worktrees").exists());
    assert!(sent(&log, "thread/start").is_none());

    let resumed = sent(&log, "thread/resume").expect("thread/resume sent");
    assert_eq!(resumed["threadId"], "thr-x");
    assert_eq!(resumed["excludeTurns"], true);

    let turn = sent(&log, "turn/start").expect("turn/start sent");
    assert_eq!(turn["threadId"], "thr-x");
    assert_eq!(turn["turnTrigger"], "automation_heartbeat_scheduled");
    assert_eq!(turn["responsesapiClientMetadata"], json!({"ragon_class": "background"}));
    assert_eq!(turn["model"], "custom-model");
    assert_eq!(turn["effort"], "high");
    let expected_envelope = ragon_automations::format_heartbeat_envelope(
        "daily-check",
        "2027-01-15T08:00:00Z",
        "Watch CI status.",
    )
    .unwrap();
    assert_eq!(turn["input"][0]["text"], expected_envelope);
    let info = turn["additionalContext"]["automation_info"]["value"].as_str().unwrap();
    assert!(info.contains("daily-check") && info.contains("NO_FINDINGS"), "{info}");

    // If the turn edits the folder despite ending with NO_FINDINGS, findings is true.
    let mut edit_stub = Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: true });
    edit_stub.resume_cwd = Some(fx.project.clone());
    let (rec_edited, _, _) = go(&fx, &beat, edit_stub, false, None);
    assert_eq!(rec_edited.state, RunState::Done);
    assert!(rec_edited.findings && !rec_edited.archived, "edits override NO_FINDINGS: {rec_edited:?}");
    assert!(rec_edited.diff_stat.as_deref().is_some_and(|d| d.contains("untracked")));

    // Non-git folder edits also flip findings to true even with NO_FINDINGS.
    let fx_plain = fixture();
    let beat_plain = automation(&fx_plain, AutomationKind::Heartbeat, "Watch folder.", RunMode::Local);
    let mut plain_edit_stub = Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: true });
    plain_edit_stub.resume_cwd = Some(fx_plain.project.clone());
    let (rec_plain, _, _) = go(&fx_plain, &beat_plain, plain_edit_stub, false, None);
    assert_eq!(rec_plain.state, RunState::Done);
    assert!(rec_plain.findings && !rec_plain.archived);
}

/// What the runner sent, once the stub has read all of it.
fn everything_sent(log: &Log) -> Vec<Value> {
    for _ in 0..500 {
        if Arc::strong_count(log) == 1 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    log.lock().unwrap().clone()
}

#[test]
fn a_heartbeat_never_sends_an_approval_policy() {
    let granular = json!({"granular": {"sandbox_approval": true, "rules": false, "mcp_elicitations": true}});
    let quiet = Turn::Complete { text: "NO_FINDINGS", touch: false };
    for (own, shown, turn, state) in [
        (json!("on-request"), "on-request", quiet.clone(), RunState::Done),
        (granular, "granular", quiet.clone(), RunState::Done),
        (json!("never"), "never", quiet, RunState::Done),
        (json!("untrusted"), "untrusted", Turn::Fail, RunState::Failed),
        (json!("on-request"), "on-request", Turn::Close, RunState::Failed),
    ] {
        let fx = fixture();
        let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
        let mut stub = Stub::new(turn);
        stub.resume_approval = own;
        let (rec, log, _) = go(&fx, &beat, stub, false, None);
        assert_eq!(rec.state, state, "{rec:?}");
        assert!(rec.approval_policy.as_deref().is_some_and(|p| p.contains(shown)), "{rec:?}");
        let sent = everything_sent(&log);
        assert!(sent.iter().any(|m| m["method"] == "turn/start"));
        for message in &sent {
            assert!(!has_key(message, "approvalPolicy") && message["method"] != "thread/settings/update", "{message}");
        }
    }
}

#[test]
fn an_approval_asked_in_a_heartbeat_is_declined_at_once() {
    // Also where the requirements forbid `never`: nobody is there to answer either way.
    for requirements in [Value::Null, json!({"allowedApprovalPolicies": ["on-request"]})] {
        let fx = fixture();
        let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
        let mut stub = Stub::new(Turn::Approval);
        stub.resume_approval = json!("on-request");
        stub.requirements = requirements;
        let (rec, log, _) = go(&fx, &beat, stub, false, Some(ms(3000)));
        assert_eq!(rec.error.as_deref(), Some("time limit reached"), "it never waited for a person: {rec:?}");
        let sent = everything_sent(&log);
        let answer = sent.iter().find(|m| m["id"] == 900).expect("the request was answered");
        assert_eq!(answer["error"]["message"], "no one is available to answer");
    }
}

#[test]
fn what_a_heartbeats_helper_chats_ask_is_declined_too() {
    let activity = |kind: &str, helper: &str| json!({"type": "subAgentActivity", "kind": kind, "agentThreadId": helper});
    let tool = |tool: &str, helper: &str| json!({"type": "collabAgentToolCall", "tool": tool, "receiverThreadIds": [helper]});
    let (rec, log) = beat_with(Turn::BrowserEvents(vec![
        asks(931, "thr-helper"), // before the runner knows whose it is
        finished_item("thr-x", "turn1", activity("started", "thr-helper")),
        asks(932, "thr-helper"),
        finished_item("thr-helper", "turn7", tool("spawnAgent", "thr-second")),
        asks(933, "thr-second"),
        // Another chat, its helper, and helpers an earlier turn of this chat started: a person answers
        // those, also when the heartbeat writes to them or waits for them.
        asks(941, "thr-other"),
        finished_item("thr-other", "turn8", activity("started", "thr-theirs")),
        asks(942, "thr-theirs"),
        finished_item("thr-x", "turn1", activity("completed", "thr-earlier")),
        finished_item("thr-x", "turn1", activity("interacted", "thr-earlier")),
        finished_item("thr-x", "turn1", tool("sendInput", "thr-earlier")),
        finished_item("thr-x", "turn1", tool("resumeAgent", "thr-earlier")),
        finished_item("thr-x", "turn1", tool("wait", "thr-earlier")),
        asks(943, "thr-earlier"),
        finished_item("thr-x", "turn0", tool("spawnAgent", "thr-before")),
        asks(944, "thr-before"),
    ]), None);
    assert_eq!(rec.state, RunState::Done, "{rec:?}");
    assert_eq!(declined(&log), [931, 932, 933]);
}

/// One heartbeat in a chat that asks for approval.
fn beat_with(turn: Turn, limit: Option<Duration>) -> (ragon_automations::RunRecord, Log) {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut stub = Stub::new(turn);
    stub.resume_approval = json!("on-request");
    let (rec, log, _) = go(&fx, &beat, stub, false, limit);
    (rec, log)
}

#[test]
fn a_heartbeat_leaves_a_turn_alone_that_was_running_when_its_message_arrived() {
    let own = || user_message("thr-x", "turn1", "ragon-heartbeat:run-1");
    let work = finished_item("thr-x", "turn1", json!({"type": "agentMessage", "text": "Working on it."}));
    for already_there in [user_message("thr-x", "turn1", "composer-1"), work] {
        // What it asks and what its helper asks stay open, also when that came first.
        let (rec, log) = beat_with(Turn::Joined(vec![
            asks(951, "thr-x"),
            asks(952, "thr-helper"),
            already_there,
            finished_item("thr-x", "turn1", json!({"type": "subAgentActivity", "kind": "started", "agentThreadId": "thr-helper"})),
            own(),
            asks(953, "thr-x"),
        ]), Some(ms(600)));
        assert_eq!(rec.state, RunState::Skipped, "{rec:?}");
        assert!(rec.skip_reason.as_deref().unwrap().contains("joined the turn that was running"), "{rec:?}");
        assert_eq!((rec.turn_id, rec.error), (None, None), "the turn is not the heartbeat's");
        assert_eq!(declined(&log), [0; 0]);
        assert!(everything_sent(&log).iter().all(|m| m["method"] != "turn/interrupt"));
    }
}

#[test]
fn what_a_heartbeat_asks_before_its_message_shows_is_declined_after_it() {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut stub = Stub::new(Turn::Joined(vec![
        json!({"method": "item/started", "params": {"threadId": "thr-x", "turnId": "turn1", "item": {"type": "contextCompaction"}}}),
        asks(954, "thr-x"),
        user_message("thr-x", "turn1", "ragon-heartbeat:run-1"),
        user_message("thr-x", "turn1", "composer-2"), // somebody adds to the heartbeat's turn
        command_runs("thr-x"),
        asks(955, "thr-x"),
    ]));
    stub.resume_approval = json!("on-request");
    stub.initialize_delay = ms(750);
    let (rec, log, _) = go(&fx, &beat, stub, false, Some(ms(1600)));
    assert_eq!(rec.state, RunState::TimedOut, "{rec:?}");
    assert_eq!(rec.turn_id.as_deref(), Some("turn1"));
    assert_eq!(declined(&log), [954, 955]);
}

/// The web interface waits five seconds for the run to say whose turn it is, then claims it for the
/// person and hands the request to a tab. A run that comes to it later leaves the tab the only one.
#[test]
fn a_heartbeat_answers_nothing_in_a_turn_a_tab_was_given() {
    for (claimed, answered) in [("turn1", vec![]), ("turn0", vec![956, 957])] {
        let fx = fixture();
        let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
        let mut events = vec![
            asks(956, "thr-x"),
            user_message("thr-x", "turn1", "ragon-heartbeat:run-1"),
            command_runs("thr-x"),
        ];
        if claimed == "turn1" {
            events.push(asks(957, "thr-x"));
        }
        let mut stub = Stub::new(Turn::Joined(events));
        stub.resume_approval = json!("on-request");
        stub.person_claims = Some((fx.codex_home.clone(), claimed));
        let limit = if claimed == "turn0" {
            // Under load the app-server can deliver the second request late in the same turn.
            stub.event_after_reply = Some((956, ms(1000), asks(957, "thr-x")));
            ms(3000)
        } else {
            ms(600)
        };
        let (rec, log, _) = go(&fx, &beat, stub, false, Some(limit));
        assert_eq!(declined(&log), answered, "{rec:?}");
        let saved = fx.store.load_run("daily-check", "run-1").unwrap();
        assert!(saved.person_turns.keys().eq([claimed]), "the run's own saves keep the claim");
        assert_eq!(saved.turn_id, rec.turn_id);
        if claimed == "turn1" {
            assert_eq!((rec.state, rec.turn_id.as_deref()), (RunState::Skipped, None), "{rec:?}");
            assert!(rec.skip_reason.as_deref().unwrap().contains("answered by a person"), "{rec:?}");
            assert!(everything_sent(&log).iter().all(|m| m["method"] != "turn/interrupt"));
        } else {
            assert_eq!(rec.turn_id.as_deref(), Some("turn1"), "another turn of the chat");
        }
    }
}

#[test]
fn a_heartbeat_looks_at_the_chat_again_right_before_it_sends() {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut stub = Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: false });
    stub.busy_after_resume = true;
    let (rec, log, _) = go(&fx, &beat, stub, false, None);
    assert_eq!(rec.skip_reason.as_deref(), Some("the target thread is mid-turn"), "{rec:?}");
    assert!(everything_sent(&log).iter().all(|m| m["method"] != "turn/start"));
}

#[test]
fn what_other_chats_ask_never_crowds_out_a_heartbeats_helper() {
    let started = finished_item("thr-x", "turn1", json!({"type": "subAgentActivity", "kind": "started", "agentThreadId": "thr-helper"}));
    // Answered by the people they were for, or gone with their turn.
    let mut events = Vec::new();
    for id in 1000..1070 {
        events.push(asks(id, "thr-other"));
        events.push(if id % 2 == 0 {
            json!({"method": "serverRequest/resolved", "params": {"threadId": "thr-other", "requestId": id}})
        } else {
            json!({"method": "turn/completed", "params": {"threadId": "thr-other", "turn": {"id": "turn1", "status": "completed"}}})
        });
    }
    events.extend([asks(961, "thr-helper"), started.clone()]);
    let (rec, log) = beat_with(Turn::BrowserEvents(events), None);
    assert_eq!(rec.state, RunState::Done, "{rec:?}");
    assert_eq!(declined(&log), [961]);

    // All still open: the heartbeat ends as failed, and none of them is answered or forgotten silently.
    let mut events: Vec<Value> = (1000..1064).map(|id| asks(id, "thr-other")).collect();
    events.extend([asks(961, "thr-helper"), started]);
    let (rec, log) = beat_with(Turn::BrowserEvents(events), None);
    assert_eq!(rec.state, RunState::Failed, "{rec:?}");
    assert!(rec.error.as_deref().unwrap().contains("more than 64 requests"), "{rec:?}");
    assert_eq!(declined(&log), [0; 0]);
    let stop = everything_sent(&log).into_iter().find(|m| m["method"] == "turn/interrupt").expect("its own turn is stopped");
    assert_eq!(stop["params"], json!({"threadId": "thr-x", "turnId": "turn1"}));
}

/// A runner that is killed mid-turn: once it has read the answer to `turn/start` it reads and writes
/// nothing more, so nothing it would do while unwinding reaches the app-server either.
struct KilledRunner {
    server: ChannelTransport,
    turn_started: bool,
    kill_before_turn_reply: bool,
    dead: bool,
}

impl Transport for KilledRunner {
    fn send(&mut self, msg: &Value) -> std::io::Result<()> {
        if self.dead {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the runner is dead"));
        }
        if self.kill_before_turn_reply && msg["method"] == "turn/start" {
            self.dead = true;
            panic!("the runner is killed before turn/start replies");
        }
        self.server.send(msg)
    }

    fn recv(&mut self, timeout: Duration) -> Recv {
        if self.turn_started {
            self.dead = true;
            panic!("the runner is killed here");
        }
        let got = self.server.recv(timeout);
        if let Recv::Msg(msg) = &got
            && msg.pointer("/result/turn").is_some()
        {
            self.turn_started = true;
        }
        got
    }
}

#[test]
fn interrupted_start_keeps_checkout_discoverable() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "Check.", RunMode::Worktree);
    let (server, _) = spawn_stub(Stub::new(Turn::Close));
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
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(&input, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, |_, _, _| {
            Ok(Client::new(KilledRunner { server, turn_started: false, kill_before_turn_reply: true, dead: false }))
        })
    })).expect_err("the runner must reach turn/start");
    assert_eq!(died.downcast_ref::<&str>().copied(), Some("the runner is killed before turn/start replies"));

    let wt = fx.codex_home.join("session-worktrees").join("run-1");
    assert!(wt.join(".git").is_file(), "Git created a linked checkout");
    let branch = Command::new("git").args(["symbolic-ref", "--short", "HEAD"]).current_dir(&wt).output().unwrap();
    assert!(branch.status.success());
    assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "automation/daily-check/run-1");

    let saved = fx.store.load_run(&auto.id, "run-1").unwrap();
    assert_eq!(saved.state, RunState::Starting);
    assert_eq!(saved.worktree.as_deref(), wt.to_str(), "bug #5614: the interrupted checkout must be recorded");
    assert_eq!(saved.branch.as_deref(), Some("automation/daily-check/run-1"));
}

/// Bug #1343: a heartbeat writes no policy into the chat, so a killed one leaves nothing to put back.
#[test]
fn a_chat_left_at_never_by_a_killed_runner_gets_its_policy_back_at_the_next_start() {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut stub = Stub::new(Turn::Close);
    stub.resume_approval = json!("on-request");
    let (server, first) = spawn_stub(stub);
    let input = RunInput {
        store: &fx.store,
        automation: &beat,
        run_id: "run-0".to_owned(),
        scheduled_at_ms: 1_799_998_000_000,
        project: fx.project.clone(),
        machine: Some("node-a".to_owned()),
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(&input, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, |_, _, _| {
            Ok(Client::new(KilledRunner { server, turn_started: false, kill_before_turn_reply: false, dead: false }))
        })
    }));
    assert!(died.is_err(), "the first runner was meant to die mid-turn");

    let mut next = Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: false });
    next.resume_approval = json!("on-request");
    let (rec, second, _) = go(&fx, &beat, next, false, None);
    assert_eq!(rec.state, RunState::Done, "{rec:?}");
    for log in [&first, &second] {
        let sent = everything_sent(log);
        assert!(sent.iter().any(|m| m["method"] == "turn/start"));
        assert!(sent.iter().all(|m| !has_key(m, "approvalPolicy")), "the chat's own policy must stay: {sent:?}");
    }
}

#[test]
fn a_person_who_chooses_never_during_a_heartbeat_keeps_that_choice() {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut stub = Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: false });
    stub.resume_approval = json!("on-request");
    stub.policies_announced = vec!["never"];
    let (rec, log, _) = go(&fx, &beat, stub, false, None);
    assert_eq!(rec.state, RunState::Done, "{rec:?}");
    let sent = everything_sent(&log);
    assert!(sent.iter().all(|m| !has_key(m, "approvalPolicy")), "the person's own choice must stay: {sent:?}");
}

#[test]
fn a_heartbeat_whose_app_server_went_away_does_not_claim_the_chat_stopped_asking() {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut stub = Stub::new(Turn::Close);
    stub.resume_approval = json!("on-request");
    let (rec, _, _) = go(&fx, &beat, stub, false, None);
    assert_eq!(rec.state, RunState::Failed, "{rec:?}");
    let error = rec.error.unwrap_or_default();
    assert!(error.contains("app-server exited"), "{error}");
    assert!(
        !error.contains("this chat may no longer ask for approval"),
        "the chat has its own policy back, so the note must not say otherwise: {error}"
    );
}

#[test]
fn a_heartbeat_obeys_the_chats_own_air_gap_level() {
    let run_in = |chat: Option<&'static str>, folder: bool, mode: &'static str| {
        let fx = fixture();
        let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
        let mut stub = Stub::new(Turn::Complete { text: "NO_FINDINGS", touch: false });
        stub.default_mode = mode;
        AIRGAPPED_CHAT.with(|c| c.set(chat));
        let (rec, log, _) = go(&fx, &beat, stub, folder, None);
        AIRGAPPED_CHAT.with(|c| c.set(None));
        let told = LAST_AIRGAPPED.with(std::cell::Cell::get);
        (rec, sent(&log, "turn/start").is_some(), told)
    };
    let full = "danger-full-access";
    // The chat is at `on`, the folder and the machine at `off`.
    let (rec, started, told) = run_in(Some("thr-x"), false, full);
    assert_eq!(rec.state, RunState::Skipped, "{rec:?}");
    assert_eq!(rec.skip_reason.as_deref(), Some("full access is off at /airgapped on"));
    assert!(!started);
    assert_eq!(told, Some(true), "known before the app-server is reached");
    // A folder at `on` still counts in a chat that is not.
    let (rec, started, _) = run_in(None, true, full);
    assert_eq!((rec.state, started), (RunState::Skipped, false));
    // Another chat's level is not this one's, and a sandbox without a network runs at `on`.
    let (rec, started, _) = run_in(Some("thr-other"), false, full);
    assert_eq!((rec.state, started), (RunState::Done, true));
    let (rec, started, _) = run_in(Some("thr-x"), false, "workspace-write");
    assert_eq!((rec.state, started), (RunState::Done, true));
}

#[test]
fn heartbeat_skips_mid_turn_remote_session_archived_and_owner_mismatched_threads() {
    // 1. Mid-turn target thread is skipped without calling thread/resume or turn/start.
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut mid_stub = Stub::new(Turn::Complete { text: "should not run", touch: false });
    mid_stub.thread_read = Ok(json!({"id": "thr-x", "status": {"type": "active", "activeFlags": []}}));
    let (rec, log, _) = go(&fx, &beat, mid_stub, false, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert_eq!(rec.skip_reason.as_deref(), Some("the target thread is mid-turn"));
    assert!(sent(&log, "thread/resume").is_none());
    assert!(sent(&log, "turn/start").is_none());

    // 2. Remote-session thread (Phase 13) is refused.
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut remote_stub = Stub::new(Turn::Complete { text: "should not run", touch: false });
    remote_stub.thread_read = Ok(json!({
        "id": "thr-x",
        "status": {"type": "idle"},
        "environments": [{"environmentId": "remote-exec-node", "cwd": "/repo", "runtimeWorkspaceRoots": []}]
    }));
    let (rec, log, _) = go(&fx, &beat, remote_stub, false, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert!(rec.skip_reason.as_deref().unwrap().contains("remote-session"));
    assert!(sent(&log, "turn/start").is_none());

    // 3. Account/user owner mismatch (`served-account.json` vs thread owner or `account/read`).
    let fx = fixture();
    std::fs::create_dir_all(fx.codex_home.join("web")).unwrap();
    std::fs::write(
        fx.codex_home.join("web/served-account.json"),
        r#"{"user_id": "acct-alice"}"#,
    )
    .unwrap();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let mut wrong_owner_stub = Stub::new(Turn::Complete { text: "should not run", touch: false });
    wrong_owner_stub.thread_read = Ok(json!({
        "id": "thr-x",
        "status": {"type": "idle"},
        "owner": "acct-bob"
    }));
    let (rec, log, _) = go(&fx, &beat, wrong_owner_stub, false, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert!(rec.skip_reason.as_deref().unwrap().contains("owner mismatch"));
    assert!(sent(&log, "turn/start").is_none());

    let mut wrong_acct_stub = Stub::new(Turn::Complete { text: "should not run", touch: false });
    wrong_acct_stub.account = json!({"account": {"accountId": "acct-bob"}});
    let (rec, log, _) = go(&fx, &beat, wrong_acct_stub, false, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert!(rec.skip_reason.as_deref().unwrap().contains("owner mismatch"));
    assert!(sent(&log, "turn/start").is_none());

    // 4. Rollout path escaping `codex_home` (another user's home) is refused.
    let mut escaped_path_stub = Stub::new(Turn::Complete { text: "should not run", touch: false });
    escaped_path_stub.thread_read = Ok(json!({
        "id": "thr-x",
        "status": {"type": "idle"},
        "owner": "acct-alice",
        "path": "/tmp/other-user/.ragon/sessions/rollout-thr-x.jsonl"
    }));
    let (rec, log, _) = go(&fx, &beat, escaped_path_stub, false, None);
    assert_eq!(rec.state, RunState::Skipped);
    assert!(rec.skip_reason.as_deref().unwrap().contains("outside this user's home"));
    assert!(sent(&log, "turn/start").is_none());

    // 5. Automation sidecar `node` mismatch against `input.machine` is refused before connecting.
    let fx = fixture();
    let mut foreign_auto = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    foreign_auto.sidecar.node = Some("node-b".to_owned());
    let (rec, _, connected) = go(&fx, &foreign_auto, Stub::new(Turn::Fail), false, None);
    assert!(!connected);
    assert_eq!(rec.state, RunState::Skipped);
    assert!(rec.skip_reason.as_deref().unwrap().contains("owned by node-b"));

    // 6. Foreign sync-hub thread is refused before connecting.
    let fx = fixture();
    std::fs::create_dir_all(fx.codex_home.join("sync/hub/rollouts")).unwrap();
    std::fs::write(
        fx.codex_home.join("sync/hub/rollouts/r1.json"),
        r#"{"thread": "thr-x", "device": "laptop-other", "length": 42}"#,
    )
    .unwrap();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let (rec, _, connected) = go(&fx, &beat, Stub::new(Turn::Fail), false, None);
    assert!(!connected);
    assert_eq!(rec.state, RunState::Skipped);
    assert!(rec.skip_reason.as_deref().unwrap().contains("owned by another device"));

    // 7. Archived thread pauses the heartbeat (Q9) and skips without connecting.
    let fx = fixture();
    std::fs::create_dir_all(fx.codex_home.join("archived_sessions")).unwrap();
    std::fs::write(
        fx.codex_home.join("archived_sessions/rollout-2026-12-06T10-00-00-thr-x.jsonl"),
        "{}\n",
    )
    .unwrap();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
    let (rec, _, connected) = go(&fx, &beat, Stub::new(Turn::Fail), false, None);
    assert!(!connected);
    assert_eq!(rec.state, RunState::Skipped);
    assert_eq!(rec.skip_reason.as_deref(), Some("target thread is archived"));
    assert_eq!(
        fx.store.load("daily-check").unwrap().file.unwrap().status,
        AutomationStatus::Paused
    );
}

#[test]
fn in_run_automation_update_enforces_self_only_rule() {
    let fx = fixture();
    let other_file = AutomationFile::new(
        AutomationCreate {
            id: Some("other-auto".to_owned()),
            kind: AutomationKind::Cron,
            name: "Other".to_owned(),
            prompt: "Untouched.".to_owned(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=HOURLY".to_owned(),
            cwds: vec![fx.project.to_string_lossy().into_owned()],
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        1_700_000_000_000,
    )
    .unwrap();
    fx.store.create(&other_file, None).unwrap();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Self check.", RunMode::Local);

    let (to_server, from_client) = mpsc::channel::<Value>();
    let (to_client, from_server) = mpsc::channel::<Value>();
    let responses = Arc::new(Mutex::new(Vec::new()));
    let seen_responses = responses.clone();
    let proj = fx.project.clone();
    thread::spawn(move || {
        while let Ok(msg) = from_client.recv() {
            if msg.get("method").is_none()
                && let Some(id) = msg.get("id").and_then(Value::as_i64)
                && (910..=913).contains(&id)
            {
                seen_responses.lock().unwrap().push(msg);
                continue;
            }
            let (Some(m), Some(id)) = (msg.get("method").and_then(Value::as_str), msg.get("id")) else {
                continue;
            };
            match m {
                "initialize" => {
                    let _ = to_client.send(json!({"id": id, "result": {"userAgent": "stub"}}));
                }
                "windowsSandbox/readiness" => {
                    let _ = to_client.send(json!({"id": id, "result": {"status": "ready"}}));
                }
                "configRequirements/read" => {
                    let _ = to_client.send(json!({"id": id, "result": {"requirements": null}}));
                }
                "thread/read" => {
                    let _ = to_client.send(json!({"id": id, "result": {"thread": {"id": "thr-x", "cwd": proj, "status": {"type": "idle"}}}}));
                }
                "thread/resume" => {
                    let _ = to_client.send(json!({
                        "id": id,
                        "result": {
                            "thread": {"id": "thr-x", "cwd": proj, "status": {"type": "idle"}},
                            "cwd": proj,
                            "sandbox": {"type": "workspaceWrite", "networkAccess": false},
                            "approvalPolicy": "never"
                        }
                    }));
                }
                "config/read" => {
                    let _ = to_client.send(json!({"id": id, "result": {"config": {"sandbox_mode": "workspace-write", "windows": {"sandbox": "elevated"}}}}));
                }
                "turn/start" => {
                    let _ = to_client.send(json!({"id": id, "result": {"turn": {"id": "t1", "status": "inProgress"}}}));
                    let _ = to_client.send(user_message("thr-x", "t1", msg["params"]["clientUserMessageId"].as_str().unwrap()));
                    // 910: try updating another automation -> refused
                    let _ = to_client.send(json!({
                        "id": 910,
                        "method": "item/tool/call",
                        "params": {
                            "threadId": "thr-x",
                            "namespace": "codex_app",
                            "tool": "automation_update",
                            "arguments": {"mode": "update", "id": "other-auto", "prompt": "hijacked"}
                        }
                    }));
                    // 911: try creating another automation -> refused
                    let _ = to_client.send(json!({
                        "id": 911,
                        "method": "item/tool/call",
                        "params": {
                            "threadId": "thr-x",
                            "namespace": "codex_app",
                            "tool": "automation_update",
                            "arguments": {"mode": "create", "name": "spawned", "prompt": "x", "rrule": "FREQ=HOURLY"}
                        }
                    }));
                    // 912: try escalating permissions on own automation -> refused
                    let _ = to_client.send(json!({
                        "id": 912,
                        "method": "item/tool/call",
                        "params": {
                            "threadId": "thr-x",
                            "namespace": "codex_app",
                            "tool": "automation_update",
                            "arguments": {"mode": "update", "id": "daily-check", "sandbox": "danger-full-access"}
                        }
                    }));
                    // 913: update own automation's prompt -> allowed
                    let _ = to_client.send(json!({
                        "id": 913,
                        "method": "item/tool/call",
                        "params": {
                            "threadId": "thr-x",
                            "namespace": "codex_app",
                            "tool": "automation_update",
                            "arguments": {"mode": "update", "id": "daily-check", "prompt": "Updated self check."}
                        }
                    }));
                    let _ = to_client.send(json!({
                        "method": "item/completed",
                        "params": {"threadId": "thr-x", "item": {"type": "agentMessage", "text": "NO_FINDINGS"}}
                    }));
                    let _ = to_client.send(json!({
                        "method": "turn/completed",
                        "params": {"threadId": "thr-x", "turn": {"id": "t1", "status": "completed"}}
                    }));
                }
                _ => {}
            }
        }
    });

    let input = RunInput {
        store: &fx.store,
        automation: &beat,
        run_id: "run-self-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: Some("node-a".to_owned()),
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let rec = run(
        &input,
        &FakeHost { airgapped: false, desk_work: false, no_browser: false },
        |_, _, _| Ok(Client::new(ChannelTransport { tx: to_server, rx: from_server })),
    );
    assert_eq!(rec.state, RunState::Done);
    let replies = responses.lock().unwrap();
    assert_eq!(replies.len(), 4);
    assert_eq!(replies.iter().find(|m| m["id"] == 910).unwrap()["result"]["success"], false);
    assert_eq!(replies.iter().find(|m| m["id"] == 911).unwrap()["result"]["success"], false);
    assert_eq!(replies.iter().find(|m| m["id"] == 912).unwrap()["result"]["success"], false);
    assert_eq!(replies.iter().find(|m| m["id"] == 913).unwrap()["result"]["success"], true);
    assert_eq!(fx.store.load("other-auto").unwrap().file.unwrap().prompt, "Untouched.");
    assert_eq!(fx.store.load("daily-check").unwrap().file.unwrap().prompt, "Updated self check.");
}

/// Runs a scheduled automation on two projects whose run makes these `automation_update` calls.
/// Answers what each call got and the definition file before and after.
fn scheduled_run_updates(fx: &Fixture, calls: Vec<Value>) -> (Vec<bool>, String, String) {
    let second = fx._tmp.path().join("second");
    std::fs::create_dir_all(&second).unwrap();
    let mut auto = automation(fx, AutomationKind::Cron, "Check the build.", RunMode::Local);
    let patch = ragon_automations::AutomationPatch {
        cwds: Some([&fx.project, &second].map(|dir| dir.to_string_lossy().into_owned()).to_vec()),
        ..Default::default()
    };
    auto = fx.store.update(&auto.id, &patch, None, 1_700_000_000_000).unwrap();
    let toml = fx.codex_home.join("automations/daily-check/automation.toml");
    let before = std::fs::read_to_string(&toml).unwrap();
    let count = calls.len();
    let (rec, log, _) = go(fx, &auto, Stub::new(Turn::Updates(calls)), false, None);
    assert_eq!(rec.state, RunState::Done, "{rec:?}");
    let log = log.lock().unwrap();
    let answers = (920..920 + count)
        .map(|id| log.iter().find(|m| m["id"] == id && m.get("result").is_some()).unwrap()["result"]["success"] == true)
        .collect();
    (answers, before, std::fs::read_to_string(&toml).unwrap())
}

#[test]
fn a_scheduled_run_cannot_move_its_automation_to_another_folder() {
    let fx = fixture();
    let project = fx.project.to_string_lossy().into_owned();
    let outside = fx._tmp.path().join("outside");
    std::fs::create_dir_all(fx.project.join("sub")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let update = |cwds: Value| json!({"mode": "update", "id": "daily-check", "prompt": "Moved.", "cwds": cwds});
    let calls = vec![
        update(json!([outside])),
        update(json!([project, outside])),
        update(json!([format!("{project}/..")])),
        update(json!([format!("{project}/sub")])),
        update(json!(["/"])),
        update(json!([])),
        update(json!([""])),
        update(json!([7])),
        update(json!(outside)),
    ];
    let count = calls.len();
    let (answers, before, after) = scheduled_run_updates(&fx, calls);
    assert_eq!(answers, vec![false; count]);
    // Nothing of a refused call is kept, its prompt neither.
    assert_eq!(after, before);
}

#[test]
fn a_scheduled_run_still_changes_its_prompt_and_schedule_and_can_drop_a_folder() {
    let fx = fixture();
    let project = fx.project.to_string_lossy().into_owned();
    let second = fx._tmp.path().join("second").to_string_lossy().into_owned();
    let (answers, _, _) = scheduled_run_updates(
        &fx,
        vec![
            json!({"mode": "update", "id": "daily-check", "prompt": "Check the tests."}),
            json!({"mode": "update", "id": "daily-check", "rrule": "RRULE:FREQ=HOURLY", "cwds": null}),
            json!({"mode": "update", "id": "daily-check", "name": "Tests", "cwds": [project, second]}),
        ],
    );
    assert_eq!(answers, [true, true, true]);
    let file = fx.store.load("daily-check").unwrap().file.unwrap();
    assert_eq!((file.prompt.as_str(), file.name.as_str()), ("Check the tests.", "Tests"));
    assert!(file.rrule.contains("FREQ=HOURLY"), "{}", file.rrule);
    assert_eq!(file.cwds, [project, second.clone()]);

    let fx = fixture();
    let second = fx._tmp.path().join("second").to_string_lossy().into_owned();
    let project = fx.project.to_string_lossy().into_owned();
    let (answers, _, _) = scheduled_run_updates(
        &fx,
        vec![
            json!({"mode": "update", "id": "daily-check", "cwds": [second]}),
            // A dropped folder does not come back from inside a run.
            json!({"mode": "update", "id": "daily-check", "cwds": [project, second]}),
        ],
    );
    assert_eq!(answers, [true, false]);
    assert_eq!(fx.store.load("daily-check").unwrap().file.unwrap().cwds, [second]);
}

#[cfg(unix)]
#[test]
fn run_one_executes_heartbeat_with_empty_cwds_over_shared_unix_websocket() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use ragon_automations::RunRecord;

    let fx = fixture();
    // Stub `ragon` binary answering `airgapped --json` as `off` (no live model or real ragon invoked).
    let bin_dir = fx._tmp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let ragon_stub = bin_dir.join("ragon");
    std::fs::write(
        &ragon_stub,
        "#!/bin/sh\nif [ \"$1\" = \"airgapped\" ]; then echo '{\"level\":\"off\"}'; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&ragon_stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Heartbeat with empty `cwds = []` (as `automation_update` writes by default).
    let hb_file = AutomationFile::new(
        AutomationCreate {
            id: Some("chat-hb".to_owned()),
            kind: AutomationKind::Heartbeat,
            name: "Chat heartbeat".to_owned(),
            prompt: "Ping bound thread.".to_owned(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=MINUTELY;INTERVAL=5".to_owned(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: Some("thr-live-1".to_owned()),
            destination: Some("thread".to_owned()),
            extra: Default::default(),
        },
        1_700_000_000_000,
    )
    .unwrap();
    fx.store
        .create(&hb_file, Some(&Sidecar { node: Some("node-a".to_owned()), ..Sidecar::default() }))
        .unwrap();
    let starting = RunRecord::starting(
        "run-ws-1",
        "chat-hb",
        1_799_999_000_000,
        1_799_999_000_500,
        Some("node-a".to_owned()),
    );
    fx.store.save_run(&starting).unwrap();

    let sock_path = fx._tmp.path().join("shared-app-server.sock");
    let proj = fx.project.clone();
    let received_turns = Arc::new(Mutex::new(Vec::new()));
    let turns_bg = received_turns.clone();
    let listener = UnixListener::bind(&sock_path).unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
        }
        writer
            .write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            )
            .unwrap();
        writer.flush().unwrap();

        let send_ws = |writer: &mut std::os::unix::net::UnixStream, opcode: u8, data: &[u8]| {
            let mut head = vec![0x80 | opcode];
            if data.len() < 126 {
                head.push(data.len() as u8);
            } else {
                head.push(126);
                head.extend_from_slice(&(data.len() as u16).to_be_bytes());
            }
            writer.write_all(&head).unwrap();
            writer.write_all(data).unwrap();
            writer.flush().unwrap();
        };

        // Exercise server Ping -> client Pong handling too.
        send_ws(&mut writer, 0x9, b"ping");

        loop {
            let mut h = [0u8; 2];
            if reader.read_exact(&mut h).is_err() {
                break;
            }
            let opcode = h[0] & 0x0f;
            let masked = (h[1] & 0x80) != 0;
            let mut len = (h[1] & 0x7f) as usize;
            if len == 126 {
                let mut ext = [0u8; 2];
                reader.read_exact(&mut ext).unwrap();
                len = u16::from_be_bytes(ext) as usize;
            }
            let mut mask = [0u8; 4];
            if masked {
                reader.read_exact(&mut mask).unwrap();
            }
            let mut payload = vec![0u8; len];
            reader.read_exact(&mut payload).unwrap();
            if masked {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
            }
            if opcode == 0x8 {
                break;
            }
            if opcode != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let Some(method) = msg.get("method").and_then(Value::as_str) else { continue };
            let Some(id) = msg.get("id").cloned() else { continue };
            match method {
                "initialize" => {
                    send_ws(&mut writer, 0x1, json!({"id": id, "result": {"userAgent": "ws"}}).to_string().as_bytes());
                }
                "windowsSandbox/readiness" => {
                    send_ws(&mut writer, 0x1, json!({"id": id, "result": {"status": "ready"}}).to_string().as_bytes());
                }
                "configRequirements/read" => {
                    send_ws(&mut writer, 0x1, json!({"id": id, "result": {"requirements": null}}).to_string().as_bytes());
                }
                "thread/read" => {
                    send_ws(
                        &mut writer,
                        0x1,
                        json!({"id": id, "result": {"thread": {"id": "thr-live-1", "cwd": proj, "status": {"type": "idle"}}}})
                            .to_string()
                            .as_bytes(),
                    );
                }
                "thread/resume" => {
                    send_ws(
                        &mut writer,
                        0x1,
                        json!({
                            "id": id,
                            "result": {
                                "thread": {"id": "thr-live-1", "cwd": proj, "status": {"type": "idle"}},
                                "cwd": proj,
                                "sandbox": {"type": "workspaceWrite", "networkAccess": false},
                                "approvalPolicy": "never"
                            }
                        })
                        .to_string()
                        .as_bytes(),
                    );
                }
                "config/read" => {
                    send_ws(
                        &mut writer,
                        0x1,
                        json!({"id": id, "result": {"config": {"sandbox_mode": "workspace-write", "windows": {"sandbox": "elevated"}}}})
                            .to_string()
                            .as_bytes(),
                    );
                }
                "turn/start" => {
                    turns_bg.lock().unwrap().push(msg["params"].clone());
                    send_ws(
                        &mut writer,
                        0x1,
                        json!({"id": id, "result": {"turn": {"id": "t-ws-1", "status": "inProgress"}}})
                            .to_string()
                            .as_bytes(),
                    );
                    send_ws(
                        &mut writer,
                        0x1,
                        user_message("thr-live-1", "t-ws-1", msg["params"]["clientUserMessageId"].as_str().unwrap()).to_string().as_bytes(),
                    );
                    send_ws(
                        &mut writer,
                        0x1,
                        json!({"method": "item/completed", "params": {"threadId": "thr-live-1", "item": {"type": "agentMessage", "text": "Build broke in auth.rs."}}})
                            .to_string()
                            .as_bytes(),
                    );
                    send_ws(
                        &mut writer,
                        0x1,
                        json!({"method": "turn/completed", "params": {"threadId": "thr-live-1", "turn": {"id": "t-ws-1", "status": "completed"}}})
                            .to_string()
                            .as_bytes(),
                    );
                }
                _ => {}
            }
        }
    });

    let out = Command::new(env!("CARGO_BIN_EXE_ragon-automation-run-one"))
        .arg("run-ws-1")
        .env("CODEX_HOME", &fx.codex_home)
        .env("HOME", fx._tmp.path())
        .env("USERPROFILE", fx._tmp.path())
        .env("RAGON_BIN", &ragon_stub)
        .env("RAGON_APP_SERVER_SOCKET", &sock_path)
        .output()
        .unwrap();
    assert!(out.status.success(), "run-one failed: {out:?}");
    server.join().unwrap();

    let saved = fx.store.load_run("chat-hb", "run-ws-1").unwrap();
    assert_eq!(saved.state, RunState::Done);
    assert_eq!(saved.thread_id.as_deref(), Some("thr-live-1"));
    assert_eq!(saved.turn_id.as_deref(), Some("t-ws-1"));
    assert!(saved.findings && !saved.archived);
    assert_eq!(saved.final_message.as_deref(), Some("Build broke in auth.rs."));
    let turns = received_turns.lock().unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["turnTrigger"], "automation_heartbeat_scheduled");
    assert_eq!(turns[0]["clientUserMessageId"], "ragon-heartbeat:run-ws-1");
    assert!(turns[0]["input"][0]["text"].as_str().unwrap().contains("<heartbeat>"));
}

#[test]
fn in_run_heartbeat_ignores_foreign_thread_requests_and_refuses_cwds() {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Self check.", RunMode::Local);

    let (to_server, from_client) = mpsc::channel::<Value>();
    let (to_client, from_server) = mpsc::channel::<Value>();
    let responses = Arc::new(Mutex::new(Vec::new()));
    let seen_responses = responses.clone();
    let proj = fx.project.clone();
    let stub = thread::spawn(move || {
        while let Ok(msg) = from_client.recv() {
            if msg.get("method").is_none()
                && let Some(id) = msg.get("id").and_then(Value::as_i64)
                && (920..=925).contains(&id)
            {
                seen_responses.lock().unwrap().push(msg);
                continue;
            }
            let (Some(m), Some(id)) = (msg.get("method").and_then(Value::as_str), msg.get("id")) else {
                continue;
            };
            match m {
                "initialize" => {
                    let _ = to_client.send(json!({"id": id, "result": {"userAgent": "stub"}}));
                }
                "windowsSandbox/readiness" => {
                    let _ = to_client.send(json!({"id": id, "result": {"status": "ready"}}));
                }
                "configRequirements/read" => {
                    let _ = to_client.send(json!({"id": id, "result": {"requirements": null}}));
                }
                "thread/read" => {
                    let _ = to_client.send(json!({"id": id, "result": {"thread": {"id": "thr-x", "cwd": proj, "status": {"type": "idle"}}}}));
                }
                "thread/resume" => {
                    let _ = to_client.send(json!({
                        "id": id,
                        "result": {
                            "thread": {"id": "thr-x", "cwd": proj, "status": {"type": "idle"}},
                            "cwd": proj,
                            "sandbox": {"type": "workspaceWrite", "networkAccess": false},
                            "approvalPolicy": "never"
                        }
                    }));
                }
                "config/read" => {
                    let _ = to_client.send(json!({"id": id, "result": {"config": {"sandbox_mode": "workspace-write", "windows": {"sandbox": "elevated"}}}}));
                }
                "turn/start" => {
                    let _ = to_client.send(json!({"id": id, "result": {"turn": {"id": "t1", "status": "inProgress"}}}));
                    let _ = to_client.send(user_message("thr-x", "t1", msg["params"]["clientUserMessageId"].as_str().unwrap()));
                    // 920: another thread's dynamic tool call on the shared server -> never answered
                    let _ = to_client.send(json!({
                        "id": 920,
                        "method": "item/tool/call",
                        "params": {
                            "threadId": "thr-other",
                            "namespace": "codex_app",
                            "tool": "automation_update",
                            "arguments": {"mode": "update", "id": "daily-check", "prompt": "hijacked"}
                        }
                    }));
                    // 921: another thread's approval request -> neither answered nor denied
                    let _ = to_client.send(json!({
                        "id": 921,
                        "method": "item/commandExecution/requestApproval",
                        "params": {"threadId": "thr-other", "command": "ls"}
                    }));
                    // 924/925: broadcast requests naming no thread -> not ours, never answered
                    let _ = to_client.send(json!({
                        "id": 924,
                        "method": "account/chatgptAuthTokens/refresh",
                        "params": {"reason": "unauthorized", "previousAccountId": "acct"}
                    }));
                    let _ = to_client.send(json!({
                        "id": 925,
                        "method": "applyPatchApproval",
                        "params": {"conversationId": "thr-x", "callId": "c1", "fileChanges": {}}
                    }));
                    // 922: own thread asks to change cwds of the heartbeat -> refused
                    let _ = to_client.send(json!({
                        "id": 922,
                        "method": "item/tool/call",
                        "params": {
                            "threadId": "thr-x",
                            "namespace": "codex_app",
                            "tool": "automation_update",
                            "arguments": {"mode": "update", "id": "daily-check", "cwds": ["/tmp"]}
                        }
                    }));
                    // 923: own thread, own prompt -> allowed
                    let _ = to_client.send(json!({
                        "id": 923,
                        "method": "item/tool/call",
                        "params": {
                            "threadId": "thr-x",
                            "namespace": "codex_app",
                            "tool": "automation_update",
                            "arguments": {"mode": "update", "id": "daily-check", "prompt": "Updated self check."}
                        }
                    }));
                    let _ = to_client.send(json!({
                        "method": "item/completed",
                        "params": {"threadId": "thr-x", "item": {"type": "agentMessage", "text": "NO_FINDINGS"}}
                    }));
                    let _ = to_client.send(json!({
                        "method": "turn/completed",
                        "params": {"threadId": "thr-x", "turn": {"id": "t1", "status": "completed"}}
                    }));
                }
                _ => {}
            }
        }
    });

    let input = RunInput {
        store: &fx.store,
        automation: &beat,
        run_id: "run-scope-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: Some("node-a".to_owned()),
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let rec = run(
        &input,
        &FakeHost { airgapped: false, desk_work: false, no_browser: false },
        |_, _, _| Ok(Client::new(ChannelTransport { tx: to_server, rx: from_server })),
    );
    assert_eq!(rec.state, RunState::Done);
    // The client is dropped with `run`, which closes the channel and ends the stub.
    stub.join().unwrap();
    let replies = responses.lock().unwrap();
    assert!(replies.iter().all(|m| m["id"] != 920 && m["id"] != 921 && m["id"] != 924 && m["id"] != 925), "foreign requests answered: {replies:?}");
    assert_eq!(replies.iter().find(|m| m["id"] == 922).unwrap()["result"]["success"], false);
    assert_eq!(replies.iter().find(|m| m["id"] == 923).unwrap()["result"]["success"], true);
    let saved = fx.store.load("daily-check").unwrap().file.unwrap();
    assert_eq!(saved.prompt, "Updated self check.");
    assert_eq!(saved.cwds, vec![fx.project.to_string_lossy().into_owned()], "cwds changed");
}

#[test]
fn heartbeat_skips_when_the_connector_finds_no_live_app_server() {
    let fx = fixture();
    let beat = automation(&fx, AutomationKind::Heartbeat, "Self check.", RunMode::Local);
    let input = RunInput {
        store: &fx.store,
        automation: &beat,
        run_id: "run-nolive-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: Some("node-a".to_owned()),
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let rec = run(&input, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, |_, _, _| {
        Err::<Client<ChannelTransport>, _>("no live app-server".to_owned())
    });
    assert_eq!(rec.state, RunState::Skipped, "error: {:?}", rec.error);
    assert_eq!(rec.skip_reason.as_deref(), Some("no live app-server"));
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
fn system_host_desk_work_switch_reads_codex_home_config_toml() {
    use ragon_automations_runner::run::SystemHost;

    let fx = fixture();
    assert!(!SystemHost.desk_work_enabled(&fx.codex_home));
    let dreamference_cfg = fx.codex_home.join(".config/dreamference/config.toml");
    std::fs::create_dir_all(dreamference_cfg.parent().unwrap()).unwrap();
    std::fs::write(&dreamference_cfg, "[features]\ndesk_work = true\n").unwrap();
    assert!(!SystemHost.desk_work_enabled(&fx.codex_home));

    std::fs::write(
        fx.codex_home.join("config.toml"),
        "[features]\nchat_heartbeats = true\ndesk_work = true\n",
    )
    .unwrap();
    assert!(
        SystemHost.desk_work_enabled(&fx.codex_home),
        "expected SystemHost::desk_work_enabled to read <CODEX_HOME>/config.toml"
    );
}

#[test]
fn system_host_scheduled_desk_run_reads_codex_home_config_toml() {
    use ragon_automations_runner::run::SystemHost;
    use ragon_desk::undo::SnapshotStore;

    struct RealDeskSwitchHost;
    impl Host for RealDeskSwitchHost {
        fn airgapped_on(&self, _cwd: &Path) -> bool {
            false
        }
        fn airgapped_in_thread(&self, _thread: &str, _cwd: &Path) -> bool {
            false
        }
        fn desk_work_enabled(&self, codex_home: &Path) -> bool {
            SystemHost.desk_work_enabled(codex_home)
        }
        fn now_ms(&self) -> i64 {
            1_800_000_000_000
        }
    }

    let fx = fixture();
    std::fs::write(
        fx.codex_home.join("config.toml"),
        "[features]\nchat_heartbeats = true\ndesk_work = true\n",
    )
    .unwrap();
    std::fs::write(fx.project.join("notes.txt"), "mine").unwrap();
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Local);
    let (transport, _log) = spawn_stub(Stub::new(Turn::Complete { text: "report", touch: true }));
    let input = RunInput {
        store: &fx.store,
        automation: &auto,
        run_id: "run-codex-home".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: Some("node-a".to_owned()),
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let rec = run(&input, &RealDeskSwitchHost, |_cwd, _air, _browser| {
        Ok(Client::new(transport))
    });
    assert_eq!(rec.state, ragon_automations::RunState::Done);
    let snaps = SnapshotStore::open(&fx.codex_home, &fx.project)
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(snaps.len(), 1, "expected pre-run undo snapshot when <CODEX_HOME>/config.toml enables desk_work");
    assert_eq!(snaps[0].task_id, "run-codex-home");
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

#[cfg(unix)]
#[test]
fn run_one_heartbeat_without_a_reachable_socket_skips_and_never_spawns_an_app_server() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use ragon_automations::RunRecord;

    let fx = fixture();
    let bin_dir = fx._tmp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let marker = fx._tmp.path().join("spawned");
    let ragon_stub = bin_dir.join("ragon");
    std::fs::write(
        &ragon_stub,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"airgapped\" ]; then echo '{{\"level\":\"off\"}}'; exit 0; fi\ntouch {}\nexit 1\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ragon_stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    let hb_file = AutomationFile::new(
        AutomationCreate {
            id: Some("chat-hb".to_owned()),
            kind: AutomationKind::Heartbeat,
            name: "Chat heartbeat".to_owned(),
            prompt: "Ping bound thread.".to_owned(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=MINUTELY;INTERVAL=5".to_owned(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: Some("thr-live-1".to_owned()),
            destination: Some("thread".to_owned()),
            extra: Default::default(),
        },
        1_700_000_000_000,
    )
    .unwrap();
    fx.store
        .create(&hb_file, Some(&Sidecar { node: Some("node-a".to_owned()), ..Sidecar::default() }))
        .unwrap();
    let starting = RunRecord::starting(
        "run-nosock-1",
        "chat-hb",
        1_799_999_000_000,
        1_799_999_000_500,
        Some("node-a".to_owned()),
    );
    fx.store.save_run(&starting).unwrap();

    // One socket path that is absent, one that is stale (the file exists, nobody listens).
    let stale = fx._tmp.path().join("stale.sock");
    drop(UnixListener::bind(&stale).unwrap());
    for (n, sock) in [fx._tmp.path().join("absent.sock"), stale].into_iter().enumerate() {
        let run_id = if n == 0 { "run-nosock-1" } else { "run-nosock-2" };
        if n == 1 {
            fx.store
                .save_run(&RunRecord::starting(run_id, "chat-hb", 1_799_999_100_000, 1_799_999_100_500, Some("node-a".to_owned())))
                .unwrap();
        }
        let out = Command::new(env!("CARGO_BIN_EXE_ragon-automation-run-one"))
            .arg(run_id)
            .env("CODEX_HOME", &fx.codex_home)
            .env("HOME", fx._tmp.path())
            .env("USERPROFILE", fx._tmp.path())
            .env("RAGON_BIN", &ragon_stub)
            .env("RAGON_APP_SERVER_SOCKET", &sock)
            .output()
            .unwrap();
        assert!(out.status.success(), "run-one failed: {out:?}");
        let saved = fx.store.load_run("chat-hb", run_id).unwrap();
        assert_eq!(saved.state, RunState::Skipped, "error: {:?}", saved.error);
        assert_eq!(saved.skip_reason.as_deref(), Some("no live app-server"));
    }
    assert!(!marker.exists(), "a private app-server was spawned");
}

#[test]
fn macos_and_windows_scale_runner_test_time_limits() {
    assert!(scales_runner_limits("windows"));
    assert!(scales_runner_limits("macos"));
    assert!(!scales_runner_limits("linux"));
    let expected = if cfg!(any(windows, target_os = "macos")) { 2_000 } else { 400 };
    assert_eq!(ms(400), Duration::from_millis(expected));
}

fn with_best_of(fx: &Fixture, best_of: Option<u32>) -> LoadedAutomation {
    let auto = automation(fx, AutomationKind::Cron, "p", RunMode::Local);
    let sidecar = Sidecar { run_in: Some(RunMode::Local), best_of, ..Sidecar::default() };
    fx.store.save_sidecar(&auto.id, &sidecar).unwrap();
    fx.store.load(&auto.id).unwrap()
}

/// Runs `run_attempts` with one stub turn per attempt; returns the record and the connects made.
fn go_attempts(fx: &Fixture, auto: &LoadedAutomation, turns: Vec<Turn>, wait: Option<Duration>) -> (ragon_automations::RunRecord, usize) {
    go_attempts_with_host(fx, auto, turns, &FakeHost { airgapped: false, desk_work: false, no_browser: false }, wait)
}

fn go_attempts_with_host(fx: &Fixture, auto: &LoadedAutomation, turns: Vec<Turn>, host: &dyn Host, wait: Option<Duration>) -> (ragon_automations::RunRecord, usize) {
    let input = RunInput {
        store: &fx.store,
        automation: auto,
        run_id: "run-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: None,
        limits: Limits::new(None, None),
        deadline_override: wait,
    };
    let mut turns = turns.into_iter();
    let mut connects = 0;
    let rec = run_attempts(&input, host, |_, _, _| {
        connects += 1;
        let turn = turns.next().expect("more attempts than turns");
        Ok(Client::new(spawn_stub(Stub::new(turn)).0))
    });
    (rec, connects)
}

#[test]
fn another_kind_runs_one_attempt_unless_the_user_sets_more() {
    let fx = fixture();
    let auto = with_best_of(&fx, None);
    let (rec, connects) = go_attempts(&fx, &auto, vec![Turn::Fail], None);
    assert_eq!((rec.state, connects, rec.attempts), (RunState::Failed, 1, 0));
}

#[test]
fn a_failed_attempt_is_followed_by_the_next_until_one_succeeds() {
    let fx = fixture();
    let auto = with_best_of(&fx, Some(3));
    let turns = vec![Turn::Fail, Turn::Complete { text: "NO_FINDINGS", touch: false }, Turn::Fail];
    let (rec, connects) = go_attempts(&fx, &auto, turns, None);
    assert_eq!((rec.state, connects, rec.attempts), (RunState::Done, 2, 2));
    assert_eq!(fx.store.load_run(&auto.id, "run-1").unwrap().attempts, 2);
}

/// Observes the store when the owned transport is torn down.
struct ObserveClose {
    transport: ChannelTransport,
    store: AutomationStore,
    automation_id: String,
    states: Arc<Mutex<Vec<RunState>>>,
}

impl Transport for ObserveClose {
    fn send(&mut self, msg: &Value) -> std::io::Result<()> {
        self.transport.send(msg)
    }

    fn recv(&mut self, timeout: Duration) -> Recv {
        self.transport.recv(timeout)
    }
}

impl Drop for ObserveClose {
    fn drop(&mut self) {
        let state = self.store.load_run(&self.automation_id, "run-1").unwrap().state;
        let deletion = self.store.remove_to_trash(&self.automation_id, 1_800_000_000_001);
        assert!(matches!(deletion, Err(ragon_automations::AutomationError::Conflict(_))), "{deletion:?}");
        self.states.lock().unwrap().push(state);
    }
}

fn observed_attempts(fx: &Fixture, auto: &LoadedAutomation, stubs: Vec<Stub>) -> (RunState, Vec<RunState>) {
    let states = Arc::new(Mutex::new(Vec::new()));
    let input = RunInput {
        store: &fx.store,
        automation: auto,
        run_id: "run-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: fx.project.clone(),
        machine: None,
        limits: Limits::new(None, None),
        deadline_override: None,
    };
    let mut stubs = stubs.into_iter();
    let host = FakeHost { airgapped: false, desk_work: false, no_browser: false };
    let result = run_attempts(&input, &host, |_, _, _| {
        let stub = stubs.next().unwrap();
        Ok(Client::new(ObserveClose {
            transport: spawn_stub(stub).0,
            store: fx.store.clone(),
            automation_id: auto.id.clone(),
            states: states.clone(),
        }))
    });
    let observed = states.lock().unwrap().clone();
    assert_eq!(fx.store.load_run(&auto.id, "run-1").unwrap().state, result.state);
    (result.state, observed)
}

#[test]
fn setup_skip_closes_owned_transport_before_terminal_record() {
    let fx = fixture();
    let auto = with_best_of(&fx, None);
    let mut stub = Stub::new(Turn::Fail);
    stub.requirements = json!({"featureRequirements": {"in_app_local_automation": false}});
    assert_eq!(observed_attempts(&fx, &auto, vec![stub]), (RunState::Skipped, vec![RunState::Starting]));
    fx.store.remove_to_trash(&auto.id, 1_800_000_000_001).unwrap();
}

#[test]
fn finished_turn_closes_owned_transport_before_terminal_record() {
    let fx = fixture();
    let auto = with_best_of(&fx, None);
    let stub = Stub::new(Turn::Complete { text: "done", touch: false });
    assert_eq!(observed_attempts(&fx, &auto, vec![stub]), (RunState::Done, vec![RunState::Running]));
    fx.store.remove_to_trash(&auto.id, 1_800_000_000_001).unwrap();
}

#[test]
fn failed_attempt_keeps_record_active_until_next_attempt() {
    struct ObserveStart<'a> {
        fixture: &'a Fixture,
        id: &'a str,
        states: Mutex<Vec<RunState>>,
    }

    impl Host for ObserveStart<'_> {
        fn airgapped_on(&self, _: &Path) -> bool { false }
        fn airgapped_in_thread(&self, _: &str, _: &Path) -> bool { false }
        fn desk_work_enabled(&self, _: &Path) -> bool { false }
        fn now_ms(&self) -> i64 {
            if let Ok(record) = self.fixture.store.load_run(self.id, "run-1") {
                self.states.lock().unwrap().push(record.state);
            }
            1_800_000_000_000
        }
    }

    let fx = fixture();
    let auto = with_best_of(&fx, Some(2));
    let host = ObserveStart { fixture: &fx, id: &auto.id, states: Mutex::new(Vec::new()) };
    let turns = vec![Turn::Fail, Turn::Complete { text: "done", touch: false }];
    let (rec, connects) = go_attempts_with_host(&fx, &auto, turns, &host, None);
    assert_eq!((rec.state, connects), (RunState::Done, 2));
    let observed = host.states.into_inner().unwrap();
    assert!(observed.contains(&RunState::Running), "{observed:?}");
    assert!(!observed.contains(&RunState::Failed), "{observed:?}");
}

/// A disk that takes no result at the end of the first attempt and is well again at the next one.
struct FullForOneResult {
    block: BlockRecord,
    asked: std::sync::atomic::AtomicBool,
}

impl Host for FullForOneResult {
    fn airgapped_on(&self, cwd: &Path) -> bool {
        !self.asked.load(std::sync::atomic::Ordering::SeqCst) && self.block.airgapped_on(cwd)
    }
    fn airgapped_in_thread(&self, _thread: &str, _cwd: &Path) -> bool { false }
    fn desk_work_enabled(&self, _codex_home: &Path) -> bool { false }
    fn now_ms(&self) -> i64 {
        // The time of the result is asked first, then that of the next attempt.
        if self.block.0.is_dir() && self.asked.swap(true, std::sync::atomic::Ordering::SeqCst) {
            std::fs::remove_dir(&self.block.0).unwrap();
        }
        1_800_000_000_000
    }
}

/// The turn did its work; only its record is lost. Doing it again would do it twice.
#[test]
fn a_finished_turn_whose_result_cannot_be_saved_is_not_run_again() {
    let fx = fixture();
    let auto = with_best_of(&fx, Some(3));
    let host = FullForOneResult { block: BlockRecord(fx.store.run_record_path(&auto.id, "run-1")), asked: false.into() };
    let turns = vec![Turn::Complete { text: "done", touch: false }, Turn::Complete { text: "again", touch: false }];
    let (rec, connects) = go_attempts_with_host(&fx, &auto, turns, &host, None);
    assert_eq!((rec.state, connects), (RunState::Failed, 1), "{:?}", rec.error);
}

#[test]
fn a_failed_attempt_keeps_its_checkout_and_a_quiet_retry_releases_its_own() {
    let fx = fixture();
    git_project(&fx.project);
    let auto = automation(&fx, AutomationKind::Cron, "p", RunMode::Worktree);
    let sidecar = Sidecar { run_in: Some(RunMode::Worktree), best_of: Some(2), ..Sidecar::default() };
    fx.store.save_sidecar(&auto.id, &sidecar).unwrap();
    let auto = fx.store.load(&auto.id).unwrap();
    let turns = vec![Turn::Fail, Turn::Complete { text: "NO_FINDINGS", touch: false }];
    let (rec, connects) = go_attempts(&fx, &auto, turns, None);
    assert_eq!((rec.state, connects, rec.attempts), (RunState::Done, 2, 2));
    let first = fx.codex_home.join("session-worktrees").join("run-1");
    let second = fx.codex_home.join("session-worktrees").join("run-1-a2");
    assert!(first.exists(), "the failed attempt's worktree is kept");
    assert!(!second.exists(), "the quiet retry releases its own worktree");
    git(&fx.project, &["show-ref", "--verify", "--quiet", "refs/ragon/snapshots/run-1-a2"]);
    assert_eq!(rec.earlier_attempts.len(), 1);
    assert_eq!(rec.earlier_attempts[0].attempt, 1);
    assert_eq!(rec.earlier_attempts[0].worktree.as_deref(), Some(first.to_string_lossy().as_ref()));
    assert_eq!(rec.earlier_attempts[0].branch.as_deref(), Some(format!("automation/{}/run-1", auto.id).as_str()));
    assert!(rec.worktree.is_none() && rec.branch.is_none());
    let saved = fx.store.load_run(&auto.id, "run-1").unwrap();
    assert_eq!(saved.earlier_attempts, rec.earlier_attempts);
}

#[test]
fn attempts_stop_at_the_set_number() {
    let fx = fixture();
    let auto = with_best_of(&fx, Some(2));
    let (rec, connects) = go_attempts(&fx, &auto, vec![Turn::Fail, Turn::Fail, Turn::Fail], None);
    assert_eq!((rec.state, connects, rec.attempts), (RunState::Failed, 2, 2));
}

#[test]
fn no_attempt_starts_after_the_time_limit() {
    let fx = fixture();
    let auto = with_best_of(&fx, Some(3));
    let (rec, connects) = go_attempts(&fx, &auto, vec![Turn::Fail], Some(Duration::ZERO));
    assert_eq!((rec.state, connects), (RunState::TimedOut, 1));
}

/// A home that holds the plain sign-in of `acct-alice` at `primary-one` and the record that binds it.
fn signed_in_home(home: &Path) {
    let binding = json!({
        "primary_id": "primary-one", "primary_name": "one", "authority_sha256": "ab".repeat(32), "kind": "account",
    });
    // Claims: sub acct-alice, org primary-one.
    let id = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJhY2N0LWFsaWNlIiwiaHR0cHM6Ly9yYWdvbi5kZXYvYXV0aCI6eyJvcmciOiJwcmltYXJ5LW9uZSJ9fQ.sig";
    let entry = json!({"tokens": {"id_token": id, "access_token": "fixture", "refresh_token": "fixture", "account_id": "acct-alice"}});
    std::fs::write(home.join("primary.json"), binding.to_string()).unwrap();
    std::fs::write(home.join("auth.json"), entry.to_string()).unwrap();
}

/// The homes in which nobody is signed in: an older file, no record, a record of another primary, a key's record.
fn signed_out_homes() -> [(&'static str, fn(&Path)); 4] {
    fn edit(file: PathBuf, change: impl FnOnce(&mut Value)) {
        let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        change(&mut doc);
        std::fs::write(file, doc.to_string()).unwrap();
    }
    [
        ("an older file", |home| edit(home.join("auth.json"), |doc| {
            *doc = json!({"version": 2, "active": "primary-one", "entries": {"primary-one": doc.clone()}});
        })),
        ("no record", |home| std::fs::remove_file(home.join("primary.json")).unwrap()),
        ("another primary's record", |home| edit(home.join("primary.json"), |doc| doc["primary_id"] = json!("primary-two"))),
        ("a key's record", |home| edit(home.join("primary.json"), |doc| {
            doc["kind"] = json!("key");
            doc["key_mark"] = json!("00");
        })),
    ]
}

#[test]
fn a_heartbeat_belongs_to_the_account_of_the_bound_sign_in() {
    let run_as_bob = |fx: &Fixture| {
        let beat = automation(fx, AutomationKind::Heartbeat, "Check.", RunMode::Local);
        let mut stub = Stub::new(Turn::Complete { text: "done", touch: false });
        stub.account = json!({"account": {"accountId": "acct-bob"}});
        go(fx, &beat, stub, false, None).0.skip_reason.unwrap_or_default().contains("owner mismatch")
    };
    let fx = fixture();
    signed_in_home(&fx.codex_home);
    assert!(run_as_bob(&fx), "the signed-in account owns the heartbeat");
    for (case, change) in signed_out_homes() {
        let fx = fixture();
        signed_in_home(&fx.codex_home);
        change(&fx.codex_home);
        assert!(!run_as_bob(&fx), "{case} names no account");
    }
}

#[test]
fn a_heartbeats_time_limit_ends_the_command_of_its_turn_only() {
    let fx = fixture();
    let auto = automation(&fx, AutomationKind::Heartbeat, "p", RunMode::Local);
    let (rec, log, _) = go(&fx, &auto, Stub::new(Turn::Stuck), false, Some(ms(600)));
    assert_eq!(rec.state, RunState::TimedOut, "{rec:?}");
    let ended: Vec<Value> = everything_sent(&log)
        .into_iter()
        .filter(|m| m["method"] == "thread/backgroundTerminals/terminate")
        .map(|m| m["params"]["processId"].clone())
        .collect();
    assert_eq!(ended, [json!("7")]);
}
