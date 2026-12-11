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

struct Rig {
    air: Arc<std::sync::atomic::AtomicBool>,
    level: Arc<Mutex<String>>,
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
                AgentCommand::Web { path, reply, .. } => {
                    let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default();
                    let answer = level_for_agent.lock().unwrap().clone();
                    let _ = if answer == "none" { reply.send(Err("no answer".to_string())) } else { reply.send(Ok(json!({ "level": answer, "thread": thread }))) };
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
    let air_for_hub = air.clone();
    let mut hub = Hub::new(config, agent, Box::new(move || air_for_hub.load(std::sync::atomic::Ordering::SeqCst)));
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
    Rig { air, level, hub, out, requests, responses, dir }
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
async fn the_one_to_one_chat_is_unchanged_with_groups_allowed() {
    // 0.9.10: a bound owner's chat starts a thread with the chat prompt and turns with exactly the
    // text. Allowed groups, even on the same messenger, change nothing there.
    let mut rig = rig("dm", false);
    rig.allow(&["42"]);
    rig.hub.on_inbound(Inbound::Text { chat: "telegram:7".into(), text: "What is the weather?".into() }).await;
    assert_eq!(rig.params("thread/start"), vec![json!({ "prompt": "chat" })]);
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
    // A member's turn does look (the guard is the stranger's alone).
    rig.say("7", true, "make me a report file").await;
    rig.finish("th1", "Done, see report.md").await;
    settle().await;
    assert!(asked(&rig.requests));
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
