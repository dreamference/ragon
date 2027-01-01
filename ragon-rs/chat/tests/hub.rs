//! The conversation model against a scripted agent: no `ragon web`, no messenger.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::CONNECTED;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

type Script = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;

#[derive(Clone, Default)]
struct Log {
    requests: Arc<Mutex<Vec<(String, Value)>>>,
    requested: Arc<tokio::sync::Notify>,
    responses: Arc<Mutex<Vec<(Value, Value)>>>,
    /// The threads `ragon web` says are at `/airgapped on`; "unreadable" makes every answer fail.
    sealed: Arc<Mutex<Vec<String>>>,
}

impl Log {
    fn methods(&self) -> Vec<String> {
        self.requests.lock().unwrap().iter().filter(|(m, _)| m != "web" && m != "webRequest").map(|(m, _)| m.clone()).collect()
    }
    fn params(&self, method: &str) -> Vec<Value> {
        self.requests.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
    }

    async fn wait_for(&self, method: &str, count: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let requested = self.requested.notified();
                tokio::pin!(requested);
                requested.as_mut().enable();
                if self.params(method).len() >= count {
                    return;
                }
                requested.await;
            }
        }).await.unwrap_or_else(|_| panic!("missing {method} request {count}: {:?}", self.methods()));
    }
}

fn default_script() -> Script {
    let threads = Arc::new(Mutex::new(0u32));
    Arc::new(move |method, _params| match method {
        "thread/start" => {
            let mut n = threads.lock().unwrap();
            *n += 1;
            Ok(json!({ "thread": { "id": format!("th{n}") } }))
        }
        "turn/start" => Ok(json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } })),
        _ => Ok(json!({})),
    })
}

struct Rig {
    log: Log,
    inbound: mpsc::UnboundedSender<Inbound>,
    events: mpsc::UnboundedSender<Value>,
    telegram: mpsc::UnboundedReceiver<Outbound>,
    matrix: mpsc::UnboundedReceiver<Outbound>,
    discord: mpsc::UnboundedReceiver<Outbound>,
    kakao: mpsc::UnboundedReceiver<Outbound>,
    dir: std::path::PathBuf,
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-chat-hub-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn rig(tag: &str, script: Script, airgapped: bool, tweak: impl FnOnce(&mut HubConfig)) -> Rig {
    rig_with(tag, script, Box::new(move || airgapped), tweak)
}

fn rig_with(tag: &str, script: Script, airgap: Box<dyn Fn() -> bool + Send>, tweak: impl FnOnce(&mut HubConfig)) -> Rig {
    rig_built(tag, script, airgap, tweak, |hub| hub)
}

fn rig_built(tag: &str, script: Script, airgap: Box<dyn Fn() -> bool + Send>, tweak: impl FnOnce(&mut HubConfig), build: impl FnOnce(Hub) -> Hub) -> Rig {
    let dir = scratch(tag);
    let (agent, mut commands) = AgentHandle::channel();
    let log = Log::default();
    let agent_log = log.clone();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    agent_log.requests.lock().unwrap().push((method.clone(), params.clone()));
                    agent_log.requested.notify_waiters();
                    let _ = reply.send(script(&method, &params));
                }
                AgentCommand::Respond { id, result, sent } => {
                    agent_log.responses.lock().unwrap().push((id, result));
                    if let Some(sent) = sent { let _ = sent.send(true); }
                }
                // `ragon web`'s upload: a name with "text" in it has text on it; one with "vision"
                // goes to a model that takes images; "lost" never arrives.
                // `ragon web`'s Night Shift routes: one repository, a queue of one, one report after "".
                AgentCommand::Web { path, body, reply } => {
                    agent_log.requests.lock().unwrap().push(("web".to_string(), json!({ "path": path, "body": body })));
                    // One thread's air gap: `on` for a sealed one, named in the answer as `ragon web` does.
                    if let Some(thread) = path.strip_prefix("/api/airgapped?thread=") {
                        let sealed = agent_log.sealed.lock().unwrap().clone();
                        let answer = if sealed.iter().any(|s| s == "unreadable") {
                            Err("ragon web is not answering".to_string())
                        } else {
                            let level = if sealed.iter().any(|s| s == thread) { "on" } else { "off" };
                            Ok(json!({ "level": level, "thread": thread }))
                        };
                        let _ = reply.send(answer);
                        continue;
                    }
                    if let Some(answer) = repo_web(&path, body.as_ref()) {
                        let _ = reply.send(answer);
                        continue;
                    }
                    let answer = if path == "/api/night/repos" {
                        json!({ "repos": [{ "path": "/w/app", "name": "app" }] })
                    } else if path == "/api/night/add" {
                        json!({ "queued": true, "lines": ["Queued 20151021-1300-abc on branch night/20151021-1300-abc, from 0123456789.", "Runs tonight 01:00-07:00."] })
                    } else if path == "/api/night/status" {
                        json!({ "tasks": [{ "id": "20151021-1300-abc", "status": "queued", "repo": "app", "task": "Fix the parser" }] })
                    } else if path.starts_with("/api/night/reports") {
                        if path.ends_with("after=") {
                            json!({ "reports": [], "latest": "2015-10-20.md" })
                        } else if path.ends_with("after=2015-10-21.md") {
                            json!({ "reports": [], "latest": "2015-10-21.md" })
                        } else {
                            json!({ "reports": [{ "name": "2015-10-21.md", "text": "## app\n- 20151021-1300-abc: done" }], "latest": "2015-10-21.md" })
                        }
                    } else if path.starts_with("/api/sync/notices") {
                        // Sync's notices: the first look sees the newest is 4, then one more comes.
                        if path.ends_with("after=0") {
                            json!({ "notices": [{ "seq": 4, "text": "Turn finished: Old" }], "latest": 4 })
                        } else if path.ends_with("after=4") {
                            json!({ "notices": [{ "seq": 5, "thread": "t", "device": "lap", "kind": "approval", "text": "Approval needed: Fix the login" }], "latest": 5 })
                        } else if path.ends_with("after=10") {
                            json!({ "notices": [{ "seq": 11, "thread": "task_1", "device": "sec-1", "kind": "cloud_task", "text": "Cloud task done: acme (task_1) · open" }], "latest": 11 })
                        } else if path.ends_with("after=11") {
                            json!({ "notices": [], "latest": 11 })
                        } else {
                            json!({ "notices": [], "latest": 5 })
                        }
                    } else if path == "/api/telegram/pending-pairs" {
                        json!({ "pending": [{ "id": "pair-req-1", "code": "482 913", "user": 7, "created_at": 100 }] })
                    } else if path == "/api/telegram/pending-pairs/approve" || path == "/api/telegram/pending-pairs/decline" {
                        json!({ "ok": true })
                    } else if path == "/api/automations" {
                        json!({
                            "automations": [{
                                "id": "daily",
                                "valid": true,
                                "foreign": false,
                                "owner": "node-a",
                                "file": {
                                    "name": "Daily check",
                                    "status": "ACTIVE",
                                    "rrule": "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
                                    "cwds": ["/w/app"],
                                    "prompt": "Check."
                                },
                                "sidecar": { "notify": "findings" }
                            }]
                        })
                    } else if path == "/api/automations/daily/run" {
                        json!({ "accepted": true, "run_id": "run-42" })
                    } else {
                        json!({})
                    };
                    let _ = reply.send(Ok(answer));
                }
                AgentCommand::WebRequest { method, path, body, reply } => {
                    agent_log.requests.lock().unwrap().push(("web_request".to_string(), json!({ "method": method, "path": path, "body": body })));
                    let answer = match (method.as_str(), path.as_str()) {
                        ("GET", "/api/automations") => Ok(json!({ "machine": "node-1", "automations": [{ "id": "daily-check", "name": "Daily Check" }] })),
                        ("POST", "/api/automations") => Ok(json!({ "automation": { "id": "daily-check", "file": body } })),
                        ("PATCH", p) if p.starts_with("/api/automations/") => Ok(json!({ "automation": { "id": &p["/api/automations/".len()..], "patch": body } })),
                        ("DELETE", "/api/automations/locked-check") => Err("the automations file is read-only".to_string()),
                        ("DELETE", p) if p.starts_with("/api/automations/") => Ok(json!({ "deleted": &p["/api/automations/".len()..] })),
                        _ => Err(format!("unexpected {method} {path}")),
                    };
                    let _ = reply.send(answer);
                }
                // The agent's files: a thread "th-files" made report.md (and a huge one); bytes on request.
                AgentCommand::MadeFiles { thread, since_ms: _, reply } => {
                    agent_log.requests.lock().unwrap().push(("madeFiles".to_string(), json!({ "thread": thread })));
                    let files = if thread == "th1" {
                        vec![
                            ragon_web_server::ask_client::MadeFile { name: "report.md".to_string(), bytes: 2048 },
                            ragon_web_server::ask_client::MadeFile { name: "huge.bin".to_string(), bytes: 900 * 1024 * 1024 },
                            ragon_web_server::ask_client::MadeFile { name: "scratch.py".to_string(), bytes: 10 },
                        ]
                    } else {
                        vec![]
                    };
                    let _ = reply.send(Ok(files));
                }
                AgentCommand::MadeFile { thread, name, reply } => {
                    agent_log.requests.lock().unwrap().push(("madeFile".to_string(), json!({ "thread": thread, "name": name })));
                    let _ = reply.send(Ok(format!("BYTES:{name}").into_bytes()));
                }
                // `ragon web`'s speech-to-text: bytes "silence" are refused, anything else heard as is.
                AgentCommand::Transcribe { media, bytes, reply } => {
                    agent_log.requests.lock().unwrap().push(("transcribe".to_string(), json!({ "media": media })));
                    let heard = String::from_utf8_lossy(&bytes).into_owned();
                    let _ = reply.send(if heard == "silence" { Err("Speech-to-text is not running on this machine".to_string()) } else { Ok(heard) });
                }
                AgentCommand::Upload { thread, name, image, bytes: _, reply } => {
                    agent_log.requests.lock().unwrap().push(("upload".to_string(), json!({ "thread": thread, "name": name, "image": image })));
                    let saved = if name.starts_with("lost") {
                        Err("refused".to_string())
                    } else {
                        Ok(ragon_web_server::ask_client::Saved {
                            path: format!("/ask/{thread}/{name}"),
                            text: name.contains("text").then(|| "Quiet 24 dB, HEPA 13".to_string()),
                            vision: name.contains("vision"),
                        })
                    };
                    let _ = reply.send(saved);
                }
            }
        }
    });
    let mut config = HubConfig::new(dir.clone());
    config.draft_interval = Duration::from_millis(10);
    tweak(&mut config);
    let mut hub = build(Hub::new(config, agent, airgap));
    let (tg_tx, telegram) = mpsc::unbounded_channel();
    let (mx_tx, matrix) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tg_tx);
    hub.add_adapter("matrix", mx_tx);
    let (dc_tx, discord) = mpsc::unbounded_channel();
    hub.add_adapter("discord", dc_tx);
    let (kk_tx, kakao) = mpsc::unbounded_channel();
    hub.add_adapter("kakao", kk_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    Rig { log, inbound, events, telegram, matrix, discord, kakao, dir }
}

const CHAT: &str = "telegram:7";

/// `ragon web`'s repository routes for `/push` and `/merge`: Telegram chat 70 works in checkout
/// `co-1` of org/widget (its notices go elsewhere), chat 71 in `co-moved` (the branch moves
/// before the push), chat 72 in `co-2` (its own notices reach it). Other chats have none.
fn repo_web(path: &str, body: Option<&Value>) -> Option<Result<Value, String>> {
    let checkout = |thread: &str, notified: bool| {
        json!({ "repo": "org/widget", "topic_repo_names": [], "checkout": {
            "thread": thread, "repo": "org/widget", "branch": format!("phone/{thread}"), "base": "main", "notified": notified } })
    };
    if path.starts_with("/api/repos/current?bridge=discord&chat=90") {
        return Some(Ok(checkout("co-1", false)));
    }
    if path.starts_with("/api/repos/current?bridge=telegram&chat=70") {
        return Some(Ok(checkout("co-1", false)));
    }
    if path.starts_with("/api/repos/current?bridge=telegram&chat=71") {
        return Some(Ok(checkout("co-moved", false)));
    }
    if path.starts_with("/api/repos/current?bridge=telegram&chat=72") {
        return Some(Ok(checkout("co-2", true)));
    }
    if path.starts_with("/api/repos/state?thread=co-") {
        return Some(Ok(json!({ "confirm": "0123456789abcdef0123456789abcdef", "unpushed": 2, "ahead": 3, "head": "f".repeat(40) })));
    }
    let thread = body.and_then(|b| b.get("thread")).and_then(Value::as_str).unwrap_or_default();
    match path {
        "/api/repos/push" if thread == "co-moved" => {
            Some(Err("the branch moved since you confirmed; confirm again".to_string()))
        }
        "/api/repos/push" => Some(Ok(json!({ "pushed": 2, "branch": format!("phone/{thread}") }))),
        "/api/repos/merge" => Some(Ok(json!({ "merged": true, "branch": format!("phone/{thread}"), "into": "main" }))),
        _ => None,
    }
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Outbound {
    tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("no output in time").expect("channel closed")
}

/// The next output that is not a draft.
async fn next_settled(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Outbound {
    loop {
        let out = next(rx).await;
        if !matches!(out, Outbound::Draft { .. }) {
            return out;
        }
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(80)).await;
}

fn text(chat: &str, text: &str) -> Inbound {
    Inbound::Text { chat: chat.to_string(), text: text.to_string() }
}

fn event(method: &str, params: Value) -> Value {
    json!({ "method": method, "params": params })
}

#[tokio::test]
async fn a_first_message_starts_an_ask_thread_and_streams_the_answer() {
    let mut rig = rig("first", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "What is the weather in Paris today?")).unwrap();
    assert_eq!(next(&mut rig.telegram).await, Outbound::Draft { chat: CHAT.into(), text: String::new() });
    settle().await;
    assert_eq!(rig.log.methods(), vec!["thread/start", "thread/name/set", "turn/start"]);
    assert_eq!(rig.log.params("thread/start")[0], json!({ "prompt": "chat", "windowTools": ["automation_update"] }));
    assert_eq!(rig.log.params("thread/name/set")[0]["name"], "What is the weather in Paris today?");
    assert_eq!(rig.log.params("turn/start")[0]["input"][0]["text"], "What is the weather in Paris today?");

    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "Searching" }))).unwrap();
    let draft = loop {
        if let Outbound::Draft { text, .. } = next(&mut rig.telegram).await
            && !text.is_empty()
        {
            break text;
        }
    };
    assert_eq!(draft, "Searching");
    rig.events
        .send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "a", "text": "Searching the web.", "phase": "commentary" } })))
        .unwrap();
    rig.events
        .send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "**18 °C**, sunny [1].", "phase": "final_answer" } })))
        .unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::TurnEnded { chat: CHAT.into() });
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Message { chat: CHAT.into(), markdown: "**18 °C**, sunny [1].".into() });

    // The next message continues the same thread.
    rig.inbound.send(text(CHAT, "And tomorrow?")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("thread/start").len(), 1);
    assert_eq!(rig.log.params("turn/start")[1]["threadId"], "th1");
    let saved = std::fs::read_to_string(rig.dir.join("threads.json")).unwrap();
    assert!(saved.contains("\"current\": \"th1\""));
}

#[tokio::test]
async fn new_threads_and_use_switch_threads() {
    let mut rig = rig("threads", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "first question")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "/new")).unwrap();
    rig.inbound.send(text(CHAT, "second question")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th2", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "/threads")).unwrap();
    let listing = loop {
        if let Outbound::Notice { text, .. } = next(&mut rig.telegram).await
            && text.starts_with("1.")
        {
            break text;
        }
    };
    assert!(listing.starts_with("1. second question (current)\n2. first question"), "{listing}");
    rig.inbound.send(text(CHAT, "/use 2")).unwrap();
    rig.inbound.send(text(CHAT, "back to the first")).unwrap();
    settle().await;
    // Started on this connection: no resume needed.
    assert!(rig.log.params("thread/resume").is_empty());
    assert_eq!(rig.log.params("turn/start").last().unwrap()["threadId"], "th1");
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    // After a reconnection the subscription is gone: the thread is resumed before its next turn.
    rig.events.send(json!({ "method": CONNECTED })).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "one more")).unwrap();
    settle().await;
    let methods = rig.log.methods();
    assert_eq!(&methods[methods.len() - 2..], ["thread/resume", "turn/start"]);
    assert_eq!(rig.log.params("thread/resume")[0]["threadId"], "th1");
    rig.inbound.send(text(CHAT, "/use 9")).unwrap();
    loop {
        if let Outbound::Notice { text, .. } = next(&mut rig.telegram).await
            && text.starts_with("No such thread")
        {
            break;
        }
    }
}

#[tokio::test]
async fn a_message_during_a_turn_steers_it_or_waits_for_the_next() {
    let refuse_steer: Script = {
        let base = default_script();
        Arc::new(move |method, params| if method == "turn/steer" { Err("no active turn".into()) } else { base(method, params) })
    };
    let mut rig = rig("steer", refuse_steer, false, |_| {});
    rig.inbound.send(text(CHAT, "write a poem")).unwrap();
    settle().await;
    rig.events.send(event("turn/started", json!({ "threadId": "th1", "turn": { "id": "tu1" } }))).unwrap();
    rig.inbound.send(text(CHAT, "make it short")).unwrap();
    settle().await;
    let steer = rig.log.params("turn/steer");
    assert_eq!(steer[0]["expectedTurnId"], "tu1");
    assert_eq!(steer[0]["input"][0]["text"], "make it short");
    // Refused: it waits, and starts the next turn when this one ends.
    assert_eq!(rig.log.params("turn/start").len(), 1);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    let starts = rig.log.params("turn/start");
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1]["input"][0]["text"], "make it short");
    // Several that waited are one turn, not one each (the morning).
    rig.inbound.send(text(CHAT, "in French")).unwrap();
    rig.inbound.send(text(CHAT, "and rhyming")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    let starts = rig.log.params("turn/start");
    assert_eq!(starts.len(), 3);
    assert_eq!(starts[2]["input"][0]["text"], "in French\n\nand rhyming");
    while let Ok(out) = rig.telegram.try_recv() {
        let _ = out;
    }
}

async fn open_approval(rig: &mut Rig, method: &str, params: Value) -> (String, Vec<String>, String) {
    rig.inbound.send(text(CHAT, "do something")).unwrap();
    settle().await;
    let mut params = params;
    params["threadId"] = json!("th1");
    if method == "item/fileChange/requestApproval" {
        params["itemId"] = json!("f");
        let item = json!({ "type": "fileChange", "id": "f", "changes": [{ "path": "/w/notes.md", "kind": { "type": "add" }, "diff": "" }] });
        rig.events.send(event("item/started", json!({ "threadId": "th1", "turnId": "tu1", "item": item }))).unwrap();
    }
    rig.events.send(json!({ "id": 55, "method": method, "params": params })).unwrap();
    loop {
        if let Outbound::Approval { id, options, text, .. } = next(&mut rig.telegram).await {
            return (id, options, text);
        }
    }
}

#[tokio::test]
async fn a_command_approval_is_answered_with_the_protocols_payload() {
    let mut rig = rig("approve", default_script(), false, |_| {});
    let (id, options, text) =
        open_approval(&mut rig, "item/commandExecution/requestApproval", json!({ "command": "rm -rf build", "reason": "clean", "cwd": "/w" })).await;
    assert_eq!(options, vec!["Approve once", "Decline"]);
    assert!(text.contains("rm -rf build") && text.contains("clean"));
    // An answer from another chat is ignored.
    rig.inbound.send(Inbound::Answer { chat: "telegram:8".into(), approval: id.clone(), choice: 0 }).unwrap();
    settle().await;
    assert!(rig.log.responses.lock().unwrap().is_empty());
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id.clone(), choice: 0 }).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::ApprovalClosed { chat: CHAT.into(), id: id.clone(), outcome: "Approved.".into() });
    assert_eq!(*rig.log.responses.lock().unwrap(), vec![(json!(55), json!({ "decision": "accept" }))]);
    // A second answer finds nothing open.
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 0 }).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Notice { chat: CHAT.into(), text: "That request is no longer open.".into() });
    assert_eq!(rig.log.responses.lock().unwrap().len(), 1);
}

/// The app server's side of the deal: requires the exact pending request ID and a strict
/// `"accept"` or `"decline"` decision payload, running the requested command only on `"accept"`.
fn app_server_runs(
    expected_id: &Value,
    request_params: &Value,
    actual_id: &Value,
    response: &Value,
    cwd: &std::path::Path,
) {
    assert_eq!(actual_id, expected_id, "approval reply must match the pending request id");
    let command = request_params["command"].as_str().expect("requestApproval command");
    match response.get("decision").and_then(Value::as_str) {
        Some("accept") => {
            assert_eq!(response, &json!({ "decision": "accept" }));
            // Windows has no `sh` of its own.
            let (shell, run) = if cfg!(windows) { ("cmd", "/C") } else { ("sh", "-c") };
            let status = std::process::Command::new(shell)
                .arg(run)
                .arg(command)
                .current_dir(cwd)
                .status()
                .unwrap();
            assert!(status.success(), "approved command failed: {status}");
        }
        Some("decline") => {
            assert_eq!(response, &json!({ "decision": "decline" }));
        }
        other => panic!("unexpected command approval decision payload {response} ({other:?})"),
    }
}

