//! Notifications for a phone page the browser has suspended or closed: standard Web Push (RFC 8030,
//! 8291, 8292), off until the user switches it on in that browser. This node makes the keys and
//! encrypts each message for the one browser that asked. A message holds the ids of the host, the
//! thread and the turn that ended, and the kind of event, never a text, a project or a computer's
//! name; the push service of the browser's maker sees its size and its time.
//!
//! The listener hears `thread/status/changed` of this node's app-server and of each linked host's
//! (phone_hosts.rs), and follows no thread: that an approval waits is heard, not which one. Whether a
//! message may leave is asked again for every message: the switch, the page, `/airgapped`, the
//! browser's sign-in, the opt-in and the host.
//!
//! Subscriptions are kept in memory only: one is useless without the browser's sign-in, and a
//! sandboxed command can read what is on disk (auth.rs). After a restart of the web server a page
//! registers again when it is next opened.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use aws_lc_rs::aead;
use aws_lc_rs::agreement;
use aws_lc_rs::hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature;
use aws_lc_rs::signature::KeyPair;
use futures::SinkExt;
use futures::StreamExt;
use futures::future::BoxFuture;
use serde_json::Value;
use serde_json::json;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use crate::auth;
use crate::phone_hosts;
use crate::phone_hosts::Facts;
use crate::server::BrowserDeviceStatus;
use crate::server::Server;
use crate::telegram_app::base64url_decode;

/// The key that signs this node's messages to the push services (RFC 8292), hex of its PKCS#8.
const KEY_FILE: &str = "phone-push-key";
/// How many browsers one node notifies.
const DEVICES_MAX: usize = 16;
/// The largest subscription a page may send.
pub(crate) const SUBSCRIPTION_MAX: usize = 4096;
/// How long a push service keeps a message for a phone it cannot reach.
const TTL_S: u64 = 3600;
/// How often the listener asks which hosts are linked and which sign-ins are still live.
const LOOK_EVERY: Duration = Duration::from_secs(30);
/// How often it looks for the first [`SOON_FOR`] after it was switched on or lost a connection: the
/// gate may hear of the switch later, and names no host until then.
const SOON: Duration = Duration::from_secs(2);
const SOON_FOR: Duration = Duration::from_secs(120);
/// How often it reads the switches, which are files here, while a browser is subscribed.
const SWITCH_EVERY: Duration = Duration::from_secs(1);
const WAIT: Duration = Duration::from_secs(10);
/// How many loaded threads the listener reads when it connects.
const BASELINE_MAX: usize = 200;

/// The push services of the browsers. A page names its endpoint, so nothing else is ever called.
fn push_service(host: &str) -> bool {
    matches!(host, "fcm.googleapis.com" | "updates.push.services.mozilla.com" | "web.push.apple.com")
        || [".push.services.mozilla.com", ".push.apple.com", ".notify.windows.com"].iter().any(|suffix| {
            host.strip_suffix(suffix).is_some_and(|name| !name.is_empty() && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'.')))
        })
}

/// What one browser gave to be notified.
#[derive(Clone, PartialEq, Eq)]
pub struct Subscription {
    host: String,
    path: String,
    public: Vec<u8>,
    secret: Vec<u8>,
}

impl Subscription {
    /// Reads the browser's `PushSubscription` JSON; `None` for anything but a known push service over
    /// HTTPS with a P-256 key and a 16-byte secret.
    pub fn read(body: &Value) -> Option<Subscription> {
        let endpoint = body.get("endpoint")?.as_str().filter(|text| text.len() <= 2048)?;
        // A port, a user name or a password would stand in the host, which then is none of the known ones.
        let (host, path) = endpoint.strip_prefix("https://")?.split_once('/')?;
        if !push_service(host) || !path.bytes().all(|c| c.is_ascii_graphic() && c != b'#') {
            return None;
        }
        let key = |name: &str| base64url_decode(body.get("keys")?.get(name)?.as_str()?);
        let (public, secret) = (key("p256dh")?, key("auth")?);
        let on_curve = agreement::ParsedPublicKey::try_from(agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &public)).is_ok();
        (public.len() == 65 && on_curve && secret.len() == 16)
            .then(|| Subscription { host: host.to_string(), path: format!("/{path}"), public, secret })
    }
}

/// One message to a push service.
pub struct PushRequest {
    pub host: String,
    pub path: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// Sends one message and gives the service's status.
pub type Transport = Arc<dyn Fn(PushRequest) -> BoxFuture<'static, Result<u16, String>> + Send + Sync>;

struct Device {
    cookie: String,
    subscription: Subscription,
}

/// The browsers that asked to be notified, by the hash of their sign-in cookie, and this node's key.
#[derive(Default)]
pub struct Push {
    devices: Mutex<HashMap<String, Device>>,
    changed: tokio::sync::Notify,
    key: Mutex<Option<Arc<signature::EcdsaKeyPair>>>,
    transport: OnceLock<Transport>,
}

impl Push {
    /// Sends messages through `transport` instead of the network. For tests; no setting reaches it.
    pub fn set_transport(&self, transport: Transport) {
        let _ = self.transport.set(transport);
    }

