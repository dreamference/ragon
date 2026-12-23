//! The Matrix adapter (RAGON_CHAT §5): the private messenger. The homeserver runs on this
//! machine, and the phone reaches it over the node's private overlay.
//!
//! The adapter is the bot account `@ragon:<server name>`. It opens an unencrypted direct room
//! with each allowed user (everything is on this machine, so end-to-end encryption would protect
//! only against the machine that reads every message to answer it: §5.4), accepts invites from
//! allowed users only, leaves encrypted rooms and rooms with a third member, long-polls `/sync`,
//! shows "typing" while a turn runs, and answers approvals from ✅/❌ reactions or a `yes`/`no`
//! reply (the hub reads the replies).

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use serde_json::Value;
use serde_json::json;
use tokio::sync::Mutex;
use tokio::sync::mpsc;

use crate::attachments::Media;
use crate::hub::Inbound;
use crate::hub::Outbound;
use crate::render;
use crate::store::MatrixConfig;
use crate::store::MatrixState;

/// The bridge splits Matrix messages here (an event may be 64 KB in all).
pub const MESSAGE_LIMIT: usize = 16_000;
const SYNC_TIMEOUT_MS: u64 = 30_000;
const TYPING_RENEW: Duration = Duration::from_secs(20);

/// A path segment: everything but the unreserved characters percent-encoded.
pub fn encode(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct MatrixError {
    pub errcode: String,
    pub error: String,
}

impl std::fmt::Display for MatrixError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.error, self.errcode)
    }
}

/// The largest file the bridge downloads: `ragon web`'s cap on an image.
pub const MEDIA_LIMIT: u64 = 20 * 1024 * 1024;

/// What an `m.room.message` carries besides text: the media URI, a name and a type, when it is an
/// image or a file; the kinds the bridge does not take, named for the user; and its caption.
pub fn media_of(content: &Value) -> (Option<(String, String, String)>, Vec<String>, String) {
    let msgtype = content.get("msgtype").and_then(Value::as_str).unwrap_or_default();
    let body = content.get("body").and_then(Value::as_str).unwrap_or_default();
    // A caption is the body when a separate file name is given (Matrix 1.10 media captions).
    let filename = content.get("filename").and_then(Value::as_str);
    let caption = match filename {
        Some(name) if name != body => without_reply_fallback(body),
        _ => String::new(),
    };
    match msgtype {
        "m.image" | "m.file" => match content.get("url").and_then(Value::as_str) {
            Some(url) => {
                let fallback = if msgtype == "m.image" { "image.jpg" } else { "file" };
                let name = filename.unwrap_or(if body.is_empty() { fallback } else { body }).to_string();
                let default_mime = if msgtype == "m.image" { "image/jpeg" } else { "application/octet-stream" };
                let mime = content.pointer("/info/mimetype").and_then(Value::as_str).unwrap_or(default_mime).to_string();
                (Some((url.to_string(), name, mime)), Vec::new(), caption)
            }
            // An encrypted file (`file` instead of `url`): rooms here are unencrypted, so not expected.
            None => (None, vec!["an encrypted file".to_string()], caption),
        },
        // Transcribed on this machine (MOONSHOT §3.4).
        "m.audio" => match content.get("url").and_then(Value::as_str) {
            Some(url) => {
                let name = filename.unwrap_or(if body.is_empty() { "voice.ogg" } else { body }).to_string();
                let mime = content.pointer("/info/mimetype").and_then(Value::as_str).unwrap_or("audio/ogg").to_string();
                (Some((url.to_string(), name, mime)), Vec::new(), caption)
            }
            None => (None, vec!["an encrypted audio message".to_string()], caption),
        },
        "m.video" => (None, vec!["a video".to_string()], caption),
        "m.location" => (None, vec!["a location".to_string()], String::new()),
        _ => (None, vec!["this kind of message".to_string()], String::new()),
    }
}

#[derive(Clone)]
pub struct MatrixApi {
    base: String,
    token: String,
    http: reqwest::Client,
    txn: Arc<std::sync::atomic::AtomicU64>,
}

impl MatrixApi {
    /// A client for the loopback proxy or a test stand-in: the same rules as [`MatrixApi::trusted`]
    /// with no pinned certificate authority. Panics if the address is refused.
    pub fn new(homeserver: &str, token: &str) -> MatrixApi {
        Self::trusted(homeserver, token, None).unwrap_or_else(|err| panic!("{err}"))
    }

    /// A client that trusts only what it should:
    ///
    /// - `http://` only to this machine (`127.0.0.1`, `localhost`, `[::1]`); any other host must be
    ///   `https://`, so the bot's token never crosses a network in the clear;
    /// - with `ca_file` (the node's own CA, PEM), that CA is the only root: the system roots are
    ///   switched off, so a certificate from any other authority is refused;
    /// - a redirect is never followed, so the token cannot be sent where the homeserver did not
    ///   name; the proxy answers directly.
    pub fn trusted(homeserver: &str, token: &str, ca_file: Option<&Path>) -> Result<MatrixApi, MatrixError> {
        Self::with_client(homeserver, token, ca_file, reqwest::Client::builder())
    }

    /// Use the node CA for the stable Matrix name, but connect only to the current
    /// NetBird address supplied by the supervisor. Proxies and redirects must not
    /// carry the bot token off the overlay.
    pub(crate) fn on_overlay(config: &MatrixConfig, address: std::net::IpAddr, port: Option<u16>) -> Result<Self, MatrixError> {
        let invalid = || MatrixError {
            errcode: "M_UNTRUSTED".into(),
            error: "Matrix needs an HTTPS origin for its overlay DNS name and the node CA".into(),
        };
        let mut url = reqwest::Url::parse(&config.homeserver).map_err(|_| invalid())?;
        if let Some(port) = port {
            url.set_port(Some(port)).map_err(|_| invalid())?;
        }
        let name = url.domain().ok_or_else(invalid)?;
        if url.scheme() != "https" || name != config.server_name || url.path() != "/"
            || url.query().is_some() || url.fragment().is_some() || !url.username().is_empty()
            || url.password().is_some() || config.ca_file.is_empty()
        {
            return Err(invalid());
        }
        let peer = std::net::SocketAddr::new(address, url.port_or_known_default().ok_or_else(invalid)?);
        let client = reqwest::Client::builder().no_proxy().resolve(name, peer);
        Self::with_client(url.as_str(), &config.access_token, Some(Path::new(&config.ca_file)), client)
    }