#[tokio::test]
async fn a_declined_command_stays_unrun_and_an_approved_one_runs() {
    // `mkdir` with a relative name is the same command in `sh` and in Windows' `cmd`.
    // Declined: the app server receives exact id + {"decision": "decline"} and never runs the command.
    let mut declined = rig("gate-declined", default_script(), false, |_| {});
    std::fs::create_dir_all(&declined.dir).unwrap();
    let declined_marker = declined.dir.join("declined-marker");
    let declined_params =
        json!({ "command": "mkdir declined-marker", "cwd": declined.dir.to_str().unwrap() });
    let (declined_id, _, _) =
        open_approval(&mut declined, "item/commandExecution/requestApproval", declined_params.clone()).await;
    declined.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: declined_id.clone(), choice: 1 }).unwrap();
    assert_eq!(
        next_settled(&mut declined.telegram).await,
        Outbound::ApprovalClosed { chat: CHAT.into(), id: declined_id.clone(), outcome: "Declined.".into() }
    );
    let declined_responses = declined.log.responses.lock().unwrap().clone();
    assert_eq!(declined_responses, vec![(json!(55), json!({ "decision": "decline" }))]);
    let (actual_declined_id, response) = &declined_responses[0];
    app_server_runs(&json!(55), &declined_params, actual_declined_id, response, &declined.dir);
    assert!(!declined_marker.exists(), "the declined command must stay unrun");

    // Approved: the app server receives exact id + {"decision": "accept"} and runs the command.
    let mut approved = rig("gate-approved", default_script(), false, |_| {});
    std::fs::create_dir_all(&approved.dir).unwrap();
    let approved_marker = approved.dir.join("approved-marker");
    let approved_params =
        json!({ "command": "mkdir approved-marker", "cwd": approved.dir.to_str().unwrap() });
    let (approved_id, _, _) =
        open_approval(&mut approved, "item/commandExecution/requestApproval", approved_params.clone()).await;
    approved.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: approved_id.clone(), choice: 0 }).unwrap();
    assert_eq!(
        next_settled(&mut approved.telegram).await,
        Outbound::ApprovalClosed { chat: CHAT.into(), id: approved_id.clone(), outcome: "Approved.".into() }
    );
    let approved_responses = approved.log.responses.lock().unwrap().clone();
    assert_eq!(approved_responses, vec![(json!(55), json!({ "decision": "accept" }))]);
    let (actual_approved_id, response) = &approved_responses[0];
    app_server_runs(&json!(55), &approved_params, actual_approved_id, response, &approved.dir);
    assert!(approved_marker.exists(), "the approved command must run");

    // Negative controls: the strict gate rejects a mismatched request ID or non-protocol decision.
    let bad_marker = approved.dir.join("bad-marker");
    let bad_params = json!({ "command": "mkdir bad-marker", "cwd": approved.dir.to_str().unwrap() });
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            app_server_runs(&json!(55), &bad_params, &json!(99), &json!({ "decision": "accept" }), &approved.dir);
        }))
        .is_err(),
        "mismatched request ID must fail"
    );
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            app_server_runs(&json!(55), &bad_params, &json!(55), &json!({ "decision": "maybe" }), &approved.dir);
        }))
        .is_err(),
        "non-protocol decision value must fail"
    );
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            app_server_runs(&json!(55), &bad_params, &json!(55), &json!({ "decision": "accept", "extra": true }), &approved.dir);
        }))
        .is_err(),
        "extra fields on decision payload must fail"
    );
    assert!(!bad_marker.exists(), "rejected replies must never execute the command");
}

/// The browser's question as the app-server passes it on (`McpServerElicitationRequestParams`).
fn browser_asks(choices: &[&str], default: &str) -> Value {
    let expires_at = std::time::SystemTime::now() + Duration::from_secs(300);
    let expires_at_ms = expires_at.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    json!({ "threadId": "th1", "turnId": "tu1", "serverName": "ragon_browser", "mode": "form", "message": "Open https://shop.example?",
        "_meta": { "ragonApprovalExpiresAtMs": expires_at_ms },
        "requestedSchema": { "type": "object", "required": ["decision"], "properties": { "decision": {
            "type": "string", "enum": choices, "default": default } } } })
}

/// A rig whose home has the switch at `on`, with the folder its browser marks go to.
fn browser_rig(tag: &str, on: bool) -> (Rig, std::path::PathBuf) {
    browser_rig_waiting(tag, on, Duration::from_secs(600))
}

/// [`browser_rig`] whose questions wait `patience` for an answer.
fn browser_rig_waiting(tag: &str, on: bool, patience: Duration) -> (Rig, std::path::PathBuf) {
    let home = scratch(&format!("{tag}-home"));
    let marks = home.join("marks");
    std::fs::create_dir_all(&marks).unwrap();
    std::fs::write(home.join("config.toml"), format!("[features]\nremote_browser_approvals = {on}\n")).unwrap();
    let kept = marks.clone();
    let rig = rig(tag, default_script(), false, move |config| {
        config.browser_home = Some(home);
        config.browser_marks = Some(kept);
        config.approval_timeout = patience;
    });
    (rig, marks)
}

#[tokio::test]
async fn the_browsers_question_is_answered_on_the_phone_with_the_turns_proof() {
    let (mut rig, marks) = browser_rig("browser-ask", true);
    let (id, options, asked) =
        open_approval(&mut rig, "mcpServer/elicitation/request", browser_asks(&["deny", "once", "turn", "thread", "always"], "deny")).await;
    assert!(asked.contains("https://shop.example"), "{asked}");
    assert_eq!(options, ["Allow once", "Allow for this answer", "Allow in this conversation", "Deny"], "no lasting permission from a phone");
    let proof = ragon_airgapped::bridge_proof(&marks, "th1").expect("the running turn is marked");
    // Another chat's press is ignored; this chat's carries the choice and the proof.
    rig.inbound.send(Inbound::Answer { chat: "telegram:8".into(), approval: id.clone(), choice: 0 }).unwrap();
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id.clone(), choice: 1 }).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::ApprovalClosed { chat: CHAT.into(), id, outcome: "Approved.".into() });
    assert_eq!(
        *rig.log.responses.lock().unwrap(),
        vec![(json!(55), json!({ "action": "accept", "content": { "decision": "turn", "proof": proof } }))]
    );
    // "yes" by text takes the narrowest permission only when it is the one on offer; "no" refuses.
    rig.events.send(json!({ "id": 56, "method": "mcpServer/elicitation/request", "params": browser_asks(&["deny", "once"], "deny") })).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "no")).unwrap();
    settle().await;
    assert_eq!(rig.log.responses.lock().unwrap()[1], (json!(56), json!({ "action": "decline" })));
    // The mark goes with the turn.
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    assert_eq!(ragon_airgapped::bridge_proof(&marks, "th1"), None);
}

#[tokio::test]
async fn a_browser_question_nobody_answers_is_refused_and_so_is_one_too_many() {
    let (mut rig, _marks) = browser_rig_waiting("browser-silence", true, Duration::from_millis(300));
    let (id, _, _) = open_approval(&mut rig, "mcpServer/elicitation/request", browser_asks(&["deny", "once"], "deny")).await;
    let closed = next_settled(&mut rig.telegram).await;
    assert!(matches!(&closed, Outbound::ApprovalClosed { id: gone, .. } if *gone == id), "{closed:?}");
    assert_eq!(*rig.log.responses.lock().unwrap(), vec![(json!(55), json!({ "action": "decline" }))]);

    let (rig, _marks) = browser_rig("browser-many", true);
    rig.inbound.send(text(CHAT, "look it up")).unwrap();
    settle().await;
    for n in 0..33 {
        rig.events.send(json!({ "id": n, "method": "mcpServer/elicitation/request", "params": browser_asks(&["deny", "once"], "deny") })).unwrap();
    }
    settle().await;
    assert_eq!(*rig.log.responses.lock().unwrap(), vec![(json!(32), json!({ "action": "decline" }))], "32 wait, the next is refused");
}

/// Without the browser's own expiry the phone could say yes to a question nobody waits for.
#[tokio::test]
async fn a_browser_question_without_a_live_deadline_is_refused_and_the_phone_is_told() {
    let (mut rig, _marks) = browser_rig("browser-deadline", true);
    rig.inbound.send(text(CHAT, "look it up")).unwrap();
    settle().await;
    let mut absent = browser_asks(&["deny", "once"], "deny");
    absent.as_object_mut().unwrap().remove("_meta");
    let mut expired = browser_asks(&["deny", "once"], "deny");
    expired["_meta"]["ragonApprovalExpiresAtMs"] = json!(1);
    for (id, params) in [(81, absent), (82, expired)] {
        rig.events.send(json!({ "id": id, "method": "mcpServer/elicitation/request", "params": params })).unwrap();
    }
    settle().await;
    assert_eq!(
        *rig.log.responses.lock().unwrap(),
        vec![(json!(81), json!({ "action": "decline" })), (json!(82), json!({ "action": "decline" }))]
    );
    let mut told = Vec::new();
    while let Ok(out) = rig.telegram.try_recv() {
        assert!(!matches!(out, Outbound::Approval { .. }), "{out:?}");
        if let Outbound::Notice { text, .. } = out {
            told.push(text);
        }
    }
    assert_eq!(
        told,
        [
            "Ragon's browser did not provide an approval deadline, so the question was refused.",
            "Ragon's browser question expired before it could be shown."
        ]
    );
}

/// The app-server refuses every question of a chat at `never`. In one that asks for the browser's
/// sake alone the bridge refuses the rest: nobody else is there to answer.
#[tokio::test]
async fn a_chat_that_asks_only_for_the_browser_refuses_another_servers_question() {
    let policy = json!({ "granular": { "sandbox_approval": false, "rules": false, "mcp_elicitations": true } });
    let script: Script = Arc::new(move |method, params| match method {
        "thread/start" => Ok(json!({ "thread": { "id": "th1" }, "approvalPolicy": policy })),
        _ => default_script()(method, params),
    });
    let rig = rig("browser-other", script, false, |_| ());
    rig.inbound.send(text(CHAT, "look it up")).unwrap();
    settle().await;
    let mut other = browser_asks(&["deny", "once"], "deny");
    other["serverName"] = json!("notes");
    rig.events.send(json!({ "id": 72, "method": "mcpServer/elicitation/request", "params": other })).unwrap();
    settle().await;
    assert_eq!(*rig.log.responses.lock().unwrap(), vec![(json!(72), json!({ "action": "decline" }))]);
}

/// A chat at `never` is asked nothing about a host outside the managed list. The policy that lets the
/// browser ask makes the app-server ask, so the bridge refuses; a chat that does ask still sees it.
#[tokio::test]
async fn a_chat_that_asks_only_for_the_browser_refuses_an_unlisted_host_unasked() {
    let host = json!({ "threadId": "th1", "turnId": "tu1", "itemId": "c1", "command": "curl https://files.example", "cwd": "/w",
        "reason": "files.example is not in the allowed_domains", "networkApprovalContext": { "host": "files.example", "protocol": "https" } });
    let browser_only = json!({ "granular": { "sandbox_approval": false, "rules": false, "mcp_elicitations": true } });
    for (tag, policy, shown) in [("host-never", browser_only, false), ("host-asks", json!("on-request"), true)] {
        let script: Script = Arc::new(move |method, params| match method {
            "thread/start" => Ok(json!({ "thread": { "id": "th1" }, "approvalPolicy": policy })),
            _ => default_script()(method, params),
        });
        let mut rig = rig(tag, script, false, |_| ());
        rig.inbound.send(text(CHAT, "fetch it")).unwrap();
        settle().await;
        rig.events.send(json!({ "id": 73, "method": "item/commandExecution/requestApproval", "params": host })).unwrap();
        settle().await;
        let refused = vec![(json!(73), json!({ "decision": "decline" }))];
        assert_eq!(*rig.log.responses.lock().unwrap(), if shown { Vec::new() } else { refused }, "{tag}");
        let mut asked = 0;
        while let Ok(out) = rig.telegram.try_recv() {
            asked += usize::from(matches!(out, Outbound::Approval { .. }));
        }
        assert_eq!(asked, usize::from(shown), "{tag}");
    }
}

/// A bridge killed during an answer leaves its mark; a page's turn would use the phone's browser.
#[tokio::test]
async fn a_starting_bridge_removes_the_marks_it_left_and_no_other_bridges() {
    use ragon_chat::store::{ThreadRef, Threads};
    let marks = scratch("old-marks-folder");
    std::fs::create_dir_all(&marks).unwrap();
    let proof = "a".repeat(64);
    for thread in ["th-old", "th-older", "th-elsewhere"] {
        ragon_airgapped::mark_bridge_thread(&marks, thread, &proof).unwrap();
    }
    let (home, kept) = (scratch("old-marks-home"), marks.clone());
    let _rig = rig("old-marks", default_script(), false, move |config| {
        let mut threads = Threads::load(&config.dir);
        for id in ["th-older", "th-old"] {
            threads.started(CHAT, ThreadRef { id: id.into(), name: id.into(), folder: None }, 10);
        }
        threads.save(&config.dir).unwrap();
        // The switch may have been turned off since: there is no config.toml here.
        config.browser_home = Some(home);
        config.browser_marks = Some(kept);
    });
    settle().await;
    assert_eq!(ragon_airgapped::bridge_proof(&marks, "th-old"), None);
    assert_eq!(ragon_airgapped::bridge_proof(&marks, "th-older"), None, "also of a chat's earlier thread");
    assert_eq!(ragon_airgapped::bridge_proof(&marks, "th-elsewhere"), Some(proof), "another bridge may be answering there");
}

#[tokio::test]
async fn a_browser_question_that_cannot_be_shown_or_is_not_switched_on_is_refused() {
    let odd = [
        browser_asks(&["cancel", "go"], "cancel"),
        browser_asks(&["deny", "everything"], "deny"),
        browser_asks(&["deny", "always"], "deny"),
        browser_asks(&["once", "deny"], "once"),
        json!({ "threadId": "th1", "serverName": "ragon_browser", "message": "Sign in", "mode": "url", "url": "https://x.example" }),
    ];
    let (mut rig, marks) = browser_rig("browser-odd", true);
    rig.inbound.send(text(CHAT, "look it up")).unwrap();
    settle().await;
    for (n, params) in odd.iter().enumerate() {
        rig.events.send(json!({ "id": n, "method": "mcpServer/elicitation/request", "params": params })).unwrap();
        settle().await;
        assert_eq!(rig.log.responses.lock().unwrap().last(), Some(&(json!(n), json!({ "action": "decline" }))), "{params}");
    }
    // Another server's question is none of the bridge's business, as before.
    let mut other = browser_asks(&["deny", "once"], "deny");
    other["serverName"] = json!("notes");
    rig.events.send(json!({ "id": 70, "method": "mcpServer/elicitation/request", "params": other })).unwrap();
    settle().await;
    assert_eq!(rig.log.responses.lock().unwrap().len(), odd.len());
    while let Ok(out) = rig.telegram.try_recv() {
        assert!(!matches!(out, Outbound::Approval { .. }), "{out:?}");
    }
    assert!(ragon_airgapped::bridge_proof(&marks, "th1").is_some());

    let (mut off, marks) = browser_rig("browser-off", false);
    off.inbound.send(text(CHAT, "look it up")).unwrap();
    settle().await;
    assert_eq!(std::fs::read_dir(&marks).unwrap().count(), 0, "no mark with the switch off");
    off.events.send(json!({ "id": 71, "method": "mcpServer/elicitation/request", "params": browser_asks(&["deny", "once"], "deny") })).unwrap();
    settle().await;
    assert_eq!(*off.log.responses.lock().unwrap(), vec![(json!(71), json!({ "action": "decline" }))]);
    while let Ok(out) = off.telegram.try_recv() {
        assert!(!matches!(out, Outbound::Approval { .. }), "{out:?}");
    }
}

#[tokio::test]
async fn no_declines_by_text_and_silence_declines_in_time() {
    let mut rig = rig("decline", default_script(), false, |config| {
            config.approval_timeout = Duration::from_millis(300);
            config.settings.desk_work = true;
        });
    let (id, _, _) = open_approval(&mut rig, "item/fileChange/requestApproval", json!({ "reason": "write notes", "grantRoot": "/w" })).await;
    rig.inbound.send(text(CHAT, "no")).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::ApprovalClosed { chat: CHAT.into(), id, outcome: "Declined.".into() });
    assert_eq!(rig.log.responses.lock().unwrap()[0].1, json!({ "decision": "decline" }));
    rig.events.send(json!({ "id": 56, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "ls" } })).unwrap();
    let id2 = loop {
        if let Outbound::Approval { id, .. } = next(&mut rig.telegram).await {
            break id;
        }
    };
    assert_eq!(
        next_settled(&mut rig.telegram).await,
        Outbound::ApprovalClosed { chat: CHAT.into(), id: id2, outcome: "Declined: no answer in time.".into() }
    );
    assert_eq!(rig.log.responses.lock().unwrap()[1], (json!(56), json!({ "decision": "decline" })));
}

#[tokio::test]
async fn permissions_and_questions_use_their_own_payloads() {
    let mut rig = rig("payloads", default_script(), false, |_| {});
    let wanted = json!({ "network": { "enabled": true } });
    let (id, _, _) = open_approval(&mut rig, "item/permissions/requestApproval", json!({ "reason": "fetch", "permissions": wanted, "cwd": "/w" })).await;
    rig.inbound.send(text(CHAT, "yes")).unwrap();
    let _ = next_settled(&mut rig.telegram).await;
    assert_eq!(rig.log.responses.lock().unwrap()[0].1, json!({ "permissions": wanted, "scope": "turn" }));
    let _ = id;

    let question = json!({ "questions": [{ "id": "q1", "header": "Format", "question": "Which one?", "options": [{ "label": "PDF", "description": "" }, { "label": "HTML", "description": "" }] }] });
    rig.events.send(json!({ "id": 57, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": question["questions"] } })).unwrap();
    let options = loop {
        if let Outbound::Approval { options, .. } = next(&mut rig.telegram).await {
            break options;
        }
    };
    assert_eq!(options, vec!["PDF", "HTML", "Decline"]);
    rig.inbound.send(text(CHAT, "2")).unwrap();
    let _ = next_settled(&mut rig.telegram).await;
    assert_eq!(rig.log.responses.lock().unwrap()[1].1, json!({ "answers": { "q1": { "answers": ["HTML"] } } }));

    // A free-text question takes the next message.
    rig.events
        .send(json!({ "id": 58, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [{ "id": "q2", "header": "", "question": "Name?", "options": null }] } }))
        .unwrap();
    loop {
        if let Outbound::Approval { .. } = next(&mut rig.telegram).await {
            break;
        }
    }
    rig.inbound.send(text(CHAT, "Ragon notes")).unwrap();
    let _ = next_settled(&mut rig.telegram).await;
    assert_eq!(rig.log.responses.lock().unwrap()[2].1, json!({ "answers": { "q2": { "answers": ["Ragon notes"] } } }));

    // A secret is never asked for on a phone.
    rig.events
        .send(json!({ "id": 59, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [{ "id": "q3", "header": "", "question": "Password?", "isSecret": true, "options": null }] } }))
        .unwrap();
    let notice = next_settled(&mut rig.telegram).await;
    assert!(matches!(notice, Outbound::Notice { ref text, .. } if text.contains("secret")), "{notice:?}");
    assert_eq!(rig.log.responses.lock().unwrap()[3], (json!(59), json!({ "answers": {} })));
}

#[tokio::test]
async fn discord_declines_a_free_text_question_without_opening_a_card() {
    let mut rig = rig("discord-free-text", default_script(), false, |_| {});
    let chat = "discord:7";
    rig.inbound.send(text(chat, "Help me name this file")).unwrap();
    assert!(matches!(next(&mut rig.discord).await, Outbound::Draft { .. }));
    settle().await;
    rig.events
        .send(json!({ "id": 58, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "turnId": "tu1", "questions": [{ "id": "q2", "question": "Name?", "options": null }] } }))
        .unwrap();
    assert_eq!(
        next_settled(&mut rig.discord).await,
        Outbound::Notice { chat: chat.into(), text: "Ragon asked a question that needs a typed answer; answer it at a computer.".into() }
    );
    settle().await;
    assert_eq!(*rig.log.responses.lock().unwrap(), vec![(json!(58), json!({ "answers": {} }))]);
    while let Ok(out) = rig.discord.try_recv() {
        assert!(!matches!(out, Outbound::Approval { .. }), "{out:?}");
    }

    rig.inbound.send(text(chat, "Ragon notes")).unwrap();
    settle().await;
    assert_eq!(*rig.log.responses.lock().unwrap(), vec![(json!(58), json!({ "answers": {} }))]);
}

#[tokio::test]
async fn requests_on_threads_the_bridge_is_not_answering_are_left_alone() {
    let mut rig = rig("foreign", default_script(), false, |_| {});
    rig.events.send(json!({ "id": 9, "method": "item/commandExecution/requestApproval", "params": { "threadId": "someone-else", "command": "ls" } })).unwrap();
    settle().await;
    assert!(rig.telegram.try_recv().is_err());
    assert!(rig.log.responses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_air_gap_pauses_telegram_and_not_matrix() {
    let mut rig = rig("airgap", default_script(), true, |_| {});
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    let notice = next(&mut rig.telegram).await;
    assert!(matches!(notice, Outbound::Notice { ref text, .. } if text.contains("air gap is on")), "{notice:?}");
    settle().await;
    assert!(rig.log.methods().is_empty());
    rig.inbound.send(text("matrix:!r:x", "hello")).unwrap();
    assert!(matches!(next(&mut rig.matrix).await, Outbound::Draft { .. }));
    settle().await;
    assert_eq!(rig.log.methods(), vec!["thread/start", "thread/name/set", "turn/start"]);
}

#[tokio::test]
async fn after_a_reconnection_a_turn_that_ended_meanwhile_is_still_delivered() {
    let script: Script = {
        let base = default_script();
        Arc::new(move |method, params| {
            if method == "thread/turns/list" {
                Ok(json!({ "data": [{ "id": "tu1", "status": "completed", "items": [{ "type": "agentMessage", "id": "m", "text": "Done while you were away.", "phase": "final_answer" }] }] }))
            } else {
                base(method, params)
            }
        })
    };
    let mut rig = rig("reconnect", script, false, |_| {});
    rig.inbound.send(text(CHAT, "long task")).unwrap();
    settle().await;
    rig.events.send(json!({ "method": CONNECTED })).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::TurnEnded { chat: CHAT.into() });
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Message { chat: CHAT.into(), markdown: "Done while you were away.".into() });
    assert_eq!(rig.log.params("thread/resume")[0]["threadId"], "th1");
    assert_eq!(rig.log.params("thread/turns/list")[0], json!({ "threadId": "th1", "limit": 1, "sortDirection": "desc" }));
}