    fn devices(&self) -> std::sync::MutexGuard<'_, HashMap<String, Device>> {
        self.devices.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps the browser's subscription; false when as many browsers as this node notifies have one.
    pub(crate) fn add(&self, cookie: &str, subscription: Subscription) -> bool {
        let mut devices = self.devices();
        let name = auth::sha256_hex(cookie);
        // The same browser signed in again: its earlier record would send everything twice.
        devices.retain(|key, device| *key == name || device.subscription.host != subscription.host || device.subscription.path != subscription.path);
        if devices.len() >= DEVICES_MAX && !devices.contains_key(&name) {
            return false;
        }
        devices.insert(name, Device { cookie: cookie.to_string(), subscription });
        drop(devices);
        self.changed.notify_one();
        true
    }

    pub(crate) fn remove(&self, cookie: &str) {
        self.devices().remove(&auth::sha256_hex(cookie));
        self.changed.notify_one();
    }

    /// Forgets a subscription its push service has ended, unless the browser has a new one.
    fn ended(&self, cookie: &str, subscription: &Subscription) {
        let (mut devices, name) = (self.devices(), auth::sha256_hex(cookie));
        if devices.get(&name).is_some_and(|device| device.subscription == *subscription) {
            devices.remove(&name);
        }
    }

    fn cookies(&self) -> Vec<String> {
        self.devices().values().map(|device| device.cookie.clone()).collect()
    }

    fn subscription(&self, cookie: &str) -> Option<Subscription> {
        self.devices().get(&auth::sha256_hex(cookie)).map(|device| device.subscription.clone())
    }

    /// This node's key, made on first use.
    fn key(&self, state: &std::path::Path) -> Result<Arc<signature::EcdsaKeyPair>, String> {
        let mut kept = self.key.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(key) = &*kept {
            return Ok(key.clone());
        }
        let algorithm = &signature::ECDSA_P256_SHA256_FIXED_SIGNING;
        let read = |text: &str| signature::EcdsaKeyPair::from_pkcs8(algorithm, &from_hex(text.trim())?).ok();
        let file = state.join(KEY_FILE);
        let read_file = || std::fs::read_to_string(&file).ok().and_then(|text| read(&text));
        let key = match read_file() {
            Some(key) => key,
            None => {
                // Keep the lock file in place so every process locks the same file.
                let lock_error = |err| format!("the key for notifications could not be locked: {err}");
                auth::private_dir(state).map_err(lock_error)?;
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create(true).truncate(false);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let lock = options.open(file.with_extension("lock")).map_err(lock_error)?;
                lock.lock().map_err(lock_error)?;

                if let Some(key) = read_file() {
                    key
                } else {
                    let failed = |_| "no key for notifications could be made".to_string();
                    let made = signature::EcdsaKeyPair::generate_pkcs8(algorithm, &SystemRandom::new()).map_err(failed)?;
                    let text: String = made.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
                    auth::write_private(&file, &text).map_err(|err| format!("the key for notifications could not be kept: {err}"))?;
                    read(&text).ok_or("no key for notifications could be made")?
                }
            }
        };
        Ok(kept.insert(Arc::new(key)).clone())
    }

    /// The public half, as the page gives it to its browser.
    pub(crate) fn public_key(&self, state: &std::path::Path) -> Result<String, String> {
        Ok(base64url(self.key(state)?.public_key().as_ref()))
    }
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok()).collect()
}

fn base64url(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let bits = three.iter().fold(0u32, |bits, byte| (bits << 8) | u32::from(*byte)) << (8 * (3 - three.len()));
        for at in 0..=three.len() {
            text.push(LETTERS[(bits >> (18 - 6 * at)) as usize & 63] as char);
        }
    }
    text
}

fn mac(key: &[u8], parts: &[&[u8]]) -> hmac::Tag {
    let mut context = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
    parts.iter().for_each(|part| context.update(part));
    context.sign()
}

