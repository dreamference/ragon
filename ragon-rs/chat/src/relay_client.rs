//! The node's side of the shared KakaoTalk relay (KW14, spec §16.5): the opt-in step (SR-1), the
//! outbound tunnel (SR-2) and `relay status` / `relay off`.
//!
//! Nothing here opens a port: the node dials out over `wss://`, authenticated by the per-node token
//! the relay issued at opt-in, and answers only a request whose target is exactly
//! `/kakao/<path secret>` (the secret the node made, which the relay forwards but cannot choose).
//! Everything else is refused, and an unreachable relay means no Kakao request arrives, never a
//! fallback to a public port or another tunnel.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio_tungstenite::Connector;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

use crate::hooks::{self, Handler, constant_time_eq};
use crate::relay::{self, KIND_ANSWER, KIND_REFUSE, KIND_REQUEST};

pub const CONFIG_FILE: &str = "kakao_relay.json";

/// SR-3's sentence, in the spec's words. Setup shows it, `relay status` repeats it, the docs page
/// carries it: a test compares all of them to this constant.
pub const SENTENCE: &str = crate::lines::KAKAO_SHARED_DISCLOSURE;

const BACKOFF_FIRST: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const CONCURRENT: usize = 16;

/// Where the relay is (set by the project's release configuration, `[chat] kakao_relay_url` and
/// `kakao_relay_domain`; no address is built in until the owner publishes the domain).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// `wss://host:port`
    pub url: String,
    /// The names' parent domain: the skill URL is `https://<name>.<domain>/kakao/<secret>`.
    pub domain: String,
}

impl Endpoint {
    /// Reads the two `[chat]` keys of the user's config text; None when either is missing or the URL
    /// is not `wss://`.
    pub fn from_config(text: &str) -> Option<Self> {
        let url = chat_text(text, "kakao_relay_url")?;
        let domain = chat_text(text, "kakao_relay_domain")?.to_ascii_lowercase();
        (url.starts_with("wss://") && !domain.is_empty() && domain.contains('.') && !domain.contains('/')).then_some(Self { url, domain })
    }
}

pub fn consent_language(config: &str) -> crate::lines::Lang {
    match chat_text(config, "language").unwrap_or_default().to_ascii_lowercase().as_str() {
        "ko" => crate::lines::Lang::Ko,
        "zh" | "zh-cn" => crate::lines::Lang::Zh,
        _ => crate::lines::Lang::En,
    }
}

fn chat_text(text: &str, key: &str) -> Option<String> {
    let mut in_chat = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            in_chat = line == "[chat]";
        } else if in_chat && let Some((name, value)) = line.split_once('=') && name.trim() == key {
            return Some(value.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty());
        }
    }
    None
}

/// What opt-in leaves on the node (0600).
#[derive(Clone, PartialEq, Eq)]
pub struct ClientConfig {
    pub endpoint: Endpoint,
    pub name: String,
    pub token: String,
    pub secret: String,
}

impl std::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientConfig").field("endpoint", &self.endpoint).field("name", &self.name).field("token", &"…").field("secret", &"…").finish()
    }
}

impl ClientConfig {
    /// The URL to paste into the chatbot's skill (§5.1 step 2).
    pub fn skill_url(&self) -> String {
        format!("https://{}.{}{}{}", self.name, self.endpoint.domain, hooks::PATH_PREFIX, self.secret)
    }

    pub fn load(dir: &Path) -> Option<Self> {
        let path = dir.join(CONFIG_FILE);
        let text = relay::read_settings(&path, 16 * 1024, true).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        let get = |k: &str| value.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
        let (url, domain) = (get("url")?, get("domain")?);
        let secret = get("secret")?;
        if !url.starts_with("wss://") || secret.len() < 32 {
            return None;
        }
        Some(Self { endpoint: Endpoint { url, domain }, name: get("name")?, token: get("token")?, secret })
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let text = json!({"url": self.endpoint.url, "domain": self.endpoint.domain, "name": self.name, "token": self.token, "secret": self.secret});
        relay::write_private(&dir.join(CONFIG_FILE), &text.to_string())
    }

