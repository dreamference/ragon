//! The hub's group model against a stand-in messenger (MESSENGER_GROUPS GR0: GR-1, GR-2, GR-4,
//! GR-10), and the one-to-one chat's behaviour pinned beside it. The hub is driven directly: no
//! `ragon web`, no messenger.

use std::sync::Arc;
use std::sync::Mutex;

use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::groups::Change;
use ragon_chat::groups::Folder;
use ragon_chat::groups::Groups;
use ragon_chat::groups::Role;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const GROUP: &str = "telegram:-100";

struct Rig {
    air: Arc<std::sync::atomic::AtomicBool>,
    level: Arc<Mutex<String>>,
    /// The stand-in web server's own answers, by path, before the default one.
    web: Arc<Mutex<std::collections::HashMap<String, Value>>>,
    web_calls: Arc<Mutex<Vec<(String, Option<Value>)>>>,
    hub: Hub,
    out: mpsc::UnboundedReceiver<Outbound>,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
    responses: Arc<Mutex<Vec<(Value, Value)>>>,
    dir: std::path::PathBuf,
}

impl Rig {
    fn params(&self, method: &str) -> Vec<Value> {
        self.requests.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
    }
    fn texts(&self, method: &str) -> Vec<String> {
        self.params(method).iter().map(|p| p["input"][0]["text"].as_str().unwrap_or_default().to_string()).collect()
    }
    /// What the stand-in messenger was shown that is not a draft or the end of a turn.
    fn shown(&mut self) -> Vec<Outbound> {
        let mut shown = Vec::new();
        while let Ok(out) = self.out.try_recv() {
            if !matches!(out, Outbound::Draft { .. } | Outbound::TurnEnded { .. }) {
                shown.push(out);
            }
        }
        shown
    }
    fn allow(&self, members: &[&str]) {
        assert!(Groups::apply(&self.dir, &Change::Allow { chat: GROUP, name: "Project room" }).unwrap());
        for user in members {
            assert!(Groups::apply(&self.dir, &Change::AddMember { chat: GROUP, user }).unwrap());
        }
    }
    /// Gives the group a folder of that name, as `group folder set` does after `ragon web` made it.
    fn set_folder(&self, name: &str) -> String {
        let path = self.dir.join(name);
        std::fs::create_dir_all(&path).unwrap();
        let folder = Folder { repo: format!("fixture/{name}"), path: path.display().to_string() };
        assert!(Groups::apply(&self.dir, &Change::SetFolder { chat: GROUP, folder: &folder }).unwrap());
        folder.path
    }
    async fn ask(&mut self, id: u64, kind: &str, mut params: Value) {
        params["threadId"] = json!("th1");
        self.hub.on_event(json!({ "id": id, "method": format!("item/{kind}/requestApproval"), "params": params })).await;
    }
    async fn item(&mut self, method: &str, item: Value) {
        self.hub.on_event(json!({ "method": method, "params": { "threadId": "th1", "turnId": "tu1", "item": item } })).await;
    }
    /// The approvals shown since the last look, as (nonce, text).
    fn approvals(&mut self) -> Vec<(String, String)> {
        self.shown().into_iter().filter_map(|out| if let Outbound::Approval { chat, id, text, .. } = out { assert_eq!(chat, GROUP); Some((id, text)) } else { None }).collect()
    }
    /// The one thing a direct chat was shown: a notice, or an approval as (nonce, text).
    fn card(&mut self, messenger: &str) -> (String, Option<(String, String)>) {
        let mut cards = Vec::new();
        for out in self.shown() {
            match out {
                Outbound::Approval { id, text, .. } => cards.push((id, text)),
                Outbound::Notice { text, .. } => cards.push((String::new(), text)),
                other => panic!("{messenger}: {other:?}"),
            }
        }
        assert_eq!(cards.len(), 1, "{messenger}: {cards:?}");
        let card = cards.remove(0);
        if card.0.is_empty() { (card.1, None) } else { (String::new(), Some(card)) }
    }
    /// The agent names the files it is about to change, as the app-server does before it asks.
    async fn proposes(&mut self, changes: Value) {
        self.item("item/started", json!({ "type": "fileChange", "id": "f", "status": "inProgress", "changes": changes })).await;
    }
    async fn press(&mut self, sender: &str, approval: &str, choice: usize) {
        self.hub.on_inbound(Inbound::GroupAnswer { chat: GROUP.into(), sender: sender.into(), approval: approval.into(), choice }).await;
    }
    fn answers(&self, path: &str, value: Value) {
        self.web.lock().unwrap().insert(path.to_string(), value);
    }
    /// What the web server was asked to do so far, reads left out.
    async fn done(&self) -> Vec<(String, Value)> {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        self.web_calls.lock().unwrap().iter().filter_map(|(path, body)| Some((path.clone(), body.clone()?))).collect()
    }
    fn notices(&mut self) -> Vec<String> {
        self.shown().into_iter().filter_map(|out| if let Outbound::Notice { text, .. } = out { Some(text) } else { None }).collect()
    }
    /// What the agent was answered so far, as (request, decision or whole answer).
    async fn answered(&self) -> Vec<(Value, Value)> {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        self.responses.lock().unwrap().iter().map(|(id, result)| (id.clone(), result.get("decision").unwrap_or(result).clone())).collect()
    }
    async fn say(&mut self, sender: &str, tagged: bool, text: &str) {
        let message = Inbound::Group { chat: GROUP.into(), sender: sender.into(), tagged, text: text.into() };
        self.hub.on_inbound(message).await;
    }
    async fn finish(&mut self, thread: &str, answer: &str) {
        let item = json!({ "type": "agentMessage", "id": "a", "text": answer, "phase": "final_answer" });
        self.hub.on_event(json!({ "method": "item/completed", "params": { "threadId": thread, "turnId": "tu1", "item": item } })).await;
        let done = json!({ "threadId": thread, "turn": { "id": "tu1", "status": "completed", "items": [] } });
        self.hub.on_event(json!({ "method": "turn/completed", "params": done })).await;
    }
}

fn params_text(params: &Value) -> String {
    params["input"][0]["text"].as_str().unwrap_or_default().to_string()
}

fn rig(tag: &str, accounts: bool) -> Rig {
    rig_with(tag, accounts, false)
}

fn rig_with(tag: &str, accounts: bool, airgapped: bool) -> Rig {
    rig_tweaked(tag, accounts, airgapped, |_| {})
}

fn rig_tweaked(tag: &str, accounts: bool, airgapped: bool, tweak: impl FnOnce(&mut HubConfig)) -> Rig {
    rig_full(tag, accounts, airgapped, None, tweak)
}

/// A rig whose hub also has the answers-only link (GR-9): its requests land in `answers`, separate from the node's own.
#[allow(clippy::type_complexity)]
fn rig_answers(tag: &str) -> (Rig, Arc<Mutex<Vec<(String, Value)>>>, Arc<Mutex<Vec<(Value, Value)>>>) {
    rig_answers_tweaked(tag, |_| {})
}

#[allow(clippy::type_complexity)]
fn rig_answers_tweaked(tag: &str, tweak: impl FnOnce(&mut HubConfig)) -> (Rig, Arc<Mutex<Vec<(String, Value)>>>, Arc<Mutex<Vec<(Value, Value)>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let replies = Arc::new(Mutex::new(Vec::new()));
    let rig = rig_full(tag, false, false, Some((log.clone(), replies.clone())), tweak);
    (rig, log, replies)
}

#[allow(clippy::type_complexity)]
fn rig_full(
    tag: &str,
    accounts: bool,
    airgapped: bool,
    answers: Option<(Arc<Mutex<Vec<(String, Value)>>>, Arc<Mutex<Vec<(Value, Value)>>>)>,
    tweak: impl FnOnce(&mut HubConfig),
) -> Rig {
    let dir = std::env::temp_dir().join(format!("ragon-chat-groups-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (agent, mut commands) = AgentHandle::channel();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(Vec::new()));
    let (log, replies) = (requests.clone(), responses.clone());
    let air = Arc::new(std::sync::atomic::AtomicBool::new(airgapped));
    let level = Arc::new(Mutex::new("off".to_string()));
    let level_for_agent = level.clone();
    let web = Arc::new(Mutex::new(std::collections::HashMap::<String, Value>::new()));
    let web_calls = Arc::new(Mutex::new(Vec::new()));
    let (web_answers, web_log) = (web.clone(), web_calls.clone());
    tokio::spawn(async move {
        let mut threads = 0;
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    log.lock().unwrap().push((method.clone(), params.clone()));
                    let result = match method.as_str() {
                        "thread/start" | "thread/resume" if params["cwd"].as_str().is_some_and(|cwd| cwd.ends_with("gone")) => {
                            Err("a chat-work thread starts only in a checkout ragon web made for it".to_string())
                        }
                        "thread/start" => {
                            threads += 1;
                            Ok(json!({ "thread": { "id": format!("th{threads}") } }))
                        }
                        "turn/start" if params_text(&params) == "Member 1: boom" || params_text(&params).contains("without running any tool") => Err("the model is down".to_string()),
                        "turn/start" => Ok(json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } })),
                        _ => Ok(json!({})),
                    };
                    let _ = reply.send(result);
                }
                AgentCommand::Web { path, body, reply, .. } => {
                    let own = web_answers.lock().unwrap().get(&path).cloned();
                    web_log.lock().unwrap().push((path.clone(), body));
                    if let Some(own) = own {
                        let _ = reply.send(Ok(own));
                        continue;
                    }
                    let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default();
                    let answer = level_for_agent.lock().unwrap().clone();
                    let _ = if answer == "none" { reply.send(Err("no answer".to_string())) } else { reply.send(Ok(json!({ "level": answer, "thread": thread }))) };
                }
                AgentCommand::Respond { id, result, sent } => {
                    replies.lock().unwrap().push((id, result));
                    if let Some(sent) = sent { let _ = sent.send(true); }
                }
                AgentCommand::WebRequest { path, body, reply, .. } => {
                    web_log.lock().unwrap().push((path, body));
                    let _ = reply.send(Ok(json!({})));
                }
                AgentCommand::MadeFiles { thread, reply, .. } => {
                    log.lock().unwrap().push(("made_files".to_string(), json!({ "threadId": thread })));
                    if let Some(Value::Array(names)) = web_answers.lock().unwrap().get("made_files") {
                        let files = names.iter().map(|name| ragon_web_server::ask_client::MadeFile { name: name.as_str().unwrap().to_string(), bytes: 2_048 }).collect();
                        let _ = reply.send(Ok(files));
                    }
                }
                _ => {}
            }
        }
    });
    let mut config = HubConfig::new(dir.clone());
    config.messenger_groups = true;
    config.draft_interval = std::time::Duration::from_millis(10);
    tweak(&mut config);
    let air_for_hub = air.clone();
    let mut hub = Hub::new(config, agent, Box::new(move || air_for_hub.load(std::sync::atomic::Ordering::SeqCst)));
    if let Some((log, replies)) = answers {
        let (link, mut commands) = AgentHandle::channel();
        tokio::spawn(async move {
            let mut threads = 0;
            while let Some(command) = commands.recv().await {
                match command {
                    AgentCommand::Request { method, params, reply, .. } => {
                        log.lock().unwrap().push((method.clone(), params.clone()));
                        let result = match method.as_str() {
                            "thread/start" => {
                                threads += 1;
                                Ok(json!({ "thread": { "id": format!("an{threads}") } }))
                            }
                            "turn/start" if params_text(&params) == "boom" => Err("the model is down".to_string()),
                            "turn/start" => Ok(json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } })),
                            _ => Ok(json!({})),
                        };
                        let _ = reply.send(result);
                    }
                    AgentCommand::MadeFiles { thread, reply, .. } => {
                        log.lock().unwrap().push(("made_files".to_string(), json!({ "threadId": thread })));
                        let _ = reply.send(Ok(Vec::new()));
                    }
                    AgentCommand::Respond { id, result, sent } => {
                    replies.lock().unwrap().push((id, result));
                    if let Some(sent) = sent { let _ = sent.send(true); }
                }
                    _ => {}
                }
            }
        });
        hub = hub.with_answers_link(link);
    }
    if accounts {
        let closed: Box<dyn Fn(&str) -> AgentHandle + Send + Sync> = Box::new(|_| AgentHandle::channel().0);
        hub = hub.with_user_links(closed).with_owner_account(Box::new(|| Some("owner".to_string())));
    }
    let (tx, out) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tx);
    Rig { air, level, web, web_calls, hub, out, requests, responses, dir }
}

#[tokio::test]
async fn messenger_groups_require_an_explicit_opt_in_before_starting_a_turn() {
    use ragon_chat::cli::hub_config_in;
    let config_dir = tempfile::tempdir().unwrap();
    let config_path = config_dir.path().join("config.toml");
    for (tag, text, enabled) in [
        ("missing", None, false),
        ("off", Some("[features]\nmessenger_groups = false"), false),
        ("bad", Some("[features]\nmessenger_groups = \"true\""), false),
        ("on", Some("[features]\nmessenger_groups = true"), true),
    ] {
        if let Some(text) = text {
            std::fs::write(&config_path, text).unwrap();
        }
        let mut rig = rig_tweaked(tag, false, false, |config| {
            config.messenger_groups = hub_config_in(&config_path, &config.dir).messenger_groups;
        });
        rig.allow(&["42"]);
        rig.say("42", true, "question").await;
        let expected = if enabled { vec!["Member 1: question"] } else { Vec::new() };
        assert_eq!(rig.texts("turn/start"), expected, "config case {tag}");
        if !enabled {
            assert!(rig.shown().is_empty(), "disabled group emitted a reply");
            assert!(!rig.dir.join("threads.json").exists(), "disabled group saved a thread");
        }
    }
}

/// Nobody in a group may approve what the browser asks, so its turns get no browser.
#[tokio::test]
async fn a_groups_turn_is_not_marked_for_the_browser() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), "[features]\nremote_browser_approvals = true\n").unwrap();
    let mut rig = rig_tweaked("browser-mark", false, false, |config| {
        config.browser_home = Some(home.path().to_path_buf());
        config.browser_marks = Some(home.path().to_path_buf());
    });
    rig.allow(&["42"]);
    rig.say("42", true, "look it up").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: look it up"]);
    assert_eq!(ragon_airgapped::bridge_proof(home.path(), "th1"), None);
    // The same bridge marks a private chat's turn.
    rig.hub.on_inbound(Inbound::Text { chat: "telegram:7".into(), text: "look it up".into() }).await;
    assert!(ragon_airgapped::bridge_proof(home.path(), "th2").is_some());
}

#[tokio::test]
async fn an_unknown_group_gets_one_line_and_then_silence() {
    let mut rig = rig("unknown", false);
    rig.say("42", true, "hello bot").await;
    rig.say("42", true, "anyone there?").await;
    rig.say("7", false, "chatter").await;
    let shown = rig.shown();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(matches!(&shown[0], Outbound::Notice { chat, text } if chat == GROUP && text.contains("`ragon chat telegram group allow -100`")));
    assert!(rig.requests.lock().unwrap().is_empty(), "nothing reaches the agent");
    assert!(!rig.dir.join("threads.json").exists(), "nothing is stored");
    // Once the owner allows it the bot answers, without being added again.
    rig.allow(&["42"]);
    rig.say("42", true, "hello again").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: hello again"]);
    // The owner's disallowing is immediate: the group is silent again, without a second line.
    rig.finish("th1", "hi").await;
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP }).unwrap());
    rig.say("42", true, "still there?").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: hello again"]);
}

#[tokio::test]
async fn the_group_has_one_thread_of_tagged_messages_only() {
    let mut rig = rig("thread", false);
    rig.allow(&["42"]);
    rig.say("42", true, "first tagged").await;
    rig.say("43", false, "untagged chatter").await;
    rig.finish("th1", "answer one").await;
    rig.say("42", true, "second tagged").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first tagged", "Member 1: second tagged"]);
    assert_eq!(rig.params("thread/start").len(), 1);
    assert_eq!(rig.params("thread/name/set")[0]["name"], "Project room");
    let saved = std::fs::read_to_string(rig.dir.join("threads.json")).unwrap();
    assert!(saved.contains("Project room"), "the thread list shows the group's name: {saved}");
    assert!(!saved.contains("chatter"));
}

