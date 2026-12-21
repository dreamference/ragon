//! The WeChat adapter, team mode: a WeCom intelligent bot over its long connection
//! (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md §7, row KW10).
//!
//! One outbound WebSocket to `wss://openws.work.weixin.qq.com` (no public address, no open port):
//! `aibot_subscribe` with the BotID and the Secret, a heartbeat every 30 s, the shared back-off on a
//! lost connection. A message arrives as `aibot_msg_callback` with a `req_id`; the answer goes back as
//! `aibot_respond_msg` with that `req_id`, as a stream (the draft grows, the last frame finishes it),
//! throttled to 30 frames a minute per chat. Nothing is pushed into a chat that has not written since
//! this bridge started.
//!
//! Who may do what (fail closed):
//! - one to one: only a paired `userid` (`wecom.json` `users`, or the bound identities of a node with
//!   accounts). Any other member gets one line a day, and on a node with accounts may redeem a
//!   pairing code;
//! - in a group (MESSENGER_GROUPS GR8): only a message that starts with the bot's `@` reaches the
//!   hub, as `Inbound::Group` with the sender's `userid`; every other message is dropped unread. The
//!   hub's group model decides the rest: an unknown group gets one line, then silence; the owner and
//!   the members the owner named (`ragon chat wecom group members add`) start tasks and approve;
//!   everyone else who tags the bot gets answers only.
//!
//! A second connection with the same bot takes the first over (`disconnected_event`): this one says
//! so in `ragon chat status` and stops, it does not fight back.
//!
//! Wire shapes follow WeCom's published intelligent-bot protocol, checked against a stand-in server in
//! `tests/wecom.rs`; the real service is checked only in Phase 0 (KW0) and the live run (KW13). Every
//! wire name sits in this file's builders and parsers. Neither the Secret nor the connection's address
//! appears in anything shown to a user.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;
use std::time::Instant;

use futures::SinkExt;
use futures::StreamExt;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::hub::Inbound;
use crate::hub::Outbound;
use crate::hub::WecomRequest;
pub use crate::lines::Lang;
use crate::lines::Line;
use crate::lines::pick;
use crate::lines::render;
use crate::store;
use crate::store::WecomConfig;
use crate::store::WecomState;
use crate::wechat_ilink::Open;
use crate::wechat_ilink::Reading;
use crate::wechat_ilink::random_u64;
use crate::wechat_ilink::read_reply;

/// Where the long connection goes. Fixed: neither the config file nor a server's answer names it.
pub const WS_URL: &str = "wss://openws.work.weixin.qq.com";
/// The most characters in one stream frame (WeCom allows 20,480 bytes; this stays well under).
pub const MESSAGE_LIMIT: usize = 4000;
/// WeCom's limit of frames a minute to one chat.
pub const RATE_LIMIT: usize = 30;
const MAX_CHATS: usize = 4096;
const QUEUE_LIMIT: usize = 64;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const HEARTBEAT: Duration = Duration::from_secs(30);
const DRAFT_EVERY: Duration = Duration::from_secs(2);
/// How long after `TurnEnded` a stream waits for the final message before it is finished as it stands.
const END_GRACE: Duration = Duration::from_secs(3);
/// The least time between two refusal lines to one member: a flood of tags must not eat the chat's budget.
const REFUSAL_EVERY: Duration = Duration::from_secs(30);
const REFUSED_MEMBERS: usize = 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const BACKOFF_CAP: Duration = Duration::from_secs(300);
const SEEN: usize = 256;
/// Pairing codes tried wrongly: per member and in all, until the bridge restarts.
const PAIRING_ATTEMPTS: u32 = 10;
const PAIRING_ATTEMPTS_ALL: u32 = 50;
/// Groups told once that they are not allowed; bounded so a flood of groups cannot grow it.
const TOLD_GROUPS: usize = 256;
/// A tagged group message goes into the model cut at this many characters (GR-12).
pub const GROUP_TEXT_LIMIT: usize = 8_000;
const MAX_OPEN: usize = 16;

/// Whether `url` is an address the Secret may be sent to: WeCom's fixed name, or a loopback stand-in
/// (code-supplied, as the Discord Gateway's test address).
pub fn url_allowed(url: &str) -> bool {
    url == WS_URL || url.strip_prefix("ws://127.0.0.1:").is_some_and(|port| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit() || c == '/'))
}

/// Whether `id` is a WeCom `userid` or `chatid` this adapter will put in a chat key: a conservative
/// charset, at most 128 bytes. `~` is not in it, which keeps a group key apart from a member's.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '='))
}

/// The hub's chat key for a member (one to one).
pub fn chat_key(user: &str) -> String {
    format!("wecom:{user}")
}

/// The hub's chat key for a group.
pub fn group_key(group: &str) -> String {
    format!("wecom:~{group}")
}

/// The group in a chat key, when it is a group's.
pub fn group_of(key: &str) -> Option<&str> {
    key.strip_prefix("wecom:~").filter(|id| !id.is_empty())
}

fn request_id(prefix: &str) -> String {
    format!("{prefix}-{:016x}", random_u64())
}

// ---------------------------------------------------------------------------------------------
// Frames (every wire name is here)

fn subscribe_frame(req_id: &str, bot_id: &str, secret: &str) -> Value {
    json!({ "cmd": "aibot_subscribe", "headers": { "req_id": req_id }, "body": { "bot_id": bot_id, "secret": secret } })
}

fn ping_frame(req_id: &str) -> Value {
    json!({ "cmd": "ping", "headers": { "req_id": req_id } })
}

/// One frame of an answer: a stream with an id, whose content grows until `finish`.
pub fn respond_frame(req_id: &str, stream_id: &str, content: &str, finish: bool) -> Value {
    json!({
        "cmd": "aibot_respond_msg",
        "headers": { "req_id": req_id },
        "body": { "msgtype": "stream", "stream": { "id": stream_id, "finish": finish, "content": content } },
    })
}

/// One message from a member, as the callback carries it.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    /// The callback's `req_id`: the answer goes back under it.
    pub req_id: String,
    /// The message's id, to drop a redelivery.
    pub msgid: String,
    /// The group's `chatid`, for a message in a group.
    pub group: Option<String>,
    pub from: String,
    pub text: String,
    /// A message of a kind this adapter does not take yet (image, file, voice, video, mixed).
    pub unsupported: bool,
}

/// What the link tells the handler.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Message(Incoming),
}

/// The member message in a frame: `aibot_msg_callback` of a text or of a kind this adapter names as
/// unsupported, never from the bot itself. Anything it cannot place with certainty is dropped.
pub fn parse_callback(frame: &Value, bot_id: &str) -> Option<Incoming> {
    if frame.get("cmd").and_then(Value::as_str) != Some("aibot_msg_callback") {
        return None;
    }
    let req_id = frame.pointer("/headers/req_id").and_then(Value::as_str).filter(|id| !id.is_empty() && id.len() <= 256 && id.chars().all(|c| c.is_ascii_graphic()))?;
    let body = frame.get("body")?;
    let from = body.pointer("/from/userid").and_then(Value::as_str).filter(|id| valid_id(id))?;
    if from == bot_id || body.get("aibotid").and_then(Value::as_str) != Some(bot_id) {
        return None;
    }
    let group = match body.get("chattype").and_then(Value::as_str)? {
        "single" => None,
        "group" if body["aibotid"].as_str() == Some(bot_id) => Some(body.get("chatid").and_then(Value::as_str).filter(|id| valid_id(id))?.to_string()),
        _ => return None,
    };
    let (text, unsupported) = match body.get("msgtype").and_then(Value::as_str)? {
        "text" => (body.pointer("/text/content").and_then(Value::as_str).unwrap_or_default().to_string(), false),
        "image" | "file" | "voice" | "video" | "mixed" => (String::new(), true),
        _ => return None,
    };
    let msgid = body.get("msgid").and_then(Value::as_str).unwrap_or_default();
    if msgid.len() > 256 { return None; }
    let msgid = msgid.to_owned();
    Some(Incoming { req_id: req_id.to_string(), msgid, group, from: from.to_string(), text, unsupported })
}

