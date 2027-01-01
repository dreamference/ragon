//! The Telegram adapter (RAGON_CHAT §4): the less private messenger, for users who typed `yes`
//! to everything passing through Telegram's servers unencrypted.
//!
//! It long-polls `getUpdates` (no webhook, no open port), accepts private chats with paired users
//! only (pairing is `/pair <code>` with a code `ragon chat telegram pair` wrote), leaves groups unless
//! the owner turned them on (`[chat] telegram_groups`: then a tag in an allowed group is read), and
//! renders the hub's output: live answers through `sendMessageDraft` (a 30-second preview that is
//! refreshed, with Telegram's stop button), the final answer as HTML split under 4,096 characters
//! with a plain-text fallback, approvals as inline buttons. The token is in every request URL, so
//! no error is ever shown with its URL (`without_url`).

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use serde_json::Value;
use serde_json::json;
use tokio::sync::Mutex;
use tokio::sync::mpsc;
use tokio::sync::watch;

use crate::attachments::Media;
use crate::blocks;
use crate::hub::AIRGAP_LINE;
use crate::hub::HELP;
use crate::hub::Inbound;
use crate::hub::Outbound;
use crate::hub::airgap_pause;
use crate::hub::airgap_withheld;
use crate::render;
use crate::repo_notice::AppThreadId;
use crate::repo_notice::RepoName;
use crate::store;
use crate::store::TelegramConfig;

pub const API_ROOT: &str = "https://api.telegram.org";
/// Telegram's limit is 4,096 characters after entities are parsed; this leaves room.
pub const MESSAGE_LIMIT: usize = 4000;
const DRAFT_LIMIT: usize = 4096;
/// Drafts to one chat, every topic together, at most this often (Telegram: one message a second).
const DRAFT_GAP_MS: u64 = 1_000;
const POLL_TIMEOUT_S: u64 = 50;
/// Wrong pairing codes tolerated before every pending code is withdrawn.
const PAIRING_ATTEMPTS: u32 = 10;
pub const UNPAIRED_REPLY: &str = "This Telegram chat is not paired to a Ragon account. Run `ragon pair telegram` where you are signed in, then send me the code.";
/// On a node without accounts (0.9.7's pairing), at most once a day per user.
const LEGACY_UNPAIRED_REPLY_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
pub const LEGACY_UNPAIRED_REPLY: &str = "This is a private Ragon. Ask its owner to pair you.";

/// The Telegram users that may talk to the bot: the bound users on a node with accounts, the
/// `users` list of telegram.json on a node without (0.9.7's pairing).
fn paired_users(dir: &std::path::Path, accounts: bool) -> Vec<i64> {
    if accounts { bound_users(dir) } else { TelegramConfig::users_in(dir) }
}

/// The Telegram user ids with a binding.
fn bound_users(dir: &std::path::Path) -> Vec<i64> {
    crate::bindings::Bindings::load(dir).identities("telegram").iter().filter_map(|id| id.parse().ok()).collect()
}

/// A Bot API error, without the request's URL (it carries the token).
#[derive(Clone, Debug, PartialEq)]
pub struct ApiError {
    pub description: String,
    pub retry_after: Option<u64>,
    /// The method does not exist on this server (an older Bot API).
    pub missing_method: bool,
}

impl ApiError {
    /// Whether Telegram refused the call because the topic was deleted, closed or does not exist.
    pub fn is_topic_gone(&self) -> bool {
        let lower = self.description.to_ascii_lowercase();
        lower.contains("topic_deleted")
            || lower.contains("topic_closed")
            || lower.contains("message thread not found")
            || lower.contains("topic not found")
            || lower.contains("thread not found")
            || lower.contains("message_thread_invalid")
    }

    /// For the log: what kind of refusal it is, then Telegram's own words as `log_reason` leaves them.
    /// About a message it could not read it quotes the message, so there the kind is all.
    fn for_log(&self) -> String {
        let kind = if self.retry_after.is_some() {
            "rate limit"
        } else if self.missing_method {
            "unknown method"
        } else if self.is_topic_gone() {
            "topic gone"
        } else if self.description.contains("can't parse") {
            return "[unreadable format]".to_string();
        } else {
            "refused"
        };
        format!("[{kind}] {}", ragon_log::log_reason(&self.description))
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.description)
    }
}

#[derive(Clone)]
pub struct TelegramApi {
    base: String,
    /// Where files are downloaded from: `<root>/file/bot<token>/<file_path>`.
    files: String,
    http: reqwest::Client,
}

/// The largest file the Bot API lets a bot download.
pub const DOWNLOAD_LIMIT: u64 = 20 * 1024 * 1024;

/// The most of one Bot API reply that is read: far above 100 updates of the longest messages.
pub const REPLY_LIMIT: u64 = 16 * 1024 * 1024;

/// The most updates the Bot API hands out at once.
const UPDATES_MAX: usize = 100;

/// The body of `response`, or `None` when it is longer than `limit`, by the length it declares or
/// by what has arrived: nothing past the limit is kept.
pub(crate) async fn read_up_to(mut response: reqwest::Response, limit: u64) -> Result<Option<Vec<u8>>, reqwest::Error> {
    if response.content_length().is_some_and(|length| length > limit) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if (bytes.len() + chunk.len()) as u64 > limit {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

/// The body of `response` as JSON, read up to `limit`: `None` when it is longer. An empty, broken or
/// cut body is null.
pub(crate) async fn json_up_to(response: reqwest::Response, limit: u64) -> Option<Value> {
    match read_up_to(response, limit).await {
        Ok(Some(bytes)) => Some(serde_json::from_slice(&bytes).unwrap_or(Value::Null)),
        Ok(None) => None,
        Err(_) => Some(Value::Null),
    }
}

/// A Bot API reply as JSON, read up to [`REPLY_LIMIT`].
async fn read_reply(response: reqwest::Response) -> Result<Value, ApiError> {
    let failed = |description: String| ApiError { description, retry_after: None, missing_method: false };
    let bytes = read_up_to(response, REPLY_LIMIT)
        .await
        .map_err(|err| failed(err.without_url().to_string()))?
        .ok_or_else(|| failed("Telegram's reply is larger than the bridge reads".to_string()))?;
    serde_json::from_slice(&bytes).map_err(|err| failed(format!("Telegram's reply is not JSON: {err}")))
}

impl TelegramApi {
    /// `root` is `https://api.telegram.org`, or a test's stand-in.
    pub fn new(root: &str, token: &str) -> TelegramApi {
        let root = root.trim_end_matches('/');
        TelegramApi { base: format!("{root}/bot{token}"), files: format!("{root}/file/bot{token}"), http: reqwest::Client::new() }
    }

    /// Sends a file into a chat (`sendDocument`, multipart; MOONSHOT §3.7).
    pub async fn send_document(&self, chat_id: i64, topic: Option<i64>, name: &str, bytes: &[u8]) -> Result<Value, ApiError> {
        let failed = |description: String| ApiError { description, retry_after: None, missing_method: false };
        let boundary = format!("ragon{:016x}", rand_boundary());
        let safe: String = name.chars().map(|c| if c == '"' || c.is_control() { '_' } else { c }).collect();
        let mut body = Vec::with_capacity(bytes.len() + 512);
        let mut field = |key: &str, value: &str| body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n").as_bytes());
        field("chat_id", &chat_id.to_string());
        if let Some(topic) = topic {
            field("message_thread_id", &topic.to_string());
        }
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"document\"; filename=\"{safe}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let response = self
            .http
            .post(format!("{}/sendDocument", self.base))
            .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
            .body(body)
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(|err| failed(err.without_url().to_string()))?;
        let value = read_reply(response).await?;
        if value.get("ok") == Some(&Value::Bool(true)) {
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
        Err(failed(value.get("description").and_then(Value::as_str).unwrap_or("Telegram refused the file").to_string()))
    }

    /// Downloads a file the user sent: `getFile` for its path, then the file itself.
    pub async fn download(&self, file_id: &str) -> Result<Vec<u8>, ApiError> {
        let failed = |description: String| ApiError { description, retry_after: None, missing_method: false };
        let file = self.call("getFile", json!({ "file_id": file_id })).await?;
        let path = file.get("file_path").and_then(Value::as_str).ok_or_else(|| failed("Telegram named no file path".to_string()))?;
        let response = self
            .http
            .get(format!("{}/{path}", self.files))
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|err| failed(err.without_url().to_string()))?;
        if !response.status().is_success() {
            return Err(failed(format!("Telegram refused the download (HTTP {})", response.status().as_u16())));
        }
        read_up_to(response, DOWNLOAD_LIMIT)
            .await
            .map_err(|err| failed(err.without_url().to_string()))?
            .ok_or_else(|| failed("the file is larger than a bot may download".to_string()))
    }

    /// Calls a method. A `retry_after` answer is waited out and retried, up to three times.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, ApiError> {
        let withheld = || ApiError { description: "withheld".to_string(), retry_after: None, missing_method: false };
        self.call_while(method, params, || true).await.unwrap_or_else(|| Err(withheld()))
    }

    /// [`TelegramApi::call`], asking `open` right before every attempt: `None` when it said no, and
    /// nothing was sent since. The wait for a rate limit can be minutes long.
    async fn call_while(&self, method: &str, params: Value, open: impl Fn() -> bool) -> Option<Result<Value, ApiError>> {
        let timeout = Duration::from_secs(params.get("timeout").and_then(Value::as_u64).unwrap_or(0) + 30);
        for attempt in 0.. {
            if !open() {
                return None;
            }
            match self.once(method, &params, timeout).await {
                Err(ApiError { retry_after: Some(seconds), .. }) if seconds <= 120 && attempt < 3 => {
                    tokio::time::sleep(Duration::from_secs(seconds)).await;
                }
                other => return Some(other),
            }
        }
        None
    }

    async fn once(&self, method: &str, params: &Value, timeout: Duration) -> Result<Value, ApiError> {
        let failed = |err: reqwest::Error| ApiError { description: err.without_url().to_string(), retry_after: None, missing_method: false };
        let response = self.http.post(format!("{}/{method}", self.base)).json(params).timeout(timeout).send().await.map_err(failed)?;
        let status = response.status();
        let body = read_reply(response).await?;
        if method == "getUpdates" && body.get("result").and_then(Value::as_array).is_some_and(|updates| updates.len() > UPDATES_MAX) {
            return Err(ApiError { description: "Telegram handed out more updates than it may".to_string(), retry_after: None, missing_method: false });
        }
        if body.get("ok") == Some(&Value::Bool(true)) {
            return Ok(body.get("result").cloned().unwrap_or(Value::Null));
        }
        Err(ApiError {
            description: body.get("description").and_then(Value::as_str).unwrap_or("Telegram refused the request").to_string(),
            retry_after: body.pointer("/parameters/retry_after").and_then(Value::as_u64),
            missing_method: status.as_u16() == 404,
        })
    }
}

/// An approval button's data, `a:<nonce>:<choice>`: the nonce is the hub's, never a counter.
pub fn approval_callback(data: &str) -> Option<(String, usize)> {
    let mut parts = data.split(':');
    if parts.next() != Some("a") {
        return None;
    }
    let nonce = parts.next().filter(|n| !n.is_empty() && n.len() <= 32 && n.chars().all(|c| c.is_ascii_hexdigit()))?;
    let choice = parts.next()?.parse().ok()?;
    parts.next().is_none().then(|| (nonce.to_string(), choice))
}

/// A file in a message, as the Bot API describes it: its id, a name and a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    pub file_id: String,
    pub name: String,
    pub mime: String,
}

