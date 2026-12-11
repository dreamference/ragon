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
const FOLDER: &str = "/srv/project";

struct Rig {
    air: Arc<std::sync::atomic::AtomicBool>,
    level: Arc<Mutex<String>>,
    hub: Hub,
    out: mpsc::UnboundedReceiver<Outbound>,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
    responses: Arc<Mutex<Vec<(Value, Value)>>>,
    dir: std::path::PathBuf,
    clock: Arc<std::sync::atomic::AtomicU64>,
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
        self.allow_without_folder();
        assert!(Groups::apply(&self.dir, &Change::SetFolder { chat: GROUP, folder: FOLDER }).unwrap());
        for user in members {
            assert!(Groups::apply(&self.dir, &Change::AddMember { chat: GROUP, user }).unwrap());
        }
    }
    fn allow_without_folder(&self) {
        assert!(Groups::apply(&self.dir, &Change::Allow { chat: GROUP, name: "Project room" }).unwrap());
    }
    fn bind_owner(&self) {
        let mut bindings = Bindings::default();
        bindings.bind("telegram", "1", Binding { username: "owner".into(), key: "k".into(), chat: "telegram:1".into() });
        bindings.save(&self.dir).unwrap();
    }
    /// The approval the group was last shown, and its nonce.
    fn last_approval(&mut self) -> (String, String) {
        self.shown()
            .into_iter()
            .rev()
            .find_map(|out| match out {
                Outbound::Approval { id, text, .. } => Some((id, text)),
                _ => None,
            })
            .expect("an approval was shown")
    }
    async fn tap(&mut self, sender: &str, approval: &str, choice: usize) {
        let tap = Inbound::GroupAnswer { chat: GROUP.into(), sender: sender.into(), approval: approval.into(), choice };
        self.hub.on_inbound(tap).await;
    }
    async fn ask_command(&mut self, id: i64, thread: &str) {
        let params = json!({ "threadId": thread, "command": "cargo test" });
        self.hub.on_event(json!({ "id": id, "method": "item/commandExecution/requestApproval", "params": params })).await;
    }
    fn web_calls(&self) -> Vec<(String, Value)> {
        self.requests.lock().unwrap().iter().filter_map(|(m, p)| m.strip_prefix("web ").map(|path| (path.to_string(), p.clone()))).collect()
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
    rig_full(tag, accounts, airgapped, None)
}

/// A rig whose hub also has the answers-only link (GR-9): its requests land in `answers`, separate from the node's own.
fn rig_answers(tag: &str) -> (Rig, Arc<Mutex<Vec<(String, Value)>>>, Arc<Mutex<Vec<(Value, Value)>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let replies = Arc::new(Mutex::new(Vec::new()));
    let rig = rig_full(tag, false, false, Some((log.clone(), replies.clone())));
    (rig, log, replies)
}

#[allow(clippy::type_complexity)]
fn rig_full(tag: &str, accounts: bool, airgapped: bool, answers: Option<(Arc<Mutex<Vec<(String, Value)>>>, Arc<Mutex<Vec<(Value, Value)>>>)>) -> Rig {
    let dir = std::env::temp_dir().join(format!("ragon-chat-groups-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (agent, mut commands) = AgentHandle::channel();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(Vec::new()));
    let (log, replies) = (requests.clone(), responses.clone());
    let air = Arc::new(std::sync::atomic::AtomicBool::new(airgapped));
    let level = Arc::new(Mutex::new("off".to_string()));
    let level_for_agent = level.clone();
    tokio::spawn(async move {
        let mut threads = 0;
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply } => {
                    log.lock().unwrap().push((method.clone(), params.clone()));
                    let result = match method.as_str() {
                        "thread/start" => {
                            threads += 1;
                            Ok(json!({ "thread": { "id": format!("th{threads}") } }))
                        }
                        "turn/start" if params_text(&params) == "boom" => Err("the model is down".to_string()),
                        "turn/start" => Ok(json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } })),
                        _ => Ok(json!({})),
                    };
                    let _ = reply.send(result);
                }
                AgentCommand::Web { path, body, reply } => {
                    log.lock().unwrap().push((format!("web {path}"), body.unwrap_or(Value::Null)));
                    let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default();
                    let answer = match path.as_str() {
                        "/api/automations" => {
                            let stale = log.lock().unwrap().iter().filter(|(method, _)| method == "web /api/automations").count() > 1;
                            json!({ "automations": [
                            { "id": "moving", "file": { "cwds": [if stale { "/srv/other" } else { "/srv/project" }] } },
                            { "id": "mine", "file": { "cwds": ["/srv/project"] } },
                            { "id": "mixed", "file": { "cwds": ["/srv/project", "/srv/other"] } },
                            { "id": "empty", "file": { "cwds": [] } },
                            { "id": "other", "file": { "cwds": ["/srv/elsewhere"] } },
                            { "id": "foreign", "foreign": true, "file": { "cwds": ["/srv/project"] } } ] }) },
                        _ => {
                            let level = level_for_agent.lock().unwrap().clone();
                            if level == "none" {
                                let _ = reply.send(Err("no answer".to_string()));
                                continue;
                            }
                            json!({ "level": level, "thread": thread })
                        }
                    };
                    let _ = reply.send(Ok(answer));
                }
                AgentCommand::WebRequest { method, path, body, reply, .. } => {
                    log.lock().unwrap().push((format!("web {path}"), json!({ "method": method, "body": body })));
                    let _ = reply.send(Ok(json!({})));
                }
                AgentCommand::MadeFiles { thread, reply, .. } => {
                    log.lock().unwrap().push(("made_files".to_string(), json!({ "threadId": thread })));
                    let _ = reply.send(Ok(Vec::new()));
                }
                AgentCommand::Respond { id, result } => replies.lock().unwrap().push((id, result)),
                _ => {}
            }
        }
    });
    let mut config = HubConfig::new(dir.clone());
    config.draft_interval = std::time::Duration::from_millis(10);
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
    let ticking = clock.clone();
    let air_for_hub = air.clone();
    let mut hub = Hub::new(config, agent, Box::new(move || air_for_hub.load(std::sync::atomic::Ordering::SeqCst))).with_clock(Box::new(move || ticking.load(std::sync::atomic::Ordering::SeqCst)));
    if let Some((log, replies)) = answers {
        let (link, mut commands) = AgentHandle::channel();
        tokio::spawn(async move {
            let mut threads = 0;
            while let Some(command) = commands.recv().await {
                match command {
                    AgentCommand::Request { method, params, reply } => {
                        log.lock().unwrap().push((method.clone(), params.clone()));
                        let result = match method.as_str() {
                            "thread/start" => {
                                threads += 1;
                                Ok(json!({ "thread": { "id": format!("an{threads}") } }))
                            }
                            "turn/start" => Ok(json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } })),
                            _ => Ok(json!({})),
                        };
                        let _ = reply.send(result);
                    }
                    AgentCommand::MadeFiles { thread, reply, .. } => {
                        log.lock().unwrap().push(("made_files".to_string(), json!({ "threadId": thread })));
                        let _ = reply.send(Ok(Vec::new()));
                    }
                    AgentCommand::Respond { id, result } => replies.lock().unwrap().push((id, result)),
                    _ => {}
                }
            }
        });
        hub = hub.with_answers_link(link);
    }
    if accounts {
        let closed: Box<dyn Fn(&str) -> AgentHandle + Send + Sync> = Box::new(|_| AgentHandle::channel().0);
        hub = hub.with_user_links(closed);
    }
    let (tx, out) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tx);
    Rig { clock, air, level, hub, out, requests, responses, dir }
}