/// Whether a frame says another connection with this bot took this one over.
fn is_kick(frame: &Value) -> bool {
    frame.get("cmd").and_then(Value::as_str) == Some("aibot_event_callback") && frame.pointer("/body/event/eventtype").and_then(Value::as_str) == Some("disconnected_event")
}

/// The text of a group message that tags this bot, without the tag: WeCom puts the bot's `@name`
/// first in the text it delivers, so the text must start with `@` and exactly `bot_name`, then end
/// or continue after whitespace (a space, or the U+2005 WeCom inserts). A message that names
/// another member or another bot (`@Member`, `@Ragonx`), one that has no tag, and any message while
/// `bot_name` is not set are not tags (fail closed). Replies to the bot's messages are not recognised
/// yet, since the callback's quote shape is a live finding (KW0).
pub fn tag_rest<'a>(text: &'a str, bot_name: &str) -> Option<&'a str> {
    if !crate::store::valid_bot_name(bot_name) {
        return None;
    }
    let rest = text.trim_start().strip_prefix('@')?.strip_prefix(bot_name)?;
    match rest.chars().next() {
        None => Some(""),
        Some(c) if c.is_whitespace() => Some(rest.trim_start()),
        Some(_) => None,
    }
}

// ---------------------------------------------------------------------------------------------
// The throttle

/// At most `limit` frames to one chat in any `window`.
#[derive(Debug)]
pub struct Throttle {
    limit: usize,
    window: Duration,
    sent: HashMap<String, VecDeque<Instant>>,
}

impl Throttle {
    pub fn new(limit: usize, window: Duration) -> Throttle {
        Throttle { limit: limit.max(1), window, sent: HashMap::new() }
    }

    fn prune(&mut self, chat: &str, now: Instant) -> Option<&mut VecDeque<Instant>> {
        let window = self.window;
        if self.sent.len() >= MAX_CHATS && !self.sent.contains_key(chat) {
            self.sent.retain(|_, entries| entries.back().is_some_and(|at| *at + window > now));
            if self.sent.len() >= MAX_CHATS { return None; }
        }
        let list = self.sent.entry(chat.to_string()).or_default();
        while list.front().is_some_and(|at| *at + window <= now) {
            list.pop_front();
        }
        Some(list)
    }

    /// Takes a slot now, or says no (a draft that has no slot is dropped, the next one carries more).
    pub fn try_take(&mut self, chat: &str, now: Instant) -> bool {
        let limit = self.limit;
        let Some(list) = self.prune(chat, now) else { return false };
        if list.len() < limit {
            list.push_back(now);
            true
        } else {
            false
        }
    }

    /// Takes the next slot and says how long to wait for it (a final answer is delayed, never lost).
    pub fn reserve(&mut self, chat: &str, now: Instant) -> Option<Duration> {
        let (limit, window) = (self.limit, self.window);
        let list = self.prune(chat, now)?;
        if list.len() < limit {
            list.push_back(now);
            return Some(Duration::ZERO);
        }
        let free_at = list[list.len() - limit] + window;
        list.pop_front();
        list.push_back(free_at);
        Some(free_at.saturating_duration_since(now))
    }
}

/// How long things take; tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub heartbeat: Duration,
    pub draft_every: Duration,
    pub end_grace: Duration,
    pub refusal_every: Duration,
    pub rate_limit: usize,
    pub rate_window: Duration,
    pub backoff_start: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing { heartbeat: HEARTBEAT, draft_every: DRAFT_EVERY, end_grace: END_GRACE, refusal_every: REFUSAL_EVERY, rate_limit: RATE_LIMIT, rate_window: RATE_WINDOW, backoff_start: Duration::from_secs(1) }
    }
}

fn paired(dir: &Path, config: &WecomConfig, accounts: bool, member: &str) -> bool {
    if accounts {
        crate::bindings::Bindings::checked(dir).is_ok_and(|bindings| bindings.get("wecom", member).is_some())
    } else {
        config.users.iter().any(|id| id == member)
    }
}

/// Whether a reply to `chat` may still go out for the callback `member` wrote: one to one, only to the
/// paired member's own chat; in a group, only while the hub's group model (`groups.json`, read again
/// here) still allows the group. The sender's role in the group is the hub's to decide per turn
/// (answers only for anyone not named), so no pairing is asked of a group's sender.
fn allowed(dir: &Path, config: &WecomConfig, accounts: bool, chat: &str, member: &str) -> bool {
    match group_of(chat) {
        Some(_) => crate::groups::Groups::load(dir).is_allowed(chat),
        None => paired(dir, config, accounts, member) && chat.strip_prefix("wecom:") == Some(member),
    }
}

/// Shared by the renderer and its queued frames. Once either sees revocation, the
/// old callback stays closed even if the member later pairs again.
struct Callback {
    request: WecomRequest,
    chat: String,
    accounts: bool,
    shared: SharedRef,
    revoked: std::sync::atomic::AtomicBool,
    /// The one line an unknown group gets (MESSENGER_GROUPS GR-4): its callback carries that one
    /// frame to a group the model does not allow, and nothing else (`spent` closes it).
    unknown_group_line: bool,
    spent: std::sync::atomic::AtomicBool,
}

impl Callback {
    fn new(chat: &str, request: WecomRequest, accounts: bool, shared: &SharedRef) -> Arc<Self> {
        Arc::new(Self { request, chat: chat.into(), accounts, shared: shared.clone(), revoked: false.into(), unknown_group_line: false, spent: false.into() })
    }

    /// The callback of a tag in a group the model does not allow: good for one frame, the hub's line.
    fn for_unknown_group(chat: &str, request: WecomRequest, accounts: bool, shared: &SharedRef) -> Arc<Self> {
        Arc::new(Self { request, chat: chat.into(), accounts, shared: shared.clone(), revoked: false.into(), unknown_group_line: true, spent: false.into() })
    }

    /// The last check before a frame goes to the wire; an unknown group's single frame is used up here.
    fn deliver(&self, dir: &Path, config: Option<&WecomConfig>) -> bool {
        use std::sync::atomic::Ordering;
        if !self.allowed(dir, config) { return false; }
        !self.unknown_group_line || !self.spent.swap(true, Ordering::AcqRel)
    }

    fn allowed(&self, dir: &Path, config: Option<&WecomConfig>) -> bool {
        use std::sync::atomic::Ordering;
        if self.revoked.load(Ordering::Acquire) { return false; }
        if self.unknown_group_line && config.is_some() && !self.spent.load(Ordering::Acquire) { return true; }
        if config.is_some_and(|cfg| allowed(dir, cfg, self.accounts, &self.chat, &self.request.member)) { return true; }
        self.revoked.store(true, Ordering::Release);
        lock(&self.shared).approvals.remove(&self.chat);
        false
    }

    fn frame(self: &Arc<Self>, stream_id: &str, text: &str, finish: bool) -> Frame {
        Frame { body: respond_frame(&self.request.id, stream_id, text, finish), recipient: Some(self.clone()) }
    }
}

/// Only fixed inbound refusal lines may go to an unpaired recipient.
pub struct Frame {
    body: Value,
    recipient: Option<Arc<Callback>>,
}

/// What the handler and the renderer answer through: the link's frame queue, behind the throttle.
#[derive(Clone)]
pub struct Replier {
    frames: mpsc::Sender<Frame>,
    throttle: Arc<StdMutex<Throttle>>,
}

impl Replier {
    pub fn new(frames: mpsc::Sender<Frame>, timing: &Timing) -> Replier {
        Replier { frames, throttle: Arc::new(StdMutex::new(Throttle::new(timing.rate_limit, timing.rate_window))) }
    }

    fn throttle(&self) -> std::sync::MutexGuard<'_, Throttle> {
        self.throttle.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A frame that must get through: waits for its slot.
    async fn send(&self, chat: &str, frame: Frame) {
        let Some(wait) = self.throttle().reserve(chat, Instant::now()) else { return };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        let _ = self.frames.send(frame).await;
    }