    fn with_client(
        homeserver: &str,
        token: &str,
        ca_file: Option<&Path>,
        client: reqwest::ClientBuilder,
    ) -> Result<Self, MatrixError> {
        let refuse = |why: String| MatrixError { errcode: "M_UNTRUSTED".to_string(), error: why };
        let base = homeserver.trim_end_matches('/').to_string();
        let (scheme, rest) = base.split_once("://").ok_or_else(|| refuse("the homeserver address has no http:// or https://".to_string()))?;
        let authority = rest.split('/').next().unwrap_or_default();
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        let host = match host.strip_prefix('[') {
            Some(inner) => inner.split(']').next().unwrap_or_default(),
            None => host.split(':').next().unwrap_or_default(),
        };
        let local = authority.find('@').is_none() && matches!(host, "127.0.0.1" | "localhost" | "::1");
        match scheme {
            "https" => {}
            "http" if local => {}
            "http" => return Err(refuse(format!("{host} is not this machine: the bridge reaches a homeserver elsewhere only over https"))),
            other => return Err(refuse(format!("the homeserver scheme {other}:// is not http or https"))),
        }
        let mut client = client.redirect(reqwest::redirect::Policy::none());
        if let Some(path) = ca_file {
            let pem = std::fs::read(path).map_err(|err| refuse(format!("the homeserver's CA file cannot be read: {err}")))?;
            if !String::from_utf8_lossy(&pem).contains("-----BEGIN CERTIFICATE-----") {
                return Err(refuse("the homeserver's CA file is not a PEM certificate".to_string()));
            }
            let cert = reqwest::Certificate::from_pem(&pem).map_err(|_| refuse("the homeserver's CA file is not a PEM certificate".to_string()))?;
            client = client.tls_built_in_root_certs(false).add_root_certificate(cert);
        }
        let http = client.build().map_err(|err| refuse(err.without_url().to_string()))?;
        Ok(MatrixApi { base, token: token.to_string(), http, txn: Arc::default() })
    }

    /// One request; `M_LIMIT_EXCEEDED` is waited out and retried, up to three times.
    pub async fn request(&self, method: reqwest::Method, path: &str, body: Option<Value>, timeout: Duration) -> Result<Value, MatrixError> {
        for _ in 0..4 {
            let mut request = self.http.request(method.clone(), format!("{}{path}", self.base)).bearer_auth(&self.token).timeout(timeout);
            if let Some(body) = &body {
                request = request.json(body);
            }
            let failed = |err: reqwest::Error| MatrixError { errcode: "M_UNREACHABLE".to_string(), error: err.without_url().to_string() };
            let response = request.send().await.map_err(failed)?;
            let status = response.status();
            let value: Value = response.json().await.unwrap_or(Value::Null);
            if status.is_success() {
                return Ok(value);
            }
            let errcode = value.get("errcode").and_then(Value::as_str).unwrap_or("M_UNKNOWN").to_string();
            if errcode == "M_LIMIT_EXCEEDED" {
                let wait = value.get("retry_after_ms").and_then(Value::as_u64).unwrap_or(1000).min(60_000);
                tokio::time::sleep(Duration::from_millis(wait)).await;
                continue;
            }
            return Err(MatrixError { errcode, error: value.get("error").and_then(Value::as_str).unwrap_or_default().to_string() });
        }
        Err(MatrixError { errcode: "M_LIMIT_EXCEEDED".to_string(), error: "rate limited".to_string() })
    }

    fn short() -> Duration {
        Duration::from_secs(30)
    }

    /// Uploads a file to the homeserver's media store; returns its `mxc://` URI.
    pub async fn upload(&self, name: &str, bytes: Vec<u8>) -> Result<String, MatrixError> {
        let failed = |error: String| MatrixError { errcode: "M_UNKNOWN".to_string(), error };
        let response = self
            .http
            .post(format!("{}/_matrix/media/v3/upload?filename={}", self.base, encode(name)))
            .bearer_auth(&self.token)
            .header("Content-Type", "application/octet-stream")
            .body(bytes)
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(|err| MatrixError { errcode: "M_UNREACHABLE".to_string(), error: err.without_url().to_string() })?;
        let status = response.status();
        let value: Value = response.json().await.unwrap_or(Value::Null);
        match value.get("content_uri").and_then(Value::as_str) {
            Some(uri) if status.is_success() => Ok(uri.to_string()),
            _ => Err(failed(value.get("error").and_then(Value::as_str).unwrap_or("the homeserver refused the file").to_string())),
        }
    }

    /// Downloads the file an `mxc://<server>/<id>` URI names: the authenticated media endpoint,
    /// then the older unauthenticated one for a homeserver without it.
    pub async fn download(&self, mxc: &str) -> Result<Vec<u8>, MatrixError> {
        let failed = |error: String| MatrixError { errcode: "M_UNKNOWN".to_string(), error };
        let (server, media) = mxc.strip_prefix("mxc://").and_then(|rest| rest.split_once('/')).ok_or_else(|| failed(format!("not a media URI: {mxc}")))?;
        let (server, media) = (encode(server), encode(media));
        for path in [format!("/_matrix/client/v1/media/download/{server}/{media}"), format!("/_matrix/media/v3/download/{server}/{media}")] {
            let response = self
                .http
                .get(format!("{}{path}", self.base))
                .bearer_auth(&self.token)
                .timeout(Duration::from_secs(120))
                .send()
                .await
                .map_err(|err| MatrixError { errcode: "M_UNREACHABLE".to_string(), error: err.without_url().to_string() })?;
            if response.status().is_success() {
                let bytes = response.bytes().await.map_err(|err| failed(err.without_url().to_string()))?;
                if bytes.len() as u64 > MEDIA_LIMIT {
                    return Err(failed("the file is larger than the bridge takes".to_string()));
                }
                return Ok(bytes.to_vec());
            }
        }
        Err(failed("the homeserver did not give the file".to_string()))
    }