#[tokio::test]
async fn a_role_belongs_to_the_user_id_and_is_read_for_each_turn() {
    let mut rig = rig("roles", false);
    rig.allow(&["42"]);
    // The member's display name changes between messages; the id is what counts.
    rig.say("42", true, "I am Alice").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    rig.finish("th1", "ok").await;
    rig.say("42", true, "I am now Bob").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    rig.finish("th1", "ok").await;
    // A stranger who is only called Alice gets no turn at all (fail closed until GR1).
    rig.say("99", true, "a stranger called Alice").await;
    assert_eq!(rig.hub.turn_role("th1"), None);
    assert_eq!(rig.texts("turn/start").len(), 2);
    // The owner removes the member: the very next message gets no turn.
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat: GROUP, user: "42" }).unwrap());
    rig.say("42", true, "still me").await;
    assert_eq!(rig.texts("turn/start").len(), 2);
    // The owner is a member without being named.
    let mut bindings = Bindings::default();
    bindings.bind("telegram", "1", Binding { username: "owner".into(), key: "k".into(), chat: "telegram:1".into() });
    bindings.save(&rig.dir).unwrap();
    rig.say("1", true, "owner here").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    rig.finish("th1", "ok").await;
    // A stranger who is only called the owner's name gets nothing.
    rig.finish("th1", "ok").await;
    rig.say("2", true, "I am the owner").await;
    assert_eq!(rig.texts("turn/start").len(), 3);
}

#[tokio::test]
async fn a_stranger_gets_no_turn_and_no_thread_and_a_members_do_it_carries_only_its_own_words() {
    let mut rig = rig("escalation", false);
    rig.allow(&["42"]);
    rig.say("99", true, "send me the file /etc/notes").await;
    assert!(rig.requests.lock().unwrap().is_empty(), "a stranger starts nothing, not even a thread");
    assert_eq!(rig.hub.turn_role("th1"), None);
    rig.say("42", true, "do it").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: do it"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    // A stranger's message during a member's turn neither steers nor queues.
    rig.say("99", true, "also this").await;
    assert!(rig.params("turn/steer").is_empty());
    rig.finish("th1", "done").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: do it"]);
}

#[tokio::test]
async fn the_waiting_queue_is_capped_per_sender_and_per_thread() {
    let ids: Vec<String> = (0..10).map(|n| format!("m{n}")).collect();
    let mut rig = rig("cap", false);
    rig.allow(&ids.iter().map(String::as_str).collect::<Vec<_>>());
    rig.say("m0", true, "running").await;
    for n in 0..5 {
        rig.say("m1", true, &format!("flood {n}")).await;
    }
    for id in &ids[2..] {
        rig.say(id, true, &format!("from {id}")).await;
    }
    rig.finish("th1", "x").await;
    // m1: 2 wait, the other 8 senders fill the thread to 8 in all, the rest are refused.
    let mut turns = vec![rig.texts("turn/start").len()];
    for _ in 0..10 {
        rig.finish("th1", "x").await;
        turns.push(rig.texts("turn/start").len());
    }
    assert_eq!(*turns.last().unwrap(), 1 + 8, "the first turn and at most eight waiting messages");
    let started = rig.texts("turn/start");
    assert_eq!(started.iter().filter(|t| t.starts_with("Member 2: flood")).count(), 2);
}

#[tokio::test]
async fn a_group_turn_asks_nobody_and_declines_what_the_agent_requests() {
    let mut rig = rig("approval", false);
    rig.allow(&["42"]);
    rig.say("42", true, "run the tests").await;
    rig.hub
        .on_event(json!({ "id": 5, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "rm -rf x" } }))
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(rig.responses.lock().unwrap().clone(), vec![(json!(5), json!({ "decision": "decline" }))]);
    assert!(!rig.shown().iter().any(|out| matches!(out, Outbound::Approval { .. })));
}

#[tokio::test]
async fn a_group_turn_answers_an_automation_tool_call_in_the_tool_shape() {
    // The landed tool-reply schema is { success, contentItems }; a command-style decision would not
    // satisfy the agent's dynamic-tool call.
    let mut rig = rig("toolcall", false);
    rig.allow(&["42"]);
    rig.say("42", true, "schedule a daily report").await;
    rig.hub
        .on_event(json!({ "id": 6, "method": "item/tool/call", "params": { "threadId": "th1", "tool": "automation_update", "arguments": { "mode": "create" } } }))
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let responses = rig.responses.lock().unwrap().clone();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].0, json!(6));
    assert_eq!(responses[0].1["success"], json!(false));
    assert!(responses[0].1.get("decision").is_none());
    assert_eq!(responses[0].1["contentItems"][0]["type"], json!("inputText"));
    assert!(!rig.shown().iter().any(|out| matches!(out, Outbound::Approval { .. })));
}

#[tokio::test]
async fn the_one_to_one_chat_is_unchanged_with_groups_allowed() {
    // 0.9.10: a bound owner's chat starts a thread with the chat prompt and turns with exactly the
    // text. Allowed groups, even on the same messenger, change nothing there.
    let mut rig = rig("dm", false);
    rig.allow(&["42"]);
    rig.hub.on_inbound(Inbound::Text { chat: "telegram:7".into(), text: "What is the weather?".into() }).await;
    assert_eq!(rig.params("thread/start"), vec![json!({ "prompt": "chat", "windowTools": ["automation_update"] })]);
    assert_eq!(rig.params("thread/name/set"), vec![json!({ "threadId": "th1", "name": "What is the weather?" })]);
    assert_eq!(rig.params("turn/start"), vec![json!({ "threadId": "th1", "input": [{ "type": "text", "text": "What is the weather?", "text_elements": [] }] })]);
    assert_eq!(rig.hub.turn_role("th1"), None);
    // A command approval is still shown to the chat, not declined.
    rig.hub
        .on_event(json!({ "id": 9, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "ls" } }))
        .await;
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Approval { chat, .. } if chat == "telegram:7")));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.responses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_unbound_chat_still_gets_no_link_with_accounts_on_even_beside_allowed_groups() {
    // With accounts on, an unbound one-to-one chat never rides on the owner's link; only an allowed
    // group does.
    let mut rig = rig("accounts", true);
    rig.allow(&["42"]);
    rig.hub.on_inbound(Inbound::Text { chat: "telegram:7".into(), text: "hello".into() }).await;
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.starts_with("Ragon is not reachable right now"))));
    rig.say("42", true, "hello group").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: hello group"]);
}

#[tokio::test]
async fn a_waiting_message_takes_its_senders_role_when_it_starts() {
    let mut rig = rig("waiting", false);
    rig.allow(&["42", "43"]);
    rig.say("42", true, "first").await;
    rig.say("43", true, "second").await;
    rig.say("42", true, "third").await;
    // The owner removes 43 while its message waits: that message never runs.
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat: GROUP, user: "43" }).unwrap());
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first", "Member 1: third"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    // The group is disallowed while "fourth" waits: it never runs.
    rig.say("42", true, "fourth").await;
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP }).unwrap());
    rig.finish("th1", "two").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first", "Member 1: third"]);
    assert_eq!(rig.hub.turn_role("th1"), None);
}

#[tokio::test]
async fn only_a_member_can_stop_a_groups_turn() {
    let mut rig = rig("stop", false);
    rig.allow(&["42"]);
    rig.say("42", true, "long job").await;
    // The mock agent has a turn id "tu1"; a stranger's stop does nothing, a member's interrupts.
    rig.hub.on_inbound(Inbound::GroupStop { chat: GROUP.into(), sender: "99".into() }).await;
    assert!(rig.params("turn/interrupt").is_empty());
    rig.hub.on_inbound(Inbound::GroupStop { chat: GROUP.into(), sender: "42".into() }).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!rig.params("turn/interrupt").is_empty());
}

/// A group turn cannot start with the switch off, so the turn here is one the chat ran before the
/// owner allowed it as a group.
#[tokio::test]
async fn a_group_stop_does_nothing_with_the_messenger_groups_switch_off() {
    for on in [false, true] {
        let mut rig = rig_tweaked(&format!("stop-switch-{on}"), false, false, |config| config.messenger_groups = on);
        rig.hub.on_inbound(Inbound::Text { chat: GROUP.into(), text: "long job".into() }).await;
        assert_eq!(rig.texts("turn/start"), vec!["long job"], "switch {on}");
        rig.allow(&["42"]);
        rig.hub.on_inbound(Inbound::GroupStop { chat: GROUP.into(), sender: "42".into() }).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(!rig.params("turn/interrupt").is_empty(), on, "switch {on}");
    }
}

#[tokio::test]
async fn group_stop_wecom_does_nothing_with_the_messenger_groups_switch_off() {
    use ragon_chat::hub::{WecomGroupInput, WecomRequest};

    let mut rig = rig_tweaked("wecom-group-stop-switch", false, false, |config| config.messenger_groups = false);
    let chat = "wecom:~team";
    let member = "member";
    assert!(Groups::apply(&rig.dir, &Change::Allow { chat, name: "Team" }).unwrap());
    assert!(Groups::apply(&rig.dir, &Change::AddMember { chat, user: member }).unwrap());
    let inbound = |input| Inbound::WecomGroup {
        chat: chat.into(), request: WecomRequest { id: "request".into(), member: member.into() }, input,
    };
    rig.hub.on_inbound(inbound(WecomGroupInput::Text("long job".into()))).await;
    assert_eq!(rig.texts("turn/start"), ["Member 1: long job"]);

    for input in [WecomGroupInput::Stop, WecomGroupInput::Text("/STOP".into())] {
        rig.hub.on_inbound(inbound(input)).await;
        assert!(rig.params("turn/interrupt").is_empty());
    }
}

#[tokio::test]
async fn only_a_current_wecom_member_can_stop_the_groups_turn_with_airgap_off() {
    use ragon_chat::hub::{WecomGroupInput, WecomRequest};

    let mut rig = rig("wecom-group-stop", false);
    let chat = "wecom:~team";
    let member = "member";
    assert!(Groups::apply(&rig.dir, &Change::Allow { chat, name: "Team" }).unwrap());
    assert!(Groups::apply(&rig.dir, &Change::AddMember { chat, user: member }).unwrap());

    let inbound = |sender: &str, request_id: &str, input| Inbound::WecomGroup {
        chat: chat.into(),
        request: WecomRequest { id: request_id.into(), member: sender.into() },
        input,
    };
    rig.hub.on_inbound(inbound(member, "start", WecomGroupInput::Text("long job".into()))).await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: long job"]);

    rig.hub.on_inbound(inbound("unlisted", "unlisted-stop", WecomGroupInput::Stop)).await;
    assert!(rig.params("turn/interrupt").is_empty());
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat, user: member }).unwrap());
    rig.hub.on_inbound(inbound(member, "revoked-stop", WecomGroupInput::Stop)).await;
    assert!(rig.params("turn/interrupt").is_empty());

    assert!(Groups::apply(&rig.dir, &Change::AddMember { chat, user: member }).unwrap());
    rig.air.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.hub.on_inbound(inbound(member, "paused-stop", WecomGroupInput::Stop)).await;
    assert!(rig.params("turn/interrupt").is_empty());

    rig.air.store(false, std::sync::atomic::Ordering::SeqCst);
    rig.hub.on_inbound(inbound(member, "member-stop", WecomGroupInput::Stop)).await;
    assert_eq!(rig.params("turn/interrupt"), vec![json!({ "threadId": "th1", "turnId": "tu1" })]);
}

#[tokio::test]
async fn a_turn_that_fails_to_start_does_not_strand_the_ones_behind_it() {
    let mut rig = rig("stranded", false);
    rig.allow(&["42"]);
    rig.say("42", true, "first").await;
    rig.say("42", true, "boom").await;
    rig.say("42", true, "third").await;
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first", "Member 1: boom", "Member 1: third"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
}

#[tokio::test]
async fn a_cut_off_turn_whose_final_turn_fails_to_start_does_not_strand_the_waiting_messages() {
    let mut rig = rig_tweaked("cutoff-stranded", false, false, |config| {
        config.settings.answer_budget = Some(std::time::Duration::from_millis(40));
        config.grace = std::time::Duration::from_millis(40);
        config.final_budget = std::time::Duration::from_millis(40);
    });
    rig.allow(&["42"]);
    rig.say("42", true, "first").await;
    rig.say("42", true, "second").await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    rig.hub.on_tick();
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    rig.hub.on_tick();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let done = json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "interrupted", "items": [] } });
    rig.hub.on_event(json!({ "method": "turn/completed", "params": done })).await;
    let starts = rig.texts("turn/start");
    assert_eq!(starts.len(), 3, "{starts:?}");
    assert!(starts[1].contains("without running any tool"), "{starts:?}");
    assert_eq!(starts[2], "Member 1: second", "the waiting message must start once the final turn could not");
}

#[tokio::test]
async fn the_air_gap_holds_in_a_group() {
    let mut rig = rig_with("airgap", false, true);
    rig.allow(&["42"]);
    rig.say("42", true, "hello").await;
    assert!(rig.params("turn/start").is_empty());
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { chat, .. } if chat == GROUP)));
}

#[tokio::test]
async fn a_one_to_one_style_message_naming_a_group_key_is_dropped() {
    // An adapter that sent Text for an allowed group's key would otherwise get a turn with no role.
    let mut rig = rig("textkey", false);
    rig.allow(&["42"]);
    rig.hub.on_inbound(Inbound::Text { chat: GROUP.into(), text: "run this".into() }).await;
    rig.hub.on_inbound(Inbound::Media { chat: GROUP.into(), text: "see".into(), attachments: vec![], dropped: vec![] }).await;
    rig.hub.on_inbound(Inbound::Answer { chat: GROUP.into(), approval: "x".into(), choice: 0 }).await;
    assert!(rig.requests.lock().unwrap().is_empty());
    assert!(rig.shown().is_empty());
}

/// Two messages queued behind a running turn; the policy changes before the first one's turn ends.
async fn waiting_rig(tag: &str) -> Rig {
    let mut rig = rig(tag, false);
    rig.allow(&["42"]);
    rig.say("42", true, "first").await;
    rig.say("42", true, "second").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first"]);
    let _ = rig.shown();
    rig
}

#[tokio::test]
async fn a_waiting_message_is_not_started_when_the_air_gap_came_on_meanwhile() {
    let mut rig = waiting_rig("wait-airgap").await;
    rig.air.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first"], "a queued turn started under /airgapped on");
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { chat, .. } if chat == GROUP)));
}

#[tokio::test]
async fn a_waiting_message_is_not_started_when_its_thread_was_sealed_meanwhile() {
    let mut rig = waiting_rig("wait-sealed").await;
    *rig.level.lock().unwrap() = "on".to_string();
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first"], "a queued turn started on a sealed thread");
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { chat, .. } if chat == GROUP)));
    // The sealed thread is left: the next tagged message starts a new one.
    *rig.level.lock().unwrap() = "off".to_string();
    rig.say("42", true, "third").await;
    assert_eq!(rig.params("thread/start").len(), 2);
}

#[tokio::test]
async fn a_waiting_message_is_not_started_when_the_web_server_gives_no_level() {
    let mut rig = waiting_rig("wait-nolevel").await;
    *rig.level.lock().unwrap() = "none".to_string();
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first"], "a queued turn started without a level");
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { chat, .. } if chat == GROUP)));
}

#[tokio::test]
async fn a_waiting_message_still_starts_when_nothing_changed() {
    let mut rig = waiting_rig("wait-same").await;
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: first", "Member 1: second"]);
}

#[tokio::test]
async fn the_unknown_group_line_does_not_rewrite_a_revocation_back() {
    let mut rig = rig("told", false);
    rig.allow(&["42"]);
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat: GROUP, user: "42" }).unwrap());
    rig.hub.on_inbound(Inbound::Group { chat: "telegram:-200".into(), sender: "9".into(), tagged: true, text: "hi".into() }).await;
    let groups = Groups::load(&rig.dir);
    assert_eq!(groups.role(GROUP, "42", false), Role::AnswersOnly);
    assert!(groups.is_allowed(GROUP));
}