/// What a message carries besides its text: a photo (its largest size) or a document, and the
/// kinds the bridge does not take, named for the user.
pub fn attachments_of(message: &Value) -> (Vec<Attached>, Vec<String>) {
    let mut files = Vec::new();
    if let Some(sizes) = message.get("photo").and_then(Value::as_array)
        && let Some(largest) = sizes.iter().max_by_key(|size| size.get("width").and_then(Value::as_u64).unwrap_or(0) * size.get("height").and_then(Value::as_u64).unwrap_or(0))
        && let Some(id) = largest.get("file_id").and_then(Value::as_str)
    {
        files.push(Attached { file_id: id.to_string(), name: "photo.jpg".to_string(), mime: "image/jpeg".to_string() });
    }
    if let Some(document) = message.get("document")
        && let Some(id) = document.get("file_id").and_then(Value::as_str)
    {
        files.push(Attached {
            file_id: id.to_string(),
            name: document.get("file_name").and_then(Value::as_str).unwrap_or("file").to_string(),
            mime: document.get("mime_type").and_then(Value::as_str).unwrap_or("application/octet-stream").to_string(),
        });
    }
    // A voice message or an audio file is transcribed on this machine (MOONSHOT §3.4).
    for (field, name) in [("voice", "voice.ogg"), ("audio", "audio")] {
        if let Some(recording) = message.get(field)
            && let Some(id) = recording.get("file_id").and_then(Value::as_str)
        {
            files.push(Attached {
                file_id: id.to_string(),
                name: recording.get("file_name").and_then(Value::as_str).unwrap_or(name).to_string(),
                mime: recording.get("mime_type").and_then(Value::as_str).unwrap_or("audio/ogg").to_string(),
            });
        }
    }
    let dropped = [
        ("video", "a video"),
        ("video_note", "a video message"),
        ("animation", "an animation"),
        ("sticker", "a sticker"),
        ("location", "a location"),
        ("contact", "a contact"),
        ("poll", "a poll"),
    ]
    .iter()
    .filter(|(field, _)| message.get(*field).is_some_and(|v| !v.is_null()))
    .map(|(_, named)| named.to_string())
    .collect();
    (files, dropped)
}

/// A multipart boundary that is not guessable from the file.
fn rand_boundary() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0) ^ (std::process::id() as u64).rotate_left(32)
}

fn chat_key(chat_id: i64) -> String {
    format!("telegram:{chat_id}")
}

/// A chat's key, with the topic when the message is in one (MOONSHOT §3.1): each topic of a private
/// chat is its own conversation in the hub, with its own thread; a group's only says where to answer.
pub fn topic_key(chat_id: i64, topic: Option<i64>) -> String {
    match topic {
        Some(topic) => format!("telegram:{chat_id}/{topic}"),
        None => chat_key(chat_id),
    }
}

/// The chat and the topic a key names.
pub fn target(key: &str) -> Option<(i64, Option<i64>)> {
    let rest = key.strip_prefix("telegram:")?;
    match rest.split_once('/') {
        Some((chat, topic)) => Some((chat.parse().ok()?, Some(topic.parse().ok()?))),
        None => Some((rest.parse().ok()?, None)),
    }
}

/// The topic a message was sent in, if any.
fn topic_of_message(message: &Value) -> Option<i64> {
    (message.get("is_topic_message") == Some(&Value::Bool(true))).then(|| message.get("message_thread_id").and_then(Value::as_i64)).flatten()
}

/// The bot's own id and username, to read tags in a group.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BotIdentity {
    id: i64,
    username: String,
}

/// A group or a supergroup: a chat the bot answers in when groups are on (MESSENGER_GROUPS GR4).
fn is_group(chat_type: Option<&str>) -> bool {
    matches!(chat_type, Some("group" | "supergroup"))
}

/// A button pressed on an approval in a group or supergroup (GR-7): the press with the presser's
/// stable user id, whoever they are. None for a private chat, a bot, a node-pairing prompt, a
/// callback that is not an approval button, or a press without a positive user id and chat id.
fn group_press(query: &Value) -> Option<Inbound> {
    if !is_group(query.pointer("/message/chat/type").and_then(Value::as_str)) {
        return None;
    }
    let user = query.pointer("/from/id").and_then(Value::as_i64).filter(|id| *id > 0)?;
    if query.pointer("/from/is_bot") == Some(&Value::Bool(true)) {
        return None;
    }
    let chat_id = query.pointer("/message/chat/id").and_then(Value::as_i64)?;
    let (approval, choice) = approval_callback(query.get("data").and_then(Value::as_str).unwrap_or_default())?;
    if crate::hub::is_node_pair_nonce(&approval) {
        return None;
    }
    let topic = query.get("message").and_then(topic_of_message);
    Some(Inbound::GroupAnswer { chat: topic_key(chat_id, topic), sender: user.to_string(), approval, choice })
}

/// A group message's own words without the bot's name, and whether its entities address the bot: a
/// mention of its username, a mention of its id, or a command written `/command@username`.
/// Telegram counts entity offsets in UTF-16 units.
fn without_bot_mentions(message: &Value, bot: &BotIdentity) -> (String, bool) {
    let (field, entities) = if message.get("text").is_some() { ("text", "entities") } else { ("caption", "caption_entities") };
    let units: Vec<u16> = message.get(field).and_then(Value::as_str).unwrap_or_default().encode_utf16().collect();
    let handle = format!("@{}", bot.username).to_lowercase();
    let mut tagged = false;
    let mut cuts = Vec::new();
    for entity in message.get(entities).and_then(Value::as_array).into_iter().flatten() {
        let at = |key: &str| entity.get(key).and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
        let Some((start, end)) = at("offset").zip(at("length")).and_then(|(start, len)| Some((start, start.checked_add(len)?))) else { continue };
        let Some(words) = units.get(start..end).map(|part| String::from_utf16_lossy(part).to_lowercase()) else { continue };
        match entity.get("type").and_then(Value::as_str) {
            Some("mention") if words == handle => cuts.push(start..end),
            Some("bot_command") if words.ends_with(&handle) => cuts.push(end - handle.encode_utf16().count()..end),
            Some("text_mention") if entity.pointer("/user/id").and_then(Value::as_i64) == Some(bot.id) => {}
            _ => continue,
        }
        tagged = true;
    }
    let kept: Vec<u16> = units.iter().enumerate().filter(|(at, _)| !cuts.iter().any(|cut| cut.contains(at))).map(|(_, unit)| *unit).collect();
    (String::from_utf16_lossy(&kept).trim().to_string(), tagged)
}

/// What a group message is to the hub, if anything (MESSENGER_GROUPS GR-3, GR-4): a tag (a mention of
/// the bot, or a reply to a message of its own) or `/stop`. The hub decides whether the group is
/// allowed and what role the sender has; nothing here stores or answers.
///
/// The sender is the user who sent this very message. What is never read, so a stranger cannot put
/// words in a member's mouth: a forwarded message, the text of the message a reply answers, files,
/// and anything sent by a bot, by an anonymous admin or in a channel's name.
fn group_inbound(message: &Value, bot: &BotIdentity) -> Option<Inbound> {
    let present = |field: &str| message.get(field).is_some_and(|v| !v.is_null());
    let chat = topic_key(message.pointer("/chat/id").and_then(Value::as_i64)?, topic_of_message(message));
    let user = message.pointer("/from/id").and_then(Value::as_i64)?;
    if user <= 0 || user == bot.id || message.pointer("/from/is_bot") != Some(&Value::Bool(false)) {
        return None;
    }
    if ["sender_chat", "via_bot", "is_automatic_forward", "forward_origin", "forward_date"].iter().any(|field| present(field)) {
        return None;
    }
    let (mut text, mentioned) = without_bot_mentions(message, bot);
    // In a group with topics every plain message answers the topic's first, a service message; the
    // bot may have made the topic, so that is no reply to the bot.
    let replied = message.pointer("/reply_to_message/from/id").and_then(Value::as_i64) == Some(bot.id) && message.pointer("/reply_to_message/forum_topic_created").is_none();
    if crate::hub::is_group_stop(&text) {
        return Some(Inbound::GroupStop { chat, sender: user.to_string() });
    }
    // `/ask@bot question`: with privacy mode on, Telegram promises a bot in a group only the commands
    // addressed to it and the replies to it.
    if let Some(question) = text.strip_prefix("/ask").filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        text = question.trim().to_string();
    }
    if text.is_empty() || !(mentioned || replied) {
        return None;
    }
    let (files, mut left_out) = attachments_of(message);
    if !files.is_empty() {
        left_out.insert(0, "attachments".to_string());
    }
    if !left_out.is_empty() {
        text.push_str(&format!("\n\n[left out, not read: {}]", left_out.join(", ")));
    }
    Some(Inbound::Group { chat, sender: user.to_string(), tagged: true, text })
}

/// The commands Telegram offers on `/`; `/app` only when a Mini App address is set.
pub fn commands(mini_app: bool) -> Value {
    let mut list = vec![
        json!({ "command": "new", "description": "Start a new thread" }),
        json!({ "command": "stop", "description": "Stop the running answer" }),
        json!({ "command": "threads", "description": "Your recent threads" }),
        json!({ "command": "use", "description": "Continue a thread: /use <n>" }),
        json!({ "command": "status", "description": "What Ragon is doing" }),
        json!({ "command": "night", "description": "Night Shift: /night add <task>, /night status" }),
        json!({ "command": "auto", "description": "Automations: /auto list|show|pause|resume|run <id>" }),
    ];
    if mini_app {
        list.push(json!({ "command": "app", "description": "Open Ragon's app, over your own network" }));
    }
    list.push(json!({ "command": "help", "description": "What this bot does" }));
    json!({ "commands": list })
}

