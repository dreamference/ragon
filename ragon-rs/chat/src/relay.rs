//! The shared KakaoTalk relay, the service side (KW14, spec §16.5, SR-1 to SR-8).
//!
//! Kakao POSTs to `https://<name>.<domain>/kakao/<secret>`. The relay terminates TLS for the
//! project's names, looks the name up in its table, and hands the request to the one tunnel that
//! node dialled out with its token (SR-2). **It sees the message text in transit** (SR-3) and keeps
//! none of it (SR-4): the only things it writes are the name table and per-name counters, kept 30
//! days. It has no logging of bodies and no switch that would add one (SR-8): [`CONFIG_KEYS`] is the
//! whole configuration surface and a test greps it.
//!
//! The tunnel is a WebSocket over TLS (`/tunnel`, bearer token) carrying binary frames
//! `[id u32 BE][kind u8][payload]`; `/register` issues a name and a token, `/release` frees them.
//! Everything that is not exactly right gets the fixed 404, so a stranger learns nothing about which
//! names exist.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::hooks::{self, constant_time_eq};

/// SR-5 (question Q124): requests per minute per name.
pub const RATE_PER_MINUTE: usize = 60;
/// SR-5: the size limit is the node listener's (hooks).
pub const MAX_BODY: usize = hooks::MAX_BODY;
/// SR-4 and SR-5: counters and a silent name are kept this long.
pub const KEEP_SECONDS: u64 = 30 * 24 * 3600;
/// The most names the table holds; a full table refuses new ones.
pub const MAX_NAMES: usize = 10_000;
/// Registrations per source address per hour.
pub const REGISTER_PER_HOUR: usize = 5;
/// The relay answers Kakao inside this, as the node's listener does (§5.4).
pub const DEADLINE: Duration = hooks::DEADLINE;
pub const TUNNEL_PATH: &str = "/tunnel";
pub const REGISTER_PATH: &str = "/register";
pub const RELEASE_PATH: &str = "/release";
pub const KIND_REQUEST: u8 = 1;
pub const KIND_ANSWER: u8 = 2;
pub const KIND_REFUSE: u8 = 3;
const MAX_FRAME: usize = MAX_BODY + 1024;
const MAX_PENDING: usize = 64;
pub const MAX_CONNECTIONS: usize = 256;
/// How long the websocket upgrade may take after the TLS handshake.
pub const UPGRADE_WAIT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(30);
const IDLE_LIMIT: Duration = Duration::from_secs(100);

/// SR-8: every key the relay's configuration file understands. There is none that logs, traces or
/// dumps; an unknown key is an error, so none can be added by accident in a file.
pub const CONFIG_KEYS: &[&str] = &["domain", "public_listen", "tunnel_listen", "cert", "key", "state"];

const NOT_FOUND: &[u8] = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const TOO_LARGE: &[u8] = b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const TOO_MANY: &[u8] = b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

// -- frames ---------------------------------------------------------------------------------

pub fn encode_frame(id: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.extend_from_slice(&id.to_be_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    out
}

pub fn decode_frame(bytes: &[u8]) -> Option<(u32, u8, &[u8])> {
    if bytes.len() < 5 || bytes.len() > MAX_FRAME {
        return None;
    }
    Some((u32::from_be_bytes(bytes[..4].try_into().ok()?), bytes[4], &bytes[5..]))
}

/// A request payload: the target, a newline, the body.
pub fn encode_request(target: &str, body: &[u8]) -> Vec<u8> {
    let mut out = target.as_bytes().to_vec();
    out.push(b'\n');
    out.extend_from_slice(body);
    out
}

pub fn decode_request(payload: &[u8]) -> Option<(&str, &[u8])> {
    let at = payload.iter().position(|b| *b == b'\n')?;
    Some((std::str::from_utf8(&payload[..at]).ok()?, &payload[at + 1..]))
}

pub fn socket_config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(MAX_FRAME)).max_frame_size(Some(MAX_FRAME))
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// -- the name table and counters (SR-4) --------------------------------------------------------

/// Requests, bytes and refusals of one name on one day (counts, never contents).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub requests: u64,
    pub bytes: u64,
    pub refusals: u64,
}

#[derive(Clone, Debug)]
struct Entry {
    token_hash: String,
    created: u64,
    last_seen: u64,
    days: BTreeMap<u64, Counters>,
}