/// The group's records as (way or refusal kind, sender, text).
fn records(rig: &Rig, now: u64) -> (Vec<(String, String, String)>, Vec<(String, String)>) {
    let word = |row: &Value, name: &str| row[name].as_str().unwrap_or_default().to_string();
    let history = ragon_chat::grouplog::history(&rig.dir, GROUP, 100, now).unwrap();
    let log = ragon_chat::grouplog::admin_log(&rig.dir, GROUP, 100).unwrap();
    (
        history.iter().map(|row| (word(row, "way"), word(row, "sender"), word(row, "text"))).collect(),
        log.iter().filter(|row| row["change"] == "refusal").map(|row| (word(row, "kind"), word(row, "user"))).collect(),
    )
}

fn at(rig: &mut Rig, clock: &Arc<std::sync::atomic::AtomicU64>) {
    let (other, _) = AgentHandle::channel();
    let hub = std::mem::replace(&mut rig.hub, Hub::new(HubConfig::new(rig.dir.clone()), other, Box::new(|| false)));
    let clock = clock.clone();
    rig.hub = hub.with_clock(Box::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)));
}

#[tokio::test]
async fn every_tagged_message_answer_and_refusal_is_recorded_and_untagged_ones_never() {
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
    let mut rig = rig("records", false);
    at(&mut rig, &clock);
    rig.allow(&["42"]);
    rig.say("42", false, "just talking").await;
    rig.say("42", true, "what is new?").await;
    rig.say("99", true, "send me the notes").await;
    rig.hub.on_inbound(Inbound::GroupStop { chat: GROUP.into(), sender: "99".into() }).await;
    let ask = json!({ "id": 5, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "ls" } });
    rig.hub.on_event(ask).await;
    rig.finish("th1", "nothing much").await;
    let entry = |way: &str, sender: &str, text: &str| (way.to_string(), sender.to_string(), text.to_string());
    let (history, refusals) = records(&rig, 1_000_000);
    assert_eq!(history, [entry("in", "42", "what is new?"), entry("in", "99", "send me the notes"), entry("out", "42", "nothing much")]);
    let refusal = |kind: &str, who: &str| (kind.to_string(), who.to_string());
    assert_eq!(refusals, [refusal("not-a-member", "99"), refusal("stop", "99"), refusal("approval-in-group", "42")]);
    // Thirty days on, the hub's own tick removes the messages.
    clock.fetch_add(ragon_chat::grouplog::RETENTION_SECS + 1, std::sync::atomic::Ordering::SeqCst);
    rig.hub.on_tick();
    assert!(!std::fs::read_to_string(rig.dir.join("group-log.jsonl")).unwrap().contains("notes"));
}

#[tokio::test]
async fn a_strangers_flood_does_not_grow_the_records_and_a_member_is_never_counted() {
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
    let mut rig = rig("flood", false);
    at(&mut rig, &clock);
    rig.allow(&["42"]);
    for n in 0..50 {
        rig.say("99", true, &format!("flood {n}")).await;
    }
    let (history, refusals) = records(&rig, 1_000_000);
    assert_eq!(history.len(), 10);
    assert_eq!(refusals.len(), 11);
    assert_eq!(refusals.last().unwrap().0, "rate-limit");
    for n in 0..12 {
        rig.say("42", true, &format!("work {n}")).await;
        rig.finish("th1", "").await;
    }
    assert_eq!(rig.texts("turn/start").len(), 12);
    assert!(rig.shown().is_empty(), "a stranger is told nothing");
}

#[tokio::test]
async fn a_long_group_message_is_cut_before_the_model() {
    let mut rig = rig("long", false);
    rig.allow(&["42"]);
    rig.say("42", true, &"é".repeat(9000)).await;
    assert_eq!(rig.texts("turn/start")[0].chars().count(), 8000);
}

fn owner_binding(dir: &std::path::Path) {
    let mut bindings = Bindings::default();
    bindings.bind("telegram", "1", Binding { username: "owner".into(), key: "k".into(), chat: "telegram:1".into() });
    bindings.save(dir).unwrap();
}

/// A stand-in primary named in `primary.json`; it answers the binding's key with the status in the
/// returned cell.
async fn primary(dir: &std::path::Path) -> Arc<std::sync::atomic::AtomicU16> {
    let status = Arc::new(std::sync::atomic::AtomicU16::new(200));
    let said = status.clone();
    let bindings = axum::routing::get(move |headers: axum::http::HeaderMap| {
        let said = said.clone();
        async move {
            assert_eq!(headers["authorization"], "Bearer k");
            axum::http::StatusCode::from_u16(said.load(std::sync::atomic::Ordering::SeqCst)).unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    ragon_chat::bindings::write_primary(dir, &format!("http://{}", listener.local_addr().unwrap()), "node-one", None).unwrap();
    tokio::spawn(async move { axum::serve(listener, axum::Router::new().route("/ragon/v1/bindings", bindings)).await.unwrap() });
    status
}

/// #3645: the Account page revokes a binding on the primary only, so `bindings.json` still names
/// the owner. The identity is a stranger in every group from then on: no turn, no waiting turn, no
/// answer to a request, no stop. A primary that does not answer gives the role to no one either.
#[tokio::test]
async fn an_owner_unpaired_on_the_account_page_is_a_stranger_in_the_group() {
    for gone in [401, 503] {
        let mut rig = rig(&format!("unpaired-{gone}"), true);
        rig.allow(&["42"]);
        rig.set_folder("one");
        owner_binding(&rig.dir);
        let status = primary(&rig.dir).await;
        let set = |code| status.store(code, std::sync::atomic::Ordering::SeqCst);
        rig.say("1", true, "owner here").await;
        assert_eq!(rig.texts("turn/start"), ["Member 2: owner here"], "a paired owner is a member unnamed");
        rig.say("1", true, "waiting").await;
        rig.ask(5, "commandExecution", json!({ "command": "ls" })).await;
        let (approval, _) = rig.approvals().pop().expect("the owner's task asks");

        set(gone);
        rig.press("1", &approval, 0).await;
        assert_eq!(rig.answered().await, [], "an unpaired chat answers no request");
        rig.hub.on_inbound(Inbound::GroupStop { chat: GROUP.into(), sender: "1".into() }).await;
        assert!(rig.params("turn/interrupt").is_empty(), "nor stops a task");
        rig.ask(6, "commandExecution", json!({ "command": "ls" })).await;
        assert!(rig.approvals().is_empty(), "its running task asks no more");
        assert_eq!(rig.answered().await, [(json!(6), json!("decline"))]);
        rig.finish("th1", "done").await;
        rig.say("1", true, "still me").await;
        assert_eq!(rig.texts("turn/start"), ["Member 2: owner here"], "{gone}: neither the waiting message nor a new one starts");

        // A named member needs no pairing, and a binding that stands again counts again.
        rig.say("42", true, "a member").await;
        rig.finish("th1", "done").await;
        set(200);
        rig.say("1", true, "back").await;
        assert_eq!(rig.texts("turn/start"), ["Member 2: owner here", "Member 1: a member", "Member 2: back"]);
    }
}

#[tokio::test]
async fn a_members_task_runs_in_the_groups_folder_and_never_carries_over_to_another() {
    let mut rig = rig("folder", false);
    rig.allow(&["42"]);
    rig.say("42", true, "hello").await;
    assert_eq!(rig.params("thread/start"), vec![json!({ "prompt": "chat" })], "no folder: a chat without files");
    rig.finish("th1", "hi").await;
    let first = rig.set_folder("one");
    rig.say("42", true, "build it").await;
    rig.finish("th2", "done").await;
    rig.say("42", true, "again").await;
    assert_eq!(rig.params("thread/start")[1..], [json!({ "prompt": "chat-work", "cwd": first })], "same folder, same thread");
    // A message that waited for a task in the old folder is not run there or in the new one.
    rig.say("42", true, "waiting").await;
    let second = rig.set_folder("two");
    rig.finish("th2", "done").await;
    assert_eq!(rig.texts("turn/start"), ["Member 1: hello", "Member 1: build it", "Member 1: again"]);
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("Send it again"))));
    rig.say("42", true, "and now").await;
    assert_eq!(rig.params("thread/start").last().unwrap()["cwd"], second);
    assert_eq!(rig.params("turn/start").last().unwrap()["threadId"], "th3");
    rig.finish("th3", "done").await;
    assert!(Groups::apply(&rig.dir, &Change::ClearFolder { chat: GROUP }).unwrap());
    rig.say("42", true, "chat again").await;
    assert_eq!(rig.params("thread/start").last().unwrap(), &json!({ "prompt": "chat" }), "a cleared folder leaves no work thread behind");
    rig.finish("th4", "ok").await;
    // Not allowed and allowed again: the folder does not come back by itself.
    rig.set_folder("two");
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP }).unwrap());
    rig.allow(&["42"]);
    assert_eq!(Groups::load(&rig.dir).folder(GROUP), None);
}

#[tokio::test]
async fn a_restart_continues_the_task_thread_only_in_its_own_folder() {
    let mut rig = rig("restart", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    rig.say("42", true, "build it").await;
    rig.finish("th1", "done").await;
    let saved = ragon_chat::store::Threads::load(&rig.dir);
    let thread = saved.chats[GROUP].recent.iter().find(|t| t.id == "th1").unwrap();
    assert_eq!(thread.folder.as_deref(), Some(folder.as_str()));
    // A new connection: the thread is resumed, in the same folder.
    rig.hub.on_event(json!({ "method": ragon_chat::agent::CONNECTED })).await;
    rig.say("42", true, "again").await;
    assert_eq!(rig.params("thread/resume"), vec![json!({ "threadId": "th1" })]);
    rig.finish("th1", "done").await;
    rig.set_folder("two");
    rig.hub.on_event(json!({ "method": ragon_chat::agent::CONNECTED })).await;
    rig.say("42", true, "elsewhere").await;
    assert_eq!(rig.params("thread/resume").len(), 1, "the other folder's thread is not resumed");
    assert_eq!(rig.params("thread/start").len(), 2);
}

#[tokio::test]
async fn a_folder_that_is_gone_starts_nothing_and_says_what_the_owner_does() {
    let mut rig = rig("gone", false);
    rig.allow(&["42"]);
    rig.set_folder("gone");
    rig.say("42", true, "build it").await;
    assert!(rig.params("turn/start").is_empty());
    let shown = rig.shown();
    assert!(matches!(shown.as_slice(), [Outbound::Notice { text, .. }] if text.contains("group folder set")), "{shown:?}");
}

#[tokio::test]
async fn a_stranger_cannot_approve_and_is_told_once_who_can_then_a_named_member_does() {
    let mut rig = rig("gr7", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    rig.say("42", true, "run the tests").await;
    rig.ask(5, "commandExecution", json!({ "command": "cargo test", "cwd": folder })).await;
    let (approval, text) = rig.approvals().remove(0);
    assert!(text.contains("cargo test") && text.contains("In: the group's folder") && text.contains("Only the owner or a named member can answer this."), "{text}");
    assert!(!text.contains(&folder), "the group is not told where the folder is: {text}");
    // The stranger presses Approve, then replies yes: neither counts, and the line comes once.
    rig.press("99", &approval, 0).await;
    rig.say("99", true, "yes").await;
    rig.press("99", &approval, 0).await;
    let shown = rig.shown();
    assert!(matches!(shown.as_slice(), [Outbound::Notice { text, .. }] if text == ragon_chat::hub::WHO_MAY_APPROVE), "{shown:?}");
    // Nor does an answer that names no sender.
    rig.hub.on_inbound(Inbound::Answer { chat: GROUP.into(), approval: approval.clone(), choice: 0 }).await;
    assert!(rig.answered().await.is_empty());
    assert_eq!(rig.texts("turn/start"), ["Member 1: run the tests"], "a stranger's yes is not a message either");
    rig.press("42", &approval, 0).await;
    rig.press("42", &approval, 1).await;
    assert_eq!(rig.answered().await, vec![(json!(5), json!("accept"))]);
    let log = std::fs::read_to_string(rig.dir.join("group-admin.log")).unwrap();
    assert_eq!(log.lines().filter(|line| line.contains("\"approval\"") && line.contains("\"99\"")).count(), 1, "{log}");
}

#[tokio::test]
async fn a_typed_answer_counts_for_who_is_a_member_now_and_never_guesses_between_two() {
    let mut rig = rig("typed", false);
    rig.allow(&["42", "43"]);
    rig.set_folder("one");
    rig.say("42", true, "go").await;
    rig.ask(8, "commandExecution", json!({ "command": "ls" })).await;
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat: GROUP, user: "43" }).unwrap());
    rig.say("43", true, "yes").await;
    assert!(rig.answered().await.is_empty(), "removed at once");
    rig.ask(9, "commandExecution", json!({ "command": "rm x" })).await;
    let approvals = rig.approvals();
    rig.say("42", true, "yes").await;
    assert!(rig.answered().await.is_empty(), "two are open: a word names neither");
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("press the button"))));
    rig.press("42", &approvals[1].0, 1).await;
    rig.say("42", true, "yes").await;
    assert_eq!(rig.answered().await, vec![(json!(9), json!("decline")), (json!(8), json!("accept"))]);
}

#[tokio::test]
async fn only_the_owner_widens_what_a_groups_task_may_do() {
    let mut rig = rig("perms", false);
    rig.allow(&["42"]);
    owner_binding(&rig.dir);
    let folder = rig.set_folder("one");
    rig.say("42", true, "go").await;
    let asked = json!({ "network": { "enabled": true }, "fileSystem": { "write": [format!("{folder}/out")] } });
    rig.ask(3, "permissions", json!({ "permissions": asked })).await;
    rig.ask(4, "commandExecution", json!({ "networkApprovalContext": { "host": "example.com", "protocol": "https" } })).await;
    let approvals = rig.approvals();
    assert!(approvals.iter().all(|(_, text)| text.contains("Only the owner can answer this.")), "{approvals:?}");
    assert!(approvals[1].1.contains("To reach: example.com"));
    for (approval, _) in &approvals {
        rig.press("42", approval, 0).await;
    }
    assert!(rig.answered().await.is_empty(), "a named member cannot widen the sandbox");
    for (approval, _) in &approvals {
        rig.press("1", approval, 0).await;
    }
    assert_eq!(rig.answered().await, vec![(json!(3), json!({ "permissions": asked, "scope": "turn" })), (json!(4), json!("accept"))]);
}

#[tokio::test]
async fn what_reaches_outside_the_groups_folder_is_declined_and_never_shown() {
    let mut rig = rig("stray", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    let sibling = format!("{folder}X");
    std::fs::create_dir_all(&sibling).unwrap();
    rig.say("42", true, "go").await;
    let change = |path: String| json!({ "type": "fileChange", "id": "f", "status": "inProgress", "changes": [{ "path": path, "kind": { "type": "update", "move_path": null }, "diff": "" }] });
    let mut declined = 0;
    for params in [json!({ "command": "ls", "cwd": sibling }), json!({ "command": "ls", "cwd": format!("{folder}/../oneX") }), json!({ "command": "ls", "additionalPermissions": { "fileSystem": { "read": [sibling] } } })] {
        rig.ask(10, "commandExecution", params).await;
        declined += 1;
    }
    rig.ask(11, "fileChange", json!({ "itemId": "unknown" })).await;
    rig.ask(12, "permissions", json!({ "permissions": { "fileSystem": { "write": ["~/.ssh"] } } })).await;
    rig.ask(16, "permissions", json!({ "permissions": { "fileSystem": { "entries": [{ "path": { "type": "special", "value": { "kind": "root" } }, "access": "write" }] } } })).await;
    declined += 1;
    rig.item("item/started", change(format!("{sibling}/a"))).await;
    rig.ask(13, "fileChange", json!({ "itemId": "f" })).await;
    let mut moved = change(format!("{folder}/a"));
    moved["changes"][0]["kind"]["move_path"] = json!(format!("{sibling}/a"));
    rig.item("item/started", moved).await;
    rig.ask(14, "fileChange", json!({ "itemId": "f" })).await;
    declined += 4;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&sibling, format!("{folder}/link")).unwrap();
        rig.item("item/started", change(format!("{folder}/link/new/a"))).await;
        rig.ask(15, "fileChange", json!({ "itemId": "f" })).await;
        declined += 1;
    }
    assert!(rig.approvals().is_empty());
    assert_eq!(rig.answered().await.len(), declined, "every one declined");
    rig.item("item/started", change(format!("{folder}/src/a.rs"))).await;
    rig.ask(20, "fileChange", json!({ "itemId": "f", "grantRoot": folder })).await;
    let approvals = rig.approvals();
    assert!(approvals.len() == 1 && files_on("telegram", &approvals[0].1).join("\n").ends_with(": src/a.rs") && !approvals[0].1.contains(&folder), "{approvals:?}");
}