    pub async fn send(&self, room: &str, content: Value) -> Result<String, MatrixError> {
        let txn = format!("lc{}-{}", std::process::id(), self.txn.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let path = format!("/_matrix/client/v3/rooms/{}/send/m.room.message/{txn}", encode(room));
        let answer = self.request(reqwest::Method::PUT, &path, Some(content), Self::short()).await?;
        Ok(answer.get("event_id").and_then(Value::as_str).unwrap_or_default().to_string())
    }

    pub async fn typing(&self, room: &str, user: &str, typing: bool) {
        let path = format!("/_matrix/client/v3/rooms/{}/typing/{}", encode(room), encode(user));
        let body = if typing { json!({ "typing": true, "timeout": 30_000 }) } else { json!({ "typing": false }) };
        let _ = self.request(reqwest::Method::PUT, &path, Some(body), Self::short()).await;
    }

    pub async fn join(&self, room: &str) -> Result<Value, MatrixError> {
        self.request(reqwest::Method::POST, &format!("/_matrix/client/v3/join/{}", encode(room)), Some(json!({})), Self::short()).await
    }

    pub async fn leave(&self, room: &str) {
        let _ = self.request(reqwest::Method::POST, &format!("/_matrix/client/v3/rooms/{}/leave", encode(room)), Some(json!({})), Self::short()).await;
    }

    /// A direct room with `user`, without encryption.
    pub async fn create_direct(&self, user: &str) -> Result<String, MatrixError> {
        let body = json!({ "is_direct": true, "preset": "private_chat", "invite": [user], "name": "Ragon" });
        let answer = self.request(reqwest::Method::POST, "/_matrix/client/v3/createRoom", Some(body), Self::short()).await?;
        answer.get("room_id").and_then(Value::as_str).map(str::to_string).ok_or(MatrixError { errcode: "M_UNKNOWN".to_string(), error: "no room id".to_string() })
    }

    pub async fn sync(&self, since: Option<&str>) -> Result<Value, MatrixError> {
        let filter = json!({
            "presence": { "not_types": ["*"] },
            "account_data": { "not_types": ["*"] },
            "room": {
                "timeline": { "types": ["m.room.message", "m.reaction", "m.room.encryption", "m.room.member"], "limit": 50 },
                "state": { "types": ["m.room.member", "m.room.encryption"] },
                "ephemeral": { "not_types": ["*"] },
                "account_data": { "not_types": ["*"] },
            },
        });
        let mut path = format!("/_matrix/client/v3/sync?timeout={SYNC_TIMEOUT_MS}&filter={}", encode(&filter.to_string()));
        if let Some(since) = since {
            path.push_str(&format!("&since={}", encode(since)));
        }
        self.request(reqwest::Method::GET, &path, None, Duration::from_millis(SYNC_TIMEOUT_MS + 30_000)).await
    }
}

fn chat_key(room: &str) -> String {
    format!("matrix:{room}")
}

fn room_of(key: &str) -> Option<&str> {
    key.strip_prefix("matrix:")
}

/// Approvals the renderer posted, by event id, so a reaction finds its approval: (id, options).
type Posted = Arc<Mutex<HashMap<String, (String, usize)>>>;

/// A reply's body without the quoted fallback older clients put above it.
fn without_reply_fallback(body: &str) -> String {
    if !body.starts_with("> ") {
        return body.to_string();
    }
    body.split_once("\n\n").map(|(_, rest)| rest.to_string()).unwrap_or_default()
}

/// The approval a reaction answers: ✅ or 👍 approves (the first option), ❌ or 👎 declines (the last).
fn reaction_choice(key: &str, options: usize) -> Option<usize> {
    let key = key.trim_end_matches('\u{fe0f}');
    match key {
        "✅" | "👍" | "✔" => Some(0),
        "❌" | "👎" => Some(options.saturating_sub(1)),
        _ => None,
    }
}

async fn private_pairing_room(api: &MatrixApi, dir: &Path, bot: &str, room: &str, expected: Option<&str>) -> bool {
    let bindings = crate::bindings::Bindings::load(dir);
    let chat = chat_key(room);
    let mut recipients = bindings.for_kind("matrix").filter(|(_, binding)| binding.chat == chat);
    let Some((identity, _)) = recipients.next() else { return false };
    if recipients.next().is_some() || expected.is_some_and(|expected| identity != expected) {
        return false;
    }
    let room_path = format!("/_matrix/client/v3/rooms/{}", encode(room));
    let Ok(value) = api.request(reqwest::Method::GET, &format!("{room_path}/joined_members"), None, Duration::from_secs(10)).await else { return false };
    value["joined"].as_object().is_some_and(|members| {
        members.len() == 2 && members.contains_key(bot) && members.contains_key(identity)
    })
}

/// Who is in `room` or invited to it, besides the bot: all of them can read what is sent.
async fn others(api: &MatrixApi, room: &str, bot: &str) -> Result<BTreeSet<String>, MatrixError> {
    let path = format!("/_matrix/client/v3/rooms/{}/members?not_membership=leave", encode(room));
    let answer = api.request(reqwest::Method::GET, &path, None, Duration::from_secs(10)).await?;
    let Some(members) = answer["chunk"].as_array() else {
        return Err(MatrixError { errcode: "M_UNKNOWN".to_string(), error: "no member list".to_string() });
    };
    let there = members.iter().filter(|event| matches!(event["content"]["membership"].as_str(), Some("join" | "invite")));
    Ok(there.filter_map(|event| event["state_key"].as_str()).filter(|user| *user != bot).map(str::to_string).collect())
}

/// The person a direct room is with: whose room the bridge opened, whose pairing is bound to it, or who
/// first wrote in it. Empty when nobody is on record.
fn peers(dir: &Path, room: &str) -> BTreeSet<String> {
    let state = MatrixState::load(dir);
    let opened = state.rooms.iter().filter(|(_, direct)| *direct == room).map(|(user, _)| user.clone());
    let mut peers: BTreeSet<String> = opened.chain(state.peers.get(room).cloned()).collect();
    let chat = chat_key(room);
    let bindings = crate::bindings::Bindings::load(dir);
    peers.extend(bindings.for_kind("matrix").filter(|(_, binding)| binding.chat == chat).map(|(user, _)| user.to_string()));
    peers
}

/// The error of a private message that was not sent because somebody else could read it.
const NOT_PRIVATE: &str = "RAGON_NOT_PRIVATE";

/// Who a room's messages are for, with groups on.
#[derive(Clone, Copy, PartialEq)]
enum Audience {
    /// The bot and one person.
    Direct,
    Group,
    /// A direct conversation with more people in it or invited: nothing private is read or sent there.
    Exposed,
}

/// Whether `room` is somebody's direct conversation: one the bridge opened, one the user wrote in
/// privately, one a pairing is bound to,
/// or one with threads from before it had more people. Private answers and approvals go there, so it
/// never becomes a group.
pub fn is_direct(dir: &Path, room: &str) -> bool {
    let state = MatrixState::load(dir);
    if state.groups.contains(room) {
        return false;
    }
    let chat = chat_key(room);
    state.rooms.values().any(|direct| direct == room)
        || state.peers.contains_key(room)
        || crate::bindings::Bindings::load(dir).for_kind("matrix").any(|(_, binding)| binding.chat == chat)
        || crate::store::Threads::load(dir).chats.contains_key(&chat)
}

/// Marks `room` as a group for good, so it is still one after a restart or with groups turned off.
fn remember_group(dir: &Path, room: &str) {
    let mut state = MatrixState::load(dir);
    if state.groups.insert(room.to_string())
        && let Err(err) = state.save(dir)
    {
        eprintln!("ragon chat: Matrix: could not save matrix-state.json: {err}");
    }
}

/// `text` without the bot's name in front, as clients write a mention: `@ragon:node: hello`, `Ragon, hello`.
fn without_bot_name<'a>(text: &'a str, bot: &str) -> &'a str {
    let text = text.trim();
    let local = bot.split(':').next().unwrap_or(bot);
    for name in [bot, local, local.trim_start_matches('@')] {
        if let Some(head) = text.get(..name.len())
            && !name.is_empty()
            && head.eq_ignore_ascii_case(name)
        {
            let rest = &text[name.len()..];
            let after = rest.strip_prefix([':', ',']).unwrap_or(rest);
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                return after.trim_start();
            }
        }
    }
    text
}