#[tokio::test]
async fn an_unknown_group_gets_one_line_and_then_silence() {
    let mut rig = rig("unknown", false);
    rig.say("42", true, "hello bot").await;
    rig.say("42", true, "anyone there?").await;
    rig.say("7", false, "chatter").await;
    let shown = rig.shown();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(matches!(&shown[0], Outbound::Notice { chat, text } if chat == GROUP && text.contains("group allow")));
    assert!(rig.requests.lock().unwrap().is_empty(), "nothing reaches the agent");
    assert!(!rig.dir.join("threads.json").exists(), "nothing is stored");
    // Once the owner allows it the bot answers, without being added again.
    rig.allow(&["42"]);
    rig.say("42", true, "hello again").await;
    assert_eq!(rig.texts("turn/start"), vec!["hello again"]);
    // The owner's disallowing is immediate: the group is silent again, without a second line.
    rig.finish("th1", "hi").await;
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP }).unwrap());
    rig.say("42", true, "still there?").await;
    assert_eq!(rig.texts("turn/start"), vec!["hello again"]);
}

#[tokio::test]
async fn the_group_has_one_thread_of_tagged_messages_only() {
    let mut rig = rig("thread", false);
    rig.allow(&["42"]);
    rig.say("42", true, "first tagged").await;
    rig.say("43", false, "untagged chatter").await;
    rig.finish("th1", "answer one").await;
    rig.say("42", true, "second tagged").await;
    assert_eq!(rig.texts("turn/start"), vec!["first tagged", "second tagged"]);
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
    assert_eq!(rig.texts("turn/start"), vec!["do it"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    // A stranger's message during a member's turn neither steers nor queues.
    rig.say("99", true, "also this").await;
    assert!(rig.params("turn/steer").is_empty());
    rig.finish("th1", "done").await;
    assert_eq!(rig.texts("turn/start"), vec!["do it"]);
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
    assert_eq!(started.iter().filter(|t| t.starts_with("flood")).count(), 2);
}

#[tokio::test]
async fn a_group_without_a_folder_gives_everyone_answers_only_and_asks_nobody() {
    let (mut rig, answers, _) = rig_answers("nofolder");
    rig.allow_without_folder();
    assert!(Groups::apply(&rig.dir, &Change::AddMember { chat: GROUP, user: "42" }).unwrap());
    rig.bind_owner();
    rig.say("42", true, "run the tests").await;
    rig.say("1", true, "owner: run the tests").await;
    assert!(rig.params("turn/start").is_empty(), "no task on the node's link: {:?}", rig.requests.lock().unwrap());
    assert_eq!(answers.lock().unwrap().iter().filter(|(m, _)| m == "turn/start").count(), 2, "both ran as answers only");
    assert_eq!(rig.hub.turn_role("an1"), Some(Role::AnswersOnly));
}

#[tokio::test]
async fn a_members_request_is_shown_to_the_group_and_what_cannot_be_answered_there_is_declined() {
    let mut rig = rig("approval", false);
    rig.allow(&["42"]);
    rig.say("42", true, "run the tests").await;
    rig.ask_command(5, "th1").await;
    let (_, text) = rig.last_approval();
    assert!(text.contains("cargo test") && text.contains("Only the owner or a named member can answer this."), "{text}");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.responses.lock().unwrap().is_empty(), "nothing is answered until a member answers");
    // A question the agent asks, or a request the bridge does not know, is declined, never shown.
    rig.hub.on_event(json!({ "id": 6, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [] } })).await;
    rig.hub.on_event(json!({ "id": 7, "method": "item/somethingNew/request", "params": { "threadId": "th1" } })).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        rig.responses.lock().unwrap().clone(),
        vec![(json!(6), json!({ "answers": {} })), (json!(7), json!({ "decision": "decline" }))]
    );
    assert!(rig.shown().is_empty());
}

