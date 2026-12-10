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
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::hooks::{self, constant_time_eq};

/// SR-5 (question Q124): requests per minute per name.
pub const RATE_PER_MINUTE: usize = 60;
/// Requests per minute from one source (see `source_key`) that the node refused, wrong secret or not a
/// hooks path: past it the source gets 429 before its request is read. A refused request does not use
/// up the name's `RATE_PER_MINUTE` (the name is public, the secret is not), so this is what bounds junk.
pub const REFUSED_PER_MINUTE: usize = 600;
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
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let value: Value = serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                for (name, item) in value.get("names").and_then(Value::as_object).into_iter().flatten() {
                    let (Some(hash), Some(created), Some(last)) = (
                        item.get("token_hash").and_then(Value::as_str),
                        item.get("created").and_then(Value::as_u64),
                        item.get("last_seen").and_then(Value::as_u64),
                    ) else {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "the name table has a malformed entry"));
                    };
                    let mut days = BTreeMap::new();
                    for (day, c) in item.get("days").and_then(Value::as_object).into_iter().flatten() {
                        let Ok(day) = day.parse::<u64>() else { continue };
                        days.insert(day, Counters {
                            requests: c.get("requests").and_then(Value::as_u64).unwrap_or(0),
                            bytes: c.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                            refusals: c.get("refusals").and_then(Value::as_u64).unwrap_or(0),
                        });
                    }
                    if valid_name(name) {
                        registry.entries.insert(name.clone(), Entry { token_hash: hash.to_string(), created, last_seen: last, days });
                    }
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
        let gone = self.entries.remove(name).is_some();
        self.dirty |= gone;
        gone
    }

    pub fn touch(&mut self, name: &str, now: u64) {
        if let Some(entry) = self.entries.get_mut(name) {
            entry.last_seen = now;
            self.dirty = true;
        }
    }

    /// Counts one request: its size and whether it was refused. Never takes the content.
    pub fn record(&mut self, name: &str, bytes: usize, refused: bool, now: u64) {
        let Some(entry) = self.entries.get_mut(name) else { return };
        entry.last_seen = now;
        let day = entry.days.entry(now / 86_400).or_default();
        day.requests += 1;
        day.bytes += bytes as u64;
        day.refusals += u64::from(refused);
        let oldest = (now.saturating_sub(KEEP_SECONDS)) / 86_400;
        entry.days.retain(|d, _| *d >= oldest);
        self.dirty = true;
    }

    pub fn totals(&self, name: &str) -> Counters {
        let mut sum = Counters::default();
        for c in self.entries.get(name).map(|e| e.days.values()).into_iter().flatten() {
            sum.requests += c.requests;
            sum.bytes += c.bytes;
            sum.refusals += c.refusals;
        }
        sum
    }

    /// SR-5: names silent for 30 days (and not connected) are released. Returns how many.
    pub fn release_silent(&mut self, now: u64, connected: &dyn Fn(&str) -> bool) -> usize {
        let before = self.entries.len();
        self.entries.retain(|name, e| connected(name) || now.saturating_sub(e.last_seen) < KEEP_SECONDS);
        let gone = before - self.entries.len();
        self.dirty |= gone > 0;
        gone
    }

    /// Writes the table (0600, atomically) when it changed.
    pub fn flush(&mut self) -> io::Result<()> {
        let Some(path) = self.path.clone() else { return Ok(()) };
        if !self.dirty {
            return Ok(());
        }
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
        let temporary = path.with_extension("tmp");
        write_private(&temporary, &text)?;
        std::fs::rename(&temporary, &path)?;
        self.dirty = false;
        Ok(())
    }
}

