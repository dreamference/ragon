//! The hub on a node with accounts: each bound chat reaches `ragon web` on its own link, the hub's
//! own (owner) link acts only for chats bound to the account that owns the home, a revoked session
//! is forgotten, and a chat whose account `ragon web` refuses is told once a day (AUTH §14.1).

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::Path;
use axum::routing::delete;
use axum::routing::get;
use axum::routing::post;
use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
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
use tokio::sync::{Notify, mpsc, oneshot};

/// What one stand-in link saw, and whether the hub dropped it (its command channel closed).
#[derive(Clone, Default)]
struct Link {
    requests: Arc<Mutex<Vec<String>>>,
    closed: Arc<Mutex<bool>>,
    next_batch: Arc<AtomicBool>,
    refuse_airgap: Arc<AtomicBool>,
    pause_web: Arc<Mutex<Option<(&'static str, Arc<Pause>)>>>,
    /// The hub's answers to the server's requests on this link: `(request id, result)`.
    responses: Arc<Mutex<Vec<(Value, Value)>>>,
    /// Where set, `ragon web` has not yet said that it took those answers.
    unconfirmed: Arc<Mutex<Option<Vec<oneshot::Sender<bool>>>>>,
}

#[derive(Default)]
struct Pause {
    entered: Notify,
    release: Notify,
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
                AgentCommand::Web { path, reply: to, .. } => {
                    link.requests.lock().unwrap().push(format!("web {path}"));
                    if path.starts_with("/api/airgapped?") && link.refuse_airgap.load(Ordering::SeqCst) {
                        let _ = to.send(Err("ragon web refused the bridge: HTTP error: 401 Unauthorized".into()));
                        continue;
                    }
                    let paused = {
                        let mut pending = link.pause_web.lock().unwrap();
                        if pending.as_ref().is_some_and(|(endpoint, _)| *endpoint == path) {
                            pending.take().map(|(_, paused)| paused)
                        } else {
                            None
                        }
                    };
                    if let Some(paused) = paused {
                        paused.entered.notify_one();
                        paused.release.notified().await;
                    }
                    let next = link.next_batch.load(Ordering::SeqCst);
                    let answer = if path.starts_with("/api/night/reports") {
                        if path.ends_with("after=") {
                            json!({ "reports": [], "latest": "r0.md" })
                        } else if path.ends_with("after=r0.md") {
                            json!({ "reports": [{ "name": "r1.md", "text": "all done" }], "latest": "r1.md" })
                        } else if path.ends_with("after=r1.md") && next {
                            json!({ "reports": [{ "name": "r2.md", "text": "finished while stopped" }], "latest": "r2.md" })
                        } else if path.ends_with("after=r2.md") {
                            json!({ "reports": [], "latest": "r2.md" })
                        } else {
                            json!({ "reports": [], "latest": "r1.md" })
                        }
                    } else if path.starts_with("/api/automations/reports") {
                        if path.ends_with("after=0") {
                            json!({ "reports": [], "latest": 100 })
                        } else if path.ends_with("after=100") {
                            json!({ "reports": [{ "run_id": "run-1", "stamp_ms": 200, "text": "**Daily** (app)\nDone\nragon://automations/run-1" }], "latest": 200 })
                        } else if path.ends_with("after=200") && next {
                            json!({ "reports": [{ "run_id": "run-2", "stamp_ms": 300, "text": "**Daily** (app)\nStopped\nragon://automations/run-2" }], "latest": 300 })
                        } else if path.ends_with("after=300") {
                            json!({ "reports": [], "latest": 300 })
                        } else {
                            json!({ "reports": [], "latest": 200 })
                        }
                    } else if path.starts_with("/api/sync/notices") {
                        if path.ends_with("after=1") && next {
                            json!({ "notices": [{ "seq": 2, "text": "Laptop finished" }], "latest": 2 })
                        } else if path.ends_with("after=2") {
                            json!({ "notices": [], "latest": 2 })
                        } else {
                            json!({ "notices": [], "latest": 1 })
                        }
                    } else if path.starts_with("/api/repos/notices") {
                        if path.ends_with("after=1") && next {
                            json!({
                                "seq": 2,
                                "notices": [{
                                    "seq": 2,
                                    "chat_key": "telegram:7",
                                    "repo": "acme/demo",
                                    "app_thread": null,
                                    "kind": "turn_stopped",
                                }],
                            })
                        } else if path.ends_with("after=2") {
                            json!({ "seq": 2, "notices": [] })
                        } else {
                            json!({ "seq": 1, "notices": [] })
                        }
                    } else {
                        json!({})
                    };
                    let _ = to.send(Ok(answer));
                }
                AgentCommand::Respond { id, result, sent } => {
                    link.responses.lock().unwrap().push((id, result));
                    match (sent, link.unconfirmed.lock().unwrap().as_mut()) {
                        (Some(sent), Some(held)) => held.push(sent),
                        (Some(sent), None) => { let _ = sent.send(true); }
                        (None, _) => {}
                    }
                }
                AgentCommand::WebRequest { method, path, reply: to, .. } => {
                    link.requests.lock().unwrap().push(format!("{method} {path}"));
                    let _ = to.send(Ok(json!({})));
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

/// What the stand-in primary says of a binding key: gone from the accounts, or nothing at all.
#[derive(Default)]
struct Primary {
    revoked: Mutex<Vec<String>>,
    down: std::sync::atomic::AtomicBool,
    asked: std::sync::atomic::AtomicU32,
    pause_validation: Mutex<Option<Arc<Pause>>>,
}

/// Waits until `done` holds: a question to the primary has no fixed time.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        pause(50).await;
    }
    panic!("{what} did not happen within 10 s");
}

/// A stand-in primary, named in the hub's `primary.json`: a key it does not list as revoked stands.
fn serve_primary(dir: &std::path::Path) -> Arc<Primary> {
    let primary = Arc::new(Primary::default());
    let said = primary.clone();
    let bindings = get(move |headers: axum::http::HeaderMap| {
        let said = said.clone();
        async move {
            said.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let paused = said.pause_validation.lock().unwrap().take();
            if let Some(paused) = paused {
                paused.entered.notify_one();
                paused.release.notified().await;
            }
            let key = headers["authorization"].to_str().unwrap().trim_start_matches("Bearer ").to_string();
            if said.down.load(std::sync::atomic::Ordering::SeqCst) {
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            } else if said.revoked.lock().unwrap().contains(&key) {
                axum::http::StatusCode::UNAUTHORIZED
            } else {
                axum::http::StatusCode::OK
            }
        }
    });
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    ragon_chat::bindings::write_primary(dir, &format!("http://{}", listener.local_addr().unwrap()), "node-one", None).unwrap();
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    // One code is fresh: it gets a new key. Every other one was spent or never made.
    let redeem = post(|Json(body): Json<Value>| async move {
        if body["code"] == "ABC234" {
            (axum::http::StatusCode::OK, Json(json!({ "id": "b2", "username": "ada", "key": "key-ada-new" })))
        } else {
            (axum::http::StatusCode::BAD_REQUEST, Json(json!({ "error": { "code": "invalid_code" } })))
        }
    });
    let app = Router::new().route("/ragon/v1/bindings", bindings).route("/ragon/v1/bindings/redeem", redeem);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    primary
}

struct Rig {
    primary: Arc<Primary>,
    dir: std::path::PathBuf,
    owner_link: Link,
    links: Arc<Mutex<Vec<(String, Link)>>>,
    inbound: mpsc::UnboundedSender<Inbound>,
    events: mpsc::UnboundedSender<Value>,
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
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::write(home.join(".config/dreamference/service-key"), "sk-ragon-service\n").unwrap();
    let primary = serve_primary(&dir);
    let owner_link = Link::default();
    let owner_handle = serve_link(&owner_link, ok_script());
    let links: Arc<Mutex<Vec<(String, Link)>>> = Arc::default();
    let factory_links = links.clone();
    let mut config = HubConfig::new(dir.clone());
    config.draft_interval = Duration::from_millis(10);
    tweak(&mut config);
    let owner = owner.map(str::to_string);
    let hub = Hub::new(config, owner_handle, Box::new(|| false))
        .with_owner_account(Box::new(move || owner.clone()))
        .with_user_links(Box::new(move |key| {
            let link = Link::default();
            factory_links.lock().unwrap().push((key.to_string(), link.clone()));
            serve_link(&link, replies.clone())
        }));
    let mut hub = hub;
    let (mx_tx, matrix) = mpsc::unbounded_channel();
    let (tg_tx, telegram) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", mx_tx);
    hub.add_adapter("telegram", tg_tx);
    let (dc_tx, discord) = mpsc::unbounded_channel();
    hub.add_adapter("discord", dc_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    Rig { primary, dir, owner_link, links, inbound, events, matrix, telegram, discord }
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
        for (file, last) in [("night-report-seen", "r1.md"), ("automation-report-seen", "200")] {
            let file = rig.dir.join(file);
            until("the look at the reports", || std::fs::read_to_string(&file).is_ok_and(|seen| seen.trim() == last)).await;
        }
        let mut got = Vec::new();
        let mut auto_got = Vec::new();
        for out in all(&mut rig.matrix) {
            if let Outbound::Message { chat, markdown } | Outbound::Report { chat, markdown, .. } = out {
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

/// The night report the stand-in Matrix got since the last look, as its chats.
fn night_reports(rig: &mut Rig) -> Vec<String> {
    all(&mut rig.matrix)
        .into_iter()
        .filter_map(|out| if let Outbound::Message { chat, markdown } = out { markdown.contains("Night Shift's report").then_some(chat) } else { None })
        .collect()
}

/// #3645: a chat unpaired on the Account page is still in `bindings.json`, and gets none of the
/// owner's reports and no desk work any more.
#[tokio::test]
async fn a_chat_unpaired_on_the_account_page_gets_no_report_and_no_desk_work() {
    let mut rig = rig("rep-unpaired", Some("ada"), &BOUND, ok_script(), |config| {
        config.report_interval = Duration::from_millis(150);
        config.settings.desk_work = true;
    });
    rig.primary.revoked.lock().unwrap().push("key-ada".into());
    rig.inbound.send(text("matrix:!a:x", "hello")).unwrap();
    let seen = rig.dir.join("night-report-seen");
    until("the look at the report", || std::fs::read_to_string(&seen).is_ok_and(|seen| seen.trim() == "r1.md")).await;
    assert_eq!(night_reports(&mut rig), Vec::<String>::new());
    rig.inbound.send(text("matrix:!a:x", "/desk make a page")).unwrap();
    pause(300).await;
    assert_eq!(notices(&all(&mut rig.matrix)), ["Desk work from the phone is for the owner of this machine's account."]);
}

/// A report that comes while the primary does not answer is kept for a later look, not passed over.
#[tokio::test]
async fn a_report_waits_while_the_primary_does_not_answer() {
    let mut rig = rig("rep-waits", Some("ada"), &BOUND, ok_script(), |config| config.report_interval = Duration::from_millis(150));
    rig.primary.down.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.inbound.send(text("matrix:!a:x", "hello")).unwrap();
    let primary = rig.primary.clone();
    until("the question to the primary", || primary.asked.load(std::sync::atomic::Ordering::SeqCst) > 0).await;
    pause(300).await;
    assert_eq!(night_reports(&mut rig), Vec::<String>::new());
    assert_eq!(std::fs::read_to_string(rig.dir.join("night-report-seen")).unwrap().trim(), "r0.md", "the report is not noted as sent");
}

/// A new connection resumes each running turn on its own chat's link, never on the owner's.
#[tokio::test]
async fn a_reconnect_resumes_a_chats_thread_on_its_own_link_and_not_the_owners() {
    let rig = rig("resume", Some("ada"), &BOUND, ok_script(), |_| {});
    rig.inbound.send(text("matrix:!b:x", "hello")).unwrap();
    pause(300).await;
    rig.events.send(json!({ "method": CONNECTED })).unwrap();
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
    rig.events.send(json!({ "method": FORBIDDEN_EVENT, "params": { "key": "key-bob" } })).unwrap();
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
    // Another gate is another setup: the chats of the first one go, so they are paired again here.
    let paired = std::fs::read(rig.dir.join("bindings.json")).unwrap();
    ragon_chat::bindings::write_primary(&rig.dir, &gate, "node-one", None).unwrap();
    std::fs::write(rig.dir.join("bindings.json"), paired).unwrap();
    rig.inbound.send(text("telegram:7", "hello")).unwrap();
    pause(300).await;
    let link = rig.link("key-ada").expect("the chat's own link was started");
    assert!(!*link.closed.lock().unwrap());
    rig.inbound.send(text("telegram:7", "/sessions revoke 1")).unwrap();
    until("the revocation", || Bindings::load(&rig.dir).is_empty() && *link.closed.lock().unwrap()).await;
    assert_eq!(*seen.lock().unwrap(), vec!["list".to_string(), "revoke b1".to_string()]);
    assert!(Bindings::load(&rig.dir).is_empty(), "the entry left bindings.json");
    assert!(*link.closed.lock().unwrap(), "the link's channel closed, so its socket closes");
    let before = rig.links.lock().unwrap().len();
    rig.inbound.send(text("telegram:7", "hello again")).unwrap();
    pause(300).await;
    assert_eq!(rig.links.lock().unwrap().len(), before, "no link is started for the unbound chat");
    assert!(notices(&all(&mut rig.telegram)).iter().any(|n| n.contains("Revoked")));
}

/// A desk task from the phone is the home owner's: another account's chat, an unbound chat and a
/// node whose owner is unknown start nothing on any link; the owner's chat reaches `ragon web`.
#[tokio::test]
async fn a_desk_task_is_started_only_from_the_owners_chat() {
    let mut rig = rig("desk", Some("ada"), &BOUND, ok_script(), |config| config.settings.desk_work = true);
    for chat in ["matrix:!b:x", "matrix:!c:x"] {
        rig.inbound.send(text(chat, "/desk summarise notes.docx")).unwrap();
    }
    pause(400).await;
    let refused = notices(&all(&mut rig.matrix));
    assert_eq!(refused.iter().filter(|n| n.contains("for the owner of this machine's account")).count(), 2, "{refused:?}");
    let started = |link: &Link| link.requests.lock().unwrap().iter().any(|m| m == "thread/start");
    assert!(!started(&rig.owner_link), "the owner's link stays out of it");
    assert!(rig.link("key-bob").is_none_or(|link| !started(&link)), "so does the other account's own");
    rig.inbound.send(text("matrix:!a:x", "/desk summarise notes.docx")).unwrap();
    pause(400).await;
    assert!(started(&rig.link("key-ada").expect("the owner's chat has its link")));
    // The owner is unknown: no chat is the owner's.
    let mut unknown = rig_unknown();
    unknown.inbound.send(text("matrix:!a:x", "/desk summarise notes.docx")).unwrap();
    pause(400).await;
    assert!(notices(&all(&mut unknown.matrix)).iter().any(|n| n.contains("for the owner of this machine's account")));
    assert!(!started(&unknown.owner_link) && unknown.link("key-ada").is_none_or(|link| !started(&link)));
}

/// `/pair` that reaches the hub: a chat whose pairing stands, or whose primary says nothing, is still
/// paired; one unpaired on the Account page is told how to pair again (#3860).
#[tokio::test]
async fn pair_in_a_revoked_chat_drops_the_binding_and_the_hub_redeems_no_code() {
    let mut rig = rig("repair", Some("ada"), &BOUND, ok_script(), |_| {});
    let said = |rig: &mut Rig| notices(&all(&mut rig.matrix));
    let identity = |rig: &Rig| Bindings::load(&rig.dir).for_chat("matrix:!a:x").map(|b| b.key.clone());
    rig.inbound.send(text("matrix:!a:x", "/pair ABC234")).unwrap();
    pause(400).await;
    assert_eq!(said(&mut rig), vec!["This chat is already paired."]);
    rig.primary.down.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.inbound.send(text("matrix:!a:x", "/pair ABC234")).unwrap();
    pause(400).await;
    assert_eq!(said(&mut rig), vec!["This chat is already paired."]);
    assert_eq!(identity(&rig).as_deref(), Some("key-ada"));
    rig.primary.down.store(false, std::sync::atomic::Ordering::SeqCst);
    // Revoked: the hub drops the binding and asks for a code. It redeems none itself, not even a fresh
    // one: that is the adapter's, with its own limits (the pairing tests of each messenger).
    rig.primary.revoked.lock().unwrap().push("key-ada".into());
    rig.inbound.send(text("matrix:!a:x", "/pair ABC234")).unwrap();
    pause(400).await;
    assert_eq!(said(&mut rig), vec![ragon_chat::bindings::instruction("matrix")]);
    assert_eq!(identity(&rig), None, "the revoked pairing left bindings.json and the hub bound nothing");
}

#[tokio::test]
async fn a_revoked_chat_is_told_to_pair_again_when_it_asks() {
    let chat = "telegram:7";
    let key = "key-ada";
    let mut rig = rig("ask-revoked", Some("ada"), &[(chat, "ada", key, chat)], ok_script(), |_| {});
    rig.inbound.send(text(chat, "First question")).unwrap();
    until("the first turn", || {
        rig.link(key).is_some_and(|link| link.requests.lock().unwrap().iter().any(|method| method == "turn/start"))
    }).await;
    let link = rig.link(key).unwrap();
    link.refuse_airgap.store(true, Ordering::SeqCst);

    for revoked in [false, true] {
        let expected = if revoked {
            rig.primary.revoked.lock().unwrap().push(key.into());
            ragon_chat::bindings::instruction_in(&rig.dir, "telegram")
        } else {
            "Ragon's web server did not say whether this thread is air-gapped, so nothing was sent. Try again in a moment.".into()
        };
        rig.inbound.send(text(chat, "Next question")).unwrap();
        let notice = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(out) = rig.telegram.recv().await {
                if let Outbound::Notice { text, .. } = out {
                    return text;
                }
            }
            panic!("the Telegram output closed");
        }).await.expect("the hub must answer the chat");
        assert_eq!(notice, expected, "pairing revoked: {revoked}");
    }
    assert_eq!(link.requests.lock().unwrap().iter().filter(|method| *method == "turn/start").count(), 1);
}

/// `/whoami` names the account only when the primary says the pairing stands, also before any
/// `/pair` found out that it does not (#3860). `/sessions` says the same of a revoked one.
#[tokio::test]
async fn whoami_names_no_account_the_primary_did_not_confirm() {
    use std::sync::atomic::Ordering::SeqCst;
    let mut rig = rig("whoami", Some("ada"), &BOUND, ok_script(), |_| {});
    let said = |rig: &mut Rig| notices(&all(&mut rig.matrix));
    rig.inbound.send(text("matrix:!a:x", "/whoami")).unwrap();
    pause(400).await;
    assert_eq!(said(&mut rig), vec!["Paired to ada on node-one"]);
    rig.primary.down.store(true, SeqCst);
    rig.inbound.send(text("matrix:!a:x", "/whoami")).unwrap();
    pause(400).await;
    assert_eq!(said(&mut rig), vec!["The accounts server did not answer; try again in a moment."]);
    assert!(Bindings::load(&rig.dir).for_chat("matrix:!a:x").is_some(), "no answer unpairs nothing");
    rig.primary.down.store(false, SeqCst);
    rig.primary.revoked.lock().unwrap().extend(["key-ada".to_string(), "key-bob".to_string()]);
    for (chat, command) in [("matrix:!a:x", "/whoami"), ("matrix:!b:x", "/sessions")] {
        rig.inbound.send(text(chat, command)).unwrap();
        pause(400).await;
        assert_eq!(said(&mut rig), vec![ragon_chat::bindings::instruction("matrix")], "{command}");
        assert!(Bindings::load(&rig.dir).for_chat(chat).is_none(), "{command}");
    }
}

/// An adapter pairs a revoked chat again by itself: the old key's link closes with the new one's first use.
#[tokio::test]
async fn the_link_of_a_replaced_binding_closes() {
    let rig = rig("replaced", Some("ada"), &BOUND, ok_script(), |_| {});
    rig.inbound.send(text("matrix:!a:x", "hello")).unwrap();
    until("the first link", || rig.link("key-ada").is_some()).await;
    let mut bindings = Bindings::load(&rig.dir);
    bindings.bind("matrix", "@ada:x", Binding { username: "ada".into(), key: "key-ada-new".into(), chat: "matrix:!a:x".into() });
    bindings.save(&rig.dir).unwrap();
    rig.inbound.send(text("matrix:!a:x", "hello again")).unwrap();
    until("the new link", || rig.link("key-ada-new").is_some()).await;
    let old = rig.link("key-ada").unwrap();
    until("the old link's end", || *old.closed.lock().unwrap()).await;
}

/// The old link stays while a question it asked is open, and closes once that is declined on it.
#[tokio::test]
async fn the_link_of_a_replaced_binding_waits_for_its_open_question() {
    let bound = [("telegram:7", "account-one", "initial-key", "telegram:7")];
    let mut rig = rig("replaced-asking", Some("account-one"), &bound, ok_script(), |_| {});
    let approval = ask_delete(&mut rig).await;
    let mut bindings = Bindings::load(&rig.dir);
    bindings.bind("telegram", "7", Binding { username: "account-two".into(), key: "replacement-key".into(), chat: "telegram:7".into() });
    bindings.save(&rig.dir).unwrap();
    rig.inbound.send(text("telegram:7", "/new")).unwrap();
    rig.inbound.send(text("telegram:7", "hello")).unwrap();
    until("the new link", || rig.link("replacement-key").is_some()).await;
    let old = rig.link("initial-key").unwrap();
    assert!(!*old.closed.lock().unwrap(), "its question is open");
    rig.inbound.send(Inbound::Answer { chat: "telegram:7".into(), approval, choice: 0 }).unwrap();
    until("the old link's end", || *old.closed.lock().unwrap()).await;
    let answers = old.responses.lock().unwrap().clone();
    assert_eq!((answers.len(), &answers[0].1["success"]), (1, &json!(false)));
}

/// A link that closes before `ragon web` took the decline leaves the request open, and it comes back as a
/// new card on the new link (#6940).
#[tokio::test]
async fn the_link_of_a_replaced_binding_waits_until_its_decline_arrived() {
    let bound = [("telegram:7", "account-one", "initial-key", "telegram:7")];
    let mut rig = rig("replaced-declined", Some("account-one"), &bound, ok_script(), |_| {});
    let approval = ask_delete(&mut rig).await;
    let old = rig.link("initial-key").unwrap();
    *old.unconfirmed.lock().unwrap() = Some(Vec::new());
    let mut bindings = Bindings::load(&rig.dir);
    bindings.bind("telegram", "7", Binding { username: "account-two".into(), key: "replacement-key".into(), chat: "telegram:7".into() });
    bindings.save(&rig.dir).unwrap();
    rig.inbound.send(text("telegram:7", "/new")).unwrap();
    rig.inbound.send(text("telegram:7", "hello")).unwrap();
    until("the new link", || rig.link("replacement-key").is_some()).await;
    rig.inbound.send(Inbound::Answer { chat: "telegram:7".into(), approval, choice: 0 }).unwrap();
    until("the decline", || !old.responses.lock().unwrap().is_empty()).await;
    pause(200).await;
    assert!(!*old.closed.lock().unwrap(), "the link closed before ragon web took the decline");
    for sent in old.unconfirmed.lock().unwrap().take().unwrap() {
        sent.send(true).unwrap();
    }
    until("the old link's end", || *old.closed.lock().unwrap()).await;
}

/// The same for a card that its person declines: that is no stale yes, and goes another way (#6940).
#[tokio::test]
async fn the_link_of_a_replaced_binding_waits_until_a_pressed_decline_arrived() {
    let bound = [("telegram:7", "account-one", "initial-key", "telegram:7")];
    let mut rig = rig("replaced-pressed", Some("account-one"), &bound, ok_script(), |_| {});
    rig.inbound.send(text("telegram:7", "clean up")).unwrap();
    pause(300).await;
    let command = json!({ "threadId": "th1", "turnId": "tu1", "itemId": "i1", "command": "rm -rf build", "cwd": "/w" });
    rig.events.send(json!({ "id": 40, "method": "item/commandExecution/requestApproval", "params": command })).unwrap();
    pause(200).await;
    let (approval, options) = all(&mut rig.telegram)
        .into_iter()
        .find_map(|out| if let Outbound::Approval { id, options, .. } = out { Some((id, options)) } else { None })
        .expect("the command is asked first");
    let old = rig.link("initial-key").unwrap();
    *old.unconfirmed.lock().unwrap() = Some(Vec::new());
    let mut bindings = Bindings::load(&rig.dir);
    bindings.bind("telegram", "7", Binding { username: "account-two".into(), key: "replacement-key".into(), chat: "telegram:7".into() });
    bindings.save(&rig.dir).unwrap();
    rig.inbound.send(text("telegram:7", "/new")).unwrap();
    rig.inbound.send(text("telegram:7", "hello")).unwrap();
    until("the new link", || rig.link("replacement-key").is_some()).await;
    let choice = options.iter().position(|option| option == "Decline").unwrap();
    rig.inbound.send(Inbound::Answer { chat: "telegram:7".into(), approval, choice }).unwrap();
    until("the decline", || !old.responses.lock().unwrap().is_empty()).await;
    assert_eq!(old.responses.lock().unwrap()[0], (json!(40), json!({ "decision": "decline" })));
    pause(200).await;
    assert!(!*old.closed.lock().unwrap(), "the link closed before ragon web took the decline");
    for sent in old.unconfirmed.lock().unwrap().take().unwrap() {
        sent.send(true).unwrap();
    }
    until("the old link's end", || *old.closed.lock().unwrap()).await;
}

/// `/desk` while the accounts server does not answer says so, not that desk work is someone else's,
/// and the next call asks again at once (#3863).
#[tokio::test]
async fn a_desk_task_says_when_the_accounts_server_did_not_answer() {
    let mut rig = rig("desk-down", Some("ada"), &BOUND, ok_script(), |config| config.settings.desk_work = true);
    rig.primary.down.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.inbound.send(text("matrix:!a:x", "/desk summarise notes.docx")).unwrap();
    pause(400).await;
    assert_eq!(notices(&all(&mut rig.matrix)), vec!["The accounts server did not answer; try again in a moment."]);
    rig.primary.down.store(false, std::sync::atomic::Ordering::SeqCst);
    rig.inbound.send(text("matrix:!a:x", "/desk summarise notes.docx")).unwrap();
    pause(400).await;
    assert!(rig.link("key-ada").expect("the owner's chat has its link").requests.lock().unwrap().iter().any(|m| m == "thread/start"));
}

fn rig_unknown() -> Rig {
    rig("desk-unknown", None, &BOUND, ok_script(), |config| config.settings.desk_work = true)
}

/// Asks for a delete on `initial-key`'s running turn and returns the question's id.
async fn ask_delete(rig: &mut Rig) -> String {
    rig.inbound.send(text("telegram:7", "remove the daily check")).unwrap();
    pause(300).await;
    let call = json!({ "threadId": "th1", "turnId": "tu1", "namespace": "codex_app", "tool": "automation_update", "arguments": { "mode": "delete", "id": "daily" } });
    rig.events.send(json!({ "id": 41, "method": "item/tool/call", "params": call })).unwrap();
    pause(200).await;
    all(&mut rig.telegram)
        .into_iter()
        .find_map(|out| if let Outbound::Approval { id, .. } = out { Some(id) } else { None })
        .expect("the delete is asked first")
}

/// The account behind a chat can change while a question is open. The YES then writes nothing on
/// either account, and the call is answered on the link that made it (#513).
#[tokio::test]
async fn a_yes_after_the_chat_was_paired_again_changes_nothing_on_either_account() {
    let bound = [("telegram:7", "account-one", "initial-key", "telegram:7")];
    let mut rig = rig("repair-tool", Some("account-one"), &bound, ok_script(), |_| {});
    let approval = ask_delete(&mut rig).await;
    let mut bindings = Bindings::load(&rig.dir);
    bindings.bind("telegram", "7", Binding { username: "account-two".into(), key: "replacement-key".into(), chat: "telegram:7".into() });
    bindings.save(&rig.dir).unwrap();
    rig.inbound.send(Inbound::Answer { chat: "telegram:7".into(), approval, choice: 0 }).unwrap();
    pause(300).await;
    for (key, link) in rig.links.lock().unwrap().iter() {
        let requests = link.requests.lock().unwrap();
        assert!(!requests.iter().any(|request| request.starts_with("DELETE")), "{key}: {requests:?}");
    }
    let answers = rig.link("initial-key").unwrap().responses.lock().unwrap().clone();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!((&answers[0].0, &answers[0].1["success"]), (&json!(41), &json!(false)));
    if let Some(new) = rig.link("replacement-key") {
        assert!(new.responses.lock().unwrap().is_empty(), "the new account's link answered another link's request");
    }
}

/// The same question with the pairing untouched is carried out on the link that asked.
#[tokio::test]
async fn a_yes_on_the_same_pairing_is_carried_out_on_the_link_that_asked() {
    let bound = [("telegram:7", "account-one", "initial-key", "telegram:7")];
    let mut rig = rig("same-tool", Some("account-one"), &bound, ok_script(), |_| {});
    let approval = ask_delete(&mut rig).await;
    rig.inbound.send(Inbound::Answer { chat: "telegram:7".into(), approval, choice: 0 }).unwrap();
    pause(300).await;
    let link = rig.link("initial-key").unwrap();
    assert!(link.requests.lock().unwrap().iter().any(|request| request == "DELETE /api/automations/daily"));
    let answers = link.responses.lock().unwrap().clone();
    assert_eq!((answers.len(), &answers[0].1["success"]), (1, &json!(true)));
}

const DISCORD: &str = "discord:7";
const USE_THE_BUTTONS: &str = "Answer with the buttons on the request, or at a computer: a typed answer does not count in Discord.";

fn discord_rig(tag: &str) -> Rig {
    rig(tag, Some("account-one"), &[(DISCORD, "account-one", "initial-key", DISCORD)], ok_script(), |_| {})
}

/// Sends the request `method` of the running turn; the id and text of the card the Discord chat got.
async fn discord_card(rig: &mut Rig, id: u64, method: &str, params: Value) -> (String, String) {
    rig.events.send(json!({ "id": id, "method": method, "params": params })).unwrap();
    pause(200).await;
    all(&mut rig.discord)
        .into_iter()
        .find_map(|out| if let Outbound::Approval { id, text, .. } = out { Some((id, text)) } else { None })
        .expect("the request is asked with a card")
}

async fn command_card(rig: &mut Rig) -> String {
    discord_card(rig, 40, "item/commandExecution/requestApproval", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "i1", "command": "rm -rf build", "cwd": "/w" })).await.0
}

async fn delete_card(rig: &mut Rig) -> (String, String) {
    discord_card(rig, 41, "item/tool/call", json!({ "threadId": "th1", "turnId": "tu1", "namespace": "codex_app", "tool": "automation_update", "arguments": { "mode": "delete", "id": "daily" } })).await
}

/// Types each word into the Discord chat: nothing is answered or written, and the chat is told why.
async fn typed_words_answer_nothing(rig: &mut Rig, words: &[String]) {
    for word in words {
        rig.inbound.send(text(DISCORD, word)).unwrap();
        pause(150).await;
        let link = rig.link("initial-key").unwrap();
        assert!(link.responses.lock().unwrap().is_empty(), "{word:?} answered a card: {:?}", link.responses.lock().unwrap());
        assert!(!link.requests.lock().unwrap().iter().any(|request| request.starts_with("DELETE")), "{word:?} wrote");
        assert_eq!(notices(&all(&mut rig.discord)), [USE_THE_BUTTONS], "{word:?}");
    }
}

/// The text of an automation's card may have been withheld from a Discord chat, and then it has no
/// buttons either. So a typed yes never carries one out, with or without the card's code.
#[tokio::test]
async fn a_typed_yes_never_answers_an_automation_write_on_discord() {
    let mut rig = discord_rig("typed-yes-auto");
    rig.inbound.send(text(DISCORD, "remove the daily check")).unwrap();
    pause(300).await;
    let (approval, asked) = delete_card(&mut rig).await;
    assert_eq!(asked, "Delete scheduled automation `daily`?", "the card asks for no typed answer");
    let code = &approval[..8];
    typed_words_answer_nothing(&mut rig, &["yes".into(), "YES".into(), "no".into(), format!("YES {code}"), format!("NO {code}")]).await;
    // The button still answers it.
    rig.inbound.send(Inbound::Answer { chat: DISCORD.into(), approval, choice: 0 }).unwrap();
    pause(300).await;
    let link = rig.link("initial-key").unwrap();
    assert!(link.requests.lock().unwrap().iter().any(|request| request == "DELETE /api/automations/daily"));
}

/// The control: where a typed answer is the way to answer, it still carries the write out.
#[tokio::test]
async fn a_typed_yes_still_answers_an_automation_write_on_telegram() {
    let bound = [("telegram:7", "account-one", "initial-key", "telegram:7")];
    let mut rig = rig("typed-yes-tg", Some("account-one"), &bound, ok_script(), |_| {});
    ask_delete(&mut rig).await;
    rig.inbound.send(text("telegram:7", "yes")).unwrap();
    pause(300).await;
    let link = rig.link("initial-key").unwrap();
    assert!(link.requests.lock().unwrap().iter().any(|request| request == "DELETE /api/automations/daily"));
}

#[tokio::test]
async fn a_typed_yes_on_discord_never_answers_a_plain_command_approval() {
    let mut rig = discord_rig("typed-yes-cmd");
    rig.inbound.send(text(DISCORD, "clean up")).unwrap();
    pause(300).await;
    let approval = command_card(&mut rig).await;
    typed_words_answer_nothing(&mut rig, &["yes".into(), "ok".into(), "1".into(), "no".into()]).await;
    rig.inbound.send(Inbound::Answer { chat: DISCORD.into(), approval, choice: 0 }).unwrap();
    pause(300).await;
    let answers = rig.link("initial-key").unwrap().responses.lock().unwrap().clone();
    assert_eq!((answers.len(), &answers[0].0), (1, &json!(40)), "the button still answers it");
}

#[tokio::test]
async fn a_typed_yes_on_discord_never_falls_through_to_an_older_approval() {
    let mut rig = discord_rig("typed-yes-older");
    rig.inbound.send(text(DISCORD, "clean up and remove the daily check")).unwrap();
    pause(300).await;
    command_card(&mut rig).await;
    let (approval, _) = delete_card(&mut rig).await;
    typed_words_answer_nothing(&mut rig, &["yes".into(), "1".into(), "no".into()]).await;
    // With the newer card answered, a typed yes does not reach the older one either.
    rig.inbound.send(Inbound::Answer { chat: DISCORD.into(), approval, choice: 1 }).unwrap();
    pause(300).await;
    all(&mut rig.discord);
    rig.inbound.send(text(DISCORD, "yes")).unwrap();
    pause(200).await;
    let answers = rig.link("initial-key").unwrap().responses.lock().unwrap().clone();
    assert_eq!((answers.len(), &answers[0].0), (1, &json!(41)), "only the card whose button was pressed: {answers:?}");
}

/// `/whoami` names the account and the node of a paired chat; a chat nobody paired is told how to pair.
#[tokio::test]
async fn whoami_names_the_account_and_node_of_the_chat_that_asks() {
    let mut rig = rig("whoami-named", Some("ada"), &BOUND, ok_script(), |_| {});
    // Simulate a slow primary using the same validation request as a normal pairing.
    let validation = Arc::new(Pause::default());
    *rig.primary.pause_validation.lock().unwrap() = Some(validation.clone());
    tokio::spawn(async move {
        validation.entered.notified().await;
        pause(1000).await;
        validation.release.notify_one();
    });
    // The primary of the rig confirms both pairings: without its answer no account is named (#3860).
    for chat in ["matrix:!a:x", "matrix:!b:x", "matrix:!nobody:x"] {
        rig.inbound.send(text(chat, "/whoami")).unwrap();
    }
    let expected = [
        ("matrix:!a:x", "Paired to ada on node-one".to_string()),
        ("matrix:!b:x", "Paired to bob on node-one".to_string()),
        (
            "matrix:!nobody:x",
            "This matrix chat is not paired to a Ragon account. On a machine where you are signed in to Ragon, run `ragon pair matrix`, then send me the code it shows.".to_string(),
        ),
    ];
    let mut replies = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while replies.len() < expected.len() {
            let out = rig.matrix.recv().await.expect("Matrix output closed before all /whoami replies");
            if let Outbound::Notice { chat, text } = out {
                replies.push((chat, text));
            }
        }
    })
    .await
    .expect("timed out waiting for the three /whoami replies");
    assert_eq!(replies, expected.map(|(chat, text)| (chat.to_string(), text)));
}