    /// A frame that is only worth sending now (a draft): dropped when the chat has no slot.
    fn send_if_free(&self, chat: &str, frame: Frame) -> bool {
        if !self.throttle().try_take(chat, Instant::now()) {
            return false;
        }
        self.frames.try_send(frame).is_ok()
    }

    /// A one-frame line of the bridge's own (a refusal): never waits for a slot, and is dropped
    /// when the chat has none, so a flood of refused messages cannot hold the handler or the budget.
    fn say_if_free(&self, chat: &str, req_id: &str, text: &str) {
        self.send_if_free(chat, Frame { body: respond_frame(req_id, &request_id("s"), text, true), recipient: None });
    }
}

// ---------------------------------------------------------------------------------------------
// The connection

/// How one connection ended.
#[derive(Debug, PartialEq)]
enum Ended {
    /// Try again after the back-off. `subscribed` resets it.
    Again { subscribed: bool },
    /// Stop: WeCom is off, was refused, or another connection took over.
    Stop,
}

/// What a subscription's answer was.
enum Subscribed {
    Yes,
    Refused,
    Failed,
}

async fn open(url: &str, bot_id: &str, secret: &str) -> Result<(WsStream, Subscribed), ()> {
    if !url_allowed(url) {
        return Err(());
    }
    let limits = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_frame_size(Some(64 * 1024)).max_message_size(Some(64 * 1024));
    let (mut socket, _) = match tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async_with_config(url, Some(limits), false)).await {
        Ok(Ok(pair)) => pair,
        _ => return Err(()),
    };
    let id = request_id("sub");
    if socket.send(Message::text(subscribe_frame(&id, bot_id, secret).to_string())).await.is_err() {
        return Err(());
    }
    let answer = tokio::time::timeout(CONNECT_TIMEOUT, async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let frame: Value = serde_json::from_str(&text).unwrap_or_default();
                    if frame.pointer("/headers/req_id").and_then(Value::as_str) == Some(id.as_str()) {
                        return Some(frame);
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_))) => {}
                _ => return None,
            }
        }
    })
    .await;
    let result = match answer {
        Ok(Some(frame)) if frame.get("errcode").and_then(Value::as_i64) == Some(0) => Subscribed::Yes,
        Ok(Some(_)) => Subscribed::Refused,
        _ => Subscribed::Failed,
    };
    Ok((socket, result))
}

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The connection: subscribes, beats, forwards callbacks to the handler and the renderer's frames to
/// WeCom, and reconnects with the shared back-off until WeCom is turned off.
pub struct Link {
    pub url: String,
    pub dir: PathBuf,
    config: WecomConfig,
    events: mpsc::Sender<Event>,
    frames: mpsc::Receiver<Frame>,
    timing: Timing,
}

impl Link {
    pub fn new(url: &str, config: &WecomConfig, dir: PathBuf, events: mpsc::Sender<Event>, frames: mpsc::Receiver<Frame>, timing: Timing) -> Link {
        Link { url: url.to_string(), dir, config: config.clone(), events, frames, timing }
    }

    fn current_config(&self) -> Option<WecomConfig> {
        WecomConfig::load(&self.dir).filter(|cfg| cfg.bot_id == self.config.bot_id && cfg.secret == self.config.secret && cfg.consented == self.config.consented)
    }

    pub async fn run(mut self) {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let mut backoff = self.timing.backoff_start;
        loop {
            if self.current_config().is_none() {
                return;
            }
            match self.once().await {
                Ended::Stop => return,
                Ended::Again { subscribed } => {
                    if subscribed {
                        backoff = self.timing.backoff_start;
                    }
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(BACKOFF_CAP);
                }
            }
        }
    }

    async fn once(&mut self) -> Ended {
        let (mut socket, subscribed) = match open(&self.url, &self.config.bot_id, &self.config.secret).await {
            Ok(pair) => pair,
            Err(()) => {
                eprintln!("ragon chat: WeCom: the connection did not open");
                return Ended::Again { subscribed: false };
            }
        };
        match subscribed {
            Subscribed::Yes => {}
            Subscribed::Refused => {
                WecomState { kicked: false, refused: true }.save(&self.dir);
                eprintln!("ragon chat: WeCom refused the BotID or the Secret; run `ragon chat wecom setup` again.");
                return Ended::Stop;
            }
            Subscribed::Failed => {
                eprintln!("ragon chat: WeCom: the subscription got no answer");
                return Ended::Again { subscribed: false };
            }
        }
        WecomState::default().save(&self.dir);
        // What was queued while the connection was down answers requests that WeCom has closed.
        while self.frames.try_recv().is_ok() {}
        let mut beat = tokio::time::interval(self.timing.heartbeat);
        // A stall of our own (the handler is behind a burst) must not queue up beats that then fire
        // back to back and read as a silent peer.
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        beat.tick().await;
        let mut heard = true;
        let ended = loop {
            tokio::select! {
                _ = beat.tick() => {
                    if self.current_config().is_none() {
                        break Ended::Stop;
                    }
                    if !heard {
                        break Ended::Again { subscribed: true };
                    }
                    heard = false;
                    if socket.send(Message::text(ping_frame(&request_id("ping")).to_string())).await.is_err() {
                        break Ended::Again { subscribed: true };
                    }
                }
                out = self.frames.recv() => match out {
                    Some(frame) => {
                        let Some(config) = self.current_config() else { break Ended::Stop };
                        if frame.recipient.as_ref().is_some_and(|recipient| !recipient.deliver(&self.dir, Some(&config))) { continue; }
                        if socket.send(Message::text(frame.body.to_string())).await.is_err() {
                            break Ended::Again { subscribed: true };
                        }
                    }
                    None => break Ended::Stop,
                },
                frame = socket.next() => {
                    let text = match frame {
                        Some(Ok(Message::Text(text))) => text,
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break Ended::Again { subscribed: true },
                        Some(Ok(_)) => {
                            heard = true;
                            continue;
                        }
                    };
                    heard = true;
                    let frame: Value = serde_json::from_str(&text).unwrap_or_default();
                    if is_kick(&frame) {
                        WecomState { kicked: true, refused: false }.save(&self.dir);
                        eprintln!("ragon chat: WeCom: another connection with this bot took this one over; this bridge stops reading WeCom (`ragon chat start` takes it back).");
                        break Ended::Stop;
                    }
                    if let Some(message) = parse_callback(&frame, &self.config.bot_id) {
                        if self.events.send(Event::Message(message)).await.is_err() {
                            break Ended::Stop;
                        }
                        // The wait above was ours (a full queue), not the peer's silence: dropping the
                        // connection for it would lose every frame still queued behind this one.
                        heard = true;
                    }
                }
            }
        };
        let _ = socket.close(None).await;
        ended
    }
}

// ---------------------------------------------------------------------------------------------
// Setup (`ragon chat wecom setup`)

/// What setup says and asks, so a test can drive it.
pub trait SetupIo: Send {
    fn say(&mut self, text: &str);
    /// A line of input after `prompt`; None at the end of input.
    fn ask(&mut self, prompt: &str, secret: bool) -> Option<String>;
}

/// How setup ended.
#[derive(Debug, PartialEq)]
pub enum SetupResult {
    /// On; the config was saved. Carries the member who is paired.
    Bound(String),
    /// No consent: nothing was sent to Tencent.
    NoConsent,
    Failed(String),
}