/// Encrypts `text` for one browser (RFC 8291, one `aes128gcm` record), with a sender key and a salt
/// that are used once.
fn encrypt(to: &Subscription, text: &[u8], sender: &agreement::PrivateKey, salt: [u8; 16]) -> Option<Vec<u8>> {
    let public = sender.compute_public_key().ok()?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &to.public);
    let extracted = agreement::agree(sender, peer, (), |shared| Ok(mac(&to.secret, &[shared]))).ok()?;
    let ikm = mac(extracted.as_ref(), &[b"WebPush: info\0", &to.public, public.as_ref(), &[1]]);
    let prk = mac(&salt, &[ikm.as_ref()]);
    let key = mac(prk.as_ref(), &[b"Content-Encoding: aes128gcm\0", &[1]]);
    let nonce = mac(prk.as_ref(), &[b"Content-Encoding: nonce\0", &[1]]);
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &key.as_ref()[..16]).ok()?);
    let nonce = aead::Nonce::try_assume_unique_for_key(&nonce.as_ref()[..12]).ok()?;
    // 2 marks the last record.
    let mut sealed = [text, &[2]].concat();
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut sealed).ok()?;
    Some([&salt[..], &4096u32.to_be_bytes(), &[public.as_ref().len() as u8], public.as_ref(), &sealed].concat())
}

/// The `Authorization` of a message (RFC 8292). The contact is the product's page, never a person's.
fn vapid(key: &signature::EcdsaKeyPair, host: &str, now_s: u64) -> Option<String> {
    let claims = json!({ "aud": format!("https://{host}"), "exp": now_s + 12 * 3600, "sub": "https://dreamference.ai" });
    let signed = format!("{}.{}", base64url(br#"{"typ":"JWT","alg":"ES256"}"#), base64url(claims.to_string().as_bytes()));
    let signature = key.sign(&SystemRandom::new(), signed.as_bytes()).ok()?;
    Some(format!("vapid t={signed}.{}, k={}", base64url(signature.as_ref()), base64url(key.public_key().as_ref())))
}

/// What happened in a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Turn,
    Approval,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Turn => "turn",
            Kind::Approval => "approval",
        }
    }
}

fn message(key: &signature::EcdsaKeyPair, to: &Subscription, event: &Value) -> Option<PushRequest> {
    let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let sender = agreement::PrivateKey::generate(&agreement::ECDH_P256).ok()?;
    Some(PushRequest {
        host: to.host.clone(),
        path: to.path.clone(),
        headers: vec![
            ("authorization", vapid(key, &to.host, now_s)?),
            ("content-encoding", "aes128gcm".into()),
            ("content-type", "application/octet-stream".into()),
            ("ttl", TTL_S.to_string()),
            ("urgency", "high".into()),
        ],
        body: encrypt(to, event.to_string().as_bytes(), &sender, rand::random())?,
    })
}

/// Sends one message over HTTPS, checked against the system's certificates.
async fn send_https(request: PushRequest) -> Result<u16, String> {
    static TLS: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    let config = TLS.get_or_init(|| {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let builder = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().ok()?;
        Some(Arc::new(builder.with_root_certificates(ragon_remote_node::status::system_roots()).with_no_client_auth()))
    });
    let config = config.clone().ok_or("no TLS")?;
    let target = (request.host.clone(), 443);
    send_https_to(request, config, target).await
}

async fn send_https_to(
    request: PushRequest,
    config: Arc<rustls::ClientConfig>,
    target: impl tokio::net::ToSocketAddrs,
) -> Result<u16, String> {
    use axum::body::Body;

    let name = rustls::pki_types::ServerName::try_from(request.host.clone()).map_err(|_| "bad name")?;
    let send = async {
        let stream = tokio::net::TcpStream::connect(target).await.map_err(|err| err.to_string())?;
        let stream = tokio_rustls::TlsConnector::from(config).connect(name, stream).await.map_err(|err| err.to_string())?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.map_err(|err| err.to_string())?;
        let connection = tokio::spawn(connection);
        let mut built = axum::http::Request::builder().method("POST").uri(&request.path).header("host", &request.host);
        for (name, value) in &request.headers {
            built = built.header(*name, value);
        }
        let built = built.body(Body::from(request.body)).map_err(|err| err.to_string())?;
        let status = sender.send_request(built).await.map(|response| response.status().as_u16()).map_err(|err| err.to_string());
        connection.abort();
        status
    };
    tokio::time::timeout(WAIT, send).await.map_err(|_| "no answer in time".to_string())?
}

