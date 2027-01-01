//! The Matrix adapter (RAGON_CHAT §5): the private messenger. The homeserver runs on this
//! machine, and the phone reaches it over the node's private overlay.
//!
//! The adapter is the bot account `@ragon:<server name>`. It opens an unencrypted direct room
//! with each allowed user (everything is on this machine, so end-to-end encryption would protect
//! only against the machine that reads every message to answer it: §5.4), accepts invites from
//! allowed users only, leaves encrypted rooms and, unless the owner turned groups on (`[chat]
//! matrix_groups`: then a tag in an allowed room is read), rooms with a third member, long-polls `/sync`,
//! shows "typing" while a turn runs, and answers approvals from ✅/❌ reactions or a `yes`/`no`
//! reply (the hub reads the replies).

pub use crate::matrix_node::AWAITING_SETUP;
use std::collections::BTreeMap;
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
use crate::telegram::json_up_to;
use crate::telegram::read_up_to;

/// The bridge splits Matrix messages here (an event may be 64 KB in all).
pub const MESSAGE_LIMIT: usize = 16_000;
const SYNC_TIMEOUT_MS: u64 = 30_000;
/// What is asked for of a room's timeline.
const TIMELINE: [&str; 4] = ["m.room.message", "m.reaction", "m.room.encryption", "m.room.member"];
/// The newest events of a room that one sync brings.
const TIMELINE_LIMIT: usize = 50;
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

/// The most of one homeserver reply that is read. A first sync names every member of every room, so
/// it is far above the other messengers' limit.
const JSON_LIMIT: u64 = 64 * 1024 * 1024;

fn oversized() -> MatrixError {
    MatrixError { errcode: "M_UNKNOWN".to_string(), error: "the homeserver's reply is larger than the bridge reads".to_string() }
}

/// The image type a file name stands for; JPEG when it names none.
fn image_mime(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "image/jpeg",
    }
}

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
                let declared = content.pointer("/info/mimetype").and_then(Value::as_str);
                // A picture is known downstream by its type alone, so an `m.image` must have an image one.
                let mime = match declared {
                    Some(mime) if msgtype != "m.image" || mime.starts_with("image/") => mime,
                    _ if msgtype == "m.image" => image_mime(&name),
                    _ => "application/octet-stream",
                }
                .to_string();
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
    /// Random for each client: the homeserver drops a send whose transaction id the token has used,
    /// and a rebound or restarted bridge counts from zero again.
    instance: String,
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
        Ok(MatrixApi { base, token: token.to_string(), http, instance: ragon_web_server::auth::random_hex(8), txn: Arc::default() })
    }

    /// One request; `M_LIMIT_EXCEEDED` is waited out and retried, up to three times.
    pub async fn request(&self, method: reqwest::Method, path: &str, body: Option<Value>, timeout: Duration) -> Result<Value, MatrixError> {
        self.request_checked(method, path, body, timeout, || true).await
    }

    async fn request_checked(&self, method: reqwest::Method, path: &str, body: Option<Value>, timeout: Duration, allowed: impl Fn() -> bool) -> Result<Value, MatrixError> {
        self.request_sized(method, path, body, timeout, allowed, JSON_LIMIT).await.map(|(value, _)| value)
    }

    async fn request_sized(&self, method: reqwest::Method, path: &str, body: Option<Value>, timeout: Duration, allowed: impl Fn() -> bool, limit: u64) -> Result<(Value, u64), MatrixError> {
        for _ in 0..4 {
            let mut request = self.http.request(method.clone(), format!("{}{path}", self.base)).bearer_auth(&self.token).timeout(timeout);
            if let Some(body) = &body {
                request = request.json(body);
            }
            let failed = |err: reqwest::Error| MatrixError { errcode: "M_UNREACHABLE".to_string(), error: err.without_url().to_string() };
            if !allowed() {
                return Err(report_scope_changed());
            }
            let response = request.send().await.map_err(failed)?;
            let status = response.status();
            let bytes = read_up_to(response, limit).await.unwrap_or_else(|_| Some(Vec::new())).ok_or_else(oversized)?;
            let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            if status.is_success() {
                return Ok((value, bytes.len() as u64));
            }
            let errcode = value.get("errcode").and_then(Value::as_str).unwrap_or("M_UNKNOWN").to_string();
            // A server error may pass, whatever it calls itself.
            if status.is_server_error() && errcode != "M_LIMIT_EXCEEDED" {
                let why = value.get("error").and_then(Value::as_str).unwrap_or_default();
                return Err(MatrixError { errcode: "M_UNKNOWN".to_string(), error: format!("{errcode} {why}") });
            }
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
        let value = json_up_to(response, JSON_LIMIT).await.ok_or_else(oversized)?;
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
                return read_up_to(response, MEDIA_LIMIT)
                    .await
                    .map_err(|err| failed(err.without_url().to_string()))?
                    .ok_or_else(|| failed("the file is larger than the bridge takes".to_string()));
            }
        }
        Err(failed("the homeserver did not give the file".to_string()))
    }

    pub async fn send(&self, room: &str, content: Value) -> Result<String, MatrixError> {
        self.send_checked(room, content, || true).await
    }

    async fn send_checked(&self, room: &str, content: Value, allowed: impl Fn() -> bool) -> Result<String, MatrixError> {
        let txn = format!("lc{}-{}", self.instance, self.txn.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let path = format!("/_matrix/client/v3/rooms/{}/send/m.room.message/{txn}", encode(room));
        let answer = self.request_checked(reqwest::Method::PUT, &path, Some(content), Self::short(), allowed).await?;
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
        let body = json!({ "is_direct": true, "preset": "private_chat", "invite": [user], "name": "Ragon",
            "initial_state": [{ "type": HISTORY, "state_key": "", "content": { "history_visibility": "invited" } }] });
        let answer = self.request(reqwest::Method::POST, "/_matrix/client/v3/createRoom", Some(body), Self::short()).await?;
        answer.get("room_id").and_then(Value::as_str).map(str::to_string).ok_or(MatrixError { errcode: "M_UNKNOWN".to_string(), error: "no room id".to_string() })
    }

    pub async fn sync(&self, since: Option<&str>) -> Result<Value, MatrixError> {
        self.sync_part(since, &["m.room.member", "m.room.encryption"], TIMELINE_LIMIT, None).await
    }

    /// One sync with these kinds of room state and at most `limit` events of each room's timeline, of
    /// every room or of `rooms` alone.
    async fn sync_part(&self, since: Option<&str>, state: &[&str], limit: usize, rooms: Option<&[&str]>) -> Result<Value, MatrixError> {
        let types = if limit == 0 { &[][..] } else { &TIMELINE[..] };
        let mut filter = json!({
            "presence": { "not_types": ["*"] },
            "account_data": { "not_types": ["*"] },
            "room": {
                "timeline": { "types": types, "limit": limit },
                "state": { "types": state },
                "ephemeral": { "not_types": ["*"] },
                "account_data": { "not_types": ["*"] },
            },
        });
        if let Some(rooms) = rooms {
            filter["room"]["rooms"] = json!(rooms);
        }
        let mut path = format!("/_matrix/client/v3/sync?timeout={SYNC_TIMEOUT_MS}&filter={}", encode(&filter.to_string()));
        if rooms.is_some() {
            // Answered at once, also when these rooms have nothing new.
            path.push_str("&full_state=true");
        }
        if let Some(since) = since {
            path.push_str(&format!("&since={}", encode(since)));
        }
        self.request(reqwest::Method::GET, &path, None, Duration::from_millis(SYNC_TIMEOUT_MS + 30_000)).await
    }

    /// One page of the events of `room` after the sync `since` and before the token `from`, newest
    /// first, and the token for the page before it. An answer without a list of events is an error.
    async fn missed(&self, room: &str, since: &str, from: &str, limit: usize, budget: u64) -> Result<(Vec<Value>, Option<String>, u64), MatrixError> {
        let filter = encode(&json!({ "types": TIMELINE }).to_string());
        let path = format!("/_matrix/client/v3/rooms/{}/messages?dir=b&from={}&to={}&limit={limit}&filter={filter}", encode(room), encode(from), encode(since));
        let (mut answer, bytes) = self.request_sized(reqwest::Method::GET, &path, None, Self::short(), || true, budget).await?;
        let Some(chunk) = answer.get_mut("chunk").and_then(Value::as_array_mut).map(std::mem::take) else {
            return Err(MatrixError { errcode: "M_UNKNOWN".to_string(), error: "the homeserver's page of messages is not whole".to_string() });
        };
        Ok((chunk, answer.get("end").and_then(Value::as_str).map(str::to_string), bytes))
    }

    async fn joined_rooms(&self) -> Result<Vec<String>, MatrixError> {
        let answer = self.request(reqwest::Method::GET, "/_matrix/client/v3/joined_rooms", None, Self::short()).await?;
        let rooms = answer.get("joined_rooms").and_then(Value::as_array);
        let rooms = rooms.ok_or_else(|| MatrixError { errcode: "M_UNKNOWN".to_string(), error: "the homeserver did not name the bot's rooms".to_string() })?;
        Ok(rooms.iter().filter_map(Value::as_str).map(str::to_string).collect())
    }
}