/// The consent, the BotID and Secret, the member to pair, and a test connection (spec §7). Nothing
/// goes to `url` before the typed `yes`; nothing is saved unless WeCom accepted the subscription.
pub async fn setup(dir: &Path, url: &str, lang: Lang, io: &mut dyn SetupIo) -> SetupResult {
    io.say(&render(&Line::ConsentWeCom, lang));
    if io.ask("Type yes to turn WeCom on: ", false).as_deref() != Some("yes") {
        io.say("WeCom stays off.");
        return SetupResult::NoConsent;
    }
    let consented = store::now_secs();
    let Some(bot_id) = io.ask("BotID: ", false).map(|id| id.trim().to_string()).filter(|id| valid_id(id)) else {
        return SetupResult::Failed("The BotID is missing or has characters a BotID does not have.".to_string());
    };
    let Some(secret) = io.ask("Secret (not shown): ", true).map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.len() <= 256 && s.chars().all(|c| c.is_ascii_graphic())) else {
        return SetupResult::Failed("The Secret is missing or has characters a Secret does not have.".to_string());
    };
    let Some(member) = io.ask("Your WeCom userid (the member who may use the bot): ", false).map(|id| id.trim().to_string()).filter(|id| valid_id(id)) else {
        return SetupResult::Failed("The userid is missing or has characters a userid does not have.".to_string());
    };
    // Optional: without it no group message counts as a tag. A name that does not pass is not saved.
    let bot_name = io.ask("The bot's name as members @-mention it in a group (empty: groups stay off): ", false).map(|n| n.trim().trim_start_matches('@').to_string()).filter(|n| crate::store::valid_bot_name(n));
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match open(url, &bot_id, &secret).await {
        Ok((mut socket, Subscribed::Yes)) => {
            let _ = socket.close(None).await;
        }
        Ok((_, Subscribed::Refused)) => return SetupResult::Failed("WeCom refused the BotID or the Secret; nothing was saved.".to_string()),
        _ => return SetupResult::Failed("WeCom did not answer the connection; nothing was saved.".to_string()),
    }
    // One setup change at a time with a pairing in flight; a pairing that began under the old setup
    // finds this one and writes nothing.
    let _lock = match crate::store::messenger_lock(dir) {
        Ok(lock) => Some(lock),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return SetupResult::Failed(format!("Could not lock the WeCom settings: {err}")),
    };
    let mut config = WecomConfig::load(dir).unwrap_or_default();
    config.bot_id = bot_id;
    config.secret = secret;
    if let Some(name) = bot_name {
        config.bot_name = name;
    }
    config.consented = consented;
    if !config.users.contains(&member) {
        config.users.push(member.clone());
    }
    match config.save(dir) {
        Ok(()) => {
            WecomState::default().save(dir);
            SetupResult::Bound(member)
        }
        Err(err) => SetupResult::Failed(format!("Could not save the binding: {err}")),
    }
}