/// Tells every browser that asked about one event, after asking again whether it may be told. `turn`
/// is the turn that ended, if known: a page that heard it end says so to the worker.
async fn deliver(server: Arc<Server>, host: Option<String>, thread: String, kind: Kind, turn: Option<String>) {
    if !phone_hosts::id_ok(&thread) {
        return;
    }
    let mut event = json!({ "v": 1, "host": host, "thread": thread, "kind": kind.name() });
    if let Some(turn) = turn.filter(|turn| phone_hosts::id_ok(turn)) {
        event["turn"] = json!(turn);
    }
    let (server, host, event) = (&server, host.as_deref(), &event);
    let sends = server.push.cookies().into_iter().map(|cookie| async move {
        let signed_in = server.browser_device_status(&cookie).await;
        if signed_in == BrowserDeviceStatus::Refused {
            server.push.remove(&cookie);
        }
        let host = match host {
            None => true,
            Some(host) => phone_hosts::is_linked(server, host).await,
        };
        let subscription = server.push.subscription(&cookie);
        let facts = Facts {
            switch: crate::phone::notifications_on(&server.config.codex_home),
            page: crate::phone::page_on(&server.config.state_dir),
            signed_in: signed_in == BrowserDeviceStatus::Alive,
            host,
        };
        if !facts.may_notify(subscription.is_some(), crate::server::public_airgap_on()) {
            return;
        }
        let (Some(subscription), Ok(key)) = (subscription, server.push.key(&server.config.state_dir)) else { return };
        let Some(request) = message(&key, &subscription, event) else { return };
        let sent = match server.push.transport.get() {
            Some(transport) => transport(request).await,
            None => send_https(request).await,
        };
        if matches!(sent, Ok(404 | 410)) {
            server.push.ended(&cookie, &subscription);
        }
    });
    futures::future::join_all(sends).await;
}

/// What a thread was doing, from its `status`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Doing {
    active: bool,
    approval: bool,
    question: bool,
}

impl Doing {
    fn read(status: &Value) -> Doing {
        let flag = |name: &str| status.get("activeFlags").and_then(Value::as_array).is_some_and(|flags| flags.iter().any(|flag| flag == name));
        Doing { active: status.get("type").is_some_and(|kind| kind == "active"), approval: flag("waitingOnApproval"), question: flag("waitingOnUserInput") }
    }

    /// The event a change from `before` is. A thread first heard of when idle was only loaded.
    fn since(self, before: Doing) -> Option<Kind> {
        if (self.approval && !before.approval) || (self.question && !before.question) {
            return Some(Kind::Approval);
        }
        (before.active && !self.active).then_some(Kind::Turn)
    }
}

/// Whether a thread is one a person reads: not a sub-agent's, not an ephemeral one.
fn a_persons(thread: &Value) -> bool {
    thread.get("id").is_some_and(Value::is_string)
        && thread.get("ephemeral").and_then(Value::as_bool) != Some(true)
        && thread.get("parentThreadId").is_none_or(Value::is_null)
        && thread.get("source").is_none_or(|source| source.get("subAgent").is_none())
}

/// What the listener asked an app-server.
enum Asked {
    Start,
    Loaded,
    Before(String),
    Thread(String, Kind),
    Turn(String),
}

