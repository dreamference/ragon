//! The conversation model against a scripted agent: no `ragon web`, no messenger.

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
    responses: Arc<Mutex<Vec<(Value, Value)>>>,
    /// The threads `ragon web` says are at `/airgapped on`; "unreadable" makes every answer fail.
    sealed: Arc<Mutex<Vec<String>>>,
}

impl Log {
    fn methods(&self) -> Vec<String> {
        self.requests.lock().unwrap().iter().filter(|(m, _)| m != "web" && m != "configRequirements/read").map(|(m, _)| m.clone()).collect()
    }
    fn params(&self, method: &str) -> Vec<Value> {
        self.requests.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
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
        "configRequirements/read" => Ok(json!({ "requirements": null })),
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
    let dir = scratch(tag);
    let (agent, mut commands) = AgentHandle::channel();
    let log = Log::default();
    let agent_log = log.clone();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply } => {
                    agent_log.requests.lock().unwrap().push((method.clone(), params.clone()));
                    let _ = reply.send(script(&method, &params));
                }
                AgentCommand::Respond { id, result } => agent_log.responses.lock().unwrap().push((id, result)),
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
                AgentCommand::WebRequest { method, path, body, reply, confirmed } => {
                    let mut logged = json!({ "method": method, "path": path, "body": body });
                    if confirmed {
                        logged["confirmed"] = json!(true);
                    }
                    agent_log.requests.lock().unwrap().push(("web_request".to_string(), logged));
                    let answer = if (method == "PATCH" && path == "/api/automations/daily")
                        || (method == "POST" && path == "/api/automations")
                        || (method == "DELETE" && path == "/api/automations/daily")
                    {
                        Ok(json!({ "automation": { "id": "daily" } }))
                    } else {
                        Err("not found".to_string())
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
    let mut hub = Hub::new(config, agent, airgap);
    let (tg_tx, telegram) = mpsc::unbounded_channel();
    let (mx_tx, matrix) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tg_tx);
    hub.add_adapter("matrix", mx_tx);
    let (dc_tx, discord) = mpsc::unbounded_channel();
    hub.add_adapter("discord", dc_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    Rig { log, inbound, events, telegram, matrix, discord, dir }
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

#[tokio::test]
async fn no_declines_by_text_and_silence_declines_in_time() {
    let mut rig = rig("decline", default_script(), false, |config| config.approval_timeout = Duration::from_millis(300));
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


/// A message after a long silence starts a new thread and says how to go back; `/use 2` does.
#[tokio::test]
async fn a_message_after_a_long_silence_starts_a_new_thread() {
    let mut rig = rig("silence", default_script(), false, |config| {
        config.settings.new_thread_after = Some(Duration::from_millis(300));
    });
    rig.inbound.send(text(CHAT, "about a song")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    settle().await;
    // Soon after: the same thread.
    rig.inbound.send(text(CHAT, "and the chorus?")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    assert_eq!(rig.log.params("thread/start").len(), 1);
    tokio::time::sleep(Duration::from_millis(400)).await;
    while rig.telegram.try_recv().is_ok() {}
    rig.inbound.send(text(CHAT, "compare it with a Dyson")).unwrap();
    let notice = next_settled(&mut rig.telegram).await;
    let Outbound::Notice { text: line, .. } = notice else { panic!("{notice:?}") };
    assert!(line.starts_with("New thread (the last message was") && line.ends_with("; /use 2 to go back."), "{line}");
    settle().await;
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
        "configRequirements/read" => Ok(json!({ "requirements": null })),
        _ => Ok(json!({})),
    });
    let rig = rig("oldweb", script, false, |_| {});
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    settle().await;
    let starts = rig.log.params("thread/start");
    assert_eq!(starts, vec![json!({ "prompt": "chat", "windowTools": ["automation_update"] }), json!({ "prompt": "ask", "windowTools": ["automation_update"] })]);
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
#[tokio::test]
async fn the_morning_report_is_pushed_once_to_the_messengers_named() {
    let mut rig = rig("reports", default_script(), false, |config| config.report_interval = Duration::from_millis(150));
    rig.inbound.send(text("matrix:!r:x", "hello")).unwrap();
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    settle().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut pushed = Vec::new();
    while let Ok(out) = rig.matrix.try_recv() {
        if let Outbound::Message { markdown, .. } = out {
            pushed.push(markdown);
        }
    }
    assert_eq!(pushed.len(), 1, "once: {pushed:?}");
    assert!(pushed[0].starts_with("**Night Shift's report** (2015-10-21)") && pushed[0].contains("done"));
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
                AgentCommand::Request { method, params, reply } => {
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
    let mut rig = rig("sync-notices", default_script(), false, |config| config.report_interval = Duration::from_millis(150));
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

#[tokio::test]
async fn a_phone_create_or_delete_is_asked_first_and_sent_with_the_yes_only_after_it() {
    let mut rig = rig("auto-writes", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "/auto add Morning | FREQ=DAILY;BYHOUR=9 | check the build | /w/app")).unwrap();
    let (id, options, question) = loop {
        if let Outbound::Approval { id, options, text, .. } = next(&mut rig.telegram).await {
            break (id, options, text);
        }
    };
    assert_eq!(options, vec!["Yes", "No"]);
    assert!(question.contains("Morning") && question.contains("FREQ=DAILY;BYHOUR=9") && question.contains("check the build") && question.contains("/w/app"), "{question}");
    settle().await;
    assert!(rig.log.params("web_request").is_empty(), "nothing is sent before the answer");
    // Another chat cannot answer it.
    rig.inbound.send(Inbound::Answer { chat: "telegram:8".into(), approval: id.clone(), choice: 0 }).unwrap();
    settle().await;
    assert!(rig.log.params("web_request").is_empty());
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 0 }).unwrap();
    assert_eq!(notice_containing(&mut rig.telegram, "Created Morning.").await, "Created Morning.");
    let sent = rig.log.params("web_request");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["method"], "POST");
    assert_eq!(sent[0]["path"], "/api/automations");
    assert_eq!(sent[0]["confirmed"], true);
    assert_eq!(sent[0]["body"], json!({ "kind": "cron", "name": "Morning", "prompt": "check the build", "status": "ACTIVE", "rrule": "FREQ=DAILY;BYHOUR=9", "cwds": ["/w/app"] }));

    rig.inbound.send(text(CHAT, "/auto delete daily")).unwrap();
    let id = loop {
        if let Outbound::Approval { id, .. } = next(&mut rig.telegram).await {
            break id;
        }
    };
    rig.inbound.send(text(CHAT, "no")).unwrap();
    assert_eq!(next_settled(&mut rig.telegram).await, Outbound::ApprovalClosed { chat: CHAT.into(), id, outcome: "Not changed.".into() });
    assert_eq!(rig.log.params("web_request").len(), 1, "a NO sends nothing");
}

async fn tool_call(rig: &mut Rig, id: i64, arguments: Value) {
    rig.events.send(json!({ "id": id, "method": "item/tool/call", "params": { "threadId": "th1", "turnId": "tu1", "tool": "automation_update", "arguments": arguments } })).unwrap();
}

#[tokio::test]
async fn a_phone_thread_is_offered_the_automation_tool_and_its_writes_wait_for_the_owners_yes() {
    let mut rig = rig("auto-tool", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "make me a morning check")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("thread/start")[0], json!({ "prompt": "chat", "windowTools": ["automation_update"] }));

    // A create is asked first, in full; nothing is sent and the model is not answered yet.
    tool_call(&mut rig, 71, json!({ "mode": "create", "name": "Morning", "rrule": "FREQ=DAILY;BYHOUR=9", "prompt": "check the build", "cwds": ["/w/app"] })).await;
    let (id, question) = loop {
        if let Outbound::Approval { id, text, .. } = next(&mut rig.telegram).await {
            break (id, text);
        }
    };
    assert!(question.contains("Morning") && question.contains("FREQ=DAILY;BYHOUR=9") && question.contains("check the build") && question.contains("/w/app"), "{question}");
    settle().await;
    assert!(rig.log.params("web_request").is_empty());
    assert!(rig.log.responses.lock().unwrap().is_empty());
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 0 }).unwrap();
    assert_eq!(notice_containing(&mut rig.telegram, "Created Morning.").await, "Created Morning.");
    let sent = rig.log.params("web_request");
    assert_eq!((sent[0]["method"].clone(), sent[0]["confirmed"].clone()), (json!("POST"), json!(true)));
    assert_eq!(*rig.log.responses.lock().unwrap(), vec![(json!(71), ragon_chat::hub::tool_result(true, "Created Morning."))]);