/// The name-to-token table and its counters; nothing else is ever stored.
#[derive(Debug, Default)]
pub struct Registry {
    path: Option<PathBuf>,
    entries: HashMap<String, Entry>,
    dirty: bool,
    /// Set by the final write: nothing is issued or counted after it.
    closed: bool,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 63 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

impl Registry {
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Loads the table from `path` (a missing file is an empty table; an unreadable one is an error,
    /// so the relay does not start with a table it cannot trust).
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut registry = Self { path: Some(path.to_path_buf()), ..Self::default() };
        match read_settings(path, 64 * 1024 * 1024, true) {
            Ok(text) => {
                let value: Value = serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                let names = value.get("names").and_then(Value::as_object).ok_or(io::ErrorKind::InvalidData)?;
                if names.len() > MAX_NAMES { return Err(io::ErrorKind::InvalidData.into()); }
                for (name, item) in names {
                    let (Some(hash), Some(created), Some(last)) = (
                        item.get("token_hash").and_then(Value::as_str),
                        item.get("created").and_then(Value::as_u64),
                        item.get("last_seen").and_then(Value::as_u64),
                    ) else {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "the name table has a malformed entry"));
                    };
                    if !valid_name(name) || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    if item.get("days").and_then(Value::as_object).is_some_and(|days| days.len() > 31) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    // Strict: a table with any malformed day or counter is never opened as a partial one.
                    let malformed = || io::Error::new(io::ErrorKind::InvalidData, "malformed relay name table");
                    let mut days = BTreeMap::new();
                    for (day, c) in item.get("days").and_then(Value::as_object).ok_or_else(malformed)? {
                        let day: u64 = day.parse().map_err(|_| malformed())?;
                        let counter = |key: &str| c.get(key).and_then(Value::as_u64).ok_or_else(malformed);
                        let counts = Counters { requests: counter("requests")?, bytes: counter("bytes")?, refusals: counter("refusals")? };
                        if days.insert(day, counts).is_some() {
                            return Err(malformed());
                        }
                    }
                    registry.entries.insert(name.clone(), Entry { token_hash: hash.to_string(), created, last_seen: last, days });
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        Ok(registry)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// SR-6: a new random name and its token. None when the table is full.
    pub fn register(&mut self, now: u64) -> Option<(String, String)> {
        if self.closed {
            return None;
        }
        if self.entries.len() >= MAX_NAMES {
            return None;
        }
        let name = loop {
            let name = ragon_web_server::auth::random_hex(10);
            if !self.entries.contains_key(&name) {
                break name;
            }
        };
        let token = format!("{name}.{}", ragon_web_server::auth::random_hex(32));
        self.entries.insert(name.clone(), Entry { token_hash: ragon_web_server::auth::sha256_hex(&token), created: now, last_seen: now, days: BTreeMap::new() });
        self.dirty = true;
        Some((name, token))
    }

    /// The name a token belongs to, compared in constant time.
    pub fn authenticate(&self, token: &str) -> Option<String> {
        let (name, _) = token.split_once('.')?;
        let entry = self.entries.get(name)?;
        constant_time_eq(ragon_web_server::auth::sha256_hex(token).as_bytes(), entry.token_hash.as_bytes()).then(|| name.to_string())
    }

    /// Frees a name (opt-out, or silence).
    pub fn release(&mut self, name: &str) -> bool {
        let gone = !self.closed && self.entries.remove(name).is_some();
        self.dirty |= gone;
        gone
    }

    pub fn touch(&mut self, name: &str, now: u64) {
        if !self.closed && let Some(entry) = self.entries.get_mut(name) {
            entry.last_seen = now;
            self.dirty = true;
        }
    }

    /// Counts one request: its size and whether it was refused. Never takes the content.
    pub fn record(&mut self, name: &str, bytes: usize, refused: bool, now: u64) {
        if self.closed {
            return;
        }
        let Some(entry) = self.entries.get_mut(name) else { return };
        entry.last_seen = now;
        let day = entry.days.entry(now / 86_400).or_default();
        day.requests = day.requests.saturating_add(1);
        day.bytes = day.bytes.saturating_add(bytes as u64);
        day.refusals = day.refusals.saturating_add(u64::from(refused));
        let oldest = (now.saturating_sub(KEEP_SECONDS)) / 86_400;
        entry.days.retain(|d, _| *d >= oldest);
        self.dirty = true;
    }

    pub fn totals(&self, name: &str) -> Counters {
        let mut sum = Counters::default();
        for c in self.entries.get(name).map(|e| e.days.values()).into_iter().flatten() {
            sum.requests = sum.requests.saturating_add(c.requests);
            sum.bytes = sum.bytes.saturating_add(c.bytes);
            sum.refusals = sum.refusals.saturating_add(c.refusals);
        }
        sum
    }

    /// SR-5: names silent for 30 days (and not connected) are released. Returns how many.
    pub fn release_silent(&mut self, now: u64, connected: &dyn Fn(&str) -> bool) -> usize {
        if self.closed {
            return 0;
        }
        let before = self.entries.len();
        self.entries.retain(|name, e| connected(name) || now.saturating_sub(e.last_seen) < KEEP_SECONDS);
        let gone = before - self.entries.len();
        self.dirty |= gone > 0;
        gone
    }

    /// Writes the table (0600, atomically) when it changed.
    pub fn flush(&mut self) -> io::Result<()> {
        if self.closed || !self.dirty {
            return Ok(());
        }
        self.write()
    }

    /// The final write of a stop: closes the table to further changes, then writes it whether or not
    /// it looks changed, and reports a failure.
    pub fn finish(&mut self) -> io::Result<()> {
        self.closed = true;
        self.write()
    }

    fn write(&mut self) -> io::Result<()> {
        let Some(path) = self.path.clone() else { return Ok(()) };
        let mut names = serde_json::Map::new();
        for (name, e) in &self.entries {
            let days: serde_json::Map<String, Value> = e
                .days
                .iter()
                .map(|(d, c)| (d.to_string(), json!({"requests": c.requests, "bytes": c.bytes, "refusals": c.refusals})))
                .collect();
            names.insert(name.clone(), json!({"token_hash": e.token_hash, "created": e.created, "last_seen": e.last_seen, "days": days}));
        }
        let text = serde_json::to_string(&json!({"names": names}))?;
        write_private(&path, &text)?;
        self.dirty = false;
        Ok(())
    }
}

/// Check the opened file and bound the read, including files that grow after open.
pub(crate) fn read_settings(path: &Path, limit: u64, private: bool) -> io::Result<String> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit { return Err(io::ErrorKind::InvalidData.into()); }
    #[cfg(unix)]
    if private && std::os::unix::fs::MetadataExt::mode(&meta) & 0o077 != 0 { return Err(io::ErrorKind::PermissionDenied.into()); }
    #[cfg(not(unix))]
    let _ = private;
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    if text.len() as u64 > limit { return Err(io::ErrorKind::InvalidData.into()); }
    Ok(text)
}

pub fn write_private(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(text.as_bytes())?;
    staged.persist(path)?;
    Ok(())
}

// -- limits (SR-5) -------------------------------------------------------------------------------

/// What a registration is counted against: an IPv4 address as it is, an IPv6 address by its /64 (one
/// subscriber usually holds a whole /64, so counting single addresses would give it unlimited names).
/// An IPv4-mapped IPv6 address counts as the IPv4 address.
pub fn source_key(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(_) => address,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let mut octets = v6.octets();
                octets[8..].fill(0);
                IpAddr::V6(std::net::Ipv6Addr::from(octets))
            }
        },
    }
}