/// The menu button of a paired user's chat (MOONSHOT §15): Ragon's own page, which the phone
/// loads straight from the user's HTTPS front (never through Telegram), or Telegram's default.
pub fn menu_button(chat_id: i64, mini_app_url: Option<&str>) -> Value {
    let button = match mini_app_url {
        Some(url) => json!({ "type": "web_app", "text": "Ragon", "web_app": { "url": url } }),
        None => json!({ "type": "default" }),
    };
    json!({ "chat_id": chat_id, "menu_button": button })
}

/// The answer to `/app`: a button that opens the Mini App, or how to set one up.
pub fn app_reply(chat_id: i64, mini_app_url: Option<&str>) -> Value {
    match mini_app_url {
        Some(url) => json!({
            "chat_id": chat_id,
            "text": "Opens Ragon's own app, loaded from your machine over your own network: what you type in it never passes through Telegram.",
            "reply_markup": { "inline_keyboard": [[{ "text": "Open Ragon", "web_app": { "url": url } }]] },
        }),
        None => json!({
            "chat_id": chat_id,
            "text": "No app is set up. On the machine, serve `ragon web` over HTTPS on your own network (for example `tailscale serve`) and set `telegram_mini_app_url` in the [chat] table of ~/.config/dreamference/config.toml.",
        }),
    }
}

/// Runtime status of the Telegram adapter for the supervisor's `/status` endpoint (I2, Q32).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeState {
    /// Bot token is present; `getMe` has not answered yet.
    Connecting,
    /// Answering as `@<username>` (empty if Telegram omitted `username`).
    Answering(String),
    /// Outbound polling paused while the node or user is air-gapped (W12 / Q40).
    PausedAirgapped,
    /// Telegram rejected the bot token (`401 Unauthorized`).
    Unauthorized,
    /// Transient Bot API / network failure; backing off and retrying.
    Retrying,
}

/// Handle to a supervised Telegram adapter instance (`Poller` + `Renderer`).
pub struct SupervisedTelegram {
    stop: watch::Sender<bool>,
    status: watch::Receiver<RuntimeState>,
}

impl SupervisedTelegram {
    /// Signals the poller (including any in-flight `getUpdates` call) to stop at once.
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }

    /// Current runtime state of the adapter.
    pub fn state(&self) -> RuntimeState {
        self.status.borrow().clone()
    }
}