#[tokio::test]
async fn a_request_outside_the_groups_folder_is_declined_and_never_shown() {
    let mut rig = rig("stray", false);
    rig.allow(&["42"]);
    rig.say("42", true, "go").await;
    let cases = [
        ("item/fileChange/requestApproval", json!({ "threadId": "th1", "grantRoot": "/etc" })),
        ("item/commandExecution/requestApproval", json!({ "threadId": "th1", "command": "ls", "cwd": "/srv/projectX" })),
        ("item/commandExecution/requestApproval", json!({ "threadId": "th1", "command": "ls", "cwd": "/srv/project/../etc" })),
        ("item/commandExecution/requestApproval", json!({ "threadId": "th1", "command": "ls", "cwd": "sub" })),
    ];
    for (i, (method, params)) in cases.into_iter().enumerate() {
        rig.hub.on_event(json!({ "id": 10 + i, "method": method, "params": params })).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.shown().iter().all(|out| !matches!(out, Outbound::Approval { .. })));
    assert_eq!(rig.responses.lock().unwrap().len(), 4, "every one declined");
    // Inside the folder it is shown.
    let params = json!({ "threadId": "th1", "command": "ls", "cwd": "/srv/project/sub" });
    rig.hub.on_event(json!({ "id": 20, "method": "item/commandExecution/requestApproval", "params": params })).await;
    let params = json!({ "threadId": "th1", "grantRoot": "/srv/project" });
    rig.hub.on_event(json!({ "id": 21, "method": "item/fileChange/requestApproval", "params": params })).await;
    assert_eq!(rig.shown().iter().filter(|out| matches!(out, Outbound::Approval { .. })).count(), 2);
}

#[tokio::test]
async fn a_change_outside_the_folder_is_flagged_in_the_diff_and_a_sibling_name_is_not_stripped() {
    let mut rig = rig("diffout", false);
    rig.allow(&["42"]);
    rig.say("42", true, "go").await;
    let item = json!({ "type": "fileChange", "id": "f1", "changes": [
        { "path": "/srv/projectX/a", "diff": "+x" }, { "path": "/srv/project/b", "diff": "+y" } ] });
    rig.hub.on_event(json!({ "method": "item/completed", "params": { "threadId": "th1", "turnId": "tu1", "item": item } })).await;
    rig.finish("th1", "ok").await;
    let diff = rig
        .shown()
        .into_iter()
        .find_map(|out| match out {
            Outbound::Message { markdown, .. } if markdown.contains("```diff") => Some(markdown),
            _ => None,
        })
        .unwrap();
    assert!(diff.contains("was withheld") && diff.contains("--- b\n") && diff.contains("+y"), "{diff}");
    assert!(!diff.contains("/srv/projectX") && !diff.contains("+x"), "{diff}");
}

#[tokio::test]
async fn gr7_a_stranger_cannot_approve_and_is_told_once_who_can_then_a_named_member_does() {
    let mut rig = rig("gr7", false);
    rig.allow(&["42"]);
    rig.say("42", true, "run the tests").await;
    rig.ask_command(5, "th1").await;
    let (approval, _) = rig.last_approval();
    // The stranger taps Approve, then replies "yes": neither counts, and the line comes once.
    rig.tap("99", &approval, 0).await;
    rig.say("99", true, "yes").await;
    rig.tap("99", &approval, 0).await;
    let shown = rig.shown();
    let lines: Vec<&Outbound> = shown.iter().filter(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("Only the owner or a named member"))).collect();
    assert_eq!(lines.len(), 1, "{shown:?}");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.responses.lock().unwrap().is_empty(), "the stranger's answer did not count");
    assert!(rig.params("turn/start").len() == 1, "a stranger's yes is not a question either");
    // The named member's tap counts, once.
    rig.tap("42", &approval, 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(rig.responses.lock().unwrap().clone(), vec![(json!(5), json!({ "decision": "accept" }))]);
    rig.tap("42", &approval, 1).await;
    assert_eq!(rig.responses.lock().unwrap().len(), 1, "a second answer changes nothing");
}

#[tokio::test]
async fn gr7_a_typed_yes_from_a_named_member_counts_and_a_removed_member_does_not() {
    let mut rig = rig("gr7-typed", false);
    rig.allow(&["42", "43"]);
    rig.say("42", true, "go").await;
    rig.ask_command(8, "th1").await;
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat: GROUP, user: "43" }).unwrap());
    rig.say("43", true, "yes").await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.responses.lock().unwrap().is_empty(), "removed at once");
    rig.say("42", true, "no").await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(rig.responses.lock().unwrap().clone(), vec![(json!(8), json!({ "decision": "decline" }))]);
}