/// A sliding one-window counter per key.
#[derive(Debug, Default)]
pub struct Window<K: std::hash::Hash + Eq> {
    seen: HashMap<K, VecDeque<Instant>>,
}

impl<K: std::hash::Hash + Eq + Clone> Window<K> {
    pub fn new() -> Self {
        Self { seen: HashMap::new() }
    }

    /// Whether one more event for `key` is within `limit` per `span`; counts it when it is.
    pub fn allow(&mut self, key: &K, now: Instant, limit: usize, span: Duration, max_keys: usize) -> bool {
        self.seen.retain(|_, q| {
            while q.front().is_some_and(|t| now.duration_since(*t) >= span) {
                q.pop_front();
            }
            !q.is_empty()
        });
        if !self.seen.contains_key(key) && self.seen.len() >= max_keys {
            return false;
        }
        let queue = self.seen.entry(key.clone()).or_default();
        if queue.len() >= limit {
            return false;
        }
        queue.push_back(now);
        true
    }
}

// -- configuration ---------------------------------------------------------------------------

/// What the relay is started with.
#[derive(Clone, Debug)]
pub struct RelayConfig {
    /// The project's domain; a name is `<name>.<domain>`.
    pub domain: String,
    pub public_listen: SocketAddr,
    pub tunnel_listen: SocketAddr,
    pub cert: PathBuf,
    pub key: PathBuf,
    pub state: PathBuf,
}