impl Drop for SupervisedTelegram {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

async fn wait_for_stop(stop: &mut Option<watch::Receiver<bool>>) {
    match stop {
        Some(rx) => {
            if *rx.borrow() {
                return;
            }
            let _ = rx.changed().await;
        }
        None => std::future::pending::<()>().await,
    }
}

async fn wait_for_airgap(airgapped: &Arc<dyn Fn() -> bool + Send + Sync>) {
    loop {
        if (airgapped)() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// How long an album waits for its next part. Telegram sends the parts together, one update each.
const ALBUM_QUIET: Duration = Duration::from_secs(1);

/// The parts of an album read so far; one question when no further part comes.
struct Album {
    chat_id: i64,
    /// The topic the parts were sent in, as the messages say it.
    topic: Option<i64>,
    /// Telegram's `media_group_id`.
    group: String,
    /// The hub's key, resolved once for the album: a second look could open a second topic.
    key: String,
    text: String,
    attachments: Vec<Media>,
    dropped: Vec<String>,
    last_part: Instant,
}

/// Reads updates and hands paired users' messages to the hub.
pub struct Poller {
    pub api: TelegramApi,
    pub dir: PathBuf,
    pub hub: mpsc::UnboundedSender<Inbound>,
    /// Whether the bot has topics in private chats (`getMe`'s `has_topics_enabled`) and the user's
    /// `[chat] telegram_topics` does not turn them off: then `/new` makes a topic (MOONSHOT §3.1).
    pub topics: bool,
    /// The Mini App's address (`[chat] telegram_mini_app_url`), when set.
    pub mini_app_url: Option<String>,
    wrong_codes: u32,
    /// Whether the node has accounts: then a chat pairs to a signed-in user through `ragon pair`;
    /// without, through `ragon chat telegram pair`'s local code as in 0.9.7.
    accounts: bool,
    unpaired_replied: HashMap<i64, Instant>,
    /// Whether the bot stays in groups ([`Options::groups`]).
    groups: bool,
    /// Asked with `getMe` at the first group message; until it answers nothing in a group is a tag.
    bot: Option<BotIdentity>,
    supervised: bool,
    node_roots: Vec<PathBuf>,
    home: Option<PathBuf>,
    secret_roots: Vec<PathBuf>,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Whether the bot is still to be set up ([`set_up`]) before the first poll.
    sets_up: bool,
    /// Where the renderer reads whether the bot has topics; none when the user's settings turn them off.
    shown_topics: Option<Arc<AtomicBool>>,
    stop: Option<watch::Receiver<bool>>,
    status: Option<watch::Sender<RuntimeState>>,
    albums: Vec<Album>,
}

/// A new topic's name until the thread's first message names it.
pub const NEW_TOPIC_NAME: &str = "New thread";

impl Poller {
    pub fn new(api: TelegramApi, dir: PathBuf, hub: mpsc::UnboundedSender<Inbound>) -> Poller {
        Poller {
            api,
            dir,
            hub,
            topics: false,
            mini_app_url: None,
            wrong_codes: 0,
            accounts: true,
            unpaired_replied: HashMap::new(),
            groups: false,
            bot: None,
            supervised: false,
            node_roots: Vec::new(),
            home: None,
            secret_roots: Vec::new(),
            airgapped: Arc::new(|| false),
            sets_up: false,
            shown_topics: None,
            stop: None,
            status: None,
            albums: Vec::new(),
        }
    }

    /// Marks this poller as running under the sidecar supervisor: bot tokens load exclusively from
    /// the secret store, pairing metadata saves without a JSON token, and account pairing resolves
    /// the machine service key from `node_roots`.
    #[must_use]
    pub fn with_supervised(mut self, node_roots: Vec<PathBuf>, home: PathBuf) -> Poller {
        self.supervised = true;
        self.node_roots = node_roots;
        self.home = Some(home);
        self
    }

    /// Sets whether the node has accounts (default: yes).
    #[must_use]
    pub fn with_accounts(mut self, accounts: bool) -> Poller {
        self.accounts = accounts;
        self
    }

    /// Sets whether the bot stays in groups and answers those the owner allowed (default: no).
    #[must_use]
    pub fn with_groups(mut self, groups: bool) -> Poller {
        self.groups = groups;
        self
    }

    /// Additional secret-store roots checked to verify the bot token is still configured.
    #[must_use]
    pub fn with_secret_roots(mut self, roots: Vec<PathBuf>) -> Poller {
        self.secret_roots = roots;
        self
    }

    /// Air-gap predicate: while `true`, outbound Bot API polling pauses completely (W12).
    #[must_use]
    pub fn with_airgapped(mut self, airgapped: Arc<dyn Fn() -> bool + Send + Sync>) -> Poller {
        self.airgapped = airgapped;
        self
    }

    /// Cancellation receiver that aborts an in-flight `getUpdates` long-poll immediately.
    #[must_use]
    pub fn with_stop(mut self, stop: watch::Receiver<bool>) -> Poller {
        self.stop = Some(stop);
        self
    }

    /// Status channel updated as the poller connects, pauses for air-gap, or backs off.
    #[must_use]
    pub fn with_status(mut self, status: watch::Sender<RuntimeState>) -> Poller {
        self.status = Some(status);
        self
    }

    fn load_config(&self) -> Option<TelegramConfig> {
        if self.supervised {
            TelegramConfig::load_supervised(&self.dir, &self.secret_roots)
        } else {
            TelegramConfig::load_from_roots(&self.dir, &self.secret_roots)
        }
    }

    fn set_status(&self, next: RuntimeState) {
        if let Some(tx) = &self.status
            && *tx.borrow() != next
        {
            let _ = tx.send(next);
        }
    }

    /// Opens a fresh topic in `chat_id` and remembers it as the chat's last used topic.
    async fn open_topic(&self, chat_id: i64) -> Option<i64> {
        let topic = self.api.call("createForumTopic", json!({ "chat_id": chat_id, "name": NEW_TOPIC_NAME })).await.ok()?;
        let thread = topic.get("message_thread_id").and_then(Value::as_i64)?;
        store::set_last_topic(&self.dir, chat_id, Some(thread));
        Some(thread)
    }

    /// `/new` in a chat with topics: a topic, named when its first message arrives, and one line in
    /// it. False when Telegram refused, so the hub's `/new` happens instead.
    async fn new_topic(&self, chat_id: i64) -> bool {
        let Some(thread) = self.open_topic(chat_id).await else { return false };
        let line = json!({ "chat_id": chat_id, "message_thread_id": thread, "text": "A new thread: ask here." });
        let _ = self.api.call("sendMessage", line).await;
        true
    }

    /// Which topic a message in `chat_id` belongs to: the message's own topic when sent inside
    /// one, or, when `self.topics` is on, the topic most recently used in that chat when sent in
    /// the main chat. Opens a fresh topic when the chat has no last topic yet or Telegram says the
    /// last topic was deleted or closed.
    async fn resolve_topic(&self, chat_id: i64, message_topic: Option<i64>) -> Option<i64> {
        if let Some(topic) = message_topic {
            if !store::is_repo_topic(&self.dir, chat_id, topic) {
                store::set_last_topic(&self.dir, chat_id, Some(topic));
            }
            return Some(topic);
        }
        if !self.topics {
            return None;
        }
        if let Some(last) = store::last_topic(&self.dir, chat_id) {
            let probe = json!({ "chat_id": chat_id, "message_thread_id": last, "action": "typing" });
            match self.api.call("sendChatAction", probe).await {
                Err(err) if err.is_topic_gone() => return self.open_topic(chat_id).await,
                _ => {
                    store::set_last_topic(&self.dir, chat_id, Some(last));
                    return Some(last);
                }
            }
        }
        self.open_topic(chat_id).await
    }

    async fn reply(&self, chat_id: i64, text: &str) {
        let _ = self.api.call("sendMessage", json!({ "chat_id": chat_id, "text": text })).await;
    }

    /// Polls until Telegram is turned off (`telegram.json` / secret-store token gone) or stopped.
    pub async fn run(self) {
        self.run_with_username(None).await;
    }

    async fn run_with_username(mut self, mut known_username: Option<String>) {
        let mut offset: i64 = 0;
        let mut backoff = Duration::from_secs(1);
        loop {
            if self.stop.as_ref().is_some_and(|rx| *rx.borrow()) {
                self.send_albums(|_| true);
                return;
            }
            if self.load_config().is_none() {
                // Turned off: the parts held are already confirmed to Telegram.
                self.send_albums(|_| true);
                return;
            }
            if (self.airgapped)() {
                // The hub says that the network is off; nothing is held back for later.
                self.send_albums(|_| true);
                self.set_status(RuntimeState::PausedAirgapped);
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis(500)) => {}
                    () = wait_for_stop(&mut self.stop) => return,
                }
                continue;
            }
            if known_username.is_none() && (self.sets_up || self.status.is_some()) {
                let me = tokio::select! {
                    res = set_up(&self.api, &self.dir, self.accounts, self.mini_app_url.as_deref(), &self.airgapped) => res,
                    () = wait_for_stop(&mut self.stop) => {
                        self.send_albums(|_| true);
                        return;
                    }
                };
                // The air gap came on: set up again when it is off.
                let Some(me) = me else { continue };
                match me {
                    Ok(me) => {
                        eprintln!("ragon chat: Telegram: answering as @{}", me.username);
                        if let Some(shown) = &self.shown_topics {
                            self.topics = me.topics;
                            shown.store(me.topics, Ordering::Relaxed);
                        }
                        self.set_status(RuntimeState::Answering(me.username.clone()));
                        known_username = Some(me.username);
                    }
                    Err(err) if err.description.contains("Unauthorized") => {
                        self.set_status(RuntimeState::Unauthorized);
                    }
                    Err(_) => {
                        self.set_status(RuntimeState::Retrying);
                    }
                }
            } else if let Some(uname) = &known_username {
                self.set_status(RuntimeState::Answering(uname.clone()));
            }
            let params = json!({
                "offset": offset,
                // A short poll while an album is held, so that it goes on after `ALBUM_QUIET`.
                "timeout": if self.albums.is_empty() { POLL_TIMEOUT_S } else { ALBUM_QUIET.as_secs() },
                "allowed_updates": ["message", "callback_query", "stopped_message_generation"],
            });
            let outcome = tokio::select! {
                res = self.api.call("getUpdates", params) => res,
                () = wait_for_airgap(&self.airgapped) => {
                    self.set_status(RuntimeState::PausedAirgapped);
                    continue;
                }
                () = wait_for_stop(&mut self.stop) => {
                    // Its updates are already confirmed to Telegram.
                    self.send_albums(|_| true);
                    return;
                }
            };
            match outcome {
                Ok(updates) => {
                    backoff = Duration::from_secs(1);
                    if let Some(uname) = &known_username {
                        self.set_status(RuntimeState::Answering(uname.clone()));
                    }
                    for update in updates.as_array().cloned().unwrap_or_default() {
                        if let Some(id) = update.get("update_id").and_then(Value::as_i64) {
                            offset = offset.max(id + 1);
                        }
                        self.handle(&update).await;
                    }
                    self.send_albums(|album| album.last_part.elapsed() >= ALBUM_QUIET);
                }
                Err(err) => {
                    // A failed poll, however long it took, says nothing of an album's end: what is held
                    // waits for a poll that answers.
                    if err.description.contains("Unauthorized") {
                        self.set_status(RuntimeState::Unauthorized);
                    } else {
                        self.set_status(RuntimeState::Retrying);
                    }
                    eprintln!("ragon chat: Telegram: {}; retrying in {}s", err.for_log(), backoff.as_secs());
                    tokio::select! {
                        () = tokio::time::sleep(backoff) => {}
                        () = wait_for_stop(&mut self.stop) => {
                            self.send_albums(|_| true);
                            return;
                        }
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(300));
                }
            }
        }
    }

    /// Hands the albums that are `due` to the hub.
    fn send_albums(&mut self, due: impl Fn(&Album) -> bool) {
        let mut i = 0;
        while i < self.albums.len() {
            if !due(&self.albums[i]) {
                i += 1;
                continue;
            }
            let Album { key, text, attachments, dropped, .. } = self.albums.remove(i);
            let _ = self.hub.send(Inbound::Media { chat: key, text, attachments, dropped });
        }
    }

    /// One update. A part of an album is held for [`Poller::run`] to hand on.
    pub async fn handle(&mut self, update: &Value) {
        // Whatever else arrives from a chat (a `/stop`, a next question) goes after its album. A part
        // of another album does not cut one, nor does a message of another topic.
        if update.pointer("/message/media_group_id").is_none()
            && let Some(other) = update.get("message").or_else(|| update.pointer("/callback_query/message"))
            && let Some(from) = other.pointer("/chat/id").and_then(Value::as_i64)
        {
            let topic = topic_of_message(other);
            // The main chat may be any topic's: the hub's key sends it to the one last used.
            self.send_albums(|album| from == album.chat_id && (topic.is_none() || album.topic.is_none() || topic == album.topic));
        }
        let paired = paired_users(&self.dir, self.accounts);
        if let Some(message) = update.get("message") {
            let Some(chat_id) = message.pointer("/chat/id").and_then(Value::as_i64) else { return };
            let chat_type = message.pointer("/chat/type").and_then(Value::as_str);
            if self.groups && is_group(chat_type) {
                self.group_message(message).await;
                return;
            }
            if chat_type != Some("private") {
                let _ = self.api.call("leaveChat", json!({ "chat_id": chat_id })).await;
                return;
            }
            let Some(user) = message.pointer("/from/id").and_then(Value::as_i64) else { return };
            let text = message.get("text").and_then(Value::as_str).unwrap_or_default().trim().to_string();
            let message_topic = topic_of_message(message);
            if message.get("forum_topic_closed").is_some()
                && message_topic.is_some()
                && store::last_topic(&self.dir, chat_id) == message_topic
            {
                store::set_last_topic(&self.dir, chat_id, None);
            }
            if message.get("forum_topic_reopened").is_some()
                && let Some(topic) = message_topic
            {
                store::set_last_topic(&self.dir, chat_id, Some(topic));
            }
            // A topic's service messages (created, renamed, closed) are not questions.
            if ["forum_topic_created", "forum_topic_edited", "forum_topic_closed", "forum_topic_reopened"].iter().any(|field| message.get(*field).is_some()) {
                return;
            }
            if let Some(code) = text.strip_prefix("/pair") {
                self.pair(chat_id, user, code.trim(), &paired).await;
                return;
            }
            if !paired.contains(&user) && !self.accounts {
                let due = self.unpaired_replied.get(&user).is_none_or(|at| at.elapsed() >= LEGACY_UNPAIRED_REPLY_EVERY);
                if due {
                    self.unpaired_replied.insert(user, Instant::now());
                    self.reply(chat_id, LEGACY_UNPAIRED_REPLY).await;
                }
                return;
            }
            if !paired.contains(&user) {
                if crate::bindings::looks_like_code(&text) {
                    self.pair(chat_id, user, &text, &paired).await;
                } else if crate::bindings::hint_due(&self.dir, &format!("telegram:{chat_id}"), store::now_secs()) {
                    self.reply(chat_id, &crate::bindings::instruction_in(&self.dir, "telegram")).await;
                }
                return;
            }
            let (files, dropped) = attachments_of(message);
            if files.is_empty() && dropped.is_empty() {
                if text.is_empty() {
                    self.reply(chat_id, "I read text, images and files here.").await;
                    return;
                }
                let command = text.split_whitespace().next().unwrap_or_default().split('@').next().unwrap_or_default().to_ascii_lowercase();
                if self.topics && command == "/new" && self.new_topic(chat_id).await {
                    return;
                }
                if command == "/app" {
                    let _ = self.api.call("sendMessage", app_reply(chat_id, self.mini_app_url.as_deref())).await;
                    return;
                }
                let key = topic_key(chat_id, self.resolve_topic(chat_id, message_topic).await);
                let _ = self.hub.send(Inbound::Text { chat: key, text });
                return;
            }
            let group = message.get("media_group_id").and_then(Value::as_str);
            let held = self.albums.iter().position(|album| album.chat_id == chat_id && album.topic == message_topic && group == Some(album.group.as_str()));
            let key = match held {
                Some(i) => self.albums[i].key.clone(),
                None => topic_key(chat_id, self.resolve_topic(chat_id, message_topic).await),
            };
            let caption = message.get("caption").and_then(Value::as_str).unwrap_or_default().trim().to_string();
            let mut attachments = Vec::new();
            for file in files {
                match self.api.download(&file.file_id).await {
                    Ok(bytes) => attachments.push(Media { name: file.name, mime: file.mime, bytes }),
                    Err(err) => self.reply(chat_id, &format!("I couldn't download {} from Telegram ({err}); send it again.", file.name)).await,
                }
            }
            let text = if text.is_empty() { caption } else { text };
            let Some(group) = group else {
                let _ = self.hub.send(Inbound::Media { chat: key, text, attachments, dropped });
                return;
            };
            let last_part = Instant::now();
            let Some(i) = held else {
                self.albums.push(Album { chat_id, topic: message_topic, group: group.to_string(), key, text, attachments, dropped, last_part });
                return;
            };
            let album = &mut self.albums[i];
            if album.text.is_empty() {
                album.text = text;
            }
            album.attachments.extend(attachments);
            album.dropped.extend(dropped);
            album.last_part = last_part;
        } else if let Some(query) = update.get("callback_query") {
            if is_group(query.pointer("/message/chat/type").and_then(Value::as_str)) {
                if !self.groups {
                    return;
                }
                if let Some(id) = query.get("id").and_then(Value::as_str) {
                    let _ = self.api.call("answerCallbackQuery", json!({ "callback_query_id": id })).await;
                }
                // A button in a group goes to the hub whoever pressed it: the hub reads the sender's
                // role when it counts the press (GR-7), and ignores a group that is not allowed.
                if let Some(press) = group_press(query) {
                    let _ = self.hub.send(press);
                }
                return;
            }
            let Some(user) = query.pointer("/from/id").and_then(Value::as_i64) else { return };
            if let Some(id) = query.get("id").and_then(Value::as_str) {
                let _ = self.api.call("answerCallbackQuery", json!({ "callback_query_id": id })).await;
            }
            if !paired.contains(&user) {
                return;
            }
            let Some(chat_id) = query.pointer("/message/chat/id").and_then(Value::as_i64) else { return };
            let data = query.get("data").and_then(Value::as_str).unwrap_or_default();
            let Some((approval, choice)) = approval_callback(data) else { return };
            let key = if crate::hub::is_node_pair_nonce(&approval) {
                if chat_id != user || query.pointer("/message/chat/type").and_then(Value::as_str) != Some("private") {
                    return;
                }
                // Pairing notifications go to the private chat, independently of its topics.
                format!("telegram:{chat_id}")
            } else {
                topic_key(chat_id, query.get("message").and_then(topic_of_message))
            };
            let _ = self.hub.send(Inbound::answer_from(key, user.to_string(), approval, choice));
        } else if let Some(stopped) = update.get("stopped_message_generation") {
            let Some(chat_id) = stopped.pointer("/chat/id").and_then(Value::as_i64) else { return };
            // A private chat's id is its user's id.
            if paired.contains(&chat_id) {
                let topic = stopped.get("message_thread_id").and_then(Value::as_i64);
                let chat = topic_key(chat_id, topic);
                self.send_albums(|album| album.key == chat);
                let _ = self.hub.send(Inbound::Stop { chat });
            }
        }
    }

    async fn group_message(&mut self, message: &Value) {
        if self.bot.is_none() {
            self.bot = self.api.call("getMe", json!({})).await.ok().and_then(|me| {
                Some(BotIdentity { id: me.get("id").and_then(Value::as_i64)?, username: me.get("username").and_then(Value::as_str)?.to_string() })
            });
        }
        let Some(inbound) = self.bot.as_ref().and_then(|bot| group_inbound(message, bot)) else { return };
        let _ = self.hub.send(inbound);
    }

    async fn pair(&mut self, chat_id: i64, user: i64, code: &str, paired: &[i64]) {
        if paired.contains(&user) {
            let home = self.home.clone().unwrap_or_else(|| crate::bindings::home_of(&self.dir));
            if !(self.accounts && crate::bindings::forget_revoked(&self.dir, &home, "telegram", &user.to_string()).await) {
                self.reply(chat_id, "This Telegram account is already paired.").await;
                return;
            }
        }
        if !self.accounts {
            self.pair_locally(chat_id, user, code).await;
            return;
        }
        let wrong = || crate::bindings::instruction_in(&self.dir, "telegram");
        if self.wrong_codes >= PAIRING_ATTEMPTS {
            self.reply(chat_id, &wrong()).await;
            return;
        }
        let home = self.home.clone().unwrap_or_else(|| crate::bindings::home_of(&self.dir));
        let pair_result = if self.supervised {
            crate::bindings::pair_supervised(
                &self.dir,
                &self.node_roots,
                &home,
                "telegram",
                code,
                &user.to_string(),
                &format!("telegram:{chat_id}"),
            )
            .await
        } else {
            crate::bindings::pair(
                &self.dir,
                &home,
                "telegram",
                code,
                &user.to_string(),
                &format!("telegram:{chat_id}"),
            )
            .await
        };
        match pair_result {
            Ok((_, line)) => {
                self.wrong_codes = 0;
                self.reply(chat_id, &format!("{line}. Send a message to start.\n\n{HELP}")).await;
                if self.mini_app_url.is_some() {
                    let _ = self.api.call("setChatMenuButton", menu_button(chat_id, self.mini_app_url.as_deref())).await;
                }
            }
            Err(crate::bindings::Refused::Invalid) => {
                self.wrong_codes += 1;
                self.reply(chat_id, &wrong()).await;
            }
            Err(crate::bindings::Refused::Unreachable) => {
                self.reply(chat_id, crate::bindings::CODE_NOT_CHECKED).await;
            }
        }
    }

    /// 0.9.7's pairing, on a node without accounts: a code from `ragon chat telegram pair` adds the
    /// user to telegram.json's `users`; too many wrong codes withdraw every pending one.
    async fn pair_locally(&mut self, chat_id: i64, user: i64, code: &str) {
        let Some(mut config) = self.load_config() else {
            self.reply(chat_id, "Pairing failed: Telegram is off on this node.").await;
            return;
        };
        if store::take_pairing_code(&self.dir, code) {
            self.wrong_codes = 0;
            if !config.users.contains(&user) {
                config.users.push(user);
            }
            let saved = if self.supervised || !TelegramConfig::has_json_token(&self.dir) {
                config.save_metadata(&self.dir)
            } else {
                config.save_keeping_json_token(&self.dir)
            };
            if saved.is_err() {
                self.reply(chat_id, "Pairing failed: the bridge could not save it.").await;
                return;
            }
            self.reply(chat_id, &format!("Paired. Send a message to start.\n\n{HELP}")).await;
            if self.mini_app_url.is_some() {
                let _ = self.api.call("setChatMenuButton", menu_button(chat_id, self.mini_app_url.as_deref())).await;
            }
        } else {
            self.wrong_codes += 1;
            if self.wrong_codes >= PAIRING_ATTEMPTS {
                store::withdraw_pairing_codes(&self.dir);
                self.wrong_codes = 0;
            }
            self.reply(chat_id, "That code is not valid. Run `ragon chat telegram pair` on the machine for a new one.").await;
        }
    }
}

/// What the renderer remembers per chat and per approval.
#[derive(Default)]
struct RenderState {
    /// The draft id of each conversation (chat and topic) with a turn running.
    drafts: HashMap<String, i64>,
    next_draft: i64,
    drafts_unsupported: bool,
    /// Rich messages refused for good (an older Bot API): plain HTML from then on.
    rich_unsupported: bool,
    last_typing: HashMap<String, Instant>,
    /// The last draft sent to each chat, and for which conversation: every topic shares the
    /// chat's one message a second (one conversation is already paced by the hub).
    last_draft: HashMap<i64, (Instant, String)>,
    /// Approvals on screen, by nonce: (chat, topic, message id, text).
    approvals: HashMap<String, (i64, Option<i64>, i64, String)>,
    /// In-memory repository topics when `dir` is not set: `(chat_id, repo) -> topic_id`.
    repo_topics: HashMap<(i64, String), i64>,
    /// The conversations told that the air gap holds something back, until it is seen off.
    gap_told: HashSet<String>,
}

/// How the renderer draws (`[chat] telegram_rich`; MOONSHOT §3.2).
#[derive(Clone, Copy, Debug, Default)]
pub struct Style {
    /// Drafts and answers as rich messages built from blocks; HTML when refused.
    pub rich: bool,
}

/// Renders the hub's output into Telegram.
pub struct Renderer {
    pub api: TelegramApi,
    pub style: Style,
    pub dir: Option<PathBuf>,
    /// Whether the bot has topics; the poller sets it when the bot is set up only after the start.
    topics: Arc<AtomicBool>,
    pub mini_app_url: Option<String>,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
    unshown: crate::hub::Unshown,
    state: Arc<Mutex<RenderState>>,
}

fn tail(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit { text.to_string() } else { text.chars().skip(count - limit).collect() }
}

/// Adds the topic to a request's parameters.
fn in_topic(mut params: Value, topic: Option<i64>) -> Value {
    if let Some(topic) = topic {
        params["message_thread_id"] = json!(topic);
    }
    params
}

/// An approval's keyboard: an "Approve…" first option green, a last "Decline" red (Bot API 9.4
/// `style`); a question's own options keep the app's style.
fn approval_keyboard(id: &str, options: &[String]) -> Value {
    let last = options.len().saturating_sub(1);
    let rows: Vec<Value> = options
        .iter()
        .enumerate()
        .map(|(n, label)| {
            let mut button = json!({ "text": label, "callback_data": format!("a:{id}:{n}") });
            if n == 0 && (options.len() > 1 || crate::hub::is_node_pair_nonce(id)) && label.starts_with("Approve") {
                button["style"] = json!("success");
            } else if n == last && label == "Decline" {
                button["style"] = json!("danger");
            }
            json!([button])
        })
        .collect();
    json!({ "inline_keyboard": rows })
}

/// The keyboard of a closed approval: its outcome as a button that does nothing (10.3 `disabled`).
fn closed_keyboard(outcome: &str) -> Value {
    json!({ "inline_keyboard": [[{ "text": outcome.trim_end_matches('.'), "disabled": {} }]] })
}

impl Renderer {
    pub fn new(api: TelegramApi) -> Renderer {
        Renderer::styled(api, Style::default())
    }