/// Listens on one app-server until its connection ends; `heard` is set once it has answered.
async fn listen_to<S>(server: Arc<Server>, host: Option<String>, stream: tokio_tungstenite::WebSocketStream<S>, heard: &AtomicBool)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = stream.split();
    let mut doing: HashMap<String, Doing> = HashMap::new();
    let mut asked: HashMap<u64, Asked> = HashMap::new();
    let mut last = 0u64;
    // The name keeps the host's own identity as it is; the texts of a session are not sent here.
    let quiet = ["item/agentMessage/delta", "item/reasoning/textDelta", "item/reasoning/summaryTextDelta", "item/commandExecution/outputDelta", "thread/started"];
    let mut ask = vec![(Asked::Start, "initialize", json!({
        "clientInfo": { "name": "codex-backend", "title": "Ragon notifications", "version": "1" },
        "capabilities": { "optOutNotificationMethods": quiet },
    }))];
    loop {
        for (what, method, params) in ask.drain(..) {
            last += 1;
            asked.insert(last, what);
            if sink.send(Message::text(json!({ "id": last, "method": method, "params": params }).to_string())).await.is_err() {
                return;
            }
        }
        let value = match stream.next().await {
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<Value>(text.as_str()) {
                Ok(value) => value,
                Err(_) => continue,
            },
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
            _ => continue,
        };
        let tell = |thread: String, kind: Kind, turn: Option<String>| drop(tokio::spawn(deliver(server.clone(), host.clone(), thread, kind, turn)));
        if value.get("method").is_some_and(|method| method == "thread/status/changed") {
            let Some(thread) = value.pointer("/params/threadId").and_then(Value::as_str) else { continue };
            let now = Doing::read(&value["params"]["status"]);
            let before = doing.insert(thread.to_string(), now).unwrap_or_default();
            if value["params"]["status"]["type"] == "notLoaded" {
                doing.remove(thread);
            }
            if let Some(kind) = now.since(before) {
                ask.push((Asked::Thread(thread.to_string(), kind), "thread/read", json!({ "threadId": thread, "includeTurns": false })));
            }
            continue;
        }
        if value.get("method").is_some() {
            continue;
        }
        let Some(what) = value.get("id").and_then(Value::as_u64).and_then(|id| asked.remove(&id)) else { continue };
        let result = value.get("result");
        match what {
            Asked::Start => {
                if result.is_none() || sink.send(Message::text(json!({ "method": "initialized" }).to_string())).await.is_err() {
                    return;
                }
                heard.store(true, Ordering::Relaxed);
                ask.push((Asked::Loaded, "thread/loaded/list", json!({})));
            }
            Asked::Loaded => {
                let loaded = value.pointer("/result/data").and_then(Value::as_array).cloned().unwrap_or_default();
                ask.extend(loaded.iter().filter_map(Value::as_str).take(BASELINE_MAX).map(|thread| {
                    (Asked::Before(thread.to_string()), "thread/read", json!({ "threadId": thread, "includeTurns": false }))
                }));
            }
            Asked::Before(thread) => {
                if let Some(status) = value.pointer("/result/thread/status") {
                    doing.entry(thread).or_insert_with(|| Doing::read(status));
                }
            }
            Asked::Thread(thread, kind) => {
                let Some(read) = value.pointer("/result/thread").filter(|read| a_persons(read)) else { continue };
                if host.is_none() && phone_hosts::thread_sealed(&thread, read.get("cwd").and_then(Value::as_str)) {
                    continue;
                }
                match kind {
                    Kind::Approval => tell(thread, kind, None),
                    Kind::Turn => {
                        let params = json!({ "threadId": thread, "limit": 1, "sortDirection": "desc", "itemsView": "notLoaded" });
                        ask.push((Asked::Turn(thread), "thread/turns/list", params));
                    }
                }
            }
            // The person who stopped a turn knows that it ended.
            Asked::Turn(thread) => {
                let status = value.pointer("/result/data/0/status").and_then(Value::as_str);
                if status != Some("interrupted") {
                    // The newest turn may already be the next one, which has not ended.
                    let ended = matches!(status, Some("completed" | "failed"));
                    let turn = value.pointer("/result/data/0/id").and_then(Value::as_str).filter(|_| ended).map(str::to_string);
                    tell(thread, Kind::Turn, turn);
                }
            }
        }
    }
}

/// A running listener; dropped, it stops. The flag says whether its app-server ever answered.
struct Listening(tokio::task::JoinHandle<()>, Arc<AtomicBool>);