    // A NO answers the model with a refusal and sends nothing.
    tool_call(&mut rig, 72, json!({ "mode": "delete", "id": "daily" })).await;
    loop {
        if let Outbound::Approval { .. } = next(&mut rig.telegram).await {
            break;
        }
    }
    rig.inbound.send(text(CHAT, "no")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("web_request").len(), 1);
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!(responses[1].0, json!(72));
    assert_eq!(responses[1].1["success"], false);

    // A view needs no question; a refused argument is answered at once with the reason and asks nothing.
    tool_call(&mut rig, 73, json!({ "mode": "view" })).await;
    settle().await;
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!(responses[2].0, json!(73));
    assert_eq!(responses[2].1["success"], true);
    assert!(responses[2].1["contentItems"][0]["text"].as_str().unwrap().contains("daily"), "{responses:?}");
    tool_call(&mut rig, 74, json!({ "mode": "create", "name": "x", "rrule": "FREQ=DAILY", "prompt": "p", "model": "other" })).await;
    settle().await;
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!((responses[3].0.clone(), responses[3].1["success"].clone()), (json!(74), json!(false)));
    assert!(responses[3].1["contentItems"][0]["text"].as_str().unwrap().contains("model"));
    assert!(rig.telegram.try_recv().map_or(true, |o| !matches!(o, Outbound::Approval { .. })));
}