    pub fn styled(api: TelegramApi, style: Style) -> Renderer {
        Renderer {
            api,
            style,
            dir: None,
            topics: Arc::default(),
            mini_app_url: None,
            airgapped: Arc::new(|| false),
            unshown: crate::hub::Unshown::default(),
            state: Arc::default(),
        }
    }

    /// The hub that hears of an approval the chat was not shown.
    pub fn with_hub(mut self, hub: &mpsc::UnboundedSender<Inbound>) -> Renderer {
        self.unshown = crate::hub::Unshown::to(hub);
        self
    }

    pub fn with_dir(mut self, dir: PathBuf) -> Renderer {
        self.dir = Some(dir);
        self
    }

    /// Reads the user's air gap level: with it on, no part of a conversation is sent.
    pub fn with_airgapped(mut self, airgapped: Arc<dyn Fn() -> bool + Send + Sync>) -> Renderer {
        self.airgapped = airgapped;
        self
    }

    pub fn with_topics(self, topics: bool) -> Renderer {
        self.with_shared_topics(Arc::new(AtomicBool::new(topics)))
    }

    fn with_shared_topics(mut self, topics: Arc<AtomicBool>) -> Renderer {
        self.topics = topics;
        self
    }

    fn has_topics(&self) -> bool {
        self.topics.load(Ordering::Relaxed)
    }

    pub fn with_mini_app_url(mut self, mini_app_url: Option<String>) -> Renderer {
        self.mini_app_url = mini_app_url;
        self
    }

    /// Calls a method that carries a conversation: `None` when the air gap is on, read before every
    /// attempt, so also after a rate limit was waited out.
    async fn conversation(&self, method: &str, params: Value) -> Option<Result<Value, ApiError>> {
        self.api.call_while(method, params, || !(self.airgapped)()).await
    }

    fn open_repo_keyboard(&self, repo: &RepoName, app_thread: Option<&AppThreadId>, approval: bool) -> Option<Value> {
        let front = self.mini_app_url.as_deref()?;
        let url = match app_thread {
            Some(tid) => ragon_web_server::telegram_app::open_thread_url(front, tid.as_str(), approval),
            None => ragon_web_server::telegram_app::open_repo_url(front, repo.as_str()),
        }?;
        Some(json!({
            "inline_keyboard": [[{ "text": "Open", "web_app": { "url": url } }]]
        }))
    }