impl Listening {
    fn start(server: &Arc<Server>, host: &Option<String>, ended: &Arc<tokio::sync::Notify>) -> Self {
        let (server, host, ended) = (server.clone(), host.clone(), ended.clone());
        let heard = Arc::new(AtomicBool::new(false));
        let answered = heard.clone();
        Self(tokio::spawn(async move {
            match &host {
                None => if let Ok(stream) = server.app_server.connect_once().await {
                    listen_to(server, None, stream, &heard).await;
                },
                Some(id) => if let Ok(stream) = phone_hosts::connect(&server, id).await {
                    listen_to(server, host, stream, &heard).await;
                },
            }
            if heard.load(Ordering::Relaxed) {
                ended.notify_one();
            }
        }), answered)
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Forgets the browsers that are signed out.
async fn forget_signed_out(server: Arc<Server>) {
    for cookie in server.push.cookies() {
        if server.browser_device_status(&cookie).await == BrowserDeviceStatus::Refused {
            server.push.remove(&cookie);
        }
    }
}

/// Keeps one listener on this node and on each linked host while a signed-in browser wants to be told;
/// with the switch or the page off, `/airgapped` on or nobody asking, it connects to nothing.
pub(crate) async fn listen(server: Arc<Server>) {
    let wanted = || phone_hosts::on(&server) && !crate::server::public_airgap_on();
    let mut listening: HashMap<Option<String>, Listening> = HashMap::new();
    let ended = Arc::new(tokio::sync::Notify::new());
    let mut was_on = false;
    // When it was switched on, or last lost a connection; when the browsers were last asked about.
    let (mut soon_from, mut checked) = (None::<Instant>, None::<Instant>);
    let mut checking = None::<tokio::task::JoinHandle<()>>;
    let lost = || async {
        ended.notified().await;
        tokio::time::sleep(SOON).await;
    };
    // Kept from one look to the next: a wait that began before a look has already used up its notice.
    let mut losing = Box::pin(lost());
    // A loss whose wait is over, during a look or between two: the host is connected again beside the look.
    let mut reconnect = false;
    'watch: loop {
        let on = wanted();
        if on && !was_on {
            (soon_from, checked) = (Some(Instant::now()), None);
        }
        was_on = on;
        // A turn that starts and ends before the next look is told to nobody.
        let switched = async {
            while server.push.devices().is_empty() || wanted() == on {
                tokio::time::sleep(SWITCH_EVERY).await;
            }
        };
        tokio::pin!(switched);
        if on && !server.push.devices().is_empty() {
            // Beside the look, one at a time: an accounts service that is slow to answer holds up no
            // listener. Whether a browser may be told is asked again for every message.
            if checked.is_none_or(|at| at.elapsed() >= LOOK_EVERY) && checking.as_ref().is_none_or(|task| task.is_finished()) {
                checked = Some(Instant::now());
                checking = Some(tokio::spawn(forget_signed_out(server.clone())));
            }
            // A task of its own, left to finish when its answer is not waited for: it may be renewing
            // this node's sign-in, which cut short would be lost.
            let asking = server.clone();
            let mut asked = tokio::spawn(async move { phone_hosts::linked(&asking).await });
            let linked = loop {
                if std::mem::take(&mut reconnect) {
                    // A previously connected host can retry while the lookup is pending.
                    // Connecting still checks that the host is linked now.
                    for (host, task) in &mut listening {
                        if task.0.is_finished() && task.1.load(Ordering::Relaxed) {
                            *task = Listening::start(&server, host, &ended);
                            soon_from = Some(Instant::now());
                        }
                    }
                }
                tokio::select! {
                    linked = &mut asked => break linked.unwrap_or_else(|err| Err(err.to_string())),
                    () = &mut switched => continue 'watch,
                    () = &mut losing => {
                        losing.set(lost());
                        if !wanted() || server.push.devices().is_empty() {
                            continue 'watch;
                        }
                        reconnect = true;
                    }
                }
            };
            if !wanted() || server.push.devices().is_empty() {
                was_on = false;
                continue;
            }
            listening.retain(|host, task| {
                let gone = match (host, &linked) {
                    (Some(host), Ok(linked)) => !linked.contains(host),
                    _ => false,
                };
                let over = gone || task.0.is_finished();
                // The answer may be from before a switch nobody here saw. A host that never answered
                // is no loss: it would be tried at the quick pace for ever.
                if over && task.1.load(Ordering::Relaxed) {
                    soon_from = Some(Instant::now());
                }
                !over
            });
            for host in std::iter::once(None).chain(linked.unwrap_or_default().into_iter().map(Some)) {
                if listening.contains_key(&host) {
                    continue;
                }
                listening.insert(host.clone(), Listening::start(&server, &host, &ended));
            }
        } else {
            listening.clear();
        }
        let pace = if soon_from.is_some_and(|at| at.elapsed() < SOON_FOR) { SOON } else { LOOK_EVERY };
        tokio::select! {
            _ = tokio::time::sleep(pace) => {}
            () = &mut losing => {
                losing.set(lost());
                reconnect = true;
            }
            () = &mut switched => {}
            _ = server.push.changed.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn push_listener_stops_after_refused_initialization() {
        use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

        let dir = tempfile::tempdir().unwrap();
        let config = crate::server::Config::for_test(dir.path(), dir.path().join("home"), 0);
        let server = Server::with_ipv6(config, Vec::new()).unwrap();
        let (client, peer) = tokio::io::duplex(8192);
        let client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let mut peer = WebSocketStream::from_raw_socket(peer, Role::Server, None).await;

        tokio::time::timeout(Duration::from_secs(3), async {
            let refuse = async {
                let frame = peer.next().await.unwrap().unwrap();
                let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                assert_eq!(request["method"], "initialize");
                let reply = json!({
                    "id": request["id"],
                    "error": { "code": -32603, "message": "fixture refused initialization" },
                });
                peer.send(Message::text(reply.to_string())).await.unwrap();
                assert!(!matches!(peer.next().await, Some(Ok(Message::Text(_)))),
                    "the push listener must not send requests after refused initialization");
            };
            let heard = AtomicBool::new(false);
            tokio::join!(listen_to(server, None, client, &heard), refuse);
        }).await.expect("the push listener must close after refused initialization");
    }

    #[test]
    // P07: no diagnostic reports refused listener initialization.
    #[ignore = "bug #7147"]
    fn push_listener_reports_refused_initialization() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "phone_push::tests::push_listener_stops_after_refused_initialization", "--nocapture"])
            .output().unwrap();
        assert!(output.status.success(), "listener fixture failed: {}", String::from_utf8_lossy(&output.stdout));
        let diagnostic = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        assert!(diagnostic.lines().any(|line| {
            line.contains("push") && line.contains("initializ") && line.contains("refus")
        }), "bug #7147 P07: report that the push listener's initialization was refused");
    }