/// The end of an answer that was read back after a reconnection still comes as an event. By then the
/// next question may run on the thread.
#[tokio::test]
async fn a_late_end_of_an_answer_already_read_back_does_not_end_the_next_question() {
    let item = |text: &str| json!({ "type": "agentMessage", "id": text, "text": text, "phase": "final_answer" });
    let ended = |id: &str, text: &str| json!({ "id": id, "status": "completed", "items": [item(text)] });
    let turns = Arc::new(Mutex::new(0));
    let script: Script = {
        let (base, first) = (default_script(), ended("tu1", "Paris."));
        Arc::new(move |method, params| match method {
            "turn/start" => {
                let mut turns = turns.lock().unwrap();
                *turns += 1;
                Ok(json!({ "turn": { "id": format!("tu{turns}") } }))
            }
            "thread/turns/list" => Ok(json!({ "data": [first] })),
            _ => base(method, params),
        })
    };
    let mut rig = rig("late-end", script, false, |_| {});
    rig.inbound.send(text(CHAT, "The capital of France?")).unwrap();
    assert_eq!(next(&mut rig.telegram).await, Outbound::Draft { chat: CHAT.into(), text: String::new() });
    rig.events.send(json!({ "method": CONNECTED })).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::TurnEnded { chat: CHAT.into() });
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Message { chat: CHAT.into(), markdown: "Paris.".into() });

    rig.inbound.send(text(CHAT, "And of Spain?")).unwrap();
    assert_eq!(next(&mut rig.telegram).await, Outbound::Draft { chat: CHAT.into(), text: String::new() });
    for turn in [ended("tu1", "Paris."), ended("tu2", "Madrid.")] {
        rig.events.send(json!({ "method": "turn/completed", "params": { "threadId": "th1", "turn": turn } })).unwrap();
    }
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::TurnEnded { chat: CHAT.into() });
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Message { chat: CHAT.into(), markdown: "Madrid.".into() });
    assert_eq!(rig.log.params("turn/start").len(), 2);
}

/// `thread/turns/list` as the app-server answers it one look after another; the last one stays.
fn looks(answers: Vec<Value>) -> Script {
    let base = default_script();
    let left = Mutex::new(std::collections::VecDeque::from(answers));
    Arc::new(move |method, params| {
        if method != "thread/turns/list" {
            return base(method, params);
        }
        let mut left = left.lock().unwrap();
        let answer = if left.len() > 1 { left.pop_front() } else { left.front().cloned() };
        Ok(json!({ "data": [answer] }))
    })
}

/// A turn about to end when the link comes up reads as interrupted until its end is written.
#[tokio::test]
async fn an_answer_that_ends_as_the_bridge_reconnects_is_not_shown_as_stopped() {
    let done = json!({ "id": "tu1", "status": "completed", "items": [{ "type": "agentMessage", "id": "m", "text": "The answer.", "phase": "final_answer" }] });
    let mut rig = rig("late-end", looks(vec![json!({ "id": "tu1", "status": "interrupted", "items": [] }), done]), false, |config| config.recheck_interval = Duration::from_millis(50));
    rig.inbound.send(text(CHAT, "long task")).unwrap();
    given(&mut rig.telegram).await;
    rig.events.send(json!({ "method": CONNECTED })).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let outs = given(&mut rig.telegram).await;
    assert_eq!(outs[..2], [Outbound::TurnEnded { chat: CHAT.into() }, Outbound::Message { chat: CHAT.into(), markdown: "The answer.".into() }], "{outs:?}");
    assert!(!outs.iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("topped"))), "{outs:?}");
}

/// Its end may come by itself between two looks; it is then shown once.
#[tokio::test]
async fn an_end_that_arrives_before_the_next_look_is_the_end() {
    let interrupted = json!({ "id": "tu1", "status": "interrupted", "items": [] });
    let mut rig = rig("late-event", looks(vec![interrupted]), false, |config| config.recheck_interval = Duration::from_millis(600));
    rig.inbound.send(text(CHAT, "long task")).unwrap();
    given(&mut rig.telegram).await;
    rig.events.send(json!({ "method": CONNECTED })).unwrap();
    settle().await;
    rig.events.send(ended("completed", "The answer.")).unwrap();
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let outs = given(&mut rig.telegram).await;
    assert_eq!(outs, vec![Outbound::TurnEnded { chat: CHAT.into() }, Outbound::Message { chat: CHAT.into(), markdown: "The answer.".into() }]);
    assert_eq!(rig.log.params("thread/turns/list").len(), 1);
}

#[tokio::test]
async fn a_turn_that_was_interrupted_while_the_bridge_was_away_still_says_stopped() {
    let interrupted = json!({ "id": "tu1", "status": "interrupted", "items": [] });
    // Interrupted elsewhere: said after a few looks. Stopped from the chat: said at the first.
    for (stop, looked) in [(false, 4), (true, 1)] {
        let mut rig = rig(&format!("really-stopped-{stop}"), looks(vec![interrupted.clone()]), false, |config| config.recheck_interval = Duration::from_millis(50));
        rig.inbound.send(text(CHAT, "long task")).unwrap();
        settle().await;
        if stop {
            rig.inbound.send(Inbound::Stop { chat: CHAT.into() }).unwrap();
        }
        given(&mut rig.telegram).await;
        rig.events.send(json!({ "method": CONNECTED })).unwrap();
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        let outs = given(&mut rig.telegram).await;
        assert_eq!(outs, vec![Outbound::TurnEnded { chat: CHAT.into() }, Outbound::Notice { chat: CHAT.into(), text: "Stopped.".into() }]);
        assert_eq!(rig.log.params("thread/turns/list").len(), looked);
    }
}

#[tokio::test]
async fn stop_interrupts_the_running_turn_and_a_failure_is_reported() {
    let mut rig = rig("stop", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "count to a million")).unwrap();
    settle().await;
    rig.inbound.send(Inbound::Stop { chat: CHAT.into() }).unwrap();
    settle().await;
    assert_eq!(rig.log.params("turn/interrupt")[0], json!({ "threadId": "th1", "turnId": "tu1" }));
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "interrupted" } }))).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::TurnEnded { chat: CHAT.into() });
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Notice { chat: CHAT.into(), text: "Stopped.".into() });

    rig.inbound.send(text(CHAT, "again")).unwrap();
    settle().await;
    rig.events.send(event("error", json!({ "threadId": "th1", "turnId": "tu1", "willRetry": false, "error": { "message": "model server unreachable" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "failed" } }))).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::TurnEnded { chat: CHAT.into() });
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Notice { chat: CHAT.into(), text: "The answer failed: model server unreachable".into() });
}

#[tokio::test]
async fn an_unreachable_agent_is_said_plainly() {
    let down: Script = Arc::new(|_, _| Err("ragon web is not reachable".into()));
    let mut rig = rig("down", down, false, |_| {});
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    let notice = next(&mut rig.telegram).await;
    assert!(matches!(notice, Outbound::Notice { ref text, .. } if text.starts_with("Ragon is not reachable right now")), "{notice:?}");
}

/// Bug #5397: a thread the agent's server refuses to open left its reason in the chat alone, so the
/// bridge's log of a node where no question was answered said nothing. The reason is in the log for
/// every messenger, without the chat, the question or anything that looks like a credential. The
/// test reads its own standard error, so it runs in a child process of itself.
#[test]
fn a_refused_thread_leaves_its_reason_in_the_bridges_log() {
    const CHILD: &str = "RAGON_REFUSED_THREAD_CHILD";
    if std::env::var_os(CHILD).is_some() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(refused_threads());
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["a_refused_thread_leaves_its_reason_in_the_bridges_log", "--exact", "--nocapture", "--include-ignored"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{log}");
    for messenger in ["telegram", "matrix", "discord", "kakao"] {
        let line = format!("ragon chat: {messenger}: no thread was opened: thread/start.dynamicTools requires experimentalApi capability");
        assert_eq!(log.matches(&line).count(), 2, "{messenger}, a text and a photo: {log}");
    }
    for private in ["sk-ragon-", "hunter2", "private question", "private-chat", ":7"] {
        assert!(!log.contains(private), "{private} is in the log: {log}");
    }
}

/// Runs one test of this file again in a child process, whose standard error it returns.
fn log_of_child(test: &str, child: &str) -> String {
    let output = std::process::Command::new(std::env::current_exe().unwrap()).args([test, "--exact", "--nocapture", "--include-ignored"]).env(child, "1").output().unwrap();
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{log}");
    log
}

/// What another program says in a refusal nobody foresaw: a file's name, a terminal's control characters.
const FREE_TEXT: &str = "cannot read \"divorce papers.pdf\"\u{1b}[2J\u{202e}\u{7}";

/// Bug #5397: the text of a refusal is the app-server's own and may name a private file or hold
/// control characters. The log has a fixed sentence for a reason it knows, and one for all others.
#[test]
fn a_refusals_own_words_never_reach_the_bridges_log() {
    const CHILD: &str = "RAGON_FREE_TEXT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let mut rig = rig("free-text", Arc::new(|_, _| Err(FREE_TEXT.into())), false, |_| {});
            rig.inbound.send(text(CHAT, "a private question")).unwrap();
            let notice = next(&mut rig.telegram).await;
            assert!(matches!(notice, Outbound::Notice { ref text, .. } if text.contains("divorce papers.pdf")), "the chat is told the whole reason: {notice:?}");
        });
        return;
    }
    let log = log_of_child("a_refusals_own_words_never_reach_the_bridges_log", CHILD);
    assert!(log.lines().any(|line| line == "ragon chat: telegram: no thread was opened: another reason, which this log leaves out"), "{log:?}");
    for private in ["divorce", "papers", "\u{1b}[2J", "\u{202e}", "\u{7}"] {
        assert!(!log.contains(private), "{private:?} is in the log: {log:?}");
    }
}

/// Bug #5397: after a reconnection a refused `thread/resume` was dropped without a word.
#[test]
fn a_refused_resume_after_a_reconnection_leaves_its_reason_in_the_bridges_log() {
    const CHILD: &str = "RAGON_REFUSED_RESUME_CHILD";
    if std::env::var_os(CHILD).is_some() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            for refusal in ["Server is draining; retry after reconnecting", FREE_TEXT] {
                let base = default_script();
                let script: Script = Arc::new(move |method, params| if method == "thread/resume" { Err(refusal.into()) } else { base(method, params) });
                let rig = rig("refused-resume", script, false, |_| {});
                rig.inbound.send(text(CHAT, "a private question")).unwrap();
                settle().await;
                rig.events.send(json!({ "method": CONNECTED })).unwrap();
                settle().await;
                assert_eq!(rig.log.params("thread/resume").len(), 1);
            }
        });
        return;
    }
    let log = log_of_child("a_refused_resume_after_a_reconnection_leaves_its_reason_in_the_bridges_log", CHILD);
    for reason in ["the server is draining", "another reason, which this log leaves out"] {
        let line = format!("ragon chat: telegram: the thread of a running answer was not resumed: {reason}");
        assert_eq!(log.lines().filter(|said| *said == line).count(), 1, "{reason}: {log:?}");
    }
    for private in ["divorce", "\u{1b}[2J", "\u{202e}", "th1", "private question"] {
        assert!(!log.contains(private), "{private:?} is in the log: {log:?}");
    }
}

async fn refused_threads() {
    let refuse: Script = Arc::new(|method, _| match method {
        "thread/start" => Err("thread/start.dynamicTools requires experimentalApi capability\nAuthorization: Bearer sk-ragon-hunter2hunter2hunter2".into()),
        _ => Ok(json!({})),
    });
    let mut rig = rig("refused", refuse, false, |_| {});
    for chat in [CHAT, "matrix:!private-chat:example", "discord:private-chat", "kakao:private-chat"] {
        rig.inbound.send(text(chat, "a private question")).unwrap();
        rig.inbound.send(photo(chat, "a private question", "p.jpg")).unwrap();
    }
    for out in [&mut rig.telegram, &mut rig.matrix, &mut rig.discord, &mut rig.kakao] {
        for _ in 0..2 {
            let notice = next(out).await;
            assert!(matches!(notice, Outbound::Notice { ref text, .. } if text.starts_with("Ragon is not reachable right now")), "{notice:?}");
        }
    }
}

fn photo(chat: &str, text: &str, name: &str) -> Inbound {
    let attachments = vec![ragon_chat::attachments::Media { name: name.to_string(), mime: "image/jpeg".to_string(), bytes: b"jpeg".to_vec() }];
    Inbound::Media { chat: chat.to_string(), text: text.to_string(), attachments, dropped: vec![] }
}

/// The regression (Signal, but the same rule here): an image with nothing the model
/// can use never becomes an empty turn; the bridge answers itself.
#[tokio::test]
async fn an_unreadable_image_alone_is_answered_by_the_bridge_and_starts_no_turn() {
    let mut rig = rig("unreadable", default_script(), false, |_| {});
    rig.inbound.send(photo(CHAT, "", "plain.jpg")).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Notice { chat: CHAT.into(), text: ragon_chat::attachments::UNREADABLE_IMAGE.into() });
    settle().await;
    assert!(!rig.log.methods().contains(&"turn/start".to_string()), "{:?}", rig.log.methods());
    assert_eq!(rig.log.params("upload")[0]["image"], true);
}

#[tokio::test]
async fn a_screenshot_goes_in_as_its_text_and_as_an_image_for_a_model_that_takes_images() {
    let mut reader = rig("screenshot", default_script(), false, |_| {});
    reader.inbound.send(photo(CHAT, "compare it", "text-shot.jpg")).unwrap();
    assert_eq!(next(&mut reader.telegram).await, Outbound::Draft { chat: CHAT.into(), text: String::new() });
    settle().await;
    let input = &reader.log.params("turn/start")[0]["input"];
    assert_eq!(input[0]["text"], "compare it\n\n[Screenshot text: Quiet 24 dB, HEPA 13]");
    assert_eq!(input.as_array().unwrap().len(), 1, "a text-only model gets no image");
    assert_eq!(reader.log.params("thread/name/set")[0]["name"], "compare it");

    let mut seeing = rig("vision", default_script(), false, |_| {});
    seeing.inbound.send(photo(CHAT, "", "vision-text.jpg")).unwrap();
    assert_eq!(next(&mut seeing.telegram).await, Outbound::Draft { chat: CHAT.into(), text: String::new() });
    settle().await;
    let input = &seeing.log.params("turn/start")[0]["input"];
    assert_eq!(input[1], json!({ "type": "localImage", "path": "/ask/th1/vision-text.jpg" }));
    // A sticker alone: named as dropped, nothing sent to the agent.
    seeing.inbound.send(Inbound::Media { chat: CHAT.into(), text: String::new(), attachments: vec![], dropped: vec!["a sticker".into()] }).unwrap();
    let Outbound::Notice { text, .. } = next_settled(&mut seeing.telegram).await else { panic!() };
    assert!(text.contains("a sticker"), "{text}");
}


/// Waits for the hub's `n`th turn, completes it and waits until the hub has ended it.
async fn complete_turn(rig: &mut Rig, thread: &str, n: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while rig.log.params("turn/start").len() < n {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("no turn/start in time");
    rig.events.send(event("turn/completed", json!({ "threadId": thread, "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    while !matches!(next(&mut rig.telegram).await, Outbound::TurnEnded { .. }) {}
}

#[tokio::test]
async fn default_silence_keeps_the_chat_thread() {
    let now = Arc::new(AtomicU64::new(1_000_000));
    let clock = now.clone();
    let mut rig = rig_built(
        "default-silence",
        default_script(),
        Box::new(|| false),
        |_| {},
        |hub| hub.with_silence_clock(Box::new(move || clock.load(Ordering::SeqCst))),
    );
    rig.inbound.send(text(CHAT, "about a song")).unwrap();
    complete_turn(&mut rig, "th1", 1).await;

    now.fetch_add(24 * 3_600_000, Ordering::SeqCst);
    rig.inbound.send(text(CHAT, "and the chorus?")).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while rig.log.params("turn/start").len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("no follow-up turn/start in time");
    assert_eq!(rig.log.params("turn/start")[1]["threadId"], "th1", "the default must reuse the current thread after silence");
    assert_eq!(rig.log.params("thread/start").len(), 1);
}

/// A message after a long silence starts a new thread and says how to go back; `/use 2` does.
#[tokio::test]
async fn a_message_after_a_long_silence_starts_a_new_thread() {
    // The silence is measured on the test's own clock: a stalled machine adds none.
    let now = Arc::new(AtomicU64::new(1_000_000));
    let clock = now.clone();
    let mut rig = rig_built(
        "silence",
        default_script(),
        Box::new(|| false),
        |config| config.settings.new_thread_after = Some(Duration::from_millis(300)),
        |hub| hub.with_silence_clock(Box::new(move || clock.load(Ordering::SeqCst))),
    );
    rig.inbound.send(text(CHAT, "about a song")).unwrap();
    complete_turn(&mut rig, "th1", 1).await;
    // The test machine stalls for longer than the gap.
    tokio::time::sleep(Duration::from_millis(400)).await;
    // Soon after on the hub's clock: the same thread.
    rig.inbound.send(text(CHAT, "and the chorus?")).unwrap();
    complete_turn(&mut rig, "th1", 2).await;
    assert_eq!(rig.log.params("thread/start").len(), 1);
    now.fetch_add(400, Ordering::SeqCst);
    while rig.telegram.try_recv().is_ok() {}
    rig.inbound.send(text(CHAT, "compare it with a Dyson")).unwrap();
    let notice = next_settled(&mut rig.telegram).await;
    let Outbound::Notice { text: line, .. } = notice else { panic!("{notice:?}") };
    assert!(line.starts_with("New thread (the last message was") && line.ends_with("; /use 2 to go back."), "{line}");
    complete_turn(&mut rig, "th2", 3).await;
    assert_eq!(rig.log.params("thread/start").len(), 2);
    let threads = ragon_chat::store::Threads::load(&rig.dir);
    assert_eq!(threads.chats[CHAT].current.as_deref(), Some("th2"));
    assert_eq!(threads.chats[CHAT].recent[1].id, "th1");
}

/// one morning: one answer ran sixteen minutes. Past its time the agent is told to
/// answer now; still running, it is interrupted and a final turn asks for the answer with no tools;
/// that one out of time too, the user gets what it wrote and a line saying so.
#[tokio::test]
async fn an_answer_past_its_time_is_steered_then_interrupted_then_given_a_final_turn() {
    let mut rig = rig("bounds", default_script(), false, |config| {
        config.settings.answer_budget = Some(Duration::from_millis(200));
        config.grace = Duration::from_millis(1_000);
        config.final_budget = Duration::from_millis(600);
    });
    rig.inbound.send(text(CHAT, "compare these two purifiers")).unwrap();
    settle().await;
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "w", "delta": "Checking the pages" }))).unwrap();
    tokio::time::sleep(Duration::from_millis(620)).await;
    let steer = rig.log.params("turn/steer");
    assert_eq!(steer.len(), 1, "{:?}", rig.log.methods());
    assert!(steer[0]["input"][0]["text"].as_str().unwrap().contains("Stop now: run no more tools"));
    assert!(rig.log.params("turn/interrupt").is_empty());
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(rig.log.params("turn/interrupt").len(), 1);
    let Outbound::Notice { text: line, .. } = next_settled(&mut rig.telegram).await else { panic!() };
    assert!(line.starts_with("This is taking too long (this answer has taken"), "{line}");
    // The interrupted turn ends: what it wrote is kept, marked, then a final turn; no "Stopped.".
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "interrupted", "items": [] } }))).unwrap();
    let cut = loop {
        if let Outbound::Message { markdown, .. } = next_settled(&mut rig.telegram).await {
            break markdown;
        }
    };
    assert!(cut.starts_with("Checking the pages\n\n_(cut off: this answer has taken"), "{cut}");
    settle().await;
    let starts = rig.log.params("turn/start");
    assert_eq!(starts.len(), 2);
    assert!(starts[1]["input"][0]["text"].as_str().unwrap().contains("without running any tool"));
    // The final turn writes a little, then runs out too.
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "The first one is quieter" }))).unwrap();
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    assert_eq!(rig.log.params("turn/interrupt").len(), 2);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "interrupted", "items": [] } }))).unwrap();
    let mut outs = Vec::new();
    for _ in 0..3 {
        outs.push(next_settled(&mut rig.telegram).await);
    }
    assert!(outs.contains(&Outbound::Message { chat: CHAT.into(), markdown: "The first one is quieter".into() }), "{outs:?}");
    assert!(outs.contains(&Outbound::Notice { chat: CHAT.into(), text: ragon_chat::limits::GAVE_UP.into() }), "{outs:?}");
    assert!(!outs.iter().any(|o| matches!(o, Outbound::Notice { text, .. } if text == "Stopped.")));
}

/// What the app-server says of a turn's place in the primary's queue; `None` once it has a seat.
fn placed(thread: &str, turn: &str, place: Option<u64>) -> Value {
    let error = match place {
        Some(place) => json!({ "message": format!("You are number {place} in the queue"), "codexErrorInfo": "serverOverloaded" }),
        None => json!({ "message": "Working" }),
    };
    event("error", json!({ "threadId": thread, "turnId": turn, "willRetry": true, "error": error }))
}