#[tokio::test]
async fn a_stop_or_the_end_of_the_turn_refuses_a_waiting_automation_question() {
    let mut rig = rig("auto-tool-stop", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "make me a check")).unwrap();
    settle().await;
    tool_call(&mut rig, 81, json!({ "mode": "delete", "id": "daily" })).await;
    let id = loop {
        if let Outbound::Approval { id, .. } = next(&mut rig.telegram).await {
            break id;
        }
    };
    rig.inbound.send(text(CHAT, "/stop")).unwrap();
    settle().await;
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!((responses[0].0.clone(), responses[0].1["success"].clone()), (json!(81), json!(false)), "{responses:?}");
    // A late YES finds nothing open and writes nothing.
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 0 }).unwrap();
    settle().await;
    assert!(rig.log.params("web_request").is_empty());
    assert_eq!(rig.log.responses.lock().unwrap().len(), 1);

    // The turn ending does the same (a stopped turn takes no call; a new turn does).
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "interrupted", "items": [] } }))).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "again")).unwrap();
    settle().await;
    tool_call(&mut rig, 82, json!({ "mode": "delete", "id": "daily" })).await;
    let id = loop {
        if let Outbound::Approval { id, .. } = next(&mut rig.telegram).await {
            break id;
        }
    };
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    settle().await;
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!((responses[1].0.clone(), responses[1].1["success"].clone()), (json!(82), json!(false)), "{responses:?}");
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 0 }).unwrap();
    settle().await;
    assert!(rig.log.params("web_request").is_empty());
}

fn script_with_requirements(requirements: Result<Value, String>) -> Script {
    let base = default_script();
    Arc::new(move |method, params| if method == "configRequirements/read" { requirements.clone() } else { base(method, params) })
}