    #[test]
    fn concurrent_first_use_keeps_the_same_notification_key() {
        use std::sync::{Barrier, mpsc};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let lock = std::fs::File::create(state.join(KEY_FILE).with_extension("lock")).unwrap();
        lock.lock().unwrap();
        let ready = Barrier::new(3);
        let (sender, received) = mpsc::channel();

        let returned_while_locked = std::thread::scope(|scope| {
            for _ in 0..2 {
                let ready = &ready;
                let sender = sender.clone();
                scope.spawn(move || {
                    ready.wait();
                    let key = Push::default().public_key(state).unwrap();
                    sender.send(key).unwrap();
                });
            }
            ready.wait();
            let returned = received.recv_timeout(Duration::from_secs(2)).is_ok();
            drop(lock);
            returned
        });

        assert!(!returned_while_locked, "first use returned before the shared key lock was released");
        let saved = Push::default().public_key(state).unwrap();
        let keys: Vec<_> = received.try_iter().collect();
        assert_eq!(keys, [saved.clone(), saved]);
    }

    fn bytes(text: &str) -> Vec<u8> {
        base64url_decode(text).unwrap()
    }

    /// The browser of the example in RFC 8291 §5.
    fn example(endpoint: &str) -> Value {
        json!({ "endpoint": endpoint, "keys": {
            "p256dh": "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            "auth": "BTBZMqHH6r4Tts7J_aSIgg",
        } })
    }

    #[test]
    fn a_message_is_encrypted_as_the_rfc_8291_example() {
        let to = Subscription::read(&example("https://fcm.googleapis.com/x")).unwrap();
        let sender = agreement::PrivateKey::from_private_key(&agreement::ECDH_P256, &bytes("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw")).unwrap();
        let salt = bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let sealed = encrypt(&to, b"When I grow up, I want to be a watermelon", &sender, salt).unwrap();
        assert_eq!(base64url(&sealed), "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN");
    }

    #[test]
    fn a_page_can_name_a_known_push_service_only() {
        for good in ["https://fcm.googleapis.com/fcm/send/a:b", "https://web.push.apple.com/Q", "https://updates.push.services.mozilla.com/wpush/v2/x", "https://db5p.notify.windows.com/w/?token=x%2f"] {
            assert!(Subscription::read(&example(good)).is_some(), "{good}");
        }
        for bad in [
            "http://fcm.googleapis.com/x", "https://fcm.googleapis.com:8443/x", "https://a@fcm.googleapis.com/x", "https://fcm.googleapis.com.evil.example/x",
            "https://evilnotify.windows.com/x", "https://.notify.windows.com/x", "https://x\\.notify.windows.com/x", "https://127.0.0.1/x", "https://fcm.googleapis.com/a b",
            "https://fcm.googleapis.com/a\r\nx: y", "https://fcm.googleapis.com",
        ] {
            assert!(Subscription::read(&example(bad)).is_none(), "{bad}");
        }
        let mut off_curve = example("https://fcm.googleapis.com/x");
        off_curve["keys"]["p256dh"] = json!(base64url(&[4; 65]));
        assert!(Subscription::read(&off_curve).is_none());
    }