/// One line for `ragon chat status` when the connection needs the user's attention.
pub fn health_line(dir: &Path) -> Option<String> {
    let state = WecomState::load(dir);
    if state.kicked {
        Some("another connection with this bot took this one over; this bridge stopped reading WeCom (restart it with `ragon chat start` to take it back)".to_string())
    } else if state.refused {
        Some("WeCom refused the BotID or the Secret; run `ragon chat wecom setup` again".to_string())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// Inbound policy

/// Open approvals, and the number of callbacks awaiting processing by the hub.
#[derive(Default)]
pub struct Shared {
    approvals: HashMap<String, Vec<Open>>,
    in_flight: usize,
    /// The newest tag callback of each group: a group's turn reaches the hub as `Inbound::Group`,
    /// which carries no request, so the renderer picks the callback up here before it answers.
    groups: HashMap<String, Arc<Callback>>,
}

impl Shared {
    fn record_group(&mut self, chat: &str, callback: Arc<Callback>) -> bool {
        if self.groups.len() >= MAX_CHATS && !self.groups.contains_key(chat) {
            return false;
        }
        self.groups.insert(chat.to_owned(), callback);
        true
    }
}

pub type SharedRef = Arc<StdMutex<Shared>>;

fn lock(shared: &SharedRef) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Reads one typed message against a chat's open approvals (public for the tests).
pub fn read_approval_reply(shared: &SharedRef, chat: &str, text: &str) -> Reading {
    let open = lock(shared).approvals.get(chat).cloned().unwrap_or_default();
    read_reply(text, &open)
}

fn read_group_reply(text: &str, open: &[Open]) -> Reading {
    match read_reply(text, open) {
        Reading::Forward(word) if matches!(word.to_ascii_lowercase().as_str(), "yes" | "no") => match open.last() {
            Some(entry) if open.len() == 1 && entry.options == 2 => Reading::Answer { approval: entry.nonce.clone(), choice: usize::from(word.eq_ignore_ascii_case("no")) },
            _ => Reading::Refused,
        },
        Reading::Forward(word) if word.len() == 4 && word.bytes().all(|b| b.is_ascii_digit()) => Reading::Refused,
        reading => reading,
    }
}

/// The handler: applies the rules above to each message, then gives the hub what passed.
pub struct Handler {
    pub dir: PathBuf,
    pub hub: mpsc::Sender<Inbound>,
    pub shared: SharedRef,
    pub language: Option<Lang>,
    replier: Replier,
    bot_name: String,
    accounts: bool,
    seen: VecDeque<String>,
    told: HashSet<String>,
    wrong_codes: HashMap<String, u32>,
    wrong_total: u32,
    refusal_every: Duration,
    refused: HashMap<String, Instant>,
    admitted: HashSet<String>,
}

impl Handler {
    pub fn new(dir: PathBuf, hub: mpsc::Sender<Inbound>, shared: SharedRef, replier: Replier, accounts: bool) -> Handler {
        Handler { dir, hub, shared, language: None, replier, bot_name: String::new(), accounts, seen: VecDeque::new(), told: HashSet::new(), wrong_codes: HashMap::new(), wrong_total: 0, refusal_every: REFUSAL_EVERY, refused: HashMap::new(), admitted: HashSet::new() }
    }

    /// The name members @-mention the bot by in a group; without it no group message is a tag.
    #[must_use]
    pub fn with_bot_name(mut self, name: &str) -> Handler {
        self.bot_name = name.to_string();
        self
    }

    #[must_use]
    pub fn with_refusal_every(mut self, every: Duration) -> Handler {
        self.refusal_every = every;
        self
    }

    /// Whether `who` may be told a refusal now: once in `refusal_every`, and the table stays bounded.
    fn refusal_due(&mut self, who: &str) -> bool {
        let now = Instant::now();
        if self.refused.len() >= REFUSED_MEMBERS {
            let every = self.refusal_every;
            self.refused.retain(|_, at| now.duration_since(*at) < every);
            if self.refused.len() >= REFUSED_MEMBERS {
                return false;
            }
        }
        match self.refused.get(who) {
            Some(at) if now.duration_since(*at) < self.refusal_every => false,
            _ => {
                self.refused.insert(who.to_string(), now);
                true
            }
        }
    }

    fn release_callback(&self) {
        let mut shared = lock(&self.shared);
        shared.in_flight = shared.in_flight.saturating_sub(1);
    }

    fn admit_callback(&self) -> bool {
        let mut shared = lock(&self.shared);
        if shared.in_flight >= QUEUE_LIMIT { return false; }
        shared.in_flight += 1;
        true
    }

    fn callback(&self, chat: &str, message: &Incoming) -> Arc<Callback> {
        let request = WecomRequest { id: message.req_id.clone(), member: message.from.clone() };
        Callback::new(chat, request, self.accounts, &self.shared)
    }

    fn lang(&self, text: &str) -> Lang {
        pick(text, self.language)
    }

    pub async fn run(mut self, mut events: mpsc::Receiver<Event>) {
        while let Some(Event::Message(message)) = events.recv().await {
            self.handle(message).await;
        }
    }

    pub async fn handle(&mut self, message: Incoming) {
        if !message.msgid.is_empty() {
            if self.seen.contains(&message.msgid) {
                return;
            }
            self.seen.push_back(message.msgid.clone());
            if self.seen.len() > SEEN {
                self.seen.pop_front();
            }
        }
        let Some(config) = WecomConfig::load(&self.dir) else { return };
        if let Some(group) = &message.group {
            self.group_message(group, &message);
            return;
        }
        let paired = paired(&self.dir, &config, self.accounts, &message.from);
        if !paired {
            self.unpaired(&message).await;
            return;
        }
        let (chat, text) = (chat_key(&message.from), message.text.trim().to_string());
        if text.is_empty() {
            if message.unsupported && self.refusal_due(&format!("{chat}/{}", message.from)) {
                let body = render(&Line::TextOnly, self.lang(""));
                let frame = self.callback(&chat, &message).frame(&request_id("s"), &body, true);
                self.replier.send_if_free(&chat, frame);
            }
            return;
        }
        if !self.admitted.contains(&chat) && self.admitted.len() >= MAX_CHATS { return; }
        self.admitted.insert(chat.clone());
        match read_approval_reply(&self.shared, &chat, &text) {
            Reading::Forward(text) => {
                if !self.admit_callback() { return; }
                let request = WecomRequest { id: message.req_id, member: message.from };
                if self.hub.send(Inbound::WecomText { chat, request, text }).await.is_err() { self.release_callback(); }
            }
            Reading::Answer { approval, choice } => {
                if !self.admit_callback() { return; }
                let request = WecomRequest { id: message.req_id, member: message.from };
                if self.hub.send(Inbound::WecomAnswer { chat, request, approval, choice }).await.is_err() { self.release_callback(); }
            }
            Reading::Refused => {
                if self.refusal_due(&format!("{chat}/{}", message.from)) {
                    let body = render(&Line::NothingPending, self.lang(&text));
                    let frame = self.callback(&chat, &message).frame(&request_id("s"), &body, true);
                    self.replier.send_if_free(&chat, frame);
                }
            }
        }
    }

    /// A message in a group (MESSENGER_GROUPS GR-3, GR-8): only a tag reaches the hub, as
    /// `Inbound::Group` with the sender's `userid`; the hub owns the allow-list, the roles, the
    /// approvals and the answers-only profile. A message that does not start with the bot's own `@name`
    /// (`tag_rest`: another member's tag, an unset name, no tag),
    /// and any file or picture, is dropped here unread and unstored. An unknown group is passed on
    /// once per run (the hub says its one line and remembers it), and only while the table of told
    /// groups has room, so a flood of groups costs nothing.
    fn group_message(&mut self, group: &str, message: &Incoming) {
        if message.unsupported {
            return;
        }
        let Some(rest) = tag_rest(&message.text, &self.bot_name) else {
            return;
        };
        let chat = group_key(group);
        let allowed = crate::groups::Groups::load(&self.dir).is_allowed(&chat);
        // Keep one hub slot for an allowed group when unknown groups arrive in a burst.
        if !allowed && self.hub.capacity() <= 1 { return; }
        let Ok(slot) = self.hub.clone().try_reserve_owned() else { return };
        let text: String = rest.trim().chars().take(GROUP_TEXT_LIMIT).collect();
        if !allowed {
            if self.told.len() >= TOLD_GROUPS || !self.told.insert(group.to_string()) {
                return;
            }
        } else if text.is_empty() {
            return;
        }
        let reading = {
            let mut shared = lock(&self.shared);
            let request = WecomRequest { id: message.req_id.clone(), member: message.from.clone() };
            let callback = if allowed { Callback::new(&chat, request, self.accounts, &self.shared) } else { Callback::for_unknown_group(&chat, request, self.accounts, &self.shared) };
            if !shared.record_group(&chat, callback) { return; }
            let open = shared.approvals.get(&chat).map_or(&[][..], Vec::as_slice);
            read_group_reply(&text, open)
        };
        let sender = message.from.clone();
        let inbound = match reading {
            Reading::Forward(text) => Inbound::Group { chat, sender, tagged: true, text },
            Reading::Answer { approval, choice } => Inbound::GroupAnswer { chat, sender, approval, choice },
            Reading::Refused => {
                if self.refusal_due(&format!("{chat}/{sender}")) {
                    self.replier.say_if_free(&chat, &message.req_id, &render(&Line::NothingPending, self.lang(&text)));
                }
                return;
            }
        };
        slot.send(inbound);
    }

    /// A one-to-one message from a member who is not paired: on a node with accounts a pairing code
    /// binds them; otherwise one line a day, and nothing reaches the hub.
    async fn unpaired(&mut self, message: &Incoming) {
        let chat = chat_key(&message.from);
        let text = message.text.trim();
        let text = text.strip_prefix("/pair ").map(str::trim).unwrap_or(text);
        let tried = self.wrong_codes.get(&message.from).copied().unwrap_or(0);
        if self.accounts && crate::bindings::looks_like_code(text) && tried < PAIRING_ATTEMPTS && self.wrong_total < PAIRING_ATTEMPTS_ALL {
            let home = crate::bindings::home_of(&self.dir);
            match crate::bindings::pair(&self.dir, &home, "wecom", text, &message.from, &chat).await {
                Ok((_, line)) => {
                    self.wrong_codes.remove(&message.from);
                    let callback = self.callback(&chat, message);
                    self.replier.send(&chat, callback.frame(&request_id("s"), &line, true)).await;
                }
                Err(refused) => {
                    // Only a code the primary refused is a wrong guess: an accounts service that is
                    // down must not lock a member out, or the whole bridge, until restart.
                    if matches!(refused, crate::bindings::Refused::Invalid) {
                        self.wrong_codes.insert(message.from.clone(), tried + 1);
                        self.wrong_total += 1;
                    }
                    self.replier.say_if_free(&chat, &message.req_id, &render(&Line::NotPaired, self.lang(text)));
                }
            }
        } else if crate::bindings::hint_due(&self.dir, &chat, store::now_secs()) {
            self.replier.say_if_free(&chat, &message.req_id, &render(&Line::NotPaired, self.lang(text)));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Outbound

/// The turn's open stream in a chat.
struct Turn {
    request: Arc<Callback>,
    stream_id: String,
    last_draft: Instant,
    last_text: String,
    /// When the hub said the turn ended: the final message follows at once, and takes the stream over.
    ended: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
enum ReplyTo {
    Callback,
    Turn,
    Final,
}

#[derive(Clone, Copy, PartialEq)]
enum TurnAccess {
    Open,
    Revoked,
    // TurnEnded was observed. Suppress its final answer; the next turn may start.
    RevokedEnded,
}

struct Route {
    latest: Option<Arc<Callback>>,
    access: TurnAccess,
}

/// The renderer: the hub's output as stream frames, in the conversation the member last wrote in.
pub struct Renderer {
    accounts: bool,
    dir: PathBuf,
    shared: SharedRef,
    replier: Replier,
    language: Option<Lang>,
    draft_every: Duration,
    end_grace: Duration,
    turns: HashMap<String, Turn>,
    requests: HashMap<String, Route>,
}

impl Renderer {
    pub fn new(dir: PathBuf, shared: SharedRef, replier: Replier, timing: &Timing) -> Renderer {
        Renderer { accounts: false, dir, shared, replier, language: None, draft_every: timing.draft_every, end_grace: timing.end_grace, turns: HashMap::new(), requests: HashMap::new() }
    }

    #[must_use]
    pub fn with_language(mut self, language: Option<Lang>) -> Renderer {
        self.language = language;
        self
    }

    pub async fn run(mut self, mut outbound: mpsc::UnboundedReceiver<Outbound>) {
        loop {
            let due = self.turns.iter().filter_map(|(_, turn)| turn.ended).min().map(|at| at + self.end_grace);
            let out = match due {
                Some(at) => tokio::select! {
                    out = outbound.recv() => out,
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(at)) => {
                        self.close_expired().await;
                        continue;
                    }
                },
                None => outbound.recv().await,
            };
            match out {
                Some(out) => self.render(out).await,
                None => return,
            }
        }
    }

    /// Finishes the streams whose turn ended and got no final message.
    async fn close_expired(&mut self) {
        let now = Instant::now();
        let grace = self.end_grace;
        let expired: Vec<String> = self.turns.iter().filter(|(_, turn)| turn.ended.is_some_and(|at| at + grace <= now)).map(|(chat, _)| chat.clone()).collect();
        for chat in expired {
            self.end_turn(&chat).await;
        }
    }

    /// A group's newest tag callback (left by the handler) becomes the chat's route to answer.
    fn take_group_callback(&mut self, chat: &str) {
        if group_of(chat).is_none() { return; }
        let Some(callback) = lock(&self.shared).groups.remove(chat) else { return };
        if let Some(route) = self.requests.get_mut(chat) {
            route.latest = Some(callback);
        } else if self.requests.len() < MAX_CHATS {
            self.requests.insert(chat.to_string(), Route { latest: Some(callback), access: TurnAccess::Open });
        }
    }

    fn request(&mut self, chat: &str, to: ReplyTo) -> Option<Arc<Callback>> {
        let route = self.requests.get(chat)?;
        if to != ReplyTo::Callback && route.access != TurnAccess::Open { return None; }
        let turn = self.turns.get(chat).filter(|_| to != ReplyTo::Callback);
        let request = turn.map(|turn| &turn.request).or(route.latest.as_ref())?.clone();
        if self.authorized(chat, &request) { Some(request) } else { None }
    }

    fn authorized(&mut self, chat: &str, request: &Arc<Callback>) -> bool {
        if request.allowed(&self.dir, WecomConfig::load(&self.dir).as_ref()) {
            return true;
        }
        let ended = self.turns.remove(chat).is_none_or(|turn| turn.ended.is_some());
        if let Some(route) = self.requests.get_mut(chat) {
            if route.latest.as_ref().is_some_and(|latest| Arc::ptr_eq(latest, request)) { route.latest = None; }
            if route.access == TurnAccess::Open {
                route.access = if ended { TurnAccess::RevokedEnded } else { TurnAccess::Revoked };
            }
        }
        lock(&self.shared).approvals.remove(chat);
        false
    }

    fn lang(&self, text: &str) -> Lang {
        pick(text, self.language)
    }

    /// Sends `text` to the chat, split under the limit. With no `req_id` (the chat has not written
    /// since this bridge started) nothing is sent: WeCom's replies answer a message, they do not push.
    async fn send(&mut self, chat: &str, text: &str, to: ReplyTo) {
        let Some(request) = self.request(chat, to) else { return };
        let mut turn = if to == ReplyTo::Final { self.turns.remove(chat) } else { None };
        for part in crate::render::split(text, MESSAGE_LIMIT) {
            if !self.authorized(chat, &request) { return; }
            let stream_id = turn.take().map_or_else(|| request_id("s"), |t| t.stream_id);
            self.replier.send(chat, request.frame(&stream_id, &part, true)).await;
        }
    }

    pub async fn render(&mut self, out: Outbound) {
        let chat = out.chat().to_string();
        self.take_group_callback(&chat);
        match out {
            Outbound::WecomCallback { request, .. } => {
                let mut shared = lock(&self.shared);
                shared.in_flight = shared.in_flight.saturating_sub(1);
                let request = Callback::new(&chat, request, self.accounts, &self.shared);
                if let Some(route) = self.requests.get_mut(&chat) {
                    route.latest = Some(request);
                } else if self.requests.len() < MAX_CHATS {
                    self.requests.insert(chat, Route { latest: Some(request), access: TurnAccess::Open });
                }
            }
            Outbound::Draft { text, .. } => self.draft(&chat, &text).await,
            Outbound::Message { markdown, .. } => self.send(&chat, &markdown, ReplyTo::Final).await,
            Outbound::Notice { text, .. } => self.send(&chat, &text, ReplyTo::Callback).await,
            // Repository work happens in the app; nothing about a repository goes to Tencent.
            Outbound::RepoNotice { .. } | Outbound::RepoTypedRefusal { .. } => self.send(&chat, "Repo work happens in the app.", ReplyTo::Callback).await,
            Outbound::Approval { id, text, options, .. } => {
                if self.request(&chat, ReplyTo::Turn).is_none() { return; }
                let Some(code) = self.new_code(&chat) else {
                    self.send(&chat, "Too many approvals are open. Finish a displayed request first.", ReplyTo::Turn).await;
                    return;
                };
                lock(&self.shared).approvals.entry(chat.clone()).or_default().push(Open { nonce: id, code: code.clone(), options: options.len() });
                let lang = self.lang(&text);
                let body = if options.len() == 2 {
                    render(&Line::Approval { request: &text, code: &code }, lang)
                } else {
                    let listing: Vec<String> = options.iter().enumerate().map(|(i, option)| format!("{}. {option}", i + 1)).collect();
                    render(&Line::PickNumber { request: &format!("{text}\n{}", listing.join("\n")), code: &code }, lang)
                };
                self.send(&chat, &body, ReplyTo::Turn).await;
            }
            Outbound::ApprovalClosed { id, outcome, .. } => {
                if let Some(list) = lock(&self.shared).approvals.get_mut(&chat) {
                    list.retain(|open| open.nonce != id);
                }
                if self.request(&chat, ReplyTo::Turn).is_some() {
                    self.send(&chat, &outcome, ReplyTo::Callback).await;
                }
            }
            Outbound::ThreadNamed { .. } => {}
            Outbound::File { .. } => self.send(&chat, &render(&Line::TextOnly, self.lang("")), ReplyTo::Turn).await,
            Outbound::TurnEnded { .. } => {
                if let Some(route) = self.requests.get_mut(&chat) {
                    if route.access == TurnAccess::Revoked { route.access = TurnAccess::RevokedEnded; }
                }
                if let Some(turn) = self.turns.get_mut(&chat) {
                    turn.ended = Some(Instant::now());
                }
            }
        }
    }

    /// The answer so far, as the next frame of the turn's stream (the first one says `working…`).
    async fn draft(&mut self, chat: &str, text: &str) {
        if text.is_empty() {
            if self.turns.get(chat).is_some_and(|turn| turn.ended.is_some()) {
                self.end_turn(chat).await;
            }
            if let Some(route) = self.requests.get_mut(chat) {
                if route.access == TurnAccess::RevokedEnded { route.access = TurnAccess::Open; }
            }
        }
        let Some(request) = self.request(chat, ReplyTo::Turn) else { return };
        let working = render(&Line::Working, self.lang(text));
        let content = if text.trim().is_empty() { working } else { crate::render::split(text, MESSAGE_LIMIT).into_iter().next().unwrap_or_default() };
        let now = Instant::now();
        let every = self.draft_every;
        let turn = self.turns.entry(chat.to_string()).or_insert_with(|| Turn { request, stream_id: request_id("s"), last_draft: now.checked_sub(every).unwrap_or(now), last_text: String::new(), ended: None });
        if now.duration_since(turn.last_draft) < every || content == turn.last_text {
            return;
        }
        if self.replier.send_if_free(chat, turn.request.frame(&turn.stream_id, &content, false)) {
            turn.last_draft = now;
            turn.last_text = content;
        }
    }

    /// A turn that ended without a final message (stopped): its stream is finished where it stands.
    async fn end_turn(&mut self, chat: &str) {
        let Some(turn) = self.turns.remove(chat) else { return };
        if !self.authorized(chat, &turn.request) { return; }
        let text = if turn.last_text.is_empty() { "…" } else { turn.last_text.as_str() };
        self.replier.send(chat, turn.request.frame(&turn.stream_id, text, true)).await;
    }

    /// A four-digit code no open approval of the chat has.
    fn new_code(&self, chat: &str) -> Option<String> {
        let shared = lock(&self.shared);
        let taken = shared.approvals.get(chat).map_or(&[][..], Vec::as_slice);
        if taken.len() >= MAX_OPEN { return None; }
        let start = random_u64() % 10_000;
        (0..=taken.len()).map(|offset| format!("{:04}", (start + offset as u64) % 10_000))
            .find(|code| taken.iter().all(|entry| entry.code != *code))
    }
}

/// Starts the connection, the handler and the renderer. Returns the bot's id.
pub fn start(
    config: &WecomConfig,
    url: &str,
    dir: PathBuf,
    hub: mpsc::Sender<Inbound>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    accounts: bool,
    language: Option<Lang>,
) -> String {
    start_with(config, url, dir, hub, outbound, accounts, language, Timing::default())
}

/// [`start`] with its timing given.
#[allow(clippy::too_many_arguments)]
pub fn start_with(
    config: &WecomConfig,
    url: &str,
    dir: PathBuf,
    hub: mpsc::Sender<Inbound>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    accounts: bool,
    language: Option<Lang>,
    timing: Timing,
) -> String {
    let (frames_tx, frames_rx) = mpsc::channel(QUEUE_LIMIT);
    let (events_tx, events_rx) = mpsc::channel(QUEUE_LIMIT);
    let replier = Replier::new(frames_tx, &timing);
    let shared: SharedRef = Arc::default();
    let mut renderer = Renderer::new(dir.clone(), shared.clone(), replier.clone(), &timing).with_language(language);
    renderer.accounts = accounts;
    tokio::spawn(renderer.run(outbound));
    let mut handler = Handler::new(dir.clone(), hub, shared, replier, accounts).with_refusal_every(timing.refusal_every).with_bot_name(&config.bot_name);
    handler.language = language;
    tokio::spawn(handler.run(events_rx));
    tokio::spawn(Link::new(url, config, dir, events_tx, frames_rx, timing).run());
    config.bot_id.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn revoked_turns_discard_state_before_each_kind_of_output() {
        let chat = chat_key("member");
        for event in ["answer", "draft", "approval", "expiry", "corrupt bindings", "off"] {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = WecomConfig {
                bot_id: "bot".into(), secret: "secret".into(), bot_name: String::new(), consented: 1,
                users: vec!["member".into()],
            };
            cfg.save(dir.path()).unwrap();
            let (tx, mut frames) = mpsc::channel(8);
            let shared = SharedRef::default();
            let timing = Timing { draft_every: Duration::ZERO, ..Timing::default() };
            let mut renderer = Renderer::new(dir.path().into(), shared.clone(), Replier::new(tx, &timing), &timing);
            if event == "corrupt bindings" {
                renderer.accounts = true;
                let mut bindings = crate::bindings::Bindings::default();
                bindings.bind("wecom", "member", crate::bindings::Binding { username: "member".into(), key: "key".into(), chat: chat.clone() });
                bindings.save(dir.path()).unwrap();
            }
            let request = WecomRequest { id: "request".into(), member: "member".into() };
            renderer.render(Outbound::WecomCallback { chat: chat.clone(), request }).await;
            renderer.draft(&chat, "").await;
            let prompt = Outbound::Approval { chat: chat.clone(), id: "pending".into(), text: "prompt".into(), options: vec!["yes".into(), "no".into()] };
            renderer.render(prompt.clone()).await;
            let queued = frames.try_recv().unwrap();
            assert!(frames.try_recv().is_ok());
            assert!(lock(&shared).approvals.contains_key(&chat));

            if event == "corrupt bindings" {
                std::fs::write(dir.path().join("bindings.json"), b"{").unwrap();
            } else if event == "off" {
                std::fs::remove_file(WecomConfig::path(dir.path())).unwrap();
            } else {
                cfg.users.clear();
                cfg.save(dir.path()).unwrap();
            }
            match event {
                "answer" => renderer.render(Outbound::Message { chat: chat.clone(), markdown: "late".into() }).await,
                "draft" => renderer.draft(&chat, "late").await,
                "approval" | "corrupt bindings" | "off" => renderer.render(prompt.clone()).await,
                "expiry" => renderer.end_turn(&chat).await,
                _ => unreachable!(),
            }
            assert!(frames.try_recv().is_err(), "{event} was queued");
            assert!(!renderer.turns.contains_key(&chat), "{event} retained the stream");
            assert!(!lock(&shared).approvals.contains_key(&chat), "{event} retained approvals");
            renderer.render(prompt).await;
            assert!(!lock(&shared).approvals.contains_key(&chat), "queued prompt reopened a revoked approval");
            cfg.users = vec!["member".into()];
            cfg.save(dir.path()).unwrap();
            renderer.render(Outbound::Message { chat: chat.clone(), markdown: "old answer".into() }).await;
            assert!(frames.try_recv().is_err(), "{event} reopened the old callback");
            assert!(!queued.recipient.unwrap().allowed(dir.path(), Some(&cfg)), "{event} reopened an already queued frame");
        }
    }

    #[test]
    fn only_wecoms_name_or_a_loopback_stand_in_gets_the_secret() {
        assert!(url_allowed(WS_URL));
        assert!(url_allowed("ws://127.0.0.1:4455"));
        for bad in [
            "ws://openws.work.weixin.qq.com",
            "wss://openws.work.weixin.qq.com.evil.example",
            "wss://openws.work.weixin.qq.com@evil.example",
            "wss://evil.example",
            "ws://127.0.0.1.evil.example:80",
            "ws://127.0.0.1@evil.example:80",
            "ws://127.0.0.1:80@evil.example",
            "ws://localhost:80",
            "",
        ] {
            assert!(!url_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn a_group_key_never_equals_a_members() {
        assert!(valid_id("member1") && valid_id("a.b_c-d@e=") && !valid_id("~x") && !valid_id("") && !valid_id("a b") && !valid_id(&"a".repeat(129)));
        assert_eq!(group_of(&group_key("g1")), Some("g1"));
        assert_eq!(group_of(&chat_key("g1")), None);
        assert_eq!(group_of("wecom:~"), None);
    }

    #[test]
    fn a_tag_names_this_bot_and_is_dropped_from_the_message() {
        assert_eq!(tag_rest("@Ragon hello", "Ragon"), Some("hello"));
        assert_eq!(tag_rest("@Ragon\u{2005}你好", "Ragon"), Some("你好"));
        assert_eq!(tag_rest("  @Ragon   hi there", "Ragon"), Some("hi there"));
        assert_eq!(tag_rest("@Ragon", "Ragon"), Some(""));
        assert_eq!(tag_rest("@My Bot do it", "My Bot"), Some("do it"));
        assert_eq!(tag_rest("hello @Ragon", "Ragon"), None);
    }

    #[test]
    fn a_message_for_someone_else_or_with_no_bot_name_is_not_a_tag() {
        assert_eq!(tag_rest("@Member hi", "Ragon"), None);
        assert_eq!(tag_rest("@Ragonx hi", "Ragon"), None);
        assert_eq!(tag_rest("@ragon hi", "Ragon"), None);
        assert_eq!(tag_rest("@My hi", "My Bot"), None);
        assert_eq!(tag_rest("@Ragon hi", ""), None, "unset name: fail closed");
        assert_eq!(tag_rest("@ hi", ""), None);
        assert_eq!(tag_rest("@Ragon hi", "Rag\u{0}on"), None);
        assert_eq!(tag_rest("@Ragon hi", "@Ragon"), None);
    }

    fn callback(chattype: &str, chat: Option<&str>, from: &str, msgtype: &str) -> Value {
        let mut body = json!({ "aibotid": "bot", "msgid": "m1", "chattype": chattype, "from": { "userid": from }, "msgtype": msgtype, "text": { "content": "hi" } });
        if let Some(chat) = chat {
            body["chatid"] = json!(chat);
        }
        json!({ "cmd": "aibot_msg_callback", "headers": { "req_id": "r1" }, "body": body })
    }

    #[test]
    fn an_unqualified_group_reply_never_selects_between_two_approvals() {
        let open: Vec<Open> = ["1234", "5678"].into_iter().map(|code| Open {
            nonce: code.into(), code: code.into(), options: 2,
        }).collect();
        assert!(matches!(read_group_reply("yes", &open), Reading::Refused));
        assert!(matches!(read_group_reply("no", &open), Reading::Refused));
        assert!(matches!(read_group_reply("0000", &open), Reading::Refused));
        assert!(matches!(read_group_reply("yes 1234", &open), Reading::Answer { approval, choice: 0 } if approval == "1234"));
    }

    #[test]
    fn reply_routes_and_open_approval_codes_refuse_overflow() {
        let shared: SharedRef = Arc::default();
        let timing = Timing::default();
        let (frames, _) = mpsc::channel(1);
        let renderer = Renderer::new(PathBuf::new(), shared.clone(), Replier::new(frames, &timing), &timing);
        let mut state = lock(&shared);
        let probe = |chat: &str| Callback::new(chat, WecomRequest { id: "r".into(), member: "m".into() }, false, &shared);
        for index in 0..MAX_CHATS {
            let chat = format!("wecom:~room-{index}");
            assert!(state.record_group(&chat, probe(&chat)));
        }
        assert!(!state.record_group("wecom:~overflow", probe("wecom:~overflow")));
        assert!(!state.groups.contains_key("wecom:~overflow"));
        assert!(state.record_group("wecom:~room-0", probe("wecom:~room-0")));
        for index in 0..MAX_OPEN {
            state.approvals.entry("room-0".into()).or_default().push(Open {
                nonce: index.to_string(), code: format!("{index:04}"), options: 2,
            });
        }
        drop(state);
        assert!(renderer.new_code("room-0").is_none());
        assert!(renderer.new_code("room-1").is_some());
    }

    #[test]
    fn callbacks_are_read_strictly() {
        let single = parse_callback(&callback("single", None, "member1", "text"), "bot").unwrap();
        assert_eq!((single.group.as_deref(), single.from.as_str(), single.text.as_str(), single.unsupported), (None, "member1", "hi", false));
        let group = parse_callback(&callback("group", Some("g1"), "member1", "text"), "bot").unwrap();
        assert_eq!(group.group.as_deref(), Some("g1"));
        assert!(parse_callback(&callback("single", None, "member1", "image"), "bot").unwrap().unsupported);
        // Dropped: the bot itself, a group with no or an odd chat id, an odd user id, an unknown chat or message type.
        assert!(parse_callback(&callback("single", None, "bot", "text"), "bot").is_none());
        assert!(parse_callback(&callback("group", None, "member1", "text"), "bot").is_none());
        assert!(parse_callback(&callback("group", Some("a b"), "member1", "text"), "bot").is_none());
        assert!(parse_callback(&callback("single", None, "a/b", "text"), "bot").is_none());
        assert!(parse_callback(&callback("channel", None, "member1", "text"), "bot").is_none());
        assert!(parse_callback(&callback("single", None, "member1", "event"), "bot").is_none());
        let mut no_req = callback("single", None, "member1", "text");
        no_req["headers"] = json!({});
        assert!(parse_callback(&no_req, "bot").is_none());
        let mut other = callback("single", None, "member1", "text");
        other["cmd"] = json!("aibot_event_callback");
        assert!(parse_callback(&other, "bot").is_none());
    }

    #[test]
    fn the_throttle_allows_thirty_a_minute_to_one_chat_and_delays_the_rest() {
        let mut throttle = Throttle::new(30, Duration::from_secs(60));
        let t0 = Instant::now();
        for _ in 0..30 {
            assert!(throttle.try_take("a", t0));
        }
        assert!(!throttle.try_take("a", t0), "the 31st draft is dropped");
        assert!(throttle.try_take("b", t0), "another chat has its own budget");
        assert_eq!(throttle.reserve("a", t0), Some(Duration::from_secs(60)));
        // The reserved slot counts: the next one waits for the second-oldest, not the same slot.
        assert_eq!(throttle.reserve("a", t0), Some(Duration::from_secs(60)));
        assert!(throttle.try_take("a", t0 + Duration::from_secs(121)), "a minute later the budget is back");
        let mut fresh = Throttle::new(2, Duration::from_secs(10));
        assert_eq!(fresh.reserve("a", t0), Some(Duration::ZERO));
        assert_eq!(fresh.reserve("a", t0 + Duration::from_secs(1)), Some(Duration::ZERO));
        assert_eq!(fresh.reserve("a", t0 + Duration::from_secs(2)), Some(Duration::from_secs(8)));
        assert_eq!(fresh.reserve("a", t0 + Duration::from_secs(3)), Some(Duration::from_secs(8)));
    }

    fn paired_handler(hub: mpsc::Sender<Inbound>) -> (tempfile::TempDir, Handler, SharedRef, Replier, Timing) {
        let dir = tempfile::tempdir().unwrap();
        WecomConfig { bot_id: "bot".into(), secret: "secret".into(), bot_name: String::new(), consented: 1, users: vec!["member".into()] }.save(dir.path()).unwrap();
        let (frames, _kept) = mpsc::channel(8);
        std::mem::forget(_kept);
        let timing = Timing::default();
        let shared = SharedRef::default();
        let replier = Replier::new(frames, &timing);
        let handler = Handler::new(dir.path().into(), hub, shared.clone(), replier.clone(), false);
        (dir, handler, shared, replier, timing)
    }

    fn typed(n: usize) -> Incoming {
        Incoming { req_id: format!("r{n}"), msgid: format!("m{n}"), group: None, from: "member".into(), text: format!("hello {n}"), unsupported: false }
    }

    /// The callback bound: `admit_callback` refuses at QUEUE_LIMIT, and nothing past it reaches the hub.
    #[tokio::test]
    async fn a_callback_past_the_queue_limit_is_not_admitted() {
        let (hub, mut seen) = mpsc::channel(QUEUE_LIMIT * 2);
        let (_dir, mut handler, shared, _replier, _timing) = paired_handler(hub);
        for n in 0..QUEUE_LIMIT {
            handler.handle(typed(n)).await;
        }
        assert_eq!(lock(&shared).in_flight, QUEUE_LIMIT);
        handler.handle(typed(QUEUE_LIMIT)).await;
        assert_eq!(lock(&shared).in_flight, QUEUE_LIMIT, "the counter never passes the bound");
        let mut delivered = 0;
        while seen.try_recv().is_ok() {
            delivered += 1;
        }
        assert_eq!(delivered, QUEUE_LIMIT, "callback 65 was refused and reached no one");
        assert!(!handler.admit_callback());
    }

    /// A slot comes back when the renderer meets the hub's `WecomCallback`, so callback 65 after 64
    /// answered ones is admitted.
    #[tokio::test]
    async fn a_slot_is_released_when_a_callback_is_rendered() {
        let (hub, mut seen) = mpsc::channel(QUEUE_LIMIT * 2);
        let (dir, mut handler, shared, replier, timing) = paired_handler(hub);
        let mut renderer = Renderer::new(dir.path().into(), shared.clone(), replier, &timing);
        let chat = chat_key("member");
        for n in 0..QUEUE_LIMIT {
            handler.handle(typed(n)).await;
        }
        for n in 0..QUEUE_LIMIT {
            renderer.render(Outbound::WecomCallback { chat: chat.clone(), request: WecomRequest { id: format!("r{n}"), member: "member".into() } }).await;
        }
        assert_eq!(lock(&shared).in_flight, 0, "every answered callback gave its slot back");
        while seen.try_recv().is_ok() {}
        handler.handle(typed(QUEUE_LIMIT)).await;
        assert!(matches!(seen.try_recv(), Ok(Inbound::WecomText { .. })), "callback 65 after 64 answered ones is admitted");
        // A render with nothing in flight never underflows the counter.
        renderer.render(Outbound::WecomCallback { chat: chat.clone(), request: WecomRequest { id: "x".into(), member: "member".into() } }).await;
        renderer.render(Outbound::WecomCallback { chat, request: WecomRequest { id: "y".into(), member: "member".into() } }).await;
        assert_eq!(lock(&shared).in_flight, 0);
    }

    /// A hub that is gone costs no slot: a failed send gives it back at once.
    #[tokio::test]
    async fn a_failed_hub_send_gives_its_slot_back() {
        let (hub, seen) = mpsc::channel(4);
        drop(seen);
        let (_dir, mut handler, shared, _replier, _timing) = paired_handler(hub);
        for n in 0..QUEUE_LIMIT + 8 {
            handler.handle(typed(n)).await;
            assert_eq!(lock(&shared).in_flight, 0, "send {n} failed and kept its slot");
        }
    }
}