#[tokio::test]
async fn requirements_that_turn_in_app_automation_off_keep_the_tool_out_of_the_thread() {
    let off = json!({ "requirements": { "featureRequirements": { "in_app_local_automation": false } } });
    for (tag, answer) in [("auto-off", Ok(off)), ("auto-unreadable", Err("no".to_string())), ("auto-garbled", Ok(json!({}))),
        ("auto-str-flag", Ok(json!({ "requirements": { "featureRequirements": { "in_app_local_automation": "true" } } }))),
        ("auto-num-flag", Ok(json!({ "requirements": { "featureRequirements": { "in_app_local_automation": 1 } } }))),
        ("auto-bad-features", Ok(json!({ "requirements": { "featureRequirements": "on" } }))),
        ("auto-bad-req", Ok(json!({ "requirements": [] }))),
        ("auto-null-flag", Ok(json!({ "requirements": { "featureRequirements": { "in_app_local_automation": null } } })))] {
        let mut rig = rig(tag, script_with_requirements(answer), false, |_| {});
        rig.inbound.send(text(CHAT, "make me a check")).unwrap();
        settle().await;
        assert_eq!(rig.log.params("thread/start")[0], json!({ "prompt": "chat" }), "{tag}");
        // A call from a thread started before (or resumed) is refused, never asked.
        tool_call(&mut rig, 91, json!({ "mode": "delete", "id": "daily" })).await;
        settle().await;
        assert!(rig.log.params("web_request").is_empty());
        assert_eq!(rig.log.responses.lock().unwrap()[0].1["success"], false, "{tag}");
        assert!(rig.telegram.try_recv().map_or(true, |o| !matches!(o, Outbound::Approval { .. })));
    }
}

#[tokio::test]
async fn the_ask_fallback_obeys_the_same_requirements() {
    let off = json!({ "requirements": { "featureRequirements": { "in_app_local_automation": false } } });
    let mut rig = rig("auto-off-ask", Arc::new(move |method, params| match method {
        "configRequirements/read" => Ok(off.clone()),
        "thread/start" if params["prompt"] == "chat" => Err("no prompt named \"chat\" may be chosen here".to_string()),
        "thread/start" => Ok(json!({ "thread": { "id": "th1" } })),
        "turn/start" => Ok(json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } })),
        _ => Ok(json!({})),
    }), false, |_| {});
    rig.inbound.send(text(CHAT, "hello")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("thread/start"), vec![json!({ "prompt": "chat" }), json!({ "prompt": "ask" })]);
}

#[test]
fn the_requirements_gate_reads_strictly() {
    use ragon_chat::hub::{automation_allowed, thread_start_params};
    assert!(automation_allowed(&json!({ "requirements": null })));
    assert!(automation_allowed(&json!({ "requirements": { "featureRequirements": { "in_app_local_automation": true } } })));
    assert!(!automation_allowed(&json!({ "requirements": { "featureRequirements": { "in_app_local_automation": false } } })));
    assert!(!automation_allowed(&json!({})));
    assert!(!automation_allowed(&json!({ "requirements": { "featureRequirements": { "in_app_local_automation": null } } })), "a present null is not permission");
    assert!(automation_allowed(&json!({ "requirements": { "featureRequirements": {} } })), "an absent key is");
    for bad in [json!("x"), json!(true), json!([]), json!({ "featureRequirements": "x" }), json!({ "featureRequirements": [] }),
        json!({ "featureRequirements": { "in_app_local_automation": "true" } }), json!({ "featureRequirements": { "in_app_local_automation": 0 } }),
        json!({ "featureRequirements": { "in_app_local_automation": [false] } })] {
        assert!(!automation_allowed(&json!({ "requirements": bad })), "{bad}");
    }
    assert_eq!(thread_start_params("ask", false), json!({ "prompt": "ask" }));
}