    #[test]
    fn the_signature_names_the_service_and_verifies() {
        let made = signature::EcdsaKeyPair::generate_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
        let key = signature::EcdsaKeyPair::from_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, made.as_ref()).unwrap();
        let value = vapid(&key, "web.push.apple.com", 1000).unwrap();
        let (token, public) = value.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        let (signed, signature) = token.rsplit_once('.').unwrap();
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, bytes(public)).verify(signed.as_bytes(), &bytes(signature)).unwrap();
        let claims: Value = serde_json::from_slice(&bytes(signed.split_once('.').unwrap().1)).unwrap();
        assert_eq!((claims["aud"].as_str(), claims["exp"].as_u64()), (Some("https://web.push.apple.com"), Some(1000 + 12 * 3600)));
    }

    #[test]
    fn push_key_survives_restart_and_a_damaged_key_is_replaced() {
        let state = tempfile::tempdir().unwrap();
        let state = state.path();
        let first = Push::default().public_key(state).unwrap();
        assert_eq!(Push::default().public_key(state).unwrap(), first);

        std::fs::write(state.join(KEY_FILE), "invalid key").unwrap();
        let push = Push::default();
        let replacement = push.public_key(state).unwrap();
        assert_ne!(replacement, first);
        assert_eq!(Push::default().public_key(state).unwrap(), replacement);
        let token = vapid(&push.key(state).unwrap(), "fcm.googleapis.com", 1000).unwrap();
        let (token, public) = token.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        let (signed, signature) = token.rsplit_once('.').unwrap();
        assert_eq!(public, replacement);
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, bytes(public))
            .verify(signed.as_bytes(), &bytes(signature)).unwrap();
    }

    #[tokio::test]
    async fn encrypted_push_is_posted_to_the_tls_peer() {
        use axum::body::Body;
        use hyper::service::service_fn;
        use hyper_util::rt::TokioIo;

        let host = "fcm.googleapis.com";
        let peer = rcgen::generate_simple_self_signed(vec![host.to_string()]).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(peer.cert.der().clone()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions().unwrap()
            .with_root_certificates(roots).with_no_client_auth();
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions().unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![peer.cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(peer.signing_key.serialize_der()).into(),
            ).unwrap();

        let state = tempfile::tempdir().unwrap();
        let key = Push::default().key(state.path()).unwrap();
        let to = Subscription::read(&example("https://fcm.googleapis.com/fcm/send/browser")).unwrap();
        let request = message(&key, &to, &json!({ "v": 1, "thread": "t1", "host": null, "kind": "turn" })).unwrap();
        let expected = request.body.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (seen, arrived) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let socket = tokio_rustls::TlsAcceptor::from(Arc::new(tls)).accept(socket).await.unwrap();
            let seen = std::sync::Mutex::new(Some(seen));
            let handle = service_fn(|request: hyper::Request<hyper::body::Incoming>| {
                let seen = seen.lock().unwrap().take().unwrap();
                async move {
                    let (parts, body) = request.into_parts();
                    seen.send((parts, axum::body::to_bytes(Body::new(body), 8192).await.unwrap())).unwrap();
                    Ok::<_, std::convert::Infallible>(hyper::Response::builder().status(202).body(Body::empty()).unwrap())
                }
            });
            hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(socket), handle).await
        });

        assert_eq!(send_https_to(request, Arc::new(client), address).await.unwrap(), 202);
        let (parts, body) = arrived.await.unwrap();
        assert_eq!(parts.method, hyper::Method::POST);
        assert_eq!(parts.uri, "/fcm/send/browser");
        for (header, expected) in [
            ("host", host), ("content-encoding", "aes128gcm"),
            ("content-type", "application/octet-stream"),
            ("ttl", &TTL_S.to_string()), ("urgency", "high"),
        ] {
            assert_eq!(parts.headers[header], expected, "{header}");
        }
        let length = parts.headers["content-length"].to_str().unwrap().parse::<usize>().unwrap();
        assert_eq!(length, expected.len());
        assert_eq!(body.as_ref(), expected);
        assert!(parts.headers["authorization"].to_str().unwrap().starts_with("vapid t="));
        server.abort();
    }

    #[test]
    fn only_a_change_is_an_event() {
        let of = |kind: &str, flags: &[&str]| Doing::read(&json!({ "type": kind, "activeFlags": flags }));
        let (idle, active) = (of("idle", &[]), of("active", &[]));
        let (approval, question) = (of("active", &["waitingOnApproval"]), of("active", &["waitingOnUserInput"]));
        assert_eq!(idle.since(Doing::default()), None, "a thread that was only loaded");
        assert_eq!(active.since(idle), None);
        assert_eq!(idle.since(active), Some(Kind::Turn));
        assert_eq!(of("systemError", &[]).since(active), Some(Kind::Turn));
        assert_eq!(approval.since(active), Some(Kind::Approval));
        assert_eq!(approval.since(approval), None);
        assert_eq!(active.since(approval), None, "answered");
        assert_eq!(question.since(approval), Some(Kind::Approval));
    }

    #[test]
    fn a_sub_agents_thread_is_not_a_persons() {
        assert!(a_persons(&json!({ "id": "t", "ephemeral": false, "parentThreadId": null, "source": "cli" })));
        assert!(!a_persons(&json!({ "id": "t", "ephemeral": true })));
        assert!(!a_persons(&json!({ "id": "t", "parentThreadId": "p" })));
        assert!(!a_persons(&json!({ "id": "t", "source": { "subAgent": "review" } })));
    }

    #[test]
    fn a_browser_has_one_record_and_the_node_a_limit() {
        let push = Push::default();
        let of = |n: usize| Subscription::read(&example(&format!("https://fcm.googleapis.com/{n}"))).unwrap();
        assert!(push.add("first", of(0)) && push.add("again", of(0)));
        assert_eq!(push.cookies(), ["again"], "signed in again: the earlier record is gone");
        for n in 1..DEVICES_MAX {
            assert!(push.add(&format!("c{n}"), of(n)));
        }
        assert!(!push.add("more", of(99)));
        assert!(push.add("again", of(100)), "one that is there may change its subscription");
        push.ended("again", &of(0));
        assert!(push.subscription("again").is_some(), "an earlier endpoint ended");
        push.ended("again", &of(100));
        assert!(push.subscription("again").is_none());
    }
}