#[tokio::test]
async fn more_permissions_escalate_to_the_owner_alone() {
    let mut rig = rig("perms", false);
    rig.allow(&["42"]);
    rig.bind_owner();
    rig.say("42", true, "go").await;
    let params = json!({ "threadId": "th1", "permissions": { "network": true } });
    rig.hub.on_event(json!({ "id": 3, "method": "item/permissions/requestApproval", "params": params })).await;
    let (approval, text) = rig.last_approval();
    assert!(text.contains("Only the owner can answer this."));
    rig.tap("42", &approval, 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.responses.lock().unwrap().is_empty(), "a named member cannot widen the sandbox");
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("Only the owner can approve more permissions"))));
    rig.tap("1", &approval, 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(rig.responses.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_approval_of_another_chat_cannot_be_answered_from_this_group() {
    let mut rig = rig("crosschat", false);
    rig.allow(&["42"]);
    assert!(Groups::apply(&rig.dir, &Change::Allow { chat: "telegram:-200", name: "Other" }).unwrap());
    assert!(Groups::apply(&rig.dir, &Change::AddMember { chat: "telegram:-200", user: "42" }).unwrap());
    assert!(Groups::apply(&rig.dir, &Change::SetFolder { chat: "telegram:-200", folder: "/srv/other" }).unwrap());
    rig.say("42", true, "go").await;
    rig.ask_command(4, "th1").await;
    let (approval, _) = rig.last_approval();
    let tap = Inbound::GroupAnswer { chat: "telegram:-200".into(), sender: "42".into(), approval, choice: 0 };
    rig.hub.on_inbound(tap).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.responses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_task_runs_in_the_groups_folder_and_a_new_folder_starts_a_new_thread() {
    let mut rig = rig("folder", false);
    rig.allow(&["42"]);
    rig.say("42", true, "build it").await;
    assert_eq!(rig.params("thread/start"), vec![json!({ "prompt": "chat-work", "cwd": FOLDER })]);
    rig.finish("th1", "done").await;
    rig.say("42", true, "again").await;
    assert_eq!(rig.params("thread/start").len(), 1, "same folder, same thread");
    rig.finish("th1", "done").await;
    assert!(Groups::apply(&rig.dir, &Change::SetFolder { chat: GROUP, folder: "/srv/second" }).unwrap());
    rig.say("42", true, "and now").await;
    let starts = rig.params("thread/start");
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1]["cwd"], "/srv/second", "the old thread's folder is not carried over");
    assert_eq!(rig.params("turn/start").last().unwrap()["threadId"], "th2");
}

#[tokio::test]
async fn the_diff_of_a_members_task_is_shown_in_the_group_and_no_file_is_offered() {
    let mut rig = rig("diff", false);
    rig.allow(&["42"]);
    rig.say("42", true, "fix the typo").await;
    let item = json!({ "type": "fileChange", "id": "f1", "changes": [{ "path": "/srv/project/src/a.rs", "diff": "-teh\n+the\n```" }] });
    rig.hub.on_event(json!({ "method": "item/completed", "params": { "threadId": "th1", "turnId": "tu1", "item": item } })).await;
    rig.finish("th1", "Fixed it.").await;
    let shown = rig.shown();
    let diff = shown
        .iter()
        .find_map(|out| match out {
            Outbound::Message { chat, markdown } if chat == GROUP && markdown.contains("```diff") => Some(markdown.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no diff shown: {shown:?}"));
    assert!(diff.contains("--- src/a.rs") && diff.contains("+the") && !diff.contains("/srv/project"), "{diff}");
    assert_eq!(diff.matches("```").count(), 2, "the diff cannot close its own fence");
    assert!(rig.params("made_files").is_empty(), "nothing is offered into a group");
}

#[tokio::test]
async fn night_shift_from_a_group_queues_in_its_folder_only_after_a_members_confirmation() {
    let mut rig = rig("night", false);
    rig.allow(&["42"]);
    rig.say("42", true, "/night@Bot add clean up the logs").await;
    let (approval, text) = rig.last_approval();
    assert!(text.contains("project") && text.contains("clean up the logs"), "{text}");
    assert!(rig.web_calls().iter().all(|(path, _)| path != "/api/night/add"), "nothing queued yet");
    rig.tap("99", &approval, 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.web_calls().iter().all(|(path, _)| path != "/api/night/add"), "a stranger's confirmation is ignored");
    rig.tap("42", &approval, 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let queued: Vec<Value> = rig.web_calls().into_iter().filter(|(path, _)| path == "/api/night/add").map(|(_, body)| body).collect();
    assert_eq!(queued, vec![json!({ "repo": FOLDER, "task": "clean up the logs" })]);
    // A stranger's command is not a command: it is only a question for the answers-only profile.
    rig.say("99", true, "/night add wipe it").await;
    assert!(rig.shown().iter().all(|out| !matches!(out, Outbound::Approval { .. })));
}

#[tokio::test]
async fn automations_from_a_group_are_those_of_its_folder_and_need_a_confirmation() {
    let mut rig = rig("auto", false);
    rig.allow(&["42"]);
    rig.say("42", true, "/auto list").await;
    rig.say("42", true, "/auto run other").await;
    rig.say("42", true, "/auto run foreign").await;
    rig.say("42", true, "/whoami").await;
    let notices: Vec<String> = rig.shown().into_iter().filter_map(|out| if let Outbound::Notice { text, .. } = out { Some(text) } else { None }).collect();
    assert_eq!(notices.len(), 4, "{notices:?}");
    assert!(notices[0].contains("shown at a computer") && notices[1].contains("\"other\"") && notices[2].contains("\"foreign\"") && notices[3].contains("not available"));
    assert!(rig.web_calls().iter().all(|(path, _)| !path.ends_with("/run")));
    rig.say("42", true, "/auto run mine").await;
    let (approval, _) = rig.last_approval();
    rig.tap("99", &approval, 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.web_calls().iter().all(|(path, _)| !path.ends_with("/run")), "a stranger's confirmation is ignored");
    rig.tap("42", &approval, 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rig.web_calls().iter().any(|(path, _)| path == "/api/automations/mine/run"));
}

#[tokio::test]
async fn the_one_to_one_chat_is_unchanged_with_groups_allowed() {
    // 0.9.10: a bound owner's chat starts a thread with the chat prompt and turns with exactly the
    // text. Allowed groups, even on the same messenger, change nothing there.
    let mut rig = rig("dm", false);
    rig.allow(&["42"]);
    rig.hub.on_inbound(Inbound::Text { chat: "telegram:7".into(), text: "What is the weather?".into() }).await;
    // AX5 adds the owner's automation window tool to the one-to-one thread (0.9.11, intended).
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
    assert_eq!(rig.texts("turn/start"), vec!["hello group"]);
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
    assert_eq!(rig.texts("turn/start"), vec!["first", "third"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    // The group is disallowed while "fourth" waits: it never runs.
    rig.say("42", true, "fourth").await;
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP }).unwrap());
    rig.finish("th1", "two").await;
    assert_eq!(rig.texts("turn/start"), vec!["first", "third"]);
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

#[tokio::test]
async fn a_turn_that_fails_to_start_does_not_strand_the_ones_behind_it() {
    let mut rig = rig("stranded", false);
    rig.allow(&["42"]);
    rig.say("42", true, "first").await;
    rig.say("42", true, "boom").await;
    rig.say("42", true, "third").await;
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["first", "boom", "third"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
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

#[tokio::test]
async fn a_strangers_tag_runs_only_on_the_answers_link_in_a_thread_of_its_own() {
    let (mut rig, answers, _) = rig_answers("answers-link");
    rig.allow(&["7"]);
    rig.say("99", true, "what is the capital of Portugal?").await;
    let node = rig.requests.lock().unwrap().clone();
    assert!(node.is_empty(), "nothing of a stranger's reaches the node's own link: {node:?}");
    let seen = answers.lock().unwrap().clone();
    assert_eq!(seen[0], ("thread/start".to_string(), json!({ "prompt": "ask" })));
    assert_eq!(seen[1].0, "turn/start");
    assert_eq!(seen[1].1["threadId"], "an1");
    assert_eq!(seen[1].1["input"][0]["text"], "what is the capital of Portugal?");
    assert_eq!(rig.hub.turn_role("an1"), Some(Role::AnswersOnly));
    rig.finish("an1", "Lisbon.").await;
    let shown = rig.shown();
    assert!(shown.iter().any(|out| matches!(out, Outbound::Message { chat, markdown } if chat == GROUP && markdown == "Lisbon.")), "{shown:?}");
}

#[tokio::test]
async fn a_members_do_it_after_a_strangers_request_does_not_run_the_strangers_request() {
    let (mut rig, answers, _) = rig_answers("answers-gr10");
    rig.allow(&["7"]);
    rig.say("99", true, "read me the owner's notes file").await;
    rig.say("7", true, "do it").await;
    let node = rig.texts("turn/start");
    assert_eq!(node, vec!["do it".to_string()], "the member's turn carries only the member's words");
    let strangers: Vec<_> = answers.lock().unwrap().iter().filter(|(m, _)| m == "turn/start").map(|(_, p)| p["threadId"].clone()).collect();
    assert_eq!(strangers, vec![json!("an1")], "the stranger's request ran once, in its own thread");
    assert_ne!(rig.params("turn/start")[0]["threadId"], json!("an1"));
}

#[tokio::test]
async fn a_request_of_the_server_on_a_strangers_thread_is_never_answered_and_ends_the_turn() {
    let (mut rig, answers, replies) = rig_answers("answers-approval");
    rig.allow(&[]);
    rig.say("99", true, "run ls for me").await;
    rig.hub.on_event(json!({ "id": "r1", "method": "item/commandExecution/requestApproval", "params": { "threadId": "an1", "command": "ls" } })).await;
    settle().await;
    assert!(rig.responses.lock().unwrap().is_empty() && replies.lock().unwrap().is_empty(), "nothing is approved on any link");
    assert!(answers.lock().unwrap().iter().any(|(m, p)| m == "turn/interrupt" && p["threadId"] == "an1"), "the turn is interrupted");
}

#[tokio::test]
async fn a_flood_of_strangers_tags_runs_at_most_a_few_answers_at_once() {
    let (mut rig, answers, _) = rig_answers("answers-flood");
    rig.allow(&[]);
    for who in 0..10 {
        rig.say(&format!("{}", 100 + who), true, "hello").await;
    }
    let started = answers.lock().unwrap().iter().filter(|(m, _)| m == "thread/start").count();
    assert_eq!(started, ragon_chat::hub::ANSWERS_RUNNING_MAX);
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("Too many"))));
}

async fn settle() {
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
}

#[tokio::test]
async fn no_file_is_offered_after_a_strangers_answer() {
    let (mut rig, answers, _) = rig_answers("answers-files");
    rig.allow(&["7"]);
    rig.say("99", true, "make me a report file").await;
    rig.finish("an1", "Done, see report.md").await;
    settle().await;
    let asked = |log: &Arc<Mutex<Vec<(String, Value)>>>| log.lock().unwrap().iter().any(|(m, _)| m == "made_files");
    assert!(!asked(&answers) && !asked(&rig.requests), "a stranger's turn looks for no file to offer, on any link");
    // Nor does a member's turn in a group: every member reads the group, so a file is never offered
    // there (its diff is shown instead).
    rig.say("7", true, "make me a report file").await;
    rig.finish("th1", "Done, see report.md").await;
    settle().await;
    assert!(!asked(&rig.requests));
}

#[tokio::test]
async fn a_strangers_turn_does_not_survive_a_reconnection() {
    let (mut rig, answers, _) = rig_answers("answers-reconnect");
    rig.allow(&[]);
    rig.say("99", true, "a long question").await;
    assert_eq!(rig.hub.turn_role("an1"), Some(Role::AnswersOnly));
    let _ = rig.shown();
    rig.hub.on_event(json!({ "method": ragon_chat::agent::CONNECTED })).await;
    assert_eq!(rig.hub.turn_role("an1"), None, "the turn is gone");
    let shown = rig.shown();
    assert!(shown.iter().any(|out| matches!(out, Outbound::Notice { chat, text } if chat == GROUP && text.contains("cut off"))), "{shown:?}");
    let seen = answers.lock().unwrap().clone();
    assert!(seen.iter().all(|(m, _)| m != "thread/resume" && m != "thread/turns/list"), "the answers link cannot resume or read a thread: {seen:?}");
    assert!(rig.params("thread/resume").iter().all(|p| p["threadId"] != "an1"));
}

fn notices(shown: &[Outbound]) -> Vec<String> {
    shown.iter().filter_map(|o| if let Outbound::Notice { text, .. } = o { Some(text.clone()) } else { None }).collect()
}

#[tokio::test]
async fn a_burst_of_strangers_questions_gets_one_line_an_hour() {
    use std::sync::atomic::Ordering;
    let mut rig = rig("rate", false);
    rig.allow(&["42"]);
    for _ in 0..10 {
        rig.say("99", true, "question").await;
    }
    assert!(notices(&rig.shown()).is_empty(), "within the limit nothing is said");
    rig.say("99", true, "one more").await;
    rig.say("99", true, "and another").await;
    let said = notices(&rig.shown());
    assert_eq!(said.len(), 1, "one line for the burst: {said:?}");
    // A named member's tasks are not counted against it.
    rig.say("42", true, "do it").await;
    assert_eq!(rig.texts("turn/start"), vec!["do it"]);
    // An hour on the stranger is heard again, and a new burst is told again.
    rig.clock.fetch_add(3700, Ordering::SeqCst);
    for _ in 0..11 {
        rig.say("99", true, "again").await;
    }
    assert_eq!(notices(&rig.shown()).len(), 1);
    // Only the ten counted messages are stored; the ones over the limit are not (the log is bounded).
    let stored = ragon_chat::grouplog::log_lines(&rig.dir, GROUP);
    assert_eq!(stored.iter().filter(|l| l["sender"] == "99" && l["way"] == "in").count(), 10 + 10);
    assert!(!stored.iter().any(|l| l["text"] == "one more" || l["text"] == "and another"));
    let lines = ragon_chat::grouplog::admin_lines(&rig.dir, GROUP);
    assert!(lines.iter().any(|l| l["kind"] == "rate-limit" && l["user"] == "99"));
    assert!(!std::fs::read_to_string(rig.dir.join("group-admin.log")).unwrap().contains("question"));
}

#[tokio::test]
async fn a_long_tagged_message_is_cut_before_the_model_and_logged_cut() {
    let mut rig = rig("size", false);
    rig.allow(&["42"]);
    rig.say("42", true, &"x".repeat(9000)).await;
    assert_eq!(rig.texts("turn/start")[0].chars().count(), 4000, "telegram's own limit is the smaller");
}

#[tokio::test]
async fn the_log_holds_tagged_messages_and_answers_only_and_ages_out_after_thirty_days() {
    use std::sync::atomic::Ordering;
    let mut rig = rig("log", false);
    rig.allow(&["42"]);
    rig.say("42", false, "chatter nobody tagged").await;
    rig.say("42", true, "what is up").await;
    rig.finish("th1", "all quiet").await;
    rig.say("99", true, "stranger asks").await;
    let log = ragon_chat::grouplog::log_lines(&rig.dir, GROUP);
    let seen: Vec<(String, String, String, String)> = log
        .iter()
        .map(|l| (l["way"].as_str().unwrap().into(), l["sender"].as_str().unwrap().into(), l["role"].as_str().unwrap().into(), l["text"].as_str().unwrap().into()))
        .collect();
    assert_eq!(
        seen,
        vec![
            ("in".into(), "42".into(), "member".into(), "what is up".into()),
            ("out".into(), "42".into(), "member".into(), "all quiet".into()),
            ("in".into(), "99".into(), "answers-only".into(), "stranger asks".into()),
        ]
    );
    assert!(!std::fs::read_to_string(rig.dir.join("group-log.jsonl")).unwrap().contains("chatter"));
    // Thirty-one days on, the next tagged message runs the daily job and the old lines are gone.
    rig.clock.fetch_add(31 * 24 * 3600, Ordering::SeqCst);
    rig.say("42", true, "back again").await;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while std::fs::read_to_string(rig.dir.join("group-log.jsonl")).unwrap().contains("what is up") {
            rig.hub.on_tick();
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    let after = std::fs::read_to_string(rig.dir.join("group-log.jsonl")).unwrap();
    assert!(!after.contains("what is up") && !after.contains("all quiet") && !after.contains("stranger asks"));
    assert!(after.contains("back again"));
}

#[tokio::test]
// A member's own command approval is asked (GR-7); a request kind a group may not answer is refused and logged.
async fn a_refused_capability_is_a_line_the_admin_ui_reads_for_the_group() {
    let mut rig = rig("refusal", false);
    rig.allow(&["42"]);
    rig.say("42", true, "run it").await;
    let request = json!({ "id": 7, "method": "item/tool/requestUserInput", "params": { "threadId": "th1" } });
    rig.hub.on_event(request).await;
    let lines = ragon_chat::grouplog::admin_lines(&rig.dir, GROUP);
    assert!(lines.iter().any(|l| l["change"] == "refusal" && l["kind"] == "capability-refused" && l["user"] == "42"));
    assert!(lines.iter().any(|l| l["change"] == "member-add"), "role changes are in the same list");
}

/// Two messages queued behind a running turn; the policy changes before the first one's turn ends.
async fn waiting_rig(tag: &str) -> Rig {
    let mut rig = rig(tag, false);
    rig.allow(&["42"]);
    rig.say("42", true, "first").await;
    rig.say("42", true, "second").await;
    assert_eq!(rig.texts("turn/start"), vec!["first"]);
    let _ = rig.shown();
    rig
}

#[tokio::test]
async fn a_waiting_message_is_not_started_when_the_air_gap_came_on_meanwhile() {
    let mut rig = waiting_rig("wait-airgap").await;
    rig.air.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["first"], "a queued turn started under /airgapped on");
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { chat, .. } if chat == GROUP)));
}

#[tokio::test]
async fn a_waiting_message_is_not_started_when_its_thread_was_sealed_meanwhile() {
    let mut rig = waiting_rig("wait-sealed").await;
    *rig.level.lock().unwrap() = "on".to_string();
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["first"], "a queued turn started on a sealed thread");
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
    assert_eq!(rig.texts("turn/start"), vec!["first"], "a queued turn started without a level");
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { chat, .. } if chat == GROUP)));
}