pub fn write_private(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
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

/// One counted event: the id names exactly this reservation, so a refund never takes another's.
pub type Ticket = u64;

/// A sliding one-window counter per key.
#[derive(Debug, Default)]
pub struct Window<K: std::hash::Hash + Eq> {
    seen: HashMap<K, VecDeque<(Ticket, Instant)>>,
    next: Ticket,
}

impl<K: std::hash::Hash + Eq + Clone> Window<K> {
    pub fn new() -> Self {
        Self { seen: HashMap::new(), next: 0 }
    }

    /// Takes back exactly the event `ticket` counted for `key` (a request that turned out to be
    /// refused); an event that already left the window, or another request's, is untouched.
    pub fn refund(&mut self, key: &K, ticket: Ticket) {
        if let Some(q) = self.seen.get_mut(key) {
            q.retain(|(t, _)| *t != ticket);
            if q.is_empty() {
                self.seen.remove(key);
            }
        }
    }

    /// Counts one more event for `key` when it is within `limit` per `span` and the table has room
    /// (or already holds `key`); returns the reservation, or None (fail closed) when it does not.
    pub fn reserve(&mut self, key: &K, now: Instant, limit: usize, span: Duration, max_keys: usize) -> Option<Ticket> {
        self.seen.retain(|_, q| {
            while q.front().is_some_and(|(_, t)| now.duration_since(*t) >= span) {
                q.pop_front();
            }
            !q.is_empty()
        });
        if !self.seen.contains_key(key) && self.seen.len() >= max_keys {
            return None;
        }
        let queue = self.seen.entry(key.clone()).or_default();
        if queue.len() >= limit {
            return None;
        }
        let ticket = self.next;
        self.next += 1;
        queue.push_back((ticket, now));
        Some(ticket)
    }

    /// Whether one more event for `key` is within `limit` per `span`; counts it when it is.
    pub fn allow(&mut self, key: &K, now: Instant, limit: usize, span: Duration, max_keys: usize) -> bool {
        self.reserve(key, now, limit, span, max_keys).is_some()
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
    refused_by_source: Mutex<Window<IpAddr>>,
    generation: AtomicU64,
}

impl Shared {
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
        let _ = self.flush();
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
    let shared = Arc::new(Shared {
        domain: config.domain.to_ascii_lowercase(),
        registry: Mutex::new(registry),
        tunnels: Mutex::new(HashMap::new()),
        per_name: Mutex::new(Window::new()),
        per_source: Mutex::new(Window::new()),
        refused_by_source: Mutex::new(Window::new()),
        generation: AtomicU64::new(1),
    });
    // Two pools: tunnels held open for hours cannot starve Kakao's requests, and a flood of requests
    // cannot keep a node from dialling in.
    let public_permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let tunnel_permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = Vec::new();
    {
        let (shared, tls, permits) = (shared.clone(), tls.clone(), public_permits);
        tasks.push(tokio::spawn(async move {
            loop {
                let Ok((stream, peer)) = public.accept().await else { continue };
                let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                let (shared, tls) = (shared.clone(), tls.clone());
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = tokio::time::timeout(DEADLINE, public_connection(stream, peer.ip(), tls, shared)).await;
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
                tokio::spawn(async move {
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

async fn public_connection(stream: TcpStream, source: IpAddr, acceptor: TlsAcceptor, shared: Arc<Shared>) {
    let started = Instant::now();
    let Ok(mut tls) = acceptor.accept(stream).await else { return };
    // An unknown name gets the fixed 404 and no state at all (no counter for a name nobody holds).
    let name = tls.get_ref().1.server_name().and_then(|sni| shared.name_of(sni));
    let reply = match name {
        None => NOT_FOUND.to_vec(),
        Some(name) => answer(&mut tls, &name, source_key(source), &shared, started).await,
    };
    let _ = tls.write_all(&reply).await;
    let _ = tls.shutdown().await;
}

/// The reservations one request holds: its place in the name's window and in its source's window.
/// Dropping it without an outcome (the connection deadline cancelled the request mid-read) takes the
/// name's place back and keeps the source's charge, exactly as a refused request does.
struct Held<'a> {
    shared: &'a Shared,
    name_key: String,
    source: IpAddr,
    name: Ticket,
    source_ticket: Ticket,
    settled: bool,
}

impl Held<'_> {
    /// A request the node did not answer (refused, malformed, no tunnel, cancelled): the name's
    /// minute allowance is given back (that exact reservation) and the source's up-front charge
    /// stays, so junk sent to a public name cannot starve the name's real traffic but one source
    /// cannot send it without limit.
    fn refused(mut self) {
        self.settled = true;
        self.refund_name();
    }

    /// A served request: the source's up-front charge is given back.
    fn served(mut self) {
        self.settled = true;
        if let Ok(mut w) = self.shared.refused_by_source.lock() {
            w.refund(&self.source, self.source_ticket);
        }
    }

    fn refund_name(&self) {
        if let Ok(mut w) = self.shared.per_name.lock() {
            w.refund(&self.name_key, self.name);
        }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if !self.settled {
            // Cancelled mid-read by the connection deadline: the request ended unanswered, so the
            // name's refusal counter records it once (nothing was read, so no bytes).
            self.refund_name();
            self.shared.record(&self.name_key, 0, true);
        }
    }
}

async fn answer<S: tokio::io::AsyncRead + Unpin>(stream: &mut S, name: &str, source: IpAddr, shared: &Shared, started: Instant) -> Vec<u8> {
    // Every request reserves a place in its source's window first (a full table or a spent window
    // refuses it); the place is given back only when the request is served.
    let source_ticket = shared.refused_by_source.lock().ok().and_then(|mut w| w.reserve(&source, Instant::now(), REFUSED_PER_MINUTE, Duration::from_secs(60), MAX_NAMES));
    let Some(source_ticket) = source_ticket else {
        shared.record(name, 0, true);
        return TOO_MANY.to_vec();
    };
    let name_ticket = shared.per_name.lock().ok().and_then(|mut w| w.reserve(&name.to_string(), Instant::now(), RATE_PER_MINUTE, Duration::from_secs(60), MAX_NAMES));
    let Some(name_ticket) = name_ticket else {
        shared.record(name, 0, true);
        return TOO_MANY.to_vec();
    };
    let held = Held { shared, name_key: name.to_string(), source, name: name_ticket, source_ticket, settled: false };
    let mut target = String::new();
    let body = match hooks::read_post(stream, &|t| t.starts_with(hooks::PATH_PREFIX) && t.len() <= 128, &mut target).await {
        Ok(hooks::Parsed::Body(body)) => body,
        Ok(hooks::Parsed::TooLarge) => {
            held.refused();
            shared.record(name, 0, true);
            return TOO_LARGE.to_vec();
        }
        _ => {
            held.refused();
            shared.record(name, 0, true);
            return NOT_FOUND.to_vec();
        }
    };
    let sender = shared.tunnels.lock().ok().and_then(|t| t.get(name).map(|(_, s)| s.clone()));
    let Some(sender) = sender else {
        held.refused();
        shared.record(name, body.len(), true);
        return NOT_FOUND.to_vec();
    };
    let size = body.len();
    let (reply, wait) = oneshot::channel();
    if sender.try_send(Outgoing { target, body, reply }).is_err() {
        held.refused();
        shared.record(name, size, true);
        return NOT_FOUND.to_vec();
    }
    let left = DEADLINE.saturating_sub(started.elapsed()).saturating_sub(Duration::from_millis(500));
    match tokio::time::timeout(left, wait).await {
        Ok(Ok(Some(answer))) => {
            held.served();
            shared.record(name, size + answer.len(), false);
            let mut out = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len()).into_bytes();
            out.extend_from_slice(&answer);
            out
        }
        _ => {
            held.refused();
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
            let tell = if let Ok(mut registry) = shared.registry.lock() { registry.release(&name) } else { false };
            if let Ok(mut tunnels) = shared.tunnels.lock() {
                tunnels.remove(&name);
            }
            if let Ok(mut registry) = shared.registry.lock() {
                let _ = registry.flush();
            }
            let _ = socket.send(Message::text(json!({"released": tell}).to_string())).await;
            let _ = socket.close(None).await;
        }
        Route::Tunnel(name) => serve_tunnel(socket, name, shared).await,
    }
}

async fn serve_tunnel<S>(mut socket: tokio_tungstenite::WebSocketStream<S>, name: String, shared: Arc<Shared>)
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
    let mut pending: HashMap<u32, oneshot::Sender<Option<Vec<u8>>>> = HashMap::new();
    let mut next_id: u32 = 0;
    let mut heard = Instant::now();
    let mut ping = tokio::time::interval(PING_EVERY);
    loop {
        tokio::select! {
            outgoing = incoming.recv() => {
                let Some(outgoing) = outgoing else { break };
                if pending.len() >= MAX_PENDING {
                    let _ = outgoing.reply.send(None);
                    continue;
                }
                next_id = next_id.wrapping_add(1);
                let frame = encode_frame(next_id, KIND_REQUEST, &encode_request(&outgoing.target, &outgoing.body));
                pending.insert(next_id, outgoing.reply);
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
                                (KIND_ANSWER, Some(reply)) => { let _ = reply.send(Some(payload.to_vec())); }
                                (_, Some(reply)) => { let _ = reply.send(None); }
                                _ => {}
                            }
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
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
    use tokio::io::AsyncWriteExt;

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
    fn a_full_table_refuses_a_new_key_and_a_refund_takes_back_its_own_event() {
        let mut w: Window<u32> = Window::new();
        let t0 = Instant::now();
        let span = Duration::from_secs(60);
        assert!(w.reserve(&1, t0, 5, span, 2).is_some());
        assert!(w.reserve(&2, t0, 5, span, 2).is_some());
        // The table is full: an untracked key is refused, not waved through.
        assert!(w.reserve(&3, t0, 5, span, 2).is_none());
        // A known key still fits.
        assert!(w.reserve(&1, t0, 5, span, 2).is_some());
    }

    #[test]
    fn overlapping_requests_across_a_window_boundary_refund_their_own_event() {
        let mut w: Window<u32> = Window::new();
        let t0 = Instant::now();
        let span = Duration::from_secs(60);
        let first = w.reserve(&1, t0, 2, span, 10).unwrap();
        // A later request, in the next window, is served and keeps its count.
        let later = w.reserve(&1, t0 + Duration::from_secs(61), 2, span, 10).unwrap();
        // The first request, now refused, refunds its own (already expired) event only.
        w.refund(&1, first);
        assert!(w.reserve(&1, t0 + Duration::from_secs(62), 2, span, 10).is_some());
        assert!(w.reserve(&1, t0 + Duration::from_secs(62), 2, span, 10).is_none(), "the later request's event must still count");
        w.refund(&1, later);
        assert!(w.reserve(&1, t0 + Duration::from_secs(62), 2, span, 10).is_some());
    }

    fn test_shared() -> Shared {
        Shared {
            domain: "relay.test".into(),
            registry: Mutex::new(Registry::in_memory()),
            tunnels: Mutex::new(HashMap::new()),
            per_name: Mutex::new(Window::new()),
            per_source: Mutex::new(Window::new()),
            refused_by_source: Mutex::new(Window::new()),
            generation: AtomicU64::new(1),
        }
    }

    fn registered(shared: &Shared) -> String {
        shared.registry.lock().unwrap().register(100).unwrap().0
    }

    fn held_by<K: std::hash::Hash + Eq + Clone>(w: &Mutex<Window<K>>, key: &K) -> usize {
        w.lock().unwrap().seen.get(key).map_or(0, |q| q.len())
    }

    #[tokio::test]
    async fn a_request_cancelled_mid_read_gives_back_the_name_place_and_keeps_the_source_charge() {
        let shared = test_shared();
        let name = registered(&shared);
        let source = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        // The client connects and sends nothing: the read stays pending until the deadline drops it.
        let (_client, mut server) = tokio::io::duplex(1024);
        let cancelled = tokio::time::timeout(Duration::from_millis(50), answer(&mut server, &name, source, &shared, Instant::now())).await;
        assert!(cancelled.is_err(), "the read must still be pending when the deadline hits");
        assert_eq!(held_by(&shared.per_name, &name), 0, "the name's place must be refunded on cancellation");
        assert_eq!(held_by(&shared.refused_by_source, &source), 1, "the source stays charged");
        let totals = shared.registry.lock().unwrap().totals(&name);
        assert_eq!((totals.requests, totals.refusals), (1, 1), "the cancelled request is recorded once as a refusal");
    }

    #[tokio::test]
    async fn a_refused_request_keeps_the_source_charge_and_frees_the_name() {
        let shared = test_shared();
        let name = registered(&shared);
        let source = IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);
        let (mut client, mut server) = tokio::io::duplex(4096);
        client.write_all(b"GET /nothing HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let reply = answer(&mut server, &name, source, &shared, Instant::now()).await;
        assert_eq!(reply, NOT_FOUND.to_vec());
        assert_eq!(held_by(&shared.per_name, &name), 0);
        assert_eq!(held_by(&shared.refused_by_source, &source), 1);
    }

    #[tokio::test]
    async fn the_request_boundary_refuses_a_new_source_when_the_table_is_full() {
        let shared = test_shared();
        let name = registered(&shared);
        {
            let mut w = shared.refused_by_source.lock().unwrap();
            let now = Instant::now();
            for i in 0..MAX_NAMES as u32 {
                let ip = IpAddr::from(std::net::Ipv4Addr::from(i));
                assert!(w.reserve(&ip, now, REFUSED_PER_MINUTE, Duration::from_secs(60), MAX_NAMES).is_some());
            }
        }
        let source = IpAddr::V4(std::net::Ipv4Addr::BROADCAST);
        let (mut client, mut server) = tokio::io::duplex(4096);
        client.write_all(b"POST /kakao/x HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}").await.unwrap();
        let reply = answer(&mut server, &name, source, &shared, Instant::now()).await;
        assert_eq!(reply, TOO_MANY.to_vec(), "a full table must refuse the request, not wave it through");
        assert_eq!(held_by(&shared.per_name, &name), 0, "a refused source reserves nothing for the name");
        assert_eq!(held_by(&shared.refused_by_source, &source), 0);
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