impl RelayConfig {
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::parse(&read_settings(path, 64 * 1024, false).map_err(|e| e.to_string())?)
    }


    /// Parses `key = value` lines. An unknown key or a missing one is an error (nothing starts).
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut values: HashMap<&str, &str> = HashMap::new();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let (key, value) = line.split_once('=').ok_or_else(|| format!("not a key = value line: {line}"))?;
            let key = key.trim();
            if !CONFIG_KEYS.contains(&key) {
                return Err(format!("unknown setting {key}"));
            }
            values.insert(key, value.trim().trim_matches('"'));
        }
        let get = |key: &str| values.get(key).copied().filter(|v| !v.is_empty()).ok_or_else(|| format!("missing setting {key}"));
        let domain = get("domain")?.to_ascii_lowercase();
        if domain.starts_with('.') || domain.contains('/') || !domain.contains('.') {
            return Err("domain is not a domain".to_string());
        }
        Ok(Self {
            domain,
            public_listen: get("public_listen")?.parse().map_err(|_| "public_listen is not an address".to_string())?,
            tunnel_listen: get("tunnel_listen")?.parse().map_err(|_| "tunnel_listen is not an address".to_string())?,
            cert: get("cert")?.into(),
            key: get("key")?.into(),
            state: get("state")?.into(),
        })
    }
}

// -- the service -------------------------------------------------------------------------------

struct Outgoing {
    target: String,
    body: Vec<u8>,
    reply: oneshot::Sender<Option<Vec<u8>>>,
}

struct Shared {
    domain: String,
    registry: Mutex<Registry>,
    tunnels: Mutex<HashMap<String, (u64, mpsc::Sender<Outgoing>)>>,
    per_name: Mutex<Window<String>>,
    per_source: Mutex<Window<IpAddr>>,
    generation: AtomicU64,
    /// Every accepted connection's task: a stop cancels and joins them before the final write.
    connections: Mutex<Option<JoinSet<()>>>,
}

impl Shared {
    fn new(domain: String, registry: Registry) -> Self {
        Self {
            domain,
            registry: Mutex::new(registry),
            tunnels: Mutex::new(HashMap::new()),
            per_name: Mutex::new(Window::new()),
            per_source: Mutex::new(Window::new()),
            generation: AtomicU64::new(1),
            connections: Mutex::new(Some(JoinSet::new())),
        }
    }

    fn spawn_connection(&self, work: impl std::future::Future<Output = ()> + Send + 'static) {
        if let Ok(mut connections) = self.connections.lock() && let Some(set) = connections.as_mut() {
            while set.try_join_next().is_some() {}
            set.spawn(work);
        }
    }

    /// Close admission before taking the tasks, including when a listener races with Drop.
    fn take_connections(&self) -> JoinSet<()> {
        self.connections.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .unwrap_or_default()
    }

    /// The registered name a TLS server name (SNI) calls: exactly one label under the domain.
    fn name_of(&self, sni: &str) -> Option<String> {
        let sni = sni.to_ascii_lowercase();
        let label = sni.strip_suffix(&format!(".{}", self.domain))?;
        (valid_name(label) && self.registry.lock().ok()?.contains(label)).then(|| label.to_string())
    }

    fn record(&self, name: &str, bytes: usize, refused: bool) {
        if let Ok(mut registry) = self.registry.lock() {
            registry.record(name, bytes, refused, now_secs());
        }
    }
}

