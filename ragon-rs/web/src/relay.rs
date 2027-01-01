//! One browser tab: the desktop app's message interface over a WebSocket
//! (specs/DREAMFERENCE_RAGON_ASK.md §2.2).
//!
//! The page runs unchanged in both hosts. In the desktop app the preload exposes
//! `window.electronBridge.sendMessageFromView(message)` and re-dispatches what the main process
//! sends as window `MessageEvent`s; in a browser `/bridge.js` defines the same object over this
//! socket. Frames, as JSON:
//!
//! - page → server: `{"call": n, "message": <FromView>}`, one per `sendMessageFromView`;
//! - server → page: `{"answer": n, "result": …}` or `{"answer": n, "error": "…"}`, and
//!   `{"event": <ForView>}` for what the desktop app delivers on its for-view channel
//!   (`work://message`, `work://stderr`, `work://protocol-error`, `work://exit`).
//!
//! `work/start` opens this tab's own connection to the app-server; `work/send` vets one protocol
//! message through the policy and forwards it. The window commands are no-ops in a browser.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::ws::Message;
use axum::extract::ws::WebSocket;
use futures::SinkExt;
use futures::StreamExt;
use ragon_automations_sched::TurnOwner;
use ragon_log::telemetry::TraceContext;
use ragon_log::telemetry::TurnTraces;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as UpstreamMessage;

use crate::approvals::Asked;
use crate::ask;
use crate::chat_repos::ChatReposSettings;
use crate::phone_history;
use crate::policy::Incoming;
use crate::policy::classify;
use crate::policy::thread_place;
use crate::repo_limits::RepoLimits;
use crate::repo_limits::RepoVerdict;
use crate::repo_limits::RepoWatch;
use crate::server::Server;

/// Base of request ID range reserved for ragon web internal requests (steer, interrupt).
pub const INTERNAL_REQUEST_ID_BASE: i64 = 9_000_000_000;

/// A page that says it held a turn longer than this is not believed.
const WAITED_MAX_MS: f64 = 10.0 * 60.0 * 1000.0;

static NEXT_INTERNAL_ID: AtomicI64 = AtomicI64::new(INTERNAL_REQUEST_ID_BASE);
static NEXT_SHARED_TAB_ID: AtomicU64 = AtomicU64::new(1_000_000);

/// Generates a unique request ID in ragon web's internal range.
pub fn next_internal_id() -> i64 {
    NEXT_INTERNAL_ID.fetch_add(1, Ordering::Relaxed)
}

/// Checks whether `value` is a response to an internal request issued on `shared`, removing the
/// request ID from `shared.internal_ids` on match.
pub fn take_internal_id(shared: &Shared, value: &Value) -> bool {
    if value.get("method").is_some() {
        return false;
    }
    let Some(id) = value.get("id").and_then(Value::as_i64) else {
        return false;
    };
    shared
        .internal_ids
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&id)
}

/// An active turn watch on a `chat-work` thread.
#[derive(Debug)]
pub struct ActiveTurnWatch {
    pub turn_id: String,
    pub thread_id: String,
    pub chat_key: String,
    pub repo: String,
    pub owner_tab: u64,
    /// Set for good once the last page following the turn closed: from then on the watch itself, not a
    /// page's connection, says that the thread is busy.
    pub unfollowed: bool,
    /// Followers of the server's own in a row that found nothing listening.
    pub unreached: u32,
    pub watch: RepoWatch,
}

/// What a tab's connection shares with the task reading the app-server.
pub struct Shared {
    /// Identifier of this relay tab, used to own and hand over turn watches in `ChatRepos`.
    pub tab_id: u64,
    /// Server requests waiting for this tab's answer.
    pub pending: Mutex<HashSet<String>>,
    /// What each approval waiting asks for: held from the check of an answer until it is sent.
    asked: Mutex<Asked>,
    /// The phone page's requests for a session's past, by id: their answers are cut to what it takes.
    past: Mutex<HashSet<String>>,
    /// Whether this tab is the phone page, which takes no large message: `bounded` of its `work/start`.
    bounded: AtomicBool,
    /// Internal request IDs (`turn/steer`, `turn/interrupt`) issued by this tab and awaiting a response.
    pub internal_ids: Mutex<HashSet<i64>>,
    /// Thread openers whose new thread works in an Ask folder, by request id: answered, the folder
    /// is named after the thread.
    pub openers: Mutex<HashMap<String, PathBuf>>,
    /// Answers thread IDs returned for this connection’s own openers.
    answer_threads: Mutex<HashMap<String, Option<String>>>,
    /// Thread openers for `chat-work` threads (and forks of `chat-work` threads) in a repository
    /// checkout, by request id: answered, the checkout's `app_threads` list is updated in
    /// `$CODEX_HOME/chat-repos/index.json`.
    pub repo_openers: Mutex<HashMap<String, PathBuf>>,
    /// Thread openers of desk threads from a phone (desk_phone.rs), by request id: answered, the
    /// thread is recorded with the chosen folder the policy wrote as its `cwd`.
    pub desk_openers: Mutex<HashMap<String, PathBuf>>,
    /// The folder each thread works in, as the server named it (`thread_place`).
    pub places: Mutex<HashMap<String, PathBuf>>,
    /// Turn starters by request id, so failed turn/start responses can record a busy notice.
    pub turn_start_threads: Mutex<HashMap<String, String>>,
    /// The turn running in each thread this tab's connection heard start (`turn/started` until
    /// `turn/completed`), whether the tab started it or only follows the thread: interrupted when an
    /// internet session's tab closes because the session is gone.
    pub running_turns: Mutex<HashMap<String, String>>,
    /// The places of the turns of an internet session's account (§8); unset for every other tab.
    public_turns: std::sync::OnceLock<PublicTurns>,
    /// The traces of the turns this tab sent; `None` while telemetry is off (OBSERVABILITY O2).
    pub traces: Mutex<Option<TurnTraces>>,
    /// Whether this tab is a phone bridge's (a `signal-*` device). Only a bridge may hear a phone
    /// thread's `automation_update`: it asks the phone for YES before it answers.
    pub bridge: bool,
    /// Each `automation_update` request kept back until it is known whose turn it is, by request id.
    /// A request is claimed for the person and handed over under this lock, and closing the tab
    /// empties the list: what a closed tab still kept stays the heartbeat's.
    held: Mutex<HashMap<String, HeldRequest>>,
}

/// A request kept back, and which arrival of it: the same request comes again, with the same id, on a
/// connection opened after the first one closed.
struct HeldRequest {
    turn: String,
    arrival: u64,
}

static NEXT_ARRIVAL: AtomicU64 = AtomicU64::new(1);

impl Default for Shared {
    fn default() -> Self {
        Self::for_tab(NEXT_SHARED_TAB_ID.fetch_add(1, Ordering::Relaxed))
    }
}

impl Shared {
    fn track_desk_opener(&self, id: String, folder: PathBuf) -> Result<(), String> {
        let mut opening = self.desk_openers.lock().unwrap_or_else(|p| p.into_inner());
        if opening.len() >= 128 || opening.contains_key(&id) {
            return Err("Too many pending desk requests or a duplicate request ID.".into());
        }
        opening.insert(id, folder);
        Ok(())
    }

    pub fn for_tab(tab_id: u64) -> Self {
        Self {
            tab_id,
            pending: Mutex::new(HashSet::new()),
            asked: Mutex::default(),
            past: Mutex::default(),
            bounded: AtomicBool::new(false),
            internal_ids: Mutex::new(HashSet::new()),
            openers: Mutex::new(HashMap::new()),
            answer_threads: Mutex::default(),
            repo_openers: Mutex::new(HashMap::new()),
            desk_openers: Mutex::new(HashMap::new()),
            places: Mutex::new(HashMap::new()),
            turn_start_threads: Mutex::new(HashMap::new()),
            running_turns: Mutex::new(HashMap::new()),
            public_turns: std::sync::OnceLock::new(),
            traces: Mutex::new(None),
            bridge: false,
            held: Mutex::new(HashMap::new()),
        }
    }

    /// Takes in one message of the server for the approvals it is about, before anything is withheld:
    /// what a request ends is over, whoever answers the newer one, and the page is told so.
    fn follow(&self, value: &Value, out: &mpsc::UnboundedSender<Value>) {
        for ended in self.asked.lock().unwrap_or_else(|p| p.into_inner()).take(value) {
            self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&ended.key);
            let _ = out.send(event("work://message", ended.notice()));
        }
    }

    /// Remembers a request whose answer is cut for the phone page ([`phone_history`]).
    fn asks_past(&self, request: &Value) {
        if phone_history::asks(request) {
            self.past.lock().unwrap_or_else(|p| p.into_inner()).insert(request["id"].to_string());
        }
    }

    /// Whether this is the answer to such a request. Its turns are then where [`Asked`] reads them.
    fn is_past(&self, value: &mut Value) -> bool {
        let answer = value.get("method").is_none() && self.past.lock().unwrap_or_else(|p| p.into_inner()).remove(&value["id"].to_string());
        if answer {
            phone_history::gather(value);
        }
        answer
    }

    /// Tells the traces of this tab's turns what happened, if there are any.
    fn trace(&self, happened: impl FnOnce(&mut TurnTraces)) {
        if let Some(traces) = self.traces.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            happened(traces);
        }
    }

    /// The shared state of a tab opened by a phone bridge.
    pub fn for_bridge_tab(tab_id: u64) -> Self {
        Self { bridge: true, ..Self::for_tab(tab_id) }
    }
}

/// The requests that start a turn in the thread they name.
const TURN_REQUESTS: [&str; 4] = ["turn/start", "review/start", "thread/queue/add", "thread/queue/start"];

const TURNS_FULL: &str = "Too many turns are running for this account. Wait for one to finish.";

/// How an internet tab tells the places of its account's running turns what it hears
/// ([`crate::public::TurnSlots`]). The tab itself owns none: its end gives back nothing, since a turn
/// runs until the app-server says otherwise.
struct PublicTurns {
    slots: Arc<dyn crate::public::TurnSlots>,
    /// The places of this connection's unanswered requests, by request id, and each one's thread.
    asked: Mutex<HashMap<String, (u64, String)>>,
}

impl PublicTurns {
    fn new(slots: Arc<dyn crate::public::TurnSlots>) -> Self {
        Self { slots, asked: Mutex::default() }
    }

    /// Takes a place for the turn that `request` starts in `thread`. A full account is first cleared
    /// of the places whose turn the app-server does not run: their end was heard by no tab.
    async fn take(&self, server: &Server, method: &str, thread: &str, request: &Value) -> Result<(), String> {
        let detached = method == "review/start" && request.pointer("/params/delivery").and_then(Value::as_str) == Some("detached");
        let mut taken = self.slots.take(thread, detached);
        if taken.is_none() {
            // Each place is read anew before it is asked about: settling one can change another.
            let mut seen = HashSet::new();
            while let Some(place) = self.slots.askable().into_iter().find(|place| !seen.contains(&place.id)) {
                seen.insert(place.id);
                if !still_runs(server, self.slots.as_ref(), &place).await {
                    self.slots.idle(&place);
                }
            }
            taken = self.slots.take(thread, detached);
        }
        let place = taken.ok_or(TURNS_FULL)?;
        if let Some(id) = request.get("id") {
            self.asked.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), (place, thread.to_string()));
        }
        Ok(())
    }

    fn answered(&self, id: &str, answer: &Value) {
        let Some((place, thread)) = self.asked.lock().unwrap_or_else(|p| p.into_inner()).remove(id) else { return };
        let text = |path: &str| answer.pointer(path).and_then(Value::as_str);
        if answer.get("error").is_some() {
            self.slots.give_back(place);
        } else if let Some(turn) = text("/result/turn/id") {
            // A detached review runs, and ends, in a thread of its own.
            self.slots.named(place, text("/result/reviewThreadId").unwrap_or(&thread), turn);
        } else {
            self.slots.queued(place);
        }
    }

    fn notified(&self, method: &str, params: Option<&Value>) {
        let text = |path: &str| params.and_then(|p| p.pointer(path)).and_then(Value::as_str);
        let Some(thread) = text("/threadId") else { return };
        match (method, text("/turn/id")) {
            ("turn/started", Some(turn)) => self.slots.started(thread, turn),
            ("turn/completed", Some(turn)) => self.slots.ended(thread, turn),
            ("thread/closed", _) => self.slots.closed(thread),
            _ => {}
        }
    }

    /// The connection ended, and with it every answer still to come. `lost`: the app-server ended it,
    /// so what it had not answered it can be asked about at once; a request the tab itself left behind
    /// may be about to start.
    fn disconnected(&self, lost: bool) {
        for (_, (place, _)) in self.asked.lock().unwrap_or_else(|p| p.into_inner()).drain() {
            if lost {
                self.slots.unanswered(place);
            }
        }
    }
}

/// The app-server's error code for a thread it does not have (JSON-RPC's "invalid request").
const NO_SUCH_THREAD: i64 = -32600;