    async fn existing_repo_topic(&self, chat_id: i64, repo: &RepoName) -> Option<i64> {
        if let Some(dir) = &self.dir
            && let Some(id) = store::repo_topic(dir, chat_id, repo.as_str())
        {
            return Some(id);
        }
        self.state.lock().await.repo_topics.get(&(chat_id, repo.as_str().to_string())).copied()
    }

    async fn create_repo_topic(&self, chat_id: i64, repo: &RepoName) -> Option<i64> {
        let topic = self
            .conversation("createForumTopic", json!({ "chat_id": chat_id, "name": repo.as_str() }))
            .await?
            .ok()?;
        let thread = topic.get("message_thread_id").and_then(Value::as_i64)?;
        if let Some(dir) = &self.dir {
            store::set_repo_topic(dir, chat_id, repo.as_str(), thread);
        }
        self.state.lock().await.repo_topics.insert((chat_id, repo.as_str().to_string()), thread);
        Some(thread)
    }

    async fn resolve_repo_topic(&self, chat_id: i64, repo: &RepoName) -> Option<i64> {
        if !self.has_topics() {
            return None;
        }
        if let Some(existing) = self.existing_repo_topic(chat_id, repo).await {
            return Some(existing);
        }
        self.create_repo_topic(chat_id, repo).await
    }

    pub async fn run(self, mut outbound: mpsc::UnboundedReceiver<Outbound>) {
        while let Some(out) = outbound.recv().await {
            self.render(out).await;
        }
    }

    /// Sends Markdown as HTML, or as plain text when Telegram cannot parse the HTML.
    /// `None`: withheld by the air gap.
    async fn send_markdown(&self, chat_id: i64, topic: Option<i64>, markdown: &str) -> Option<Result<Value, ApiError>> {
        let html = in_topic(json!({ "chat_id": chat_id, "text": render::to_html(markdown), "parse_mode": "HTML", "link_preview_options": { "is_disabled": true } }), topic);
        match self.conversation("sendMessage", html).await? {
            Err(err) if err.description.contains("can't parse entities") => self.conversation("sendMessage", in_topic(json!({ "chat_id": chat_id, "text": markdown }), topic)).await,
            other => Some(other),
        }
    }

    /// An answer as rich messages, split between blocks; false when Telegram refused the first, so
    /// the HTML path sends it instead (a failed render never loses an answer). `None`: withheld by
    /// the air gap.
    async fn send_rich(&self, chat_id: i64, topic: Option<i64>, markdown: &str) -> Option<bool> {
        if !self.style.rich || self.state.lock().await.rich_unsupported {
            return Some(false);
        }
        let parts = blocks::split(blocks::to_blocks(markdown), blocks::MESSAGE_CHARS, blocks::MESSAGE_BLOCKS);
        let mut missed = false;
        for (n, part) in parts.into_iter().enumerate() {
            let params = in_topic(json!({ "chat_id": chat_id, "rich_message": { "blocks": part } }), topic);
            match self.conversation("sendRichMessage", params).await? {
                Ok(_) => {}
                Err(err) if n == 0 => {
                    if err.missing_method {
                        self.state.lock().await.rich_unsupported = true;
                    }
                    eprintln!("ragon chat: Telegram refused a rich message ({}); sending it as HTML", err.for_log());
                    return Some(false);
                }
                Err(err) => {
                    eprintln!("ragon chat: Telegram refused part of a rich answer: {}", err.for_log());
                    missed = true;
                }
            }
        }
        if missed {
            self.say_incomplete(chat_id, topic).await?;
        }
        Some(true)
    }

    async fn say_incomplete(&self, chat_id: i64, topic: Option<i64>) -> Option<()> {
        let params = in_topic(json!({ "chat_id": chat_id, "text": crate::hub::INCOMPLETE_ANSWER }), topic);
        let _ = self.conversation("sendMessage", params).await?;
        Some(())
    }

    async fn draft(&self, key: &str, chat_id: i64, topic: Option<i64>, text: &str) -> Option<()> {
        let mut state = self.state.lock().await;
        // Two topics streaming share the chat's limit: a draft within a second of another topic's
        // waits for the next (the hub sends again on new text and every 20 s).
        if !text.is_empty() && state.last_draft.get(&chat_id).is_some_and(|(at, from)| from != key && at.elapsed() < Duration::from_millis(DRAFT_GAP_MS)) {
            return Some(());
        }
        // Telegram has live drafts in private chats only: a group sees that the bot is typing.
        if !state.drafts_unsupported && chat_id > 0 {
            let draft = match state.drafts.get(key) {
                Some(id) => *id,
                None => {
                    state.next_draft += 1;
                    let id = state.next_draft;
                    state.drafts.insert(key.to_string(), id);
                    id
                }
            };
            state.last_draft.insert(chat_id, (Instant::now(), key.to_string()));
            // The stop button keeps the partial on screen; the hub then sends it as a message (D9).
            if self.style.rich && !state.rich_unsupported {
                let content = if text.is_empty() { vec![blocks::thinking()] } else { blocks::to_blocks(&tail(text, blocks::MESSAGE_CHARS)) };
                let params = in_topic(json!({ "chat_id": chat_id, "draft_id": draft, "rich_message": { "blocks": content }, "can_stop": true, "keep_on_stop": true }), topic);
                match self.conversation("sendRichMessageDraft", params).await? {
                    Ok(_) => return Some(()),
                    Err(err) if err.missing_method => state.rich_unsupported = true,
                    Err(_) => {}
                }
            }
            let params = in_topic(json!({ "chat_id": chat_id, "draft_id": draft, "text": tail(text, DRAFT_LIMIT), "can_stop": true, "keep_on_stop": true }), topic);
            match self.conversation("sendMessageDraft", params).await? {
                Err(err) if err.missing_method => state.drafts_unsupported = true,
                _ => return Some(()),
            }
        }
        let due = state.last_typing.get(key).is_none_or(|at| at.elapsed() >= Duration::from_secs(4));
        if due {
            state.last_typing.insert(key.to_string(), Instant::now());
            let _ = self.conversation("sendChatAction", in_topic(json!({ "chat_id": chat_id, "action": "typing" }), topic)).await?;
        }
        Some(())
    }

    pub async fn render(&self, out: Outbound) {
        if let Outbound::NodePairApproval { chat, identity, .. } = &out
            && chat != &format!("telegram:{identity}")
        {
            return;
        }
        let out = out.as_node_pair_button();
        let key = out.chat().to_string();
        let Some((chat_id, topic)) = target(&key) else { return };
        if !(self.airgapped)() {
            self.state.lock().await.gap_told.clear();
        }
        let withheld = airgap_withheld("telegram");
        // The hub says this line too when it stops the running answer: the chat gets it once.
        if matches!(&out, Outbound::Notice { text, .. } if *text == withheld) && !self.state.lock().await.gap_told.insert(key.clone()) {
            return;
        }
        let line = match &out {
            Outbound::Message { .. } | Outbound::File { .. } | Outbound::Approval { .. } => Some(withheld),
            Outbound::Notice { .. } | Outbound::RepoNotice { .. } | Outbound::RepoTypedRefusal { .. } => Some(airgap_pause("telegram")),
            _ => None,
        };
        let approval = if let Outbound::Approval { id, .. } = &out { Some(id.clone()) } else { None };
        let delivered = self.deliver(out, &key, chat_id, topic).await;
        if let Some(approval) = approval
            && !self.state.lock().await.approvals.contains_key(&approval)
        {
            self.unshown.tell(&key, &approval);
        }
        if delivered.is_none()
            && let Some(line) = line
            && self.state.lock().await.gap_told.insert(key)
        {
            let _ = self.api.call("sendMessage", in_topic(json!({ "chat_id": chat_id, "text": line }), topic)).await;
        }
    }