    /// Removes the setup; a file that is already gone is success, any other failure is returned.
    pub fn remove(dir: &Path) -> io::Result<()> {
        match std::fs::remove_file(dir.join(CONFIG_FILE)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }
}

/// Verifies the server against `tls`, or the system roots when None.
pub type Tls = Option<Arc<rustls::ClientConfig>>;

async fn connect(endpoint: &Endpoint, path: &str, bearer: Option<&str>, tls: &Tls) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, String> {
    if !endpoint.url.starts_with("wss://") {
        return Err("the relay address is not wss://".to_string());
    }
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut request = format!("{}{path}", endpoint.url.trim_end_matches('/')).into_client_request().map_err(|e| e.to_string())?;
    if let Some(token) = bearer {
        request.headers_mut().insert("Authorization", HeaderValue::from_str(&format!("Bearer {token}")).map_err(|e| e.to_string())?);
    }
    let connector = tls.clone().map(Connector::Rustls);
    let attempt = tokio_tungstenite::connect_async_tls_with_config(request, Some(relay::socket_config()), false, connector);
    match tokio::time::timeout(Duration::from_secs(15), attempt).await {
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("the relay did not answer".to_string()),
    }
}

// -- opt-in (SR-1) ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub enum SetupError {
    /// A relay box is configured: the shared relay is not offered (§16.5 SR-1, §4).
    RelayBoxConfigured,
    /// No relay address is configured in this build/release.
    NotOffered,
    /// The typed reply was not exactly `yes`: nothing was asked of the relay, nothing was written.
    NotConfirmed,
    Refused(String),
    Local(String),
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RelayBoxConfigured => write!(f, "A relay box is set up: KakaoTalk uses it (`ragon-admin remote hooks on`); the shared relay is only for a node without one."),
            Self::NotOffered => write!(f, "The shared relay has no address in this configuration yet, so it cannot be turned on."),
            Self::NotConfirmed => write!(f, "The shared relay stays off."),
            Self::Refused(why) => write!(f, "The shared relay did not accept the request: {why}"),
            Self::Local(why) => write!(f, "Could not save the relay setup: {why}"),
        }
    }
}

/// Turns the shared relay on: shows SR-3's sentence through `say`, asks for the typed reply through
/// `ask` and goes on only for exactly `yes`; then registers one random name and saves the setup.
/// `relay_box_configured` (hooks.json present) refuses first. Returns the skill URL.
pub async fn setup(dir: &Path, endpoint: Option<&Endpoint>, relay_box_configured: bool, tls: &Tls, say: &(impl Fn(&str) + ?Sized), ask: &(impl Fn(&str) -> Option<String> + ?Sized)) -> Result<String, SetupError> {
    setup_in(dir, endpoint, relay_box_configured, tls, crate::lines::Lang::En, say, ask).await
}

pub async fn setup_in(dir: &Path, endpoint: Option<&Endpoint>, relay_box_configured: bool, tls: &Tls, lang: crate::lines::Lang, say: &(impl Fn(&str) + ?Sized), ask: &(impl Fn(&str) -> Option<String> + ?Sized)) -> Result<String, SetupError> {
    if relay_box_configured {
        return Err(SetupError::RelayBoxConfigured);
    }
    let Some(endpoint) = endpoint else { return Err(SetupError::NotOffered) };
    say(&crate::lines::render(&crate::lines::Line::ConsentKakaoShared, lang));
    if ask("Type yes to use the shared relay: ").as_deref().map(str::trim) != Some("yes") {
        return Err(SetupError::NotConfirmed);
    }
    // A repeat of setup keeps the name it has.
    if let Some(existing) = ClientConfig::load(dir) {
        return Ok(existing.skill_url());
    }
    let mut socket = connect(endpoint, relay::REGISTER_PATH, None, tls).await.map_err(SetupError::Refused)?;
    let issued = match tokio::time::timeout(Duration::from_secs(15), socket.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => serde_json::from_str::<Value>(&text).unwrap_or_default(),
        _ => return Err(SetupError::Refused("no answer".to_string())),
    };
    let _ = socket.close(None).await;
    let (Some(name), Some(token)) = (issued.get("name").and_then(Value::as_str), issued.get("token").and_then(Value::as_str)) else {
        return Err(SetupError::Refused("the relay is full or limiting registrations; try later".to_string()));
    };
    if name.is_empty() || !token.starts_with(&format!("{name}.")) {
        return Err(SetupError::Refused("an unexpected answer".to_string()));
    }
    let config = ClientConfig { endpoint: endpoint.clone(), name: name.to_string(), token: token.to_string(), secret: ragon_web_server::auth::random_hex(24) };
    if let Err(err) = config.save(dir) {
        // The relay has issued the name; without a saved token nothing here can ever use or free it, so
        // give it back now rather than leave it idle at the relay for 30 days.
        let _ = release(endpoint, token, tls).await;
        return Err(SetupError::Local(err.to_string()));
    }
    Ok(config.skill_url())
}

/// `ragon chat kakao relay off`: removes the local setup FIRST, so a running node stops its tunnel
/// and never dials again (fail closed), then frees the name at the relay (best effort). `Ok(None)`:
/// it was already off; `Ok(Some(released))`: whether the relay confirmed the release; `Err`: the
/// setup could not be removed, nothing was released and the node may still be connected.
pub async fn off(dir: &Path, tls: &Tls) -> io::Result<Option<bool>> {
    let Some(config) = ClientConfig::load(dir) else {
        // An unreadable or half-written file also counts as on until it is gone.
        ClientConfig::remove(dir)?;
        return Ok(None);
    };
    ClientConfig::remove(dir)?;
    let released = release(&config.endpoint, &config.token, tls).await;
    Ok(Some(released))
}

/// Asks the relay to free the name `token` belongs to; whether it said it did.
async fn release(endpoint: &Endpoint, token: &str, tls: &Tls) -> bool {
    async {
        let mut socket = connect(endpoint, relay::RELEASE_PATH, Some(token), tls).await.ok()?;
        match tokio::time::timeout(Duration::from_secs(15), socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => serde_json::from_str::<Value>(&text).ok()?.get("released").and_then(Value::as_bool),
            _ => None,
        }
    }
    .await
    .unwrap_or(false)
}