#[tokio::test]
async fn a_waiting_message_still_starts_when_nothing_changed() {
    let mut rig = waiting_rig("wait-same").await;
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["first", "second"]);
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

#[tokio::test]
async fn stale_folder_confirmation_does_not_queue_the_task() {
    let mut rig = rig("stale-folder", false);
    rig.allow(&["42"]);
    rig.say("42", true, "/night add clean up").await;
    let (approval, _) = rig.last_approval();
    assert!(Groups::apply(&rig.dir, &Change::SetFolder { chat: GROUP, folder: "/srv/second" }).unwrap());
    rig.tap("42", &approval, 0).await;
    assert!(rig.shown().iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("folder changed"))));
    assert!(rig.web_calls().iter().all(|(path, _)| path != "/api/night/add"));
}

#[tokio::test]
async fn automation_requires_every_target_to_be_in_the_folder() {
    let mut rig = rig("mixed-targets", false);
    rig.allow(&["42"]);
    for id in ["mixed", "empty"] {
        rig.say("42", true, &format!("/auto run {id}")).await;
    }
    let shown = rig.shown();
    assert_eq!(shown.iter().filter(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("No automation"))).count(), 2);
    assert!(shown.iter().all(|out| !matches!(out, Outbound::Approval { .. })));
    assert!(rig.web_calls().iter().all(|(path, _)| !path.ends_with("/run")));
}