/// The timeline of a group after the bot joined it: what people wrote before is not for the bot.
fn since_joining<'a>(timeline: &'a [Value], bot: &str) -> &'a [Value] {
    let joined = timeline.iter().rposition(|event| {
        event["type"] == "m.room.member"
            && event["state_key"] == bot
            && event["content"]["membership"] == "join"
            && event.pointer("/unsigned/prev_content/membership").and_then(Value::as_str) != Some("join")
    });
    &timeline[joined.map_or(0, |at| at + 1)..]
}

pub struct Syncer {
    pub api: MatrixApi,
    pub dir: PathBuf,
    pub hub: mpsc::UnboundedSender<Inbound>,
    posted: Posted,
    /// Whether the node has accounts: then a sender also needs a binding (`ragon pair matrix`).
    accounts: bool,
    /// `[features] messenger_groups` and `[chat] matrix_groups`, both true: the bot stays in rooms with
    /// more people and answers those who tag it (MESSENGER_GROUPS GR6).
    groups: bool,
}

impl Syncer {
    /// Sets whether the bot stays in group rooms (default: no).
    #[must_use]
    pub fn with_groups(mut self, groups: bool) -> Syncer {
        self.groups = groups;
        self
    }

    /// Sets whether the node has accounts (default: yes).
    #[must_use]
    pub fn with_accounts(mut self, accounts: bool) -> Syncer {
        self.accounts = accounts;
        self
    }

    async fn ensure_rooms(&self, config: &MatrixConfig, state: &mut MatrixState) {
        let mut changed = false;
        for user in &config.allowed {
            if state.rooms.contains_key(user) {
                continue;
            }
            match self.api.create_direct(user).await {
                Ok(room) => {
                    state.rooms.insert(user.clone(), room);
                    changed = true;
                }
                Err(err) => eprintln!("ragon chat: Matrix: could not open a room with {user}: {err}"),
            }
        }
        state.rooms.retain(|user, _| config.allowed.contains(user));
        if changed {
            let _ = state.save(&self.dir);
        }
    }