/// A running relay.
pub struct Relay {
    pub public_address: SocketAddr,
    pub tunnel_address: SocketAddr,
    shared: Arc<Shared>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Relay {
    /// The counters of a name (for the operator's status and for tests).
    pub fn totals(&self, name: &str) -> Counters {
        self.shared.registry.lock().map(|r| r.totals(name)).unwrap_or_default()
    }

    pub fn names(&self) -> usize {
        self.shared.registry.lock().map(|r| r.len()).unwrap_or(0)
    }

    pub fn tunnel_up(&self, name: &str) -> bool {
        self.shared.tunnels.lock().is_ok_and(|t| t.contains_key(name))
    }

    /// Writes the table now.
    pub fn flush(&self) -> io::Result<()> {
        self.shared.registry.lock().map_err(|_| io::Error::other("poisoned"))?.flush()
    }

    /// A stop: ends the background tasks and every connection, closes the table to further changes and writes it for the
    /// last time. A failed write is returned, never dropped (the service then exits non-zero).
    pub async fn shutdown(mut self) -> io::Result<()> {
        for task in &self.tasks {
            task.abort();
        }
        // Keep ownership across each await so cancelling shutdown still runs Drop on every task.
        for task in &mut self.tasks {
            let _ = task.await;
        }
        self.shared.take_connections().shutdown().await;
        self.shared.registry.lock().map_err(|_| io::Error::other("poisoned"))?.finish()
    }

    /// Releases the names silent for 30 days; `now` is a parameter for tests.
    pub fn release_silent(&self, now: u64) -> usize {
        let tunnels = self.shared.tunnels.lock().map(|t| t.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
        self.shared.registry.lock().map(|mut r| r.release_silent(now, &|n| tunnels.iter().any(|t| t == n))).unwrap_or(0)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        drop(self.shared.take_connections());
        // Drop cannot join. Flush and close under the writers' lock so a task already
        // running cannot change the snapshot after we release it.
        if let Ok(mut registry) = self.shared.registry.lock() {
            let _ = registry.flush();
            registry.closed = true;
        }
    }
}

fn acceptor(config: &RelayConfig) -> io::Result<TlsAcceptor> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let resolver = hooks::ReloadingCertificate::new(&config.cert, &config.key)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the relay certificate or key does not load"))?;
    let tls = rustls::ServerConfig::builder().with_no_client_auth().with_cert_resolver(Arc::new(resolver));
    Ok(TlsAcceptor::from(Arc::new(tls)))
}

/// Binds both listeners and serves. Fails (binds nothing) when the certificate, key or table does
/// not load.
pub async fn start(config: RelayConfig) -> io::Result<Relay> {
    let tls = acceptor(&config)?;
    let registry = Registry::open(&config.state)?;
    let public = TcpListener::bind(config.public_listen).await?;
    let tunnel = TcpListener::bind(config.tunnel_listen).await?;
    let (public_address, tunnel_address) = (public.local_addr()?, tunnel.local_addr()?);
    let shared = Arc::new(Shared::new(config.domain.to_ascii_lowercase(), registry));
    // Two pools: tunnels held open for hours cannot starve Kakao's requests, and a flood of requests
    // cannot keep a node from dialling in.
    let public_permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let tunnel_permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = Vec::new();
    {
        let (shared, tls, permits) = (shared.clone(), tls.clone(), public_permits);
        tasks.push(tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = public.accept().await else { continue };
                let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                let (shared, tls) = (shared.clone(), tls.clone());
                let owner = shared.clone();
                owner.spawn_connection(async move {
                    let _permit = permit;
                    let _ = tokio::time::timeout(DEADLINE, public_connection(stream, tls, shared)).await;
                });
            }
        }));
    }
    {
        let (shared, tls, permits) = (shared.clone(), tls, tunnel_permits);
        tasks.push(tokio::spawn(async move {
            loop {
                let Ok((stream, peer)) = tunnel.accept().await else { continue };
                let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                let (shared, tls) = (shared.clone(), tls.clone());
                let owner = shared.clone();
                owner.spawn_connection(async move {
                    let _permit = permit;
                    tunnel_connection(stream, peer.ip(), tls, shared).await;
                });
            }
        }));
    }
    {
        let shared = shared.clone();
        tasks.push(tokio::spawn(async move {
            let mut ticks = 0u32;
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                ticks += 1;
                let up = shared.tunnels.lock().map(|t| t.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
                if let Ok(mut registry) = shared.registry.lock() {
                    if ticks % 120 == 0 {
                        registry.release_silent(now_secs(), &|n| up.iter().any(|u| u == n));
                    }
                    let _ = registry.flush();
                }
            }
        }));
    }
    Ok(Relay { public_address, tunnel_address, shared, tasks })
}

// -- the public side: Kakao's POST -------------------------------------------------------------

async fn public_connection(stream: TcpStream, acceptor: TlsAcceptor, shared: Arc<Shared>) {
    let started = Instant::now();
    let Ok(mut tls) = acceptor.accept(stream).await else { return };
    // An unknown name gets the fixed 404 and no state at all (no counter for a name nobody holds).
    let name = tls.get_ref().1.server_name().and_then(|sni| shared.name_of(sni));
    let reply = match name {
        None => NOT_FOUND.to_vec(),
        Some(name) => answer(&mut tls, &name, &shared, started).await,
    };
    let _ = tls.write_all(&reply).await;
    let _ = tls.shutdown().await;
}