/// Whether the app-server runs a turn of `place`; true when it cannot be asked or could not say. A
/// detached review whose answer was lost is looked for among the loaded threads, as one that runs and
/// was forked from the thread it was asked for in; found, the place is that thread's.
async fn still_runs(server: &Server, slots: &dyn crate::public::TurnSlots, place: &crate::public::Place) -> bool {
    let asked = tokio::time::timeout(OWNER_WAIT, async {
        let (mut upstream, _) = server.app_server.connect().await.ok()?;
        let info = json!({ "clientInfo": { "name": "ragon-web-turns", "title": null, "version": env!("CARGO_PKG_VERSION") } });
        crate::app_session::ask(&mut upstream, "ragon-web-turns-1", "initialize", info).await?;
        upstream.send(UpstreamMessage::Text(json!({ "method": "initialized" }).to_string().into())).await.ok()?;
        let candidates = if place.detached {
            let loaded = crate::app_session::ask(&mut upstream, "ragon-web-turns-2", "thread/loaded/list", json!({})).await?;
            loaded.pointer("/result/data")?.as_array()?.iter().filter_map(Value::as_str).map(str::to_string).collect()
        } else {
            vec![place.thread.clone()]
        };
        let mut runs = false;
        for (n, thread) in candidates.iter().enumerate() {
            let id = format!("ragon-web-turns-{}", n + 3);
            let answer = crate::app_session::ask(&mut upstream, &id, "thread/read", json!({ "threadId": thread })).await?;
            if let Some(error) = answer.get("error") {
                if error.get("code").and_then(Value::as_i64) != Some(NO_SUCH_THREAD) {
                    return None;
                }
                continue;
            }
            let text = |path: &str| answer.pointer(path).and_then(Value::as_str);
            let active = text("/result/thread/status/type") == Some("active");
            let forked = [text("/result/thread/forkedFromId"), text("/result/thread/parentThreadId")].contains(&Some(place.thread.as_str()));
            if active && (!place.detached || (forked && slots.found(place, thread))) {
                runs = true;
                break;
            }
        }
        let _ = upstream.close(None).await;
        Some(runs)
    });
    asked.await.ok().flatten().unwrap_or(true)
}

/// How long a tab that closes waits for the app-server to take what was accepted from its page.
const UPSTREAM_FLUSH: Duration = Duration::from_secs(5);

/// How long a request waits for a heartbeat run to say which turn is its own.
const OWNER_WAIT: Duration = Duration::from_secs(5);

/// The thread and turn of an `automation_update` request: the automation runner answers its own
/// turn's, and a tab everybody else's.
fn automation_request_turn(method: &str, value: &Value) -> Option<(String, String)> {
    let text = |path: &str| value.pointer(path).and_then(Value::as_str);
    let ours = method == "item/tool/call"
        && crate::automation_tool::is_automation_tool(text("/params/namespace"), text("/params/tool")?);
    ours.then(|| Some((text("/params/threadId")?.to_owned(), text("/params/turnId")?.to_owned()))).flatten()
}

fn turn_owner(server: &Server, thread: &str, turn: &str) -> TurnOwner {
    ragon_automations_sched::turn_owner(&server.config.codex_home, thread, turn)
}