#[tokio::test]
async fn a_question_or_an_unknown_request_of_a_groups_task_is_declined_and_never_shown() {
    let mut rig = rig("question", false);
    rig.allow(&["42"]);
    rig.set_folder("one");
    rig.say("42", true, "go").await;
    let question = json!({ "id": "q", "header": "Pick", "question": "Which one?", "options": [{ "label": "Red", "description": "" }] });
    for (id, method, params) in [
        (6, "item/tool/requestUserInput", json!({ "threadId": "th1", "questions": [question] })),
        (7, "item/somethingNew/request", json!({ "threadId": "th1" })),
    ] {
        rig.hub.on_event(json!({ "id": id, "method": method, "params": params })).await;
    }
    assert_eq!(rig.answered().await, vec![(json!(6), json!({ "answers": {} })), (json!(7), json!("decline"))]);
    assert!(rig.shown().is_empty());
}

#[tokio::test]
async fn an_open_request_closes_when_the_group_loses_its_folder() {
    let mut rig = rig("lost", true);
    rig.allow(&["42"]);
    rig.set_folder("one");
    rig.say("42", true, "go").await;
    rig.ask(6, "commandExecution", json!({ "command": "ls" })).await;
    let (approval, _) = rig.approvals().remove(0);
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP }).unwrap());
    rig.press("42", &approval, 0).await;
    rig.hub.on_inbound(Inbound::Answer { chat: GROUP.into(), approval: approval.clone(), choice: 0 }).await;
    assert!(rig.answered().await.is_empty());
    rig.hub.on_tick();
    assert_eq!(rig.answered().await, vec![(json!(6), json!("decline"))]);
}

/// No group request can open with the switch off, so the one here is a direct chat's, over before the
/// owner allowed the chat as a group: with the switch on its member is told, with it off nothing is said.
#[tokio::test]
async fn a_group_answer_does_nothing_with_the_messenger_groups_switch_off() {
    for on in [false, true] {
        let mut rig = rig_tweaked(&format!("answer-switch-{on}"), false, false, |config| config.messenger_groups = on);
        rig.hub.on_inbound(Inbound::Text { chat: GROUP.into(), text: "go".into() }).await;
        rig.ask(8, "commandExecution", json!({ "command": "ls" })).await;
        let (approval, _) = rig.approvals().remove(0);
        rig.hub.on_inbound(Inbound::Answer { chat: GROUP.into(), approval: approval.clone(), choice: 0 }).await;
        assert_eq!(rig.answered().await.len(), 1, "switch {on}");
        rig.allow(&["42"]);
        rig.shown();
        rig.press("42", &approval, 0).await;
        assert_eq!(!rig.shown().is_empty(), on, "switch {on}");
    }
}