async fn answer<S: tokio::io::AsyncRead + Unpin>(stream: &mut S, name: &str, shared: &Shared, started: Instant) -> Vec<u8> {
    let allowed = shared.per_name.lock().is_ok_and(|mut w| w.allow(&name.to_string(), Instant::now(), RATE_PER_MINUTE, Duration::from_secs(60), MAX_NAMES));
    if !allowed {
        shared.record(name, 0, true);
        return TOO_MANY.to_vec();
    }
    let mut target = String::new();
    let body = match hooks::read_post(stream, &|t| t.starts_with(hooks::PATH_PREFIX) && t.len() <= 128, &mut target, false).await {
        Ok(hooks::Parsed::Body(body)) => body,
        Ok(hooks::Parsed::TooLarge) => {
            shared.record(name, 0, true);
            return TOO_LARGE.to_vec();
        }
        _ => {
            shared.record(name, 0, true);
            return NOT_FOUND.to_vec();
        }
    };
    let sender = shared.tunnels.lock().ok().and_then(|t| t.get(name).map(|(_, s)| s.clone()));
    let Some(sender) = sender else {
        shared.record(name, body.len(), true);
        return NOT_FOUND.to_vec();
    };
    let size = body.len();
    let (reply, wait) = oneshot::channel();
    if sender.try_send(Outgoing { target, body, reply }).is_err() {
        shared.record(name, size, true);
        return NOT_FOUND.to_vec();
    }
    let left = DEADLINE.saturating_sub(started.elapsed()).saturating_sub(Duration::from_millis(500));
    match tokio::time::timeout(left, wait).await {
        Ok(Ok(Some(answer))) => {
            shared.record(name, size + answer.len(), false);
            let mut out = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len()).into_bytes();
            out.extend_from_slice(&answer);
            out
        }
        _ => {
            shared.record(name, size, true);
            NOT_FOUND.to_vec()
        }
    }
}

// -- the tunnel side -----------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Route {
    Register,
    Tunnel(String),
    Release(String),
}

async fn tunnel_connection(stream: TcpStream, source: IpAddr, acceptor: TlsAcceptor, shared: Arc<Shared>) {
    let Ok(tls) = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream)).await.unwrap_or(Err(io::ErrorKind::TimedOut.into())) else { return };
    let route: Arc<Mutex<Option<Route>>> = Arc::new(Mutex::new(None));
    let callback = {
        let (route, shared) = (route.clone(), shared.clone());
        move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
            let refuse = |status: u16| http::Response::builder().status(status).body(None).unwrap_or_default();
            let decided = match request.uri().path() {
                REGISTER_PATH => Some(Route::Register),
                path @ (TUNNEL_PATH | RELEASE_PATH) => {
                    let token = request.headers().get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
                    let name = token.and_then(|t| shared.registry.lock().ok().and_then(|r| r.authenticate(t)));
                    name.map(|n| if path == TUNNEL_PATH { Route::Tunnel(n) } else { Route::Release(n) })
                }
                _ => None,
            };
            match decided {
                Some(decided) => {
                    if let Ok(mut slot) = route.lock() {
                        *slot = Some(decided);
                    }
                    Ok(response)
                }
                None => Err(refuse(if request.uri().path() == TUNNEL_PATH || request.uri().path() == RELEASE_PATH { 401 } else { 404 })),
            }
        }
    };
    // The upgrade has its own deadline: a client that finished TLS and then stalls must not keep one of
    // the connection permits for good (the TLS step above has its 10 s; so does this one).
    let upgrade = tokio_tungstenite::accept_hdr_async_with_config(tls, callback, Some(socket_config()));
    let Ok(Ok(mut socket)) = tokio::time::timeout(UPGRADE_WAIT, upgrade).await else { return };
    let Some(route) = route.lock().ok().and_then(|r| r.clone()) else { return };
    match route {
        Route::Register => {
            let source = source_key(source);
            let allowed = shared.per_source.lock().is_ok_and(|mut w| w.allow(&source, Instant::now(), REGISTER_PER_HOUR, Duration::from_secs(3600), 10_000));
            // A new name is written to the table at once (not at the next 30 s tick), and none is issued
            // unless the write worked: a stop or a crash right after must not leave a node holding a token
            // for a name the relay forgot.
            let issued = if allowed {
                shared.registry.lock().ok().and_then(|mut r| {
                    let (name, token) = r.register(now_secs())?;
                    if r.flush().is_ok() {
                        Some((name, token))
                    } else {
                        r.release(&name);
                        None
                    }
                })
            } else {
                None
            };
            let text = match issued {
                Some((name, token)) => json!({"name": name, "token": token}).to_string(),
                None => json!({"error": "refused"}).to_string(),
            };
            let _ = socket.send(Message::text(text)).await;
            let _ = socket.close(None).await;
        }
        Route::Release(name) => {
            // Revoke in memory immediately. Acknowledge only a revocation that survives restart.
            let released = shared.registry.lock().is_ok_and(|mut registry| registry.release(&name) && registry.flush().is_ok());
            if let Ok(mut tunnels) = shared.tunnels.lock() {
                tunnels.remove(&name);
            }
            let _ = socket.send(Message::text(json!({"released": released}).to_string())).await;
            let _ = socket.close(None).await;
        }
        Route::Tunnel(name) => serve_tunnel(socket, name, shared, MAX_PENDING).await,
    }
}

const SWEEP_EVERY: Duration = Duration::from_millis(250);