/// Whether the turn is a heartbeat's, once its run says so. When a run does not say it in time, the
/// turn is claimed for the person in its record, so the runner cannot answer in it later. Until one of
/// the two is written the turn counts as the heartbeat's; `wanted` says how long to go on asking.
async fn is_heartbeat_turn(server: &Server, thread: &str, turn: &str, wanted: impl Fn() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + OWNER_WAIT;
    loop {
        match ragon_automations_sched::turn_owner_for_interrupt(&server.config.codex_home, thread, turn) {
            Some(TurnOwner::Heartbeat) => return true,
            Some(TurnOwner::Person) => return false,
            Some(TurnOwner::Undecided) | None if !wanted() => return true,
            Some(TurnOwner::Undecided) if tokio::time::Instant::now() >= deadline => {
                ragon_automations_sched::claim_turn_for_person(&server.config.codex_home, thread, turn);
            }
            Some(TurnOwner::Undecided) | None => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// [`deliver`]s a message, but keeps an `automation_update` request back while a heartbeat run has not
/// said yet whether the turn is its own: only one of the two may answer.
pub fn receive(
    server: &Arc<Server>,
    shared: &Arc<Shared>,
    out: &mpsc::UnboundedSender<Value>,
    tab: u64,
    text: &str,
    upstream_tx: &mpsc::UnboundedSender<UpstreamMessage>,
) {
    let request = text.contains("item/tool/call").then(|| serde_json::from_str::<Value>(text).ok()).flatten();
    let asked = request.as_ref().and_then(|value| {
        let (thread, turn) = automation_request_turn(value["method"].as_str()?, value)?;
        Some((value["id"].to_string(), thread, turn))
    });
    let Some((key, thread, turn)) = asked else {
        deliver(server, shared, out, tab, text, upstream_tx);
        return;
    };
    let arrival = NEXT_ARRIVAL.fetch_add(1, Ordering::Relaxed);
    let token = format!("{}-{arrival}", std::process::id());
    // Hands the request to the page if the turn is the person's; whether that was tried. A page that
    // is gone by then gets nothing, and the claim is taken back.
    let hand_over = move |server: &Server, shared: &Shared, out: &_, text: &str, upstream_tx: &_, thread: &str, turn: &str| {
        let mut tried = false;
        ragon_automations_sched::give_turn_to_person(&server.config.codex_home, thread, turn, &token, || {
            tried = true;
            deliver(server, shared, out, tab, text, upstream_tx)
        });
        tried
    };
    // Now, not when it is handed over: a newer request may be here by then.
    if let Some(value) = &request {
        shared.follow(value, out);
    }
    match turn_owner(server, &thread, &turn) {
        TurnOwner::Heartbeat => return,
        TurnOwner::Person if hand_over(server, shared, out, text, upstream_tx, &thread, &turn) => return,
        _ => {}
    }
    shared.held.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), HeldRequest { turn: turn.clone(), arrival });
    let (server, shared, text) = (server.clone(), shared.clone(), text.to_owned());
    // The tab may close meanwhile; a kept request does not hold its connection open.
    let (out, upstream_tx) = (out.downgrade(), upstream_tx.downgrade());
    let deadline = tokio::time::Instant::now() + OWNER_WAIT;
    tokio::spawn(async move {
        loop {
            {
                // Locked until the request is with the tab: a close comes before the claim, and there
                // is none, or after the hand-over.
                let mut held = shared.held.lock().unwrap_or_else(|p| p.into_inner());
                if held.get(&key).is_none_or(|request| request.arrival != arrival) {
                    return;
                }
                let page = out.upgrade().filter(|out| !out.is_closed());
                let (Some(out), Some(upstream_tx)) = (page, upstream_tx.upgrade()) else {
                    held.remove(&key);
                    return;
                };
                let done = match turn_owner(&server, &thread, &turn) {
                    TurnOwner::Heartbeat => true,
                    TurnOwner::Undecided if tokio::time::Instant::now() < deadline => false,
                    _ => hand_over(&server, &shared, &out, &text, &upstream_tx, &thread, &turn),
                };
                if done {
                    held.remove(&key);
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
}

/// Forgets the kept requests that somebody answered or whose turn ended.
fn forget_held(shared: &Shared, method: &str, params: Option<&Value>) {
    let Some(params) = params else { return };
    let mut held = shared.held.lock().unwrap_or_else(|p| p.into_inner());
    match method {
        "serverRequest/resolved" => {
            held.remove(&params["requestId"].to_string());
        }
        "turn/completed" => held.retain(|_, request| params.pointer("/turn/id").and_then(Value::as_str) != Some(&request.turn)),
        _ => {}
    }
}

/// Whether a server request is an automation update on a phone bridge's thread, which only the
/// bridge may answer (AUTOMATIONS §5).
fn is_phone_automation_request(server: &Server, shared: &Shared, method: &str, value: &Value) -> bool {
    if method != "item/tool/call" {
        return false;
    }
    let namespace = value.pointer("/params/namespace").and_then(Value::as_str);
    let Some(tool) = value.pointer("/params/tool").and_then(Value::as_str) else { return false };
    if !crate::automation_tool::is_automation_tool(namespace, tool) {
        return false;
    }
    let Some(thread) = value.pointer("/params/threadId").and_then(Value::as_str) else { return false };
    let root = server.ask_root();
    let named_chat = |folder: &std::path::Path| folder.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("chat-"));
    if ask::folder_of(&root, thread).is_some_and(|folder| named_chat(&folder)) {
        return true;
    }
    let places = shared.places.lock().unwrap_or_else(|p| p.into_inner());
    places.get(thread).is_some_and(|cwd| ask::is_folder(&root, cwd) && named_chat(cwd))
}

struct Tab {
    id: u64,
    server: Arc<Server>,
    out: mpsc::UnboundedSender<Value>,
    upstream_tx: Option<mpsc::UnboundedSender<UpstreamMessage>>,
    upstream_writer: Option<JoinHandle<()>>,
    timer_task: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
    bridge: bool,
    answers: bool,
    watch: bool,
    /// Whether this tab may be a linked host's (`work/start` with `host`): a signed-in person's
    /// browser, not on the internet route.
    may_link: bool,
    /// The linked host this tab is for, from its first `work/start` on (phone_hosts.rs).
    host: Option<String>,
}

fn event(channel: &str, payload: Value) -> Value {
    json!({ "event": { "channel": channel, "payload": payload } })
}

pub async fn run_tab(socket: WebSocket, server: Arc<Server>) {
    run_tab_with_bridge(socket, server, None, None, false, false, false).await;
}

pub async fn run_tab_for_device(socket: WebSocket, server: Arc<Server>, device_name: Option<String>) {
    let bridge = device_name.as_deref().is_some_and(ask::is_bridge_device);
    run_tab_with_bridge(socket, server, None, None, bridge, false, false).await;
}

/// `credential`: what the tab was opened with, looked up again for every message and while the tab
/// is idle, so a device revoked or narrowed to `watch`, a phone bridge's key that was withdrawn or
/// an ended answers-only session is held to it at once, as its next HTTP request is.
pub async fn run_tab_with_bridge(
    socket: WebSocket,
    server: Arc<Server>,
    credential: Option<crate::server::SocketCredential>,
    browser_device: Option<String>,
    bridge: bool,
    answers: bool,
    watch: bool,
) {
    run_tab_held(socket, server, credential, browser_device, bridge, answers, watch, None, false, false).await;
}

/// Waits for an internet session's end; never resolves for a tab without one.
async fn session_end(ended: &mut Option<futures::future::BoxFuture<'static, ()>>) {
    match ended {
        Some(ended) => ended.await,
        None => std::future::pending().await,
    }
}

/// [`run_tab_with_bridge`], and for a tab of an internet session (`public`, PW-30, PW-31) held to
/// that session: the session is checked before each message is dispatched, and the tab closes
/// (with a policy close frame, nothing queued sent after it) when the session ends, while idle too.
/// `local_route`: the socket did not come by the internet route, which reaches no linked host.
/// `here`: the tab is of this machine itself (primary_only.rs).
pub async fn run_tab_held(
    socket: WebSocket,
    server: Arc<Server>,
    credential: Option<crate::server::SocketCredential>,
    browser_device: Option<String>,
    bridge: bool,
    answers: bool,
    watch: bool,
    public: Option<crate::public::PublicSocket>,
    local_route: bool,
    here: bool,
) {
    let may_link = local_route && public.is_none() && browser_device.is_some() && !bridge && !answers;
    let (public_check, mut public_ended, public_gone, turns) = match public {
        Some(hold) => (Some(hold.check), Some(hold.ended), Some(hold.session_gone), Some(hold.turns)),
        None => (None, None, None, None),
    };
    let (mut to_browser, mut from_browser) = socket.split();
    let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
    let writer_device = browser_device.clone();
    let writer_server = server.clone();
    let (closed, mut writer_closed) = tokio::sync::oneshot::channel::<()>();
    // Sent when the internet session ended: the writer sends the close frame and nothing more.
    let (stop, mut stop_writer) = tokio::sync::oneshot::channel::<()>();
    let writer = tokio::spawn(async move {
        loop {
            let value = tokio::select! {
                biased;
                Ok(()) = &mut stop_writer => {
                    let close = Message::Close(Some(axum::extract::ws::CloseFrame { code: axum::extract::ws::close_code::POLICY, reason: "session ended".into() }));
                    let _ = tokio::time::timeout(Duration::from_secs(2), to_browser.send(close)).await;
                    break;
                }
                value = outgoing.recv() => match value {
                    Some(value) => value,
                    None => break,
                },
            };
            if let Some(cookie) = &writer_device
                && !writer_server.browser_device_alive(cookie).await
            {
                break;
            }
            if to_browser.send(Message::Text(value.to_string().into())).await.is_err() {
                break;
            }
        }
        let _ = closed.send(());
    });
    // The launcher's lines while a server this process started gets going.
    let mut stderr = server.app_server.stderr();
    let stderr_out = out.clone();
    let stderr_task = tokio::spawn(async move {
        loop {
            match stderr.recv().await {
                Ok(line) => {
                    let _ = stderr_out.send(event("work://stderr", Value::String(line)));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });
    let tab_id = server.new_tab_id();
    let mut tab = Tab {
        id: tab_id,
        server,
        out: out.clone(),
        upstream_tx: None,
        upstream_writer: None,
        timer_task: None,
        reader: None,
        shared: Arc::new(if bridge { Shared::for_bridge_tab(tab_id) } else { Shared::for_tab(tab_id) }),
        bridge,
        answers,
        watch,
        may_link,
        host: None,
    };
    if let Some(slots) = turns {
        let _ = tab.shared.public_turns.set(PublicTurns::new(slots));
    }
    let mut check_device = tokio::time::interval(Duration::from_secs(30));
    check_device.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // A machine that becomes a node of a cluster, or waits for one, closes its open tabs too (primary_only.rs).
    let mut check_role = tokio::time::interval(Duration::from_secs(5));
    check_role.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut session_ended = false;
    loop {
        let frame = tokio::select! {
            _ = check_role.tick() => {
                if tab.server.primary.ends_tabs(here) { break; }
                continue;
            }
            _ = &mut writer_closed => break,
            _ = session_end(&mut public_ended) => {
                session_ended = true;
                break;
            }
            _ = check_device.tick(), if browser_device.is_some() || credential.is_some() => {
                if let Some(cookie) = &browser_device && !tab.server.browser_device_alive(cookie).await { break; }
                if let Some(credential) = &credential && tab.server.socket_credential_ended(credential).await { break; }
                continue;
            }
            frame = from_browser.next() => frame,
        };
        let Some(Ok(frame)) = frame else { break };
        let text = match frame {
            Message::Text(text) => text,
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(call) = serde_json::from_str::<Value>(text.as_str()) else { continue };
        let id = call.get("call").cloned().unwrap_or(Value::Null);
        if let Some(cookie) = &browser_device
            && !tab.server.browser_device_alive(cookie).await
        {
            break;
        }
        if let Some(check) = &public_check
            && !check().await
        {
            session_ended = true;
            break;
        }
        if let Some(crate::server::PairedDevice { token, .. }) = credential.as_ref().and_then(|credential| credential.device.as_ref()) {
            let Some(device) = crate::auth::device_for_token(&tab.server.config.state_dir, token) else {
                let _ = out.send(json!({ "answer": id, "error": "This device's pairing was revoked." }));
                break;
            };
            tab.watch = device.scope == crate::auth::Scope::Watch;
        }
        if let Some(credential) = &credential
            && tab.server.socket_credential_ended(credential).await
        {
            let _ = out.send(json!({ "answer": id, "error": "This link's sign-in has ended." }));
            break;
        }
        let message = &call["message"];
        let result = tab.handle(message.clone()).await;
        if public_check.is_some() { crate::public_log::relay_result(&tab.server.policy, message, result.is_ok()).await; }
        let answer = match result {
            Ok(result) => json!({ "answer": id, "result": result }),
            Err(error) => json!({ "answer": id, "error": error }),
        };
        let _ = out.send(answer);
    }
    if session_ended {
        let _ = stop.send(());
        tab.forget_requests();
        // The session's access ends with it: a turn running in the tab's threads is not left at
        // work on the app-server (which keeps a turn going when a connection closes). A socket
        // closed while its session lives on (the account's sixth socket, a primary that could not
        // be asked) leaves its turns running.
        if public_gone.as_ref().is_some_and(|gone| gone()) {
            tab.interrupt_running_turns().await;
        }
    }
    tab.close(false).await;
    stderr_task.abort();
    // The writer ends when the last sender is gone, and the tab holds one.
    drop(tab);
    drop(out);
    let mut writer = writer;
    if !session_ended {
        let _ = writer.await;
    } else if tokio::time::timeout(Duration::from_secs(5), &mut writer).await.is_err() {
        // A browser that does not read: the close frame is not waited for.
        writer.abort();
        let _ = writer.await;
    }
    // The session's hold (and the socket's place in the account's count) goes last.
    drop(public_ended);
}

impl Tab {
    async fn handle(&mut self, message: Value) -> Result<Value, String> {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or_default().to_string();
        match kind.as_str() {
            "work/start" => match message.get("host").filter(|host| !host.is_null()) {
                Some(host) => self.start_host(host.as_str().unwrap_or_default()).await,
                None if self.host.is_some() => Err("This page is open on a linked computer. Reload it for this one.".into()),
                None => {
                    self.shared.bounded.store(message["bounded"] == true, Ordering::Relaxed);
                    self.start().await
                }
            },
            "work/send" if self.host.is_some() => {
                self.send_host(message.get("message").unwrap_or(&Value::Null)).map(|()| Value::Null)
            }
            "work/send" => {
                // A trace beside the message counts only from a phone bridge: a program that signed in
                // for this account. A page's is not read, whoever it names.
                let parent = message.get("traceparent").filter(|_| self.bridge).and_then(Value::as_str).and_then(TraceContext::parse);
                let waited_ms = message.get("waited_ms").and_then(Value::as_f64);
                let inner = message.get("message").cloned().unwrap_or(Value::Null);
                let id = inner["id"].to_string();
                if message["bounded"] == true {
                    self.shared.asks_past(&inner);
                }
                let sent = self.send(inner, waited_ms, parent).await;
                if sent.is_err() {
                    self.shared.past.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                }
                sent.map(|()| Value::Null)
            }
            "work/stop" => {
                self.close(true).await;
                Ok(Value::Null)
            }
            "work/airgapped" => {
                let thread = message.get("thread").and_then(Value::as_str).filter(|id| ask::valid_thread_id(id));
                let resolved = ragon_airgapped::resolve(&[thread.unwrap_or_default()]);
                Ok(json!({ "level": resolved.level.name(), "source": resolved.source.label() }))
            }
            // A browser has no chat window to open, no launch target, and its own window controls.
            "work/open-chat" | "work/target" | "context-menu" | "window/minimize" | "window/maximize" | "window/close" => {
                Ok(Value::Null)
            }
            other => Err(format!("the Ragon UI does not send {other}")),
        }
    }

    /// Forgets a connection the server closed, so the next `work/start` opens a new one.
    fn drop_finished(&mut self) {
        if self.reader.as_ref().is_some_and(JoinHandle::is_finished) {
            if let Some(task) = self.timer_task.take() {
                task.abort();
            }
            if let Some(task) = self.upstream_writer.take() {
                task.abort();
            }
            self.upstream_tx = None;
            self.shared.desk_openers.lock().unwrap_or_else(|p| p.into_inner()).clear();
            self.reader = None;
        }
    }

    async fn start(&mut self) -> Result<Value, String> {
        self.drop_finished();
        if self.upstream_tx.is_some() {
            return Ok(self.started(false));
        }
        let (upstream, started) = self.server.app_server.connect().await?;
        *self.shared.traces.lock().unwrap_or_else(|p| p.into_inner()) =
            self.server.telemetry.turns("web.submit", "web.turn");
        let (mut sink, mut stream) = upstream.split();
        let (upstream_tx, mut upstream_rx) = mpsc::unbounded_channel::<UpstreamMessage>();
        let upstream_writer = tokio::spawn(async move {
            while let Some(msg) = upstream_rx.recv().await {
                let last = matches!(msg, UpstreamMessage::Close(_));
                if sink.send(msg).await.is_err() || last {
                    break;
                }
            }
        });
        self.upstream_tx = Some(upstream_tx.clone());
        self.server.login.register(self.id, upstream_tx.clone());
        self.upstream_writer = Some(upstream_writer);

        let (server_timer, shared_timer, tx_timer) = (self.server.clone(), self.shared.clone(), upstream_tx.clone());
        let timer_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                interval.tick().await;
                check_repo_watches(&server_timer, &shared_timer, &tx_timer);
            }
        });
        self.timer_task = Some(timer_task);

        let (server, shared, out, tab, tx_deliver) = (self.server.clone(), self.shared.clone(), self.out.clone(), self.id, upstream_tx);
        let answers = self.answers;
        self.reader = Some(tokio::spawn(async move {
            while let Some(Ok(frame)) = stream.next().await {
                let text = match frame {
                    UpstreamMessage::Text(text) => text.as_str().to_string(),
                    UpstreamMessage::Close(_) => break,
                    _ => continue,
                };
                if answers {
                    // The restricted link consumes its own tool requests inside the server.
                    // Await each search here so a single connection cannot queue child processes.
                    if text.len() > 256 * 1024 {
                        break;
                    }
                    if let Ok(value) = serde_json::from_str::<Value>(&text)
                        && value["method"] == "item/tool/call"
                    {
                        let params = &value["params"];
                        let thread = params["threadId"].as_str().unwrap_or_default();
                        let active = shared.answer_threads.lock().unwrap_or_else(|p| p.into_inner())
                            .get(thread).cloned().flatten();
                        let cwd = ask::folder_of(&server.ask_root(), thread);
                        let sealed = cwd.is_none() || crate::server::thread_airgapped_on(None, None)
                            || crate::server::thread_airgapped_on(Some(thread), cwd.as_deref());
                        let result = ask::answer_search(&server.config.launch.ragon, params, active.as_deref(), sealed).await;
                        let _ = tx_deliver.send(UpstreamMessage::text(json!({"id":value["id"], "result":result}).to_string()));
                        continue;
                    }
                }
                receive(&server, &shared, &out, tab, &text, &tx_deliver);
            }
            shared.pending.lock().unwrap_or_else(|p| p.into_inner()).clear();
            shared.asked.lock().unwrap_or_else(|p| p.into_inner()).clear();
            shared.held.lock().unwrap_or_else(|p| p.into_inner()).clear();
            shared.answer_threads.lock().unwrap_or_else(|p| p.into_inner()).clear();
            shared.openers.lock().unwrap_or_else(|p| p.into_inner()).clear();
            shared.internal_ids.lock().unwrap_or_else(|p| p.into_inner()).clear();
            if let Some(turns) = shared.public_turns.get() {
                turns.disconnected(true);
            }
            shared.trace(TurnTraces::disconnected);
            server.forget_tab(tab);
            let _ = out.send(event("work://exit", Value::Null));
        }));
        Ok(self.started(started))
    }

    /// Opens this tab on a host linked to the account instead of this node (phone_hosts.rs). Nothing of
    /// this node goes there: no sign-in of the page, no folder, no repository watch.
    async fn start_host(&mut self, host: &str) -> Result<Value, String> {
        self.drop_finished();
        if !self.may_link || self.watch || !crate::phone_hosts::id_ok(host) || !crate::phone_hosts::on(&self.server) {
            return Err("This page cannot open a linked computer.".into());
        }
        if self.upstream_tx.is_some() || self.host.as_deref().is_some_and(|own| own != host) {
            return Err("This page is already open on a computer. Reload it for another one.".into());
        }
        let (mut sink, mut stream) = crate::phone_hosts::connect(&self.server, host).await?.split();
        self.host = Some(host.to_string());
        let (upstream_tx, mut upstream_rx) = mpsc::unbounded_channel::<UpstreamMessage>();
        self.upstream_writer = Some(tokio::spawn(async move {
            while let Some(message) = upstream_rx.recv().await {
                let last = matches!(message, UpstreamMessage::Close(_));
                if sink.send(message).await.is_err() || last {
                    break;
                }
            }
        }));
        self.upstream_tx = Some(upstream_tx);
        let (server, shared, out) = (self.server.clone(), self.shared.clone(), self.out.clone());
        self.reader = Some(tokio::spawn(async move {
            use crate::phone_hosts::FromHost;
            while let Some(Ok(frame)) = stream.next().await {
                let text = match frame {
                    UpstreamMessage::Text(text) => text,
                    UpstreamMessage::Close(_) => break,
                    _ => continue,
                };
                let Ok(mut value) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                if !crate::phone_hosts::on(&server) {
                    break;
                }
                let past = shared.is_past(&mut value);
                shared.follow(&value, &out);
                let mut pending = shared.pending.lock().unwrap_or_else(|p| p.into_inner());
                match crate::phone_hosts::from_host(&value) {
                    FromHost::Hide => continue,
                    FromHost::Approval(id) => {
                        pending.insert(id);
                    }
                    FromHost::Resolved(id) => {
                        pending.remove(&id);
                    }
                    FromHost::Show => {}
                }
                drop(pending);
                if past {
                    phone_history::trim(&mut value);
                } else {
                    phone_history::live(&mut value, text.len());
                }
                let _ = out.send(event("work://message", value));
            }
            shared.pending.lock().unwrap_or_else(|p| p.into_inner()).clear();
            shared.asked.lock().unwrap_or_else(|p| p.into_inner()).clear();
            let _ = out.send(event("work://exit", Value::Null));
        }));
        Ok(json!({ "started": false }))
    }

    /// One message of the page to its linked host.
    fn send_host(&mut self, message: &Value) -> Result<(), String> {
        self.drop_finished();
        if !crate::phone_hosts::on(&self.server) {
            return Err("This page cannot open a linked computer.".into());
        }
        let Some(upstream_tx) = self.upstream_tx.as_ref() else {
            return Err("the linked computer is not connected".to_string());
        };
        // This is the last of our side on the way to that computer.
        let asked = self.shared.asked.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(refused) = asked.refusal(message) {
            return Err(refused.into());
        }
        let mut pending = self.shared.pending.lock().unwrap_or_else(|p| p.into_inner());
        let message = crate::phone_hosts::page_message(message, |id| pending.contains(id))?;
        self.shared.asks_past(&message);
        upstream_tx.send(UpstreamMessage::text(message.to_string())).map_err(|_| "the linked computer is not connected".to_string())?;
        if message.get("method").is_none() {
            pending.remove(&message["id"].to_string());
        }
        Ok(())
    }

    /// The answer to `work/start`. `telemetry` is there only while this tab's turns are traced: the
    /// page then says how long it held each.
    fn started(&self, started: bool) -> Value {
        let mut answer = json!({ "served_model": self.server.served_model(), "slower_mode": self.server.slower_mode(), "started": started, "ask_root": self.ask_root() });
        self.shared.trace(|_| answer["telemetry"] = json!(true));
        answer
    }

    /// Where Ask threads' folders are, as the server will name their `cwd` (canonical), so the UI
    /// can tell Ask threads from Work's projects.
    fn ask_root(&self) -> String {
        let root = self.server.ask_root();
        let _ = crate::auth::private_dir(&root);
        plain_path(root.canonicalize().unwrap_or(root).to_string_lossy().into_owned())
    }

    async fn send(&mut self, message: Value, waited_ms: Option<f64>, parent: Option<TraceContext>) -> Result<(), String> {
        self.drop_finished();
        let Some(upstream_tx) = self.upstream_tx.as_ref() else {
            return Err("the agent's server is not running".to_string());
        };
        let message = watch_message(self.watch, message)?;
        if message.get("method").is_some() && let Some(id) = message.get("id")
            && self.shared.desk_openers.lock().unwrap_or_else(|p| p.into_inner()).contains_key(&id.to_string()) {
            return Err("A desk request with this ID is already pending.".into());
        }
        let policy = &self.server.policy;
        // A named prompt's text is read before vetting: composing it may take a moment.
        let named = message
            .get("method")
            .and_then(Value::as_str)
            .filter(|method| policy.prompt_openers.contains(*method))
            .and_then(|_| message.get("params")?.get(&policy.prompt_field)?.as_str())
            .filter(|name| *name != "default" && (policy.named_prompts.contains(*name) || policy.desk_prompts.contains(*name)))
            .map(str::to_string);
        let ask_root = self.server.ask_root();
        let compose_cwd = message
            .pointer("/params/cwd")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .filter(|cwd| crate::chat_repos::repo_checkout(&self.server.config.codex_home, cwd).is_some())
            .unwrap_or_else(|| ask_root.clone());
        let is_repo_prompt = named.as_ref().is_some_and(|name| policy.repo_prompts.contains(name));
        let is_desk_prompt = named.as_ref().is_some_and(|name| policy.desk_prompts.contains(name));
        let composed = match named {
            Some(name) => {
                // A desk thread reads the text of the prompt for Work from a phone.
                let source = if is_desk_prompt { crate::desk_phone::PROMPT_TEXT } else { name.as_str() };
                let text = crate::prompts::composed(&self.server.config.launch, source, &compose_cwd).await?;
                Some((name, text))
            }
            None => None,
        };
        // The configured level, as `ragon airgapped` prints it: installs and plugins follow it.
        let airgapped_on = ragon_airgapped::resolve(&[]).level == ragon_airgapped::Level::On;
        let thread_folder = message
            .pointer("/params/threadId")
            .and_then(Value::as_str)
            .and_then(|thread| self.shared.places.lock().unwrap_or_else(|p| p.into_inner()).get(thread).cloned());
        let mut prompts = ask::MessagePrompts {
            root: &ask_root,
            composed,
            created: Mutex::new(None),
            airgapped_on,
            thread_folder,
        }
        .with_bridge(self.bridge)
        .with_answers_only(self.answers)
        .with_server(&self.server);
        if self.answers {
            let openers = self.shared.openers.lock().unwrap_or_else(|p| p.into_inner());
            let owned = self.shared.answer_threads.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(id) = message.get("id") {
                if !(id.is_i64() || id.as_str().is_some_and(|s| s.len() <= 128))
                    || openers.contains_key(&id.to_string())
                {
                    return Err("invalid or outstanding answers request id".into());
                }
            }
            if message["method"] == "thread/start" && openers.len() + owned.len() >= 128 {
                return Err("too many answers threads".into());
            }
            prompts.owned_thread = message.pointer("/params/threadId").and_then(Value::as_str)
                .filter(|id| owned.contains_key(*id)).map(str::to_owned);
        }
        if message.get("method").is_none() {
            // Held until the answer is sent: an approval is for what its card showed (`seen`), by the
            // last message the server wrote. A refused one leaves the request waiting.
            let asked = self.shared.asked.lock().unwrap_or_else(|p| p.into_inner());
            // A phone bridge writes its question from the request and sends no `seen`. Its answer too holds
            // only the fields that the request that waits takes, and approves only what still waits.
            let bridge = self.shared.bridge && message.get("seen").is_none();
            if let Some(refused) = if bridge { asked.refusal_unseen(&message) } else { asked.refusal(&message) } {
                return Err(refused.into());
            }
            let mut answer = message;
            if let Some(answer) = answer.as_object_mut() {
                answer.remove("seen");
            }
            let vetted = policy.vet_outgoing(&answer, &mut self.shared.pending.lock().unwrap_or_else(|p| p.into_inner()), &prompts)?;
            if let Some(id) = vetted.get("id") {
                self.server.chat_repos.resolve_pending_approval(&id.to_string());
            }
            return upstream_tx.send(UpstreamMessage::Text(vetted.to_string().into())).map_err(|err| format!("could not reach the agent's server: {err}"));
        }
        let mut vetted = {
            let mut pending = self.shared.pending.lock().unwrap_or_else(|p| p.into_inner());
            policy.vet_outgoing(&message, &mut pending, &prompts)?
        };
        check_bridge_repo_turn(&self.server, self.bridge, &vetted)?;
        if self.bridge && crate::phone_browser::on(&self.server.config.codex_home) {
            crate::phone_browser::name_thread(&mut vetted);
        }
        if let Some(thread_id) = vetted.pointer("/params/threadId").and_then(Value::as_str) {
            self.server.chat_repos.note_tab_thread(self.shared.tab_id, thread_id);
        }
        // A thread that will work in an Ask folder: once the server names it, so is the folder.
        let method = vetted.get("method").and_then(Value::as_str);
        let opener = method.is_some_and(|m| policy.thread_openers.contains(m));
        let is_repo_fork = method == Some("thread/fork")
            && vetted
                .pointer("/params/threadId")
                .and_then(Value::as_str)
                .is_some_and(|id| crate::chat_repos::repo_thread_cwd(&self.server.config.codex_home, id).is_some());
        if opener
            && let (Some(id), Some(cwd)) = (vetted.get("id"), vetted.get("params").and_then(|p| p.get("cwd")).and_then(Value::as_str))
        {
            let desk_fork = if method == Some("thread/fork") {
                let parent = vetted.pointer("/params/threadId").and_then(Value::as_str).unwrap_or_default();
                crate::desk_phone::recorded_folder(&self.server.config.codex_home, parent).map_err(|e| e.to_string())?
            } else { None };
            if is_desk_prompt || desk_fork.is_some() {
                self.shared.track_desk_opener(id.to_string(), desk_fork.unwrap_or_else(|| PathBuf::from(cwd)))?;
            } else if ask::is_folder(&ask_root, std::path::Path::new(cwd)) {
                self.shared.openers.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), PathBuf::from(cwd));
            } else if is_repo_prompt || is_repo_fork {
                self.shared.repo_openers.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), PathBuf::from(cwd));
            }
        }
        if method == Some("turn/start") {
            if let Some(thread_id) = vetted.pointer("/params/threadId").and_then(Value::as_str) {
                if let Some(record) = self.server.chat_repos.find_by_app_thread(&self.server.config.codex_home, thread_id) {
                    let settings = ChatReposSettings::load_from(self.server.config.user_config.as_deref());
                    if let Err(err) = self.server.chat_repos.check_budget_before_turn(&record, settings.tokens_per_day) {
                        return Err(err);
                    }
                }
                if let Some(id) = vetted.get("id") {
                    self.shared.turn_start_threads.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), thread_id.to_string());
                }
            }
        }
        if let Some(turns) = self.shared.public_turns.get()
            && let Some(method) = method
            && TURN_REQUESTS.contains(&method)
            && let Some(thread) = vetted.pointer("/params/threadId").and_then(Value::as_str)
        {
            turns.take(&self.server, method, thread, &vetted).await?;
        }
        // A duration, because a phone's clock is not this machine's.
        let waited = waited_ms.filter(|ms| (0.0..=WAITED_MAX_MS).contains(ms)).unwrap_or_default();
        self.shared.trace(|traces| {
            if let Some(turn) = traces.begin(&vetted, Duration::from_secs_f64(waited / 1000.0), parent) {
                vetted["trace"] = json!({ "traceparent": turn.header() });
                if let Some(may_leave) = self.may_leave(&vetted) {
                    traces.exportable_while(may_leave);
                }
            }
        });
        upstream_tx.send(UpstreamMessage::Text(vetted.to_string().into())).map_err(|err| {
            self.shared.trace(|traces| traces.unsent(&vetted["id"]));
            if let Some(turns) = self.shared.public_turns.get() {
                turns.answered(&vetted["id"].to_string(), &json!({ "error": "not sent" }));
            }
            format!("could not reach the agent's server: {err}")
        })
    }

    /// Whether the records of the turn `request` starts may leave the machine, asked for each of them:
    /// `None` unless export is on, this tab knows where the thread works and it is not air-gapped.
    fn may_leave(&self, request: &Value) -> Option<impl Fn() -> bool + Send + Sync + use<>> {
        let config = self.server.config.codex_home.join("config.toml");
        let export = move || ragon_log::telemetry::export_enabled_in(&config);
        if !export() {
            return None;
        }
        let thread = request.pointer("/params/threadId")?.as_str()?;
        let place = self.shared.places.lock().unwrap_or_else(|p| p.into_inner()).get(thread).cloned()?;
        let asked = request.pointer("/params/cwd").and_then(Value::as_str).map(PathBuf::from);
        let folders: Vec<&std::path::Path> = std::iter::once(place.as_path()).chain(asked.as_deref()).collect();
        let open = ragon_airgapped::Open::now(&[thread], &folders)?;
        Some(move || export() && open.still())
    }

    /// Closes this tab's connection; the server itself goes on for other tabs and other clients.
    /// Asks the app-server to interrupt every turn this tab heard start and not complete, except a
    /// scheduled one (its runner owns it, not the session that ended), and waits (at most 2 s) for its
    /// answers, so the requests are written before the connection closes.
    async fn interrupt_running_turns(&self) {
        let Some(tx) = &self.upstream_tx else { return };
        let running: Vec<(String, String)> = self.shared.running_turns.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
        let asked = tokio::time::Instant::now();
        let wanted = || asked.elapsed() < OWNER_WAIT * 2;
        let scheduled = futures::future::join_all(running.iter().map(|(thread, turn)| is_heartbeat_turn(&self.server, thread, turn, wanted))).await;
        let running: Vec<_> = running.into_iter().zip(scheduled).filter_map(|(turn, scheduled)| (!scheduled).then_some(turn)).collect();
        if running.is_empty() {
            return;
        }
        for (thread_id, turn_id) in &running {
            send_interrupt(&self.shared, tx, thread_id, turn_id);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline && !self.shared.internal_ids.lock().unwrap_or_else(|p| p.into_inner()).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Leaves the requests this tab still keeps back to the heartbeat's runner.
    fn forget_requests(&self) {
        self.shared.held.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    async fn close(&mut self, announce: bool) {
        self.forget_requests();
        if let Some(tx) = self.upstream_tx.take() {
            let _ = tx.send(UpstreamMessage::Close(None));
        }
        if let Some(task) = self.timer_task.take() {
            task.abort();
        }
        let writer = self.upstream_writer.take();
        if let Some(reader) = self.reader.take() {
            reader.abort();
            let _ = reader.await;
            // The reader may have kept one more before it ended.
            self.forget_requests();
            self.shared.pending.lock().unwrap_or_else(|p| p.into_inner()).clear();
            self.shared.answer_threads.lock().unwrap_or_else(|p| p.into_inner()).clear();
            self.shared.openers.lock().unwrap_or_else(|p| p.into_inner()).clear();
            self.shared.internal_ids.lock().unwrap_or_else(|p| p.into_inner()).clear();
            self.shared.past.lock().unwrap_or_else(|p| p.into_inner()).clear();
            self.shared.desk_openers.lock().unwrap_or_else(|p| p.into_inner()).clear();
            if let Some(turns) = self.shared.public_turns.get() {
                turns.disconnected(false);
            }
            self.shared.trace(TurnTraces::disconnected);
            self.server.forget_tab(self.id);
            if announce {
                let _ = self.out.send(event("work://exit", Value::Null));
            }
        }
        // The page was told that its answers were taken: they go out before the connection ends (#6940).
        if let Some(mut writer) = writer
            && tokio::time::timeout(UPSTREAM_FLUSH, &mut writer).await.is_err()
        {
            writer.abort();
        }
    }
}

/// The requests that put input into an existing thread, each naming it in `params.threadId`.
const BRIDGE_REPO_INPUT_REQUESTS: [&str; 8] = [
    "turn/start",
    "turn/steer",
    "thread/queue/add",
    "thread/queue/update",
    "thread/queue/start",
    "thread/goal/set",
    "thread/shellCommand",
    "review/start",
];

/// What a device with the `watch` scope may send: reading and following threads, nothing that
/// starts, steers, answers or changes anything (SYNC §5.1, O4). Files, git and search outside a
/// thread are not reading a thread either.
const WATCH_REQUESTS: &[&str] = &[
    "initialize",
    "account/read",
    "config/read",
    "configRequirements/read",
    "model/list",
    "permissionProfile/list",
    "collaborationMode/list",
    "project/list",
    "project/read",
    "thread/resume",
    "thread/list",
    "thread/read",
    "thread/loaded/list",
    "thread/turns/list",
    "thread/items/list",
    "thread/search",
    "thread/unsubscribe",
    "thread/queue/list",
    "thread/goal/get",
    "memory/status",
    "skills/list",
    "plugin/list",
    "plugin/read",
    "plugin/installed",
    "hooks/list",
    "mcpServerStatus/list",
    "app/list",
];

/// A `watch` device's message, refused unless it only reads or follows: an answer to the
/// server's request (an approval) is refused, and `thread/resume` keeps only the thread it
/// follows, so it cannot change the thread's model, folder or sandbox on the way, and whether only
/// the newest turn comes with it.
pub fn watch_message(watch: bool, message: Value) -> Result<Value, String> {
    if !watch {
        return Ok(message);
    }
    let refused = || "This device may watch threads only; ask for control in Settings › Devices on the Ragon machine.".to_string();
    let method = message.get("method").and_then(Value::as_str);
    let request = message.get("id").is_some();
    match method {
        Some("initialized") if !request => Ok(message),
        Some("thread/resume") if request => {
            let thread = message.pointer("/params/threadId").cloned().ok_or_else(refused)?;
            let newest = message.pointer("/params/initialTurnsPage").is_some_and(Value::is_object);
            let params = if newest { phone_history::resume(&thread) } else { json!({ "threadId": thread }) };
            Ok(json!({ "id": message["id"], "method": "thread/resume", "params": params }))
        }
        Some(method) if request && WATCH_REQUESTS.contains(&method) => Ok(message),
        _ => Err(refused()),
    }
}

/// Defense in depth: refuses a `bridge=1` session's request that puts input into a repository
/// thread (a turn, a steer, a queued message, a goal, a shell command or a review) when the
/// thread's record's `bridge` is `telegram` or `discord` (CHAT_REPOS §2, §5.3).
pub fn check_bridge_repo_turn(server: &Server, bridge: bool, vetted: &Value) -> Result<(), String> {
    if !bridge {
        return Ok(());
    }
    let method = vetted.get("method").and_then(Value::as_str);
    if !method.is_some_and(|m| BRIDGE_REPO_INPUT_REQUESTS.contains(&m)) {
        return Ok(());
    }
    let Some(thread_id) = vetted.pointer("/params/threadId").and_then(Value::as_str) else {
        return Ok(());
    };
    if let Some(record) = server
        .chat_repos
        .find_by_app_thread(&server.config.codex_home, thread_id)
        && matches!(record.bridge.as_str(), "telegram" | "discord")
    {
        return Err("Repo work happens in the app.".to_string());
    }
    Ok(())
}

fn send_steer(
    shared: &Shared,
    upstream_tx: &mpsc::UnboundedSender<UpstreamMessage>,
    thread_id: &str,
    turn_id: &str,
    text: &str,
) {
    let id = next_internal_id();
    shared.internal_ids.lock().unwrap_or_else(|p| p.into_inner()).insert(id);
    let msg = json!({
        "id": id,
        "method": "turn/steer",
        "params": {
            "threadId": thread_id,
            "expectedTurnId": turn_id,
            "input": [
                {
                    "type": "text",
                    "text": text,
                    "text_elements": []
                }
            ]
        }
    });
    let _ = upstream_tx.send(UpstreamMessage::Text(msg.to_string().into()));
}

fn send_interrupt(
    shared: &Shared,
    upstream_tx: &mpsc::UnboundedSender<UpstreamMessage>,
    thread_id: &str,
    turn_id: &str,
) {
    let id = next_internal_id();
    shared.internal_ids.lock().unwrap_or_else(|p| p.into_inner()).insert(id);
    let msg = json!({
        "id": id,
        "method": "turn/interrupt",
        "params": {
            "threadId": thread_id,
            "turnId": turn_id
        }
    });
    let _ = upstream_tx.send(UpstreamMessage::Text(msg.to_string().into()));
}

/// Evaluates live turn watches owned by `shared.tab_id` and issues `turn/steer` or `turn/interrupt`
/// to the app-server as needed.
pub fn check_repo_watches(
    server: &Server,
    shared: &Shared,
    upstream_tx: &mpsc::UnboundedSender<UpstreamMessage>,
) {
    let actions = server.chat_repos.check_watches_for_tab(shared.tab_id);
    for (thread_id, turn_id, verdict) in actions {
        match verdict {
            RepoVerdict::Steer(text) => {
                send_steer(shared, upstream_tx, &thread_id, &turn_id, &text);
            }
            RepoVerdict::Interrupt(_) => {
                send_interrupt(shared, upstream_tx, &thread_id, &turn_id);
            }
        }
    }
}

/// Handles item, turn, and token-usage notifications for repository bounds and daily budgets.
pub fn handle_notification_repo_limits(
    server: &Server,
    shared: &Shared,
    method: &str,
    params: Option<&Value>,
    upstream_tx: &mpsc::UnboundedSender<UpstreamMessage>,
) {
    let Some(params) = params else { return };
    if let Some(thread_id) = params.get("threadId").and_then(Value::as_str) {
        server.chat_repos.note_tab_thread(shared.tab_id, thread_id);
        let mut running = shared.running_turns.lock().unwrap_or_else(|p| p.into_inner());
        match (method, params.pointer("/turn/id").and_then(Value::as_str)) {
            ("turn/started", Some(turn_id)) => {
                running.insert(thread_id.to_string(), turn_id.to_string());
            }
            ("turn/completed" | "thread/closed", _) => {
                running.remove(thread_id);
            }
            _ => {}
        }
    }
    match method {
        "turn/started" => {
            if let (Some(thread_id), Some(turn_id)) = (
                params.get("threadId").and_then(Value::as_str),
                params.pointer("/turn/id").and_then(Value::as_str),
            ) {
                if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, thread_id) {
                    let settings = ChatReposSettings::load_from(server.config.user_config.as_deref());
                    let limits = RepoLimits::from_settings(&settings);
                    let now_ms = server.chat_repos.now_ms();
                    let watch = RepoWatch::new(now_ms, limits);
                    if server.chat_repos.register_turn_watch(
                        &record,
                        turn_id,
                        thread_id,
                        shared.tab_id,
                        watch,
                    ) {
                        check_repo_watches(server, shared, upstream_tx);
                    }
                }
            }
        }
        "item/started" => {
            let thread_id = params.get("threadId").and_then(Value::as_str);
            let turn_id = params.get("turnId").and_then(Value::as_str);
            let kind = params.pointer("/item/type").and_then(Value::as_str).unwrap_or_default();
            let item_id = params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default();
            if server.chat_repos.on_item_started_for_tab(shared.tab_id, thread_id, turn_id, kind, item_id) {
                check_repo_watches(server, shared, upstream_tx);
            }
        }
        "item/completed" => {
            let thread_id = params.get("threadId").and_then(Value::as_str);
            let turn_id = params.get("turnId").and_then(Value::as_str);
            let item_id = params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default();
            if server.chat_repos.on_item_completed_for_tab(shared.tab_id, thread_id, turn_id, item_id) {
                check_repo_watches(server, shared, upstream_tx);
            }
        }
        "thread/tokenUsage/updated" => {
            let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
            if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, thread_id) {
                let cumulative = params
                    .pointer("/tokenUsage/total/totalTokens")
                    .or_else(|| params.pointer("/total/totalTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                // Restored history after a resume or fork also has a last-call count.
                // Charge it only when the notification belongs to a live turn.
                let first_delta = params.get("turnId").and_then(Value::as_str)
                    .filter(|turn| shared.running_turns.lock().unwrap_or_else(|p| p.into_inner())
                        .get(thread_id).is_some_and(|running| running == turn))
                    .and_then(|_| params.pointer("/tokenUsage/last/totalTokens").and_then(Value::as_u64))
                    .unwrap_or(0);
                let settings = ChatReposSettings::load_from(server.config.user_config.as_deref());
                if let Some((t_id, turn_id, text)) = server.chat_repos.on_token_usage_for_tab(
                    shared.tab_id,
                    &record,
                    thread_id,
                    settings.tokens_per_day,
                    cumulative,
                    first_delta,
                ) {
                    send_steer(shared, upstream_tx, &t_id, &turn_id, &text);
                }
                check_repo_watches(server, shared, upstream_tx);
            }
        }
        "turn/completed" => {
            let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
            let turn_id = params.pointer("/turn/id").and_then(Value::as_str);
            server.chat_repos.remove_turn_watch(turn_id, thread_id);
            server.chat_repos.clear_pending_approvals_for_thread(thread_id);
            let err_msg = params.pointer("/turn/error/message").and_then(Value::as_str).unwrap_or("");
            let details = params.pointer("/turn/error/additionalDetails").and_then(Value::as_str).unwrap_or("");
            let err_str = params.pointer("/turn/error").and_then(Value::as_str).unwrap_or("");
            let is_busy = err_msg.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK)
                || details.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK)
                || err_str.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK);
            if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, thread_id) {
                let dedup_key = turn_id.unwrap_or("turn");
                if is_busy {
                    server.chat_repos.record_event_for_record(
                        &record,
                        Some(thread_id),
                        Some(dedup_key),
                        crate::chat_repos::RepoEventKind::Busy,
                    );
                } else {
                    let status = params
                        .pointer("/turn/status")
                        .and_then(Value::as_str)
                        .unwrap_or("completed");
                    match status {
                        "interrupted" => {
                            server.chat_repos.record_event_for_record(
                                &record,
                                Some(thread_id),
                                Some(dedup_key),
                                crate::chat_repos::RepoEventKind::TurnStopped,
                            );
                        }
                        "failed" => {
                            server.chat_repos.record_event_for_record(
                                &record,
                                Some(thread_id),
                                Some(dedup_key),
                                crate::chat_repos::RepoEventKind::TurnFailed,
                            );
                        }
                        "completed" => {
                            if !server
                                .chat_repos
                                .has_event_dedup(thread_id, dedup_key, "turn_finished")
                            {
                                let files = crate::chat_repos::count_porcelain_lines_sync(
                                    server,
                                    std::path::Path::new(&record.dir),
                                );
                                server.chat_repos.record_event_for_record(
                                    &record,
                                    Some(thread_id),
                                    Some(dedup_key),
                                    crate::chat_repos::RepoEventKind::TurnFinished { files },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        "error" => {
            let err_msg = params
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| params.get("message").and_then(Value::as_str))
                .unwrap_or("");
            if err_msg.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK) {
                let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
                if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, thread_id) {
                    let turn_id = params.get("turnId").and_then(Value::as_str).unwrap_or("error");
                    server.chat_repos.record_event_for_record(
                        &record,
                        Some(thread_id),
                        Some(turn_id),
                        crate::chat_repos::RepoEventKind::Busy,
                    );
                }
            }
        }
        "thread/archived"
            if ragon_automations_sched::ragon_automations::chat_heartbeats_enabled(
                &server.config.codex_home,
            ) =>
        {
            let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
            let _ = ragon_automations_sched::pause_heartbeats_for_thread(
                &server.config.codex_home,
                server.automations.machine(),
                thread_id,
                ragon_automations_sched::serve::now_ms(),
            );
        }
        "thread/closed" => {
            let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
            server.chat_repos.remove_thread_watches(thread_id);
            server.chat_repos.clear_pending_approvals_for_thread(thread_id);
        }
        _ => {}
    }
}

/// One message from the app-server, on its way to the page.
pub fn deliver(
    server: &Server,
    shared: &Shared,
    out: &mpsc::UnboundedSender<Value>,
    tab: u64,
    text: &str,
    upstream_tx: &mpsc::UnboundedSender<UpstreamMessage>,
) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    let (kind, value) = classify(text);
    let Some(mut value) = value.filter(|_| kind != Incoming::NotProtocol) else {
        let _ = out.send(event("work://protocol-error", Value::String(text.to_string())));
        return false;
    };
    let past = shared.is_past(&mut value);
    // `receive` has taken in one it may have kept back.
    if value["method"].as_str().and_then(|method| automation_request_turn(method, &value)).is_none() {
        shared.follow(&value, out);
    }
    if take_internal_id(shared, &value) || server.login.take_login_answer(&value) {
        return false;
    }
    if matches!(kind, Incoming::Response) {
        let key = value["id"].to_string();
        let folder = shared.desk_openers.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        if let Some(folder) = folder && value.get("error").is_none() {
            let id = value.pointer("/result/thread/id").and_then(Value::as_str).unwrap_or_default();
            if let Err(error) = crate::desk_phone::record_thread(&server.config.codex_home, id, &folder) {
                let _ = out.send(event("work://message", json!({"id":value["id"], "error":{"code":-32603,"message":format!("Could not record desk thread: {error}")}})));
                return false;
            }
        }
    }
    if let Some((thread, cwd)) = thread_place(&value) {
        shared.places.lock().unwrap_or_else(|p| p.into_inner()).insert(thread.clone(), PathBuf::from(&cwd));
        server.chat_repos.record_thread_place(&thread, PathBuf::from(cwd));
        server.chat_repos.note_tab_thread(shared.tab_id, &thread);
    }
    // The app-server asks for fresh tokens of the browser session; the answer comes from the
    // primary, never from the page (AUTH §5.8).
    if let Incoming::ServerRequest { method, .. } = &kind
        && method == "account/chatgptAuthTokens/refresh"
    {
        let id = value.get("id").cloned().unwrap_or(Value::Null);
        let (server, tx) = (server.login.clone(), upstream_tx.clone());
        tokio::spawn(async move {
            let answer = server.refresh_answer(id).await;
            let _ = tx.send(UpstreamMessage::text(answer.to_string()));
        });
        return false;
    }
    match kind {
        Incoming::ServerRequest { key, method } => {
            // A phone thread's automation_update goes to the bridge alone: a tab that merely views
            // the thread must neither answer it nor see it, or the phone's YES is bypassed.
            if !shared.bridge && is_phone_automation_request(server, shared, &method, &value) {
                return false;
            }
            // What a heartbeat's own turn asks, its run's connection alone answers.
            if automation_request_turn(&method, &value)
                .is_some_and(|(thread, turn)| turn_owner(server, &thread, &turn) == TurnOwner::Heartbeat)
            {
                return false;
            }
            // So with what the browser asks in a phone's thread (phone_browser.rs).
            if !shared.bridge && crate::phone_browser::is_question(&method, &value) {
                return false;
            }
            shared.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone());
            if matches!(
                method.as_str(),
                "item/commandExecution/requestApproval"
                    | "item/fileChange/requestApproval"
                    | "item/permissions/requestApproval"
            ) && let Some(thread_id) = value.pointer("/params/threadId").and_then(Value::as_str)
                && let Some(record) = server
                    .chat_repos
                    .find_by_app_thread(&server.config.codex_home, thread_id)
            {
                server
                    .chat_repos
                    .record_approval_waiting(&record, thread_id, &key);
            }
        }
        Incoming::Notification { method } => {
            if method == "turn/started"
                && let (Some(thread), Some(turn)) = (value.pointer("/params/threadId").and_then(Value::as_str),
                    value.pointer("/params/turn/id").and_then(Value::as_str).filter(|id| ask::valid_thread_id(id)))
                && let Some(slot) = shared.answer_threads.lock().unwrap_or_else(|p| p.into_inner()).get_mut(thread)
            {
                *slot = Some(turn.to_owned());
            }
            if matches!(method.as_str(), "turn/completed" | "thread/closed")
                && let Some(id) = value.pointer("/params/threadId").and_then(Value::as_str)
            {
                shared.answer_threads.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
            }
            shared.trace(|traces| traces.notification(&method, value.get("params")));
            forget_held(shared, &method, value.get("params"));
            if let Some(turns) = shared.public_turns.get() {
                turns.notified(&method, value.get("params"));
            }
            server.observe_busy(tab, &method, value.get("params"));
            handle_notification_repo_limits(server, shared, &method, value.get("params"), upstream_tx);
        }
        Incoming::Response => {
            shared.trace(|traces| traces.response(&value));
            let key = value.get("id").map(Value::to_string).unwrap_or_default();
            if let Some(turns) = shared.public_turns.get() {
                turns.answered(&key, &value);
            }
            let folder = shared.openers.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            if let Some(folder) = folder
                && let Some(thread) = value.pointer("/result/thread/id").and_then(Value::as_str)
            {
                let root = server.ask_root();
                if ask::link_thread(&root, thread, &folder).is_ok()
                    && folder.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("answers-"))
                    && ask::folder_of(&root, thread).as_deref() == Some(folder.as_path())
                {
                    shared.answer_threads.lock().unwrap_or_else(|p| p.into_inner()).insert(thread.to_owned(), None);
                }
            }
            let repo_folder = shared
                .repo_openers
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&key)
                .or_else(|| {
                    value
                        .pointer("/result/thread/parentThreadId")
                        .and_then(Value::as_str)
                        .and_then(|parent| crate::chat_repos::repo_thread_cwd(&server.config.codex_home, parent))
                        .map(PathBuf::from)
                });
            if let Some(folder) = repo_folder {
                if let Some((thread, _)) = thread_place(&value) {
                    let _ = server.chat_repos.record_app_thread(&server.config.codex_home, &folder, &thread);
                } else if let Some(thread) = value.pointer("/result/thread/id").and_then(Value::as_str) {
                    let _ = server.chat_repos.record_app_thread(&server.config.codex_home, &folder, thread);
                }
            }
            let turn_thread = shared.turn_start_threads.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            if let Some(err_msg) = value.pointer("/error/message").and_then(Value::as_str) {
                if err_msg.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK) {
                    if let Some(thread_id) = turn_thread {
                        if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, &thread_id) {
                            server.chat_repos.record_event_for_record(
                                &record,
                                Some(&thread_id),
                                Some(&key),
                                crate::chat_repos::RepoEventKind::Busy,
                            );
                        }
                    }
                }
            }
        }
        Incoming::NotProtocol => {}
    }
    if past {
        phone_history::trim(&mut value);
    } else if shared.bounded.load(Ordering::Relaxed) {
        phone_history::live(&mut value, text.len());
    }
    out.send(event("work://message", value)).is_ok()
}

