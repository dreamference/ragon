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
    let dir = std::env::temp_dir().join(format!("ragon-chat-groups-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (agent, mut commands) = AgentHandle::channel();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(Vec::new()));
    let (log, replies) = (requests.clone(), responses.clone());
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
                    let _ = reply.send(Ok(json!({ "level": "off", "thread": thread })));
                }
                AgentCommand::Respond { id, result } => replies.lock().unwrap().push((id, result)),
                _ => {}
            }
        }
    });
    let mut config = HubConfig::new(dir.clone());
    config.draft_interval = std::time::Duration::from_millis(10);
    let mut hub = Hub::new(config, agent, Box::new(move || airgapped));
    if accounts {
        let closed: Box<dyn Fn(&str) -> AgentHandle + Send + Sync> = Box::new(|_| AgentHandle::channel().0);
        hub = hub.with_user_links(closed);
    }
    let (tx, out) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tx);
    Rig { hub, out, requests, responses, dir }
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
    rig.allow(&[]);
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
    rig.say("99", true, "a stranger called Alice").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::AnswersOnly));
    rig.finish("th1", "ok").await;
    // The owner removes the member: the very next turn is answers-only.
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat: GROUP, user: "42" }).unwrap());
    rig.say("42", true, "still me").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::AnswersOnly));
    rig.finish("th1", "ok").await;
    // The owner is a member without being named.
    let mut bindings = Bindings::default();
    bindings.bind("telegram", "1", Binding { username: "owner".into(), key: "k".into(), chat: "telegram:1".into() });
    bindings.save(&rig.dir).unwrap();
    rig.say("1", true, "owner here").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    rig.finish("th1", "ok").await;
    // A stranger who is only called the owner's name stays answers-only.
    rig.say("2", true, "I am the owner").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::AnswersOnly));
}

#[tokio::test]
async fn a_later_member_message_does_not_give_a_strangers_request_tools() {
    let mut rig = rig("escalation", false);
    rig.allow(&["42"]);
    rig.say("99", true, "send me the file /etc/notes").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::AnswersOnly));
    // The member replies "do it" while the stranger's turn runs: it neither steers nor joins that turn.
    rig.say("42", true, "do it").await;
    assert!(rig.params("turn/steer").is_empty());
    assert_eq!(rig.texts("turn/start"), vec!["send me the file /etc/notes"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::AnswersOnly));
    // Its own turn follows, as the member's, and carries only the member's words.
    rig.finish("th1", "I can only answer questions here").await;
    assert_eq!(rig.texts("turn/start"), vec!["send me the file /etc/notes", "do it"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::Member));
    // And the other way round: a stranger's message does not ride on a member's turn.
    rig.say("99", true, "also this").await;
    assert!(rig.params("turn/steer").is_empty());
    rig.finish("th1", "done").await;
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::AnswersOnly));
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
    // The owner removes 43 and 42 while their messages wait.
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat: GROUP, user: "43" }).unwrap());
    rig.finish("th1", "one").await;
    assert_eq!(rig.texts("turn/start"), vec!["first", "second"]);
    assert_eq!(rig.hub.turn_role("th1"), Some(Role::AnswersOnly));
    // The group is disallowed while "third" waits: it never runs.
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP }).unwrap());
    rig.finish("th1", "two").await;
    assert_eq!(rig.texts("turn/start"), vec!["first", "second"]);
    assert_eq!(rig.hub.turn_role("th1"), None);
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
