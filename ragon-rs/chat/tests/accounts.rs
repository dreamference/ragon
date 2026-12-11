//! The hub on a node with accounts: each bound chat reaches `ragon web` on its own link, the hub's
//! own (owner) link acts only for chats bound to the account that owns the home, a revoked session
//! is forgotten, and a chat whose account `ragon web` refuses is told once a day (AUTH §14.1).

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::Path;
use axum::routing::delete;
use axum::routing::get;
use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::{AgentHandle, LinkEvent};
use ragon_chat::agent::CONNECTED;
use ragon_chat::agent::FORBIDDEN_ERROR;
use ragon_chat::agent::FORBIDDEN_EVENT;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::OTHER_ACCOUNT;
use ragon_chat::hub::Outbound;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

/// What one stand-in link saw, and whether the hub dropped it (its command channel closed).
#[derive(Clone, Default)]
struct Link {
    emit: Option<Arc<dyn Fn(Value) + Send + Sync>>,
    requests: Arc<Mutex<Vec<String>>>,
    closed: Arc<Mutex<bool>>,
    /// Tool-call answers the hub gave on this link: `(call id, result)`.
    responses: Arc<Mutex<Vec<(Value, Value)>>>,
}

type Reply = Arc<dyn Fn(&str) -> Result<Value, String> + Send + Sync>;

fn serve_link(link: &Link, reply: Reply) -> AgentHandle {
    let (handle, mut commands) = AgentHandle::channel();
    let link = link.clone();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, reply: to, .. } => {
                    link.requests.lock().unwrap().push(method.clone());
                    let _ = to.send(reply(&method));
                }
                AgentCommand::Respond { id, result } => link.responses.lock().unwrap().push((id, result)),
                AgentCommand::WebRequest { reply: to, .. } => {
                    link.requests.lock().unwrap().push("web_request".to_string());
                    let _ = to.send(Ok(json!({})));
                }
                AgentCommand::Web { path, reply: to, .. } => {
                    link.requests.lock().unwrap().push(format!("web {path}"));
                    let answer = if path.starts_with("/api/night/reports") {
                        if path.ends_with("after=") { json!({ "reports": [], "latest": "r0.md" }) } else if path.ends_with("after=r1.md") { json!({ "reports": [], "latest": "r1.md" }) } else { json!({ "reports": [{ "name": "r1.md", "text": "all done" }], "latest": "r1.md" }) }
                    } else if path.starts_with("/api/automations/reports") {
                        if path.ends_with("after=0") {
                            json!({ "reports": [], "latest": 100 })
                        } else if path.ends_with("after=100") {
                            json!({ "reports": [{ "run_id": "run-1", "stamp_ms": 200, "text": "**Daily** (app)\nDone\nragon://automations/run-1" }], "latest": 200 })
                        } else {
                            json!({ "reports": [], "latest": 200 })
                        }
                    } else {
                        json!({})
                    };
                    let _ = to.send(Ok(answer));
                }
                _ => {}
            }
        }
        *link.closed.lock().unwrap() = true;
    });
    handle
}