#[test]
fn the_tool_arguments_are_read_strictly() {
    use ragon_chat::hub::{AutoOp, ToolCall, parse_tool_call};
    let ok = |v: Value| parse_tool_call(&v);
    assert_eq!(ok(json!({ "mode": "view" })), Ok(ToolCall::View(None)));
    assert_eq!(ok(json!({ "mode": "view", "id": "daily" })), Ok(ToolCall::View(Some("daily".into()))));
    assert_eq!(ok(json!({ "mode": "delete", "id": "daily" })), Ok(ToolCall::Write(AutoOp::Delete("daily".into()))));
    assert_eq!(
        ok(json!({ "mode": "update", "id": "daily", "status": "paused" })),
        Ok(ToolCall::Write(AutoOp::Edit { id: "daily".into(), field: "status".into(), value: "PAUSED".into() }))
    );
    for bad in [
        json!("text"),
        json!({}),
        json!({ "mode": "run", "id": "daily" }),
        json!({ "mode": "delete", "id": "../x" }),
        json!({ "mode": "delete", "id": "runs" }),
        json!({ "mode": "delete" }),
        json!({ "mode": "delete", "id": "daily", "extra": 1 }),
        json!({ "mode": "create", "name": "n", "rrule": "FREQ=DAILY", "prompt": "p", "kind": "heartbeat" }),
        json!({ "mode": "create", "name": "n", "rrule": "FREQ=DAILY", "prompt": "p", "destination": "thread" }),
        json!({ "mode": "create", "name": "n", "rrule": "FREQ=DAILY", "prompt": "p", "reasoningEffort": "high" }),
        json!({ "mode": "create", "name": "n\nPrompt: fake", "rrule": "FREQ=DAILY", "prompt": "p" }),
        json!({ "mode": "create", "name": "n", "rrule": "daily", "prompt": "p" }),
        json!({ "mode": "create", "name": "n", "rrule": "FREQ=DAILY", "prompt": "" }),
        json!({ "mode": "create", "name": "n", "rrule": "FREQ=DAILY", "prompt": "p".repeat(1501) }),
        json!({ "mode": "create", "name": "n", "rrule": "FREQ=DAILY", "prompt": "p", "cwds": ["/a", "/b"] }),
        json!({ "mode": "update", "id": "daily" }),
        json!({ "mode": "update", "id": "daily", "name": "a", "prompt": "b" }),
        json!({ "mode": "update", "id": "daily", "status": "DELETED" }),
        json!({ "mode": "update", "id": "daily", "model": "x" }),
    ] {
        assert!(parse_tool_call(&bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn automation_reports_push_once_to_the_messengers_named_and_stay_silent_when_airgapped() {
    let dir = scratch("auto-reports");
    let (agent, mut commands) = AgentHandle::channel();
    tokio::spawn(async move {
        let script = default_script();
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply } => {
                    let _ = reply.send(script(&method, &params));
                }
                AgentCommand::Web { path, reply, .. } => {
                    let answer = if path == "/api/automations/reports?after=0" {
                        json!({
                            "reports": [{ "run_id": "run-old", "stamp_ms": 1_000, "text": "**Old**\nOld\nragon://automations/run-old" }],
                            "latest": 1_000
                        })
                    } else if path == "/api/automations/reports?after=1000" {
                        json!({
                            "reports": [{ "run_id": "run-2", "stamp_ms": 2_000, "text": "**Daily check** (app)\nTwo findings\nragon://automations/run-2" }],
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

    // First look after a fresh start only notes `latest` (1000); nothing old is sent.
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
    hub.push_automation_reports().await;
    hub.push_automation_reports().await;
    let mut mx_msgs = Vec::new();
    while let Ok(out) = mx_rx.try_recv() {
        if let Outbound::Message { markdown, .. } = out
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
}

#[tokio::test]
async fn a_resumed_thread_reads_the_requirements_again_and_a_changed_answer_refuses_the_tool() {
    let requirements = Arc::new(Mutex::new(json!({ "requirements": null })));
    let base = default_script();
    let shared = requirements.clone();
    let mut rig = rig("auto-resume", Arc::new(move |method, params| if method == "configRequirements/read" { Ok(shared.lock().unwrap().clone()) } else { base(method, params) }), false, |_| {});
    rig.inbound.send(text(CHAT, "make me a check")).unwrap();
    settle().await;
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    // The requirements change while the connection is down; the thread is resumed, not started.
    *requirements.lock().unwrap() = json!({ "requirements": { "featureRequirements": { "in_app_local_automation": false } } });
    rig.events.send(json!({ "method": CONNECTED })).unwrap();
    settle().await;
    rig.inbound.send(text(CHAT, "one more")).unwrap();
    settle().await;
    assert_eq!(rig.log.params("thread/resume")[0]["threadId"], "th1");
    tool_call(&mut rig, 95, json!({ "mode": "delete", "id": "daily" })).await;
    settle().await;
    assert!(rig.log.params("web_request").is_empty());
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!(responses.last().unwrap().1["success"], false, "{responses:?}");
    assert!(rig.telegram.try_recv().map_or(true, |o| !matches!(o, Outbound::Approval { .. })));
}

async fn ask_delete(rig: &mut Rig, id: i64, turn: Option<&str>) {
    let mut params = json!({ "threadId": "th1", "tool": "automation_update", "arguments": { "mode": "delete", "id": "daily" } });
    if let Some(turn) = turn {
        params["turnId"] = json!(turn);
    }
    rig.events.send(json!({ "id": id, "method": "item/tool/call", "params": params })).unwrap();
}

#[tokio::test]
async fn a_call_for_another_turn_or_after_stop_is_refused_and_never_asked() {
    let mut rig = rig("auto-turn-bind", default_script(), false, |_| {});
    rig.inbound.send(text(CHAT, "make me a check")).unwrap();
    settle().await;
    // No turn id, and another turn's id, are refused.
    ask_delete(&mut rig, 101, None).await;
    ask_delete(&mut rig, 102, Some("old-turn")).await;
    settle().await;
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!(responses.iter().map(|r| (r.0.clone(), r.1["success"].clone())).collect::<Vec<_>>(), vec![(json!(101), json!(false)), (json!(102), json!(false))]);
    assert!(rig.telegram.try_recv().map_or(true, |o| !matches!(o, Outbound::Approval { .. })));
    // After Stop even the right turn's call is refused while the turn winds down.
    rig.inbound.send(text(CHAT, "/stop")).unwrap();
    settle().await;
    ask_delete(&mut rig, 103, Some("tu1")).await;
    settle().await;
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!((responses.last().unwrap().0.clone(), responses.last().unwrap().1["success"].clone()), (json!(103), json!(false)));
    assert!(rig.log.params("web_request").is_empty());
}

#[tokio::test]
async fn a_pending_tool_write_is_dropped_when_requirements_turn_off_across_a_reconnect() {
    let requirements = Arc::new(Mutex::new(json!({ "requirements": null })));
    let base = default_script();
    let shared = requirements.clone();
    let mut rig = rig("auto-revoke", Arc::new(move |method, params| if method == "configRequirements/read" { Ok(shared.lock().unwrap().clone()) } else { base(method, params) }), false, |_| {});
    rig.inbound.send(text(CHAT, "make me a check")).unwrap();
    settle().await;
    ask_delete(&mut rig, 111, Some("tu1")).await;
    let id = loop {
        if let Outbound::Approval { id, .. } = next(&mut rig.telegram).await {
            break id;
        }
    };
    *requirements.lock().unwrap() = json!({ "requirements": { "featureRequirements": { "in_app_local_automation": false } } });
    rig.events.send(json!({ "method": CONNECTED })).unwrap();
    settle().await;
    let responses = rig.log.responses.lock().unwrap().clone();
    assert_eq!((responses[0].0.clone(), responses[0].1["success"].clone()), (json!(111), json!(false)), "{responses:?}");
    // The YES that comes after finds nothing and writes nothing.
    rig.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice: 0 }).unwrap();
    settle().await;
    assert!(rig.log.params("web_request").is_empty());
}