    /// Syncs until Matrix is turned off (`matrix.json` gone).
    pub async fn run(self) {
        let mut backoff = Duration::from_secs(1);
        loop {
            let Some(config) = MatrixConfig::load(&self.dir) else { return };
            let mut state = MatrixState::load(&self.dir);
            self.ensure_rooms(&config, &mut state).await;
            match self.api.sync(state.next_batch.as_deref()).await {
                Ok(body) => {
                    backoff = Duration::from_secs(1);
                    let first = state.next_batch.is_none();
                    self.handle(&config, &body, first).await;
                    if let Some(next) = body.get("next_batch").and_then(Value::as_str) {
                        let mut state = MatrixState::load(&self.dir);
                        state.next_batch = Some(next.to_string());
                        let _ = state.save(&self.dir);
                    }
                }
                Err(err) => {
                    eprintln!("ragon chat: Matrix: {err}; retrying in {}s", backoff.as_secs());
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(300));
                }
            }
        }
    }

    /// One `/sync` answer. On the first sync, old messages are not answered.
    pub async fn handle(&self, config: &MatrixConfig, body: &Value, first: bool) {
        if let Some(invites) = body.pointer("/rooms/invite").and_then(Value::as_object) {
            for (room, data) in invites {
                let inviter = data.pointer("/invite_state/events").and_then(Value::as_array).and_then(|events| {
                    events.iter().find_map(|event| {
                        let invite = event.get("type").and_then(Value::as_str) == Some("m.room.member")
                            && event.get("state_key").and_then(Value::as_str) == Some(config.user_id.as_str())
                            && event.pointer("/content/membership").and_then(Value::as_str) == Some("invite");
                        invite.then(|| event.get("sender").and_then(Value::as_str).unwrap_or_default().to_string())
                    })
                });
                let encrypted = data
                    .pointer("/invite_state/events")
                    .and_then(Value::as_array)
                    .is_some_and(|events| events.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("m.room.encryption")));
                match inviter {
                    Some(inviter) if config.allowed.contains(&inviter) && !encrypted => {
                        if let Err(err) = self.api.join(room).await {
                            eprintln!("ragon chat: Matrix: could not join {room}: {err}");
                        }
                    }
                    Some(inviter) if config.allowed.contains(&inviter) => {
                        // Join only to say why, then leave.
                        if self.api.join(room).await.is_ok() {
                            self.refuse_encrypted(room).await;
                        }
                    }
                    _ => self.api.leave(room).await,
                }
            }
        }
        let Some(joined) = body.pointer("/rooms/join").and_then(Value::as_object) else { return };
        for (room, data) in joined {
            let events: Vec<&Value> = ["state", "timeline"]
                .iter()
                .filter_map(|section| data.pointer(&format!("/{section}/events")).and_then(Value::as_array))
                .flatten()
                .collect();
            if events.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("m.room.encryption")) {
                self.refuse_encrypted(room).await;
                continue;
            }
            let crowded = data.pointer("/summary/m.joined_member_count").and_then(Value::as_u64).is_some_and(|count| count > 2);
            if self.groups {
                if crowded && is_direct(&self.dir, room) {
                    self.leave_exposed(room).await;
                    continue;
                }
                if crowded {
                    remember_group(&self.dir, room);
                }
            } else if crowded || MatrixState::load(&self.dir).groups.contains(room) {
                let _ = self
                    .api
                    .send(room, json!({ "msgtype": "m.notice", "body": "Ragon talks one to one only, so it is leaving this room." }))
                    .await;
                self.api.leave(room).await;
                continue;
            }
            if first {
                continue;
            }
            let Some(timeline) = data.pointer("/timeline/events").and_then(Value::as_array) else { continue };
            if self.groups {
                match self.audience(room, &events, &config.user_id).await {
                    Ok(Audience::Direct) => {}
                    Ok(Audience::Exposed) => {
                        self.leave_exposed(room).await;
                        continue;
                    }
                    Ok(Audience::Group) => {
                        for event in since_joining(timeline, &config.user_id) {
                            self.group_event(room, event, &config.user_id).await;
                        }
                        continue;
                    }
                    Err(err) => {
                        // Not knowing who reads the room, nothing private is answered in it.
                        eprintln!("ragon chat: Matrix: could not read who is in {room}: {err}");
                        let line = "I could not check who is in this room, so I did not read your message; send it again.";
                        let _ = self.api.send(room, json!({ "msgtype": "m.notice", "body": line })).await;
                        continue;
                    }
                }
            }
            for event in timeline {
                let sender = event.get("sender").and_then(Value::as_str).unwrap_or_default();
                if sender == config.user_id || !config.allowed.iter().any(|user| user == sender) {
                    continue;
                }
                // Joining or inviting is not a conversation yet: others may still be invited, so with
                // groups on it neither moves a pairing here nor makes the room a direct one.
                if self.groups && !matches!(event["type"].as_str(), Some("m.room.message" | "m.reaction")) {
                    continue;
                }
                if self.groups {
                    self.remember_peer(room, sender);
                }
                // Without accounts the `allowed` list alone admits a sender, as in 0.9.7.
                if self.accounts {
                    let mut bindings = crate::bindings::Bindings::load(&self.dir);
                    let bound = bindings.get("matrix", sender).cloned();
                    if let Some(binding) = &bound
                        && binding.chat != chat_key(room)
                    {
                        // The user's direct room changed: their binding follows it.
                        let moved = crate::bindings::Binding { chat: chat_key(room), ..binding.clone() };
                        bindings.bind("matrix", sender, moved);
                        let _ = bindings.save(&self.dir);
                    }
                    if bound.is_none() {
                        if event.get("type").and_then(Value::as_str) == Some("m.room.message") {
                            let body = event.pointer("/content/body").and_then(Value::as_str).unwrap_or_default();
                            let text = without_reply_fallback(body);
                            let text = text.trim();
                            let code = text.strip_prefix("/pair").map_or(text, str::trim);
                            let reply = if crate::bindings::looks_like_code(code) {
                                let home = crate::bindings::home_of(&self.dir);
                                match crate::bindings::pair(&self.dir, &home, "matrix", code, sender, &chat_key(room)).await {
                                    Ok((_, line)) => Some(format!("{line}. Send a message to start.")),
                                    Err(crate::bindings::Refused::Invalid) => Some(crate::bindings::instruction("matrix")),
                                    Err(crate::bindings::Refused::Unreachable) => Some("I could not reach the accounts server to check that code; try again in a moment.".to_string()),
                                }
                            } else if crate::bindings::hint_due(&self.dir, &chat_key(room), crate::store::now_secs()) {
                                Some(crate::bindings::instruction("matrix"))
                            } else {
                                None
                            };
                            if let Some(body) = reply {
                                let _ = self.api.send(room, json!({ "msgtype": "m.notice", "body": body })).await;
                            }
                        }
                        continue;
                    }
                }
                match event.get("type").and_then(Value::as_str) {
                    Some("m.room.message") => {
                        let msgtype = event.pointer("/content/msgtype").and_then(Value::as_str).unwrap_or_default();
                        let body = event.pointer("/content/body").and_then(Value::as_str).unwrap_or_default();
                        if msgtype == "m.text" {
                            let text = without_reply_fallback(body);
                            let _ = self.hub.send(Inbound::Text { chat: chat_key(room), text });
                        } else {
                            let (media, dropped, caption) = media_of(&event["content"]);
                            let mut attachments = Vec::new();
                            if let Some((url, name, mime)) = media {
                                match self.api.download(&url).await {
                                    Ok(bytes) => attachments.push(Media { name, mime, bytes }),
                                    Err(err) => {
                                        let line = format!("I couldn't download {name} from the homeserver ({}); send it again.", err.error);
                                        let _ = self.api.send(room, json!({ "msgtype": "m.notice", "body": line })).await;
                                    }
                                }
                            }
                            let _ = self.hub.send(Inbound::Media { chat: chat_key(room), text: caption, attachments, dropped });
                        }
                    }
                    Some("m.reaction") => {
                        let target = event.pointer("/content/m.relates_to/event_id").and_then(Value::as_str).unwrap_or_default();
                        let key = event.pointer("/content/m.relates_to/key").and_then(Value::as_str).unwrap_or_default();
                        let found = self.posted.lock().await.get(target).cloned();
                        if let Some((approval, options)) = found
                            && let Some(choice) = reaction_choice(key, options)
                            && (!crate::hub::is_node_pair_nonce(&approval)
                                || (key.trim_end_matches('\u{fe0f}') == "✅"
                                    && private_pairing_room(&self.api, &self.dir, &config.user_id, room, Some(sender)).await))
                        {
                            let _ = self.hub.send(Inbound::answer_from(chat_key(room), sender.to_string(), approval, choice));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// What `room` is, asked of the homeserver before anything in it is read, bound or answered. A room
    /// known as a group, and a batch with nothing from a person, are not asked about.
    async fn audience(&self, room: &str, events: &[&Value], bot: &str) -> Result<Audience, MatrixError> {
        if MatrixState::load(&self.dir).groups.contains(room) {
            return Ok(Audience::Group);
        }
        if !events.iter().any(|event| event["sender"] != bot) {
            return Ok(Audience::Direct);
        }
        let others = others(&self.api, room, bot).await?;
        if is_direct(&self.dir, room) {
            // Two people are not enough: the one the room is with may have left and somebody else come.
            let peers = peers(&self.dir, room);
            let exposed = others.len() > 1 || (!peers.is_empty() && !others.is_subset(&peers));
            return Ok(if exposed { Audience::Exposed } else { Audience::Direct });
        }
        if others.len() > 1 || crate::groups::Groups::load(&self.dir).is_allowed(&chat_key(room)) {
            remember_group(&self.dir, room);
            return Ok(Audience::Group);
        }
        Ok(Audience::Direct)
    }

    /// Records who a direct room is with, at the first private message in it.
    fn remember_peer(&self, room: &str, user: &str) {
        let mut state = MatrixState::load(&self.dir);
        if state.peers.contains_key(room) {
            return;
        }
        state.peers.insert(room.to_string(), user.to_string());
        if let Err(err) = state.save(&self.dir) {
            eprintln!("ragon chat: Matrix: could not save matrix-state.json: {err}");
        }
    }

    /// Leaves a direct conversation somebody else was invited to.
    async fn leave_exposed(&self, room: &str) {
        let line = "This room was a direct conversation with Ragon, so it cannot become a group, and Ragon is leaving it. Create a new room and invite everyone, with Ragon, before the first message.";
        let _ = self.api.send(room, json!({ "msgtype": "m.notice", "body": line })).await;
        self.api.leave(room).await;
    }

    /// One event of a group (GR-3, GR-4): a tag, `/stop` in a tag, or a reaction to an approval. The hub
    /// decides whether the group is allowed and what the sender may do; nothing else is read or kept.
    /// Edits, notices (what bots send) and the text a reply quotes are never read.
    async fn group_event(&self, room: &str, event: &Value, bot: &str) {
        let Some(sender) = event["sender"].as_str().filter(|sender| *sender != bot && !sender.is_empty()) else { return };
        let (chat, sender) = (chat_key(room), sender.to_string());
        let content = &event["content"];
        let relation = &content["m.relates_to"];
        match event["type"].as_str() {
            Some("m.reaction") => {
                let target = relation["event_id"].as_str().unwrap_or_default();
                let Some((approval, options)) = self.posted.lock().await.get(target).cloned() else { return };
                if let Some(choice) = reaction_choice(relation["key"].as_str().unwrap_or_default(), options)
                    && !crate::hub::is_node_pair_nonce(&approval)
                {
                    let _ = self.hub.send(Inbound::GroupAnswer { chat, sender, approval, choice });
                }
            }
            Some("m.room.message") if relation["rel_type"] != "m.replace" => {
                let file = match content["msgtype"].as_str() {
                    Some("m.text") => false,
                    Some("m.image" | "m.file" | "m.audio" | "m.video") => true,
                    _ => return,
                };
                let mentioned = content.pointer("/m.mentions/user_ids").and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|id| id == bot));
                if !mentioned && !self.answers_the_bot(room, relation, bot).await {
                    return;
                }
                let body = if file { media_of(content).2 } else { without_reply_fallback(content["body"].as_str().unwrap_or_default()) };
                let mut text = without_bot_name(&body, bot).to_string();
                if text.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case("/stop")) {
                    let _ = self.hub.send(Inbound::GroupStop { chat, sender });
                    return;
                }
                if text.is_empty() {
                    return;
                }
                if file {
                    text.push_str("\n\n[left out, not read: attachments]");
                }
                let _ = self.hub.send(Inbound::Group { chat, sender, tagged: true, text });
            }
            _ => {}
        }
    }

    /// Whether a message replies to one of the bot's own (GR-3), for clients that do not mention the
    /// person they answer. Asked only in an allowed group. A thread's fallback relation is no reply.
    async fn answers_the_bot(&self, room: &str, relation: &Value, bot: &str) -> bool {
        let Some(target) = relation.pointer("/m.in_reply_to/event_id").and_then(Value::as_str) else { return false };
        if relation["is_falling_back"] == true || !crate::groups::Groups::load(&self.dir).is_allowed(&chat_key(room)) {
            return false;
        }
        let path = format!("/_matrix/client/v3/rooms/{}/event/{}", encode(room), encode(target));
        match self.api.request(reqwest::Method::GET, &path, None, Duration::from_secs(10)).await {
            Ok(answered) => answered["sender"] == bot,
            Err(err) => {
                eprintln!("ragon chat: Matrix: could not read the message a reply answers: {err}");
                false
            }
        }
    }

    async fn refuse_encrypted(&self, room: &str) {
        let _ = self
            .api
            .send(
                room,
                json!({ "msgtype": "m.notice", "body": "This room is encrypted, and Ragon does not read encrypted rooms. Use the direct chat Ragon opened with you." }),
            )
            .await;
        self.api.leave(room).await;
    }
}