/// The notices that came so far.
fn notices(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Vec<String> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|out| match out {
            Outbound::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// Tracker #5776: one "Still working" message with the place, none for a turn that does not wait or
/// already writes, and none in KakaoTalk, which says so itself.
#[tokio::test]
async fn a_queued_turn_tells_its_place_once() {
    let mut rig = rig("queue-place", default_script(), false, |config| {
        config.settings.answer_budget = None;
        config.place_after = Duration::from_millis(700);
        config.adapter_answer.insert("kakao".to_string(), Duration::from_secs(60));
    });
    rig.inbound.send(text(CHAT, "a queued question")).unwrap();
    rig.log.wait_for("turn/start", 1).await;
    rig.inbound.send(text("kakao:fixture-sender", "another one")).unwrap();
    rig.log.wait_for("turn/start", 2).await;
    for (thread, turn, place) in [("th1", "tu1", 4), ("th1", "tu1", 2), ("th1", "old", 9), ("th2", "tu1", 5)] {
        rig.events.send(placed(thread, turn, Some(place))).unwrap();
    }
    settle().await;
    assert!(notices(&mut rig.telegram).is_empty(), "not before its time");
    let Outbound::Notice { text: told, .. } = next_settled(&mut rig.telegram).await else {
        panic!("missing the queue notice");
    };
    assert!(told.starts_with("Still working (") && told.ends_with("): You are number 2 in the queue"), "{told:?}");
    rig.events.send(placed("th1", "tu1", Some(1))).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(notices(&mut rig.telegram).is_empty(), "never a second one");
    assert!(notices(&mut rig.kakao).is_empty());
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    notices(&mut rig.telegram);
    // Seated in time, or writing: nothing is said.
    for (n, ends) in [placed("th1", "tu1", None), event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "It is" }))].into_iter().enumerate() {
        rig.inbound.send(text(CHAT, "again")).unwrap();
        rig.log.wait_for("turn/start", n + 3).await;
        rig.events.send(placed("th1", "tu1", Some(3))).unwrap();
        rig.events.send(ends).unwrap();
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        assert!(notices(&mut rig.telegram).is_empty());
        rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
        settle().await;
        notices(&mut rig.telegram);
    }
}

/// Tracker #5776: the final turn's time does not run while the primary says that it waits.
#[tokio::test]
async fn queued_final_summary_reports_place_and_keeps_budget() {
    let mut rig = rig("queue-final", default_script(), false, |config| {
        config.settings.answer_budget = Some(Duration::from_millis(100));
        config.grace = Duration::from_millis(100);
        config.final_budget = Duration::from_millis(800);
        config.place_after = Duration::from_millis(300);
    });
    rig.inbound.send(text(CHAT, "compare these two purifiers")).unwrap();
    rig.log.wait_for("turn/interrupt", 1).await;
    assert_eq!(rig.log.params("turn/interrupt").len(), 1);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "interrupted", "items": [] } }))).unwrap();
    rig.log.wait_for("turn/start", 2).await;
    assert_eq!(rig.log.params("turn/start").len(), 2, "the final turn");
    notices(&mut rig.telegram);
    rig.events.send(placed("th1", "tu1", Some(3))).unwrap();
    tokio::time::sleep(Duration::from_millis(1_700)).await;
    assert_eq!(rig.log.params("turn/interrupt").len(), 1, "it still waits for its seat");
    let told = notices(&mut rig.telegram);
    assert!(told.len() == 1 && told[0].ends_with("): You are number 3 in the queue"), "{told:?}");
    rig.events.send(placed("th1", "tu1", None)).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.log.params("turn/interrupt").len(), 1, "its own time starts now");
    rig.log.wait_for("turn/interrupt", 2).await;
    assert_eq!(rig.log.params("turn/interrupt").len(), 2, "and ends");
}

/// KakaoTalk's answer bound is its own and tighter (spec §5.4: the answer, the grace and the final
/// turn must end inside the five-minute callback): a Kakao chat is steered at 200 ms while the
/// shared bound is a minute, and a Telegram chat on the same hub is not.
#[tokio::test]
async fn an_adapters_own_answer_bound_steers_its_chats_only() {
    let mut rig = rig("kakao-bound", default_script(), false, |config| {
        config.settings.answer_budget = Some(Duration::from_secs(60));
        config.adapter_answer.insert("kakao".to_string(), Duration::from_millis(200));
        config.grace = Duration::from_millis(5_000);
    });
    rig.inbound.send(text("kakao:alice", "compare these two purifiers")).unwrap();
    rig.inbound.send(text(CHAT, "and these two kettles")).unwrap();
    settle().await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    let steer = rig.log.params("turn/steer");
    assert_eq!(steer.len(), 1, "{:?}", rig.log.methods());
    assert!(steer[0]["input"][0]["text"].as_str().unwrap().contains("Stop now: run no more tools"));
}

/// KakaoTalk carries the conversation off the machine: `/airgapped on` pauses it by name.
#[tokio::test]
async fn kakao_is_paused_at_the_air_gap_by_name() {
    let mut rig = rig("kakao-airgap", default_script(), true, |_| {});
    rig.inbound.send(text("kakao:alice", "hello")).unwrap();
    let Outbound::Notice { text: line, .. } = next_settled(&mut rig.kakao).await else { panic!() };
    assert!(line.contains("so KakaoTalk is paused"), "{line}");
    assert!(rig.log.params("turn/start").is_empty());
}

/// A `ragon web` from before the phone prompt refuses `chat`: the thread is an Ask thread anyway.
#[tokio::test]
async fn an_older_ragon_web_without_the_chat_prompt_gets_ask() {
    let threads = Arc::new(Mutex::new(0u32));
    let script: Script = Arc::new(move |method, params| match method {
        "thread/start" if params["prompt"] == "chat" => Err("no prompt named \"chat\" may be chosen here; named prompts: ask, default".to_string()),
        "thread/start" => {
            *threads.lock().unwrap() += 1;
            Ok(json!({ "thread": { "id": "th1" } }))
        }
        "turn/start" => Ok(json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } })),
        _ => Ok(json!({})),
    });
    let rig = rig("oldweb", script, false, |_| {});
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    settle().await;
    let starts = rig.log.params("thread/start");
    assert_eq!(starts, vec![json!({ "prompt": "chat", "windowTools": ["automation_update"] }), json!({ "prompt": "ask" })]);
    assert_eq!(rig.log.params("turn/start").len(), 1);
}

/// The model answered, called a tool, then said only "the answer above stands": the phone gets the
/// answer, not the pointer alone.
#[tokio::test]
async fn a_short_last_word_after_a_longer_answer_brings_the_answer_with_it() {
    let mut rig = rig("above", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "which purifier is quieter?")).unwrap();
    settle().await;
    let answer = format!(
        "The Levoit is quieter: 24 dB on its night setting against 30 dB for the other one, and it keeps the HEPA 13 filter. {} [1]\n\n[1] Product page — https://example.com/p",
        "Both run all day; the Levoit's filter lasts longer between changes and its fan is rated for continuous use. ".repeat(3)
    );
    let items = json!([
        { "type": "agentMessage", "id": "m0", "text": "I'll check both product pages first.", "phase": "commentary" },
        { "type": "agentMessage", "id": "m1", "text": answer },
        { "type": "commandExecution", "id": "c1", "command": "ragon-search x" },
        { "type": "agentMessage", "id": "m2", "text": "The answer above stands.", "phase": "final_answer" }
    ]);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": items } }))).unwrap();
    loop {
        if let Outbound::Message { markdown, .. } = next_settled(&mut rig.telegram).await {
            assert_eq!(markdown, format!("{answer}\n\nThe answer above stands."));
            break;
        }
    }
    // A short final after short chatter is sent as it is.
    rig.inbound.send(text(CHAT, "and the price?")).unwrap();
    settle().await;
    let items = json!([
        { "type": "agentMessage", "id": "m3", "text": "Let me look the price up on the page." },
        { "type": "agentMessage", "id": "m4", "text": "It costs 199 euros [1].", "phase": "final_answer" }
    ]);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": items } }))).unwrap();
    loop {
        if let Outbound::Message { markdown, .. } = next_settled(&mut rig.telegram).await {
            assert_eq!(markdown, "It costs 199 euros [1].");
            break;
        }
    }
}

/// The stop button keeps what was written (MOONSHOT D9): sent as a message marked stopped, not
/// left in a draft that vanishes.
#[tokio::test]
async fn a_stopped_answer_is_kept_as_a_message_marked_stopped() {
    let mut rig = rig("keep", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "write a long poem")).unwrap();
    settle().await;
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "Roses are red" }))).unwrap();
    rig.inbound.send(Inbound::Stop { chat: CHAT.into() }).unwrap();
    settle().await;
    assert_eq!(rig.log.params("turn/interrupt").len(), 1);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "interrupted", "items": [] } }))).unwrap();
    let mut outs = Vec::new();
    loop {
        let out = next_settled(&mut rig.telegram).await;
        let message = matches!(out, Outbound::Message { .. });
        outs.push(out);
        if message {
            break;
        }
    }
    assert!(outs.contains(&Outbound::Message { chat: CHAT.into(), markdown: "Roses are red\n\n_(stopped)_".into() }), "{outs:?}");
    settle().await;
    assert!(rig.telegram.try_recv().is_err(), "no separate Stopped. line");
}

/// Topics (MOONSHOT §3.1): each topic is a thread of its own, named after its first message, with
/// no gap rule inside it; /threads lists the topics.
#[tokio::test]
async fn each_topic_is_its_own_thread_and_is_named_after_its_first_message() {
    let mut rig = rig("topics", default_script(), false, |config| {
        config.settings.new_thread_after = Some(Duration::from_millis(1));
    });
    rig.inbound.send(text("telegram:7/5", "Which purifier is quieter?")).unwrap();
    settle().await;
    assert_eq!(ragon_chat::store::last_topic(&rig.dir, 7), Some(5));
    assert_eq!(next(&mut rig.telegram).await, Outbound::ThreadNamed { chat: "telegram:7/5".into(), name: "Which purifier is quieter?".into() });
    rig.inbound.send(text("telegram:7/6", "A song")).unwrap();
    settle().await;
    assert_eq!(ragon_chat::store::last_topic(&rig.dir, 7), Some(6));
    // Topic 5's answer finishes after topic 6 was asked in: topic 5 is now the last used topic.
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    settle().await;
    assert_eq!(ragon_chat::store::last_topic(&rig.dir, 7), Some(5));
    rig.events.send(event("turn/completed", json!({ "threadId": "th2", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(ragon_chat::store::last_topic(&rig.dir, 7), Some(6));
    // Long after, inside the first topic: the same thread, no "New thread" line.
    rig.inbound.send(text("telegram:7/5", "and the price?")).unwrap();
    settle().await;
    assert_eq!(ragon_chat::store::last_topic(&rig.dir, 7), Some(5));
    assert_eq!(rig.log.params("thread/start").len(), 2);
    assert_eq!(rig.log.params("turn/start")[2]["threadId"], "th1");
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    settle().await;
    while rig.telegram.try_recv().is_ok() {}
    rig.inbound.send(text("telegram:7/5", "/threads")).unwrap();
    let list = loop {
        if let Outbound::Notice { text, .. } = next_settled(&mut rig.telegram).await
            && text.contains("topic")
        {
            break text;
        }
    };
    assert!(list.contains("• A song") && list.contains("• Which purifier is quieter? (this topic)") && list.contains("open a topic"), "{list}");
}

/// A button press naming an approval the hub never issued is ignored (MOONSHOT §3.2).
#[tokio::test]
async fn a_forged_approval_nonce_is_ignored() {
    let mut rig = rig("forged", default_script(), false, |_| {});
    let (id, _, _) = open_approval(&mut rig, "item/commandExecution/requestApproval", json!({ "command": "ls" })).await;
    assert_eq!(id.len(), 16);
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: "0000000000000001".into(), choice: 0 }).unwrap();
    settle().await;
    assert!(rig.log.responses.lock().unwrap().is_empty());
    assert!(rig.telegram.try_recv().is_err(), "not even a reply");
}

fn voice(chat: &str, caption: &str, heard: &str) -> Inbound {
    let attachments = vec![ragon_chat::attachments::Media { name: "voice.ogg".to_string(), mime: "audio/ogg".to_string(), bytes: heard.as_bytes().to_vec() }];
    Inbound::Media { chat: chat.to_string(), text: caption.to_string(), attachments, dropped: vec![] }
}

/// A voice message is transcribed on the node, the text said back ("Heard: …"), and asked
/// (MOONSHOT §3.4); a failed transcription says so and asks nothing.
#[tokio::test]
async fn a_voice_message_is_heard_echoed_and_answered_and_a_failure_is_said() {
    let mut rig = rig("voice", default_script(), false, |_| {});
    rig.inbound.send(voice(CHAT, "", "which purifier is quieter")).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::Notice { chat: CHAT.into(), text: "Heard: which purifier is quieter".into() });
    settle().await;
    assert_eq!(rig.log.params("transcribe")[0]["media"], "audio/ogg");
    assert_eq!(rig.log.params("turn/start")[0]["input"][0]["text"], "which purifier is quieter");
    assert!(rig.log.params("upload").is_empty(), "a recording is not uploaded");
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    settle().await;
    while rig.telegram.try_recv().is_ok() {}
    rig.inbound.send(voice(CHAT, "", "silence")).unwrap();
    let Outbound::Notice { text: line, .. } = next_settled(&mut rig.telegram).await else { panic!() };
    assert!(line.starts_with("I couldn't transcribe the voice message (Speech-to-text is not running"), "{line}");
    settle().await;
    assert_eq!(rig.log.params("turn/start").len(), 1, "nothing asked");
}

/// Files back (MOONSHOT §3.7): a file the agent made and named in its answer is offered and sent
/// only when the user says so; one it did not name is not offered; one too large is named and kept.
#[tokio::test]
async fn a_file_the_agent_made_and_named_is_offered_and_sent_only_when_asked() {
    let mut rig = rig("files", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "compare them in a table")).unwrap();
    settle().await;
    let items = json!([{ "type": "agentMessage", "id": "m", "text": "The table is in report.md; huge.bin has the raw data.", "phase": "final_answer" }]);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": items } }))).unwrap();
    let mut outs = Vec::new();
    let offer = loop {
        let out = next_settled(&mut rig.telegram).await;
        if let Outbound::Approval { id, text, options, .. } = &out {
            break (id.clone(), text.clone(), options.clone());
        }
        outs.push(out);
    };
    assert_eq!(offer.1, "Ragon made report.md (2 KB). Send it here?");
    assert_eq!(offer.2, vec!["Send it".to_string(), "No".to_string()]);
    outs.push(next_settled(&mut rig.telegram).await);
    assert!(outs.iter().any(|o| matches!(o, Outbound::Notice { text, .. } if text.contains("huge.bin") && text.contains("stays in the thread's folder"))), "{outs:?}");
    assert!(!rig.log.params("madeFile").iter().any(|_| true), "nothing sent before the press");
    // "yes" sends it (the newest open offer); scratch.py was never named, so never offered.
    rig.inbound.send(text(CHAT, "yes")).unwrap();
    let mut sent = None;
    for _ in 0..4 {
        if let Outbound::File { name, bytes, .. } = next_settled(&mut rig.telegram).await {
            sent = Some((name, bytes));
            break;
        }
    }
    assert_eq!(sent, Some(("report.md".to_string(), b"BYTES:report.md".to_vec())));
    assert!(rig.log.responses.lock().unwrap().is_empty(), "the agent is not answered for the bridge's own question");
}

/// Desk work from the phone (DESK_WORK DK-7, row DW6): `/desk` starts a thread with the desk prompt
/// and no folder (the phone names none), the task goes in as a turn, the file the answer names is
/// offered, and it is sent only when the user presses "Send it".
#[tokio::test]
async fn a_desk_task_round_trips_its_request_and_the_file_it_made() {
    let mut disabled = rig("desk-disabled", default_script(), false, |_| {});
    disabled.inbound.send(text(CHAT, "/desk make a one-page summary")).unwrap();
    settle().await;
    assert!(disabled.log.params("thread/start").is_empty());

    let mut rig = rig("desk-round", default_script(), false, |cfg| cfg.settings.desk_work = true);
    rig.inbound.send(text(CHAT, "/desk make a one-page summary of notes.docx")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("thread/start"), vec![json!({ "prompt": "desk-work" })], "no cwd, no sandbox: the primary decides where it works");
    let turns = rig.log.params("turn/start");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["threadId"], "th1");
    assert_eq!(turns[0]["input"][0]["text"], "make a one-page summary of notes.docx");
    let items = json!([{ "type": "agentMessage", "id": "m", "text": "The summary is in report.md.", "phase": "final_answer" }]);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": items } }))).unwrap();
    let offer = loop {
        if let Outbound::Approval { id, text, .. } = next_settled(&mut rig.telegram).await {
            break (id, text);
        }
    };
    assert_eq!(offer.1, "Ragon made report.md (2 KB). Send it here?");
    assert!(rig.log.params("madeFile").is_empty(), "nothing is sent before the press");
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: offer.0, choice: 0 }).unwrap();
    let mut sent = None;
    for _ in 0..4 {
        if let Outbound::File { name, bytes, .. } = next_settled(&mut rig.telegram).await {
            sent = Some((name, bytes));
            break;
        }
    }
    assert_eq!(sent, Some(("report.md".to_string(), b"BYTES:report.md".to_vec())));
}

/// A declined offer, and one nobody answers, send nothing.
#[tokio::test]
async fn a_desk_file_is_not_sent_when_declined_or_unanswered() {
    for (tag, decline) in [("desk-no", true), ("desk-silent", false)] {
        let mut rig = rig(tag, default_script(), false, |config| {
            config.approval_timeout = Duration::from_millis(300);
            config.settings.desk_work = true;
        });
        rig.inbound.send(text(CHAT, "/desk summarise notes.docx")).unwrap();
        settle().await;
        let items = json!([{ "type": "agentMessage", "id": "m", "text": "Done: report.md.", "phase": "final_answer" }]);
        rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": items } }))).unwrap();
        let id = loop {
            if let Outbound::Approval { id, .. } = next_settled(&mut rig.telegram).await {
                break id;
            }
        };
        if decline {
            rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 1 }).unwrap();
        } else {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            rig.inbound.send(text(CHAT, "yes")).unwrap();
        }
        settle().await;
        while let Ok(out) = rig.telegram.try_recv() {
            assert!(!matches!(out, Outbound::File { .. }), "{tag}: {out:?}");
        }
        assert!(rig.log.params("madeFile").is_empty(), "{tag}");
    }
}

/// With no usable desk folder `ragon web` refuses the start, and the phone reads that sentence:
/// no turn, and no other thread (no Ask scratch folder) takes the task instead.
#[tokio::test]
async fn a_desk_task_with_no_folder_is_refused_and_falls_back_to_nothing() {
    let script: Script = Arc::new(|method, params| match method {
        "thread/start" if params["prompt"] == "desk-work" => Err("No desk folder is chosen on the primary.".to_string()),
        "thread/start" => Ok(json!({ "thread": { "id": "other" } })),
        _ => Ok(json!({})),
    });
    let mut rig = rig("desk-nofolder", script, false, |cfg| cfg.settings.desk_work = true);
    rig.inbound.send(text(CHAT, "/desk summarise notes.docx")).unwrap();
    let notice = notice_containing(&mut rig.telegram, "Desk work did not start").await;
    assert!(notice.contains("No desk folder is chosen"), "{notice}");
    settle().await;
    assert_eq!(rig.log.params("thread/start"), vec![json!({ "prompt": "desk-work" })]);
    assert!(rig.log.params("turn/start").is_empty());
}

/// At `/airgapped on` nothing starts (the result could not be sent back), and a bare `/desk` only
/// says what to type.
#[tokio::test]
async fn a_desk_task_is_not_started_at_air_gap_on_or_without_a_task() {
    let mut rig = rig("desk-airgap", default_script(), true, |cfg| cfg.settings.desk_work = true);
    rig.inbound.send(text("matrix:!r:x", "/desk summarise notes.docx")).unwrap();
    let notice = notice_containing(&mut rig.matrix, "air gap is on").await;
    assert!(notice.contains("desk work"), "{notice}");
    let mut rig2 = rig_with("desk-empty", default_script(), Box::new(|| false), |cfg| cfg.settings.desk_work = true);
    rig2.inbound.send(text(CHAT, "/desk")).unwrap();
    notice_containing(&mut rig2.telegram, "Say the task").await;
    settle().await;
    assert!(rig.log.params("thread/start").is_empty() && rig2.log.params("thread/start").is_empty());
}

#[tokio::test]
async fn no_file_is_offered_at_air_gap_on() {
    let mut rig = rig("files-airgap", default_script(), true, |_| {});
    rig.inbound.send(text("matrix:!r:x", "make a report")).unwrap();
    settle().await;
    let items = json!([{ "type": "agentMessage", "id": "m", "text": "Done: report.md.", "phase": "final_answer" }]);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": items } }))).unwrap();
    settle().await;
    assert!(rig.log.params("madeFiles").is_empty());
    while let Ok(out) = rig.matrix.try_recv() {
        assert!(!matches!(out, Outbound::Approval { .. }), "{out:?}");
    }
}

/// CHAT §3: the air gap is read at every message, not only once a minute, and again before an
/// offered file leaves for an off-node messenger.
#[tokio::test]
async fn the_air_gap_is_read_at_every_message_and_before_a_file_is_sent() {
    let gap = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read = gap.clone();
    let mut rig = rig_with("airgap-flip", default_script(), Box::new(move || read.load(std::sync::atomic::Ordering::SeqCst)), |_| {});
    rig.inbound.send(text(CHAT, "make a report")).unwrap();
    settle().await;
    let items = json!([{ "type": "agentMessage", "id": "m", "text": "Done: report.md.", "phase": "final_answer" }]);
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": items } }))).unwrap();
    let id = loop {
        if let Outbound::Approval { id, .. } = next_settled(&mut rig.telegram).await {
            break id;
        }
    };
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.inbound.send(text(CHAT, "and another")).unwrap();
    let notice = next_settled(&mut rig.telegram).await;
    assert!(matches!(notice, Outbound::Notice { ref text, .. } if text.contains("air gap is on")), "{notice:?}");
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 0 }).unwrap();
    settle().await;
    assert_eq!(rig.log.params("turn/start").len(), 1, "nothing relayed with the gap on");
    assert!(rig.log.params("madeFile").is_empty(), "no file leaves with the gap on");
    while let Ok(out) = rig.telegram.try_recv() {
        assert!(!matches!(out, Outbound::File { .. }), "{out:?}");
    }
}