/// `ragon chat kakao relay status`: always carries SR-3's sentence.
pub fn status(dir: &Path) -> String {
    match ClientConfig::load(dir) {
        Some(c) => format!("The shared relay is on (name {}, {}).\n{SENTENCE}", c.name, c.endpoint.domain),
        None => format!("The shared relay is off.\n{SENTENCE}"),
    }
}

// -- the tunnel (SR-2) -----------------------------------------------------------------------------

/// A running tunnel client; dropping it closes the tunnel.
pub struct Tunnel(tokio::task::JoinHandle<()>);

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Keeps one outbound tunnel to the relay up, with back-off, answering through `handler`.
pub fn run(config: ClientConfig, handler: Handler, tls: Tls) -> Tunnel {
    run_watched(None, config, handler, tls)
}

/// As [`run`], and with `dir` the tunnel follows the setup on disk: it checks before every dial and
/// every second while connected that the same setup is still there, and ends (closing the live
/// session and its reconnect loop) as soon as `relay off` removed or changed it, even from another
/// process.
pub fn run_watched(dir: Option<std::path::PathBuf>, config: ClientConfig, handler: Handler, tls: Tls) -> Tunnel {
    let expected = config.clone();
    let enabled: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || dir.as_ref().is_none_or(|d| ClientConfig::load(d).as_ref() == Some(&expected)));
    Tunnel(tokio::spawn(async move {
        let mut wait = BACKOFF_FIRST;
        loop {
            if !enabled() {
                return;
            }
            match connect(&config.endpoint, relay::TUNNEL_PATH, Some(&config.token), &tls).await {
                Ok(socket) => {
                    wait = BACKOFF_FIRST;
                    session(socket, &config, &handler, enabled.clone()).await;
                }
                Err(err) => eprintln!("ragon chat: KakaoTalk relay: not connected ({err})"),
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(BACKOFF_MAX);
        }
    }))
}

async fn session(socket: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, config: &ClientConfig, handler: &Handler, enabled: Arc<dyn Fn() -> bool + Send + Sync>) {
    let expected: Arc<str> = Arc::from(format!("{}{}", hooks::PATH_PREFIX, config.secret));
    let (mut write, mut read) = socket.split();
    let (out, mut outgoing) = tokio::sync::mpsc::channel::<Vec<u8>>(CONCURRENT * 2);
    let permits = Arc::new(Semaphore::new(CONCURRENT));
    let writer_enabled = enabled.clone();
    let writer = tokio::spawn(async move {
        while let Some(frame) = outgoing.recv().await {
            let frame = if writer_enabled() { frame } else {
                let Some((id, _, _)) = relay::decode_frame(&frame) else { break };
                relay::encode_frame(id, KIND_REFUSE, b"")
            };
            if write.send(Message::Binary(frame.into())).await.is_err() {
                break;
            }
        }
    });
    let idle = Duration::from_secs(100);
    let mut watch = tokio::time::interval(Duration::from_secs(1));
    let mut heard = tokio::time::Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        let message = tokio::select! {
            _ = tasks.join_next(), if !tasks.is_empty() => continue,
            _ = watch.tick() => {
                if !enabled() || heard.elapsed() > idle {
                    break;
                }
                continue;
            }
            message = read.next() => match message {
                Some(Ok(message)) => message,
                _ => break,
            },
        };
        heard = tokio::time::Instant::now();
        let Message::Binary(bytes) = message else {
            if matches!(message, Message::Close(_)) {
                break;
            }
            continue;
        };
        let Some((id, kind, payload)) = relay::decode_frame(&bytes) else { continue };
        if kind != KIND_REQUEST {
            continue;
        }
        let verdict = match relay::decode_request(payload) {
            Some((target, body)) if constant_time_eq(target.as_bytes(), expected.as_bytes()) && body.len() <= hooks::MAX_BODY => Some(body.to_vec()),
            _ => None,
        };
        let Some(body) = verdict else {
            let _ = out.send(relay::encode_frame(id, KIND_REFUSE, b"")).await;
            continue;
        };
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            let _ = out.send(relay::encode_frame(id, KIND_REFUSE, b"")).await;
            continue;
        };
        let (handler, out, enabled) = (handler.clone(), out.clone(), enabled.clone());
        tasks.spawn(async move {
            let _permit = permit;
            if !enabled() {
                let _ = out.send(relay::encode_frame(id, KIND_REFUSE, b"")).await;
                return;
            }
            let limit = hooks::DEADLINE.saturating_sub(Duration::from_millis(700));
            let frame = match tokio::time::timeout(limit, handler(body)).await {
                Ok(Some(answer)) if enabled() && answer.len() <= hooks::MAX_BODY => relay::encode_frame(id, KIND_ANSWER, &answer),
                _ => relay::encode_frame(id, KIND_REFUSE, b""),
            };
            let _ = out.send(frame).await;
        });
    }
    writer.abort();
}