#[derive(Default)]
struct Typing {
    last: HashMap<String, Instant>,
}

pub struct Renderer {
    pub api: MatrixApi,
    pub user_id: String,
    dir: PathBuf,
    posted: Posted,
    typing: Mutex<Typing>,
    groups: bool,
}

impl Renderer {
    pub async fn run(self, mut outbound: mpsc::UnboundedReceiver<Outbound>) {
        while let Some(out) = outbound.recv().await {
            self.render(out).await;
        }
    }

    /// Sets whether the bot stays in group rooms, as [`Syncer::with_groups`].
    #[must_use]
    pub fn with_groups(mut self, groups: bool) -> Renderer {
        self.groups = groups;
        self
    }

    /// Sends one message. With groups on the bot can still be in a direct room while somebody is invited
    /// to it, so right before each message the homeserver is asked who reads the room: what is private
    /// goes to the person the room is with, and to nobody when that cannot be told. A group's own output
    /// goes to the group.
    async fn deliver(&self, room: &str, content: Value) -> Result<String, MatrixError> {
        if self.groups && !MatrixState::load(&self.dir).groups.contains(room) {
            let readers = others(&self.api, room, &self.user_id).await;
            let peers = peers(&self.dir, room);
            if !readers.as_ref().is_ok_and(|readers| readers.len() == 1 && readers.is_subset(&peers)) {
                let why = readers.err().map_or("somebody else is in it or invited".to_string(), |err| err.to_string());
                eprintln!("ragon chat: Matrix: a private message was not sent to {room}: {why}");
                return Err(MatrixError { errcode: NOT_PRIVATE.to_string(), error: "the room is not private".to_string() });
            }
        }
        self.api.send(room, content).await
    }