/// `/sessions` lists the chats the primary holds for this account, numbered as `/sessions revoke <n>` takes
/// them, asked with the chat's own key and without printing it.
#[tokio::test]
async fn sessions_lists_the_accounts_paired_chats_with_their_numbers() {
    let seen: Seen = Seen::default();
    let asked = seen.clone();
    let app = Router::new().route(
        "/ragon/v1/bindings",
        get(move |headers: axum::http::HeaderMap| {
            let asked = asked.clone();
            async move {
                asked.lock().unwrap().push(headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string());
                Json(json!({ "bindings": [
                    { "id": "b1", "chat_kind": "telegram", "chat_identity": "7" },
                    { "id": "b2", "chat_kind": "matrix", "chat_identity": "@ada:x" },
                ] }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let bound = [("telegram:7", "ada", "key-phone", "telegram:7"), ("matrix:@ada:x", "ada", "key-room", "matrix:!a:x")];
    let mut rig = rig("sessions", Some("ada"), &bound, ok_script(), |_| {});
    // Another gate is another setup: the chats of the first one go, so they are paired again here.
    let paired = std::fs::read(rig.dir.join("bindings.json")).unwrap();
    ragon_chat::bindings::write_primary(&rig.dir, &gate, "node-one", None).unwrap();
    std::fs::write(rig.dir.join("bindings.json"), paired).unwrap();
    rig.inbound.send(text("telegram:7", "/sessions")).unwrap();
    pause(500).await;
    let replies = notices(&all(&mut rig.telegram));
    assert_eq!(replies, ["Chats paired to ada:\n1. telegram 7\n2. matrix @ada:x\n/sessions revoke <n> unpairs one."]);
    assert_eq!(*seen.lock().unwrap(), ["Bearer key-phone"]);
}

/// Once the computer is signed in to another primary, a bridge set up before stops: its links close, each chat is
/// told once what to do, and nothing a chat sends reaches `ragon web`.
#[tokio::test]
async fn a_replaced_sign_in_stops_the_bridge_and_tells_its_chats() {
    let mut rig = rig("replaced-sign-in", Some("ada"), &BOUND, ok_script(), |_| {});
    rig.inbound.send(text("matrix:!b:x", "hello")).unwrap();
    until("the turn", || rig.link("key-bob").is_some_and(|link| link.requests.lock().unwrap().iter().any(|m| m == "turn/start"))).await;
    all(&mut rig.matrix);
    let file = rig.dir.join("primary.json");
    let mut primary: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    primary["node_id"] = "first-node".into();
    std::fs::write(&file, primary.to_string()).unwrap();
    let record = json!({ "primary_id": "second-node", "primary_name": "Second", "authority_sha256": "ab".repeat(32), "kind": null });
    std::fs::write(rig.dir.parent().unwrap().join("primary.json"), record.to_string()).unwrap();

    let asked = rig.link("key-bob").unwrap().requests.lock().unwrap().len();
    rig.inbound.send(text("matrix:!b:x", "again")).unwrap();
    rig.inbound.send(text("matrix:!b:x", "and again")).unwrap();
    until("the old link's end", || *rig.link("key-bob").unwrap().closed.lock().unwrap()).await;
    pause(200).await;
    let told = notices(&all(&mut rig.matrix));
    let stopped: Vec<&String> = told.iter().filter(|line| line.contains("has stopped") && line.contains("ragon pair matrix")).collect();
    let chats = BOUND.iter().filter(|(.., chat)| chat.starts_with("matrix:")).count();
    assert_eq!(stopped.len(), chats, "{told:?}");
    assert_eq!(rig.link("key-bob").unwrap().requests.lock().unwrap().len(), asked);
}

/// While the bridge is stopped nobody can get a report, so none is marked as seen.
#[tokio::test]
async fn a_stopped_bridge_marks_no_report_as_seen() {
    let rig = rig("stopped-reports", Some("ada"), &BOUND, ok_script(), |config| config.report_interval = Duration::from_millis(100));
    let file = rig.dir.join("primary.json");
    let mut primary: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    primary["node_id"] = "first-node".into();
    std::fs::write(&file, primary.to_string()).unwrap();
    let record = json!({ "primary_id": "second-node", "primary_name": "Second", "authority_sha256": "ab".repeat(32), "kind": null });
    std::fs::write(rig.dir.parent().unwrap().join("primary.json"), record.to_string()).unwrap();
    let seen = [("night-report-seen", "r0.md"), ("automation-report-seen", "100"), ("sync-notice-seen", "4")];
    for (name, mark) in seen {
        std::fs::write(rig.dir.join(name), mark).unwrap();
    }
    pause(600).await;
    for (name, mark) in seen {
        assert_eq!(std::fs::read_to_string(rig.dir.join(name)).unwrap(), mark, "{name}");
    }
}

/// #5507: a bridge stopped because the machine signed in to another primary neither polls nor
/// marks reports and notices as seen while stopped, and delivers what came in meanwhile once
/// paired again at the new primary.
#[tokio::test]
async fn a_stopped_bridge_does_not_consume_reports_before_re_pairing() {
    let bound = [
        ("matrix:@ada:x", "ada", "key-ada", "matrix:!a:x"),
        ("telegram:7", "ada", "key-phone", "telegram:7"),
    ];
    let mut rig = rig("stopped-repo-pairs", Some("ada"), &bound, ok_script(), |config| {
        config.report_interval = Duration::from_millis(100);
        config.repo_notice_interval = Duration::from_millis(100);
        config.pair_interval = Duration::from_millis(100);
        config.settings.sync_notices_to = vec!["matrix".into()];
    });
    rig.inbound.send(text("matrix:!a:x", "hello")).unwrap();
    rig.inbound.send(text("telegram:7", "hello")).unwrap();
    for (file, expected) in [
        ("night-report-seen", "r1.md"),
        ("automation-report-seen", "200"),
        ("sync-notice-seen", "1"),
        ("repo-notice-seen", "1"),
    ] {
        let path = rig.dir.join(file);
        until(file, || std::fs::read_to_string(&path).is_ok_and(|seen| seen.trim() == expected)).await;
    }
    until("both user links opened", || rig.link("key-ada").is_some() && rig.link("key-phone").is_some()).await;
    assert_eq!(night_reports(&mut rig), ["matrix:!a:x"]);
    all(&mut rig.telegram);

    let setup = rig.dir.join("primary.json");
    let mut primary: Value = serde_json::from_str(&std::fs::read_to_string(&setup).unwrap()).unwrap();
    primary["node_id"] = "first-node".into();
    std::fs::write(&setup, primary.to_string()).unwrap();
    let signed_in = json!({
        "primary_id": "second-node",
        "primary_name": "Second",
        "authority_sha256": "ab".repeat(32),
        "kind": null,
    });
    std::fs::write(rig.dir.parent().unwrap().join("primary.json"), signed_in.to_string()).unwrap();
    rig.inbound.send(text("matrix:!a:x", "are you there?")).unwrap();
    let old_link = rig.link("key-ada").unwrap();
    until("the stopped bridge closing its old link", || *old_link.closed.lock().unwrap()).await;
    assert!(notices(&all(&mut rig.matrix)).iter().any(|line| line.contains("bridge has stopped")));
    all(&mut rig.telegram);

    rig.owner_link.requests.lock().unwrap().clear();
    rig.owner_link.next_batch.store(true, Ordering::SeqCst);
    pause(450).await;

    assert!(all(&mut rig.matrix).is_empty(), "a stopped bridge sent an outbound Matrix item");
    assert!(all(&mut rig.telegram).is_empty(), "a stopped bridge sent an outbound Telegram item");
    for (file, expected) in [
        ("night-report-seen", "r1.md"),
        ("automation-report-seen", "200"),
        ("sync-notice-seen", "1"),
        ("repo-notice-seen", "1"),
    ] {
        assert_eq!(
            std::fs::read_to_string(rig.dir.join(file)).unwrap().trim(),
            expected,
            "the stopped bridge advanced {file} without delivering it",
        );
    }
    let polled: Vec<String> = rig
        .owner_link
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|req| req.starts_with("web /api/"))
        .cloned()
        .collect();
    assert!(polled.is_empty(), "the stopped bridge polled local web endpoints: {polled:?}");

    let _new_primary = serve_primary(&rig.dir);
    let mut primary: Value = serde_json::from_str(&std::fs::read_to_string(&setup).unwrap()).unwrap();
    primary["node_id"] = "second-node".into();
    std::fs::write(&setup, primary.to_string()).unwrap();
    let mut bindings = Bindings::default();
    bindings.bind("matrix", "@ada:x", Binding { username: "ada".into(), key: "key-ada-new".into(), chat: "matrix:!a:x".into() });
    bindings.bind("telegram", "7", Binding { username: "ada".into(), key: "key-phone-new".into(), chat: "telegram:7".into() });
    bindings.save(&rig.dir).unwrap();

    for (file, expected) in [
        ("night-report-seen", "r2.md"),
        ("automation-report-seen", "300"),
        ("sync-notice-seen", "2"),
        ("repo-notice-seen", "2"),
    ] {
        let path = rig.dir.join(file);
        until(file, || std::fs::read_to_string(&path).is_ok_and(|seen| seen.trim() == expected)).await;
    }
    let matrix_out = all(&mut rig.matrix);
    assert!(matrix_out.iter().any(|out| matches!(out, Outbound::Message { chat, markdown } if chat == "matrix:!a:x" && markdown.contains("finished while stopped"))));
    assert!(matrix_out.iter().any(|out| matches!(out, Outbound::Report { chat, markdown, .. } if chat == "matrix:!a:x" && markdown.contains("ragon://automations/run-2"))));
    assert!(matrix_out.iter().any(|out| matches!(out, Outbound::Notice { chat, text } if chat == "matrix:!a:x" && text.contains("Laptop finished"))));
    let telegram_out = all(&mut rig.telegram);
    assert!(telegram_out.iter().any(|out| matches!(out, Outbound::RepoNotice { chat, notice } if chat == "telegram:7" && notice.seq == 2)));
}


async fn sign_in_during_report_poll(
    tag: &str,
    path: &'static str,
    cursors: &[(&str, &str)],
    next_poll: Option<&str>,
    during_validation: bool,
) {
    let bound = [
        ("matrix:@ada:x", "ada", "key-ada", "matrix:!a:x"),
        ("telegram:7", "ada", "key-phone", "telegram:7"),
    ];
    let mut rig = rig(tag, Some("ada"), &bound, ok_script(), |config| {
        config.report_interval = Duration::from_millis(100);
        config.repo_notice_interval = Duration::from_millis(100);
        config.settings.sync_notices_to = vec!["matrix".into()];
    });
    rig.inbound.send(text("matrix:!a:x", "hello")).unwrap();
    rig.inbound.send(text("telegram:7", "hello")).unwrap();
    for (file, expected) in [
        ("night-report-seen", "r1.md"),
        ("automation-report-seen", "200"),
        ("sync-notice-seen", "1"),
        ("repo-notice-seen", "1"),
    ] {
        until(file, || std::fs::read_to_string(rig.dir.join(file)).is_ok_and(|seen| seen.trim() == expected)).await;
    }
    until("old account link opened", || rig.link("key-ada").is_some()).await;
    let old_link = rig.link("key-ada").unwrap();
    let setup = rig.dir.join("primary.json");
    let mut primary: Value = serde_json::from_slice(&std::fs::read(&setup).unwrap()).unwrap();
    primary["node_id"] = "first-node".into();
    std::fs::write(&setup, primary.to_string()).unwrap();

    let paused = Arc::new(Pause::default());
    *rig.owner_link.pause_web.lock().unwrap() = Some((path, paused.clone()));
    tokio::time::timeout(Duration::from_secs(5), paused.entered.notified()).await.unwrap();
    rig.owner_link.next_batch.store(true, Ordering::SeqCst);
    let paused = if during_validation {
        let validation = Arc::new(Pause::default());
        *rig.primary.pause_validation.lock().unwrap() = Some(validation.clone());
        paused.release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), validation.entered.notified()).await.unwrap();
        validation
    } else {
        paused
    };
    rig.owner_link.requests.lock().unwrap().clear();
    all(&mut rig.matrix);
    all(&mut rig.telegram);
    std::fs::write(rig.dir.parent().unwrap().join("primary.json"), json!({
        "primary_id": "second-node",
        "primary_name": "Second",
        "authority_sha256": "ab".repeat(32),
        "kind": null,
    }).to_string()).unwrap();
    paused.release.notify_one();
    until("stopped bridge closed the old account link", || *old_link.closed.lock().unwrap()).await;
    for &(file, expected) in cursors {
        let seen = std::fs::read_to_string(rig.dir.join(file)).unwrap();
        assert_eq!(seen.trim(), expected, "an in-flight poll advanced {file} after sign-in");
    }
    if let Some(next) = next_poll {
        let requests = rig.owner_link.requests.lock().unwrap();
        assert!(!requests.iter().any(|request| request.starts_with(next)),
            "the paired poll proceeded after sign-in: {requests:?}");
    }
    assert!(all(&mut rig.matrix).iter().all(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("bridge has stopped"))));
    assert!(all(&mut rig.telegram).iter().all(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("bridge has stopped"))));
}

#[tokio::test]
async fn repo_poll_interrupted_by_sign_in_leaves_both_notice_cursors() {
    sign_in_during_report_poll(
        "signin-repo", "/api/repos/notices?after=1",
        &[("repo-notice-seen", "1"), ("sync-notice-seen", "1")],
        Some("web /api/sync/notices"), false,
    ).await;
}

#[tokio::test]
async fn sync_poll_interrupted_by_sign_in_leaves_its_cursor() {
    sign_in_during_report_poll(
        "signin-sync", "/api/sync/notices?after=1", &[("sync-notice-seen", "1")], None, false,
    ).await;
}

#[tokio::test]
async fn night_poll_interrupted_by_sign_in_leaves_its_cursor() {
    sign_in_during_report_poll(
        "signin-night", "/api/night/reports?after=r1.md", &[("night-report-seen", "r1.md")],
        Some("web /api/automations/reports"), false,
    ).await;
}

#[tokio::test]
async fn automation_poll_interrupted_by_sign_in_leaves_its_cursor() {
    sign_in_during_report_poll(
        "signin-automation", "/api/automations/reports?after=200", &[("automation-report-seen", "200")], None, false,
    ).await;
}


#[tokio::test]
async fn validation_during_poll_interrupted_by_sign_in_leaves_the_sync_cursor() {
    sign_in_during_report_poll(
        "signin-validation", "/api/sync/notices?after=1", &[("sync-notice-seen", "1")], None, true,
    ).await;
}

/// #6388: no report goes out when the setup changes while the owner check is under way.
#[tokio::test]
async fn validation_during_poll_interrupted_by_sign_in_leaves_the_automation_cursor() {
    sign_in_during_report_poll(
        "signin-automation-validation", "/api/automations/reports?after=200", &[("automation-report-seen", "200")], None, true,
    ).await;
}