/// Drops the requests nobody waits for any more: the HTTP waiter gave up (its receiver is gone) or
/// the request outlived the deadline. Without this an unanswered request held a slot until the node
/// replied or the tunnel dropped, and enough of them refused every new request.
fn expire_pending(pending: &mut HashMap<u32, (Instant, oneshot::Sender<Option<Vec<u8>>>)>) {
    pending.retain(|_, (since, reply)| !reply.is_closed() && since.elapsed() < DEADLINE);
}

async fn serve_tunnel<S>(mut socket: tokio_tungstenite::WebSocketStream<S>, name: String, shared: Arc<Shared>, max_pending: usize)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (sender, mut incoming) = mpsc::channel::<Outgoing>(32);
    let generation = shared.generation.fetch_add(1, Ordering::Relaxed);
    // A newer tunnel for the same name replaces the older one (its sender is dropped, its session ends).
    if let Ok(mut tunnels) = shared.tunnels.lock() {
        tunnels.insert(name.clone(), (generation, sender));
    }
    if let Ok(mut registry) = shared.registry.lock() {
        registry.touch(&name, now_secs());
    }
    let mut pending: HashMap<u32, (Instant, oneshot::Sender<Option<Vec<u8>>>)> = HashMap::new();
    let mut next_id: u32 = 0;
    let mut heard = Instant::now();
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut sweep = tokio::time::interval(SWEEP_EVERY);
    loop {
        tokio::select! {
            outgoing = incoming.recv() => {
                let Some(outgoing) = outgoing else { break };
                expire_pending(&mut pending);
                if pending.len() >= max_pending {
                    let _ = outgoing.reply.send(None);
                    continue;
                }
                next_id = next_id.wrapping_add(1);
                let frame = encode_frame(next_id, KIND_REQUEST, &encode_request(&outgoing.target, &outgoing.body));
                pending.insert(next_id, (Instant::now(), outgoing.reply));
                if socket.send(Message::Binary(frame.into())).await.is_err() {
                    break;
                }
            }
            message = socket.next() => {
                let Some(Ok(message)) = message else { break };
                heard = Instant::now();
                match message {
                    Message::Binary(bytes) => {
                        if let Some((id, kind, payload)) = decode_frame(&bytes) {
                            match (kind, pending.remove(&id)) {
                                (KIND_ANSWER, Some((_, reply))) => { let _ = reply.send(Some(payload.to_vec())); }
                                (_, Some((_, reply))) => { let _ = reply.send(None); }
                                _ => {}
                            }
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            _ = sweep.tick() => expire_pending(&mut pending),
            _ = ping.tick() => {
                if heard.elapsed() > IDLE_LIMIT || socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    if let Ok(mut tunnels) = shared.tunnels.lock()
        && tunnels.get(&name).is_some_and(|(g, _)| *g == generation)
    {
        tunnels.remove(&name);
    }
    let _ = socket.close(None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn expired_http_waiters_free_slots_on_the_same_tunnel() {
        use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};
        let shared = Arc::new(Shared::new("relay.test".into(), Registry::default()));
        let (server, client) = tokio::io::duplex(8192);
        let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let mut peer = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let session = tokio::spawn(serve_tunnel(server, "standin".into(), shared.clone(), 2));
        let next_request = async |peer: &mut WebSocketStream<tokio::io::DuplexStream>| {
            tokio::time::timeout(DEADLINE, async {
                loop {
                    if let Message::Binary(frame) = peer.next().await.unwrap().unwrap() {
                        let (id, kind, _) = decode_frame(&frame).unwrap();
                        assert_eq!(kind, KIND_REQUEST);
                        return id;
                    }
                }
            }).await.expect("request frame")
        };
        // Its first ping means the server has registered this very connection.
        assert!(matches!(peer.next().await, Some(Ok(Message::Ping(_)))));
        let request = || {
            let shared = shared.clone();
            tokio::spawn(async move {
                let mut post = b"POST /kakao/test HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}".as_slice();
                answer(&mut post, "standin", &shared, Instant::now()).await
            })
        };
        let first = request();
        next_request(&mut peer).await;
        let second = request();
        next_request(&mut peer).await;
        assert_eq!(request().await.unwrap(), NOT_FOUND, "both pending slots are occupied");
        assert_eq!(first.await.unwrap(), NOT_FOUND);
        assert_eq!(second.await.unwrap(), NOT_FOUND);
        let healthy = request();
        let id = next_request(&mut peer).await;
        peer.send(Message::Binary(encode_frame(id, KIND_ANSWER, b"healthy").into())).await.unwrap();
        let reply = healthy.await.unwrap();
        assert!(reply.starts_with(b"HTTP/1.1 200") && reply.ends_with(b"healthy"));
        peer.close(None).await.unwrap();
        session.await.unwrap();
    }

    #[test]
    fn requests_nobody_waits_for_are_dropped_so_the_tunnel_takes_new_ones() {
        let mut pending: HashMap<u32, (Instant, oneshot::Sender<Option<Vec<u8>>>)> = HashMap::new();
        let mut waiters = Vec::new();
        // MAX_PENDING requests whose HTTP waiters timed out (receivers dropped) ...
        for id in 0..MAX_PENDING as u32 {
            let (tx, rx) = oneshot::channel();
            pending.insert(id, (Instant::now(), tx));
            drop(rx);
        }
        // ... one that is merely too old, and one live request
        let (old_tx, old_rx) = oneshot::channel();
        pending.insert(1000, (Instant::now().checked_sub(DEADLINE + Duration::from_millis(1)).unwrap(), old_tx));
        let (live_tx, live_rx) = oneshot::channel();
        pending.insert(1001, (Instant::now(), live_tx));
        waiters.push(old_rx);
        assert!(pending.len() >= MAX_PENDING);
        expire_pending(&mut pending);
        assert_eq!(pending.keys().copied().collect::<Vec<_>>(), vec![1001]);
        drop(live_rx);
    }

    #[test]
    fn frames_round_trip_and_refuse_short_or_long() {
        let frame = encode_frame(7, KIND_REQUEST, &encode_request("/kakao/x", b"{\"a\":1}"));
        let (id, kind, payload) = decode_frame(&frame).unwrap();
        assert_eq!((id, kind), (7, KIND_REQUEST));
        assert_eq!(decode_request(payload), Some(("/kakao/x", &b"{\"a\":1}"[..])));
        assert!(decode_frame(&[0, 0, 0]).is_none());
        assert!(decode_frame(&vec![0u8; MAX_FRAME + 1]).is_none());
    }

    #[test]
    fn the_table_issues_authenticates_and_releases() {
        let mut r = Registry::in_memory();
        let (name, token) = r.register(100).unwrap();
        assert_eq!(r.authenticate(&token), Some(name.clone()));
        assert_eq!(r.authenticate(&format!("{name}.wrong")), None);
        assert_eq!(r.authenticate("nodot"), None);
        assert!(r.release(&name));
        assert_eq!(r.authenticate(&token), None);
    }

    #[test]
    fn silence_for_thirty_days_frees_the_name_but_a_live_tunnel_keeps_it() {
        let mut r = Registry::in_memory();
        let (quiet, _) = r.register(0).unwrap();
        let (live, _) = r.register(0).unwrap();
        assert_eq!(r.release_silent(KEEP_SECONDS - 1, &|_| false), 0);
        assert_eq!(r.release_silent(KEEP_SECONDS, &|n| n == live), 1);
        assert!(!r.contains(&quiet) && r.contains(&live));
    }

    #[test]
    fn counters_older_than_thirty_days_are_dropped() {
        let mut r = Registry::in_memory();
        let (name, _) = r.register(0).unwrap();
        r.record(&name, 10, false, 0);
        r.record(&name, 5, true, KEEP_SECONDS + 2 * 86_400);
        assert_eq!(r.totals(&name), Counters { requests: 1, bytes: 5, refusals: 1 });
    }

    #[test]
    fn the_window_allows_sixty_a_minute_then_refuses_and_recovers() {
        let mut w: Window<String> = Window::new();
        let t0 = Instant::now();
        let key = "n".to_string();
        for _ in 0..RATE_PER_MINUTE {
            assert!(w.allow(&key, t0, RATE_PER_MINUTE, Duration::from_secs(60), 10));
        }
        assert!(!w.allow(&key, t0, RATE_PER_MINUTE, Duration::from_secs(60), 10));
        assert!(w.allow(&key, t0 + Duration::from_secs(61), RATE_PER_MINUTE, Duration::from_secs(60), 10));
    }

    #[test]
    fn the_configuration_surface_has_no_switch_that_logs_a_body() {
        for key in CONFIG_KEYS {
            for bad in ["log", "debug", "trace", "verbose", "dump", "body", "capture"] {
                assert!(!key.contains(bad), "{key}");
            }
        }
        assert!(RelayConfig::parse("domain = \"relay.test\"\npublic_listen = 127.0.0.1:1\ntunnel_listen = 127.0.0.1:2\ncert = c\nkey = k\nstate = s\nlog_bodies = true\n").is_err());
        assert!(RelayConfig::parse("domain = \"relay.test\"\npublic_listen = 127.0.0.1:1\n").is_err());
    }
}