    fn formatted(markdown: &str, msgtype: &str) -> Value {
        json!({ "msgtype": msgtype, "body": markdown, "format": "org.matrix.custom.html", "formatted_body": render::to_html(markdown) })
    }


    pub async fn render(&self, out: Outbound) {
        let Some(room) = room_of(out.chat()).map(str::to_string) else { return };
        match out {
            Outbound::Draft { .. } => {
                let mut typing = self.typing.lock().await;
                if typing.last.get(&room).is_none_or(|at| at.elapsed() >= TYPING_RENEW) {
                    typing.last.insert(room.clone(), Instant::now());
                    self.api.typing(&room, &self.user_id, true).await;
                }
            }
            Outbound::WecomCallback { .. } => {},
            Outbound::TurnEnded { .. } => {
                self.typing.lock().await.last.remove(&room);
                self.api.typing(&room, &self.user_id, false).await;
            }
            Outbound::Message { markdown, .. } => {
                for part in render::split(&markdown, MESSAGE_LIMIT) {
                    if let Err(err) = self.deliver(&room, Self::formatted(&part, "m.text")).await {
                        if err.errcode == NOT_PRIVATE {
                            break;
                        }
                        eprintln!("ragon chat: Matrix refused an answer: {err}");
                    }
                }
            }
            Outbound::Notice { text, .. } => {
                let _ = self.deliver(&room, json!({ "msgtype": "m.notice", "body": text })).await;
            }
            Outbound::NodePairApproval { identity, id, text, .. } => {
                if private_pairing_room(&self.api, &self.dir, &self.user_id, &room, Some(&identity)).await {
                    let body = format!("{text}\n\nReact ✅ to approve.");
                    if let Ok(event) = self.deliver(&room, Self::formatted(&body, "m.text")).await {
                        self.posted.lock().await.insert(event, (id, 1));
                    }
                }
            }
            Outbound::Approval { id, text, options, .. } => {
                let mut body = text;
                if options.len() == 2 {
                    body.push_str(&format!("\n\nReact ✅ to {} or ❌ to decline, or reply yes or no.", options[0].to_lowercase()));
                } else {
                    let list: Vec<String> = options.iter().enumerate().map(|(n, o)| format!("{}. {o}", n + 1)).collect();
                    body.push_str(&format!("\n\nReply with a number:\n{}", list.join("\n")));
                }
                if let Ok(event) = self.deliver(&room, Self::formatted(&body, "m.text")).await {
                    self.posted.lock().await.insert(event, (id, options.len()));
                }
            }
            Outbound::ApprovalClosed { id, outcome, .. } => {
                self.posted.lock().await.retain(|_, (approval, _)| *approval != id);
                if !crate::hub::is_node_pair_nonce(&id) || private_pairing_room(&self.api, &self.dir, &self.user_id, &room, None).await {
                    let _ = self.deliver(&room, json!({ "msgtype": "m.notice", "body": outcome })).await;
                }
            }
            // Matrix rooms here are not split into threads (MOONSHOT §6): nothing to rename.
            Outbound::ThreadNamed { .. } | Outbound::RepoNotice { .. } | Outbound::RepoTypedRefusal { .. } => {}
            Outbound::File { name, bytes, .. } => {
                let size = bytes.len();
                let sent = match self.api.upload(&name, bytes).await {
                    Ok(uri) => self.deliver(&room, json!({ "msgtype": "m.file", "body": name, "filename": name, "url": uri, "info": { "size": size } })).await.map(|_| ()),
                    Err(err) => Err(err),
                };
                if let Err(err) = sent {
                    let _ = self.deliver(&room, json!({ "msgtype": "m.notice", "body": format!("The homeserver refused {name}: {}", err.error) })).await;
                }
            }
        }
    }
}