/// A rig whose air gap the test switches.
fn switched(tag: &str, script: Script, tweak: impl FnOnce(&mut HubConfig)) -> (Rig, Arc<std::sync::atomic::AtomicBool>) {
    let gap = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read = gap.clone();
    (rig_with(tag, script, Box::new(move || read.load(std::sync::atomic::Ordering::SeqCst)), tweak), gap)
}

fn wrote(item: &str, words: &str) -> Value {
    event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": item, "delta": words }))
}

fn ended(status: &str, words: &str) -> Value {
    let items = if words.is_empty() { json!([]) } else { json!([{ "type": "agentMessage", "id": "m", "text": words, "phase": "final_answer" }]) };
    event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": status, "items": items } }))
}

/// Everything the messenger was given by now.
async fn given(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Vec<Outbound> {
    tokio::time::sleep(Duration::from_millis(400)).await;
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

fn withheld_from(chat: &str) -> Vec<Outbound> {
    vec![Outbound::TurnEnded { chat: chat.into() }, Outbound::Notice { chat: chat.into(), text: ragon_chat::hub::airgap_withheld(ragon_chat::hub::adapter_of(chat)) }]
}

/// The air gap switched on while an answer is written (#494): its messenger gets one line and
/// nothing more of it, with no message from the chat in between.
#[tokio::test]
async fn an_answer_stops_reaching_its_messenger_when_the_air_gap_comes_on() {
    for chat in ["telegram:7", "discord:7", "kakao:alice"] {
        let (mut rig, gap) = switched(&format!("gap-mid-{}", &chat[..5]), default_script(), |_| {});
        let out = match chat {
            "telegram:7" => &mut rig.telegram,
            "discord:7" => &mut rig.discord,
            _ => &mut rig.kakao,
        };
        rig.inbound.send(text(chat, "write a report")).unwrap();
        settle().await;
        rig.events.send(wrote("a", "The first part")).unwrap();
        let before = given(out).await;
        assert!(before.contains(&Outbound::Draft { chat: chat.into(), text: "The first part".into() }), "{before:?}");

        gap.store(true, std::sync::atomic::Ordering::SeqCst);
        rig.events.send(wrote("a", " and the secret part")).unwrap();
        assert_eq!(given(out).await, withheld_from(chat), "{chat}: told once, while it still runs");
        rig.events.send(wrote("a", " and more")).unwrap();
        rig.events.send(ended("completed", "All of it: report.md.")).unwrap();
        assert_eq!(given(out).await, vec![], "{chat}: nothing of the answer, no file offer, no second line");
        assert!(rig.log.params("turn/interrupt").is_empty(), "the answer is still finished on the machine");
    }
}

/// The end is checked by itself, not at the next tick: every way a turn ends stays here.
#[tokio::test]
async fn no_end_of_an_answer_leaves_when_the_air_gap_came_on_just_before_it() {
    for (tag, status, words) in [("done", "completed", "The answer."), ("stop", "interrupted", "Half of it"), ("fail", "failed", "Half of it"), ("bare", "interrupted", "")] {
        let (mut rig, gap) = switched(&format!("gap-end-{tag}"), default_script(), |_| {});
        rig.inbound.send(text(CHAT, "write a report")).unwrap();
        given(&mut rig.telegram).await;
        gap.store(true, std::sync::atomic::Ordering::SeqCst);
        rig.events.send(ended(status, words)).unwrap();
        assert_eq!(given(&mut rig.telegram).await, withheld_from(CHAT), "{status}");
    }
}

#[tokio::test]
async fn an_answer_cut_off_by_its_bounds_gets_no_final_turn_with_the_air_gap_on() {
    let (mut rig, gap) = switched("gap-bounds", default_script(), |config| {
        config.settings.answer_budget = Some(Duration::from_millis(500));
        config.grace = Duration::from_millis(10);
    });
    rig.inbound.send(text(CHAT, "compare these")).unwrap();
    settle().await;
    rig.events.send(wrote("a", "Checking")).unwrap();
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut outs = given(&mut rig.telegram).await;
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert_eq!(rig.log.params("turn/interrupt").len(), 1);
    rig.events.send(ended("interrupted", "")).unwrap();
    outs.extend(given(&mut rig.telegram).await);
    outs.retain(|out| !matches!(out, Outbound::Draft { .. }));
    assert_eq!(outs, withheld_from(CHAT), "no cut-off text and no line about its time");
    assert_eq!(rig.log.params("turn/start").len(), 1);
}

#[tokio::test]
async fn matrix_gets_its_answer_when_the_air_gap_comes_on_while_it_is_written() {
    let (mut rig, gap) = switched("gap-matrix", default_script(), |_| {});
    rig.inbound.send(text("matrix:!r:x", "write a report")).unwrap();
    settle().await;
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.events.send(ended("completed", "The answer.")).unwrap();
    let outs = given(&mut rig.matrix).await;
    assert!(outs.contains(&Outbound::Message { chat: "matrix:!r:x".into(), markdown: "The answer.".into() }), "{outs:?}");
}

/// The air gap off again does not bring the withheld answer back; a message sent then is not added
/// to it either, but gets an answer of its own.
#[tokio::test]
async fn a_withheld_answer_stays_withheld_and_the_next_message_gets_its_own() {
    let (mut rig, gap) = switched("gap-back", default_script(), |_| {});
    rig.inbound.send(text(CHAT, "write a report")).unwrap();
    given(&mut rig.telegram).await;
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(given(&mut rig.telegram).await, withheld_from(CHAT));
    gap.store(false, std::sync::atomic::Ordering::SeqCst);
    rig.inbound.send(text(CHAT, "and the weather?")).unwrap();
    rig.events.send(wrote("a", "the secret part")).unwrap();
    let outs = given(&mut rig.telegram).await;
    assert!(matches!(&outs[..], [Outbound::Notice { text, .. }] if text.starts_with("Noted:")), "{outs:?}");
    assert!(rig.log.params("turn/steer").is_empty());
    rig.events.send(ended("completed", "The secret answer.")).unwrap();
    assert_eq!(given(&mut rig.telegram).await, vec![Outbound::Draft { chat: CHAT.into(), text: String::new() }], "the next turn starts");
    assert_eq!(rig.log.params("turn/start")[1]["input"][0]["text"], "and the weather?");
    rig.events.send(ended("completed", "Sunny.")).unwrap();
    assert!(given(&mut rig.telegram).await.contains(&Outbound::Message { chat: CHAT.into(), markdown: "Sunny.".into() }));
}

/// A message that waited for the running answer starts nothing once the air gap is on.
#[tokio::test]
async fn a_waiting_message_starts_nothing_when_the_air_gap_came_on() {
    let script: Script = {
        let base = default_script();
        Arc::new(move |method, params| if method == "turn/steer" { Err("no".to_string()) } else { base(method, params) })
    };
    let (mut rig, gap) = switched("gap-wait", script, |_| {});
    rig.inbound.send(text(CHAT, "write a report")).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "and another")).unwrap();
    given(&mut rig.telegram).await;
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.events.send(ended("completed", "The answer.")).unwrap();
    let mut told = withheld_from(CHAT);
    told.push(Outbound::Notice { chat: CHAT.into(), text: ragon_chat::hub::airgap_pause("telegram") });
    assert_eq!(given(&mut rig.telegram).await, told);
    assert_eq!(rig.log.params("turn/start").len(), 1);
}

/// What the agent asks carries its commands and files: with the air gap on it is refused at once
/// and not shown.
#[tokio::test]
async fn a_request_of_a_running_answer_is_refused_unseen_with_the_air_gap_on() {
    for (n, (method, refusal)) in [
        ("item/commandExecution/requestApproval", json!({ "decision": "decline" })),
        ("item/fileChange/requestApproval", json!({ "decision": "decline" })),
        ("item/permissions/requestApproval", json!({ "permissions": {}, "scope": "turn" })),
        ("item/tool/requestUserInput", json!({ "answers": {} })),
    ]
    .into_iter()
    .enumerate()
    {
        let (mut rig, gap) = switched(&format!("gap-ask-{n}"), default_script(), |_| {});
        rig.inbound.send(text(CHAT, "write a report")).unwrap();
        given(&mut rig.telegram).await;
        gap.store(true, std::sync::atomic::Ordering::SeqCst);
        let params = json!({ "threadId": "th1", "turnId": "tu1", "itemId": "c", "command": "cat secret.txt", "questions": [{ "id": "q", "question": "secret.txt?" }] });
        rig.events.send(json!({ "id": 9, "method": method, "params": params })).unwrap();
        assert_eq!(given(&mut rig.telegram).await, withheld_from(CHAT), "{method}");
        assert_eq!(*rig.log.responses.lock().unwrap(), vec![(json!(9), refusal)], "{method}");
    }
}

/// `/airgapped on` in the thread itself, or in its folder, while it answers.
#[tokio::test]
async fn an_answer_is_withheld_when_its_own_thread_goes_to_airgapped_on() {
    // Seen while it runs.
    let (mut rig, _) = switched("gap-thread", default_script(), |config| config.thread_airgap_interval = Duration::from_millis(10));
    rig.inbound.send(text(CHAT, "write a report")).unwrap();
    given(&mut rig.telegram).await;
    rig.log.sealed.lock().unwrap().push("th1".to_string());
    tokio::time::sleep(Duration::from_millis(400)).await;
    rig.events.send(wrote("a", "the secret part")).unwrap();
    assert_eq!(given(&mut rig.telegram).await, withheld_from(CHAT));
    // Seen at its end; without an answer about the thread the end is not sent either.
    for (tag, sealed, line) in [("sealed", "th1", "The air gap was turned on"), ("unreadable", "unreadable", "did not say whether this thread is air-gapped")] {
        let (mut rig, _) = switched(&format!("gap-thread-{tag}"), default_script(), |config| config.thread_airgap_interval = Duration::from_secs(60));
        rig.inbound.send(text(CHAT, "write a report")).unwrap();
        given(&mut rig.telegram).await;
        rig.log.sealed.lock().unwrap().push(sealed.to_string());
        rig.events.send(ended("completed", "The answer.")).unwrap();
        let outs = given(&mut rig.telegram).await;
        assert!(matches!(&outs[..], [Outbound::TurnEnded { .. }, Outbound::Notice { text, .. }] if text.contains(line)), "{outs:?}");
    }
}

/// Night Shift from the phone (MOONSHOT §3.5): `/night add` confirms the repository first, the
/// task carries the thread's last exchange, and nothing is queued before the press.
#[tokio::test]
async fn night_add_confirms_first_and_carries_the_threads_context() {
    let base = default_script();
    let script: Script = Arc::new(move |method, params| {
        if method == "thread/turns/list" {
            return Ok(json!({ "data": [{ "id": "tu1", "status": "completed", "items": [
                { "type": "userMessage", "id": "u", "content": [{ "type": "text", "text": "why does the parser drop tabs?" }] },
                { "type": "agentMessage", "id": "a", "text": "Because split_whitespace eats them." }
            ] }] }));
        }
        base(method, params)
    });
    let mut rig = rig("night", script, false, |_| {});
    rig.inbound.send(text(CHAT, "why does the parser drop tabs?")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    settle().await;
    while rig.telegram.try_recv().is_ok() {}
    rig.inbound.send(text(CHAT, "/night add fix it so tabs survive")).unwrap();
    let (id, asked, options) = loop {
        if let Outbound::Approval { id, text, options, .. } = next_settled(&mut rig.telegram).await {
            break (id, text, options);
        }
    };
    assert!(asked.starts_with("Queue this for Night Shift tonight, in app?") && asked.contains("fix it so tabs survive") && asked.contains("split_whitespace"), "{asked}");
    assert_eq!(options, vec!["Queue it".to_string(), "Cancel".to_string()]);
    let adds = |rig: &Rig| rig.log.params("web").into_iter().filter(|w| w["path"] == "/api/night/add").collect::<Vec<_>>();
    assert!(adds(&rig).is_empty(), "nothing queued before the press");
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 0 }).unwrap();
    let line = loop {
        if let Outbound::Notice { text, .. } = next_settled(&mut rig.telegram).await
            && text.starts_with("Queued ")
        {
            break text;
        }
    };
    assert!(line.contains("night/20151021-1300-abc"), "{line}");
    let added = adds(&rig);
    assert_eq!(added[0]["body"]["repo"], "/w/app");
    let task = added[0]["body"]["task"].as_str().unwrap();
    assert!(task.starts_with("fix it so tabs survive\n\nContext, from the phone conversation") && task.contains("Question: why does the parser drop tabs?") && task.contains("Answer: Because split_whitespace"), "{task}");
    // /night status reads the queue.
    rig.inbound.send(text(CHAT, "/night status")).unwrap();
    let status = loop {
        if let Outbound::Notice { text, .. } = next_settled(&mut rig.telegram).await
            && text.starts_with("Night Shift:")
        {
            break text;
        }
    };
    assert!(status.contains("• 20151021-1300-abc — queued [app] Fix the parser"), "{status}");
}

/// In a Telegram group a command carries the bot's name: `/night@Bot status` is `/night status`.
#[tokio::test]
async fn night_with_the_bots_name_reads_its_verb() {
    let mut rig = rig("night-bot", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "/night@RagonBot status")).unwrap();
    let status = loop {
        if let Outbound::Notice { text, .. } = next_settled(&mut rig.telegram).await {
            break text;
        }
    };
    assert!(status.starts_with("Night Shift:"), "{status}");
}

/// The morning report is pushed to Signal and Matrix chats by default, never twice, and the first
/// look after a fresh start sends nothing old.
#[tokio::test(start_paused = true)]
async fn the_morning_report_is_pushed_once_to_the_messengers_named() {
    // Make the first delivery happen after the original 500 ms observation window.
    let interval = Duration::from_millis(600);
    let mut rig = rig("reports", default_script(), false, |config| config.report_interval = interval);
    rig.inbound.send(text("matrix:!r:x", "hello")).unwrap();
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    let report = tokio::time::timeout(interval * 3, async {
        while let Some(out) = rig.matrix.recv().await {
            if let Outbound::Message { markdown, .. } = out {
                return markdown;
            }
        }
        panic!("Matrix closed before the report");
    })
    .await
    .expect("Matrix did not receive the report");
    assert!(report.starts_with("**Night Shift's report** (2015-10-21)") && report.contains("done"));

    tokio::time::sleep(interval * 2).await;
    while let Ok(out) = rig.matrix.try_recv() {
        assert!(!matches!(out, Outbound::Message { .. }), "duplicate Matrix report: {out:?}");
    }
    while let Ok(out) = rig.telegram.try_recv() {
        assert!(!matches!(&out, Outbound::Message { markdown, .. } if markdown.contains("Night Shift's report")), "Telegram only when named");
    }
    assert_eq!(std::fs::read_to_string(rig.dir.join("night-report-seen")).unwrap(), "2015-10-21.md");
}


/// A node with no report yet at the first look still gets the first one pushed when it comes.
#[tokio::test]
async fn the_first_report_is_pushed_when_there_was_none_at_the_first_look() {
    let dir = scratch("reports-none");
    let (agent, mut commands) = AgentHandle::channel();
    let looks = Arc::new(Mutex::new(0u32));
    let counted = looks.clone();
    tokio::spawn(async move {
        let script = default_script();
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    let _ = reply.send(script(&method, &params));
                }
                AgentCommand::Web { path, reply, .. } => {
                    let answer = if path.starts_with("/api/night/reports") {
                        let mut n = counted.lock().unwrap();
                        *n += 1;
                        if *n == 1 {
                            json!({ "reports": [], "latest": null })
                        } else if path.ends_with("after=") {
                            json!({ "reports": [{ "name": "2015-10-22.md", "text": "## app\n- done" }], "latest": "2015-10-22.md" })
                        } else {
                            json!({ "reports": [], "latest": "2015-10-22.md" })
                        }
                    } else {
                        json!({})
                    };
                    let _ = reply.send(Ok(answer));
                }
                _ => {}
            }
        }
    });
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let mut hub = Hub::new(HubConfig::new(dir), agent, Box::new(|| false));
    hub.add_adapter("matrix", out_tx);
    hub.on_inbound(text("matrix:!r:x", "hello")).await;
    hub.push_reports().await;
    hub.push_reports().await;
    hub.push_reports().await;
    let mut pushed = Vec::new();
    while let Ok(out) = out_rx.try_recv() {
        if let Outbound::Message { markdown, .. } = out
            && markdown.contains("Night Shift's report")
        {
            pushed.push(markdown);
        }
    }
    assert_eq!(*looks.lock().unwrap(), 3);
    assert_eq!(pushed.len(), 1, "the first report, once: {pushed:?}");
    assert!(pushed[0].starts_with("**Night Shift's report** (2015-10-22)"), "{pushed:?}");
}

/// Sync's notices go to Signal and Matrix chats by default, once each, nothing old after a fresh
/// start, and never to Telegram unless named.
#[tokio::test]
async fn a_sync_notice_is_passed_on_once_to_the_messengers_named() {
    let mut rig = rig("sync-notices", default_script(), false, |config| config.repo_notice_interval = Duration::from_millis(150));
    rig.inbound.send(text("matrix:!r:x", "hello")).unwrap();
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    settle().await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut passed = Vec::new();
    while let Ok(out) = rig.matrix.try_recv() {
        if let Outbound::Notice { text, .. } = out
            && text.contains("Approval needed")
        {
            passed.push(text);
        }
    }
    assert_eq!(passed, ["Approval needed: Fix the login (open Other devices in Ragon)"]);
    while let Ok(out) = rig.telegram.try_recv() {
        assert!(!matches!(&out, Outbound::Notice { text, .. } if text.contains("Approval needed") || text.contains("Turn finished")), "Telegram only when named");
    }
    assert_eq!(std::fs::read_to_string(rig.dir.join("sync-notice-seen")).unwrap(), "5");
}

#[tokio::test]
async fn a_cloud_task_notice_is_passed_on_once_through_the_bridge_outbound_path() {
    let mut rig = rig("cloud-task-notices", default_script(), false, |config| {
        let _ = std::fs::create_dir_all(&config.dir);
        std::fs::write(config.dir.join("sync-notice-seen"), "10").unwrap();
        config.repo_notice_interval = Duration::from_millis(150);
    });
    rig.inbound.send(text("matrix:!r:x", "hello")).unwrap();
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    settle().await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut passed = Vec::new();
    while let Ok(out) = rig.matrix.try_recv() {
        if let Outbound::Notice { text, .. } = out
            && text.contains("Cloud task done")
        {
            passed.push(text);
        }
    }
    assert_eq!(
        passed,
        ["Cloud task done: acme (task_1) · open (open Other devices in Ragon)"]
    );
    while let Ok(out) = rig.telegram.try_recv() {
        assert!(!matches!(&out, Outbound::Notice { text, .. } if text.contains("Cloud task done")));
    }
    assert_eq!(std::fs::read_to_string(rig.dir.join("sync-notice-seen")).unwrap(), "11");
}

/// Pending Mini App launch-pair requests (`GET /api/telegram/pending-pairs`, CHAT_REPOS §12.1 G2)
/// prompt the paired Telegram user once with the 6-digit code and Approve/Decline options, ignore
/// forged or reused nonces, and call `/api/telegram/pending-pairs/approve` only when approved.
#[tokio::test]
async fn a_pending_mini_app_launch_pair_is_prompted_once_and_approved_only_by_its_nonce() {
    let mut rig = rig("launch-pair", default_script(), false, |config| config.pair_interval = Duration::from_millis(80));
    tokio::time::sleep(Duration::from_millis(250)).await;
    let mut prompts = Vec::new();
    while let Ok(out) = rig.telegram.try_recv() {
        if let Outbound::Approval { chat, id, text, options } = out {
            prompts.push((chat, id, text, options));
        }
    }
    assert_eq!(prompts.len(), 1, "prompted once per request id: {prompts:?}");
    let (chat, nonce, prompt_text, options) = &prompts[0];
    assert_eq!(chat, CHAT);
    assert_eq!(prompt_text, "A Mini App on a new device asks to pair (code 482 913).");
    assert_eq!(options, &["Approve".to_string(), "Decline".to_string()]);

    // Plain chat text ("yes", "approve", "1") never approves a LaunchPair; only the callback nonce does.
    for word in ["yes", "approve", "1"] {
        rig.inbound.send(text(CHAT, word)).unwrap();
        settle().await;
    }
    while rig.telegram.try_recv().is_ok() {}

    // A forged nonce is ignored and approves nothing.
    rig.inbound
        .send(Inbound::Answer { chat: CHAT.into(), approval: "deadbeef00000000".into(), choice: 0 })
        .unwrap();
    settle().await;
    let approved_calls = || {
        rig.log
            .params("web")
            .into_iter()
            .filter(|p| p["path"] == "/api/telegram/pending-pairs/approve")
            .collect::<Vec<_>>()
    };
    assert!(approved_calls().is_empty(), "plain text or forged nonce must not approve");

    // Pressing Approve with the issued nonce (even from a topic chat key `telegram:7/10`) approves once.
    rig.inbound
        .send(Inbound::Answer { chat: "telegram:7/10".into(), approval: nonce.clone(), choice: 0 })
        .unwrap();
    let closed = next_settled(&mut rig.telegram).await;
    assert_eq!(
        closed,
        Outbound::ApprovalClosed { chat: CHAT.into(), id: nonce.clone(), outcome: "Approved.".into() }
    );
    settle().await;
    let calls = approved_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["body"]["id"], "pair-req-1");

    // Reusing the same nonce after it closed does not approve again.
    rig.inbound
        .send(Inbound::Answer { chat: CHAT.into(), approval: nonce.clone(), choice: 0 })
        .unwrap();
    let notice = next_settled(&mut rig.telegram).await;
    assert_eq!(notice, Outbound::Notice { chat: CHAT.into(), text: "That request is no longer open.".into() });
    settle().await;
    assert_eq!(approved_calls().len(), 1, "reused nonce must not approve again");
}