fn ok_script() -> Reply {
    let threads = Arc::new(Mutex::new(0u32));
    Arc::new(move |method| match method {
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
    dir: std::path::PathBuf,
    owner_link: Link,
    links: Arc<Mutex<Vec<(String, Link)>>>,
    inbound: mpsc::UnboundedSender<Inbound>,
    events: mpsc::UnboundedSender<LinkEvent>,
    matrix: mpsc::UnboundedReceiver<Outbound>,
    telegram: mpsc::UnboundedReceiver<Outbound>,
    discord: mpsc::UnboundedReceiver<Outbound>,
}

impl Rig {
    fn link(&self, key: &str) -> Option<Link> {
        self.links.lock().unwrap().iter().find(|(k, _)| k == key).map(|(_, l)| l.clone())
    }
}

/// A hub in `<tmp>/.ragon/chat` with the given bindings `(identity key, username, link key, chat)`.
/// `owner` is the home's account; `replies` answers the requests of every per-binding link.
fn rig(tag: &str, owner: Option<&str>, bound: &[(&str, &str, &str, &str)], replies: Reply, tweak: impl FnOnce(&mut HubConfig)) -> Rig {
    let home = std::env::temp_dir().join(format!("ragon-chat-acc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let dir = home.join(".ragon").join("chat");
    std::fs::create_dir_all(&dir).unwrap();
    let mut bindings = Bindings::default();
    for (identity, username, key, chat) in bound {
        let (kind, id) = identity.split_once(':').unwrap();
        bindings.bind(kind, id, Binding { username: (*username).into(), key: (*key).into(), chat: (*chat).into() });
    }
    bindings.save(&dir).unwrap();
    let owner_link = Link::default();
    let owner_handle = serve_link(&owner_link, ok_script());
    let links: Arc<Mutex<Vec<(String, Link)>>> = Arc::default();
    let factory_links = links.clone();
    let mut config = HubConfig::new(dir.clone());
    config.draft_interval = Duration::from_millis(10);
    tweak(&mut config);
    let owner = owner.map(str::to_string);
    let (events, events_rx) = mpsc::unbounded_channel();
    let per_link_events = events.clone();
    let hub = Hub::new(config, owner_handle, Box::new(|| false))
        .with_owner_account(Box::new(move || owner.clone()))
        .with_user_links(Box::new(move |key| {
            let mut link = Link::default();
            let handle = serve_link(&link, replies.clone());
            link.emit = Some(Arc::new(handle.event_sink(per_link_events.clone())));
            factory_links.lock().unwrap().push((key.to_string(), link.clone()));
            handle
        }));
    let mut hub = hub;
    let (mx_tx, matrix) = mpsc::unbounded_channel();
    let (tg_tx, telegram) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", mx_tx);
    hub.add_adapter("telegram", tg_tx);
    let (dc_tx, discord) = mpsc::unbounded_channel();
    hub.add_adapter("discord", dc_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run_events(inbound_rx, events_rx));
    Rig { dir, owner_link, links, inbound, events, matrix, telegram, discord }
}

fn text(chat: &str, text: &str) -> Inbound {
    Inbound::Text { chat: chat.to_string(), text: text.to_string() }
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn all(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Vec<Outbound> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

fn notices(outs: &[Outbound]) -> Vec<String> {
    outs.iter()
        .filter_map(|o| match o {
            Outbound::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

const BOUND: [(&str, &str, &str, &str); 2] = [("matrix:@ada:x", "ada", "key-ada", "matrix:!a:x"), ("matrix:@bob:x", "bob", "key-bob", "matrix:!b:x")];

/// The morning report goes only to chats bound to the account that owns the home, and to no chat
/// when that account is unknown.
#[tokio::test]
async fn the_owners_link_pushes_only_to_chats_bound_to_the_home_account() {
    for (tag, owner, expected) in [("rep-ada", Some("ada"), vec!["matrix:!a:x"]), ("rep-none", None, vec![])] {
        let mut rig = rig(tag, owner, &BOUND, ok_script(), |config| config.report_interval = Duration::from_millis(150));
        rig.inbound.send(text("matrix:!a:x", "hello")).unwrap();
        rig.inbound.send(text("matrix:!b:x", "hello")).unwrap();
        rig.inbound.send(text("matrix:!c:x", "hello")).unwrap();
        pause(600).await;
        let mut got = Vec::new();
        let mut auto_got = Vec::new();
        for out in all(&mut rig.matrix) {
            if let Outbound::Message { chat, markdown } = out {
                if markdown.contains("Night Shift's report") {
                    got.push(chat);
                } else if markdown.contains("ragon://automations/run-1") {
                    auto_got.push(chat);
                }
            }
        }
        assert_eq!(got, expected, "{tag}");
        assert_eq!(auto_got, expected, "automation reports {tag}");
        assert!(rig.link("key-ada").is_some() && rig.link("key-bob").is_some(), "each bound chat has its own link");
    }
}

/// A new connection resumes each running turn on its own chat's link, never on the owner's.
#[tokio::test]
async fn a_reconnect_resumes_a_chats_thread_on_its_own_link_and_not_the_owners() {
    let rig = rig("resume", Some("ada"), &BOUND, ok_script(), |_| {});
    rig.inbound.send(text("matrix:!b:x", "hello")).unwrap();
    pause(300).await;
    rig.events.send(json!({ "method": CONNECTED }).into()).unwrap();
    pause(300).await;
    assert!(!rig.owner_link.requests.lock().unwrap().iter().any(|m| m == "thread/resume" || m == "thread/turns/list"), "the owner's link stays out of another account's thread");
    let bob = rig.link("key-bob").unwrap();
    assert!(bob.requests.lock().unwrap().iter().any(|m| m == "thread/resume"));
}

/// A chat with no binding never rides on the owner's link.
#[tokio::test]
async fn an_unbound_chat_never_reaches_the_owners_link() {
    let mut rig = rig("unbound", Some("ada"), &BOUND, ok_script(), |_| {});
    rig.inbound.send(text("matrix:!c:x", "hello")).unwrap();
    pause(300).await;
    assert!(rig.owner_link.requests.lock().unwrap().is_empty());
    assert!(!notices(&all(&mut rig.matrix)).is_empty(), "it is told, not served");
}

/// `ragon web` refusing a binding's key (403) gets its chat one reply a day, however often it
/// writes, and the link is asked no more.
#[tokio::test]
async fn a_chat_whose_account_ragon_web_refuses_is_told_once_a_day() {
    let refuse: Reply = Arc::new(|_| Err(format!("ragon web is not reachable: {FORBIDDEN_ERROR}")));
    let mut rig = rig("forbidden", Some("ada"), &BOUND, refuse, |_| {});
    rig.inbound.send(text("matrix:!b:x", "hello")).unwrap();
    pause(300).await;
    rig.events.send(json!({ "method": FORBIDDEN_EVENT, "params": { "key": BOUND[1].2 } }).into()).unwrap();
    pause(200).await;
    let before = rig.link("key-bob").unwrap().requests.lock().unwrap().len();
    rig.inbound.send(text("matrix:!b:x", "hello again")).unwrap();
    rig.inbound.send(text("matrix:!b:x", "and again")).unwrap();
    pause(300).await;
    let told: Vec<String> = notices(&all(&mut rig.matrix)).into_iter().filter(|n| n.as_str() == OTHER_ACCOUNT).collect();
    assert_eq!(told.len(), 1, "{told:?}");
    let asked = rig.link("key-bob").unwrap().requests.lock().unwrap().len();
    assert_eq!(asked, before, "the refused link is not asked again");
    assert!(std::fs::read_to_string(rig.dir.join("pairing-hints.json")).unwrap().contains("other-account:matrix:!b:x"));
}

type Seen = Arc<Mutex<Vec<String>>>;

/// `/sessions revoke <n>` removes the binding and drops its link, so the open socket closes and the
/// chat is unbound from then on.
#[tokio::test]
async fn revoking_a_session_removes_the_binding_and_closes_its_link() {
    let seen: Seen = Seen::default();
    let (list_seen, revoke_seen) = (seen.clone(), seen.clone());
    let app = Router::new()
        .route(
            "/ragon/v1/bindings",
            get(move || {
                let list_seen = list_seen.clone();
                async move {
                    list_seen.lock().unwrap().push("list".into());
                    Json(json!({ "bindings": [{ "id": "b1", "chat_kind": "telegram", "chat_identity": "7" }] }))
                }
            }),
        )
        .route(
            "/ragon/v1/bindings/{id}",
            delete(move |Path(id): Path<String>| {
                let revoke_seen = revoke_seen.clone();
                async move {
                    revoke_seen.lock().unwrap().push(format!("revoke {id}"));
                    Json(json!({}))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut rig = rig("revoke", Some("ada"), &[("telegram:7", "ada", "key-ada", "telegram:7")], ok_script(), |_| {});
    ragon_chat::bindings::write_primary(&rig.dir, &gate, "node-one", None).unwrap();
    rig.inbound.send(text("telegram:7", "hello")).unwrap();
    pause(300).await;
    let link = rig.link("key-ada").expect("the chat's own link was started");
    assert!(!*link.closed.lock().unwrap());
    rig.inbound.send(text("telegram:7", "/sessions revoke 1")).unwrap();
    pause(500).await;
    assert_eq!(*seen.lock().unwrap(), vec!["list".to_string(), "revoke b1".to_string()]);
    assert!(Bindings::load(&rig.dir).is_empty(), "the entry left bindings.json");
    assert!(*link.closed.lock().unwrap(), "the link's channel closed, so its socket closes");
    let before = rig.links.lock().unwrap().len();
    rig.inbound.send(text("telegram:7", "hello again")).unwrap();
    pause(300).await;
    assert_eq!(rig.links.lock().unwrap().len(), before, "no link is started for the unbound chat");
    assert!(notices(&all(&mut rig.telegram)).iter().any(|n| n.contains("Revoked")));
}

/// A tool question is bound to the link that asked it: when the same chat is paired again to
/// another account between the question and the YES, nothing is written on either link, and the
/// model's call is answered "not changed" on the link that made it (AX5 fourth review, #359).
#[tokio::test]
async fn a_repairing_between_the_tool_question_and_the_yes_writes_nothing_on_either_account() {
    let base = ok_script();
    let script: Reply = Arc::new(move |method| if method == "configRequirements/read" { Ok(json!({ "requirements": null })) } else { base(method) });
    let mut rig = rig("repair-tool", Some("account-one"), &[("telegram:7", "account-one", "initial-key", "telegram:7")], script, |_| {});
    rig.inbound.send(text("telegram:7", "make me a check")).unwrap();
    pause(300).await;
    let call = json!({ "threadId": "th1", "turnId": "tu1", "tool": "automation_update", "arguments": { "mode": "delete", "id": "daily" } });
    let asked = rig.link("initial-key").expect("the asking link");
    asked.emit.as_ref().unwrap()(json!({ "id": 41, "method": "item/tool/call", "params": call }));
    pause(300).await;
    let approval = all(&mut rig.telegram)
        .into_iter()
        .find_map(|o| match o {
            Outbound::Approval { id, .. } => Some(id),
            _ => None,
        })
        .expect("the delete is asked first");
    // The chat is paired again, to the same account name with a new binding key.
    let mut bindings = Bindings::load(&rig.dir);
    bindings.bind("telegram", "7", Binding { username: "account-one".into(), key: "replacement-key".into(), chat: "telegram:7".into() });
    bindings.save(&rig.dir).unwrap();
    rig.inbound.send(Inbound::Answer { chat: "telegram:7".into(), approval, choice: 0 }).unwrap();
    pause(400).await;
    for (key, link) in rig.links.lock().unwrap().iter() {
        assert!(!link.requests.lock().unwrap().iter().any(|r| r == "web_request"), "link {key} got a write");
    }
    let answers = asked.responses.lock().unwrap().clone();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!((answers[0].0.clone(), answers[0].1["success"].clone()), (json!(41), json!(false)));
    if let Some(new) = rig.link("replacement-key") {
        assert!(new.responses.lock().unwrap().is_empty(), "the replacement link never answers the old call");
    }
}

/// A typed "yes" must not answer an automation write question on a Discord chat (its card
/// may have been withheld); the telegram chat still can (control, same call).
#[tokio::test]
async fn a_typed_yes_never_answers_an_automation_write_on_discord() {
    for (chat, discord) in [("telegram:7", false), ("discord:7", true)] {
        let base = ok_script();
        let script: Reply = Arc::new(move |method| if method == "configRequirements/read" { Ok(json!({ "requirements": null })) } else { base(method) });
        let identity = chat.to_string();
        let mut rig = rig(if discord { "typed-yes-dc" } else { "typed-yes-tg" }, Some("account-one"), &[(identity.as_str(), "account-one", "initial-key", chat)], script, |_| {});
        rig.inbound.send(text(chat, "make me a check")).unwrap();
        pause(300).await;
        let call = json!({ "threadId": "th1", "turnId": "tu1", "tool": "automation_update", "arguments": { "mode": "delete", "id": "daily" } });
        let asked = rig.link("initial-key").expect("the asking link");
        asked.emit.as_ref().unwrap()(json!({ "id": 41, "method": "item/tool/call", "params": call }));
        pause(300).await;
        let outs = if discord { all(&mut rig.discord) } else { all(&mut rig.telegram) };
        assert!(outs.iter().any(|o| matches!(o, Outbound::Approval { .. })), "asked on {chat}");
        rig.inbound.send(text(chat, "yes")).unwrap();
        pause(400).await;
        let wrote = rig.links.lock().unwrap().iter().any(|(_, link)| link.requests.lock().unwrap().iter().any(|r| r == "web_request"));
        assert_eq!(wrote, !discord, "typed yes on {chat}: wrote={wrote}");
    }
}

#[tokio::test]
async fn a_typed_yes_on_discord_never_falls_through_to_an_older_approval() {
    let base = ok_script();
    let script: Reply = Arc::new(move |method| if method == "configRequirements/read" { Ok(json!({ "requirements": null })) } else { base(method) });
    let chat = "discord:7";
    let mut rig = rig("fall-dc", Some("account-one"), &[(chat, "account-one", "initial-key", chat)], script, |_| {});
    rig.inbound.send(text(chat, "make me a check")).unwrap();
    pause(300).await;
    let asked = rig.link("initial-key").expect("the asking link");
    asked.emit.as_ref().unwrap()(json!({ "id": 40, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "turnId": "tu1", "itemId": "i1", "command": "rm -rf build" } }));
    pause(200).await;
    let call = json!({ "threadId": "th1", "turnId": "tu1", "tool": "automation_update", "arguments": { "mode": "delete", "id": "daily" } });
    asked.emit.as_ref().unwrap()(json!({ "id": 41, "method": "item/tool/call", "params": call }));
    pause(300).await;
    let _ = all(&mut rig.discord);
    for word in ["yes", "1", "no"] {
        rig.inbound.send(text(chat, word)).unwrap();
        pause(300).await;
    }
    let answers = asked.responses.lock().unwrap().clone();
    assert!(answers.is_empty(), "a typed answer resolved an approval on a Discord chat: {answers:?}");
    let wrote = rig.links.lock().unwrap().iter().any(|(_, link)| link.requests.lock().unwrap().iter().any(|r| r == "web_request"));
    assert!(!wrote, "an automation write went out");
}

#[tokio::test]
async fn a_typed_yes_on_discord_never_answers_a_plain_command_approval() {
    let base = ok_script();
    let script: Reply = Arc::new(move |method| if method == "configRequirements/read" { Ok(json!({ "requirements": null })) } else { base(method) });
    let chat = "discord:7";
    let mut rig = rig("cmd-dc", Some("account-one"), &[(chat, "account-one", "initial-key", chat)], script, |_| {});
    rig.inbound.send(text(chat, "make me a check")).unwrap();
    pause(300).await;
    let asked = rig.link("initial-key").expect("the asking link");
    asked.emit.as_ref().unwrap()(json!({ "id": 40, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "turnId": "tu1", "itemId": "i1", "command": "rm -rf build" } }));
    pause(300).await;
    rig.inbound.send(text(chat, "yes")).unwrap();
    pause(300).await;
    assert!(asked.responses.lock().unwrap().is_empty(), "typed yes answered a Discord approval");
}

#[tokio::test]
async fn a_free_text_question_is_answered_on_telegram_and_declined_closed_on_discord() {
    for (chat, discord) in [("telegram:7", false), ("discord:7", true)] {
        let base = ok_script();
        let script: Reply = Arc::new(move |method| if method == "configRequirements/read" { Ok(json!({ "requirements": null })) } else { base(method) });
        let identity = chat.to_string();
        let mut rig = rig(if discord { "free-dc" } else { "free-tg" }, Some("account-one"), &[(identity.as_str(), "account-one", "initial-key", chat)], script, |_| {});
        rig.inbound.send(text(chat, "make me a check")).unwrap();
        pause(300).await;
        let asked = rig.link("initial-key").expect("the asking link");
        asked.emit.as_ref().unwrap()(json!({ "id": 42, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "turnId": "tu1", "questions": [{ "id": "q2", "header": "", "question": "Name?", "options": null }] } }));
        pause(300).await;
        let outs = if discord { all(&mut rig.discord) } else { all(&mut rig.telegram) };
        let carded = outs.iter().any(|o| matches!(o, Outbound::Approval { .. }));
        let noticed = outs.iter().any(|o| matches!(o, Outbound::Notice { text, .. } if text.contains("at a computer")));
        assert_eq!(carded, !discord, "an approval card on {chat}");
        assert_eq!(noticed, discord, "the notice on {chat}");
        if discord {
            let answers = asked.responses.lock().unwrap().clone();
            assert_eq!(answers, vec![(json!(42), json!({ "answers": {} }))], "closed answer at once");
        }
        rig.inbound.send(text(chat, "Ragon notes")).unwrap();
        pause(400).await;
        let answers = asked.responses.lock().unwrap().clone();
        let n = answers.iter().filter(|(id, _)| id == &json!(42)).count();
        assert_eq!(n, 1, "exactly one response to the question on {chat}: {answers:?}");
        if !discord {
            assert_ne!(answers[0].1, json!({ "answers": {} }), "telegram: the typed text is the answer");
        }
    }
}