/// Asks again a few times when the failure may pass; `wait` is the next pause, and grows.
async fn insist<T, F: Future<Output = Result<T, MatrixError>>>(wait: &mut Duration, ask: impl Fn() -> F) -> Result<T, MatrixError> {
    loop {
        match ask().await {
            Err(err) if matches!(err.errcode.as_str(), "M_UNREACHABLE" | "M_UNKNOWN" | "M_LIMIT_EXCEEDED") && err != oversized() && *wait <= Duration::from_secs(8) => {
                tokio::time::sleep(*wait).await;
                *wait *= 2;
            }
            done => return done,
        }
    }
}

/// Events delivered by recovery can appear again on a retry or overlap the next cursor.
#[derive(Default)]
struct RecoveryIds {
    // True if first seen since the current cursor. Once that cursor moves, the entries
    // inherited from the preceding cursor cannot overlap the new one.
    ids: BTreeMap<String, bool>,
    bytes: usize,
}

impl RecoveryIds {
    const MAX_IDS: usize = 16_384;
    const MAX_BYTES: usize = 4 * 1024 * 1024;

    fn filter(&self, events: &mut Vec<Value>) {
        events.retain(|event| event["event_id"].as_str().is_none_or(|id| !self.ids.contains_key(id)));
    }

    /// Check room capacity before dispatch so a retry can suppress every ID just delivered.
    fn remember_room(&mut self, data: &mut Value) -> Result<(), MatrixError> {
        let Some(events) = data.pointer_mut("/timeline/events").and_then(Value::as_array_mut) else { return Ok(()) };
        self.filter(events);
        let mut ids = BTreeSet::new();
        let mut bytes = self.bytes;
        for id in events.iter().filter_map(|event| event["event_id"].as_str()) {
            if ids.insert(id) {
                bytes += id.len();
                if self.ids.len() + ids.len() > Self::MAX_IDS || bytes > Self::MAX_BYTES {
                    return Err(MatrixError { errcode: "M_UNKNOWN".into(), error: "Matrix recovery has too many event IDs to retain".into() });
                }
            }
        }
        self.ids.extend(ids.into_iter().map(|id| (id.to_string(), true)));
        self.bytes = bytes;
        Ok(())
    }

    fn advanced(&mut self) {
        self.ids.retain(|id, current| {
            if std::mem::take(current) {
                true
            } else {
                self.bytes -= id.len();
                false
            }
        });
    }

    fn leave_out(&self, body: &mut Value) {
        let Some(joined) = body.pointer_mut("/rooms/join").and_then(Value::as_object_mut).filter(|_| !self.ids.is_empty()) else { return };
        for data in joined.values_mut() {
            if let Some(events) = data.pointer_mut("/timeline/events").and_then(Value::as_array_mut) {
                self.filter(events);
            }
        }
    }
}