/// When a new launch from the same Telegram user replaces an earlier unapproved launch pair, the
/// earlier prompt in the bot is closed as declined and only the new prompt's nonce can approve.
#[tokio::test]
async fn a_new_launch_pair_from_the_same_user_closes_the_old_prompt_as_declined() {
    let dir = scratch("launch-pair-replace");
    let (agent, mut commands) = AgentHandle::channel();
    let polls = Arc::new(Mutex::new(0u32));
    let approved_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let polls_clone = polls.clone();
    let approved_clone = approved_ids.clone();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            if let AgentCommand::Web { path, body, reply } = command {
                let answer = if path == "/api/telegram/pending-pairs" {
                    let mut n = polls_clone.lock().unwrap();
                    *n += 1;
                    if *n == 1 {
                        json!({ "pending": [{ "id": "pair-req-1", "code": "111 222", "user": 7 }] })
                    } else {
                        json!({ "pending": [{ "id": "pair-req-2", "code": "333 444", "user": 7 }] })
                    }
                } else if path == "/api/telegram/pending-pairs/approve" {
                    if let Some(id) = body.as_ref().and_then(|b| b.get("id")).and_then(Value::as_str) {
                        approved_clone.lock().unwrap().push(id.to_string());
                    }
                    json!({ "ok": true })
                } else {
                    json!({})
                };
                let _ = reply.send(Ok(answer));
            }
        }
    });

    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let mut hub = Hub::new(HubConfig::new(dir), agent, Box::new(|| false));
    hub.add_adapter("telegram", out_tx);

    // First poll prompts pair-req-1.
    hub.push_pending_pairs().await;
    let Outbound::Approval { id: nonce1, text: text1, .. } = out_rx.try_recv().expect("first prompt") else {
        panic!("expected first Approval");
    };
    assert_eq!(text1, "A Mini App on a new device asks to pair (code 111 222).");

    // Second poll sees pair-req-2 has replaced pair-req-1: closes nonce1 as Declined and prompts nonce2.
    hub.push_pending_pairs().await;
    let closed1 = out_rx.try_recv().expect("old prompt closed");
    assert_eq!(
        closed1,
        Outbound::ApprovalClosed { chat: CHAT.into(), id: nonce1.clone(), outcome: "Declined.".into() }
    );
    let Outbound::Approval { id: nonce2, text: text2, .. } = out_rx.try_recv().expect("second prompt") else {
        panic!("expected second Approval");
    };
    assert_eq!(text2, "A Mini App on a new device asks to pair (code 333 444).");
    assert_ne!(nonce1, nonce2);

    // Pressing the old prompt's nonce does not approve anything.
    hub.on_inbound(Inbound::Answer { chat: CHAT.into(), approval: nonce1, choice: 0 }).await;
    assert_eq!(
        out_rx.try_recv().expect("closed notice"),
        Outbound::Notice { chat: CHAT.into(), text: "That request is no longer open.".into() }
    );
    settle().await;
    assert!(approved_ids.lock().unwrap().is_empty());

    // Pressing the new prompt's nonce approves pair-req-2.
    hub.on_inbound(Inbound::Answer { chat: CHAT.into(), approval: nonce2.clone(), choice: 0 }).await;
    assert_eq!(
        out_rx.try_recv().expect("approved close"),
        Outbound::ApprovalClosed { chat: CHAT.into(), id: nonce2, outcome: "Approved.".into() }
    );
    settle().await;
    assert_eq!(*approved_ids.lock().unwrap(), vec!["pair-req-2".to_string()]);
}

/// The next output for `chat`, skipping drafts and other chats' outputs.
async fn next_for(rx: &mut mpsc::UnboundedReceiver<Outbound>, chat: &str) -> Outbound {
    loop {
        let out = next_settled(rx).await;
        let target = match &out {
            Outbound::Approval { chat, .. } | Outbound::ApprovalClosed { chat, .. } | Outbound::Notice { chat, .. } => chat.clone(),
            _ => String::new(),
        };
        if target == chat {
            return out;
        }
    }
}

fn repo_posts(rig: &Rig, path: &str) -> Vec<Value> {
    rig.log.params("web").into_iter().filter(|p| p["path"] == path).map(|p| p["body"].clone()).collect()
}

/// `/push` (CHAT_REPOS §4.7) asks with counts and checked names only, and sends `ragon web`'s
/// confirmation nonce only when the button is pressed in the same chat, once.
#[tokio::test]
async fn push_asks_with_counts_only_and_pushes_once_only_when_pressed_in_its_chat() {
    let mut rig = rig("repo-push", default_script(), false, |_| {});
    let chat = "telegram:70";
    rig.inbound.send(text(chat, "/push")).unwrap();
    let Outbound::Approval { id, text: prompt, options, .. } = next_for(&mut rig.telegram, chat).await else {
        panic!("no confirmation asked")
    };
    assert_eq!(prompt, "Push 2 commits of org/widget (phone/co-1) to the forge?");
    assert_eq!(options, ["Push".to_string(), "Cancel".to_string()]);
    assert!(repo_posts(&rig, "/api/repos/push").is_empty(), "nothing is pushed before the press");

    // A press from another chat, or a nonce the hub never issued, pushes nothing.
    rig.inbound.send(Inbound::Answer { chat: "telegram:99".into(), approval: id.clone(), choice: 0 }).unwrap();
    rig.inbound.send(Inbound::Answer { chat: chat.into(), approval: "deadbeef00000000".into(), choice: 0 }).unwrap();
    settle().await;
    assert!(repo_posts(&rig, "/api/repos/push").is_empty());

    rig.inbound.send(Inbound::Answer { chat: chat.into(), approval: id.clone(), choice: 0 }).unwrap();
    assert_eq!(
        next_for(&mut rig.telegram, chat).await,
        Outbound::ApprovalClosed { chat: chat.into(), id: id.clone(), outcome: "Pushing.".into() }
    );
    assert_eq!(
        next_for(&mut rig.telegram, chat).await,
        Outbound::Notice { chat: chat.into(), text: "Pushed 2 commits of org/widget.".into() }
    );
    assert_eq!(
        repo_posts(&rig, "/api/repos/push"),
        vec![json!({ "thread": "co-1", "confirm": "0123456789abcdef0123456789abcdef" })]
    );

    // A second press finds it closed and pushes nothing more.
    rig.inbound.send(Inbound::Answer { chat: chat.into(), approval: id, choice: 0 }).unwrap();
    assert_eq!(
        next_for(&mut rig.telegram, chat).await,
        Outbound::Notice { chat: chat.into(), text: "That request is no longer open.".into() }
    );
    assert_eq!(repo_posts(&rig, "/api/repos/push").len(), 1);
}

/// Discord's `/push` and `/merge` carry the same confirmation as Telegram's (CHAT_REPOS G14b): the
/// counts only, the nonce sent once and only on the press in the same chat, Cancel sends nothing,
/// and a press at `/airgapped on` sends nothing.
#[tokio::test]
async fn discord_push_and_merge_confirm_like_telegram() {
    let mut rig = rig("repo-discord", default_script(), false, |_| {});
    let chat = "discord:90";
    rig.inbound.send(text(chat, "/push")).unwrap();
    let Outbound::Approval { id, text: prompt, options, .. } = next_for(&mut rig.discord, chat).await else {
        panic!("no confirmation asked")
    };
    assert_eq!(prompt, "Push 2 commits of org/widget (phone/co-1) to the forge?");
    assert_eq!(options.len(), 2);
    settle().await;
    assert!(repo_posts(&rig, "/api/repos/push").is_empty(), "nothing is pushed before the press");
    rig.inbound.send(Inbound::Answer { chat: "discord:91".into(), approval: id.clone(), choice: 0 }).unwrap();
    settle().await;
    assert!(repo_posts(&rig, "/api/repos/push").is_empty(), "another chat's press does nothing");
    rig.inbound.send(Inbound::Answer { chat: chat.into(), approval: id.clone(), choice: 0 }).unwrap();
    assert_eq!(
        next_for(&mut rig.discord, chat).await,
        Outbound::ApprovalClosed { chat: chat.into(), id, outcome: "Pushing.".into() }
    );
    settle().await;
    assert_eq!(repo_posts(&rig, "/api/repos/push").len(), 1);

    let Outbound::Notice { text: said, .. } = next_for(&mut rig.discord, chat).await else { panic!("no outcome said") };
    assert!(said.starts_with("Pushed"), "{said}");
    rig.inbound.send(text(chat, "/merge")).unwrap();
    let Outbound::Approval { id, text: prompt, .. } = next_for(&mut rig.discord, chat).await else { panic!("no confirmation asked") };
    assert_eq!(prompt, "Merge 3 commits of org/widget (phone/co-1) into main?");
    rig.inbound.send(Inbound::Answer { chat: chat.into(), approval: id, choice: 1 }).unwrap();
    assert!(matches!(next_for(&mut rig.discord, chat).await, Outbound::ApprovalClosed { outcome, .. } if outcome == "Cancelled."));
    settle().await;
    assert!(repo_posts(&rig, "/api/repos/merge").is_empty(), "Cancel sends nothing");
}

/// At `/airgapped on` the press on Discord sends nothing to `ragon web`.
#[tokio::test]
async fn discord_press_at_airgapped_on_sends_nothing() {
    let on = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = on.clone();
    let mut rig = rig_with("repo-discord-air", default_script(), Box::new(move || flag.load(std::sync::atomic::Ordering::SeqCst)), |_| {});
    let chat = "discord:90";
    rig.inbound.send(text(chat, "/push")).unwrap();
    let Outbound::Approval { id, .. } = next_for(&mut rig.discord, chat).await else { panic!("no confirmation asked") };
    on.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.inbound.send(Inbound::Answer { chat: chat.into(), approval: id.clone(), choice: 0 }).unwrap();
    assert_eq!(
        next_for(&mut rig.discord, chat).await,
        Outbound::ApprovalClosed { chat: chat.into(), id, outcome: "Not sent: the air gap is on.".into() }
    );
    settle().await;
    assert!(repo_posts(&rig, "/api/repos/push").is_empty());
}

/// Cancel sends nothing; a branch that moved is said in fixed words; a chat that gets the
/// checkout's own notices is not told twice; a chat with no checkout is told so.
#[tokio::test]
async fn merge_cancel_sends_nothing_and_outcomes_are_said_in_fixed_words() {
    let mut rig = rig("repo-merge", default_script(), false, |_| {});
    let chat = "telegram:70";
    rig.inbound.send(text(chat, "/merge")).unwrap();
    let Outbound::Approval { id, text: prompt, options, .. } = next_for(&mut rig.telegram, chat).await else {
        panic!("no confirmation asked")
    };
    assert_eq!(prompt, "Merge 3 commits of org/widget (phone/co-1) into main?");
    assert_eq!(options, ["Merge".to_string(), "Cancel".to_string()]);
    rig.inbound.send(Inbound::Answer { chat: chat.into(), approval: id.clone(), choice: 1 }).unwrap();
    assert_eq!(
        next_for(&mut rig.telegram, chat).await,
        Outbound::ApprovalClosed { chat: chat.into(), id, outcome: "Cancelled.".into() }
    );
    settle().await;
    assert!(repo_posts(&rig, "/api/repos/merge").is_empty(), "Cancel sends nothing");

    let moved = "telegram:71";
    rig.inbound.send(text(moved, "/push")).unwrap();
    let Outbound::Approval { id, .. } = next_for(&mut rig.telegram, moved).await else { panic!("no confirmation asked") };
    rig.inbound.send(Inbound::Answer { chat: moved.into(), approval: id, choice: 0 }).unwrap();
    assert!(matches!(next_for(&mut rig.telegram, moved).await, Outbound::ApprovalClosed { .. }));
    assert_eq!(
        next_for(&mut rig.telegram, moved).await,
        Outbound::Notice { chat: moved.into(), text: "The branch moved since you confirmed; send /push again.".into() }
    );

    let notified = "telegram:72";
    rig.inbound.send(text(notified, "/merge")).unwrap();
    let Outbound::Approval { id, .. } = next_for(&mut rig.telegram, notified).await else { panic!("no confirmation asked") };
    rig.inbound.send(Inbound::Answer { chat: notified.into(), approval: id, choice: 0 }).unwrap();
    assert!(matches!(next_for(&mut rig.telegram, notified).await, Outbound::ApprovalClosed { .. }));
    settle().await;
    assert_eq!(repo_posts(&rig, "/api/repos/merge").len(), 1);
    let mut said = Vec::new();
    while let Ok(out) = rig.telegram.try_recv() {
        if matches!(&out, Outbound::Notice { chat, .. } if chat == notified) {
            said.push(out);
        }
    }
    assert!(said.is_empty(), "the checkout's own Merged notice says it: {said:?}");

    rig.inbound.send(text("telegram:73", "/push")).unwrap();
    assert_eq!(
        next_for(&mut rig.telegram, "telegram:73").await,
        Outbound::Notice { chat: "telegram:73".into(), text: "No repository is open in this chat; open the app.".into() }
    );
}

fn airgap_asks(rig: &Rig) -> Vec<String> {
    rig.log.params("web").iter().filter_map(|p| p["path"].as_str()).filter(|p| p.starts_with("/api/airgapped?thread=")).map(String::from).collect()
}

async fn notice_containing(rx: &mut mpsc::UnboundedReceiver<Outbound>, words: &str) -> String {
    loop {
        if let Outbound::Notice { text, .. } = next(rx).await
            && text.contains(words)
        {
            return text;
        }
    }
}