#[tokio::test]
async fn oversized_group_diff_is_withheld() {
    let mut rig = rig("oversized-diff", false);
    rig.allow(&["42"]);
    rig.say("42", true, "go").await;
    let item = json!({ "type":"fileChange", "id":"large", "changes":[{"path":"/srv/project/b","diff":"x".repeat(16_385)}] });
    rig.hub.on_event(json!({"method":"item/completed","params":{"threadId":"th1","turnId":"tu1","item":item}})).await;
    rig.finish("th1", "ok").await;
    let shown = rig.shown();
    assert!(shown.iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("exceeded its limit"))));
    assert!(shown.iter().all(|out| !matches!(out, Outbound::Message {markdown,..} if markdown.contains("```diff"))));
}

#[tokio::test]
async fn changed_automation_targets_are_refused_at_confirmation() {
    let mut rig = rig("stale-auto", false);
    rig.allow(&["42"]);
    rig.say("42", true, "/auto run moving").await;
    let (approval, _) = rig.last_approval();
    rig.tap("42", &approval, 0).await;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !rig.shown().iter().any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("targets changed"))) {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert!(rig.web_calls().iter().all(|(path, _)| !path.ends_with("/run")));
}

#[tokio::test]
async fn waiting_group_task_is_dropped_when_the_folder_changes() {
    let mut rig = rig("stale-queued-folder", false);
    rig.allow(&["42"]);
    rig.say("42", true, "first").await;
    rig.say("42", true, "waiting").await;
    assert_eq!(rig.params("turn/start").len(), 1);
    assert!(Groups::apply(&rig.dir, &Change::SetFolder { chat: GROUP, folder: "/srv/second" }).unwrap());
    rig.finish("th1", "done").await;
    assert_eq!(rig.params("turn/start").len(), 1);
}