    /// Sends one output; `None` when the air gap is on and it, or the rest of it, was withheld.
    async fn deliver(&self, out: Outbound, key: &str, chat_id: i64, topic: Option<i64>) -> Option<()> {
        match out {
            Outbound::Draft { text, .. } => self.draft(key, chat_id, topic, &text).await?,
            Outbound::Message { markdown, .. } | Outbound::Report { markdown, .. } => {
                if let (Some(dir), Some(topic)) = (&self.dir, topic) {
                    store::set_last_topic(dir, chat_id, Some(topic));
                }
                if self.send_rich(chat_id, topic, &markdown).await? {
                    return Some(());
                }
                let mut missed = false;
                for part in render::split(&markdown, MESSAGE_LIMIT) {
                    if let Err(err) = self.send_markdown(chat_id, topic, &part).await? {
                        eprintln!("ragon chat: Telegram refused an answer: {}", err.for_log());
                        missed = true;
                    }
                }
                if missed {
                    self.say_incomplete(chat_id, topic).await?;
                }
            }
            Outbound::Notice { text, .. } => {
                // The bridge's lines about the air gap itself are what a paused chat gets.
                let about_the_gap = text.starts_with(AIRGAP_LINE);
                for part in render::split(&text, MESSAGE_LIMIT) {
                    let params = in_topic(json!({ "chat_id": chat_id, "text": part }), topic);
                    let sent = if about_the_gap { self.api.call("sendMessage", params).await } else { self.conversation("sendMessage", params).await? };
                    if let Err(err) = sent {
                        eprintln!("ragon chat: Telegram refused a notice: {}", err.for_log());
                    }
                }
            }
            Outbound::RepoNotice { notice, .. } => {
                let target_topic = if self.has_topics() {
                    self.resolve_repo_topic(chat_id, &notice.repo).await.or(topic)
                } else {
                    topic
                };
                let text = notice.text();
                let markup = self.open_repo_keyboard(&notice.repo, notice.app_thread.as_ref(), notice.is_approval());
                let build_params = |t: Option<i64>| {
                    let mut params = in_topic(json!({ "chat_id": chat_id, "text": text }), t);
                    if let Some(kb) = &markup {
                        params["reply_markup"] = kb.clone();
                    }
                    params
                };
                match self.conversation("sendMessage", build_params(target_topic)).await? {
                    Err(err) if self.has_topics() && target_topic.is_some() && err.is_topic_gone() => {
                        if let Some(new_topic) = self.create_repo_topic(chat_id, &notice.repo).await {
                            let _ = self.conversation("sendMessage", build_params(Some(new_topic))).await?;
                        }
                    }
                    _ => {}
                }
            }
            Outbound::RepoTypedRefusal { repo, .. } => {
                let target_topic = match topic {
                    Some(t) => Some(t),
                    None if self.has_topics() => self.existing_repo_topic(chat_id, &repo).await,
                    None => None,
                };
                let mut params = in_topic(
                    json!({ "chat_id": chat_id, "text": "Repo work happens in the app." }),
                    target_topic,
                );
                if let Some(kb) = self.open_repo_keyboard(&repo, None, false) {
                    params["reply_markup"] = kb;
                }
                let _ = self.conversation("sendMessage", params).await?;
            }
            Outbound::NodePairApproval { .. } => {}
            Outbound::Approval { options, .. } if !crate::offer::can_be_offered("telegram", &options) => {}
            Outbound::Approval { id, text, options, .. } => {
                let (text, labels) = crate::offer::on_buttons("telegram", &text, &options);
                let keyboard = approval_keyboard(&id, &labels);
                let params = in_topic(json!({ "chat_id": chat_id, "text": render::to_html(&text), "parse_mode": "HTML", "reply_markup": keyboard }), topic);
                // A refused render must not hide the buttons: the request would be declined unseen.
                let sent = match self.conversation("sendMessage", params).await? {
                    Err(err) if err.description.contains("can't parse entities") => {
                        self.conversation("sendMessage", in_topic(json!({ "chat_id": chat_id, "text": text, "reply_markup": keyboard }), topic)).await?
                    }
                    other => other,
                };
                if let Ok(sent) = sent
                    && let Some(message_id) = sent.get("message_id").and_then(Value::as_i64)
                {
                    self.state.lock().await.approvals.insert(id, (chat_id, topic, message_id, text));
                }
            }
            Outbound::ApprovalClosed { id, outcome, .. } => {
                let remembered = self.state.lock().await.approvals.remove(&id);
                match remembered {
                    Some((chat_id, _, message_id, text)) => {
                        // The request stays readable; its outcome replaces the keyboard as a button
                        // that does nothing. An older Bot API refuses `disabled`: then no keyboard.
                        let html = format!("{}\n\n<i>{}</i>", render::to_html(&text), render::escape(&outcome));
                        let params = json!({ "chat_id": chat_id, "message_id": message_id, "text": html, "parse_mode": "HTML", "reply_markup": closed_keyboard(&outcome) });
                        if self.api.call("editMessageText", params).await.is_err() {
                            let bare = json!({ "chat_id": chat_id, "message_id": message_id, "text": html, "parse_mode": "HTML", "reply_markup": { "inline_keyboard": [] } });
                            let _ = self.api.call("editMessageText", bare).await;
                        }
                    }
                    None => {
                        let _ = self.conversation("sendMessage", in_topic(json!({ "chat_id": chat_id, "text": outcome }), topic)).await?;
                    }
                }
            }
            Outbound::File { name, bytes, .. } => {
                if (self.airgapped)() {
                    return None;
                }
                if let Err(err) = self.api.send_document(chat_id, topic, &name, &bytes).await {
                    let line = format!("Telegram refused {name}: {err}");
                    let _ = self.conversation("sendMessage", in_topic(json!({ "chat_id": chat_id, "text": line }), topic)).await?;
                }
            }
            Outbound::ThreadNamed { name, .. } => {
                if let Some(topic) = topic {
                    let name: String = name.chars().take(128).collect();
                    let _ = self.conversation("editForumTopic", json!({ "chat_id": chat_id, "message_thread_id": topic, "name": name })).await?;
                }
            }
            Outbound::WecomCallback { .. } => {},
            Outbound::TurnEnded { .. } => {
                let mut state = self.state.lock().await;
                state.drafts.remove(key);
                state.last_typing.remove(key);
            }
        }
        Some(())
    }
}

/// What `getMe` says of the bot.
struct Me {
    username: String,
    /// It has topics in private chats (`has_topics_enabled`).
    topics: bool,
}

/// Asks who the bot is and gives it its commands, and each paired user the menu button of the settings, so
/// removing the Mini App's address removes it. `None`: the air gap is on, and nothing was sent since.
async fn set_up(
    api: &TelegramApi,
    dir: &std::path::Path,
    accounts: bool,
    mini_app_url: Option<&str>,
    airgapped: &Arc<dyn Fn() -> bool + Send + Sync>,
) -> Option<Result<Me, ApiError>> {
    let open = || !(airgapped)();
    let me = match api.call_while("getMe", json!({}), open).await? {
        Ok(me) => me,
        Err(err) => return Some(Err(err)),
    };
    if let Err(err) = api.call_while("setMyCommands", commands(mini_app_url.is_some()), open).await? {
        eprintln!("ragon chat: Telegram refused the commands: {}", err.for_log());
    }
    for user in paired_users(dir, accounts) {
        if let Err(err) = api.call_while("setChatMenuButton", menu_button(user, mini_app_url), open).await? {
            eprintln!("ragon chat: Telegram refused the menu button: {}", err.for_log());
        }
    }
    Some(Ok(Me {
        username: me.get("username").and_then(Value::as_str).unwrap_or_default().to_string(),
        topics: me.get("has_topics_enabled") == Some(&Value::Bool(true)),
    }))
}

/// Starts both halves, whether or not Telegram answers now: the poller backs off and retries, so a
/// node that boots before its network still comes up. Returns the bot's username when `getMe`
/// answered, or why it did not. With the air gap on Telegram is asked for nothing and the name is empty:
/// the poller sets the bot up when the air gap goes off.
pub async fn start(
    api: TelegramApi,
    dir: PathBuf,
    hub: mpsc::UnboundedSender<Inbound>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    options: Options,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<String, ApiError> {
    let me = set_up(&api, &dir, options.accounts, options.mini_app_url.as_deref(), &airgapped).await;
    let use_topics = options.topics && matches!(&me, Some(Ok(me)) if me.topics);
    let shown_topics = Arc::new(AtomicBool::new(use_topics));
    tokio::spawn(
        Renderer::styled(api.clone(), Style { rich: options.rich })
            .with_dir(dir.clone())
            .with_shared_topics(shown_topics.clone())
            .with_mini_app_url(options.mini_app_url.clone())
            .with_airgapped(airgapped.clone())
            .with_hub(&hub)
            .run(outbound),
    );
    let mut poller = Poller::new(api, dir, hub).with_accounts(options.accounts).with_groups(options.groups).with_airgapped(airgapped);
    poller.topics = use_topics;
    poller.sets_up = me.is_none();
    poller.shown_topics = options.topics.then_some(shown_topics);
    poller.mini_app_url = options.mini_app_url.clone();
    tokio::spawn(poller.run());
    me.map_or_else(|| Ok(String::new()), |me| me.map(|me| me.username))
}

/// Starts the Telegram adapter under sidecar supervision: skips any outbound Bot API call while
/// `airgapped` is true (W12), tracks live [`RuntimeState`] for `/status` (I2), and cancels
/// in-flight long-polls cleanly when [`SupervisedTelegram::stop`] is called.
pub async fn start_supervised(
    api: TelegramApi,
    dir: PathBuf,
    node_roots: Vec<PathBuf>,
    home: PathBuf,
    secret_roots: Vec<PathBuf>,
    hub: mpsc::UnboundedSender<Inbound>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    options: Options,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> SupervisedTelegram {
    let (initial_state, known_username, use_topics) = match set_up(&api, &dir, options.accounts, options.mini_app_url.as_deref(), &airgapped).await {
        None => (RuntimeState::PausedAirgapped, None, false),
        Some(Ok(me)) => {
            eprintln!("ragon chat: Telegram: answering as @{}", me.username);
            (RuntimeState::Answering(me.username.clone()), Some(me.username), me.topics && options.topics)
        }
        Some(Err(err)) if err.description.contains("Unauthorized") => {
            eprintln!("ragon chat: Telegram refused the bot token ({}); run `ragon chat telegram setup` again.", err.for_log());
            (RuntimeState::Unauthorized, None, false)
        }
        Some(Err(err)) => {
            eprintln!("ragon chat: Telegram is not answering yet ({}); retrying.", err.for_log());
            (RuntimeState::Retrying, None, false)
        }
    };
    let shown_topics = Arc::new(AtomicBool::new(use_topics));
    let (stop_tx, mut stop_rx_render) = watch::channel(false);
    let stop_rx_poll = stop_tx.subscribe();
    let (status_tx, status_rx) = watch::channel(initial_state);
    let renderer = Renderer::styled(api.clone(), Style { rich: options.rich })
        .with_hub(&hub)
        .with_dir(dir.clone())
        .with_shared_topics(shown_topics.clone())
        .with_mini_app_url(options.mini_app_url.clone())
        .with_airgapped(airgapped.clone());
    tokio::spawn(async move {
        tokio::select! {
            () = renderer.run(outbound) => {}
            _ = stop_rx_render.changed() => {}
        }
    });
    let mut poller = Poller::new(api, dir, hub)
        .with_accounts(options.accounts)
        .with_groups(options.groups)
        .with_supervised(node_roots, home)
        .with_secret_roots(secret_roots)
        .with_airgapped(airgapped)
        .with_stop(stop_rx_poll)
        .with_status(status_tx);
    poller.topics = use_topics;
    poller.shown_topics = options.topics.then_some(shown_topics);
    poller.mini_app_url = options.mini_app_url;
    tokio::spawn(poller.run_with_username(known_username));
    SupervisedTelegram { stop: stop_tx, status: status_rx }
}

/// The user's choices for Telegram (`[chat] telegram_topics`, `telegram_rich`,
/// `telegram_mini_app_url`).
#[derive(Clone, Debug)]
pub struct Options {
    /// Topics as threads, when the bot has them (default on).
    pub topics: bool,
    /// Rich messages (default off until Telegram's Phase 0 check on the owner's clients).
    pub rich: bool,
    /// The Mini App's `https://` address on the user's own network (MOONSHOT §15); none: no app.
    pub mini_app_url: Option<String>,
    /// Whether the node has accounts (default yes); without, 0.9.7's local pairing.
    pub accounts: bool,
    /// `[features] messenger_groups` and `[chat] telegram_groups`, both true: the bot stays in groups
    /// and answers in those the owner allowed (default off: it leaves every group at once).
    pub groups: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { topics: true, rich: false, mini_app_url: None, accounts: true, groups: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_keys_round_trip() {
        assert_eq!(target(&chat_key(-42)), Some((-42, None)));
        assert_eq!(target("matrix:!a:b"), None);
        // A topic is part of the key (MOONSHOT §3.1).
        assert_eq!(topic_key(111, Some(7)), "telegram:111/7");
        assert_eq!(target("telegram:111/7"), Some((111, Some(7))));
        assert_eq!(target("telegram:111/x"), None);
    }

    #[test]
    fn a_draft_keeps_the_end_of_a_long_answer() {
        let text = format!("{}END", "x".repeat(5000));
        let draft = tail(&text, DRAFT_LIMIT);
        assert_eq!(draft.chars().count(), DRAFT_LIMIT);
        assert!(draft.ends_with("END"));
    }

    #[test]
    fn topic_gone_errors_are_recognised() {
        let err = |description: &str| ApiError { description: description.to_string(), retry_after: None, missing_method: false };
        assert!(err("Bad Request: TOPIC_DELETED").is_topic_gone());
        assert!(err("Bad Request: TOPIC_CLOSED").is_topic_gone());
        assert!(err("Bad Request: message thread not found").is_topic_gone());
        assert!(!err("Bad Request: TOPIC_NOT_MODIFIED").is_topic_gone());
        assert!(!err("Bad Request: can't parse entities").is_topic_gone());
        // Whatever the case, and in every wording the Bot API has used.
        assert!(err("bad request: topic not found").is_topic_gone());
        assert!(err("Bad Request: MESSAGE_THREAD_INVALID").is_topic_gone());
        // What is printed is the description alone: the request's URL carries the token.
        assert_eq!(err("Bad Request: TOPIC_CLOSED").to_string(), "Bad Request: TOPIC_CLOSED");
    }

    /// Telegram's description may quote the message or name the chat, in any wording and case: the log
    /// has the kind of a refusal and nothing of the description (tracker #6864).
    #[test]
    fn the_log_has_only_the_kind_of_a_refusal() {
        let refused = |description: &str, retry_after, missing_method| ApiError { description: description.to_string(), retry_after, missing_method }.for_log();
        for description in [
            "Bad Request: can't parse entities: unexpected end of \"my divorce papers\"",
            "Bad Request: CAN'T PARSE entities in \"my divorce papers\"",
            "Bad Request: cannot parse \"my divorce papers\"",
            "Forbidden: bot was blocked by 7007007007",
            "Bad Request: the server is draining my divorce papers",
        ] {
            let line = refused(description, None, false);
            assert!(["[refused]", "[unreadable format]"].contains(&line.as_str()), "{line}");
        }
        assert_eq!(refused("Too Many Requests: my divorce papers", Some(3), false), "[rate limit]");
        assert_eq!(refused("Not Found: my divorce papers", None, true), "[unknown method]");
        assert_eq!(refused("Bad Request: message thread not found: my divorce papers", None, false), "[topic gone]");
    }

    #[test]
    fn a_key_that_names_no_telegram_chat_has_no_target() {
        assert_eq!(target("telegram:-5/-6"), Some((-5, Some(-6))));
        assert_eq!(target("telegram:"), None);
        assert_eq!(target("telegram:x"), None);
        assert_eq!(target("telegram:1/2/3"), None);
        assert_eq!(target("discord:1"), None);
        assert_eq!(topic_key(5, None), "telegram:5");
    }

    #[test]
    fn an_api_root_loses_its_trailing_slash() {
        let api = TelegramApi::new("http://stand-in/", "TOKEN");
        assert_eq!(api.base, "http://stand-in/botTOKEN");
        assert_eq!(api.files, "http://stand-in/file/botTOKEN");
    }

    #[test]
    fn an_approval_button_is_a_hex_nonce_and_a_choice() {
        assert_eq!(approval_callback("a:ff01:2"), Some(("ff01".to_string(), 2)));
        let longest = "f".repeat(32);
        assert_eq!(approval_callback(&format!("a:{longest}:0")), Some((longest, 0)));
        for data in ["", "a", "a:ff01", "b:ff01:2", "a::2", "a:xyz:2", "a:ff01:x", "a:ff01:-1", "a:ff01:2:3"] {
            assert_eq!(approval_callback(data), None, "{data}");
        }
        assert_eq!(approval_callback(&format!("a:{}:0", "f".repeat(33))), None);
    }

    #[test]
    fn a_photo_is_its_largest_size_and_a_document_has_defaults() {
        let message = json!({
            "photo": [
                { "file_id": "small", "width": 90, "height": 90 },
                { "file_id": "large", "width": 800, "height": 600 },
                { "file_id": "tall", "width": 100, "height": 100 },
            ],
            "document": { "file_id": "doc" },
        });
        let (files, dropped) = attachments_of(&message);
        assert_eq!(
            files,
            [
                Attached { file_id: "large".to_string(), name: "photo.jpg".to_string(), mime: "image/jpeg".to_string() },
                Attached { file_id: "doc".to_string(), name: "file".to_string(), mime: "application/octet-stream".to_string() },
            ]
        );
        assert!(dropped.is_empty());
    }

    #[test]
    fn a_recording_is_taken_and_other_kinds_are_named() {
        let message = json!({
            "voice": { "file_id": "v" },
            "audio": { "file_id": "a", "file_name": "talk.mp3", "mime_type": "audio/mpeg" },
            "sticker": {},
            "video": {},
            "poll": {},
            "contact": null,
        });
        let (files, dropped) = attachments_of(&message);
        assert_eq!(
            files,
            [
                Attached { file_id: "v".to_string(), name: "voice.ogg".to_string(), mime: "audio/ogg".to_string() },
                Attached { file_id: "a".to_string(), name: "talk.mp3".to_string(), mime: "audio/mpeg".to_string() },
            ]
        );
        assert_eq!(dropped, ["a video", "a sticker", "a poll"]);

        let (files, dropped) = attachments_of(&json!({ "text": "hello", "document": { "file_name": "no id" } }));
        assert!(files.is_empty() && dropped.is_empty());
    }

    #[test]
    fn only_a_topic_message_has_a_topic() {
        assert_eq!(topic_of_message(&json!({ "is_topic_message": true, "message_thread_id": 7 })), Some(7));
        // A reply in a chat without topics has a thread id too.
        assert_eq!(topic_of_message(&json!({ "message_thread_id": 7 })), None);
        assert_eq!(topic_of_message(&json!({ "is_topic_message": false, "message_thread_id": 7 })), None);
        assert_eq!(topic_of_message(&json!({ "is_topic_message": true })), None);
    }

    #[test]
    fn app_is_offered_only_with_a_mini_app() {
        let names = |value: Value| -> Vec<String> { value["commands"].as_array().unwrap().iter().map(|command| command["command"].as_str().unwrap().to_string()).collect() };
        assert_eq!(names(commands(false)), ["new", "stop", "threads", "use", "status", "night", "auto", "help"]);
        assert_eq!(names(commands(true)), ["new", "stop", "threads", "use", "status", "night", "auto", "app", "help"]);
    }

    #[test]
    fn the_menu_button_and_app_reply_follow_the_mini_app_address() {
        let url = "https://node.example/app";
        assert_eq!(menu_button(1, None), json!({ "chat_id": 1, "menu_button": { "type": "default" } }));
        assert_eq!(menu_button(1, Some(url)), json!({ "chat_id": 1, "menu_button": { "type": "web_app", "text": "Ragon", "web_app": { "url": url } } }));

        let opens = app_reply(1, Some(url));
        assert_eq!(opens["reply_markup"]["inline_keyboard"][0][0]["web_app"]["url"], url);
        let explains = app_reply(1, None);
        assert!(explains.get("reply_markup").is_none());
        assert!(explains["text"].as_str().unwrap().contains("telegram_mini_app_url"));
    }

    #[test]
    fn a_topic_is_added_only_when_there_is_one() {
        assert_eq!(in_topic(json!({ "chat_id": 1 }), None), json!({ "chat_id": 1 }));
        assert_eq!(in_topic(json!({ "chat_id": 1 }), Some(7)), json!({ "chat_id": 1, "message_thread_id": 7 }));
    }

    #[test]
    fn approval_buttons_are_coloured_only_for_approve_and_decline() {
        let keyboard = approval_keyboard("ab", &["Approve".to_string(), "Approve for this session".to_string(), "Decline".to_string()]);
        let row = |n: usize| &keyboard["inline_keyboard"][n][0];
        assert_eq!(row(0)["callback_data"], "a:ab:0");
        assert_eq!(row(0)["style"], "success");
        assert!(row(1).get("style").is_none());
        assert_eq!(row(2)["callback_data"], "a:ab:2");
        assert_eq!(row(2)["style"], "danger");

        // A question's own options keep the app's style.
        let question = approval_keyboard("ab", &["Yes".to_string(), "No".to_string()]);
        assert!(question["inline_keyboard"][0][0].get("style").is_none());
        assert!(question["inline_keyboard"][1][0].get("style").is_none());
        let single = approval_keyboard("ab", &["Approve".to_string()]);
        assert!(single["inline_keyboard"][0][0].get("style").is_none());
    }

    #[test]
    fn a_closed_approval_shows_its_outcome_as_a_dead_button() {
        assert_eq!(closed_keyboard("Approved."), json!({ "inline_keyboard": [[{ "text": "Approved", "disabled": {} }]] }));
    }

    #[test]
    fn a_button_in_a_group_is_a_group_answer_with_the_pressers_id_and_a_private_one_is_not() {
        let press = |kind: &str, data: &str| json!({ "id": "1", "from": { "id": 77, "is_bot": false }, "data": data, "message": { "chat": { "id": -100, "type": kind } } });
        assert_eq!(
            group_press(&press("supergroup", "a:abc123:1")),
            Some(Inbound::GroupAnswer { chat: "telegram:-100".into(), sender: "77".into(), approval: "abc123".into(), choice: 1 })
        );
        assert!(matches!(group_press(&press("group", "a:abc123:1")), Some(Inbound::GroupAnswer { .. })));
        assert_eq!(group_press(&press("private", "a:abc123:1")), None);
        assert_eq!(group_press(&press("channel", "a:abc123:1")), None);
        assert_eq!(group_press(&press("supergroup", "not-an-approval")), None);
        assert_eq!(group_press(&press("supergroup", "a:f0410011223344556677:0")), None);
        let mut bot = press("supergroup", "a:abc123:1");
        bot["from"]["is_bot"] = json!(true);
        assert_eq!(group_press(&bot), None);
        let mut anonymous = press("supergroup", "a:abc123:1");
        anonymous["from"] = json!({});
        assert_eq!(group_press(&anonymous), None);
    }

    #[test]
    fn a_tail_counts_characters_not_bytes() {
        assert_eq!(tail("short", 10), "short");
        assert_eq!(tail("short", 5), "short");
        assert_eq!(tail("héllo", 4), "éllo");
        assert_eq!(tail("ééé", 2), "éé");
    }
}