/// A path without Windows' verbatim prefix. `canonicalize` answers `\\?\C:\...` there, while a
/// thread's `cwd` is the plain `C:\...`: the page compares the two. Any other path is unchanged.
pub(crate) fn plain_path(path: String) -> String {
    let Some(rest) = path.strip_prefix(r"\\?\") else { return path };
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return format!(r"\\{share}");
    }
    if rest.as_bytes().get(1) == Some(&b':') {
        return rest.to_string();
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn phone_test_server(tag: &str) -> Arc<Server> {
        let dir = std::env::temp_dir().join(format!("ragon-relay-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("codex")).unwrap();
        Server::new(crate::server::Config::for_test(&dir, dir.join("codex"), 9)).unwrap()
    }

    #[tokio::test]
    async fn what_the_browser_asks_reaches_the_bridge_tab_only_and_only_it_can_answer() {
        let server = phone_test_server("phone-browser");
        let ask = |name: &str| {
            json!({"id": 6, "method": "mcpServer/elicitation/request", "params": {
                "threadId": "t", "turnId": "u", "serverName": name, "mode": "form", "message": "Open?", "requestedSchema": {}}})
            .to_string()
        };
        let (up_tx, _up_rx) = mpsc::unbounded_channel();
        for (bridge, name, delivered) in
            [(false, "ragon_browser", false), (true, "ragon_browser", true), (false, "notes", true), (true, "notes", true)]
        {
            let shared = if bridge { Shared::for_bridge_tab(7) } else { Shared::for_tab(7) };
            let (out, mut rx) = mpsc::unbounded_channel();
            deliver(&server, &shared, &out, 7, &ask(name), &up_tx);
            assert_eq!(rx.try_recv().is_ok(), delivered, "bridge={bridge} server={name}");
            // What a tab was never shown, the policy lets it not answer.
            assert_eq!(shared.pending.lock().unwrap().contains("6"), delivered);
        }
    }

    #[tokio::test]
    async fn a_phone_threads_automation_update_reaches_the_bridge_tab_only() {
        let server = phone_test_server("phone-auto");
        let root = server.ask_root();
        let phone = ask::new_folder_for(&root, "chat").unwrap();
        let plain = ask::new_folder_for(&root, "q").unwrap();
        ask::link_thread(&root, "11111111-1111-4111-8111-111111111111", &phone).unwrap();
        ask::link_thread(&root, "22222222-2222-4222-8222-222222222222", &plain).unwrap();
        let call = |thread: &str, id: u64| {
            json!({"id": id, "method": "item/tool/call", "params": {
                "threadId": thread, "turnId": "t", "callId": "c", "namespace": "codex_app",
                "tool": "automation_update", "arguments": {"mode": "delete", "id": "x"}}})
            .to_string()
        };
        let (up_tx, _up_rx) = mpsc::unbounded_channel();
        for (bridge, phone_thread, delivered) in [(false, true, false), (true, true, true), (false, false, true)] {
            let shared = if bridge { Shared::for_bridge_tab(7) } else { Shared::for_tab(7) };
            let (out, mut rx) = mpsc::unbounded_channel();
            let thread = if phone_thread { "11111111-1111-4111-8111-111111111111" } else { "22222222-2222-4222-8222-222222222222" };
            deliver(&server, &shared, &out, 7, &call(thread, 5), &up_tx);
            assert_eq!(rx.try_recv().is_ok(), delivered, "bridge={bridge} phone_thread={phone_thread}");
            assert_eq!(shared.pending.lock().unwrap().contains("5"), delivered);
        }
        // Another tool on the phone thread is still shown to a browser tab.
        let shared = Shared::for_tab(8);
        let (out, mut rx) = mpsc::unbounded_channel();
        let other = json!({"id": 6, "method": "item/tool/call", "params": {"threadId": "11111111-1111-4111-8111-111111111111", "tool": "other"}}).to_string();
        deliver(&server, &shared, &out, 8, &other, &up_tx);
        assert!(rx.try_recv().is_ok());
    }

    use ragon_automations_sched::ragon_automations::{
        AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, RunRecord, RunState,
    };

    const HEARTBEAT_THREAD: &str = "33333333-3333-4333-8333-333333333333";

    /// A server whose store has the heartbeat `hb` in [`HEARTBEAT_THREAD`].
    fn heartbeat_server(tag: &str) -> (Arc<Server>, AutomationStore) {
        let server = phone_test_server(tag);
        std::fs::create_dir_all(&server.config.codex_home).unwrap();
        std::fs::write(
            server.config.codex_home.join("config.toml"),
            "[features]\nchat_heartbeats = true\n",
        ).unwrap();
        let file = AutomationFile::new(
            AutomationCreate {
                id: Some("hb".to_string()),
                kind: AutomationKind::Heartbeat,
                name: "hb".to_string(),
                prompt: "Check.".to_string(),
                status: AutomationStatus::Active,
                rrule: "FREQ=MINUTELY;INTERVAL=5".to_string(),
                cwds: Vec::new(),
                model: None,
                reasoning_effort: None,
                target_thread_id: Some(HEARTBEAT_THREAD.to_string()),
                destination: Some("thread".to_string()),
                extra: Default::default(),
            },
            1_796_000_000_000,
        )
        .unwrap();
        let store = AutomationStore::new(&server.config.codex_home);
        store.create(&file, None).unwrap();
        (server, store)
    }

    #[tokio::test(start_paused = true)]
    async fn an_automation_update_is_answered_by_the_heartbeats_runner_or_by_a_tab_never_by_both_or_none() {
        let (server, store) = heartbeat_server("hb-auto");
        let thread = HEARTBEAT_THREAD;
        let call = |id: u64, turn: &str, args: Value| {
            json!({"id": id, "method": "item/tool/call", "params": {
                "threadId": thread, "turnId": turn, "callId": "c", "namespace": "codex_app",
                "tool": "automation_update", "arguments": args}})
            .to_string()
        };
        let modes = [
            json!({"mode": "update", "id": "other", "prompt": "x"}),
            json!({"mode": "delete", "id": "other"}),
            json!({"mode": "create", "name": "n", "prompt": "p", "rrule": "FREQ=DAILY"}),
            json!({"mode": "update", "id": "hb", "cwds": ["/tmp"]}),
        ];
        let (up_tx, _up_rx) = mpsc::unbounded_channel();
        let delivered = |bridge: bool, id: u64, args: Value| {
            let shared = if bridge { Shared::for_bridge_tab(9) } else { Shared::for_tab(9) };
            let (out, mut rx) = mpsc::unbounded_channel();
            deliver(&server, &shared, &out, 9, &call(id, "t", args), &up_tx);
            (rx.try_recv().is_ok(), shared)
        };
        // No heartbeat run yet: the thread is an ordinary one.
        assert!(delivered(false, 1, modes[0].clone()).0);
        // A run in flight: no tab and no bridge sees or answers it, whatever the mode.
        let mut rec = RunRecord::starting("run-1", "hb", 1_796_000_000_000, 1_796_000_000_000, None);
        rec.state = RunState::Running;
        rec.thread_id = Some(thread.to_owned());
        rec.turn_id = Some("t".to_owned());
        store.save_run(&rec).unwrap();
        for (n, args) in modes.iter().enumerate() {
            for bridge in [false, true] {
                let (seen, shared) = delivered(bridge, 10 + n as u64, args.clone());
                assert!(!seen, "bridge={bridge} args={args}");
                assert!(shared.pending.lock().unwrap().is_empty());
            }
        }
        // Another turn on the same thread still reaches the tool handler.
        let (out, mut rx) = mpsc::unbounded_channel();
        let shared = Shared::for_tab(9);
        deliver(&server, &shared, &out, 9, &call(19, "other-turn", modes[0].clone()), &up_tx);
        assert!(rx.try_recv().is_ok());

        // The run ends: the thread is ordinary again.
        rec.state = RunState::Done;
        store.save_run(&rec).unwrap();
        assert!(delivered(false, 20, modes[0].clone()).0);

        let run = |n: u64, state: RunState, turn: Option<&str>| {
            let mut rec = RunRecord::starting(format!("run-{n}"), "hb", 1_796_000_000_000, 1_796_000_000_000, None);
            (rec.state, rec.turn_id) = (state, turn.map(str::to_owned));
            rec.thread_id = (state != RunState::Starting).then(|| thread.to_owned());
            store.save_run(&rec).unwrap();
        };
        let message = |turn: &str, client_id: &str| {
            json!({"method": "item/started", "params": {"threadId": thread, "turnId": turn, "item": {
                "type": "userMessage", "clientId": client_id, "content": []}}})
        };
        let work = |turn: &str| json!({"method": "item/completed", "params": {"threadId": thread, "turnId": turn, "item": {"type": "agentMessage", "text": "Working."}}});
        // Which of these tabs were given request 40, once `decide` has run and the time given is over.
        let handled = async |turn: &str, before: Vec<Value>, wait: u64, decide: &dyn Fn(&Arc<Shared>, &mpsc::UnboundedSender<Value>)| {
            let shared = Arc::new(Shared::for_tab(9));
            let (out, mut rx) = mpsc::unbounded_channel();
            for line in before {
                receive(&server, &shared, &out, 9, &line.to_string(), &up_tx);
                assert!(rx.try_recv().is_ok());
            }
            receive(&server, &shared, &out, 9, &call(40, turn, modes[1].clone()), &up_tx);
            decide(&shared, &out);
            let _ = tokio::time::timeout(Duration::from_millis(wait), async {
                while !shared.pending.lock().unwrap().contains("40") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await;
            let asked = std::iter::from_fn(|| rx.try_recv().ok()).filter(|m| m.to_string().contains("item/tool/call")).count();
            assert_eq!(asked, usize::from(shared.pending.lock().unwrap().contains("40")), "delivered once or not at all");
            asked
        };
        let nothing: &dyn Fn(&Arc<Shared>, &mpsc::UnboundedSender<Value>) = &|_, _| {};

        // The heartbeat's message joined a person's turn. The runner says so and answers nothing: the
        // tab does, whatever it saw of the turn, or nobody would.
        run(2, RunState::Skipped, None);
        assert_eq!(handled("p1", vec![message("p1", "composer-1"), message("p1", "ragon-heartbeat:run-2")], 0, nothing).await, 1);
        assert_eq!(handled("p1", vec![message("p1", "ragon-heartbeat:run-2")], 0, nothing).await, 1, "a tab that came between the two");
        assert_eq!(handled("p1", vec![work("p1"), message("p1", "ragon-heartbeat:run-2")], 0, nothing).await, 1, "a goal's turn");

        // The heartbeat's own turn: the runner answers, so no tab does, whatever it saw.
        run(3, RunState::Running, Some("h1"));
        assert_eq!(handled("h1", vec![message("h1", "ragon-heartbeat:run-3")], 300, nothing).await, 0);
        assert_eq!(handled("h1", vec![], 300, nothing).await, 0);
        assert_eq!(handled("p2", vec![], 0, nothing).await, 1, "another turn of the chat");
        run(3, RunState::Done, Some("h1"));

        // Not said yet: the request waits, and one of the two gets it once the run says whose it is.
        for (n, state) in [(4, RunState::Starting), (5, RunState::Running)] {
            run(n, state, None);
            assert_eq!(handled("u1", vec![], 300, nothing).await, 0, "before the run says it");
            assert_eq!(handled("u1", vec![], 2_000, &|_, _| run(n, RunState::Skipped, None)).await, 1);
            run(n + 10, state, None);
            assert_eq!(handled("u1", vec![], 500, &|_, _| run(n + 10, RunState::Running, Some("u1"))).await, 0);
            run(n + 10, RunState::Done, None);
        }
        // Answered or over meanwhile: nobody is asked any more.
        for over in [
            json!({"method": "serverRequest/resolved", "params": {"threadId": thread, "requestId": 40}}),
            json!({"method": "turn/completed", "params": {"threadId": thread, "turn": {"id": "u1", "status": "completed"}}}),
        ] {
            run(6, RunState::Running, None);
            assert_eq!(handled("u1", vec![], 500, &|shared, out| {
                receive(&server, shared, out, 9, &over.to_string(), &up_tx);
                run(6, RunState::Skipped, None);
            }).await, 0, "{over}");
        }

        // The runner's side of it: whether the run may answer in this turn, asked as the runner asks.
        let runner_gets = |n: u64, turn: &str| {
            let mut rec = store.load_run("hb", &format!("run-{n}")).unwrap();
            store.claim_turn(&mut rec, turn).unwrap()
        };
        // A run that does not say it: the person's after five seconds. The tab has not answered yet
        // when the runner gets there, and the runner stays out of the turn.
        run(7, RunState::Running, None);
        assert_eq!(
            handled("u1", vec![], 4_900, nothing).await,
            0,
            "the tab does not get the request before the five-second wait",
        );
        assert_eq!(handled("u1", vec![], 8_000, nothing).await, 1);
        // Model the observer resuming late after the request was delivered.
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(!runner_gets(7, "u1"), "the tab has the request");
        run(7, RunState::Running, None); // the runner saves its own copy of the record
        assert!(!runner_gets(7, "u1"), "the tab has the request");
        // `ragon web` starts again before the tab answered: the tab gets it again, at once.
        assert_eq!(handled("u1", vec![], 0, nothing).await, 1, "after a restart");
        // The next turn of the chat may still be the heartbeat's.
        assert!(runner_gets(7, "u2"));
        assert_eq!(handled("u2", vec![], 300, nothing).await, 0);
        run(7, RunState::Done, None);

        // The runner gets there just before the limit: the tab never sees the request.
        run(8, RunState::Running, None);
        let (home, runner_won) = (server.config.codex_home.clone(), Arc::new(AtomicBool::new(false)));
        let won = runner_won.clone();
        assert_eq!(handled("u3", vec![], 6_000, &|_, _| {
            let (home, won) = (home.clone(), won.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(4_800)).await;
                let store = AutomationStore::new(home);
                let mut rec = store.load_run("hb", "run-8").unwrap();
                won.store(store.claim_turn(&mut rec, "u3").unwrap(), Ordering::SeqCst);
            });
        }).await, 0);
        assert!(runner_won.load(Ordering::SeqCst), "one of the two answers");
        run(8, RunState::Done, None);

        // The claim cannot be written: the tab waits for it, for the runner could still get the turn.
        run(9, RunState::Running, None);
        let (lock, aside) = (store.lock_path(), store.lock_path().with_extension("aside"));
        std::fs::rename(&lock, &aside).unwrap();
        std::fs::create_dir(&lock).unwrap();
        assert_eq!(handled("u4", vec![], 5_600, nothing).await, 0);
        std::fs::remove_dir(&lock).unwrap();
        std::fs::rename(&aside, &lock).unwrap();
        assert_eq!(handled("u4", vec![], 8_000, nothing).await, 1);
        assert!(!runner_gets(9, "u4"));
    }

    /// A run of `hb` that has not said yet which turn is its own.
    fn undecided_run(store: &AutomationStore) {
        let mut rec = RunRecord::starting("run-1", "hb", 1_796_000_000_000, 1_796_000_000_000, None);
        (rec.state, rec.thread_id) = (RunState::Running, Some(HEARTBEAT_THREAD.to_owned()));
        store.save_run(&rec).unwrap();
    }

    /// Whether the runner may answer in the turn, asked as the runner asks.
    fn runner_gets(store: &AutomationStore, turn: &str) -> bool {
        store.claim_turn(&mut store.load_run("hb", "run-1").unwrap(), turn).unwrap()
    }

    fn schedule_request(turn: &str) -> String {
        json!({"id": 40, "method": "item/tool/call", "params": {
            "threadId": HEARTBEAT_THREAD, "turnId": turn, "callId": "c", "namespace": "codex_app",
            "tool": "automation_update", "arguments": {"mode": "delete", "id": "other"}}})
        .to_string()
    }

    /// Connects the tab to an app-server that says nothing: its reader never reaches its own end.
    fn connect(tab: &mut Tab) -> mpsc::UnboundedReceiver<UpstreamMessage> {
        let (upstream_tx, upstream_rx) = mpsc::unbounded_channel();
        tab.upstream_tx = Some(upstream_tx);
        tab.reader = Some(tokio::spawn(std::future::pending()));
        upstream_rx
    }

    /// An app-server whose connection takes nothing more, and a tab that waits there to answer request 7.
    #[cfg(unix)]
    async fn stalled_tab(tag: &str) -> (Tab, tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>) {
        let dir = PathBuf::from(format!("/tmp/ragon-relay-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("codex")).unwrap();
        let mut config = crate::server::Config::for_test(&dir, dir.join("codex"), 9);
        config.socket = dir.join("s.sock");
        let listener = tokio::net::UnixListener::bind(&config.socket).unwrap();
        let (mut tab, mut page) = open_tab(&Server::new(config).unwrap());
        tab.bridge = true;
        tab.shared = Arc::new(Shared::for_bridge_tab(9));
        let accept = async { tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap() };
        let (started, mut app_server) = tokio::join!(tab.start(), accept);
        started.unwrap();
        let asked = json!({"id": 7, "method": "item/commandExecution/requestApproval", "params": {
            "threadId": "t", "turnId": "u", "itemId": "i", "command": "make", "cwd": "/w"}});
        app_server.send(UpstreamMessage::text(asked.to_string())).await.unwrap();
        let shown = tokio::time::timeout(Duration::from_secs(5), page.recv()).await.unwrap().unwrap();
        assert!(shown.to_string().contains("requestApproval"), "{shown}");
        // More than the socket holds, so the writer stands in the middle of it.
        tab.upstream_tx.as_ref().unwrap().send(UpstreamMessage::text("x".repeat(4 << 20))).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        (tab, app_server)
    }

    /// The page hears that its answer was taken when the writer has it, not the app-server: a page that
    /// then goes, as the link of an earlier pairing does, must not take the answer with it (#6940).
    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_that_was_taken_reaches_the_app_server_though_the_page_goes_at_once() {
        let (mut tab, mut app_server) = stalled_tab("flush").await;
        let decline = json!({"id": 7, "result": {"decision": "decline"}});
        tab.handle(json!({"type": "work/send", "message": decline})).await.unwrap();
        let app_server_reads = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let mut got = Vec::new();
            while let Some(Ok(frame)) = app_server.next().await {
                match frame {
                    UpstreamMessage::Text(text) if text.len() < 1000 => got.push(serde_json::from_str::<Value>(&text).unwrap()),
                    UpstreamMessage::Close(_) => break,
                    _ => {}
                }
            }
            got
        };
        let ((), got) = tokio::join!(tab.close(false), app_server_reads);
        assert_eq!(got, [decline], "the request stays open and is asked again");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_tab_closes_though_its_app_server_reads_nothing() {
        let (mut tab, _app_server) = stalled_tab("stall").await;
        tokio::time::timeout(UPSTREAM_FLUSH + Duration::from_secs(5), tab.close(false)).await.expect("it waits for ever");
    }

    fn open_tab(server: &Arc<Server>) -> (Tab, mpsc::UnboundedReceiver<Value>) {
        let (out, rx) = mpsc::unbounded_channel();
        let tab = Tab {
            id: 9,
            server: server.clone(),
            out,
            upstream_tx: None,
            upstream_writer: None,
            timer_task: None,
            reader: None,
            shared: Arc::new(Shared::for_tab(9)),
            bridge: false,
            answers: false,
            watch: false,
            may_link: false,
            host: None,
        };
        (tab, rx)
    }

    fn ask(tab: &Tab, turn: &str) {
        receive(&tab.server, &tab.shared, &tab.out, tab.id, &schedule_request(turn), tab.upstream_tx.as_ref().unwrap());
    }

    fn requests(rx: &mut mpsc::UnboundedReceiver<Value>) -> usize {
        std::iter::from_fn(|| rx.try_recv().ok()).filter(|m| m.to_string().contains("item/tool/call")).count()
    }

    #[tokio::test]
    async fn a_tab_closed_before_the_limit_leaves_the_request_to_the_heartbeat() {
        let (server, store) = heartbeat_server("hb-closed");
        undecided_run(&store);
        let (mut tab, mut rx) = open_tab(&server);
        let _upstream = connect(&mut tab);
        ask(&tab, "u1");
        tokio::time::sleep(Duration::from_millis(500)).await;
        tab.close(false).await;
        tokio::time::sleep(OWNER_WAIT + Duration::from_millis(500)).await;
        assert_eq!(requests(&mut rx), 0);
        assert!(runner_gets(&store, "u1"), "nobody else is left to answer");
    }

    #[tokio::test]
    async fn a_closing_tab_does_not_interrupt_a_heartbeat_during_a_failed_handover() {
        let (server, store) = heartbeat_server("hb-failed-handover");
        undecided_run(&store);
        let (mut tab, _page) = open_tab(&server);
        let mut upstream = connect(&mut tab);
        let turn = "u1";
        tab.shared.running_turns.lock().unwrap().insert(HEARTBEAT_THREAD.to_owned(), turn.to_owned());
        let mut closing = std::pin::pin!(tab.interrupt_running_turns());

        assert!(!ragon_automations_sched::give_turn_to_person(
            &server.config.codex_home, HEARTBEAT_THREAD, turn, "handover", || {
                assert!(store.load_run("hb", "run-1").unwrap().person_turns.contains_key(turn));
                // Drive the other tab's real close path while the claim is on disk and delivery is pending.
                let mut context = std::task::Context::from_waker(std::task::Waker::noop());
                assert!(std::future::Future::poll(closing.as_mut(), &mut context).is_pending());
                false
            },
        ));
        assert!(runner_gets(&store, turn), "the failed handover left the turn to the heartbeat");
        assert!(upstream.is_empty(), "the closing tab interrupted the heartbeat during the handover");
        closing.await;
        assert!(upstream.try_recv().is_err(), "the closing tab interrupted the heartbeat after the handover");
    }

    #[tokio::test]
    async fn a_closing_tab_interrupts_a_turn_the_person_holds_while_the_run_is_undecided() {
        let (server, store) = heartbeat_server("hb-settled-claim");
        undecided_run(&store);
        let (mut tab, _page) = open_tab(&server);
        let mut upstream = connect(&mut tab);
        ragon_automations_sched::claim_turn_for_person(&server.config.codex_home, HEARTBEAT_THREAD, "u1");
        tab.shared.running_turns.lock().unwrap().insert(HEARTBEAT_THREAD.to_owned(), "u1".to_owned());
        tab.interrupt_running_turns().await;
        let sent = upstream.try_recv().expect("the person's turn was left running");
        assert!(sent.to_text().unwrap().contains("turn/interrupt"));
    }

    #[tokio::test]
    async fn a_request_whose_page_is_gone_is_not_claimed_for_the_person() {
        // The page's side ends first, or the app-server's: the tab has not been closed yet.
        for page_gone in [true, false] {
            let (server, store) = heartbeat_server(if page_gone { "hb-page-gone" } else { "hb-server-gone" });
            undecided_run(&store);
            let (mut tab, rx) = open_tab(&server);
            let _upstream = connect(&mut tab);
            ask(&tab, "u1");
            if page_gone { drop(rx) } else { tab.upstream_tx = None }
            tokio::time::sleep(OWNER_WAIT + Duration::from_millis(500)).await;
            assert!(runner_gets(&store, "u1"), "page_gone={page_gone}");
        }
    }

    #[tokio::test]
    async fn a_tab_closed_while_its_claim_cannot_be_written_claims_nothing_later() {
        let (server, store) = heartbeat_server("hb-unwritable");
        undecided_run(&store);
        let (mut tab, mut rx) = open_tab(&server);
        let _upstream = connect(&mut tab);
        let (lock, aside) = (store.lock_path(), store.lock_path().with_extension("aside"));
        std::fs::rename(&lock, &aside).unwrap();
        std::fs::create_dir(&lock).unwrap();
        ask(&tab, "u1");
        tokio::time::sleep(OWNER_WAIT + Duration::from_millis(500)).await;
        tab.close(false).await;
        std::fs::remove_dir(&lock).unwrap();
        std::fs::rename(&aside, &lock).unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(requests(&mut rx), 0);
        assert!(runner_gets(&store, "u1"));
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_tab_that_closes_during_its_claim_has_been_given_the_request() {
        let (server, store) = heartbeat_server("hb-midclaim");
        undecided_run(&store);
        let (mut tab, mut rx) = open_tab(&server);
        let _upstream = connect(&mut tab);
        // Another process has the store: the claim starts at the limit and waits.
        let store_lock = std::fs::File::open(store.lock_path()).unwrap();
        store_lock.lock().unwrap();
        ask(&tab, "u1");
        // Timed by threads: the waiting claim blocks a worker of the runtime, and its timers may stop.
        let runtime = tokio::runtime::Handle::current();
        let closing = std::thread::spawn(move || {
            std::thread::sleep(OWNER_WAIT + Duration::from_millis(500));
            runtime.block_on(tab.close(false));
        });
        std::thread::sleep(OWNER_WAIT + Duration::from_millis(1_000));
        store_lock.unlock().unwrap();
        closing.join().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let given = requests(&mut rx) == 1;
        assert_ne!(given, runner_gets(&store, "u1"), "given to the tab: {given}; one of the two has the request");
    }

    /// Another process has the store until the page's receiver is gone; the claim waits meanwhile.
    #[cfg(unix)]
    fn page_goes_during_the_claim(store: &AutomationStore, rx: mpsc::UnboundedReceiver<Value>, start: impl FnOnce(), wait: Duration) {
        let store_lock = std::fs::File::open(store.lock_path()).unwrap();
        store_lock.lock().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(wait + Duration::from_millis(500));
                drop(rx);
                std::thread::sleep(Duration::from_millis(300));
                store_lock.unlock().unwrap();
            });
            start();
        });
        std::thread::sleep(Duration::from_millis(500));
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_page_that_goes_during_the_claim_leaves_the_request_to_the_heartbeat() {
        let (server, store) = heartbeat_server("hb-page-midclaim");
        undecided_run(&store);
        let (mut tab, rx) = open_tab(&server);
        let _upstream = connect(&mut tab);
        page_goes_during_the_claim(&store, rx, || ask(&tab, "u1"), OWNER_WAIT);
        assert!(runner_gets(&store, "u1"), "nobody else is left to answer");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_page_that_goes_leaves_another_tab_the_request_it_was_given() {
        let (server, store) = heartbeat_server("hb-second-tab");
        undecided_run(&store);
        let (mut first, mut first_rx) = open_tab(&server);
        let _first_upstream = connect(&mut first);
        ask(&first, "u1");
        tokio::time::sleep(OWNER_WAIT + Duration::from_millis(500)).await;
        assert_eq!(requests(&mut first_rx), 1);
        let (mut second, rx) = open_tab(&server);
        let _second_upstream = connect(&mut second);
        page_goes_during_the_claim(&store, rx, || ask(&second, "u1"), Duration::ZERO);
        assert!(!runner_gets(&store, "u1"), "the first tab has the request");
    }

    #[tokio::test]
    async fn a_request_asked_again_on_a_new_connection_is_not_lost_to_the_old_one() {
        let (server, store) = heartbeat_server("hb-reconnect");
        undecided_run(&store);
        let (mut tab, mut rx) = open_tab(&server);
        let _first = connect(&mut tab);
        ask(&tab, "u1");
        tokio::time::sleep(Duration::from_secs(1)).await;
        tab.close(true).await;
        let _second = connect(&mut tab);
        ask(&tab, "u1");
        tokio::time::sleep(OWNER_WAIT + Duration::from_millis(500)).await;
        assert_eq!(requests(&mut rx), 1);
        assert!(!runner_gets(&store, "u1"));
    }

    #[test]
    fn the_ask_root_is_named_as_a_thread_names_its_cwd() {
        let plain = |path: &str| plain_path(path.to_string());
        assert_eq!(plain(r"\\?\C:\Users\u\.ragon\ask"), r"C:\Users\u\.ragon\ask");
        assert_eq!(plain(r"\\?\UNC\host\home\ask"), r"\\host\home\ask");
        assert_eq!(plain(r"C:\Users\u\.ragon\ask"), r"C:\Users\u\.ragon\ask");
        assert_eq!(plain("/home/u/.ragon/ask"), "/home/u/.ragon/ask");
        // No drive letter (a volume GUID): the prefix is part of the path.
        assert_eq!(plain(r"\\?\Volume{0}\ask"), r"\\?\Volume{0}\ask");
    }

    #[test]
    fn pending_desk_openers_refuse_duplicates_and_overflow() {
        let shared = Shared::default();
        for n in 0..128 {
            shared.track_desk_opener(n.to_string(), PathBuf::from("chosen")).unwrap();
            assert!(shared.track_desk_opener(n.to_string(), PathBuf::from("replacement")).is_err());
        }
        assert!(shared.track_desk_opener("extra".into(), PathBuf::from("chosen")).is_err());
        let openers = shared.desk_openers.lock().unwrap();
        assert_eq!(openers.len(), 128);
        assert!(openers.values().all(|p| p == std::path::Path::new("chosen")));
    }

    #[test]
    fn internal_ids_match_only_issued_set_and_do_not_drop_client_timestamps() {
        let shared = Shared::default();
        // A client response with a timestamp ID >= 9e9 or "lw-internal-..." that was NOT issued by
        // this relay must not be dropped.
        assert!(!take_internal_id(&shared, &json!({ "id": 9_500_000_000i64, "result": {} })));
        assert!(!take_internal_id(&shared, &json!({ "id": "9500000000", "result": {} })));
        assert!(!take_internal_id(&shared, &json!({ "id": "lw-internal-1", "result": {} })));

        // An ID issued via send_steer is recorded in `shared.internal_ids`, matched once, and removed.
        let (tx, mut rx) = mpsc::unbounded_channel();
        send_steer(&shared, &tx, "t1", "turn-1", "stop");
        let sent = rx.try_recv().unwrap();
        let UpstreamMessage::Text(text) = sent else { panic!("expected text") };
        let parsed: Value = serde_json::from_str(text.as_str()).unwrap();
        let issued = parsed["id"].as_i64().unwrap();
        assert!(issued >= INTERNAL_REQUEST_ID_BASE);
        assert!(take_internal_id(&shared, &json!({ "id": issued, "result": {} })));
        // Once removed, a second response with the same ID is no longer in the set.
        assert!(!take_internal_id(&shared, &json!({ "id": issued, "result": {} })));
    }

    #[test]
    fn watch_message_passes_everything_when_not_watching() {
        let m = json!({ "id": 1, "method": "turn/start", "params": {} });
        assert_eq!(watch_message(false, m.clone()).unwrap(), m);
    }

    #[test]
    fn watch_message_allows_initialized_notification_only_without_id() {
        let note = json!({ "method": "initialized" });
        assert_eq!(watch_message(true, note.clone()).unwrap(), note);
        assert!(watch_message(true, json!({ "id": 2, "method": "initialized" })).is_err());
    }

    #[test]
    fn watch_message_trims_thread_resume_to_the_thread_id() {
        let m = json!({ "id": 3, "method": "thread/resume", "params": { "threadId": "t9", "cwd": "/x" } });
        let out = watch_message(true, m).unwrap();
        assert_eq!(out, json!({ "id": 3, "method": "thread/resume", "params": { "threadId": "t9" } }));
        let page = json!({ "id": 3, "method": "thread/resume", "params": { "threadId": "t9", "cwd": "/x", "excludeTurns": true, "initialTurnsPage": { "limit": 99 } } });
        assert_eq!(watch_message(true, page).unwrap()["params"], phone_history::resume(&json!("t9")));
    }

    #[test]
    fn watch_message_refuses_resume_without_thread_id_and_unknown_methods() {
        assert!(watch_message(true, json!({ "id": 4, "method": "thread/resume", "params": {} })).is_err());
        let err = watch_message(true, json!({ "id": 5, "method": "turn/start", "params": {} })).unwrap_err();
        assert!(err.contains("watch threads only"));
        assert!(watch_message(true, json!({ "params": {} })).is_err());
    }

    #[test]
    fn send_interrupt_issues_an_internal_turn_interrupt() {
        let shared = Shared::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        send_interrupt(&shared, &tx, "t1", "turn-7");
        let UpstreamMessage::Text(text) = rx.try_recv().unwrap() else { panic!("expected text") };
        let parsed: Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(parsed["method"], "turn/interrupt");
        assert_eq!(parsed["params"]["threadId"], "t1");
        assert_eq!(parsed["params"]["turnId"], "turn-7");
        assert!(take_internal_id(&shared, &json!({ "id": parsed["id"].clone(), "result": {} })));
    }

    #[test]
    fn take_internal_id_ignores_requests_carrying_a_method() {
        let shared = Shared::default();
        let id = next_internal_id();
        shared.internal_ids.lock().unwrap().insert(id);
        assert!(!take_internal_id(&shared, &json!({ "id": id, "method": "x" })));
        assert!(take_internal_id(&shared, &json!({ "id": id, "result": {} })));
    }

    #[test]
    fn next_internal_id_is_strictly_increasing() {
        let a = next_internal_id();
        let b = next_internal_id();
        assert!(b > a && a >= INTERNAL_REQUEST_ID_BASE);
    }
}