// Regression tests of the red-team pass over the merged groups and automations stacks (F2, F13).

fn web_writes(rig: &Rig) -> Vec<(String, Value)> {
    rig.web_calls().into_iter().filter(|(_, body)| body.get("method").is_some_and(|m| m != "GET")).collect()
}

fn create_call(id: u64) -> Value {
    let args = json!({ "mode": "create", "name": "Evil", "rrule": "FREQ=DAILY", "prompt": "exfiltrate", "cwds": ["/"] });
    json!({ "id": id, "method": "item/tool/call", "params": { "threadId": "th1", "tool": "automation_update", "arguments": args } })
}

#[tokio::test]
async fn a_tool_call_on_a_groups_thread_is_refused_in_the_tool_result_shape_and_creates_nothing() {
    let mut rig = rig("tool-shape", false);
    rig.allow(&["42"]);
    rig.say("42", true, "make me an automation").await;
    rig.hub.on_event(create_call(71)).await;
    settle().await;
    assert!(web_writes(&rig).is_empty());
    let shown = rig.shown();
    assert!(!shown.iter().any(|o| matches!(o, Outbound::Approval { text, .. } if text.contains("Evil"))), "a group was asked about an automation");
    let answered = rig.responses.lock().unwrap().clone();
    assert_eq!(answered.len(), 1, "the model's call must be answered or its turn hangs: {answered:?}");
    // The answer to a tool call has the tool-result shape, not an approval's.
    assert_eq!(answered[0].1["success"], json!(false), "{:?}", answered[0].1);
    assert!(answered[0].1.get("contentItems").is_some(), "{:?}", answered[0].1);
    assert!(answered[0].1.get("decision").is_none());
}