/// Marks a room whose timeline leaves events out: somebody may have come in with them. The mark is an
/// event not the bot's own, so `handle` asks the homeserver who can read the room.
fn mark_unseen(data: &mut Value) {
    let unseen = json!({ "type": "m.room.member" });
    match data.pointer_mut("/state/events").and_then(Value::as_array_mut) {
        Some(events) => events.push(unseen),
        None => data["state"] = json!({ "events": [unseen] }),
    }
}

fn prepend_history(data: &mut Value, mut older: Vec<Value>) {
    if let Some(newest) = data.pointer_mut("/timeline/events").and_then(Value::as_array_mut) {
        older.append(newest);
    }
    data["timeline"]["events"] = Value::Array(older);
}

fn is_limited(data: &Value) -> bool {
    data.pointer("/timeline/limited") == Some(&Value::Bool(true))
}

/// The room setting that says who may read messages from before they came.
const HISTORY: &str = "m.room.history_visibility";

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

/// The approval a reaction answers: ✅ or 👍 approves (the first option of two), ❌ or 👎 declines (the
/// last). Of a list of choices ✅ names none.
fn reaction_choice(key: &str, options: usize) -> Option<usize> {
    let key = key.trim_end_matches('\u{fe0f}');
    match key {
        "✅" | "👍" | "✔" if options == 2 => Some(0),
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
    matches!(private_reader(api, dir, bot, room).await, Ok(Some(reader)) if reader == identity)
}

/// Who can read what is said in a room, from its whole state.
struct Readers {
    /// Everybody besides the bot who is in the room or invited to it.
    people: BTreeSet<String>,
    /// Whether someone can come in uninvited.
    open: bool,
    /// Whether people who come later can read what was said before.
    history: bool,
    /// Whether somebody besides the bot was in the room and is gone.
    former: bool,
}

/// Asks the homeserver who can read `room`. An answer that does not say all of it is an error.
async fn readers(api: &MatrixApi, room: &str, bot: &str) -> Result<Readers, MatrixError> {
    let unknown = || MatrixError { errcode: "M_UNKNOWN".to_string(), error: "the homeserver did not say who can read the room".to_string() };
    let answer = api.request(reqwest::Method::GET, &format!("/_matrix/client/v3/rooms/{}/state", encode(room)), None, Duration::from_secs(10)).await?;
    let state = answer.as_array().ok_or_else(unknown)?;
    let setting = |kind: &str, key: &str| state.iter().find(|event| event["type"] == kind && event["state_key"] == "").and_then(|event| event["content"][key].as_str());
    let mut people = BTreeSet::new();
    let mut former = false;
    for event in state.iter().filter(|event| event["type"] == "m.room.member") {
        if !matches!(event["content"]["membership"].as_str(), Some("leave" | "ban" | "knock")) {
            people.insert(event["state_key"].as_str().ok_or_else(unknown)?.to_string());
        } else {
            former |= event["state_key"] != bot;
        }
    }
    if !people.remove(bot) {
        return Err(unknown());
    }
    let open = !matches!(setting("m.room.join_rules", "join_rule").ok_or_else(unknown)?, "invite" | "knock" | "private");
    Ok(Readers { people, open, history: !matches!(setting(HISTORY, "history_visibility"), Some("invited" | "joined")), former })
}

/// Makes what is said in `room` from now on unreadable for people who come later. False: the bot may not.
async fn close_history(api: &MatrixApi, room: &str) -> Result<bool, MatrixError> {
    let path = format!("/_matrix/client/v3/rooms/{}/state/{HISTORY}", encode(room));
    match api.request(reqwest::Method::PUT, &path, Some(json!({ "history_visibility": "invited" })), Duration::from_secs(10)).await {
        Ok(_) => Ok(true),
        Err(err) if err.errcode == "M_FORBIDDEN" => Ok(false),
        Err(err) => Err(err),
    }
}

/// The people a direct room is with: whose room the bridge opened, whose pairing is bound to it, and
/// who first wrote in it.
fn peers(dir: &Path, room: &str) -> BTreeSet<String> {
    let state = MatrixState::load(dir);
    let mut peers: BTreeSet<String> = state.rooms.iter().filter(|(_, direct)| *direct == room).map(|(user, _)| user.clone()).collect();
    peers.extend(state.peers.get(room).cloned());
    let chat = chat_key(room);
    peers.extend(crate::bindings::Bindings::load(dir).for_kind("matrix").filter(|(_, binding)| binding.chat == chat).map(|(user, _)| user.to_string()));
    peers
}

/// Whether `room` is somebody's direct chat with the bot, now or earlier: its thread, approvals and
/// notices are that person's, so it never becomes a group.
pub(crate) fn is_direct(dir: &Path, room: &str) -> bool {
    !MatrixState::load(dir).groups.contains(room) && (!peers(dir, room).is_empty() || crate::store::Threads::load(dir).chats.contains_key(&chat_key(room)))
}

/// Whether `room` is a group: one that had other readers, or one the owner allowed.
fn is_group(dir: &Path, room: &str) -> bool {
    MatrixState::load(dir).groups.contains(room) || (crate::groups::Groups::load(dir).is_allowed(&chat_key(room)) && !is_direct(dir, room))
}

/// The one person who can read what the bot says in the direct chat `room`: allowed, and the person
/// the chat is with. None: somebody else can read it too, or could later.
async fn private_reader(api: &MatrixApi, dir: &Path, bot: &str, room: &str) -> Result<Option<String>, MatrixError> {
    let readers = readers(api, room, bot).await?;
    let allowed = MatrixConfig::load(dir).map(|config| config.allowed).unwrap_or_default();
    let mut peers = peers(dir, room);
    // An older direct chat names nobody. It is the one allowed person's when they and the bot are
    // all the room has had, and that is recorded.
    let older = peers.is_empty() && is_direct(dir, room) && !readers.former;
    if older {
        peers.extend(readers.people.first().cloned());
    }
    let private = !readers.open && readers.people.len() == 1 && readers.people.iter().all(|user| peers.contains(user) && allowed.contains(user));
    if !private || (readers.history && !close_history(api, room).await?) {
        return Ok(None);
    }
    let person = readers.people.into_iter().next();
    if let Some(person) = person.as_ref().filter(|_| older) {
        let saved = MatrixState::update(dir, |state| state.peers.insert(room.to_string(), person.clone()).as_ref() != Some(person));
        if let Err(err) = saved {
            eprintln!("ragon chat: Matrix: could not save matrix-state.json: {err}");
        }
    }
    Ok(person)
}

/// Who a room's new events are from and for.
enum Audience {
    /// This person and the bot alone.
    Direct(String),
    Group,
    /// Not private; the text says why. A direct chat, or any room with groups off.
    Exposed(&'static str),
}

const ONE_TO_ONE: &str = "Ragon talks one to one only, so it is leaving this room.";
const OTHERS_HERE: &str = "This room is somebody's direct chat with Ragon, so Ragon leaves it now that others are here. Start a new direct chat with it, and invite it to another room for the group.";
const UNKNOWN_OWNER: &str = "This direct chat is from before an update, and Ragon cannot tell for certain whose it is, so it leaves. Start a new direct chat with it.";
const LATER_READERS: &str = "People who join this room later could read what is said here, so Ragon is leaving it. Write to it in the direct chat it opened with you.";

const LIKE_A_GROUP: &str = "People who join this room later could read what is said here, so Ragon treats it as a group and reads only messages that mention it. For a private answer, write in the direct chat it opened with you.";

/// The timeline since the bot joined: what people wrote before is not for it.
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
    /// The node root supplied only by the supervisor.
    node_root: Option<PathBuf>,
    /// Whether the node has accounts: then a sender also needs a binding (`ragon pair matrix`).
    accounts: bool,
    /// `[features] messenger_groups` and `[chat] matrix_groups`, both true: the bot stays in rooms
    /// with more than one person and answers in those the owner allowed (default: it leaves them).
    groups: bool,
    /// When this bridge started: what was sent before it is not acted on (RAGON_CHAT §5.4).
    since_ms: u64,
}

/// Whether the homeserver took the event before `since_ms`; one without a time is not held back.
fn sent_before(event: &Value, since_ms: u64) -> bool {
    event.get("origin_server_ts").and_then(Value::as_u64).is_some_and(|sent| sent < since_ms)
}

/// The bridge's start: taken at this process's first try to start Matrix, and kept by the retries.
static STARTED_MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

/// A room message's own words without the bot's name, when it addresses the bot (MESSENGER_GROUPS
/// GR-3): its `m.mentions` names the bot (a reply to the bot names it too), or, from a client that
/// sends none, its text has the bot's whole id.
fn tagged_text(content: &Value, bot: &str) -> Option<String> {
    let body = without_reply_fallback(content.get("body").and_then(Value::as_str).unwrap_or_default());
    let mentioned = match content.get("m.mentions") {
        Some(mentions) => mentions.get("user_ids").and_then(Value::as_array).is_some_and(|users| users.iter().any(|user| user.as_str() == Some(bot))),
        None => body.split_whitespace().any(|word| word.trim_end_matches([':', ',']) == bot),
    };
    if !mentioned {
        return None;
    }
    // Clients write the mention as a link to the bot and put the link's words in the plain text.
    let link = format!("https://matrix.to/#/{bot}");
    let html = content.get("formatted_body").and_then(Value::as_str).unwrap_or_default();
    let shown = [link.clone(), format!("https://matrix.to/#/{}", encode(bot))]
        .iter()
        .find_map(|link| html.split_once(&format!("<a href=\"{link}\">"))?.1.split_once("</a>").map(|(name, _)| name.to_string()));
    let mut text = body;
    for name in shown.iter().flat_map(|name| [format!("[{name}]({link})"), name.clone()]).chain([format!("[{bot}]({link})"), bot.to_string()]) {
        if let Some((before, after)) = text.split_once(&name).filter(|_| !name.is_empty()) {
            text = format!("{} {}", before.trim_end(), after.strip_prefix([':', ',']).unwrap_or(after).trim_start());
            break;
        }
    }
    Some(text.trim().to_string())
}

impl Syncer {
    /// Sets whether the node has accounts (default: yes).
    #[must_use]
    pub fn with_accounts(mut self, accounts: bool) -> Syncer {
        self.accounts = accounts;
        self
    }

    /// Sets whether the bot stays in rooms with more than one person (default: no).
    #[must_use]
    pub fn with_groups(mut self, groups: bool) -> Syncer {
        self.groups = groups;
        self
    }

    /// What `room` is, asked of the homeserver before anything in it is read, bound or answered.
    async fn audience(&self, config: &MatrixConfig, room: &str) -> Result<Audience, MatrixError> {
        let mut readers = readers(&self.api, room, &config.user_id).await?;
        let peers = peers(&self.dir, room);
        let direct = is_direct(&self.dir, room);
        // An older direct chat names nobody: whose it is, is known only when an allowed person and
        // the bot are all the room has had.
        let only_one_ever = !readers.former && readers.people.len() == 1 && readers.people.iter().all(|user| config.allowed.contains(user));
        let unnamed = peers.is_empty() && (!direct || only_one_ever);
        if readers.people.len() > 1 || !(unnamed || readers.people.is_subset(&peers)) {
            let why = if direct && peers.is_empty() && readers.people.len() == 1 {
                UNKNOWN_OWNER
            } else if self.groups {
                OTHERS_HERE
            } else {
                ONE_TO_ONE
            };
            return Ok(self.shared(room, direct, why));
        }
        // The bot is alone: there is nobody to read or answer.
        let Some(person) = readers.people.pop_first() else { return Ok(Audience::Direct(String::new())) };
        if readers.open || (readers.history && config.allowed.contains(&person) && !close_history(&self.api, room).await?) {
            let audience = self.shared(room, direct, LATER_READERS);
            if matches!(audience, Audience::Group) {
                let _ = self.api.send(room, json!({ "msgtype": "m.notice", "body": LIKE_A_GROUP })).await;
            }
            return Ok(audience);
        }
        Ok(Audience::Direct(person))
    }

    /// A room with other readers: a group with groups on, unless it is somebody's direct chat.
    fn shared(&self, room: &str, direct: bool, why: &'static str) -> Audience {
        if direct || !self.groups {
            return Audience::Exposed(why);
        }
        self.remember(|state| state.groups.insert(room.to_string()));
        Audience::Group
    }

    /// Changes the state file when `change` says it did something.
    fn remember(&self, change: impl FnOnce(&mut MatrixState) -> bool) {
        if let Err(err) = MatrixState::update(&self.dir, change) {
            eprintln!("ragon chat: Matrix: could not save matrix-state.json: {err}");
        }
    }

    /// A group's new events for the hub, which decides whether the room is allowed and what role a
    /// sender has. Only a tag, `/stop` to the bot and a reaction on an approval are read: no other
    /// message, no edit and no file.
    async fn group_events(&self, config: &MatrixConfig, room: &str, timeline: &[Value]) {
        for event in timeline {
            if sent_before(event, self.since_ms) {
                continue;
            }
            let Some(sender) = event.get("sender").and_then(Value::as_str).filter(|sender| *sender != config.user_id) else { continue };
            let (chat, sender) = (chat_key(room), sender.to_string());
            let content = &event["content"];
            match event.get("type").and_then(Value::as_str) {
                Some("m.room.message") => {
                    if content["msgtype"] != "m.text" || content.pointer("/m.relates_to/rel_type").and_then(Value::as_str) == Some("m.replace") {
                        continue;
                    }
                    let Some(text) = tagged_text(content, &config.user_id).filter(|text| !text.is_empty()) else { continue };
                    let _ = self.hub.send(if crate::hub::is_group_stop(&text) { Inbound::GroupStop { chat, sender } } else { Inbound::Group { chat, sender, tagged: true, text } });
                }
                Some("m.reaction") => {
                    if let Some((approval, choice)) = self.reacted(content).await {
                        let _ = self.hub.send(Inbound::GroupAnswer { chat, sender, approval, choice });
                    }
                }
                _ => {}
            }
        }
    }

    /// The approval a reaction answers, and the choice.
    async fn reacted(&self, content: &Value) -> Option<(String, usize)> {
        let target = content.pointer("/m.relates_to/event_id").and_then(Value::as_str)?;
        let key = content.pointer("/m.relates_to/key").and_then(Value::as_str)?;
        let (approval, options) = self.posted.lock().await.get(target).cloned()?;
        // The question about a node has one choice, which approves; every other last choice declines.
        let choice = if crate::hub::is_node_pair_nonce(&approval) { reaction_choice(key, 2).filter(|choice| *choice == 0) } else { reaction_choice(key, options) };
        Some((approval, choice?))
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
        let mut taken = RecoveryIds::default();
        loop {
            let Some(config) = MatrixConfig::load(&self.dir) else { return };
            let mut state = MatrixState::load(&self.dir);
            self.ensure_rooms(&config, &mut state).await;
            let since = state.next_batch.as_deref();
            let mut synced = self.api.sync(since).await;
            if synced.as_ref().is_err_and(|err| *err == oversized()) {
                synced = self.sync_smaller(&config, since, &mut taken).await;
            }
            match synced {
                Ok(mut body) => {
                    backoff = Duration::from_secs(1);
                    taken.leave_out(&mut body);
                    self.handle(&config, &body, since.is_none()).await;
                    if let Some(next) = body.get("next_batch").and_then(Value::as_str).filter(|next| Some(*next) != since) {
                        match MatrixState::update(&self.dir, |state| {
                            state.next_batch = Some(next.to_string());
                            true
                        }) {
                            Ok(()) => taken.advanced(),
                            Err(err) => eprintln!("ragon chat: Matrix: could not save the sync cursor: {err}"),
                        }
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

    /// The batch after `since` when the whole of it is larger than the bridge reads: without the
    /// member state, and if that is too large as well, with one event a room. Then each room's other
    /// events are asked for and handled room by room, so never more than one reply is held. Still too
    /// large, every room is synced by itself ([`Syncer::sync_each`]). Events in `taken` were handled.
    async fn sync_smaller(&self, config: &MatrixConfig, since: Option<&str>, taken: &mut RecoveryIds) -> Result<Value, MatrixError> {
        let state = ["m.room.encryption"];
        let mut synced = self.api.sync_part(since, &state, TIMELINE_LIMIT, None).await;
        let short = synced.as_ref().is_err_and(|err| *err == oversized());
        if short {
            synced = self.api.sync_part(since, &state, 1, None).await;
            if synced.as_ref().is_err_and(|err| *err == oversized()) {
                return self.sync_each(config, since, taken).await;
            }
        }
        let mut body = synced?;
        // On a first sync nothing old is answered, and who is in a room is not read from its state.
        let (Some(since), Some(joined)) = (since, body.pointer_mut("/rooms/join").and_then(Value::as_object_mut)) else { return Ok(body) };
        for (room, data) in joined.iter_mut().filter(|(_, data)| is_limited(data)) {
            mark_unseen(data);
            if let Some(before) = data.pointer("/timeline/prev_batch").and_then(Value::as_str).filter(|_| short) {
                let older = self.missed_events(room, since, before, false).await?;
                prepend_history(data, older);
                taken.remember_room(data)?;
                let mut part = json!({ "rooms": { "join": {} } });
                part["rooms"]["join"][room.as_str()] = data.take();
                self.handle(config, &part, false).await;
            }
        }
        // The rooms handled above are null now.
        joined.retain(|_, data| !data.is_null());
        Ok(body)
    }

    /// The batch after `since` one room at a time. A sync without any events gives the cursor and the
    /// invites first. Each room's own sync is later than that cursor, so the events it gave go
    /// into `taken`: neither the next batch nor another try of this one handles them again.
    async fn sync_each(&self, config: &MatrixConfig, since: Option<&str>, taken: &mut RecoveryIds) -> Result<Value, MatrixError> {
        let mut bare = self.api.sync_part(since, &[], 0, None).await;
        if bare.as_ref().is_err_and(|err| *err == oversized()) {
            eprintln!("ragon chat: Matrix: the new invites are larger than the bridge reads and are skipped");
            bare = self.api.sync_part(since, &[], 0, Some(&[])).await;
        }
        let mut body = bare?;
        // Asked for after the cursor: a room joined later comes with the next batch.
        let rooms = self.api.joined_rooms().await?;
        for room in &rooms {
            let only = [room.as_str()];
            let ask = |limit| async move {
                let part = self.api.sync_part(since, &["m.room.encryption"], limit, Some(&only)).await?;
                let broken = || MatrixError { errcode: "M_UNKNOWN".to_string(), error: "the homeserver's reply is not whole".to_string() };
                if part["next_batch"].is_string() { Ok(part) } else { Err(broken()) }
            };
            let mut synced = insist(&mut Duration::from_secs(1), || ask(TIMELINE_LIMIT)).await;
            let short = synced.as_ref().is_err_and(|err| *err == oversized());
            if short {
                synced = insist(&mut Duration::from_secs(1), || ask(1)).await;
            }
            let mut part = match synced {
                Ok(part) => part,
                // The homeserver is away or refuses the bot: the whole batch is asked for again.
                Err(err) if short || err.errcode != "M_UNKNOWN" => return Err(err),
                Err(err) => {
                    eprintln!("ragon chat: Matrix: the new messages of {room} could not be read and are skipped: {err}");
                    continue;
                }
            };
            let Some(mut data) = part.pointer_mut("/rooms/join").and_then(|joined| joined.get_mut(room)).map(Value::take) else { continue };
            if let Some(since) = since {
                if is_limited(&data) {
                    mark_unseen(&mut data);
                    if short {
                        let before = data.pointer("/timeline/prev_batch").and_then(Value::as_str).ok_or_else(|| MatrixError {
                            errcode: "M_UNKNOWN".into(),
                            error: "the homeserver's limited timeline has no history token".into(),
                        })?;
                        let older = self.missed_events(room, since, before, true).await?;
                        prepend_history(&mut data, older);
                    }
                }
                taken.remember_room(&mut data)?;
            }
            let mut part = json!({ "rooms": { "join": {} } });
            part["rooms"]["join"][room.as_str()] = data;
            self.handle(config, &part, since.is_none()).await;
        }
        if let Some(rooms) = body.get_mut("rooms").and_then(Value::as_object_mut) {
            rooms.remove("join");
        }
        Ok(body)
    }

    /// The newest events of `room` after the sync `since` and before `before`, oldest first: page by
    /// page, until there are as many as one sync brings, the homeserver has no more, or its tokens
    /// lead nowhere. The room's pages share one reply-sized budget. If even one event no longer
    /// fits, keep the cursor so the homeserver can be asked again. For a room that exceeded the cap
    /// on its own, incomplete paging also leaves that cursor in place.
    async fn missed_events(&self, room: &str, since: &str, before: &str, require_history: bool) -> Result<Vec<Value>, MatrixError> {
        let skipped = |why: &str| eprintln!("ragon chat: Matrix: the older new messages of {room} could not be read and are skipped: {why}");
        let wanted = TIMELINE_LIMIT - 1;
        let mut events = Vec::new();
        let mut asked = BTreeSet::new();
        let mut next = Some(before.to_string());
        let mut wait = Duration::from_secs(1);
        let mut budget = JSON_LIMIT;
        let mut limit = wanted;
        while let Some(from) = next.take().filter(|from| from != since && events.len() < wanted) {
            if asked.len() == TIMELINE_LIMIT || asked.contains(&from) {
                let error = "the homeserver's pages do not come to an end";
                if require_history {
                    return Err(MatrixError { errcode: "M_UNKNOWN".into(), error: error.into() });
                }
                skipped(error);
                break;
            }
            limit = limit.min(wanted - events.len());
            loop {
                match insist(&mut wait, || self.api.missed(room, since, &from, limit, budget)).await {
                    Ok((page, end, bytes)) => {
                        budget -= bytes;
                        events.extend(page.into_iter().take(wanted - events.len()));
                        next = end;
                        break;
                    }
                    Err(err) if err == oversized() && limit > 1 => limit /= 2,
                    Err(err) if require_history || err == oversized() => return Err(err),
                    Err(err) => {
                        skipped(&err.to_string());
                        break;
                    }
                }
            }
            asked.insert(from);
        }
        events.reverse();
        Ok(events)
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
            let timeline = data.pointer("/timeline/events").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            let crowded = data.pointer("/summary/m.joined_member_count").and_then(Value::as_u64).is_some_and(|count| count > 2);
            let audience = if is_group(&self.dir, room) {
                if self.groups { Audience::Group } else { Audience::Exposed(ONE_TO_ONE) }
            } else if crowded {
                self.shared(room, is_direct(&self.dir, room), if self.groups { OTHERS_HERE } else { ONE_TO_ONE })
            } else if first || events.iter().all(|event| event["sender"] == config.user_id) {
                continue;
            } else {
                match self.audience(config, room).await {
                    Ok(audience) => audience,
                    Err(err) => {
                        // Not knowing who reads the room, nothing in it is read or answered.
                        eprintln!("ragon chat: Matrix: could not tell who can read {room}: {err}");
                        if timeline.iter().any(|event| event["type"] == "m.room.message" && config.allowed.iter().any(|user| event["sender"] == **user)) {
                            let line = "I could not check who can read this room, so I did not read your message. Send it again.";
                            let _ = self.api.send(room, json!({ "msgtype": "m.notice", "body": line })).await;
                        }
                        continue;
                    }
                }
            };
            let person = match audience {
                Audience::Direct(person) => person,
                Audience::Group => {
                    self.remember(|state| state.groups.insert(room.clone()));
                    if !first {
                        self.group_events(config, room, since_joining(timeline, &config.user_id)).await;
                    }
                    continue;
                }
                Audience::Exposed(why) => {
                    let _ = self.api.send(room, json!({ "msgtype": "m.notice", "body": why })).await;
                    self.api.leave(room).await;
                    continue;
                }
            };
            for event in timeline {
                if sent_before(event, self.since_ms) {
                    continue;
                }
                let sender = event.get("sender").and_then(Value::as_str).unwrap_or_default();
                if sender != person || !config.allowed.iter().any(|user| user == sender) {
                    continue;
                }
                // Joining or inviting is not a conversation yet: it neither moves a pairing here nor
                // makes the room a direct chat.
                if !matches!(event["type"].as_str(), Some("m.room.message" | "m.reaction")) {
                    continue;
                }
                self.remember(|state| state.peers.insert(room.clone(), person.clone()).as_ref() != Some(&person));
                // Without accounts the `allowed` list alone admits a sender, as in 0.9.7.
                if self.accounts {
                    let mut bound = crate::bindings::Bindings::load(&self.dir).get("matrix", sender).cloned();
                    if let Some(binding) = &bound
                        && binding.chat != chat_key(room)
                    {
                        // The user's direct room changed: their binding follows it.
                        let moved = crate::bindings::Binding { chat: chat_key(room), ..binding.clone() };
                        let _ = crate::bindings::Bindings::replace_if(&self.dir, "matrix", sender, &binding.key, Some(moved));
                    }
                    // A code for a pairing that was revoked is redeemed as a first one is, below.
                    if bound.is_some()
                        && event["type"] == "m.room.message"
                        && event.pointer("/content/body").and_then(Value::as_str).is_some_and(|body| crate::bindings::pair_code(&without_reply_fallback(body)).is_some())
                        && crate::bindings::forget_revoked(&self.dir, &crate::bindings::home_of(&self.dir), "matrix", sender).await
                    {
                        bound = None;
                    }
                    if bound.is_none() {
                        if event.get("type").and_then(Value::as_str) == Some("m.room.message") {
                            let body = event.pointer("/content/body").and_then(Value::as_str).unwrap_or_default();
                            let text = without_reply_fallback(body);
                            let text = text.trim();
                            let code = text.strip_prefix("/pair").map_or(text, str::trim);
                            let reply = if crate::bindings::looks_like_code(code) {
                                let home = crate::bindings::home_of(&self.dir);
                                let chat = chat_key(room);
                                let pairing = if let Some(root) = &self.node_root {
                                    crate::bindings::pair_supervised(
                                        &self.dir, std::slice::from_ref(root), &home, "matrix", code, sender, &chat,
                                    ).await
                                } else {
                                    crate::bindings::pair(&self.dir, &home, "matrix", code, sender, &chat).await
                                };
                                match pairing {
                                    Ok((_, line)) => Some(format!("{line}. Send a message to start.")),
                                    Err(crate::bindings::Refused::Invalid) => Some(crate::bindings::instruction_in(&self.dir, "matrix")),
                                    Err(crate::bindings::Refused::Unreachable) => Some(crate::bindings::CODE_NOT_CHECKED.to_string()),
                                }
                            } else if crate::bindings::hint_due(&self.dir, &chat_key(room), crate::store::now_secs()) {
                                Some(crate::bindings::instruction_in(&self.dir, "matrix"))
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
                        if let Some((approval, choice)) = self.reacted(&event["content"]).await
                            && (!crate::hub::is_node_pair_nonce(&approval)
                                || (event.pointer("/content/m.relates_to/key").and_then(Value::as_str).is_some_and(|key| key.trim_end_matches('\u{fe0f}') == "✅")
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

/// The error of a private message that was not sent because somebody else could read it.
const NOT_PRIVATE: &str = "RAGON_NOT_PRIVATE";

const REPORT_SCOPE_CHANGED: &str = "RAGON_REPORT_SCOPE_CHANGED";

fn report_scope_changed() -> MatrixError {
    MatrixError { errcode: REPORT_SCOPE_CHANGED.into(), error: "the report pairing changed".into() }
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
    unshown: crate::hub::Unshown,
}

impl Renderer {
    pub async fn run(self, mut outbound: mpsc::UnboundedReceiver<Outbound>) {
        while let Some(out) = outbound.recv().await {
            self.render(out).await;
        }
    }

    /// Sends one message. Somebody can be invited to a direct chat at any time, so who reads it is
    /// asked right before each one; a group's output goes to the group.
    async fn deliver(&self, room: &str, content: Value) -> Result<String, MatrixError> {
        self.deliver_checked(room, content, || true).await
    }

    async fn deliver_checked(&self, room: &str, content: Value, allowed: impl Fn() -> bool) -> Result<String, MatrixError> {
        if let Err(err) = self.may_send(room).await {
            return Err(if allowed() { err } else { report_scope_changed() });
        }
        self.api.send_checked(room, content, allowed).await
    }

    /// Sends a long text part by part: the parts refused for a reason that may pass, and whether one
    /// was refused for good.
    async fn answer_parts(&self, room: &str, markdown: &str, allowed: impl Fn() -> bool) -> (Vec<String>, bool) {
        let mut unsent = Vec::new();
        let mut lost = false;
        for part in render::split(markdown, MESSAGE_LIMIT) {
            if let Err(err) = self.deliver_checked(room, Self::formatted(&part, "m.text"), &allowed).await {
                if err.errcode == REPORT_SCOPE_CHANGED {
                    return (Vec::new(), false);
                }
                eprintln!("ragon chat: Matrix refused an answer: {err}");
                if err.errcode == NOT_PRIVATE {
                    break;
                }
                if matches!(err.errcode.as_str(), "M_UNREACHABLE" | "M_UNKNOWN" | "M_LIMIT_EXCEEDED") {
                    unsent.push(part.to_string());
                } else {
                    lost = true;
                }
            }
        }
        (unsent, lost)
    }

    /// Fails when `room` is a direct chat that somebody else can read.
    async fn may_send(&self, room: &str) -> Result<(), MatrixError> {
        if !is_group(&self.dir, room) && private_reader(&self.api, &self.dir, &self.user_id, room).await?.is_none() {
            let error = format!("somebody else can read {room}, so a private message was not sent there");
            return Err(MatrixError { errcode: NOT_PRIVATE.to_string(), error });
        }
        Ok(())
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
                let (unsent, lost) = self.answer_parts(&room, &markdown, || true).await;
                if lost || !unsent.is_empty() {
                    let _ = self.deliver(&room, json!({ "msgtype": "m.notice", "body": crate::hub::INCOMPLETE_ANSWER })).await;
                }
            }
            Outbound::Report { chat, id, markdown, scope } => {
                let allowed = || scope.still_due(&self.dir, id, &chat);
                if !allowed() {
                    return self.unshown.report_done(id, None);
                }
                let (unsent, lost) = self.answer_parts(&room, &markdown, &allowed).await;
                if lost {
                    let _ = self.deliver_checked(&room, json!({ "msgtype": "m.notice", "body": crate::hub::INCOMPLETE_REPORT }), &allowed).await;
                }
                self.unshown.report_done(id, (!unsent.is_empty()).then(|| unsent.join("\n\n")));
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
            Outbound::Approval { chat, id, text, options } => {
                let mut body = text;
                match options.as_slice() {
                    // Its answer is typed, and the text says how to decline.
                    [_] => {}
                    [yes, no] => body.push_str(&format!("\n\nReact ✅ or reply yes: {}\nReact ❌ or reply no: {}", crate::offer::named_choice(yes), crate::offer::named_choice(no))),
                    _ => body.push_str(&format!("\n\nReply with a number:\n{}", crate::offer::listed(&options))),
                }
                match self.deliver(&room, Self::formatted(&body, "m.text")).await {
                    Ok(event) => {
                        self.posted.lock().await.insert(event, (id, options.len()));
                    }
                    Err(err) => {
                        eprintln!("ragon chat: Matrix refused an approval: {err}");
                        self.unshown.tell(&chat, &id);
                    }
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
                // An upload puts the file on the homeserver, so who reads the room is asked first.
                // `deliver` asks again: somebody can come in while the file goes up.
                let uploaded = match self.may_send(&room).await {
                    Ok(()) => self.api.upload(&name, bytes).await,
                    Err(err) => Err(err),
                };
                let sent = match uploaded {
                    Ok(uri) => self.deliver(&room, json!({ "msgtype": "m.file", "body": name, "filename": name, "url": uri, "info": { "size": size } })).await.map(|_| ()),
                    Err(err) => Err(err),
                };
                if let Err(err) = sent {
                    eprintln!("ragon chat: Matrix: a file was not sent: {err}");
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
    start_client(api, config, dir, hub, outbound, accounts, groups, None).await.map(|_| ())
}

pub(crate) async fn start_client(
    api: MatrixApi,
    config: &MatrixConfig,
    dir: PathBuf,
    hub: mpsc::UnboundedSender<Inbound>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    accounts: bool,
    groups: bool,
    node_root: Option<PathBuf>,
) -> Result<tokio::task::JoinHandle<()>, MatrixError> {
    let since_ms = *STARTED_MS.get_or_init(crate::hub::now_ms);
    let identity = api.request(reqwest::Method::GET, "/_matrix/client/v3/account/whoami", None, Duration::from_secs(30)).await?;
    if identity["user_id"].as_str() != Some(config.user_id.as_str()) {
        return Err(MatrixError { errcode: "M_FORBIDDEN".into(), error: "Matrix bot identity differs from its configuration".into() });
    }
    let posted: Posted = Arc::default();
    let renderer = Renderer { api: api.clone(), user_id: config.user_id.clone(), dir: dir.clone(), posted: posted.clone(), typing: Mutex::default(), unshown: crate::hub::Unshown::to(&hub) };
    tokio::spawn(renderer.run(outbound));
    Ok(tokio::spawn(Syncer { api, dir, hub, posted, node_root, accounts, groups, since_ms }.run()))
}

/// For tests: a syncer and a renderer sharing their approval map.
pub fn pair_for_tests(api: MatrixApi, dir: PathBuf, user_id: &str, hub: mpsc::UnboundedSender<Inbound>) -> (Syncer, Renderer) {
    let posted: Posted = Arc::default();
    let renderer = Renderer { api: api.clone(), user_id: user_id.to_string(), dir: dir.clone(), posted: posted.clone(), typing: Mutex::default(), unshown: crate::hub::Unshown::to(&hub) };
    (Syncer { api, dir, hub, posted, node_root: None, accounts: true, groups: false, since_ms: crate::hub::now_ms() }, renderer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_recovery_refuses_a_room_that_exhausts_its_id_budget() {
        let mut taken = RecoveryIds::default();
        let mut too_many = json!({ "timeline": { "events": (0..=RecoveryIds::MAX_IDS)
            .map(|id| json!({ "event_id": format!("${id}") })).collect::<Vec<_>>() } });
        assert!(taken.remember_room(&mut too_many).is_err());
        let mut too_large = json!({ "timeline": { "events": [
            { "event_id": "$keep" }, { "event_id": "x".repeat(RecoveryIds::MAX_BYTES) }
        ] } });
        assert!(taken.remember_room(&mut too_large).is_err());
        assert!(taken.ids.is_empty());
        assert_eq!(taken.bytes, 0);
    }

    /// A rebind makes a new client for the same token in the same process: the homeserver must not
    /// take its first message for one it already has.
    #[tokio::test]
    async fn a_new_client_of_the_same_token_uses_a_new_send_transaction_id() {
        let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let record = seen.clone();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            record.lock().unwrap().push(uri.path().to_string());
            async { axum::Json(serde_json::json!({ "event_id": "$e" })) }
        });
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for body in ["before the rebind", "after it"] {
            MatrixApi::new(&root, "bot-token").send("!room:x", serde_json::json!({ "body": body })).await.unwrap();
        }
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert_ne!(seen[0], seen[1], "the second message reused the first one's transaction id");
    }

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
    fn reactions_map_to_approve_and_decline() {
        assert_eq!(reaction_choice("✅", 2), Some(0));
        assert_eq!(reaction_choice("👍\u{fe0f}", 2), Some(0));
        assert_eq!(reaction_choice("❌", 3), Some(2));
        assert_eq!(reaction_choice("🎉", 2), None);
    }

    #[test]
    fn an_image_event_with_a_generic_mime_is_a_picture() {
        for (body, expected) in [("photo.png", "image/png"), ("Photo.WEBP", "image/webp"), ("photo", "image/jpeg")] {
            let content = serde_json::json!({ "msgtype": "m.image", "body": body, "url": "mxc://s/a", "info": { "mimetype": "application/octet-stream" } });
            let (media, ..) = media_of(&content);
            assert_eq!(media.map(|(_, _, mime)| mime).as_deref(), Some(expected), "{body}");
        }
    }
}