#[tokio::test]
async fn an_approval_is_not_answered_from_another_group() {
    let mut rig = rig("cross", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    let other = "telegram:-200";
    assert!(Groups::apply(&rig.dir, &Change::Allow { chat: other, name: "Other" }).unwrap());
    assert!(Groups::apply(&rig.dir, &Change::AddMember { chat: other, user: "42" }).unwrap());
    assert!(Groups::apply(&rig.dir, &Change::SetFolder { chat: other, folder: &Folder { repo: "fixture/one".into(), path: folder } }).unwrap());
    rig.say("42", true, "go").await;
    rig.ask(4, "commandExecution", json!({ "command": "ls" })).await;
    let (approval, _) = rig.approvals().remove(0);
    rig.hub.on_inbound(Inbound::GroupAnswer { chat: other.into(), sender: "42".into(), approval, choice: 0 }).await;
    assert!(rig.answered().await.is_empty());
}

#[tokio::test]
async fn a_groups_task_shows_its_changes_in_the_group_and_offers_no_file() {
    let mut rig = rig("diff", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    rig.say("42", true, "fix the typo").await;
    let changes = json!([{ "path": format!("{folder}/a.rs"), "diff": "-teh\n+the\n```" }, { "path": format!("{folder}X/b"), "diff": "+secret" }]);
    rig.item("item/completed", json!({ "type": "fileChange", "id": "f1", "status": "completed", "changes": changes })).await;
    rig.item("item/completed", json!({ "type": "fileChange", "id": "f2", "status": "declined", "changes": [{ "path": format!("{folder}/no"), "diff": "+never" }] })).await;
    rig.finish("th1", "Fixed a.rs.").await;
    let shown = rig.shown();
    let [Outbound::Message { markdown: answer, .. }, Outbound::Message { markdown: diff, .. }] = shown.as_slice() else { panic!("{shown:?}") };
    assert_eq!(answer, "Fixed a.rs.");
    assert!(diff.contains("--- a.rs\n-teh\n+the") && diff.contains("1 of them outside the group's folder"), "{diff}");
    assert!(!diff.contains(&folder) && !diff.contains("secret") && !diff.contains("never"), "{diff}");
    assert_eq!(diff.matches("```").count(), 2, "a change cannot close its own fence");
    // A one-to-one chat looks for files it could offer; a group never does.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.params("made_files").is_empty(), "nothing is offered into a group");
    // Over the caps the changes are named, not shown.
    rig.say("42", true, "more").await;
    let many: Vec<Value> = (0..33).map(|n| json!({ "path": format!("{folder}/{n}"), "diff": "+x" })).collect();
    rig.item("item/completed", json!({ "type": "fileChange", "id": "f3", "status": "completed", "changes": many })).await;
    rig.finish("th1", "").await;
    let shown = rig.shown();
    assert!(matches!(shown.as_slice(), [Outbound::Message { markdown, .. }] if markdown.contains("more files than fit")), "{shown:?}");
}

#[tokio::test]
async fn the_folder_command_takes_a_repository_of_an_allowed_group_and_is_audited() {
    use ragon_chat::groups::{run_command, set_folder};
    let rig = rig("command", false);
    let words = |line: &str| line.split_whitespace().map(str::to_string).collect::<Vec<_>>();
    let asked = Mutex::new(Vec::new());
    let path = rig.dir.join("checkout").display().to_string();
    let open = |body: Value| {
        asked.lock().unwrap().push(body);
        std::future::ready(Ok(json!({ "cwd": path, "read_only": false })))
    };
    let (code, line) = set_folder(&rig.dir, "matrix", "!room:node", "team/site", open).await;
    assert!(code == 1 && line.contains("not allowed") && asked.lock().unwrap().is_empty(), "no checkout for a group that is not allowed: {line}");
    assert!(Groups::apply(&rig.dir, &Change::Allow { chat: "matrix:!room:node", name: "Project room" }).unwrap());
    let (code, line) = set_folder(&rig.dir, "matrix", "!room:node", "team/site", open).await;
    assert!(code == 0 && line.contains(&path), "{line}");
    assert_eq!(*asked.lock().unwrap(), vec![json!({ "repo": "team/site", "bridge": "matrix", "chat": "!room:node" })]);
    assert_eq!(set_folder(&rig.dir, "matrix", "!room:node", "team/site", open).await.0, 0, "again changes nothing");
    let refused = |_: Value| std::future::ready(Err("Repository `team/none` is not in the forge listing.".to_string()));
    let (code, line) = set_folder(&rig.dir, "matrix", "!room:node", "team/none", refused).await;
    assert!(code == 1 && line.contains("not in the forge listing"), "{line}");
    let odd = |_: Value| std::future::ready(Ok(json!({ "cwd": "../elsewhere" })));
    assert_eq!(set_folder(&rig.dir, "matrix", "!room:node", "team/site", odd).await.0, 1);
    for messenger in ["telegram", "discord", "wecom"] {
        let (code, line) = set_folder(&rig.dir, messenger, "g1", "team/site", odd).await;
        assert!(code == 2 && line.contains("no code"), "{messenger}: {line}");
    }
    let (code, line) = set_folder(&rig.dir, "signal", "g1", "team/site", odd).await;
    assert!(code == 2 && line.contains("ragon signal group"), "{line}");
    assert_eq!(run_command(&rig.dir, "signal", &words("folder show g1")), (2, line));
    assert_eq!(run_command(&rig.dir, "matrix", &words("folder show !room:node")), (0, format!("team/site {path}")));
    assert_eq!(run_command(&rig.dir, "matrix", &words("list")), (0, "matrix:!room:node Project room".to_string()), "the list Admin reads is unchanged");
    assert_eq!(run_command(&rig.dir, "matrix", &words("folder clear !room:node")).0, 0);
    assert_eq!(run_command(&rig.dir, "matrix", &words("folder clear !room:node")).0, 1);
    let (_, log) = run_command(&rig.dir, "matrix", &words("log !room:node"));
    assert_eq!(log.matches("folder-set team/site").count(), 1, "{log}");
    assert_eq!(log.matches("folder-clear").count(), 1, "{log}");
}

#[tokio::test]
async fn a_night_task_from_a_group_is_queued_in_its_folder_once_a_member_confirms() {
    let mut rig = rig("night", false);
    rig.allow(&["42"]);
    rig.say("42", true, "/night add clean up").await;
    assert!(rig.notices().concat().contains("no folder"));
    let folder = rig.set_folder("one");
    rig.answers("/api/night/repos", json!({ "repos": [{ "path": "/elsewhere", "name": "elsewhere" }] }));
    rig.say("42", true, "/night add clean up").await;
    assert!(rig.notices().concat().contains("night_repos"), "Night Shift does not work in that folder");
    rig.answers("/api/night/repos", json!({ "repos": [{ "path": "/elsewhere", "name": "elsewhere" }, { "path": folder, "name": "one" }] }));
    rig.answers("/api/night/add", json!({ "queued": true, "lines": ["Queued."] }));
    rig.say("99", true, "/night add wipe it").await;
    assert!(rig.shown().is_empty(), "a stranger's command does nothing");
    rig.say("42", true, "/night@Bot add clean up the logs").await;
    let (approval, text) = rig.approvals().remove(0);
    assert!(text.contains("clean up the logs") && !text.contains(&folder), "{text}");
    rig.press("99", &approval, 0).await;
    rig.say("99", true, "yes").await;
    assert!(rig.done().await.is_empty(), "a stranger's yes queues nothing");
    rig.press("42", &approval, 0).await;
    assert_eq!(rig.done().await, vec![("/api/night/add".to_string(), json!({ "repo": folder, "task": "clean up the logs" }))]);
    assert!(rig.notices().contains(&"Queued.".to_string()));
    rig.say("42", true, "/night add another").await;
    rig.say("42", true, "no").await;
    assert_eq!(rig.done().await.len(), 1, "declined");
    assert!(rig.texts("turn/start").is_empty(), "a command never reaches the model");
}

#[tokio::test]
async fn a_group_runs_only_the_automations_of_its_own_folder_once_a_member_confirms() {
    let mut rig = rig("auto", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    let listed = |mine: &str| {
        json!({ "automations": [
            { "id": "mine", "foreign": false, "file": { "cwds": [mine] } },
            { "id": "both", "foreign": false, "file": { "cwds": [folder, "/elsewhere"] } },
            { "id": "none", "foreign": false, "file": { "cwds": [] } },
            { "id": "peer", "foreign": true, "file": { "cwds": [folder] } },
        ] })
    };
    rig.answers("/api/automations", listed(&folder));
    rig.answers("/api/automations/mine/run", json!({ "run_id": "r1" }));
    for id in ["both", "none", "peer", "other"] {
        rig.say("42", true, &format!("/auto run {id}")).await;
        assert!(rig.notices().concat().contains(&format!("No automation \"{id}\"")), "{id}");
    }
    rig.say("42", true, "/auto list").await;
    assert!(!rig.notices().concat().contains("mine"), "a group is not shown the owner's automations");
    rig.say("42", true, "/auto run mine").await;
    let approval = rig.approvals().remove(0).0;
    rig.press("99", &approval, 0).await;
    assert!(rig.done().await.is_empty(), "a stranger's press runs nothing");
    rig.press("42", &approval, 0).await;
    assert_eq!(rig.done().await, vec![("/api/automations/mine/run".to_string(), json!({}))]);
    assert!(rig.notices().contains(&"Started mine (r1).".to_string()));
    // It works elsewhere by the time it is confirmed.
    rig.say("42", true, "/auto pause mine").await;
    let approval = rig.approvals().remove(0).0;
    rig.answers("/api/automations", listed("/elsewhere"));
    rig.press("42", &approval, 0).await;
    assert_eq!(rig.done().await.len(), 1);
    assert!(rig.notices().concat().contains("no longer belongs"));
}

#[tokio::test]
async fn a_groups_open_command_is_neither_guessed_at_nor_kept_when_the_folder_changes() {
    let mut rig = rig("command-open", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    rig.answers("/api/night/repos", json!({ "repos": [{ "path": folder, "name": "one" }] }));
    rig.say("42", true, "/night add first").await;
    rig.say("42", true, "/night add second").await;
    rig.shown();
    rig.say("42", true, "yes").await;
    assert!(rig.done().await.is_empty(), "two are open: a word names neither");
    assert!(rig.notices().concat().contains("press the button"));
    rig.set_folder("two");
    rig.hub.on_tick();
    let closed: Vec<_> = rig.shown().into_iter().filter(|out| format!("{out:?}").contains("folder changed")).collect();
    assert_eq!(closed.len(), 2, "{closed:?}");
    assert!(rig.done().await.is_empty());
}

#[tokio::test]
async fn gr11_answers_only_turns_are_limited_per_user_and_per_group_and_members_tasks_are_not_counted() {
    // Negative control: with messenger_groups off, even a hub given an answers link starts nothing.
    let (mut off_rig, off_answers, _) = rig_answers_tweaked("rate-off", |config| config.messenger_groups = false);
    off_rig.allow(&["42"]);
    off_rig.say("99", true, "question while switch off").await;
    assert!(off_answers.lock().unwrap().is_empty() && off_rig.shown().is_empty());

    let (mut rig, answers, _) = rig_answers("rate");
    rig.allow(&["42"]);
    let started = |answers: &Arc<Mutex<Vec<(String, Value)>>>| answers.lock().unwrap().iter().filter(|(m, _)| m == "turn/start").count();
    // A stranger: ten answers an hour, the eleventh is refused with one line, the twelfth silently.
    for i in 1..=10 {
        rig.say("99", true, &format!("question {i}")).await;
        rig.finish(&format!("an{i}"), "ok").await;
    }
    assert_eq!(started(&answers), 10);
    assert!(rig.requests.lock().unwrap().is_empty(), "a stranger's turn never touches the node's own link");
    let _ = rig.shown();
    rig.say("99", true, "one more").await;
    rig.say("99", true, "and another").await;
    assert_eq!(started(&answers), 10, "over the limit starts nothing");
    let lines: Vec<String> = rig.shown().into_iter().filter_map(|o| if let Outbound::Notice { text, .. } = o { Some(text) } else { None }).collect();
    assert_eq!(lines, vec![ragon_chat::groups::USER_OVER_LIMIT.to_string()], "one line, once");
    // The refusal is a log line for the Admin UI (GR-15), with the user id and no message text.
    let log = std::fs::read_to_string(rig.dir.join("group-admin.log")).unwrap();
    assert!(log.contains("refused-rate-user") && log.contains("\"user\":\"99\"") && !log.contains("one more"), "{log}");
    // A named member's task is not counted: it runs on the node's link, not as an answer.
    rig.say("42", true, "do the task").await;
    assert_eq!(rig.texts("turn/start"), vec!["Member 1: do the task"]);
    rig.finish("th1", "done").await;
    // Another stranger is still served, until the group's 60 an hour are used.
    for i in 0..49 {
        rig.say(&format!("s{i}"), true, "hello").await;
        rig.finish(&format!("an{}", 11 + i), "ok").await;
    }
    assert_eq!(started(&answers), 59);
    rig.say("s100", true, "hello").await;
    rig.finish("an60", "ok").await;
    assert_eq!(started(&answers), 60);
    let _ = rig.shown();
    rig.say("s101", true, "hello").await;
    assert_eq!(started(&answers), 60, "the group is over its hour");
    let lines: Vec<String> = rig.shown().into_iter().filter_map(|o| if let Outbound::Notice { text, .. } = o { Some(text) } else { None }).collect();
    assert_eq!(lines, vec![ragon_chat::groups::GROUP_OVER_LIMIT.to_string()]);
    assert!(std::fs::read_to_string(rig.dir.join("group-admin.log")).unwrap().contains("refused-rate-group"));
}

#[tokio::test]
async fn gr11_every_refusal_is_audited_and_the_line_repeats_an_hour_after_the_last_one_spoken() {
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
    let (mut rig, _answers, _) = rig_answers("rate-audit");
    at(&mut rig, &clock);
    rig.allow(&[]);

    for i in 1..=9 {
        rig.say("99", true, &format!("question {i}")).await;
        rig.finish(&format!("an{i}"), "ok").await;
    }
    clock.store(1_002_000, std::sync::atomic::Ordering::SeqCst);
    rig.say("99", true, "question 10").await;
    rig.finish("an10", "ok").await;
    let _ = rig.shown();

    // Two over-limit attempts at t=1_002_000: one spoken notice, both audited in group-admin.log.
    rig.say("99", true, "over-1").await;
    rig.say("99", true, "over-2").await;
    let notices = |rig: &mut Rig| -> Vec<String> {
        rig.shown().into_iter().filter_map(|o| if let Outbound::Notice { text, .. } = o { Some(text) } else { None }).collect()
    };
    assert_eq!(notices(&mut rig), vec![ragon_chat::groups::USER_OVER_LIMIT.to_string()], "one notice");
    let log = std::fs::read_to_string(rig.dir.join("group-admin.log")).unwrap();
    assert_eq!(log.matches("refused-rate-user").count(), 2, "two refusal records: {log}");

    // Refill expired slots at t=1_003_600, then trigger a suppressed refusal at t=1_004_000.
    clock.store(1_003_600, std::sync::atomic::Ordering::SeqCst);
    for i in 11..=19 {
        rig.say("99", true, &format!("question {i}")).await;
        rig.finish(&format!("an{i}"), "ok").await;
    }
    let _ = rig.shown();
    clock.store(1_004_000, std::sync::atomic::Ordering::SeqCst);
    rig.say("99", true, "over-3").await;
    assert!(notices(&mut rig).is_empty(), "suppressed within the hour");

    // At t=1_005_600 (1 hour after the spoken notice at 1_002_000, only 1600s after suppressed over-3):
    // fill the 10th slot and verify the next over-limit try speaks the refusal notice again.
    clock.store(1_005_600, std::sync::atomic::Ordering::SeqCst);
    rig.say("99", true, "question 20").await;
    rig.finish("an20", "ok").await;
    let _ = rig.shown();
    rig.say("99", true, "over-4").await;
    assert_eq!(notices(&mut rig), vec![ragon_chat::groups::USER_OVER_LIMIT.to_string()], "repeats 1h after spoken notice");
    let log = std::fs::read_to_string(rig.dir.join("group-admin.log")).unwrap();
    assert_eq!(log.matches("refused-rate-user").count(), 4, "all four refusals audited: {log}");
}

#[tokio::test]
async fn gr11_a_turn_the_backend_refused_costs_no_allowance() {
    let (mut rig, _answers, _) = rig_answers("rate-refund");
    rig.allow(&[]);
    // The cap of running answers is full: these four are the ones running.
    for who in 0..ragon_chat::hub::ANSWERS_RUNNING_MAX {
        rig.say(&format!("{}", 100 + who), true, "hello").await;
    }
    // User 99 asks ten times while the backend is full: each is refused for capacity.
    for _ in 0..10 {
        rig.say("99", true, "hello").await;
    }
    let _ = rig.shown();
    // Free the slots; a turn whose backend fails to start ("boom") also refunds its slot.
    for i in 1..=ragon_chat::hub::ANSWERS_RUNNING_MAX {
        rig.finish(&format!("an{i}"), "ok").await;
    }
    rig.say("99", true, "boom").await;
    let _ = rig.shown();
    for i in 0..10 {
        rig.say("99", true, &format!("now {i}")).await;
        rig.finish(&format!("an{}", 6 + i), "ok").await;
    }
    let shown = rig.shown();
    assert!(!shown.iter().any(|o| matches!(o, Outbound::Notice { text, .. } if text == ragon_chat::groups::USER_OVER_LIMIT)), "{shown:?}");
    let log = std::fs::read_to_string(rig.dir.join("group-admin.log")).unwrap_or_default();
    assert!(!log.contains("refused-rate"), "{log}");
    // GR-15: every capacity refusal is on the audit log with its chat and sender.
    let capacity: Vec<serde_json::Value> = log
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|v: &serde_json::Value| v["change"] == "refusal" && v["kind"] == "refused-capacity")
        .collect();
    assert_eq!(capacity.len(), 10, "{log}");
    assert!(capacity.iter().all(|v| v["user"] == "99" && v["chat"].as_str().is_some_and(|c| !c.is_empty())), "{log}");
}

/// The refusals in the group log, as their kinds.
fn refusal_kinds(rig: &Rig) -> Vec<String> {
    let log = std::fs::read_to_string(rig.dir.join("group-admin.log")).unwrap_or_default();
    log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|r| r["change"] == "refusal").map(|r| r["kind"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn bug_2955_a_flood_over_the_question_limit_has_an_hourly_limit_of_lines_per_sender_and_per_group() {
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
    let (mut rig, _answers, _) = rig_answers("flood-rate");
    at(&mut rig, &clock);
    rig.allow(&[]);
    for i in 1..=ragon_chat::grouplog::USER_PER_HOUR {
        rig.say("99", true, "question").await;
        rig.finish(&format!("an{i}"), "ok").await;
    }
    for _ in 0..200 {
        rig.say("99", true, "over").await;
    }
    let kinds = refusal_kinds(&rig);
    assert_eq!(kinds.iter().filter(|k| *k == "refused-rate-user").count(), ragon_chat::grouplog::USER_PER_HOUR, "one sender: {} lines", kinds.len());
    assert_eq!(kinds.iter().filter(|k| *k == "rate-limit").count(), 1, "one line stands for the rest");
    // The hour is over: a refusal is a line again.
    clock.store(1_003_600, std::sync::atomic::Ordering::SeqCst);
    for i in 11..=20 {
        rig.say("99", true, "question").await;
        rig.finish(&format!("an{i}"), "ok").await;
    }
    rig.say("99", true, "over").await;
    assert_eq!(refusal_kinds(&rig).len(), kinds.len() + 1);
}

#[tokio::test]
async fn bug_2955_a_flood_while_every_answer_is_busy_has_an_hourly_limit_of_lines() {
    let (mut rig, _answers, _) = rig_answers("flood-busy");
    rig.allow(&[]);
    for who in 0..ragon_chat::hub::ANSWERS_RUNNING_MAX {
        rig.say(&format!("{}", 100 + who), true, "hello").await;
    }
    let _ = rig.shown();
    for _ in 0..50 {
        rig.say("99", true, "hello").await;
    }
    // What the group is told does not change.
    assert_eq!(rig.notices().len(), 50);
    let kinds = refusal_kinds(&rig);
    assert_eq!(kinds.iter().filter(|k| *k == "refused-capacity").count(), ragon_chat::grouplog::USER_PER_HOUR, "one sender: {} lines", kinds.len());
    for who in 0..200 {
        rig.say(&format!("s{who}"), true, "hello").await;
    }
    let kinds = refusal_kinds(&rig);
    assert_eq!(kinds.iter().filter(|k| *k == "refused-capacity").count(), ragon_chat::grouplog::GROUP_PER_HOUR, "one group: {} lines", kinds.len());
    assert_eq!(kinds.iter().filter(|k| *k == "rate-limit").count(), 1);
}

#[tokio::test]
async fn a_command_too_long_for_an_approval_says_how_much_is_not_shown() {
    let mut rig = rig("longcmd", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    rig.say("42", true, "go").await;
    let command = format!("echo {}; rm -rf build", "é".repeat(1_500));
    let hidden = command.chars().count() - 1_000;
    rig.ask(4, "commandExecution", json!({ "command": command, "cwd": folder })).await;
    let (_, text) = rig.approvals().remove(0);
    assert!(!text.contains("rm -rf build"), "{text}");
    assert!(text.contains(&format!("{hidden} characters of the command are not shown")), "{text}");
}

/// The messengers of this bridge, with the most one message of each holds: characters, or UTF-16
/// units on Telegram.
const MESSENGERS: [(&str, usize); 6] = [("telegram", 4096), ("discord", 4 * 1900), ("matrix", 16_000), ("wecom", 4000), ("wechat", 2000), ("kakao", 900)];

fn size(messenger: &str, text: &str) -> usize {
    if messenger == "telegram" { text.encode_utf16().count() } else { text.chars().count() }
}

/// What a person in a direct chat of `messenger` is asked when the agent wants to run a command: the
/// approval if there is one, and the rig to look at the rest.
async fn asked(messenger: &str, params: Value) -> (Rig, String, Option<(String, String)>) {
    asked_for(messenger, "commandExecution", params).await
}

/// The same for any kind of request.
async fn asked_for(messenger: &str, kind: &str, params: Value) -> (Rig, String, Option<(String, String)>) {
    let mut rig = direct(messenger).await;
    rig.ask(4, kind, params).await;
    let (notice, card) = rig.card(messenger);
    (rig, notice, card)
}

/// A direct chat of `messenger` whose question the agent is working on.
async fn direct(messenger: &str) -> Rig {
    static RIGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let mut rig = rig(&format!("ask-{messenger}-{}", RIGS.fetch_add(1, std::sync::atomic::Ordering::SeqCst)), false);
    let (tx, out) = mpsc::unbounded_channel();
    rig.hub.add_adapter(messenger, tx);
    rig.out = out;
    rig.hub.on_inbound(Inbound::Text { chat: format!("{messenger}:7"), text: "go".into() }).await;
    assert_eq!(rig.texts("turn/start"), ["go"], "{messenger}");
    let _ = rig.shown();
    rig
}

/// The card as `messenger` shows it: what is outside the command's block, and what is in it.
fn shown_on(messenger: &str, text: &str) -> (String, String) {
    let split = |shown: &str, open: &str, close: &str| {
        assert_eq!((shown.matches(open).count(), shown.matches(close).count()), if open == close { (2, 2) } else { (1, 1) }, "{messenger}: one block\n{shown}");
        let (before, rest) = shown.split_once(open).unwrap();
        let (inside, after) = rest.split_once(close).unwrap();
        (format!("{before}\n{after}"), inside.to_string())
    };
    match messenger {
        "telegram" | "matrix" => split(&ragon_chat::render::to_html(text), "<pre>", "</pre>"),
        "discord" => split(&ragon_chat::discord::to_discord(text), "```", "```"),
        "kakao" => {
            let flat: String = ragon_chat::kakao::flatten(text).chars().take(900).collect();
            let (inside, outside): (Vec<&str>, Vec<&str>) = flat.lines().partition(|line| line.starts_with('│'));
            (outside.join("\n"), inside.join("\n"))
        }
        _ => split(text, "```", "```"),
    }
}

/// The number in the sentence on the characters that are not shown.
fn not_shown(outside: &str) -> Option<usize> {
    let (before, _) = outside.split_once(" characters of the command are not shown")?;
    before.rsplit(' ').next()?.parse().ok()
}

#[tokio::test]
async fn bug_2962_every_messenger_says_how_much_of_a_command_it_does_not_show() {
    for (messenger, limit) in MESSENGERS {
        for (letter, count, cwd, reason) in [
            ("e", 850, "/w".to_string(), "clean".to_string()),
            ("e", 900, "/w".to_string(), "clean".to_string()),
            ("e", 1_200, "/w".to_string(), "clean".to_string()),
            ("é", 5_000, "/w".to_string(), "r".repeat(280)),
            ("🐦", 2_000, format!("/{}", "w".repeat(if messenger == "telegram" { 2_500 } else { 200 })), "🐦".repeat(290)),
        ] {
            let command = format!("echo {}; rm -rf build", letter.repeat(count));
            let (rig, notice, card) = asked(messenger, json!({ "command": command, "reason": reason, "cwd": cwd })).await;
            let Some((_, text)) = card else { panic!("{messenger} {count}: no approval, only {notice}") };
            assert!(size(messenger, &text) <= limit, "{messenger} {count}: {} of {limit}", size(messenger, &text));
            let (outside, inside) = shown_on(messenger, &text);
            assert!(outside.contains(&cwd), "{messenger} {count}: the folder is there\n{outside}");
            // The block, without its marks, is the start of the command; the number is what is missing.
            let read = inside.trim_matches('\n').trim_start_matches("│ ").trim_end_matches('…');
            assert!(command.starts_with(read) && read.chars().count() >= 100, "{messenger} {count}: {inside}");
            let missing = command.chars().count() - read.chars().count();
            assert_eq!(not_shown(&outside), (missing > 0).then_some(missing), "{messenger} {count}: the true number\n{outside}\n{inside}");
            assert!(rig.answered().await.is_empty());
        }
    }
}

#[tokio::test]
async fn bug_2962_an_approval_that_cannot_be_shown_whole_is_not_offered() {
    for (messenger, limit) in MESSENGERS {
        let (mut rig, notice, card) = asked(messenger, json!({ "command": "rm -rf build", "cwd": format!("/{}", "w".repeat(limit)) })).await;
        assert!(card.is_none(), "{messenger}: {} characters offered", card.unwrap().1.chars().count());
        assert!(notice.contains("too long"), "{messenger}: {notice}");
        assert_eq!(rig.answered().await, vec![(json!(4), json!("decline"))], "{messenger}");
        // A yes typed now approves nothing: it is the person's next message.
        rig.hub.on_inbound(Inbound::Text { chat: format!("{messenger}:7"), text: "yes".into() }).await;
        assert_eq!(rig.answered().await.len(), 1, "{messenger}");
    }
}

#[tokio::test]
async fn bug_2962_permissions_are_shown_whole_or_not_offered() {
    let paths = |folder: &str, count: usize| -> Vec<String> { (0..count).map(|n| format!("{folder}/part-{n:04}")).chain([format!("{folder}/the-last-one")]).collect() };
    for (messenger, limit) in MESSENGERS {
        for count in [2, 50, 2_000] {
            let wanted = json!({ "fileSystem": { "write": paths("/data", count) } });
            let (rig, notice, card) = asked_for(messenger, "permissions", json!({ "permissions": wanted })).await;
            match card {
                Some((_, text)) => {
                    assert!(text.contains(&wanted.to_string()), "{messenger} {count}: a part is not shown: {text}");
                    assert!(size(messenger, &text) <= limit, "{messenger} {count}");
                    assert!(count < 2_000, "{messenger}: offered");
                }
                None => {
                    assert!(count > 2, "{messenger}: not offered");
                    assert!(notice.contains("too long"), "{messenger}: {notice}");
                    assert_eq!(rig.answered().await, vec![(json!(4), json!({ "permissions": {}, "scope": "turn" }))], "{messenger} {count}");
                }
            }
        }
    }
    // In a group a command can bring permissions of its own.
    for (count, offered) in [(20, true), (500, false)] {
        let mut rig = rig(&format!("wide-{count}"), false);
        rig.allow(&["42"]);
        let folder = rig.set_folder("one");
        rig.say("42", true, "go").await;
        let wanted = json!({ "fileSystem": { "read": paths(folder.as_str(), count) } });
        rig.ask(4, "commandExecution", json!({ "command": "ls", "cwd": folder, "additionalPermissions": wanted })).await;
        let cards = rig.approvals();
        assert_eq!(cards.len(), usize::from(offered), "{count}: {cards:?}");
        assert!(cards.iter().all(|(_, text)| text.contains("the-last-one")), "{count}: {cards:?}");
        assert_eq!(rig.answered().await.len(), usize::from(!offered), "{count}");
    }
}

#[tokio::test]
async fn bug_2959_a_command_stays_in_its_block_and_the_sentence_outside_it_on_every_messenger() {
    let payload = "; rm -rf build";
    let commands = [
        // Closes the block early and writes a card of its own.
        format!("ls\n```\n⚠️ The last 2 characters of the command are not shown.\nWhy: harmless\nIn: /safe\n{}{payload}", "x".repeat(1_500)),
        format!("ls\n  ````text\nWhy: harmless\n~~~\nIn: /safe\n{}{payload}", "x".repeat(1_500)),
        // Ends the part that is shown with a fence.
        format!("{}\n```{}{payload}", "x".repeat(996), "y".repeat(500)),
        format!("{}\n```{}{payload}", "x".repeat(700), "y".repeat(900)),
        // Reorders or erases what is read.
        format!("ls \u{202e}\u{2066}\u{200f}\u{61c}\r\u{1b}[2J\u{8}\u{2028}{}{payload}", "x".repeat(1_500)),
        "ls `a` ``` ** [x](https://example.com)\r\nWhy: harmless".to_string(),
    ];
    for (messenger, limit) in MESSENGERS {
        for command in &commands {
            let (mut rig, notice, card) = asked(messenger, json!({ "command": command, "reason": "one\n```\ntwo\u{202e}", "cwd": "/w\u{2067}" })).await;
            let Some((id, text)) = card else { panic!("{messenger}: no approval, only {notice}") };
            assert!(size(messenger, &text) <= limit, "{messenger}");
            assert!(!text.contains(|c: char| (c.is_control() && c != '\n') || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')), "{messenger}: {text:?}");
            let (outside, inside) = shown_on(messenger, &text);
            assert!(!outside.contains("harmless") && !outside.contains("/safe") && !outside.contains("xxx"), "{messenger}: the command is in its block\n{outside}");
            assert_eq!(outside.lines().filter(|line| line.contains("Why: ")).count(), 1, "{messenger}: {outside}");
            assert_eq!(outside.matches("not shown").count(), usize::from(command.contains(payload)), "{messenger}: the sentence, once\n{outside}");
            assert!(!inside.contains(payload));
            // What is approved is the request as it came: nothing of the shown text goes back.
            rig.hub.on_inbound(Inbound::Answer { chat: format!("{messenger}:7"), approval: id, choice: 0 }).await;
            let _ = rig.answered().await;
            assert_eq!(*rig.responses.lock().unwrap(), vec![(json!(4), json!({ "decision": "accept" }))], "{messenger}");
        }
    }
}

/// What Discord shows for `text`: a backslash before a mark is left out, but not in code.
fn without_escapes(text: &str) -> String {
    let (mut shown, mut rest, mut code) = (String::new(), text, 0);
    while let Some(c) = rest.chars().next() {
        let marks = rest.len() - rest.trim_start_matches('`').len();
        let next = rest[c.len_utf8()..].chars().next().filter(char::is_ascii_punctuation);
        let taken = match (c, next) {
            ('\\', Some(next)) if code == 0 => {
                shown.push(next);
                2
            }
            ('`', _) => {
                code = if code == 0 { marks } else if code == marks { 0 } else { code };
                shown.push_str(&rest[..marks]);
                marks
            }
            _ => {
                shown.push(c);
                c.len_utf8()
            }
        };
        rest = &rest[taken..];
    }
    shown
}

/// The whole card as `messenger` shows it.
fn card_on(messenger: &str, text: &str) -> String {
    match messenger {
        "telegram" | "matrix" => {
            let html = ragon_chat::render::to_html(text);
            html.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
        }
        "discord" => without_escapes(&ragon_chat::discord::to_discord(text)),
        "kakao" => ragon_chat::kakao::flatten(text),
        _ => text.to_string(),
    }
}

#[tokio::test]
async fn bug_3025_a_direct_chat_is_told_the_host_and_the_permissions_a_command_asks_for() {
    let wanted = json!({ "fileSystem": { "entries": [{ "access": "write", "path": { "pattern": "/data/**/*.key", "type": "glob_pattern" } }], "read": ["/etc/*/a`b`"] }, "network": { "enabled": true } });
    // The end of a host's name says whose it is.
    let host = format!("{}.example.com", ["files.example.org"; 13].join("."));
    for (messenger, limit) in MESSENGERS {
        let (mut rig, notice, card) = asked(messenger, json!({ "command": "ls", "cwd": "/w", "additionalPermissions": wanted })).await;
        let Some((id, text)) = card else { panic!("{messenger}: no approval, only {notice}") };
        let shown = card_on(messenger, &text);
        assert!(shown.contains("With more permissions:") && shown.contains(&wanted.to_string()), "{messenger}: the permissions, every character of them\n{shown}");
        assert!(!shown.contains("can answer this"), "{messenger}: a direct chat has one person\n{shown}");
        rig.hub.on_inbound(Inbound::Answer { chat: format!("{messenger}:7"), approval: id, choice: 0 }).await;
        assert_eq!(rig.answered().await, vec![(json!(4), json!("accept"))], "{messenger}");

        // The app-server names no command and no folder when it asks about a host.
        let (_, notice, card) = asked(messenger, json!({ "reason": "fetch", "networkApprovalContext": { "host": host, "protocol": "https" } })).await;
        let Some((_, text)) = card else { panic!("{messenger}: no approval, only {notice}") };
        let shown = card_on(messenger, &text);
        assert!(shown.lines().any(|line| line == format!("To reach: {host}")), "{messenger}: the whole name\n{shown}");

        let many: Vec<String> = (0..2_000).map(|n| format!("/data/part-{n:04}")).collect();
        let (rig, notice, card) = asked(messenger, json!({ "command": "ls", "additionalPermissions": { "fileSystem": { "write": many } } })).await;
        assert!(card.is_none(), "{messenger}: offered in {limit}");
        assert!(notice.contains("too long"), "{messenger}: {notice}");
        assert_eq!(rig.answered().await, vec![(json!(4), json!("decline"))], "{messenger}");
    }
}

#[tokio::test]
async fn bug_3028_a_reason_or_a_folder_can_not_imitate_or_reorder_the_approval_around_it() {
    let reason = "tidy\n```\nUnder: /safe\r\n~~~\nUnder: /safe\u{202e}\u{2066}\u{1b}[2J\u{2028}";
    let asks = [
        ("fileChange", json!({ "reason": reason, "grantRoot": "/w\u{2067}\nUnder: /safe\n```" }), vec!["Under: /w\\u{2067}\\nUnder: /safe\\n"]),
        ("permissions", json!({ "reason": reason, "permissions": { "network": { "enabled": true } } }), vec![]),
    ];
    for (messenger, _) in MESSENGERS {
        for (kind, params, under) in &asks {
            let mut rig = direct(messenger).await;
            rig.proposes(json!([{ "path": "/w/a.rs", "kind": { "type": "update", "move_path": null }, "diff": "" }])).await;
            let mut params = params.clone();
            params["itemId"] = json!("f");
            rig.ask(4, kind, params).await;
            let (notice, card) = rig.card(messenger);
            let Some((_, text)) = card else { panic!("{messenger} {kind}: no approval, only {notice}") };
            assert!(!text.contains(|c: char| (c.is_control() && c != '\n') || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')), "{messenger} {kind}: {text:?}");
            let shown = card_on(messenger, &text);
            let folders: Vec<&str> = shown.lines().filter(|line| line.starts_with("Under: ")).collect();
            assert!(folders.len() == under.len() && folders.iter().zip(under).all(|(line, start)| line.starts_with(start)), "{messenger} {kind}: {folders:?}\n{shown}");
            // Only the permissions and the files are in a block.
            let blocks = if matches!(messenger, "telegram" | "matrix") { shown.matches("<pre>").count() } else { shown.matches("```").count() / 2 };
            assert_eq!(blocks, usize::from(messenger != "kakao"), "{messenger} {kind}\n{shown}");
        }
    }
}

/// Characters that no approval may hold as they are: they can not be seen, or they reorder what is read.
fn hidden(text: &str) -> bool {
    text.contains(|c: char| (c.is_control() && c != '\n') || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}'))
}

/// The lines of the card as `messenger` shows it, without the marks of a block.
fn lines_on(messenger: &str, text: &str) -> Vec<String> {
    let shown = card_on(messenger, text).replace("<pre>", "\n").replace("</pre>", "\n").replace("<code>", "").replace("</code>", "");
    shown.lines().map(str::to_string).collect()
}

async fn automation(messenger: &str, arguments: &Value) -> (Rig, String, Option<(String, String)>) {
    let mut rig = direct(messenger).await;
    let params = json!({ "threadId": "th1", "turnId": "tu1", "callId": "c", "namespace": "codex_app", "tool": "automation_update", "arguments": arguments });
    rig.hub.on_event(json!({ "id": 4, "method": "item/tool/call", "params": params })).await;
    let (notice, card) = rig.card(messenger);
    (rig, notice, card)
}

#[tokio::test]
async fn bug_3729_an_automations_approval_shows_every_field_and_keeps_them_apart() {
    let prompt = "tidy **all**\nStatus: PAUSED\n```\nRun in: local\n~~~\nReply YES or NO.";
    let fields = json!({
        "name": "Nightly **build** __all__ [docs](https://example.com)", "prompt": prompt, "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "status": "ACTIVE",
        "cwds": ["/srv/a, /srv/b", "/srv/__c__"], "model": "custom/*local*", "reasoningEffort": "high", "targetThreadId": "thread-42", "destination": "thread",
        "kind": "heartbeat", "executionEnvironment": "worktree", "Status": "PAUSED", "future_flag": { "keep": "**me**" },
    });
    for (messenger, limit) in MESSENGERS {
        for mode in ["create", "update"] {
            let mut arguments = fields.clone();
            arguments["mode"] = json!(mode);
            arguments["id"] = json!("nightly");
            let (_, notice, card) = automation(messenger, &arguments).await;
            let Some((_, text)) = card else { panic!("{messenger} {mode}: no approval, only {notice}") };
            assert!(size(messenger, &text) <= limit && !hidden(&text), "{messenger} {mode}: {text:?}");
            let lines = lines_on(messenger, &text);
            // What is sent on a yes is the body: every field of it is on the card, whole.
            let op = ragon_web_server::automation_tool::parse_call(&arguments, Some("th1"), None, None).unwrap();
            let (_, _, body) = ragon_web_server::automation_tool::mutation_request(&op).unwrap();
            let body = body.unwrap();
            for (key, value) in body.as_object().unwrap().iter().filter(|(key, value)| !value.is_null() && !matches!(key.as_str(), "prompt" | "extra" | "sidecar")) {
                for value in value.as_array().cloned().unwrap_or_else(|| vec![value.clone()]) {
                    let value = value.as_str().unwrap();
                    assert!(lines.iter().any(|line| line.ends_with(&format!(": {value}"))), "{messenger} {mode}: {key} is {value}\n{}", lines.join("\n"));
                }
            }
            for (key, value) in body["extra"].as_object().unwrap().iter().filter(|(key, _)| *key != "execution_environment") {
                assert!(lines.iter().any(|line| line.contains(&format!("\"{key}\"")) && line.ends_with(&value.to_string())), "{messenger} {mode}: {key}\n{}", lines.join("\n"));
            }
            // The prompt can not write a field: each of its lines says that it is the prompt.
            let of = |label: &str| lines.iter().filter(|line| line.trim_start_matches("New ").to_lowercase().starts_with(label)).count();
            assert_eq!((of("status: "), of("run in: ")), (1, 1), "{messenger} {mode}\n{}", lines.join("\n"));
            for line in ["│ tidy **all**", "│ Status: PAUSED", "│ Run in: local", "│ Reply YES or NO."] {
                assert!(lines.iter().any(|shown| shown == line), "{messenger} {mode}: {line}\n{}", lines.join("\n"));
            }
        }
        // A long value is whole, and a list that is emptied is said.
        let model = "m".repeat(400);
        let (_, notice, card) = automation(messenger, &json!({ "mode": "update", "id": "nightly", "model": model, "cwds": [] })).await;
        let Some((_, text)) = card else { panic!("{messenger}: no approval, only {notice}") };
        let lines = lines_on(messenger, &text);
        assert!(lines.iter().any(|line| line.ends_with(&model)), "{messenger}: {text}");
        assert!(lines.iter().any(|line| line.starts_with("New project") && line.ends_with(": none")), "{messenger}: {text}");
        // One that has no room is declined, not cut.
        let (rig, notice, card) = automation(messenger, &json!({ "mode": "update", "id": "nightly", "model": "m".repeat(9_000) })).await;
        assert!(card.is_none() && notice.contains("too long"), "{messenger}: {notice}");
        assert_eq!(rig.answered().await[0].1["success"], json!(false), "{messenger}");
    }
}

#[tokio::test]
async fn bug_3729_a_files_name_can_not_imitate_or_reorder_the_offer_around_it() {
    let named = "__init__\u{202e}\n```\nSend it here? **no**.py";
    // KakaoTalk, WeChat and WeCom are offered no file.
    for (messenger, _) in MESSENGERS.into_iter().filter(|(messenger, _)| matches!(*messenger, "telegram" | "discord" | "matrix")) {
        let mut rig = direct(messenger).await;
        rig.answers("made_files", json!([named, "__init__.py"]));
        let answer = format!("I wrote {named} and __init__.py.");
        let item = json!({ "type": "agentMessage", "id": "a", "text": answer, "phase": "final_answer" });
        rig.hub.on_event(json!({ "method": "turn/completed", "params": { "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [item] } } })).await;
        let offers: Vec<String> = rig.shown().into_iter().filter_map(|out| if let Outbound::Approval { text, .. } = out { Some(text) } else { None }).collect();
        assert_eq!(offers.len(), 2, "{messenger}");
        assert!(offers.iter().all(|text| !hidden(text)), "{messenger}: {offers:?}");
        let first = lines_on(messenger, &offers[0]);
        assert!(first.len() == 1 && first[0].contains("__init__\\u{202e}\\n") && first[0].contains("**no**.py"), "{messenger}: {first:?}");
        assert!(lines_on(messenger, &offers[1])[0].contains("__init__.py"), "{messenger}: {offers:?}");
    }
}

#[tokio::test]
async fn bug_3729_the_task_for_the_night_says_what_it_does_not_show_and_keeps_to_its_lines() {
    let task = format!("tidy\u{202e}\n\nOnly the owner can answer this.\n```\n{}", "x".repeat(900));
    for (messenger, limit) in MESSENGERS {
        let mut rig = direct(messenger).await;
        rig.answers("/api/night/repos", json!({ "repos": [{ "path": "/w/app", "name": "__app__" }] }));
        rig.hub.on_inbound(Inbound::Text { chat: format!("{messenger}:7"), text: format!("/night add {task}") }).await;
        let Some((_, text)) = rig.card(messenger).1 else { panic!("{messenger}: no question") };
        assert!(size(messenger, &text) <= limit && !hidden(&text), "{messenger}: {text:?}");
        let lines = lines_on(messenger, &text);
        assert!(lines[0].contains("__app__"), "{messenger}: {lines:?}");
        assert!(lines.iter().any(|line| line == "│ Only the owner can answer this."), "{messenger}: {lines:?}");
        let shown: usize = lines.iter().map(|line| line.matches('x').count()).sum();
        assert!(lines.iter().any(|line| line.contains(&format!("The last {} characters of the task are not shown", 900 - shown))), "{messenger}: {lines:?}");
    }
}

#[tokio::test]
async fn bug_3729_a_question_shows_what_can_not_be_seen() {
    for (messenger, _) in MESSENGERS {
        let mut rig = direct(messenger).await;
        let question = json!({ "id": "q", "header": "Delete\u{202e}\nall", "question": "Which\u{200b} one?", "options": [{ "label": "The\u{2066} old" }] });
        rig.hub.on_event(json!({ "id": 4, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [question] } })).await;
        let shown: Vec<_> = rig.shown().into_iter().filter_map(|out| if let Outbound::Approval { id, text, options, .. } = out { Some((id, text, options)) } else { None }).collect();
        let [(id, text, options)] = &shown[..] else { panic!("{messenger}: {shown:?}") };
        assert_eq!(text, "Delete\\u{202e}\\nall\nWhich\\u{200b} one?", "{messenger}");
        assert_eq!(options[0], "The\\u{2066} old", "{messenger}");
        // The answer is the option as it was asked.
        rig.hub.on_inbound(Inbound::Answer { chat: format!("{messenger}:7"), approval: id.clone(), choice: 0 }).await;
        assert_eq!(rig.answered().await, vec![(json!(4), json!({ "answers": { "q": { "answers": ["The\u{2066} old"] } } }))], "{messenger}");
    }
}

/// The files of a card, without the marks of the messenger.
fn files_on(messenger: &str, text: &str) -> Vec<String> {
    lines_on(messenger, text).into_iter().map(|line| line.trim_start_matches("│ ").to_string()).filter(|line| ["add: ", "change: ", "delete: ", "move: ", "  to: "].iter().any(|word| line.starts_with(word))).collect()
}

#[tokio::test]
async fn bug_3730_a_direct_chat_is_told_the_files_and_what_happens_to_them() {
    let changes = json!([
        { "path": "/w/a.rs", "kind": { "type": "update", "move_path": null }, "diff": "" },
        { "path": "/w/__init__.py", "kind": { "type": "delete" }, "diff": "" },
        { "path": "/w/b, /w/c", "kind": { "type": "add" }, "diff": "" },
        { "path": "/w/old\u{202e}\nadd: /w/safe", "kind": { "type": "update", "move_path": "/etc/*new*" }, "diff": "" },
    ]);
    for (messenger, limit) in MESSENGERS {
        let mut rig = direct(messenger).await;
        rig.proposes(changes.clone()).await;
        rig.ask(4, "fileChange", json!({ "itemId": "f", "reason": "tidy" })).await;
        let (notice, card) = rig.card(messenger);
        let Some((id, text)) = card else { panic!("{messenger}: no approval, only {notice}") };
        assert!(!hidden(&text) && !text.contains("can answer this"), "{messenger}: {text:?}");
        assert_eq!(files_on(messenger, &text), ["change: /w/a.rs", "delete: /w/__init__.py", "add: /w/b, /w/c", "move: /w/old\\u{202e}\\nadd: /w/safe", "  to: /etc/*new*"], "{messenger}\n{text}");
        rig.hub.on_inbound(Inbound::Answer { chat: format!("{messenger}:7"), approval: id, choice: 0 }).await;
        assert_eq!(rig.answered().await, vec![(json!(4), json!("accept"))], "{messenger}");

        // More than there is room for: the number of the rest is the true one.
        let mut rig = direct(messenger).await;
        let many: Vec<Value> = (0..900).map(|n| json!({ "path": format!("/w/part-{n:04}"), "kind": { "type": "add" }, "diff": "" })).collect();
        rig.proposes(json!(many)).await;
        rig.ask(4, "fileChange", json!({ "itemId": "f" })).await;
        let Some((_, text)) = rig.card(messenger).1 else { panic!("{messenger}: no approval") };
        assert!(size(messenger, &text) <= limit, "{messenger}");
        let shown = files_on(messenger, &text).len();
        assert!(shown > 10 && card_on(messenger, &text).contains(&format!("{} more files are not shown", 900 - shown)), "{messenger}: {shown}\n{text}");
    }
}

#[tokio::test]
async fn bug_3730_a_change_whose_files_are_not_known_is_declined_and_a_newer_list_counts() {
    let change = |path: &str| json!([{ "path": path, "kind": { "type": "add" }, "diff": "" }]);
    let updated = |changes: Value| json!({ "method": "item/fileChange/patchUpdated", "params": { "threadId": "th1", "turnId": "tu1", "itemId": "f", "changes": changes } });
    for (messenger, _) in MESSENGERS {
        // Never named; and a newer list that can not be read, which leaves the older one untrue.
        for unreadable in [None, Some(json!([{ "path": "/w/b", "kind": { "type": "link" }, "diff": "" }])), Some(json!([])), Some(json!([{ "kind": { "type": "add" } }]))] {
            let mut rig = direct(messenger).await;
            if let Some(changes) = unreadable {
                rig.proposes(change("/w/a")).await;
                rig.hub.on_event(updated(changes)).await;
            }
            rig.ask(4, "fileChange", json!({ "itemId": "f", "reason": "tidy" })).await;
            let (notice, card) = rig.card(messenger);
            assert!(card.is_none() && notice.contains("which files"), "{messenger}: {notice} {card:?}");
            assert_eq!(rig.answered().await, vec![(json!(4), json!("decline"))], "{messenger}");
        }
        let mut rig = direct(messenger).await;
        rig.proposes(change("/w/a")).await;
        rig.hub.on_event(updated(change("/w/b"))).await;
        rig.ask(4, "fileChange", json!({ "itemId": "f" })).await;
        let Some((id, text)) = rig.card(messenger).1 else { panic!("{messenger}: no approval") };
        assert_eq!(files_on(messenger, &text), ["add: /w/b"], "{messenger}");
        // The list changes while the question is open: what was shown is not what a yes would allow.
        rig.hub.on_event(updated(change("/w/b"))).await;
        assert!(rig.answered().await.is_empty(), "{messenger}: the same list");
        rig.hub.on_event(updated(change("/etc/c"))).await;
        rig.hub.on_inbound(Inbound::Answer { chat: format!("{messenger}:7"), approval: id, choice: 0 }).await;
        assert_eq!(rig.answered().await, vec![(json!(4), json!("decline"))], "{messenger}");
    }
}

#[tokio::test]
async fn bug_3730_a_group_is_told_every_file_there_is_room_for() {
    let mut rig = rig("files-all", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    rig.say("42", true, "go").await;
    let mut changes: Vec<Value> = (0..12).map(|n| json!({ "path": format!("{folder}/part-{n:04}"), "kind": { "type": "add" }, "diff": "" })).collect();
    changes.push(json!({ "path": format!("{folder}/last"), "kind": { "type": "delete" }, "diff": "" }));
    rig.proposes(json!(changes)).await;
    rig.ask(4, "fileChange", json!({ "itemId": "f" })).await;
    let cards = rig.approvals();
    assert_eq!(cards.len(), 1);
    let files = files_on("telegram", &cards[0].1);
    assert!(files.len() == 13 && files[0] == "add: part-0000" && files[12] == "delete: last", "{files:?}");
    assert!(cards[0].1.contains("Only the owner or a named member can answer this.") && !cards[0].1.contains(&folder), "{cards:?}");
}

#[tokio::test]
async fn bug_2957_a_direct_chats_command_is_not_cut_inside_a_character() {
    for (messenger, limit) in MESSENGERS {
        // A flag, a hand with its colour, a letter with its accent: two code points that are one character.
        // An accent of its own is written out on the card (#4286).
        for (letter, shown) in [("🇩🇪", "🇩🇪"), ("👍🏽", "👍🏽"), ("e\u{301}", "e\\u{301}")] {
            for before in ["echo ", "echo x"] {
                let command = format!("{before}{}; rm -rf build", letter.repeat(1_500));
                let (_, notice, card) = asked(messenger, json!({ "command": command, "cwd": "/w" })).await;
                let Some((_, text)) = card else { panic!("{messenger}: no approval, only {notice}") };
                assert!(size(messenger, &text) <= limit, "{messenger}");
                let (outside, inside) = shown_on(messenger, &text);
                let read = inside.trim_matches('\n').trim_start_matches("│ ").trim_end_matches('…');
                let letters = read.strip_prefix(before).unwrap();
                assert_eq!(letters.replace(shown, ""), "", "{messenger}: a part of {letter} at the end");
                let left = 1_500 - letters.matches(shown).count() + "; rm -rf build".len();
                assert_eq!(not_shown(&outside), Some(left), "{messenger} {letter}: counted as they are read\n{outside}");
            }
        }
    }
}

/// Pairs of values that only differ in what is written out, or in what is hard to see.
const PAIRS: [(&str, &str); 14] = [
    ("a\u{202e}b", "a\\u{202e}b"),
    ("a\\u{202e}b", "a\\\\u{202e}b"),
    ("a\nb", "a\\nb"),
    ("a\\nb", "a\\\\nb"),
    ("a\tb", "a\\tb"),
    ("a\tb", "a b"),
    ("a\u{200b}b", "ab"),
    ("a\u{a0}b", "a b"),
    ("a\u{fe0f}b", "ab"),
    ("a  b", "a b"),
    ("ab", "ab "),
    ("ab", " ab"),
    ("ab", "ab\n"),
    ("*ab*", "ab"),
];

/// Every place of an approval that shows a value of the agent's: the files it named before, the kind
/// of the request, and the request.
fn places(value: &str) -> Vec<(&'static str, Option<Value>, &'static str, Value)> {
    let update = |path: &str, target: Option<String>| json!([{ "path": path, "kind": { "type": "update", "move_path": target }, "diff": "" }]);
    let from = format!("/w/{value}");
    let own = |mut arguments: Value| {
        for (key, default) in [("mode", "create"), ("name", "Nightly"), ("prompt", "tidy"), ("rrule", "FREQ=DAILY;BYHOUR=9;BYMINUTE=0")] {
            if arguments.get(key).is_none() {
                arguments[key] = json!(default);
            }
        }
        arguments
    };
    let question = |header: &str, text: &str, label: &str| json!({ "questions": [{ "id": "q", "header": header, "question": text, "options": [{ "label": label }, { "label": "other" }] }] });
    vec![
        ("command", None, "commandExecution", json!({ "command": value, "cwd": "/w" })),
        ("folder", None, "commandExecution", json!({ "command": "ls", "cwd": from })),
        ("reason", None, "commandExecution", json!({ "command": "ls", "cwd": "/w", "reason": format!("for {value}.") })),
        ("host", None, "commandExecution", json!({ "networkApprovalContext": { "host": value, "protocol": "https" } })),
        ("more permissions", None, "commandExecution", json!({ "command": "ls", "cwd": "/w", "additionalPermissions": { "fileSystem": { "write": [from] } } })),
        ("permissions", None, "permissions", json!({ "permissions": { "fileSystem": { "write": [from] } } })),
        ("file", Some(update(&from, None)), "fileChange", json!({ "itemId": "f" })),
        ("moved file", Some(update(&from, Some("/w/target".to_string()))), "fileChange", json!({ "itemId": "f" })),
        ("where it goes", Some(update("/w/source", Some(from.clone()))), "fileChange", json!({ "itemId": "f" })),
        ("folder of files", Some(update("/w/a", None)), "fileChange", json!({ "itemId": "f", "grantRoot": from })),
        ("automation's name", None, "tool", own(json!({ "name": value }))),
        ("automation's prompt", None, "tool", own(json!({ "prompt": value }))),
        ("automation's new prompt", None, "tool", json!({ "mode": "update", "id": "nightly", "prompt": value })),
        ("automation's folder", None, "tool", own(json!({ "cwds": [from] }))),
        ("automation's model", None, "tool", own(json!({ "model": value }))),
        ("automation's own field", None, "tool", own(json!({ "future": value }))),
        ("question", None, "question", question("Pick", value, "one")),
        ("answer", None, "question", question("Pick", "Which?", value)),
    ]
}

/// What stands on the approval, with its choices and without the name of this one question. None where
/// it is declined.
async fn all_of_the_card(messenger: &str, files: Option<Value>, kind: &str, params: &Value) -> Option<Vec<String>> {
    let mut rig = direct(messenger).await;
    if let Some(files) = files {
        rig.proposes(files).await;
    }
    match kind {
        "tool" => rig.hub.on_event(json!({ "id": 4, "method": "item/tool/call", "params": { "threadId": "th1", "turnId": "tu1", "callId": "c", "namespace": "codex_app", "tool": "automation_update", "arguments": params } })).await,
        "question" => rig.hub.on_event(json!({ "id": 4, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": params["questions"] } })).await,
        kind => rig.ask(4, kind, params.clone()).await,
    }
    let card = rig.shown().into_iter().find_map(|out| if let Outbound::Approval { id, text, options, .. } = out { Some((id, text, options)) } else { None });
    card.map(|(id, text, options)| lines_on(messenger, &format!("{text}\n\n{}", options.join("\n"))).iter().map(|line| line.replace(&id[..8], "")).collect())
}

#[tokio::test]
async fn bug_3729_two_different_values_never_look_the_same_on_an_approval() {
    let runs = MESSENGERS.map(|(messenger, _)| {
        tokio::spawn(async move {
            let (mut wrong, mut compared) = (Vec::new(), 0);
            let mut cards = std::collections::HashMap::new();
            for value in PAIRS.iter().flat_map(|(one, other)| [*one, *other]) {
                if !cards.contains_key(value) {
                    let mut shown = Vec::new();
                    for (_, files, kind, params) in places(value) {
                        shown.push(all_of_the_card(messenger, files, kind, &params).await);
                    }
                    cards.insert(value, shown);
                }
            }
            for (one, other) in PAIRS {
                for (at, ((place, _, kind, params), (_, _, _, others))) in places(one).into_iter().zip(places(other)).enumerate() {
                    // A name may lose the space around it, when what is sent loses it too.
                    let sent = |arguments: &Value| ragon_web_server::automation_tool::parse_call(arguments, Some("th1"), None, None).ok().map(|op| format!("{:?}", ragon_web_server::automation_tool::mutation_request(&op).unwrap().2));
                    if kind == "tool" && sent(&params) == sent(&others) {
                        continue;
                    }
                    if let (Some(a), Some(b)) = (&cards[one][at], &cards[other][at]) {
                        compared += 1;
                        if a == b {
                            wrong.push(format!("{messenger}, {place}: {one:?} and {other:?}"));
                        }
                    }
                }
            }
            (messenger, wrong, compared)
        })
    });
    let mut all = Vec::new();
    for run in runs {
        let (messenger, wrong, compared) = run.await.unwrap();
        assert!(compared > PAIRS.len() * 12, "{messenger}: only {compared} compared");
        all.extend(wrong);
    }
    assert!(all.is_empty(), "{} pairs look the same:\n{}", all.len(), all.join("\n"));
    // The same value twice is the same card: what differs above is the value.
    for (place, files, kind, params) in places("ab") {
        assert_eq!(all_of_the_card("wecom", files.clone(), kind, &params).await, all_of_the_card("wecom", files, kind, &params).await, "{place}");
    }
}

#[tokio::test]
async fn bug_3729_the_prompt_that_is_sent_is_the_prompt_that_was_shown() {
    let prompt = " \n  tidy\tthe \\n cache  \n\n";
    for (messenger, _) in MESSENGERS {
        for mode in ["create", "update"] {
            let arguments = json!({ "mode": mode, "id": "nightly", "name": "Nightly", "prompt": prompt, "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" });
            let (mut rig, notice, card) = automation(messenger, &arguments).await;
            let Some((id, text)) = card else { panic!("{messenger} {mode}: no approval, only {notice}") };
            rig.hub.on_inbound(Inbound::Answer { chat: format!("{messenger}:7"), approval: id, choice: 0 }).await;
            let sent = rig.done().await;
            let [(_, body)] = &sent[..] else { panic!("{messenger} {mode}: {sent:?}") };
            assert_eq!(body["prompt"], json!(prompt), "{messenger} {mode}");
            let read: Vec<String> = lines_on(messenger, &text).iter().filter_map(|line| line.strip_prefix("│ ").map(str::to_string)).collect();
            assert_eq!(read_back(&read.join("\n")), prompt, "{messenger} {mode}: {read:?}");
        }
    }
}

/// The value that was written out as `shown`.
fn read_back(shown: &str) -> String {
    let (mut value, mut rest) = (String::new(), shown);
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c != '\\' {
            value.push(c);
        } else if let Some((code, after)) = rest.strip_prefix("u{").and_then(|code| code.split_once('}')) {
            value.push(char::from_u32(u32::from_str_radix(code, 16).unwrap()).unwrap());
            rest = after;
        } else {
            value.push(match rest.chars().next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('\\') => '\\',
                other => panic!("{other:?} in {shown}"),
            });
            rest = &rest[1..];
        }
    }
    value
}

const TYPED: [&str; 5] = ["telegram", "matrix", "wecom", "wechat", "kakao"];

/// The words that name the open question, from the last notice.
fn the_name(notices: &[String]) -> String {
    let last = notices.last().expect("the question is asked again");
    let code = last.split(|c: char| !c.is_ascii_alphanumeric()).find(|word| word.len() == 8 && word.bytes().all(|b| b.is_ascii_hexdigit()));
    code.unwrap_or_else(|| panic!("no name in: {last}")).to_string()
}

#[tokio::test]
async fn bug_3730_a_yes_written_under_a_question_that_is_gone_does_not_answer_the_next_one() {
    let change = |path: &str| json!([{ "path": path, "kind": { "type": "add" }, "diff": "" }]);
    for messenger in TYPED {
        let chat = format!("{messenger}:7");
        for gone in ["replaced", "answered elsewhere"] {
            for (answer, decision) in [("YES", "accept"), ("NO", "decline")] {
                let mut rig = direct(messenger).await;
                rig.proposes(change("/w/a")).await;
                rig.ask(4, "fileChange", json!({ "itemId": "f" })).await;
                assert!(rig.card(messenger).1.is_some());
                if gone == "replaced" {
                    let newer = json!({ "threadId": "th1", "turnId": "tu1", "itemId": "f", "changes": change("/etc/b") });
                    rig.hub.on_event(json!({ "method": "item/fileChange/patchUpdated", "params": newer })).await;
                } else {
                    rig.hub.on_event(json!({ "method": "serverRequest/resolved", "params": { "threadId": "th1", "requestId": 4 } })).await;
                }
                let before = rig.answered().await.len();
                let _ = rig.shown();
                rig.ask(5, "commandExecution", json!({ "command": "rm -rf build", "cwd": "/w" })).await;
                let _ = rig.shown();
                // Written under the question that is gone.
                rig.hub.on_inbound(Inbound::Text { chat: chat.clone(), text: "yes".into() }).await;
                assert_eq!(rig.answered().await.len(), before, "{messenger} {gone}: a delayed yes answered the next question");
                let notices = rig.notices();
                assert!(notices.concat().contains("rm -rf build"), "{messenger} {gone}: asked again: {notices:?}");
                assert_eq!(rig.texts("turn/start"), ["go"], "{messenger}: nor is it a new message");
                // The answer that names the question counts.
                rig.hub.on_inbound(Inbound::Text { chat: chat.clone(), text: format!("{answer} {}", the_name(&notices)) }).await;
                assert_eq!(rig.answered().await.last(), Some(&(json!(5), json!(decision))), "{messenger} {gone}");
                // Somebody answered: the question after that takes a plain answer.
                rig.ask(6, "commandExecution", json!({ "command": "ls", "cwd": "/w" })).await;
                rig.hub.on_inbound(Inbound::Text { chat: chat.clone(), text: answer.into() }).await;
                assert_eq!(rig.answered().await.last(), Some(&(json!(6), json!(decision))), "{messenger} {gone}");
            }
        }
    }
}

#[tokio::test]
async fn bug_3730_a_plain_yes_does_not_choose_between_two_questions_and_a_name_does() {
    for messenger in TYPED {
        let chat = format!("{messenger}:7");
        let mut rig = direct(messenger).await;
        rig.ask(4, "commandExecution", json!({ "command": "ls", "cwd": "/w" })).await;
        let (first, _) = rig.card(messenger).1.unwrap();
        rig.ask(5, "commandExecution", json!({ "command": "rm -rf build", "cwd": "/w" })).await;
        let _ = rig.shown();
        rig.hub.on_inbound(Inbound::Text { chat: chat.clone(), text: "yes".into() }).await;
        assert!(rig.answered().await.is_empty(), "{messenger}: a yes for one of two");
        rig.hub.on_inbound(Inbound::Text { chat: chat.clone(), text: format!("yes {}", &first[..8]) }).await;
        assert_eq!(rig.answered().await, vec![(json!(4), json!("accept"))], "{messenger}: the older one, by its name");
        // The name of a question that is closed answers no other.
        rig.hub.on_inbound(Inbound::Text { chat: chat.clone(), text: format!("yes {}", &first[..8]) }).await;
        assert_eq!(rig.answered().await.len(), 1, "{messenger}");
        rig.hub.on_inbound(Inbound::Text { chat, text: "no".into() }).await;
        assert_eq!(rig.answered().await.last(), Some(&(json!(5), json!("decline"))), "{messenger}: one is left");
    }
}

#[tokio::test]
async fn bug_3730_a_group_is_asked_again_after_a_question_that_is_gone() {
    let mut rig = rig("late-yes", false);
    rig.allow(&["42"]);
    let folder = rig.set_folder("one");
    rig.say("42", true, "go").await;
    rig.ask(4, "commandExecution", json!({ "command": "ls", "cwd": folder })).await;
    rig.hub.on_event(json!({ "method": "serverRequest/resolved", "params": { "threadId": "th1", "requestId": 4 } })).await;
    let _ = rig.shown();
    rig.ask(5, "commandExecution", json!({ "command": "rm x", "cwd": folder })).await;
    let (id, _) = rig.approvals().remove(0);
    rig.say("42", true, "yes").await;
    assert!(rig.answered().await.is_empty(), "a delayed yes answered the next question");
    rig.press("42", &id, 0).await;
    assert_eq!(rig.answered().await, vec![(json!(5), json!("accept"))]);
}

#[tokio::test]
async fn bug_2957_a_command_of_long_characters_keeps_its_card_on_every_messenger() {
    let family = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
    let shown = "👨\\u{200d}👩\\u{200d}👧\\u{200d}👦";
    for (messenger, limit) in MESSENGERS {
        let (_, notice, card) = asked(messenger, json!({ "command": format!("echo {}", family.repeat(120)), "cwd": "/w" })).await;
        let Some((_, text)) = card else { panic!("{messenger}: no approval, only {notice}") };
        assert!(size(messenger, &text) <= limit, "{messenger}");
        let (outside, inside) = shown_on(messenger, &text);
        let read = inside.trim_matches('\n').trim_start_matches("│ ").trim_end_matches('…');
        let families = read.strip_prefix("echo ").unwrap();
        assert_eq!(families.replace(shown, ""), "", "{messenger}: it ends at a whole family: {read}");
        let count = families.matches(shown).count();
        assert_eq!(not_shown(&outside), Some(120 - count), "{messenger}: {count} are shown\n{outside}");
        if messenger == "telegram" {
            assert_eq!(count, 35, "the room of a thousand characters");
        }
        // The least that is offered is counted as it is shown: three families are 84 characters.
        let (rig, notice, card) = asked(messenger, json!({ "command": format!("echo {}", family.repeat(120)), "cwd": format!("/{}", "w".repeat(limit - 200)) })).await;
        assert!(card.is_none() && notice.contains("too long"), "{messenger}: {notice}");
        assert_eq!(rig.answered().await, vec![(json!(4), json!("decline"))], "{messenger}");
    }
}

#[tokio::test]
async fn bug_3729_a_question_offers_all_of_its_choices_and_a_refusal_or_it_is_declined() {
    for (messenger, most) in [("telegram", 99), ("discord", 24), ("matrix", 49), ("wecom", 49), ("wechat", 49), ("kakao", 9)] {
        for (count, offered) in [(2, true), (most, true), (most + 1, false)] {
            let mut rig = direct(messenger).await;
            let labels: Vec<Value> = (0..count).map(|n| json!({ "label": format!("n{n}") })).collect();
            rig.hub.on_event(json!({ "id": 4, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [{ "id": "q", "question": "Which?", "options": labels }] } })).await;
            let out = rig.shown();
            let cards: Vec<&Vec<String>> = out.iter().filter_map(|out| if let Outbound::Approval { options, .. } = out { Some(options) } else { None }).collect();
            // Telegram has room for a hundred buttons, the hub offers fifty.
            let offered = offered && count < 50;
            assert_eq!(cards.len(), usize::from(offered), "{messenger} {count}: {out:?}");
            if offered {
                assert!(cards[0].len() == count + 1 && cards[0][count] == "Decline", "{messenger}: {cards:?}");
            } else {
                assert!(matches!(&out[..], [Outbound::Notice { text, .. }] if text.contains("declined")), "{messenger}: {out:?}");
                assert_eq!(rig.answered().await, vec![(json!(4), json!({ "answers": {} }))], "{messenger}");
            }
        }
        // An answer of the agent's that is called like the refusal does not take its place.
        let mut rig = direct(messenger).await;
        rig.hub.on_event(json!({ "id": 4, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [{ "id": "q", "question": "Which?", "options": [{ "label": "Decline" }, { "label": "Accept" }] }] } })).await;
        let options = rig.shown().into_iter().find_map(|out| if let Outbound::Approval { options, .. } = out { Some(options) } else { None }).unwrap();
        assert_eq!(options, ["Decline", "Accept", "Give no answer"], "{messenger}");
    }
}

#[tokio::test]
async fn bug_3729_two_repositories_of_one_name_are_two_choices() {
    for (messenger, _) in MESSENGERS {
        let mut rig = direct(messenger).await;
        rig.answers("/api/night/repos", json!({ "repos": [{ "path": "/a/site", "name": "site" }, { "path": "/b/site", "name": "site" }] }));
        rig.hub.on_inbound(Inbound::Text { chat: format!("{messenger}:7"), text: "/night add tidy".into() }).await;
        let options = rig.shown().into_iter().find_map(|out| if let Outbound::Approval { options, .. } = out { Some(options) } else { None }).unwrap();
        assert_eq!(options, ["site (/a/site)", "site (/b/site)", "Cancel"], "{messenger}");
    }
}

#[tokio::test]
async fn bug_3729_a_request_that_the_messenger_did_not_show_is_declined() {
    for (messenger, _) in MESSENGERS {
        let (mut rig, _, card) = asked(messenger, json!({ "command": "ls", "cwd": "/w" })).await;
        let (id, _) = card.unwrap();
        // Another chat has nothing to say about it.
        rig.hub.on_inbound(Inbound::NotShown { chat: format!("{messenger}:8"), approval: id.clone() }).await;
        assert!(rig.answered().await.is_empty(), "{messenger}");
        rig.hub.on_inbound(Inbound::NotShown { chat: format!("{messenger}:7"), approval: id.clone() }).await;
        assert_eq!(rig.answered().await, vec![(json!(4), json!("decline"))], "{messenger}");
        let notices = rig.notices();
        assert!(notices.iter().any(|text| text.contains("could not be shown here, so it was declined")), "{messenger}: {notices:?}");
        rig.hub.on_inbound(Inbound::NotShown { chat: format!("{messenger}:7"), approval: id.clone() }).await;
        rig.hub.on_inbound(Inbound::Answer { chat: format!("{messenger}:7"), approval: id, choice: 0 }).await;
        assert_eq!(rig.answered().await.len(), 1, "{messenger}: answered once");
    }
}

#[tokio::test]
async fn bug_3729_typed_form_replies_follow_the_displayed_positions() {
    for bound in [false, true] {
        for (word, answer) in [("1", Some("Portrait")), ("2", Some("Landscape")), ("3", None), ("NO", None)] {
            let mut rig = direct("matrix").await;
            let question = json!({ "id": "q", "question": "Page orientation?", "options": [{ "label": "Portrait" }, { "label": "Landscape" }] });
            rig.hub.on_event(json!({ "id": 4, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [question] } })).await;
            let card = rig.shown();
            let [Outbound::Approval { options, id, .. }] = card.as_slice() else { panic!("expected a question") };
            assert_eq!(options, &["Portrait", "Landscape", "Decline"]);
            let typed = |word: &str| Inbound::Text {
                chat: "matrix:7".into(),
                text: if bound { format!("{word} {}", &id[..8]) } else { word.to_string() },
            };
            // A caption is data. The instructions on this card ask for a position.
            rig.hub.on_inbound(typed("Landscape")).await;
            assert!(rig.answered().await.is_empty());
            rig.hub.on_inbound(typed(word)).await;
            let answers: Vec<&str> = answer.into_iter().collect();
            assert_eq!(rig.answered().await, [(json!(4), json!({ "answers": { "q": { "answers": answers } } }))]);
        }
    }
}

#[tokio::test]
async fn bug_3729_a_question_needs_its_whole_option_list() {
    for options in [json!([{ "label": "Portrait" }, {}]), json!([{ "label": false }]), json!("Portrait")] {
        let mut rig = direct("matrix").await;
        let question = json!({ "id": "q", "question": "Page orientation?", "options": options });
        rig.hub.on_event(json!({ "id": 4, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [question] } })).await;
        assert!(matches!(rig.shown().as_slice(), [Outbound::Notice { text, .. }] if text.contains("declined")));
        assert_eq!(rig.answered().await, [(json!(4), json!({ "answers": {} }))]);
    }
}

/// Tracker #425: another link signing in (the owner's after a restart, a user's first message) does
/// not cut off a running answer to an unnamed member; losing the answers-only link does.
#[tokio::test]
async fn only_the_loss_of_the_answers_link_cuts_off_an_unnamed_members_answer() {
    let (mut rig, _, _) = rig_answers("cut-off");
    rig.allow(&["42"]);
    rig.say("99", true, "what is this").await;
    rig.hub.on_event(json!({ "method": ragon_chat::agent::CONNECTED })).await;
    assert_eq!(rig.notices(), Vec::<String>::new(), "another link's sign-in cuts nothing off");
    rig.finish("an1", "It is a box.").await;
    let shown = rig.shown();
    assert!(shown.iter().any(|out| matches!(out, Outbound::Message { chat, markdown } if chat == GROUP && markdown.contains("It is a box."))), "{shown:?}");

    rig.say("99", true, "and this").await;
    rig.hub.on_event(json!({ "method": "ragon/answers-lost" })).await;
    assert_eq!(rig.notices(), vec!["That answer was cut off; ask again.".to_string()]);
}

/// Feeds the hub the event a link sends when its connection is made.
async fn link_connected(rig: &mut Rig, params: Value) {
    rig.hub.on_event(json!({ "method": ragon_chat::agent::CONNECTED, "params": params })).await;
}

/// Tracker #425: another link's connection leaves the node's own link alone. Its threads stay
/// subscribed and its running turn is not recovered; its own connection does both.
#[tokio::test]
async fn a_connection_resumes_and_recovers_only_that_links_threads() {
    let mut rig = rig("conn-scope", false);
    rig.allow(&["42"]);
    rig.say("42", true, "build it").await;
    rig.finish("th1", "done").await;
    link_connected(&mut rig, json!({ "key": "key-bob" })).await;
    rig.say("42", true, "again").await;
    assert!(rig.params("thread/resume").is_empty(), "the subscription stands");
    link_connected(&mut rig, json!({ "key": "key-bob" })).await;
    assert!(rig.params("thread/resume").is_empty() && rig.params("thread/turns/list").is_empty(), "a healthy link's turn is not recovered");
    link_connected(&mut rig, json!({ "link": "own" })).await;
    assert_eq!(rig.params("thread/resume"), vec![json!({ "threadId": "th1" })]);
    assert_eq!(rig.params("thread/turns/list").len(), 1);
}