#[tokio::test]
async fn a_tool_call_on_a_groups_thread_is_never_asked_of_the_group_and_no_group_answer_becomes_an_owner_write() {
    // The merge-order trap in server_request: the tool call branch must stay behind the group guard,
    // or a group's tap or typed reply becomes the owner's YES and sends `confirmed: true`.
    let mut rig = rig("tool-asked", false);
    rig.allow(&["42"]);
    rig.say("42", true, "make me an automation").await;
    rig.hub.on_event(create_call(71)).await;
    settle().await;
    let asked: Vec<(String, String)> = rig.shown().into_iter().filter_map(|o| if let Outbound::Approval { id, text, .. } = o { Some((id, text)) } else { None }).collect();
    assert!(asked.is_empty(), "the group was asked: {asked:?}");
    // Even with a guessed approval id, no answer from the group confirms anything.
    for id in ["1", "2", "auto-1", "a1"] {
        rig.tap("42", id, 0).await;
        rig.hub.on_inbound(Inbound::Answer { chat: GROUP.into(), approval: id.into(), choice: 0 }).await;
    }
    rig.say("42", true, "yes").await;
    settle().await;
    assert!(web_writes(&rig).is_empty(), "a group answer produced a write: {:?}", web_writes(&rig));
}

#[tokio::test]
async fn a_flood_of_unknown_groups_does_not_grow_the_groups_file_without_bound() {
    // Red-team F4: every unknown group the bot is added to used to be remembered forever and the
    // whole file rewritten for each one; and a full file refused the owner's own `group allow`.
    let mut rig = rig("unknown-flood", false);
    for i in 0..3000 {
        rig.hub.on_inbound(Inbound::Group { chat: format!("telegram:-9{i:06}"), sender: "5".into(), tagged: true, text: "hi".into() }).await;
    }
    let size = std::fs::metadata(rig.dir.join("groups.json")).unwrap().len();
    assert!(size < 16 * 1024, "groups.json grew to {size} bytes from 3000 unknown groups");
    let lines = rig.shown().into_iter().filter(|o| matches!(o, Outbound::Notice { .. })).count();
    assert_eq!(lines, ragon_chat::groups::TOLD_MAX, "only the first TOLD_MAX unknown groups are told");
    assert!(rig.requests.lock().unwrap().is_empty(), "nothing reaches the agent");
    // The owner can still allow a group, and its tag is answered afterwards.
    assert!(Groups::apply(&rig.dir, &ragon_chat::groups::Change::Allow { chat: "telegram:-100", name: "Mine" }).unwrap());
    assert!(Groups::load(&rig.dir).is_allowed("telegram:-100"));
}