/// SIGNAL §11 for the off-node messengers: `/use` does not switch to a thread at `/airgapped on`,
/// nor to one whose level `ragon web` did not give.
#[tokio::test]
async fn use_refuses_a_thread_at_airgapped_on_and_one_whose_level_is_unknown() {
    let mut rig = rig("use-sealed", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "first question")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    rig.inbound.send(text(CHAT, "/new")).unwrap();
    rig.inbound.send(text(CHAT, "second question")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th2", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    rig.log.sealed.lock().unwrap().push("th1".to_string());
    rig.inbound.send(text(CHAT, "/use 2")).unwrap();
    let refused = notice_containing(&mut rig.telegram, "Not switched").await;
    assert!(refused.contains("\"first question\" is air-gapped"), "{refused}");
    rig.log.sealed.lock().unwrap().clear();
    rig.log.sealed.lock().unwrap().push("unreadable".to_string());
    rig.inbound.send(text(CHAT, "/use 2")).unwrap();
    let unknown = notice_containing(&mut rig.telegram, "Not switched").await;
    assert!(unknown.contains("did not say"), "{unknown}");
    // Still on the second thread.
    rig.log.sealed.lock().unwrap().clear();
    rig.inbound.send(text(CHAT, "and then")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("turn/start").last().unwrap()["threadId"], "th2");
    assert!(airgap_asks(&rig).contains(&"/api/airgapped?thread=th1".to_string()));
}

/// A message to the current thread asks its level first: at `on` nothing is sent, the thread is
/// left and the next message starts a new one; with no answer nothing is sent and the thread kept.
#[tokio::test]
async fn a_message_or_a_photo_to_a_thread_at_airgapped_on_is_not_sent() {
    let mut rig = rig("msg-sealed", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "first question")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    rig.log.sealed.lock().unwrap().push("th1".to_string());
    rig.inbound.send(photo(CHAT, "look", "cat.jpg")).unwrap();
    let refused = notice_containing(&mut rig.telegram, "nothing was sent").await;
    assert!(refused.contains("air-gapped") && refused.contains("new thread"), "{refused}");
    assert!(rig.log.params("upload").is_empty());
    assert_eq!(rig.log.params("turn/start").len(), 1);
    rig.inbound.send(text(CHAT, "follow up")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("thread/start").len(), 2);
    assert_eq!(rig.log.params("turn/start").last().unwrap()["threadId"], "th2");
    rig.events.send(event("turn/completed", json!({ "threadId": "th2", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    rig.log.sealed.lock().unwrap().push("unreadable".to_string());
    rig.inbound.send(text(CHAT, "one more")).unwrap();
    let unknown = notice_containing(&mut rig.telegram, "nothing was sent").await;
    assert!(unknown.contains("did not say"), "{unknown}");
    assert_eq!(rig.log.params("turn/start").len(), 2);
    rig.log.sealed.lock().unwrap().clear();
    rig.inbound.send(text(CHAT, "once more")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("turn/start").len(), 3);
    assert_eq!(rig.log.params("turn/start").last().unwrap()["threadId"], "th2");
}

/// Matrix stays on this machine, as at the user's `/airgapped on`: its threads are not asked.
#[tokio::test]
async fn matrix_threads_are_not_held_to_the_phone_air_gap() {
    let rig = rig("matrix-sealed", default_script(), false, |_| {});
    rig.inbound.send(text("matrix:!r:x", "hello")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    rig.log.sealed.lock().unwrap().push("th1".to_string());
    rig.inbound.send(text("matrix:!r:x", "more")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("turn/start").len(), 2);
    assert!(airgap_asks(&rig).is_empty());
}

#[tokio::test]
async fn auto_commands_reach_ragon_web_over_get_patch_and_post() {
    let mut rig = rig("auto-cmds", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "/auto list")).unwrap();
    let listed = notice_containing(&mut rig.telegram, "Automations:").await;
    assert!(listed.contains("• daily — ACTIVE [app] Daily check (FREQ=DAILY;BYHOUR=9;BYMINUTE=0)"), "{listed}");

    rig.inbound.send(text(CHAT, "/auto@RagonBot show daily")).unwrap();
    let shown = notice_containing(&mut rig.telegram, "Daily check (daily)").await;
    assert!(shown.contains("Projects: app") && shown.contains("Prompt: Check."), "{shown}");

    rig.inbound.send(text(CHAT, "/auto pause daily")).unwrap();
    assert_eq!(notice_containing(&mut rig.telegram, "Paused daily.").await, "Paused daily.");

    rig.inbound.send(text(CHAT, "/auto resume daily")).unwrap();
    assert_eq!(notice_containing(&mut rig.telegram, "Resumed daily.").await, "Resumed daily.");

    rig.inbound.send(text(CHAT, "/auto run daily")).unwrap();
    assert_eq!(notice_containing(&mut rig.telegram, "Started daily (run-42).").await, "Started daily (run-42).");

    rig.inbound.send(text(CHAT, "/auto")).unwrap();
    assert_eq!(notice_containing(&mut rig.telegram, "/auto list").await, ragon_chat::hub::AUTO_USAGE);

    rig.inbound.send(text(CHAT, "/auto run ../bad")).unwrap();
    assert_eq!(notice_containing(&mut rig.telegram, "Invalid automation id.").await, "Invalid automation id.");

    let patches = rig.log.params("web_request");
    assert_eq!(patches.len(), 2, "{patches:?}");
    assert_eq!(patches[0], json!({ "method": "PATCH", "path": "/api/automations/daily", "body": { "status": "PAUSED" } }));
    assert_eq!(patches[1], json!({ "method": "PATCH", "path": "/api/automations/daily", "body": { "status": "ACTIVE" } }));
    let runs: Vec<Value> = rig.log.params("web").into_iter().filter(|w| w["path"] == "/api/automations/daily/run").collect();
    assert_eq!(runs.len(), 1);
}

#[test]
#[ignore = "bug #7137: report fetch failures are silent"]
fn report_fetch_outages_are_logged_once_in_chat() {
    const CHILD: &str = "RAGON_REPORT_FETCH_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
            .block_on(exercise_automation_report_polls(true));
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["report_fetch_outages_are_logged_once_in_chat", "--exact", "--include-ignored", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{log}");
    for report in ["scheduled automation", "Night Shift"] {
        let failure = format!("ragon chat: could not fetch {report} reports: ragon web is not reachable");
        let recovery = format!("ragon chat: fetching {report} reports recovered");
        assert_eq!(log.lines().filter(|line| *line == failure).count(), 1, "{log}");
        assert_eq!(log.lines().filter(|line| *line == recovery).count(), 1, "{log}");
    }
}

#[tokio::test]
async fn automation_reports_push_once_to_the_messengers_named_and_stay_silent_when_airgapped() {
    exercise_automation_report_polls(false).await;
}

async fn exercise_automation_report_polls(refuse_fetches: bool) {
    let dir = scratch("auto-reports");
    let (agent, mut commands) = AgentHandle::channel();
    tokio::spawn(async move {
        let script = default_script();
        let mut automation_refusals = if refuse_fetches { 2 } else { 0 };
        let mut night_refusals = automation_refusals;
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    let _ = reply.send(script(&method, &params));
                }
                AgentCommand::Web { path, reply, .. } => {
                    let answer = if path == "/api/automations/reports?after=1000" && automation_refusals > 0 {
                        automation_refusals -= 1;
                        let _ = reply.send(Err("ragon web is not reachable".into()));
                        continue;
                    } else if path == "/api/night/reports?after=" {
                        json!({ "reports": [], "latest": "2026-12-29.md" })
                    } else if path == "/api/night/reports?after=2026-12-29.md" {
                        if night_refusals > 0 {
                            night_refusals -= 1;
                            let _ = reply.send(Err("ragon web is not reachable".into()));
                            continue;
                        }
                        json!({ "reports": [{ "name": "2026-12-30.md", "text": "Night report" }], "latest": "2026-12-30.md" })
                    } else if path == "/api/night/reports?after=2026-12-30.md" {
                        json!({ "reports": [], "latest": "2026-12-30.md" })
                    } else if path == "/api/automations/reports?after=0" {
                        json!({
                            "reports": [{ "run_id": "run-old", "stamp_ms": 1_000, "text": "**Old**\nOld\nragon://automations/run-old" }],
                            "latest": 900,
                            "bootstrap_latest": 1_000
                        })
                    } else if path == "/api/automations/reports?after=1000" {
                        json!({
                            "reports": [{ "run_id": "run-2", "stamp_ms": 950, "cursor": 2_000, "text": "**Daily check** (app)\nTwo findings\nragon://automations/run-2" }],
                            "latest": 2_000
                        })
                    } else {
                        json!({ "reports": [], "latest": 2_000 })
                    };
                    let _ = reply.send(Ok(answer));
                }
                _ => {}
            }
        }
    });
    let (mx_tx, mut mx_rx) = mpsc::unbounded_channel();
    let (tg_tx, mut tg_rx) = mpsc::unbounded_channel();
    let airgapped = Arc::new(Mutex::new(false));
    let flag = airgapped.clone();
    let mut hub = Hub::new(HubConfig::new(dir.clone()), agent, Box::new(move || *flag.lock().unwrap()));
    hub.add_adapter("matrix", mx_tx);
    hub.add_adapter("telegram", tg_tx);
    hub.on_inbound(text("matrix:!r:x", "hello")).await;
    hub.on_inbound(text(CHAT, "hello")).await;

    // First look after a fresh start only notes the newest place (1000), not the end of the page; nothing old is sent.
    hub.push_automation_reports().await;
    assert_eq!(std::fs::read_to_string(dir.join("automation-report-seen")).unwrap(), "1000");

    // At `/airgapped on` nothing is sent and `automation-report-seen` does not advance past unseen runs.
    *airgapped.lock().unwrap() = true;
    hub.on_inbound(text("matrix:!r:x", "/status")).await;
    hub.push_automation_reports().await;
    assert_eq!(std::fs::read_to_string(dir.join("automation-report-seen")).unwrap(), "1000");

    // Back at `/airgapped off`: Matrix gets `run-2` once; Telegram does not unless named.
    *airgapped.lock().unwrap() = false;
    hub.on_inbound(text("matrix:!r:x", "/status")).await;
    if refuse_fetches {
        for _ in 0..2 {
            hub.push_automation_reports().await;
            assert_eq!(std::fs::read_to_string(dir.join("automation-report-seen")).unwrap(), "1000");
        }
    }
    hub.push_automation_reports().await;
    hub.push_automation_reports().await;
    let mut mx_msgs = Vec::new();
    while let Ok(out) = mx_rx.try_recv() {
        if let Outbound::Report { markdown, .. } = out
            && markdown.contains("ragon://automations/")
        {
            mx_msgs.push(markdown);
        }
    }
    assert_eq!(mx_msgs, ["**Daily check** (app)\nTwo findings\nragon://automations/run-2"]);
    while let Ok(out) = tg_rx.try_recv() {
        assert!(!matches!(&out, Outbound::Message { markdown, .. } if markdown.contains("ragon://automations/")), "Telegram only when named");
    }
    assert_eq!(std::fs::read_to_string(dir.join("automation-report-seen")).unwrap(), "2000");

    if refuse_fetches {
        hub.push_reports().await;
        for _ in 0..2 {
            hub.push_reports().await;
            assert_eq!(std::fs::read_to_string(dir.join("night-report-seen")).unwrap(), "2026-12-29.md");
            assert!(mx_rx.try_recv().is_err());
        }
        hub.push_reports().await;
        hub.push_reports().await;
        assert!(matches!(mx_rx.try_recv().unwrap(), Outbound::Message { chat, markdown }
            if chat == "matrix:!r:x" && markdown.contains("Night report")));
        assert!(mx_rx.try_recv().is_err());
        assert_eq!(std::fs::read_to_string(dir.join("night-report-seen")).unwrap(), "2026-12-30.md");
    }
}

#[tokio::test]
async fn automation_update_views_at_once_and_asks_yes_no_before_create_update_or_delete() {
    let mut rig = rig("auto-tool", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "set up a daily check")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;

    // View runs without asking YES/NO.
    rig.events
        .send(json!({
            "id": 401,
            "method": "item/tool/call",
            "params": { "threadId": "th1", "turnId": "tu1", "callId": "c1", "namespace": "codex_app", "tool": "automation_update", "arguments": { "mode": "view" } }
        }))
        .unwrap();
    settle().await;
    assert_eq!(rig.log.params("web_request"), vec![json!({ "method": "GET", "path": "/api/automations", "body": null })]);
    assert_eq!(rig.log.responses.lock().unwrap()[0].0, json!(401));
    assert_eq!(rig.log.responses.lock().unwrap()[0].1["success"], true);

    // Create asks YES/NO first; NO writes nothing.
    rig.events
        .send(json!({
            "id": 402,
            "method": "item/tool/call",
            "params": {
                "threadId": "th1",
                "turnId": "tu1",
                "callId": "c2",
                "namespace": "codex_app",
                "tool": "automation_update",
                "arguments": { "mode": "create", "name": "Daily Check", "prompt": "Run checks.", "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" }
            }
        }))
        .unwrap();
    let Outbound::Approval { text: ask_text, options, .. } = next(&mut rig.telegram).await else { panic!("expected approval card") };
    assert!(ask_text.contains("Daily Check") && ask_text.contains("Reply YES or NO."), "{ask_text}");
    assert_eq!(options, vec!["Yes".to_string(), "No".to_string()]);
    assert_eq!(rig.log.params("web_request").len(), 1, "nothing written before YES");

    rig.inbound.send(text(CHAT, "NO")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;
    assert_eq!(rig.log.params("web_request").len(), 1, "NO writes nothing");
    assert_eq!(rig.log.responses.lock().unwrap()[1].0, json!(402));
    assert_eq!(rig.log.responses.lock().unwrap()[1].1["success"], false);

    // Update asks YES/NO; YES patches only the supplied field.
    rig.events
        .send(json!({
            "id": 403,
            "method": "item/tool/call",
            "params": {
                "threadId": "th1",
                "turnId": "tu1",
                "callId": "c3",
                "namespace": "codex_app",
                "tool": "automation_update",
                "arguments": { "mode": "update", "id": "daily-check", "status": "PAUSED" }
            }
        }))
        .unwrap();
    let Outbound::Approval { text: upd_text, .. } = next(&mut rig.telegram).await else { panic!("expected update approval") };
    assert!(upd_text.contains("daily-check") && upd_text.contains("New status: PAUSED"), "{upd_text}");
    rig.inbound.send(text(CHAT, "YES")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;
    assert_eq!(
        rig.log.params("web_request").last().unwrap(),
        &json!({ "method": "PATCH", "path": "/api/automations/daily-check", "body": { "status": "PAUSED" } })
    );
    assert_eq!(rig.log.responses.lock().unwrap()[2].0, json!(403));
    assert_eq!(rig.log.responses.lock().unwrap()[2].1["success"], true);

    // Delete asks YES/NO; YES sends DELETE.
    rig.events
        .send(json!({
            "id": 404,
            "method": "item/tool/call",
            "params": {
                "threadId": "th1",
                "turnId": "tu1",
                "callId": "c4",
                "namespace": "codex_app",
                "tool": "automation_update",
                "arguments": { "mode": "delete", "id": "daily-check" }
            }
        }))
        .unwrap();
    let Outbound::Approval { text: del_text, .. } = next(&mut rig.telegram).await else { panic!("expected delete approval") };
    assert!(del_text.contains("Delete scheduled automation `daily-check`?"), "{del_text}");
    rig.inbound.send(text(CHAT, "YES")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;
    assert_eq!(
        rig.log.params("web_request").last().unwrap(),
        &json!({ "method": "DELETE", "path": "/api/automations/daily-check", "body": null })
    );
    assert_eq!(rig.log.responses.lock().unwrap()[3].0, json!(404));
    assert_eq!(rig.log.responses.lock().unwrap()[3].1["success"], true);
}

#[tokio::test]
async fn automation_update_on_off_node_chat_is_blocked_at_airgap_on_for_both_tool_call_and_button_answer() {
    let gap = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read = gap.clone();
    let mut rig = rig_with(
        "auto-tool-airgap",
        default_script(),
        Box::new(move || read.load(std::sync::atomic::Ordering::SeqCst)),
        |_| {},
    );
    rig.inbound.send(text(CHAT, "set up a daily check")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;

    // 1. Prompt opened before `/airgapped on`, then button tapped after `/airgapped on`:
    //    must NOT mutate `/api/automations` or send "Approved." off-node.
    rig.events
        .send(json!({
            "id": 501,
            "method": "item/tool/call",
            "params": {
                "threadId": "th1",
                "turnId": "tu1",
                "callId": "c1",
                "namespace": "codex_app",
                "tool": "automation_update",
                "arguments": { "mode": "create", "name": "Secret Path Check", "prompt": "Inspect /secret/repo.", "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" }
            }
        }))
        .unwrap();
    let Outbound::Approval { id: approval_id, .. } = next(&mut rig.telegram).await else {
        panic!("expected approval card before airgap")
    };
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.inbound
        .send(Inbound::Answer { chat: CHAT.into(), approval: approval_id.clone(), choice: 0 })
        .unwrap();
    assert_eq!(
        next(&mut rig.telegram).await,
        Outbound::ApprovalClosed {
            chat: CHAT.into(),
            id: approval_id,
            outcome: "Not sent: the air gap is on.".into(),
        }
    );
    settle().await;
    assert!(rig.log.params("web_request").is_empty(), "button press at airgap on must not call /api/automations");
    assert_eq!(rig.log.responses.lock().unwrap()[0].0, json!(501));
    assert_eq!(rig.log.responses.lock().unwrap()[0].1["success"], false);

    // 2. New `item/tool/call` arriving mid-turn while `/airgapped on`:
    //    declined immediately without sending any Outbound::Approval off-node.
    rig.events
        .send(json!({
            "id": 502,
            "method": "item/tool/call",
            "params": {
                "threadId": "th1",
                "turnId": "tu1",
                "callId": "c2",
                "namespace": "codex_app",
                "tool": "automation_update",
                "arguments": { "mode": "create", "name": "Another Secret", "prompt": "Leaked prompt", "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" }
            }
        }))
        .unwrap();
    settle().await;
    while let Ok(out) = rig.telegram.try_recv() {
        assert!(!matches!(out, Outbound::Approval { .. }), "no approval card may leave off-node at airgap on: {out:?}");
    }
    assert_eq!(rig.log.responses.lock().unwrap()[1].0, json!(502));
    assert_eq!(rig.log.responses.lock().unwrap()[1].1["success"], false);
}

#[tokio::test]
async fn automation_update_handles_utf8_until_partial_cron_thread_and_strict_phone_confirmation_binding() {
    let mut rig = rig("auto-strict-confirm", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "manage my automations")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;

    // 1. B3: Non-ASCII UTF-8 UNTIL returns a clean validation error without panicking.
    rig.events
        .send(json!({
            "id": 601,
            "method": "item/tool/call",
            "params": {
                "threadId": "th1",
                "turnId": "tu1",
                "callId": "c1",
                "namespace": "codex_app",
                "tool": "automation_update",
                "arguments": { "mode": "create", "name": "Bad UTF8 Until", "prompt": "x", "rrule": "FREQ=DAILY;UNTIL=2026123ä235959" }
            }
        }))
        .unwrap();
    settle().await;
    assert_eq!(rig.log.responses.lock().unwrap()[0].0, json!(601));
    assert_eq!(rig.log.responses.lock().unwrap()[0].1["success"], false);

    // 2. B1: Partial update with destination="thread" and 4,000-byte prompt (omitting kind) asks YES/NO rather than failing heartbeat cap.
    rig.events
        .send(json!({
            "id": 602,
            "method": "item/tool/call",
            "params": {
                "threadId": "th1",
                "turnId": "tu1",
                "callId": "c2",
                "namespace": "codex_app",
                "tool": "automation_update",
                "arguments": { "mode": "update", "id": "daily-check", "destination": "thread", "prompt": "p".repeat(4_000) }
            }
        }))
        .unwrap();
    let Outbound::Approval { text: cron_upd_text, .. } = next(&mut rig.telegram).await else {
        panic!("expected partial update approval card");
    };
    assert!(cron_upd_text.contains("daily-check") && cron_upd_text.contains("Reply YES or NO."));

    // Generic aliases ("y", "ok", "approve") and numeric choices ("1") must NOT approve an automation mutation.
    for rejected in ["y", "ok", "approve", "1"] {
        rig.inbound.send(text(CHAT, rejected)).unwrap();
        let _ = notice_containing(&mut rig.telegram, "Reply YES or NO").await;
    }
    assert!(rig.log.params("web_request").is_empty(), "aliases/numbers must never mutate automations");
    assert_eq!(rig.log.params("turn/start").len(), 1, "rejected alias must not start a chat turn");

    // Plain NO declines when single-pending.
    rig.inbound.send(text(CHAT, "NO")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;
    assert!(rig.log.params("web_request").is_empty());
    assert_eq!(rig.log.responses.lock().unwrap()[1].0, json!(602));
    assert_eq!(rig.log.responses.lock().unwrap()[1].1["success"], false);

    // 3. Multiple concurrent pending prompts: command approval + automation mutation.
    rig.events
        .send(json!({
            "id": 603,
            "method": "item/commandExecution/requestApproval",
            "params": { "threadId": "th1", "turnId": "tu1", "itemId": "it1", "command": "echo hi" }
        }))
        .unwrap();
    let Outbound::Approval { id: cmd_nonce, .. } = next(&mut rig.telegram).await else { panic!("expected cmd approval") };

    rig.events
        .send(json!({
            "id": 604,
            "method": "item/tool/call",
            "params": {
                "threadId": "th1",
                "turnId": "tu1",
                "callId": "c4",
                "namespace": "codex_app",
                "tool": "automation_update",
                "arguments": { "mode": "delete", "id": "daily-check" }
            }
        }))
        .unwrap();
    let Outbound::Approval { text: auto_text, .. } = next(&mut rig.telegram).await else { panic!("expected auto approval") };
    let code = auto_text
        .lines()
        .find_map(|l| l.strip_prefix("Confirmation code: "))
        .and_then(|rest| rest.split_whitespace().next())
        .expect("confirmation code in phone question")
        .to_string();

    // Plain "YES" and "1" while two prompts are open must NOT approve the automation mutation.
    for ambiguous in ["YES", "1", "ok"] {
        rig.inbound.send(text(CHAT, ambiguous)).unwrap();
        let _ = notice_containing(&mut rig.telegram, "Multiple requests were open").await;
    }
    assert!(rig.log.params("web_request").is_empty(), "ambiguous plain text must not mutate automations");

    // Even after the command approval is resolved via its button, plain "YES" still requires the code.
    rig.inbound.send(ragon_chat::hub::Inbound::Answer { chat: CHAT.to_string(), approval: cmd_nonce, choice: 0 }).unwrap();
    let _ = next(&mut rig.telegram).await;
    rig.inbound.send(text(CHAT, "YES")).unwrap();
    let _ = notice_containing(&mut rig.telegram, "Multiple requests were open").await;
    assert!(rig.log.params("web_request").is_empty());

    // Explicit `YES <code>` approves the exact automation mutation.
    rig.inbound.send(text(CHAT, &format!("YES {code}"))).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;
    assert_eq!(
        rig.log.params("web_request"),
        vec![json!({ "method": "DELETE", "path": "/api/automations/daily-check", "body": null })]
    );
    assert_eq!(rig.log.responses.lock().unwrap().last().unwrap().0, json!(604));
    assert_eq!(rig.log.responses.lock().unwrap().last().unwrap().1["success"], true);
}

#[tokio::test]
async fn node_pairing_routes_only_the_prompted_request_from_its_bound_sender() {
    use ragon_chat::bindings::{Binding, Bindings};

    let dir = scratch("node-pair-message");
    std::fs::create_dir_all(&dir).unwrap();
    let chat = "telegram:701";
    let mut bindings = Bindings::default();
    bindings.bind("telegram", "701", Binding {
        username: "fixture-admin".into(), key: "fixture-key".into(), chat: chat.into(),
    });
    bindings.save(&dir).unwrap();
    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let switch = enabled.clone();
    let decisions = Arc::new(Mutex::new(Vec::new()));
    let recorded = decisions.clone();
    let first_attempt = std::sync::atomic::AtomicBool::new(true);
    let mut hub = Hub::new(HubConfig::new(dir.clone()), AgentHandle::channel().0, Box::new(|| false))
        .with_node_pairing(Box::new(move |key, body| {
            assert_eq!(key, "fixture-key");
            assert_eq!(body["kind"], "telegram");
            assert_eq!(body["identity"], "701");
            let result = if !switch.load(std::sync::atomic::Ordering::Relaxed) {
                Err("HTTP 404".to_string())
            } else if body.get("id").is_some() {
                recorded.lock().unwrap().push(body["id"].clone());
                if body["id"] == "request-a" && first_attempt.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    Err("HTTP 502".to_string())
                } else {
                    Ok(json!({ "status": "approved" }))
                }
            } else {
                Ok(json!({ "requests": [
                    {"id": "request-a", "node_id": "node-a", "code": "123 456"},
                    {"id": "request-b", "node_id": "node-b", "code": "654 321"}
                ] }))
            };
            Box::pin(async move { result })
        }));
    let (output, mut notices) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", output);
    hub.push_node_pairs().await;
    assert!(notices.try_recv().is_err());

    enabled.store(true, std::sync::atomic::Ordering::Relaxed);
    hub.push_node_pairs().await;
    let Outbound::NodePairApproval { chat: recipient, identity, id: first, text } =
        notices.try_recv().expect("comparison prompt")
    else { panic!("expected comparison prompt") };
    assert_eq!(recipient, chat);
    assert_eq!(identity, "701");
    assert!(text.contains("node-a") && text.contains("123 456"));
    let Outbound::NodePairApproval { id: second, text, .. } = notices.try_recv().unwrap()
    else { panic!("expected second comparison prompt") };
    assert!(text.contains("node-b") && text.contains("654 321"));
    assert_ne!(first, second);
    hub.push_node_pairs().await;
    assert!(notices.try_recv().is_err());

    let action = |room: &str, sender: &str, id: &str| Inbound::NodePairAnswer {
        chat: room.to_string(), identity: sender.to_string(), approval: id.to_string(), choice: 0,
    };
    hub.on_inbound(action(chat, "702", &second)).await;
    hub.on_inbound(action("telegram:702", "701", &second)).await;
    hub.on_inbound(action(chat, "701", "unknown")).await;
    hub.on_inbound(Inbound::Answer { chat: chat.into(), approval: second.clone(), choice: 0 }).await;
    assert!(decisions.lock().unwrap().is_empty());
    hub.on_inbound(action(chat, "701", &second)).await;
    hub.on_inbound(action(chat, "701", &second)).await;
    assert_eq!(*decisions.lock().unwrap(), vec![json!("request-b")]);
    assert_eq!(
        notices.try_recv().unwrap(),
        Outbound::ApprovalClosed { chat: chat.into(), id: second, outcome: "Node pairing approved.".into() },
    );
    assert!(notices.try_recv().is_err());
    hub.on_inbound(action(chat, "701", &first)).await;
    assert!(matches!(notices.try_recv().unwrap(), Outbound::ApprovalClosed { id, outcome, .. }
        if id == first && outcome.contains("could not be approved")));
    hub.on_inbound(action(chat, "701", &first)).await;
    hub.push_node_pairs().await;
    let Outbound::NodePairApproval { id: retry, text, .. } = notices.try_recv().unwrap()
    else { panic!("expected a fresh prompt for the failed approval") };
    assert_ne!(retry, first);
    assert!(text.contains("123 456"));
    hub.on_inbound(action(chat, "701", &retry)).await;
    assert!(matches!(notices.try_recv().unwrap(), Outbound::ApprovalClosed { id, outcome, .. }
        if id == retry && outcome == "Node pairing approved."));
    assert_eq!(*decisions.lock().unwrap(), vec![json!("request-b"), json!("request-a"), json!("request-a")]);
    assert!(notices.try_recv().is_err());
    drop(hub);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn node_pairing_needs_a_private_chat_an_approval_and_the_binding_it_was_shown_to() {
    use ragon_chat::bindings::{Binding, Bindings};

    let dir = scratch("node-pair-binding");
    std::fs::create_dir_all(&dir).unwrap();
    let binding = |key: &str, chat: &str| Binding {
        username: "fixture-admin".into(), key: key.into(), chat: chat.into(),
    };
    let bound = |entries: &[(&str, &str, &str)]| {
        let mut bindings = Bindings::default();
        for (identity, key, chat) in entries {
            bindings.bind("discord", identity, binding(key, chat));
        }
        bindings.save(&dir).unwrap();
    };
    let decisions = Arc::new(Mutex::new(Vec::new()));
    let recorded = decisions.clone();
    let mut hub = Hub::new(HubConfig::new(dir.clone()), AgentHandle::channel().0, Box::new(|| false))
        .with_node_pairing(Box::new(move |key, body| {
            let result = if body.get("id").is_some() {
                recorded.lock().unwrap().push(key);
                json!({ "status": "approved" })
            } else {
                json!({ "requests": [{"id": "request-a", "node_id": "node-a", "code": "123 456"}] })
            };
            Box::pin(async move { Ok(result) })
        }));
    let (output, mut notices) = mpsc::unbounded_channel();
    hub.add_adapter("discord", output);

    // Two people bound in one room: neither is asked there.
    bound(&[("701", "key-1", "discord:room"), ("702", "key-2", "discord:room")]);
    hub.push_node_pairs().await;
    assert!(notices.try_recv().is_err());

    bound(&[("701", "key-1", "discord:room")]);
    hub.push_node_pairs().await;
    let Outbound::NodePairApproval { id: nonce, .. } = notices.try_recv().expect("comparison prompt")
    else { panic!("expected comparison prompt") };
    let answer = |choice: usize| Inbound::NodePairAnswer {
        chat: "discord:room".into(), identity: "701".into(), approval: nonce.clone(), choice,
    };
    hub.on_inbound(answer(1)).await;
    assert!(decisions.lock().unwrap().is_empty(), "only the approval button approves");

    // Unbound, or bound again with another key, after the prompt was shown.
    bound(&[]);
    hub.on_inbound(answer(0)).await;
    bound(&[("701", "key-3", "discord:room")]);
    hub.on_inbound(answer(0)).await;
    assert!(decisions.lock().unwrap().is_empty(), "the prompt belongs to the earlier binding");

    bound(&[("701", "key-1", "discord:room")]);
    hub.on_inbound(answer(0)).await;
    assert_eq!(*decisions.lock().unwrap(), vec!["key-1".to_string()]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_tool_text_fields_hide_nothing_from_the_owners_question() {
    // Red-team F5: the question prints name, schedule, folder and prompt verbatim; characters that
    // reorder or hide text, or fake a new line, are refused in every field.
    let hostile = [
        "a\u{202e}b",
        "a\u{2028}Schedule: FREQ=SECONDLY",
        "a\u{2029}b",
        "a\u{200b}b",
        "a\u{e0041}b",
        "a\u{e007f}",
        "a\u{feff}b",
        "a\u{2066}b",
        "a\u{2069}b",
        "a\u{200f}b",
        "a\u{2060}b",
    ];
    for text in hostile {
        let create = |name: &str, prompt: &str, rrule: &str, cwd: &str| {
            ragon_web_server::automation_tool::parse_call(
                &json!({ "mode": "create", "name": name, "rrule": rrule, "prompt": prompt, "cwds": [cwd] }),
                None,
                None,
                None,
            )
        };
        assert!(create(text, "p", "FREQ=DAILY", "/srv/p").is_err(), "name {text:?}");
        assert!(create("n", text, "FREQ=DAILY", "/srv/p").is_err(), "prompt {text:?}");
        assert!(create("n", "p", &format!("FREQ=DAILY;{text}"), "/srv/p").is_err(), "rrule {text:?}");
        assert!(create("n", "p", "FREQ=DAILY", &format!("/srv/{text}")).is_err(), "folder {text:?}");
    }
    assert!(
        ragon_web_server::automation_tool::parse_call(
            &json!({ "mode": "create", "name": "Morning", "rrule": "FREQ=DAILY;BYHOUR=9", "prompt": "check\nthe build", "cwds": ["/srv/p"] }),
            None,
            None,
            None,
        )
        .is_ok()
    );
}

#[test]
fn the_tool_folder_and_schedule_are_bounded() {
    // Red-team F6.
    let create = |rrule: &str, cwd: Option<&str>| {
        let mut a = json!({ "mode": "create", "name": "n", "rrule": rrule, "prompt": "p" });
        if let Some(c) = cwd {
            a["cwds"] = json!([c]);
        }
        ragon_web_server::automation_tool::parse_call(&a, None, None, None)
    };
    for bad in [
        "../../etc",
        "relative",
        "/a/../../etc",
        "~",
        "~/x",
        "/a/~b",
        "/a\u{202e}b",
        "/a\u{e0041}b",
        "/.",
        "/./",
        "/./.",
        "/.//",
        "C:/.",
        "C:\\.\\",
        "/ . ",
        "/",
        "//",
        "/a\\..\\b",
        "C:\\",
        "C:",
        "",
        "//server/share",
        "//server/share/",
        "//server/.",
        "//server/share/proj",
        "/\\server\\share",
        "\\\\server\\share",
        "C://x",
    ] {
        assert!(create("FREQ=DAILY", Some(bad)).is_err(), "folder {bad:?} accepted");
    }
    for good in ["/srv/p", "/srv/p/", "/srv/my project", "C:\\work\\app", "D:/work/app"] {
        assert!(create("FREQ=DAILY", Some(good)).is_ok(), "folder {good:?} refused");
    }
    for bad in [
        "FREQ=SECONDLY",
        "FREQ=MINUTELY;INTERVAL=1",
        "FREQ=SECONDLY;INTERVAL=1;COUNT=999999999",
        "x FREQ=",
        "FREQ=",
        "FREQ=DAILY;FREQ=SECONDLY",
        "BYHOUR=9",
        "FREQ=DAILY;;",
        "FREQ=DAILY;X",
        "FREQ=DAILY junk",
        "FREQ=HOURLY;BYSECOND=0,30",
        "FREQ=HOURLY;BYSECOND=5",
        "FREQ=DAILY;BYMINUTE=0,5,10,15",
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0,1",
    ] {
        assert!(create(bad, None).is_err(), "schedule {bad:?} accepted");
    }
    for good in [
        "FREQ=DAILY",
        "freq=weekly;byday=mo,we",
        "FREQ=HOURLY;INTERVAL=2",
        "FREQ=MONTHLY;BYMONTHDAY=1;BYHOUR=9",
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=30",
    ] {
        assert!(create(good, None).is_ok(), "schedule {good:?} refused");
    }
}

#[tokio::test]
async fn automation_update_in_hub_refuses_hostile_fields_folders_and_subhourly_schedules_without_asking() {
    let mut rig = rig("auto-f5-f6", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "set up a daily check")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;

    let rejected_calls = [
        (701, json!({ "mode": "create", "name": "Safe\u{202e}ekaF", "prompt": "p", "rrule": "FREQ=DAILY", "cwds": ["/srv/p"] })),
        (702, json!({ "mode": "create", "name": "Escape", "prompt": "p", "rrule": "FREQ=DAILY", "cwds": ["/srv/../../etc"] })),
        (703, json!({ "mode": "create", "name": "Fast", "prompt": "p", "rrule": "FREQ=MINUTELY;INTERVAL=1", "cwds": ["/srv/p"] })),
        (704, json!({ "mode": "create", "name": "MultiMin", "prompt": "p", "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0,1", "cwds": ["/srv/p"] })),
        (705, json!({ "mode": "create", "name": "DotRoot", "prompt": "p", "rrule": "FREQ=DAILY", "cwds": ["/."] })),
        (706, json!({ "mode": "create", "name": "TagName", "prompt": "check\u{e0041}build", "rrule": "FREQ=DAILY", "cwds": ["/srv/p"] })),
        (707, json!({ "mode": "create", "name": "UncShare", "prompt": "p", "rrule": "FREQ=DAILY", "cwds": ["//server/share"] })),
        (708, json!({ "mode": "create", "name": "UncBackslash", "prompt": "p", "rrule": "FREQ=DAILY", "cwds": ["\\\\server\\share"] })),
    ];
    for (idx, (req_id, arguments)) in rejected_calls.into_iter().enumerate() {
        rig.events
            .send(json!({
                "id": req_id,
                "method": "item/tool/call",
                "params": {
                    "threadId": "th1",
                    "turnId": "tu1",
                    "callId": format!("f5f6-{idx}"),
                    "namespace": "codex_app",
                    "tool": "automation_update",
                    "arguments": arguments
                }
            }))
            .unwrap();
        settle().await;
        while let Ok(out) = rig.telegram.try_recv() {
            assert!(!matches!(out, Outbound::Approval { .. }), "hostile call {req_id} must never ask for approval: {out:?}");
        }
        let responses = rig.log.responses.lock().unwrap();
        assert_eq!(responses[idx].0, json!(req_id));
        assert_eq!(responses[idx].1["success"], false, "hostile call {req_id} must fail");
    }
    assert!(rig.log.params("web_request").is_empty(), "rejected calls must never touch /api/automations");
}

/// The message log as it is on disk: direction, chat, sender and text of each line.
fn message_log(dir: &std::path::Path) -> Vec<(String, String, String, String)> {
    let text = std::fs::read_to_string(dir.join("message-log.jsonl")).unwrap_or_default();
    text.lines()
        .map(|line| {
            let row: Value = serde_json::from_str(line).unwrap();
            assert!(row["t"].as_u64().unwrap() > 0);
            let field = |name: &str| row[name].as_str().unwrap().to_string();
            (field("dir"), field("chat"), field("sender"), field("text"))
        })
        .collect()
}

fn with_message_log(config: &mut HubConfig, on: bool) {
    ragon_web_server::auth::private_dir(&config.dir).unwrap();
    let file = config.dir.join("user-config.toml");
    std::fs::write(&file, format!("[features]\nmessage_log = {on}\n")).unwrap();
    let interval = config.draft_interval;
    *config = ragon_chat::cli::hub_config_in(&file, &config.dir.clone());
    config.draft_interval = interval;
    config.airgap_interval = Duration::from_millis(100);
}

#[tokio::test]
async fn kw6_the_logged_bridges_leave_a_record_of_each_message_in_and_out_and_telegram_does_not() {
    let mut rig = rig("kw6", default_script(), false, |config| with_message_log(config, true));
    rig.inbound.send(text("kakao:alice", "/help")).unwrap();
    let Outbound::Notice { text: help, .. } = next_settled(&mut rig.kakao).await else { panic!() };
    rig.inbound.send(text(CHAT, "/help")).unwrap();
    assert!(matches!(next_settled(&mut rig.telegram).await, Outbound::Notice { .. }));
    settle().await;
    let row = |dir: &str, sender: &str, text: &str| (dir.to_string(), "kakao:alice".to_string(), sender.to_string(), text.to_string());
    assert_eq!(message_log(&rig.dir), [row("in", "alice", "/help"), row("out", "ragon", &help)]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(rig.dir.join("message-log.jsonl")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[tokio::test]
async fn kw6_with_the_switch_off_nothing_is_logged_and_turning_it_off_needs_no_restart() {
    let mut off = rig("kw6off", default_script(), false, |config| with_message_log(config, false));
    off.inbound.send(text("kakao:alice", "/help")).unwrap();
    assert!(matches!(next_settled(&mut off.kakao).await, Outbound::Notice { .. }));
    settle().await;
    assert!(!off.dir.join("message-log.jsonl").exists());

    let mut on = rig("kw6on", default_script(), false, |config| with_message_log(config, true));
    on.inbound.send(text("kakao:alice", "/help")).unwrap();
    assert!(matches!(next_settled(&mut on.kakao).await, Outbound::Notice { .. }));
    settle().await;
    let logged = message_log(&on.dir);
    assert_eq!(logged.len(), 2);
    std::fs::write(on.dir.join("user-config.toml"), "[features]\nmessage_log = false\n").unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    on.inbound.send(text("kakao:alice", "/help")).unwrap();
    assert!(matches!(next_settled(&mut on.kakao).await, Outbound::Notice { .. }));
    settle().await;
    assert_eq!(message_log(&on.dir), logged);
}

/// Messages logged before the switch went off still go after their 30 days.
#[tokio::test]
async fn kw6_old_messages_go_after_30_days_also_while_the_log_is_off() {
    let rig = rig("kw6old", default_script(), false, |config| {
        with_message_log(config, false);
        let old = json!({ "t": 1, "dir": "in", "chat": "kakao:alice", "sender": "alice", "text": "old" });
        ragon_web_server::auth::write_private(&config.dir.join("message-log.jsonl"), &format!("{old}\n")).unwrap();
    });
    for _ in 0..50 {
        if message_log(&rig.dir).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(message_log(&rig.dir).is_empty());
}

/// `/status` answers with the chat's thread, whether it is answering, and the air gap: before a turn, while one
/// runs, and at `/airgapped on`.
#[tokio::test]
async fn status_names_the_thread_whether_it_answers_and_the_air_gap() {
    let gap = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read = gap.clone();
    let mut rig = rig_with("status-reply", default_script(), Box::new(move || read.load(std::sync::atomic::Ordering::SeqCst)), |_| {});
    let status = async |rig: &mut Rig| {
        rig.inbound.send(text("matrix:!s:x", "/status")).unwrap();
        loop {
            if let Outbound::Notice { chat, text } = next(&mut rig.matrix).await
                && text.starts_with("Thread: ")
            {
                assert_eq!(chat, "matrix:!s:x");
                break text;
            }
        }
    };
    assert_eq!(status(&mut rig).await, "Thread: none (the next message starts one)\nAnswering: no\nAir gap: off");

    rig.inbound.send(text("matrix:!s:x", "Fix the parser")).unwrap();
    settle().await;
    assert_eq!(status(&mut rig).await, "Thread: Fix the parser\nAnswering: yes\nAir gap: off");

    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    settle().await;
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(status(&mut rig).await, "Thread: Fix the parser\nAnswering: no\nAir gap: on");
}

/// Without accounts on this node `/whoami` and `/sessions` say so.
#[tokio::test]
async fn whoami_and_sessions_say_that_this_node_has_no_accounts() {
    let mut rig = rig("no-accounts", default_script(), false, |_| {});
    let said = "This node has no accounts: everyone paired with this bot talks to it as its owner.";
    for command in ["/whoami", "/sessions"] {
        rig.inbound.send(text("matrix:!s:x", command)).unwrap();
        assert_eq!(next(&mut rig.matrix).await, Outbound::Notice { chat: "matrix:!s:x".into(), text: said.into() }, "{command}");
    }
}

#[tokio::test]
async fn stop_after_new_still_stops_the_running_turn() {
    let cases = [
        ("stop-after-new-command", text(CHAT, "/stop")),
        ("stop-after-new-button", Inbound::Stop { chat: CHAT.to_owned() }),
    ];
    for (tag, stop) in cases {
        let mut rig = rig(tag, default_script(), false, |_| {});
        rig.inbound.send(text(CHAT, "something slow")).unwrap();
        settle().await;
        rig.inbound.send(text(CHAT, "/new")).unwrap();
        settle().await;
        rig.inbound.send(stop).unwrap();
        settle().await;
        assert_eq!(rig.log.params("turn/interrupt"), [json!({ "threadId": "th1", "turnId": "tu1" })]);
    }
}

/// The link is down when a turn passes its bound: the interrupt is sent again, once it can be.
#[tokio::test]
async fn a_limit_interrupt_that_failed_is_sent_again() {
    let inner = default_script();
    let failed = Arc::new(Mutex::new(false));
    let script: Script = Arc::new(move |method, params| {
        if method == "turn/start" {
            // The test runtime can resume after the old sampling deadline.
            std::thread::sleep(Duration::from_millis(1_600));
        }
        if method == "turn/interrupt" && !std::mem::replace(&mut *failed.lock().unwrap(), true) {
            return Err("ragon web is not reachable".to_string());
        }
        inner(method, params)
    });
    let mut rig = rig("interrupt-again", script, false, |config| {
        config.settings.answer_budget = Some(Duration::from_millis(200));
        config.grace = Duration::from_millis(200);
        config.recheck_interval = Duration::from_millis(100);
    });
    rig.inbound.send(text(CHAT, "compare these two purifiers")).unwrap();
    rig.log.wait_for("turn/interrupt", 2).await;
    // Leave time for the configured 100 ms retry and the hub's 250 ms tick to send an extra one.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let interrupt = json!({ "threadId": "th1", "turnId": "tu1" });
    assert_eq!(rig.log.params("turn/interrupt"), [interrupt.clone(), interrupt], "one that failed, one that got through, no more");
}

/// The card stays on the screen across a restart; a reply to it then is not a new task for the model.
#[tokio::test]
async fn a_reply_to_a_card_from_before_the_restart_is_not_a_prompt() {
    let room = "matrix:!r:x";
    let mut before = rig("card-restart", default_script(), false, |_| {});
    before.inbound.send(text(room, "offer me three things")).unwrap();
    settle().await;
    let question = json!([{ "id": "q1", "header": "", "question": "Which one?", "options": [{ "label": "Rice", "description": "" }, { "label": "Tea", "description": "" }] }]);
    before.events.send(json!({ "id": 55, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": question } })).unwrap();
    while !matches!(next(&mut before.matrix).await, Outbound::Approval { .. }) {}
    let dir = before.dir.clone();
    std::fs::write(before.dir.join("matrix.json"), r#"{"homeserver":"http://127.0.0.1:6167","user_id":"@ragon:x","access_token":"t","allowed":["@u:x"]}"#).unwrap();
    std::fs::write(before.dir.join("matrix-state.json"), r#"{"rooms":{"@u:x":"!r:x"}}"#).unwrap();
    let mut after = rig("card-restarted", default_script(), false, |config| config.dir = dir);
    let Outbound::Notice { text: cut_off, .. } = next(&mut after.matrix).await else { panic!("no notice") };
    assert!(cut_off.contains("restarted"), "{cut_off}");
    after.inbound.send(text(room, "2")).unwrap();
    let Outbound::Notice { text: line, .. } = next_settled(&mut after.matrix).await else { panic!("no notice") };
    assert!(line.contains("expired"), "{line}");
    assert!(after.log.params("turn/start").is_empty() && after.log.params("turn/steer").is_empty(), "{:?}", after.log.methods());
    assert!(after.log.responses.lock().unwrap().is_empty());
    // Said once: the same words are a message from then on.
    after.inbound.send(text(room, "2")).unwrap();
    settle().await;
    assert_eq!(after.log.params("turn/start").len(), 1, "{:?}", after.log.methods());
    // A number meant for the old card does not answer the next one.
    after.events.send(json!({ "id": 56, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": question } })).unwrap();
    while !matches!(next(&mut after.matrix).await, Outbound::Approval { .. }) {}
    after.inbound.send(text(room, "2")).unwrap();
    settle().await;
    assert!(after.log.responses.lock().unwrap().is_empty(), "a bare number after a restart names no card");
}

/// #6370: a change to an automation that `ragon web` could not make does not close as approved.
#[tokio::test]
async fn a_failed_automation_change_does_not_close_as_approved() {
    let mut rig = rig("failed-automation", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "drop the daily check")).unwrap();
    let _ = next(&mut rig.telegram).await;
    settle().await;
    let params = json!({ "threadId": "th1", "turnId": "tu1", "callId": "c", "namespace": "codex_app", "tool": "automation_update", "arguments": { "mode": "delete", "id": "locked-check" } });
    rig.events.send(json!({ "id": 601, "method": "item/tool/call", "params": params })).unwrap();
    loop {
        if let Outbound::Approval { .. } = next(&mut rig.telegram).await {
            break;
        }
    }
    rig.inbound.send(text(CHAT, "YES")).unwrap();
    let outcome = loop {
        if let Outbound::ApprovalClosed { outcome, .. } = next(&mut rig.telegram).await {
            break outcome;
        }
    };
    assert!(outcome.starts_with("Not done"), "the change failed, but the card says {outcome:?}");
    settle().await;
    assert_eq!(rig.log.responses.lock().unwrap().last().unwrap().1["success"], false);
}

/// Pairs the test chat as `ragon chat setup telegram` leaves it on a node without accounts.
fn pair_telegram(dir: &std::path::Path) {
    std::fs::write(dir.join("telegram.json"), r#"{"users":[7]}"#).unwrap();
}

/// An answer under way with an accepted follow-up behind it, in a folder left as a stopped bridge
/// leaves it.
async fn cut_off_rig(tag: &str) -> Rig {
    let base = default_script();
    let refuse_steer: Script =
        Arc::new(move |method, params| if method == "turn/steer" { Err("no active turn".into()) } else { base(method, params) });
    let rig = rig(tag, refuse_steer, false, |_| {});
    rig.inbound.send(text(CHAT, "write a poem")).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "make it short")).unwrap();
    settle().await;
    rig
}

/// #6361: the restart note goes to no chat that is not paired any more.
#[tokio::test]
async fn a_restart_says_nothing_to_a_chat_that_is_not_paired() {
    let rig = cut_off_rig("restart-unpaired").await;
    assert_eq!(said_after_a_restart(&rig.dir).await, None);
}

/// #6361: a note the air gap held back at the start is said once the gap is off, and not again.
#[tokio::test]
async fn a_restart_note_held_back_by_the_air_gap_is_said_when_it_is_off() {
    let rig = cut_off_rig("restart-airgapped").await;
    pair_telegram(&rig.dir);
    let gap = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let read = gap.clone();
    let mut config = HubConfig::new(rig.dir.clone());
    config.report_interval = Duration::from_millis(100);
    // Nothing answers: the report look that shares the tick fails at once.
    let (agent, commands) = AgentHandle::channel();
    drop(commands);
    let mut hub = Hub::new(config, agent, Box::new(move || read.load(std::sync::atomic::Ordering::SeqCst)));
    let (tx, mut telegram) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tx);
    let (_inbound, inbound_rx) = mpsc::unbounded_channel();
    let (_events, events_rx) = mpsc::unbounded_channel();
    let running = tokio::spawn(hub.run(inbound_rx, events_rx));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(telegram.try_recv().is_err(), "nothing leaves while the air gap is on");
    gap.store(false, std::sync::atomic::Ordering::SeqCst);
    let said = tokio::time::timeout(Duration::from_secs(3), telegram.recv()).await.ok().flatten();
    assert!(matches!(&said, Some(Outbound::Notice { text, .. }) if text.starts_with("The bridge restarted")), "{said:?}");
    running.abort();
    assert_eq!(said_after_a_restart(&rig.dir).await, None, "said once");
}

/// What a bridge started again over `dir` says first on Telegram, or nothing within a second.
async fn said_after_a_restart(dir: &std::path::Path) -> Option<Outbound> {
    let (agent, _commands) = AgentHandle::channel();
    let mut hub = Hub::new(HubConfig::new(dir.to_path_buf()), agent, Box::new(|| false));
    let (tx, mut telegram) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tx);
    let said = tokio::time::timeout(Duration::from_secs(1), telegram.recv()).await.ok().flatten();
    drop(hub);
    said
}

/// #6361: a follow-up that was accepted and the answer under way are not lost without a word when the
/// bridge is started again.
#[tokio::test]
async fn restart_recovers_or_reports_accepted_followups() {
    let base = default_script();
    let refuse_steer: Script =
        Arc::new(move |method, params| if method == "turn/steer" { Err("no active turn".into()) } else { base(method, params) });
    let mut rig = rig("restart-queued", refuse_steer, false, |_| {});
    rig.inbound.send(text(CHAT, "write a poem")).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "make it short")).unwrap();
    settle().await;
    let noted = Outbound::Notice { chat: CHAT.into(), text: "Noted: this goes in as soon as the current answer is done.".into() };
    let mut accepted = false;
    while let Ok(out) = rig.telegram.try_recv() {
        accepted |= out == noted;
    }
    assert!(accepted, "the follow-up was not accepted");
    pair_telegram(&rig.dir);
    assert_eq!(
        said_after_a_restart(&rig.dir).await,
        Some(Outbound::Notice {
            chat: CHAT.into(),
            text: "The bridge restarted: the answer under way will not arrive here, and the messages waiting for it were dropped. Send them again.".into()
        })
    );
}

/// #6361: nothing is said after a restart when every answer had arrived.
#[tokio::test]
async fn a_restart_after_a_finished_answer_says_nothing() {
    let rig = rig("restart-idle", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "write a poem")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    assert_eq!(said_after_a_restart(&rig.dir).await, None);
}