/// Starts both halves. Fails when the homeserver does not know the bot's token (`whoami`).
pub async fn start(
    config: &MatrixConfig,
    dir: PathBuf,
    hub: mpsc::UnboundedSender<Inbound>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    accounts: bool,
    groups: bool,
) -> Result<(), MatrixError> {
    let ca = (!config.ca_file.is_empty()).then(|| Path::new(&config.ca_file));
    let api = MatrixApi::trusted(&config.homeserver, &config.access_token, ca)?;
    start_client(api, config, dir, hub, outbound, accounts, groups).await.map(|_| ())
}

pub(crate) async fn start_client(
    api: MatrixApi,
    config: &MatrixConfig,
    dir: PathBuf,
    hub: mpsc::UnboundedSender<Inbound>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    accounts: bool,
    groups: bool,
) -> Result<tokio::task::JoinHandle<()>, MatrixError> {
    let identity = api.request(reqwest::Method::GET, "/_matrix/client/v3/account/whoami", None, Duration::from_secs(30)).await?;
    if identity["user_id"].as_str() != Some(config.user_id.as_str()) {
        return Err(MatrixError { errcode: "M_FORBIDDEN".into(), error: "Matrix bot identity differs from its configuration".into() });
    }
    let posted: Posted = Arc::default();
    let renderer = Renderer { api: api.clone(), user_id: config.user_id.clone(), dir: dir.clone(), posted: posted.clone(), typing: Mutex::default(), groups };
    tokio::spawn(renderer.run(outbound));
    Ok(tokio::spawn(Syncer { api, dir, hub, posted, accounts, groups }.run()))
}

/// For tests: a syncer and a renderer sharing their approval map.
pub fn pair_for_tests(api: MatrixApi, dir: PathBuf, user_id: &str, hub: mpsc::UnboundedSender<Inbound>) -> (Syncer, Renderer) {
    let posted: Posted = Arc::default();
    let renderer = Renderer { api: api.clone(), user_id: user_id.to_string(), dir: dir.clone(), posted: posted.clone(), typing: Mutex::default(), groups: false };
    (Syncer { api, dir, hub, posted, accounts: true, groups: false }, renderer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_is_for_this_machine_only() {
        for ok in ["http://127.0.0.1:6167", "http://localhost:6167/", "http://[::1]:6167", "https://node.example:8448"] {
            assert!(MatrixApi::trusted(ok, "t", None).is_ok(), "{ok}");
        }
        for bad in ["http://node.example:8448", "http://10.0.0.2:6167", "http://127.0.0.1.evil.example", "http://127.0.0.1@evil.example", "ftp://x", "node.example"] {
            assert_eq!(MatrixApi::trusted(bad, "t", None).err().map(|e| e.errcode), Some("M_UNTRUSTED".to_string()), "{bad}");
        }
    }

    #[test]
    fn a_pinned_ca_must_be_a_readable_pem() {
        let dir = std::env::temp_dir().join(format!("ragon-matrix-ca-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let junk = dir.join("junk.pem");
        std::fs::write(&junk, "not a certificate").unwrap();
        for path in [junk, dir.join("missing.pem")] {
            let err = MatrixApi::trusted("https://node.example:8448", "t", Some(&path)).err().unwrap();
            assert_eq!(err.errcode, "M_UNTRUSTED");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(encode("!abc:host.ts.net"), "%21abc%3Ahost.ts.net");
        assert_eq!(encode("@owner:x"), "%40owner%3Ax");
    }

    #[test]
    fn reply_fallbacks_are_dropped() {
        assert_eq!(without_reply_fallback("> <@a:b> earlier\n> more\n\nyes"), "yes");
        assert_eq!(without_reply_fallback("plain"), "plain");
    }

    #[test]
    fn the_bots_name_is_taken_off_the_front_only() {
        let bot = "@ragon:node.example";
        for said in ["@ragon:node.example: hello", "@ragon:node.example hello", "Ragon, hello", "@ragon hello", "  ragon: hello "] {
            assert_eq!(without_bot_name(said, bot), "hello", "{said}");
        }
        assert_eq!(without_bot_name("ragon", bot), "");
        for kept in ["ragons hello", "ask @ragon hello", "@ragon:other.example hello", "라곤 안녕", "é"] {
            assert_eq!(without_bot_name(kept, bot), kept);
        }
    }

    #[test]
    fn reactions_map_to_approve_and_decline() {
        assert_eq!(reaction_choice("✅", 2), Some(0));
        assert_eq!(reaction_choice("👍\u{fe0f}", 2), Some(0));
        assert_eq!(reaction_choice("❌", 3), Some(2));
        assert_eq!(reaction_choice("🎉", 2), None);
    }
}
