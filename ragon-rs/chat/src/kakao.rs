//! The KakaoTalk adapter (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md §5, row KW7).
//!
//! A Kakao channel chatbot POSTs one JSON *skill request* per message to the hooks listener
//! (`hooks.rs`, KW6) and takes the reply from the same HTTP response, which must come within five
//! seconds; a request that carries a one-use `callbackUrl` may instead be answered
//! `{"useCallback":true}` and then once, within five minutes, by a POST to that URL. This module is
//! what the listener's [`Handler`](crate::hooks::Handler) runs, and the renderer of the hub's
//! [`Outbound`] messages.
//!
//! It fails closed, in this order:
//!
//! - the listener already requires the path secret; [`hooks::gate`] then requires the configured
//!   `bot.id` and a paired `botUserKey`. A request that names the right bot but an unpaired key gets
//!   one fixed line at most once a day per key (a bounded table); a `/pair` from anyone is attempt
//!   limited; everything else gets nothing, and acts on nothing;
//! - a `botUserKey` becomes part of the chat key `kakao:<key>` only when it is short, plain text;
//! - the handler never waits for the hub: it decides from its own state under a short lock and
//!   answers inside the deadline whatever the hub does;
//! - a `callbackUrl` is used only when it is `https`, names a host on the allow list (Kakao's) and
//!   carries no credentials; it is taken out of the state before it is posted to, so it is used at
//!   most once, never after the callback window, never followed through a redirect;
//! - a failed or late callback loses nothing: the answer stays on the node for the **Answer** and
//!   **More** quick replies, which need no callback;
//! - an approval is acted on only through a nonce this adapter showed for this chat; an approval
//!   nobody has read yet (its callback was spent) is shown first, and the message that finds it
//!   waiting is not forwarded, so a stray `yes` can never answer a request nobody has seen;
//! - a duplicate request (Kakao retries) gets the same reply and reaches the hub once.
//!
//! Not here: images and files (KW8), the no-edit progress form (KW8) and the shared relay (KW14).
//! The `ragon chat kakao setup|pair|users|remove|off` commands are in `cli.rs` (KW7b).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::attachments::Media;
use crate::hooks::{self, Gate, Handler};
use crate::hub::{Inbound, Outbound};
use crate::lines::{self, Lang, Line};
use crate::store::{now_secs, private_dir};

/// The adapter's name in a chat key (`kakao:<botUserKey>`).
pub const ADAPTER: &str = "kakao";

/// Kakao's callback host, until Phase 0 (KW0) records the real ones; `callback_hosts` in
/// `kakao.json` replaces the list.
pub const DEFAULT_CALLBACK_HOSTS: [&str; 1] = ["bot-api.kakao.com"];

/// Hosts an image the user sends may be fetched from, until Phase 0 (KW0) records Kakao's real
/// ones.
pub const DEFAULT_MEDIA_HOSTS: [&str; 2] = ["talk.kakaocdn.net", "k.kakaocdn.net"];
/// An image into the session: the owner's limit for every messenger (spec KW-1).
pub const MAX_IMAGE_IN: usize = 20 * 1024 * 1024;
/// An image out: the most one `simpleImage` is sent (an assumption until KW0 reads Kakao's limit).
pub const MAX_IMAGE_OUT: usize = 10 * 1024 * 1024;
/// Images waiting in outboxes and pending callback posts across the adapter.
const MAX_QUEUED_IMAGES: usize = 8;
/// Images that have a live URL at once, and their bytes.
const MAX_LIVE_IMAGES: usize = 8;
const MAX_LIVE_BYTES: usize = 64 * 1024 * 1024;
/// Concurrent image downloads across the adapter.
const MAX_FETCHES: usize = 4;

/// `simpleText` holds 1,000 characters; a piece leaves room for the "… (more)" ending.
const PIECE: usize = 975;
/// Outputs in one reply (Kakao allows three).
const OUTPUTS: usize = 3;
/// An approval with a longer text is not offered (§5.5).
pub(crate) const APPROVAL_TEXT: usize = 900;
/// At most this many pieces from one message; the last says where it was cut.
const MAX_PIECES: usize = 120;
/// Stored items per chat.
const MAX_OUTBOX: usize = 240;
/// The most approvals one chat has registered at once.
const MAX_APPROVALS: usize = 32;
/// Unpaired keys remembered for the once-a-day line; past this, strangers get nothing.
const MAX_STRANGERS: usize = 1024;
/// Request replies kept for duplicates (§5.2).
const SEEN: usize = 256;
pub const INBOUND_CAPACITY: usize = 64;
const MAX_CHATS: usize = 1024;
const MAX_CONFIG_BYTES: usize = 256 * 1024;
const MAX_POSTS: usize = 32;
/// A request longer than this is cut before it reaches the hub.
const MAX_UTTERANCE: usize = 4000;

/// The chat key of a user.
pub fn chat_key(user: &str) -> String {
    format!("{ADAPTER}:{user}")
}

/// A `botUserKey` is up to 70 characters; here it must also be plain (letters, digits, `-`, `_`, `.`,
/// `=`, none first: never `.` or `..`), since it is part of a chat key.
pub fn valid_user_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 70 && !key.starts_with('.') && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'='))
}

fn valid_nonce(text: &str) -> bool {
    !text.is_empty() && text.len() <= 64 && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

// -- the stored setup -------------------------------------------------------------------------

/// `kakao.json`: the bot id, the consent, the paired keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KakaoConfig {
    pub bot_id: String,
    /// When the user typed `yes` to the privacy warning (seconds since the epoch).
    pub consented: u64,
    /// Unique to a completed setup. Older configurations have the empty identifier.
    pub setup_id: String,
    /// Changes when a recipient is removed, invalidating pending account redemptions.
    pub pairing_revision: u64,
    /// Paired `botUserKey`s.
    pub users: BTreeSet<String>,
    /// Hosts a `callbackUrl` may name; empty means [`DEFAULT_CALLBACK_HOSTS`].
    pub callback_hosts: Vec<String>,
}

impl KakaoConfig {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("kakao.json")
    }

    /// The configuration, only when it is on, names a bot and records the consent: anything less is
    /// "not set up".
    pub fn load(dir: &Path) -> Option<KakaoConfig> {
        let value: Value = serde_json::from_slice(&hooks::read_file(&Self::path(dir), MAX_CONFIG_BYTES, false)?).ok()?;
        if value.get("enabled") != Some(&Value::Bool(true)) {
            return None;
        }
        let bot_id = value.get("bot_id")?.as_str()?.to_string();
        let consented = value.get("consented").and_then(Value::as_u64).unwrap_or(0);
        if bot_id.is_empty() || consented == 0 {
            return None;
        }
        let strings = |name: &str| -> Vec<String> {
            value.get(name).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
        };
        Some(KakaoConfig {
            bot_id,
            consented,
            setup_id: match value.get("setup_id") { None => String::new(), Some(value) => value.as_str()?.into() },
            pairing_revision: match value.get("pairing_revision") { None => 0, Some(value) => value.as_u64()? },
            users: strings("users").into_iter().filter(|key| valid_user_key(key)).collect(),
            callback_hosts: strings("callback_hosts"),
        })
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = json!({ "enabled": true, "bot_id": self.bot_id, "consented": self.consented, "setup_id": self.setup_id, "pairing_revision": self.pairing_revision, "users": self.users, "callback_hosts": self.callback_hosts });
        let bytes = serde_json::to_vec_pretty(&text)?;
        if bytes.len() > MAX_CONFIG_BYTES {
            return Err(std::io::Error::other("Kakao configuration is too large"));
        }
        write_private(&Self::path(dir), &bytes)
    }

    pub fn new(bot_id: &str) -> KakaoConfig {
        KakaoConfig { bot_id: bot_id.to_string(), consented: now_secs(), setup_id: ragon_web_server::auth::random_hex(16), ..KakaoConfig::default() }
    }
}

/// Publish the new contents atomically, through an exclusively created private file.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("missing parent"))?;
    private_dir(dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

/// Keep setup, removal and the final binding write ordered across bridge and CLI processes.
pub(crate) fn file_lock(dir: &Path, name: &str) -> std::io::Result<std::fs::File> {
    private_dir(dir)?;
    file_lock_in(dir, name)
}

/// [`file_lock`] in a folder that stays as it is: a node's bridge folder is not the caller's to open or close.
pub(crate) fn file_lock_in(dir: &Path, name: &str) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(dir.join(name))?;
    if !file.metadata()?.is_file() { return Err(std::io::Error::other("invalid lock file")); }
    file.lock()?;
    Ok(file)
}

pub(crate) fn setup_lock(dir: &Path) -> std::io::Result<std::fs::File> {
    file_lock(dir, "kakao.lock")
}

pub(crate) fn already_removed(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Where pending Kakao pairing codes live: their own folder, so no other messenger's code pairs a
/// Kakao key.
pub fn pairing_dir(dir: &Path) -> PathBuf {
    dir.join(ADAPTER)
}

/// Open a real directory and keep it pinned during a pairing-file operation on the node.
struct PairingFolder {
    #[cfg(target_os = "linux")]
    handle: std::fs::File,
    #[cfg(not(target_os = "linux"))]
    path: PathBuf,
}

impl PairingFolder {
    fn open(path: &Path, create: bool) -> std::io::Result<Self> {
        if create {
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(path) {
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                result => result?,
            }
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let handle = std::fs::OpenOptions::new().read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)?;
            Ok(Self { handle })
        }
        #[cfg(not(target_os = "linux"))]
        {
            if !path.symlink_metadata()?.is_dir() { return Err(std::io::Error::other("invalid pairing directory")); }
            Ok(Self { path: path.into() })
        }
    }

    fn path(&self) -> PathBuf {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            PathBuf::from(format!("/proc/self/fd/{}", self.handle.as_raw_fd()))
        }
        #[cfg(not(target_os = "linux"))]
        { self.path.clone() }
    }
}

pub fn issue_pairing_code(dir: &Path) -> std::io::Result<String> {
    let _guard = setup_lock(dir)?;
    if KakaoConfig::load(dir).is_none() { return Err(std::io::Error::other("Kakao is off")); }
    let root = PairingFolder::open(&pairing_dir(dir), true)?;
    let codes = PairingFolder::open(&root.path().join("pairing"), true)?;
    let code = format!("{:08}", rand::random_range(0..100_000_000u32));
    let name = ragon_web_server::auth::sha256_hex(&code);
    let expiry = now_secs() + ragon_web_server::auth::PAIRING_LIFETIME.as_secs();
    let mut temporary = tempfile::NamedTempFile::new_in(codes.path())?;
    serde_json::to_writer(&mut temporary, &json!({"expires": expiry}))?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(codes.path().join(name))?;
    Ok(code)
}

fn take_pairing_code(dir: &Path, code: &str) -> bool {
    if code.len() != 8 || !code.bytes().all(|c| c.is_ascii_digit()) { return false; }
    let Ok(root) = PairingFolder::open(&pairing_dir(dir), false) else { return false; };
    let Ok(codes) = PairingFolder::open(&root.path().join("pairing"), false) else { return false; };
    let file = codes.path().join(ragon_web_server::auth::sha256_hex(code));
    let Some(bytes) = hooks::read_file(&file, 1024, false) else { return false; };
    if std::fs::remove_file(file).is_err() { return false; }
    serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| v["expires"].as_u64()).is_some_and(|expiry| now_secs() <= expiry)
}

pub fn withdraw_pairing_codes(dir: &Path) -> std::io::Result<()> {
    match PairingFolder::open(&pairing_dir(dir), false) {
        Ok(root) => already_removed(std::fs::remove_dir_all(root.path().join("pairing"))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

// -- options ----------------------------------------------------------------------------------

/// Whether a `callbackUrl` may be posted to.
pub type CallbackPolicy = Arc<dyn Fn(&reqwest::Url) -> bool + Send + Sync>;

/// The rule: `https`, no credentials, the default port, a host on the list.
pub fn callback_policy(hosts: &[String]) -> CallbackPolicy {
    let hosts: Vec<String> = if hosts.is_empty() { DEFAULT_CALLBACK_HOSTS.iter().map(|h| h.to_string()).collect() } else { hosts.iter().map(|h| h.to_ascii_lowercase()).collect() };
    Arc::new(move |url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.host_str().is_some_and(|host| hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(host)))
    })
}

/// The client that fetches images: like [`client_builder`] with room for 20 MB.
pub fn media_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(8)).timeout(Duration::from_secs(60))
}

/// The client that posts callbacks: no redirect is followed and every call has a deadline. Tests add
/// to this builder (a proxy exception); nothing else builds the client.
pub fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(8))
}

/// Everything about the adapter that a test or `[chat]` setting may change.
pub struct Options {
    /// Chats pair to Ragon accounts: a `/pair <code>` is redeemed at the primary (the `kakao`
    /// binding kind) and a key is paired only while `bindings.json` holds its binding.
    pub accounts: bool,
    /// After this a waiting callback is spent on "Still working" (§5.4: 285 s).
    pub still_working_after: Duration,
    /// A callback older than this is never posted to (Kakao: 5 minutes, less a margin).
    pub callback_window: Duration,
    /// How often one unpaired key is answered.
    pub unpaired_every: Duration,
    /// A request with no callback url repeated within this is a retry.
    pub duplicate_window: Duration,
    /// How often the renderer looks at the clock.
    pub tick: Duration,
    /// Wrong pairing codes tolerated before `/pair` stops answering.
    pub pairing_attempts: u32,
    /// How long after the last wrong code the attempt count is forgotten.
    pub pairing_window: Duration,
    /// How long a reply waits for the primary to redeem an account pairing code (the listener's deadline is 4 s).
    pub pair_wait: Duration,
    pub callback_ok: CallbackPolicy,
    /// The client that posts callbacks; none builds [`client_builder`]'s. If that fails there is no
    /// client and no callback url is ever accepted: answers wait for Answer.
    pub client: Option<reqwest::Client>,
    /// Enables image downloads and, with a hooks origin, image delivery.
    pub images: bool,
    pub airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
    pub media_ok: CallbackPolicy,
    pub media_client: Option<reqwest::Client>,
    pub media_base: Option<String>,
}

impl Options {
    pub fn new(config: &KakaoConfig) -> Options {
        Options {
            accounts: false,
            still_working_after: Duration::from_secs(285),
            callback_window: Duration::from_secs(295),
            unpaired_every: Duration::from_secs(24 * 60 * 60),
            duplicate_window: Duration::from_secs(10),
            tick: Duration::from_secs(1),
            pairing_attempts: 10,
            pairing_window: Duration::from_secs(60 * 60),
            pair_wait: Duration::from_secs(3),
            callback_ok: callback_policy(&config.callback_hosts),
            client: None,
            images: false,
            airgapped: Arc::new(|| false),
            media_ok: callback_policy(&DEFAULT_MEDIA_HOSTS.map(str::to_string)),
            media_client: None,
            media_base: None,
        }
    }
}

// -- the adapter ------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Item {
    Text(String),
    Image(Arc<QueuedImage>),
    Approval { id: String, text: String, options: Vec<String> },
}

#[derive(Debug)]
struct QueuedImage {
    bytes: Arc<Vec<u8>>,
    mime: &'static str,
    _slot: tokio::sync::OwnedSemaphorePermit,
}

struct Callback {
    url: reqwest::Url,
    at: Instant,
}

struct Approval {
    choices: usize,
    shown: bool,
}

#[derive(Default)]
struct Chat {
    callback: Option<Callback>,
    /// What waits on the node for a callback, Answer or More.
    outbox: VecDeque<Item>,
    /// The approvals this adapter showed or queued for this chat, with their option counts.
    approvals: BTreeMap<String, Approval>,
    /// A turn is running for this chat.
    working: bool,
    fetching: bool,
    /// The language of the user's last message (fixed lines follow it).
    lang: Option<Lang>,
}

impl Chat {
    fn mark_shown(&mut self, items: &[Item]) {
        for item in items {
            if let Item::Approval { id, .. } = item && let Some(approval) = self.approvals.get_mut(id) {
                approval.shown = true;
            }
        }
    }

    /// Drops one approval nonce that is no longer queued (its text was shown); false when every
    /// registered nonce is still waiting in the outbox.
    fn make_room_for_an_approval(&mut self) -> bool {
        let shown = self.approvals.keys().find(|nonce| !self.outbox.iter().any(|item| matches!(item, Item::Approval { id, .. } if id == *nonce))).cloned();
        shown.is_some_and(|nonce| self.approvals.remove(&nonce).is_some())
    }
}

#[derive(Clone, PartialEq, Eq)]
enum RequestId {
    Vendor(String),
    Fallback { text: String, block: String, timestamp: Option<String>, callback: Option<String>, media: Attached },
}

struct Seen {
    user: String,
    id: RequestId,
    at: Instant,
    stable: bool,
    reply: Vec<u8>,
}

#[derive(Default)]
struct State {
    chats: HashMap<String, Chat>,
    strangers: HashMap<String, Instant>,
    seen: VecDeque<Seen>,
    wrong_codes: u32,
    /// When the last wrong code was tried; the count lapses a pairing window after it.
    wrong_at: Option<Instant>,
    pending_redemptions: u32,
    media: Live,
}

impl State {
    /// Whether `/pair` has stopped answering: `max` wrong codes inside the window. The lock lapses
    /// `window` after the last wrong try, so a stranger who holds the path secret and the bot id can
    /// hold pairing shut for an hour at a time, but not until the node restarts, and ten tries an hour
    /// is all a guesser gets.
    fn pairing_locked(&mut self, max: u32, window: Duration) -> bool {
        if self.wrong_at.is_some_and(|at| at.elapsed() >= window) {
            self.wrong_codes = 0;
            self.wrong_at = None;
        }
        self.wrong_codes.saturating_add(self.pending_redemptions) >= max
    }

    fn wrong_code(&mut self) {
        self.wrong_codes = self.wrong_codes.saturating_add(1);
        self.wrong_at = Some(Instant::now());
    }

    fn right_code(&mut self) {
        self.wrong_codes = 0;
        self.wrong_at = None;
    }
}

/// The images that have a live URL: token to image, each with its expiry.
#[derive(Default)]
struct Live {
    live: HashMap<String, LiveImage>,
}

struct LiveImage {
    bytes: Arc<Vec<u8>>,
    mime: &'static str,
    until: Instant,
    user: String,
}

impl Live {
    fn purge(&mut self) {
        let now = Instant::now();
        self.live.retain(|_, image| image.until > now);
    }

    /// A new token for an image, or none when the store is full.
    fn mint(&mut self, bytes: &Arc<Vec<u8>>, mime: &'static str, window: Duration, user: &str) -> Option<String> {
        self.purge();
        let held: usize = self.live.values().map(|image| image.bytes.len()).sum();
        if self.live.len() >= MAX_LIVE_IMAGES || held + bytes.len() > MAX_LIVE_BYTES {
            return None;
        }
        let token = ragon_web_server::auth::random_hex(32);
        self.live.insert(token.clone(), LiveImage { bytes: bytes.clone(), mime, until: Instant::now() + window, user: user.into() });
        Some(token)
    }

    /// Takes the image for a token: once, and only inside its window.
    fn take(&mut self, token: &str) -> Option<(String, hooks::MediaBody)> {
        let LiveImage { bytes, mime, until, user } = self.live.remove(token)?;
        (until > Instant::now()).then_some((user, hooks::MediaBody { mime, bytes }))
    }

    fn revoke(&mut self, tokens: &[String]) {
        for token in tokens {
            self.live.remove(token);
        }
    }
}

struct Shared {
    dir: PathBuf,
    bot_id: String,
    options: Options,
    hub: mpsc::Sender<Inbound>,
    consented: u64,
    setup_id: String,
    posts: Arc<tokio::sync::Semaphore>,
    fetches: Arc<tokio::sync::Semaphore>,
    image_slots: Arc<tokio::sync::Semaphore>,
    media_client: Option<reqwest::Client>,
    client: Option<reqwest::Client>,
    state: Mutex<State>,
}

/// The adapter: a [`handler`](Kakao::handler) for the listener and a [`run`](Kakao::run) for the
/// hub's messages.
#[derive(Clone)]
pub struct Kakao {
    shared: Arc<Shared>,
}

/// One quick reply.
struct Quick {
    label: String,
    text: String,
}

/// What one reply carries.
struct Page {
    outputs: Vec<Value>,
    quick: Vec<Quick>,
    /// The items it was made of, as they were, to put back when the post fails.
    taken: Vec<Item>,
    minted: Vec<String>,
}

impl Kakao {
    pub fn new(dir: PathBuf, config: &KakaoConfig, hub: mpsc::Sender<Inbound>, mut options: Options) -> Kakao {
        let client = options.client.take().or_else(|| client_builder().build().ok());
        let media_client = if options.images {
            options.media_client.take().or_else(|| media_client_builder().build().ok())
        } else {
            None
        };
        Kakao { shared: Arc::new(Shared { fetches: Arc::new(tokio::sync::Semaphore::new(MAX_FETCHES)), image_slots: Arc::new(tokio::sync::Semaphore::new(MAX_QUEUED_IMAGES)), media_client, dir, bot_id: config.bot_id.clone(), consented: config.consented, setup_id: config.setup_id.clone(), posts: Arc::new(tokio::sync::Semaphore::new(MAX_POSTS)), options, hub, client, state: Mutex::new(State::default()) }) }
    }

    /// Takes an image once, while its URL and recipient are still valid.
    pub fn media(&self) -> Option<hooks::MediaTake> {
        let shared = self.shared.clone();
        self.shared.options.media_base.as_ref()?;
        self.shared.options.images.then(|| {
            let take: hooks::MediaTake = Arc::new(move |token| {
                let (user, body) = shared.lock().media.take(token)?;
                if (shared.options.airgapped)() { return None; }
                shared.authorized(&user).then_some(body)
            });
            take
        })
    }

    /// The listener's handler: a skill request body in, a skill response (or nothing) out.
    pub fn handler(&self) -> Handler {
        let shared = self.shared.clone();
        Arc::new(move |body| {
            let shared = shared.clone();
            Box::pin(async move { shared.handle(&body).await })
        })
    }

    /// Renders the hub's messages and watches the callback clocks until the hub's sender is gone.
    pub async fn run(self, mut outbound: mpsc::UnboundedReceiver<Outbound>) {
        let mut ticker = tokio::time::interval(self.shared.options.tick);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                out = outbound.recv() => match out {
                    Some(out) => self.render(out).await,
                    None => return,
                },
                _ = ticker.tick() => self.tick().await,
            }
        }
    }

    /// One look at the clock: callbacks past their window are dropped; a turn still running when its
    /// callback is about to expire spends it: on what is stored if something is, else on "Still
    /// working" with the Answer reply.
    pub async fn tick(&self) {
        let mut due: Vec<(String, Callback, Value, Vec<Item>, Vec<String>)> = Vec::new();
        {
            let mut guard = self.shared.lock();
            let State { chats, media, .. } = &mut *guard;
            media.purge();
            let options = &self.shared.options;
            for (user, chat) in chats.iter_mut() {
                let Some(age) = chat.callback.as_ref().map(|c| c.at.elapsed()) else { continue };
                if age >= options.callback_window {
                    chat.callback = None;
                } else if age >= options.still_working_after && chat.working {
                    let Some(callback) = chat.callback.take() else { continue };
                    let lang = chat.lang.unwrap_or(Lang::En);
                    if chat.outbox.is_empty() {
                        let body = reply(&[lines::render(&Line::StillWorking, lang)], &[quick(Line::LabelAnswer, "/answer", lang)]);
                        due.push((user.clone(), callback, body, Vec::new(), Vec::new()));
                    } else {
                        let page = take_page(chat, lang, &mut Minter { media, window: options.callback_window.saturating_sub(age), base: media_base(options), user });
                        due.push((user.clone(), callback, reply_outputs(&page.outputs, &page.quick), page.taken, page.minted));
                    }
                }
            }
        }
        for (user, callback, body, taken, minted) in due {
            self.spawn_post(user, callback, body, taken, minted);
        }
    }

    /// Posts off the renderer's loop, so one slow callback holds up no other chat; a post Kakao did
    /// not take puts the page back for the Answer reply.
    fn spawn_post(&self, user: String, callback: Callback, body: Value, taken: Vec<Item>, minted: Vec<String>) {
        let shared = self.shared.clone();
        let Ok(permit) = shared.posts.clone().try_acquire_owned() else {
            shared.lock().media.revoke(&minted);
            shared.restore_page(&user, taken);
            return;
        };
        tokio::spawn(async move {
            let _permit = permit;
            // The hub may finish after the local pairing or consent was withdrawn.
            if !shared.authorized(&user) {
                shared.lock().media.revoke(&minted);
                return;
            }
            if (!minted.is_empty() && (shared.options.airgapped)())
                || callback.at.elapsed() >= shared.options.callback_window
                || !shared.post(callback.url, &body).await
            {
                // The page goes back as it was: its image URLs die and the next take mints new ones.
                shared.lock().media.revoke(&minted);
                shared.restore_page(&user, taken);
            } else if let Some(chat) = shared.lock().chats.get_mut(&user) {
                chat.mark_shown(&taken);
            }
        });
    }

    async fn render(&self, out: Outbound) {
        let chat_key = out.chat().to_string();
        let Some(user) = chat_key.strip_prefix("kakao:").filter(|user| valid_user_key(user)) else { return };
        if !self.shared.authorized(user) { return; }
        let user = user.to_string();
        let mut unseen = Vec::new();
        {
            let mut state = self.shared.lock();
            // Only a chat that has written: nothing is queued for a key this node never heard from.
            let Some(chat) = state.chats.get_mut(&user) else {
                drop(state);
                if let Outbound::Approval { id, .. } = out {
                    self.shared.not_shown(&user, vec![id]);
                }
                return;
            };
            match out {
                Outbound::Message { markdown, .. } | Outbound::Report { markdown, .. } => unseen.extend(push_text(chat, &flatten(&markdown))),
                Outbound::Notice { text, .. } => unseen.extend(push_text(chat, &flatten(&text))),
                Outbound::RepoTypedRefusal { .. } => unseen.extend(push_text(chat, "Repo work happens in the app.")),
                Outbound::Approval { id, text, options, .. } => {
                    if !valid_nonce(&id) || options.is_empty() {
                        return;
                    }
                    // Bounded: a nonce already shown (no longer in the outbox) makes room first; with none to
                    // spare the approval is declined, so that nobody answers what they did not see.
                    let (text, labels) = crate::offer::on_buttons("kakao", &text, &options);
                    let text = flatten(&text);
                    let room = chat.approvals.len() < MAX_APPROVALS || chat.make_room_for_an_approval();
                    if !room || text.chars().count() > APPROVAL_TEXT || !crate::offer::can_be_offered("kakao", &options) {
                        unseen.push(id);
                    } else {
                        chat.approvals.insert(id.clone(), Approval { choices: options.len(), shown: false });
                        chat.outbox.push_back(Item::Approval { id, text, options: labels });
                        unseen.extend(cap(chat));
                    }
                }
                Outbound::ApprovalClosed { id, .. } => {
                    chat.approvals.remove(&id);
                    chat.outbox.retain(|item| !matches!(item, Item::Approval { id: queued, .. } if *queued == id));
                    return;
                }
                Outbound::WecomCallback { .. } => {},
                Outbound::TurnEnded { .. } => {
                    chat.working = false;
                    return;
                }
                Outbound::File { bytes, .. } => {
                    if !self.shared.options.images || self.shared.options.media_base.is_none() || (self.shared.options.airgapped)() { return; }
                    let lang = chat.lang.unwrap_or(Lang::En);
                    if let Some(mime) = sniff_image(&bytes).filter(|_| bytes.len() <= MAX_IMAGE_OUT)
                        && let Ok(slot) = self.shared.image_slots.clone().try_acquire_owned()
                    {
                        chat.outbox.push_back(Item::Image(Arc::new(QueuedImage { bytes: Arc::new(bytes), mime, _slot: slot })));
                        unseen.extend(cap(chat));
                    } else {
                        unseen.extend(push_text(chat, &lines::render(&Line::ImageNotSent, lang)));
                    }
                }
                // Kakao has no edit operation. Its callback sends one waiting page or the answer.
                Outbound::Draft { .. } | Outbound::RepoNotice { .. } | Outbound::ThreadNamed { .. } => return,
                // The hub offers node pairing only to NODE_PAIR_KINDS.
                Outbound::NodePairApproval { .. } => return,
            }
        }
        self.shared.not_shown(&user, unseen);
        self.deliver(&user).await;
    }

    /// Sends the waiting page through the callback, when there is one in its window.
    async fn deliver(&self, user: &str) {
        let (url, page) = {
            let mut guard = self.shared.lock();
            let state = &mut *guard;
            let Some(chat) = state.chats.get_mut(user) else { return };
            if chat.outbox.is_empty() {
                return;
            }
            let window = self.shared.options.callback_window;
            if chat.callback.as_ref().is_some_and(|c| c.at.elapsed() >= window) {
                chat.callback = None;
            }
            let Some(callback) = chat.callback.take() else { return };
            let lang = chat.lang.unwrap_or(Lang::En);
            let options = &self.shared.options;
            let page = take_page(chat, lang, &mut Minter { media: &mut state.media, window: window.saturating_sub(callback.at.elapsed()), base: media_base(options), user });
            (callback, page)
        };
        let body = reply_outputs(&page.outputs, &page.quick);
        self.spawn_post(user.to_string(), url, body, page.taken, page.minted);
    }
}

/// One try held against the pairing limit while the primary is asked about its code. Dropped before it
/// was settled (the redeem's task died), it gives its place back and charges no wrong code.
struct Reservation {
    shared: Arc<Shared>,
    held: bool,
}

impl Reservation {
    fn new(shared: &Arc<Shared>, state: &mut State) -> Reservation {
        state.pending_redemptions += 1;
        Reservation { shared: shared.clone(), held: true }
    }

    /// Asks the primary through `redeem` and settles the try with its answer: only a refused code counts.
    async fn redeem<T>(mut self, redeem: impl Future<Output = Result<T, crate::bindings::Refused>>) -> Result<T, crate::bindings::Refused> {
        let result = redeem.await;
        self.held = false;
        let mut state = self.shared.lock();
        state.pending_redemptions -= 1;
        match &result {
            Ok(_) => state.right_code(),
            Err(crate::bindings::Refused::Invalid) => state.wrong_code(),
            Err(_) => {}
        }
        drop(state);
        result
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.held {
            self.shared.lock().pending_redemptions -= 1;
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn same_setup(&self, config: &KakaoConfig) -> bool {
        config.bot_id == self.bot_id && config.consented == self.consented && config.setup_id == self.setup_id
    }

    fn is_paired(&self, user: &str) -> bool {
        if !valid_user_key(user) {
            return false;
        }
        let Some(config) = KakaoConfig::load(&self.dir).filter(|config| self.same_setup(config)) else { return false };
        if self.options.accounts {
            // With accounts only a binding the primary minted counts, never `users` of kakao.json.
            crate::bindings::Bindings::load(&self.dir).get(ADAPTER, user).is_some()
        } else {
            config.users.contains(user)
        }
    }

    /// Recheck the live setup and forget cached and undelivered data for a revoked key.
    fn authorized(&self, user: &str) -> bool {
        if self.is_paired(user) { return true; }
        let mut state = self.lock();
        state.chats.remove(user);
        state.seen.retain(|entry| entry.user != user);
        state.media.live.retain(|_, image| image.user != user);
        false
    }

    fn restore_page(&self, user: &str, taken: Vec<Item>) {
        if taken.is_empty() || !self.authorized(user) { return; }
        if let Some(chat) = self.lock().chats.get_mut(user) {
            for item in taken.into_iter().rev() {
                if matches!(&item, Item::Approval { id, .. } if !chat.approvals.contains_key(id)) {
                    continue;
                }
                chat.outbox.push_front(item);
            }
            let mut unseen = Vec::new();
            while chat.outbox.len() > MAX_OUTBOX {
                if let Some(Item::Approval { id, .. }) = chat.outbox.pop_back() {
                    chat.approvals.remove(&id);
                    unseen.push(id);
                }
            }
            self.not_shown(user, unseen);
        }
    }

    /// Tells the hub which approvals the user will not see here: a typed yes must not answer them.
    fn not_shown(&self, user: &str, approvals: Vec<String>) {
        for approval in approvals {
            eprintln!("ragon chat: KakaoTalk: a request could not be shown; it is declined");
            let message = Inbound::NotShown { chat: chat_key(user), approval };
            if let Err(mpsc::error::TrySendError::Full(message)) = self.hub.try_send(message) {
                let hub = self.hub.clone();
                tokio::spawn(async move { hub.send(message).await });
            }
        }
    }

    /// Posts a callback reply; true when Kakao took it.
    async fn post(&self, url: reqwest::Url, body: &Value) -> bool {
        let Some(client) = &self.client else { return false };
        matches!(client.post(url).json(body).send().await, Ok(response) if response.status().is_success())
    }

    /// The listener's entry. Nothing here waits on the hub; the one await is the account pairing's
    /// redeem, bounded well inside the listener's deadline.
    async fn handle(self: &Arc<Self>, body: &[u8]) -> Option<Vec<u8>> {
        if body.len() > hooks::MAX_BODY { return None; }
        let setup = KakaoConfig::load(&self.dir)?;
        if !self.same_setup(&setup) { return None; }
        // Before pairing, the hub and the message log: a channel chatbot answers one-to-one chats only.
        if from_a_group(body) { return None; }
        let paired = |user: &str| self.authorized(user);
        let value = match hooks::gate(body, Some(&self.bot_id), &paired) {
            Gate::Refuse => return self.stranger(body),
            Gate::Pair if self.options.accounts => self.pair_account(body, setup, self.options.pair_wait).await,
            Gate::Pair => self.pair(body),
            Gate::Pass if self.options.accounts => match self.revoked(body).await {
                Some(left) => self.pair_account(body, setup, left).await,
                None => self.pass(body),
            },
            Gate::Pass => self.pass(body),
        }?;
        serde_json::to_vec(&value).ok()
    }

    /// A request for the configured bot from a key that is not paired: one fixed line a day.
    fn stranger(&self, body: &[u8]) -> Option<Vec<u8>> {
        // The gate with every key "paired" tells the right bot from the wrong one.
        if hooks::gate(body, Some(&self.bot_id), &|_| true) != Gate::Pass {
            return None;
        }
        let request = Request::parse(body)?;
        let mut state = self.lock();
        self.stranger_line(&mut state, &request)
    }

    /// The once-a-day line, under the caller's lock.
    fn stranger_line(&self, state: &mut State, request: &Request) -> Option<Vec<u8>> {
        let now = Instant::now();
        let every = self.options.unpaired_every;
        if state.strangers.len() >= MAX_STRANGERS && !state.strangers.contains_key(&request.user) {
            state.strangers.retain(|_, at| now.duration_since(*at) < every);
            if state.strangers.len() >= MAX_STRANGERS {
                return None;
            }
        }
        if state.strangers.get(&request.user).is_some_and(|at| now.duration_since(*at) < every) {
            return None;
        }
        state.strangers.insert(request.user.clone(), now);
        let line = if self.options.accounts && crate::bindings::set_up_elsewhere(&self.dir) {
            crate::bindings::stopped_line(ADAPTER)
        } else {
            lines::render(&Line::NotPaired, lines::pick(&request.utterance, None))
        };
        serde_json::to_vec(&reply(&[line], &[])).ok()
    }

    fn pair(&self, body: &[u8]) -> Option<Value> {
        let request = Request::parse(body)?;
        let lang = lines::pick(&request.utterance, None);
        let say = |line: Line<'_>| Some(reply(&[lines::render(&line, lang)], &[]));
        let code = request.utterance.trim_start().strip_prefix("/pair")?;
        let Ok(_guard) = setup_lock(&self.dir) else { return say(Line::Failed) };
        let Some(mut config) = KakaoConfig::load(&self.dir).filter(|config| self.same_setup(config)) else { return say(Line::Failed) };
        let mut state = self.lock();
        if !(code.is_empty() || code.starts_with(char::is_whitespace)) || self.options.accounts {
            // Not a pairing attempt: a stranger like any other, once a day.
            return self.stranger_line(&mut state, &request).and_then(|bytes| serde_json::from_slice(&bytes).ok());
        }
        if state.pairing_locked(self.options.pairing_attempts, self.options.pairing_window) {
            return None;
        }
        let code = code.trim();
        if code.is_empty() || !take_pairing_code(&self.dir, code) {
            state.wrong_code();
            return say(Line::WrongCode);
        }
        state.right_code();
        config.users.insert(request.user.clone());
        if config.save(&self.dir).is_err() {
            return say(Line::Failed);
        }
        say(Line::Paired)
    }


    /// How much of the reply's time is left once a paired key that sends `/pair` was found revoked and
    /// its binding dropped; `None` when it stands, the primary did not say in time, or pairing is
    /// locked: the hub answers those.
    async fn revoked(&self, body: &[u8]) -> Option<Duration> {
        let request = Request::parse(body)?;
        let code = request.utterance.trim_start().strip_prefix("/pair")?;
        if !(code.is_empty() || code.starts_with(char::is_whitespace)) || self.lock().pairing_locked(self.options.pairing_attempts, self.options.pairing_window) {
            return None;
        }
        let asked = Instant::now();
        let home = crate::bindings::home_of(&self.dir);
        let dropped = tokio::time::timeout(self.options.pair_wait, crate::bindings::forget_revoked(&self.dir, &home, ADAPTER, &request.user)).await;
        if dropped != Ok(true) {
            return None;
        }
        // Clears what was kept for the revoked key.
        self.authorized(&request.user);
        Some(self.options.pair_wait.saturating_sub(asked.elapsed()))
    }

    /// `/pair <code>` on a node with accounts: the code is redeemed at the primary, which binds this
    /// `botUserKey` to the code's user; the binding (and its key) is saved in `bindings.json`. The
    /// redeem runs as its own task, so a slow primary costs this reply (a "try again" line) but never
    /// strands a code that was redeemed. Wrong codes count like the local ones.
    async fn pair_account(self: &Arc<Self>, body: &[u8], setup: KakaoConfig, wait: Duration) -> Option<Value> {
        let request = Request::parse(body)?;
        let lang = lines::pick(&request.utterance, None);
        let say = |line: Line<'_>| Some(reply(&[lines::render(&line, lang)], &[]));
        let code = request.utterance.trim_start().strip_prefix("/pair")?;
        if !(code.is_empty() || code.starts_with(char::is_whitespace)) {
            let mut state = self.lock();
            return self.stranger_line(&mut state, &request).and_then(|bytes| serde_json::from_slice(&bytes).ok());
        }
        let code = code.trim().to_ascii_uppercase();
        let reservation = {
            let mut state = self.lock();
            if state.pairing_locked(self.options.pairing_attempts, self.options.pairing_window)
                || state.pending_redemptions >= 16 { return None; }
            if !crate::bindings::looks_like_code(&code) || !valid_user_key(&request.user) {
                state.wrong_code();
                return say(Line::WrongCode);
            }
            Reservation::new(self, &mut state)
        };
        let dir = self.dir.clone();
        let user = request.user;
        let task = tokio::spawn(reservation.redeem(async move {
            let home = crate::bindings::home_of(&dir);
            crate::bindings::pair_kakao(&dir, &home, &code, &user, &setup).await
        }));
        match tokio::time::timeout(wait, task).await {
            Ok(Ok(Ok(_))) => say(Line::Paired),
            Ok(Ok(Err(crate::bindings::Refused::Invalid))) => say(Line::WrongCode),
            Ok(Ok(Err(crate::bindings::Refused::Unreachable))) => say(Line::CodeNotChecked),
            _ => say(Line::Failed),
        }
    }

    /// A request from a paired key.
    fn pass(self: &Arc<Self>, body: &[u8]) -> Option<Value> {
        let request = Request::parse(body)?;
        let callback = request.callback.as_deref().and_then(|text| self.accept_callback(text));
        let id = request.id.clone().map(RequestId::Vendor).unwrap_or_else(|| RequestId::Fallback {
            text: request.utterance.clone(), block: request.block.clone(), timestamp: request.timestamp.clone(),
            media: if self.options.images { request.media.clone() } else { Attached::None },
            callback: if request.timestamp.is_none() { request.callback.clone() } else { None },
        });
        let mut state = self.lock();
        let now = Instant::now();
        if let Some(entry) = state.seen.iter().find(|entry| entry.user == request.user && entry.id == id
            && (entry.stable || now.duration_since(entry.at) < self.options.duplicate_window)) {
            return serde_json::from_slice(&entry.reply).ok();
        }
        if !state.chats.contains_key(&request.user) && state.chats.len() >= MAX_CHATS { return None; }
        let value = self.route(&mut state, &request, callback);
        if let Ok(bytes) = serde_json::to_vec(&value) {
            let stable = request.id.is_some() || request.timestamp.is_some() || request.callback.is_some();
            state.seen.push_back(Seen { user: request.user, id, at: now, stable, reply: bytes });
            while state.seen.len() > SEEN {
                state.seen.pop_front();
            }
        }
        Some(value)
    }

    fn accept_callback(&self, text: &str) -> Option<reqwest::Url> {
        if text.len() > 2048 || self.client.is_none() {
            return None;
        }
        let url = reqwest::Url::parse(text).ok()?;
        (self.options.callback_ok)(&url).then_some(url)
    }

    fn route(self: &Arc<Self>, state: &mut State, request: &Request, callback: Option<reqwest::Url>) -> Value {
        let lang = lines::pick(&request.utterance, None);
        let user = request.user.clone();
        let chat = state.chats.entry(user.clone()).or_default();
        let mut minter = Minter { media: &mut state.media, window: self.options.callback_window, base: media_base(&self.options), user: &user };
        chat.lang = Some(lang);
        let window = self.options.callback_window;
        if chat.callback.as_ref().is_some_and(|c| c.at.elapsed() >= window) {
            chat.callback = None;
        }
        if self.options.images && request.media != Attached::None {
            let say = |line: Line<'_>| reply(&[lines::render(&line, lang)], &[]);
            if (self.options.airgapped)() { return say(Line::Airgapped); }
            let Attached::Some(kind, url) = &request.media else { return say(Line::ImageFailed) };
            if kind != "image" { return say(Line::ImagesOnly); }
            let Some(parsed) = self.accept_media(url) else { return say(Line::ImageFailed) };
            if !chat.outbox.is_empty() { return fetch(chat, lang, &mut minter); }
            if chat.fetching { return say(Line::ImageFailed); }
            let Ok(permit) = self.fetches.clone().try_acquire_owned() else { return say(Line::ImageFailed) };
            chat.fetching = true;
            self.spawn_fetch(user, parsed, caption_of(&request.utterance, url), lang, permit);
            return self.started(chat, callback, lang);
        }
        let text = request.utterance.trim();
        let (command, argument) = match text.split_once(char::is_whitespace) {
            Some((command, rest)) => (command, rest.trim()),
            None => (text, ""),
        };
        match command {
            "/answer" | "/more" => fetch(chat, lang, &mut minter),
            _ if chat.fetching => reply(&[lines::render(&Line::StillWorking, lang)], &[quick(Line::LabelAnswer, "/answer", lang)]),
            "/approve" | "/decline" | "/pick" => {
                let mut words = argument.split_whitespace();
                let nonce = words.next().unwrap_or("");
                let options = chat.approvals.get(nonce).filter(|a| a.shown).map(|a| a.choices);
                let choice = match (command, options) {
                    (_, None) => None,
                    ("/approve", Some(_)) => Some(0),
                    ("/decline", Some(count)) => Some(count - 1),
                    (_, Some(count)) => words.next().and_then(|n| ragon_web_server::ascii_uint::<usize>(n)).filter(|n| *n < count),
                };
                // A tap is exactly the text of its quick reply: with more words behind it, it is not one.
                let choice = choice.filter(|_| words.next().is_none());
                let Some(choice) = choice else { return reply(&[lines::render(&Line::NothingPending, lang)], &[]) };
                if self.hub.try_send(Inbound::Answer { chat: chat_key(&user), approval: nonce.to_string(), choice }).is_err() {
                    return reply(&[lines::render(&Line::Failed, lang)], &[]);
                }
                chat.approvals.remove(nonce);
                chat.outbox.retain(|item| !matches!(item, Item::Approval { id, .. } if id == nonce));
                self.started(chat, callback, lang)
            }
            _ => {
                if text.is_empty() {
                    return reply(&[lines::render(&Line::NothingPending, lang)], &[]);
                }
                // Something is stored that its user has not read (an answer, or an approval whose
                // callback was spent): this message fetches it and is not forwarded.
                // A slash word is a command for the hub (`/stop`, `/new`): it cannot answer an approval.
                if !chat.outbox.is_empty() && !text.starts_with('/') {
                    return fetch(chat, lang, &mut minter);
                }
                // An approval is on its way to the phone: this was written before it could be read.
                if chat.approvals.values().any(|approval| !approval.shown) && !text.starts_with('/') {
                    return reply(&[lines::render(&Line::StillWorking, lang)], &[quick(Line::LabelAnswer, "/answer", lang)]);
                }
                if text.chars().count() > MAX_UTTERANCE { return reply(&[lines::render(&Line::Failed, lang)], &[]); }
                let text = text.to_string();
                if self.hub.try_send(Inbound::Text { chat: chat_key(&user), text }).is_err() {
                    return reply(&[lines::render(&Line::Failed, lang)], &[]);
                }
                self.started(chat, callback, lang)
            }
        }
    }

    fn accept_media(&self, text: &str) -> Option<reqwest::Url> {
        if text.len() > 2048 || self.media_client.is_none() {
            return None;
        }
        let url = reqwest::Url::parse(text).ok()?;
        (self.options.media_ok)(&url).then_some(url)
    }

    /// Fetches an image off the handler's path, then hands it to the hub as an attachment; a failure
    /// is one fixed line through the callback or the Answer reply, and nothing reaches the hub.
    fn spawn_fetch(self: &Arc<Self>, user: String, url: reqwest::Url, caption: String, lang: Lang, permit: tokio::sync::OwnedSemaphorePermit) {
        let shared = self.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let result = if (shared.options.airgapped)() { Err(Fetch::Failed) } else { shared.download(url).await };
            if !shared.authorized(&user) {
                if let Some(chat) = shared.lock().chats.get_mut(&user) { chat.fetching = false; }
                return;
            }
            let mut failed = None;
            let mut unseen = Vec::new();
            {
                let mut state = shared.lock();
                let Some(chat) = state.chats.get_mut(&user) else { return };
                chat.fetching = false;
                match result {
                    _ if (shared.options.airgapped)() => failed = Some(Line::Airgapped),
                    Ok(media) => {
                        // A full hub queue refuses the image outright: one fixed line, nothing queued.
                        if shared.hub.try_send(Inbound::Media { chat: chat_key(&user), text: caption, attachments: vec![media], dropped: Vec::new() }).is_err() {
                            failed = Some(Line::Failed);
                        }
                    }
                    Err(Fetch::TooLarge) => failed = Some(Line::TooLarge),
                    Err(Fetch::Failed) => failed = Some(Line::ImageFailed),
                }
                if let Some(line) = &failed {
                    chat.working = false;
                    unseen = push_text(chat, &lines::render(line, lang));
                }
            }
            shared.not_shown(&user, unseen);
            if failed.is_some() {
                Kakao { shared }.deliver(&user).await;
            }
        });
    }

    /// One image: `https`, an allowed host (checked by the caller), no redirect, a deadline, at most
    /// [`MAX_IMAGE_IN`] bytes counted as they arrive, a PNG, JPEG, GIF or WebP by its first bytes.
    async fn download(&self, url: reqwest::Url) -> Result<Media, Fetch> {
        let client = self.media_client.as_ref().ok_or(Fetch::Failed)?;
        let mut response = client.get(url).send().await.map_err(|_| Fetch::Failed)?;
        if response.status() != reqwest::StatusCode::OK || !response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("image/")) {
            return Err(Fetch::Failed);
        }
        if response.content_length().is_some_and(|n| n > MAX_IMAGE_IN as u64) {
            return Err(Fetch::TooLarge);
        }
        let mut bytes: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Fetch::Failed)? {
            if bytes.len() + chunk.len() > MAX_IMAGE_IN {
                return Err(Fetch::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        let mime = sniff_image(&bytes).ok_or(Fetch::Failed)?;
        let extension = match mime {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            _ => "webp",
        };
        Ok(Media { name: format!("image.{extension}"), mime: mime.to_string(), bytes })
    }

    /// The reply to a request that started or continued a turn: the callback is promised when the
    /// request has one, else the answer waits for the Answer reply.
    fn started(&self, chat: &mut Chat, callback: Option<reqwest::Url>, lang: Lang) -> Value {
        chat.working = true;
        match callback {
            Some(url) => {
                chat.callback = Some(Callback { url, at: Instant::now() });
                json!({ "version": "2.0", "useCallback": true })
            }
            None => reply(&[lines::render(&Line::WorkingTapAnswer, lang)], &[quick(Line::LabelAnswer, "/answer", lang)]),
        }
    }
}

/// The synchronous answer to Answer, More, or a message that finds something stored.
fn fetch(chat: &mut Chat, lang: Lang, minter: &mut Minter<'_>) -> Value {
    if !chat.outbox.is_empty() {
        let page = take_page(chat, lang, minter);
        chat.mark_shown(&page.taken);
        return reply_outputs(&page.outputs, &page.quick);
    }
    if chat.working {
        return reply(&[lines::render(&Line::StillWorking, lang)], &[quick(Line::LabelAnswer, "/answer", lang)]);
    }
    reply(&[lines::render(&Line::NothingPending, lang)], &[])
}

fn media_base(options: &Options) -> Option<&str> {
    options.media_base.as_deref().filter(|_| options.images && !(options.airgapped)())
}

/// What mints an image's URL: the live store, the window and the hooks name's base.
struct Minter<'a> {
    media: &'a mut Live,
    window: Duration,
    base: Option<&'a str>,
    user: &'a str,
}

impl Minter<'_> {
    /// A token and the URL it is served at, or none (no name, or the store is full).
    fn url(&mut self, bytes: &Arc<Vec<u8>>, mime: &'static str) -> Option<(String, String)> {
        let base = self.base?;
        let token = self.media.mint(bytes, mime, self.window, self.user)?;
        Some((token.clone(), format!("{base}{}{token}", hooks::MEDIA_PREFIX)))
    }
}

/// One output of a page before it is JSON.
enum Out {
    Text(String),
    Image(String),
}

/// Takes the next page: up to three outputs (text pieces and images), or one approval.
fn take_page(chat: &mut Chat, lang: Lang, minter: &mut Minter<'_>) -> Page {
    let mut outs: Vec<Out> = Vec::new();
    let mut taken = Vec::new();
    let mut minted = Vec::new();
    let mut quick_replies = Vec::new();
    while outs.len() < OUTPUTS {
        match chat.outbox.front() {
            Some(Item::Text(_)) => {
                if let Some(item) = chat.outbox.pop_front() {
                    if let Item::Text(text) = &item {
                        outs.push(Out::Text(text.clone()));
                    }
                    taken.push(item);
                }
            }
            Some(Item::Image(_)) => {
                if let Some(item) = chat.outbox.pop_front() {
                    if let Item::Image(image) = &item {
                        match minter.url(&image.bytes, image.mime) {
                            Some((token, url)) => {
                                minted.push(token);
                                outs.push(Out::Image(url));
                            }
                            None => outs.push(Out::Text(lines::render(&Line::ImageNotSent, lang))),
                        }
                    }
                    taken.push(item);
                }
            }
            Some(Item::Approval { .. }) if outs.is_empty() => {
                if let Some(item) = chat.outbox.pop_front() {
                    let Item::Approval { id, text, options } = item.clone() else { break };
                    let last = options.len() - 1;
                    for (n, option) in options.iter().enumerate() {
                        // The bridge's own words in the user's language; every other choice as it is.
                        let label = match option.as_str() {
                            "Approve" => lines::render(&Line::LabelApprove, lang),
                            "Approve once" => lines::render(&Line::LabelApproveOnce, lang),
                            "Decline" if n == last => lines::render(&Line::LabelDecline, lang),
                            own => own.to_string(),
                        };
                        // The last is the refusal, also when it is the only one.
                        let text = match n {
                            _ if n == last => format!("/decline {id}"),
                            0 => format!("/approve {id}"),
                            _ => format!("/pick {id} {n}"),
                        };
                        quick_replies.push(Quick { label, text });
                    }
                    taken.push(item);
                    return Page { outputs: vec![text_output(&text)], quick: quick_replies, taken, minted };
                }
            }
            _ => break,
        }
    }
    if !chat.outbox.is_empty() {
        if let Some(Out::Text(last)) = outs.last_mut() {
            let ending = lines::render(&Line::More, lang);
            let keep = 1000 - ending.chars().count();
            *last = format!("{}{ending}", last.chars().take(keep.min(PIECE)).collect::<String>());
        }
        quick_replies.push(quick(Line::LabelMore, "/more", lang));
    }
    let outputs = outs
        .iter()
        .map(|out| match out {
            Out::Text(text) => text_output(text),
            Out::Image(url) => json!({ "simpleImage": { "imageUrl": url, "altText": "image" } }),
        })
        .collect();
    Page { outputs, quick: quick_replies, taken, minted }
}

fn text_output(text: &str) -> Value {
    json!({ "simpleText": { "text": text } })
}

/// The first bytes of a PNG, JPEG, GIF or WebP: the only kinds that cross either way, whatever a
/// name, a header or a URL says.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Why an image did not come.
enum Fetch {
    TooLarge,
    Failed,
}

fn quick(label: Line<'_>, text: &str, lang: Lang) -> Quick {
    Quick { label: lines::render(&label, lang), text: text.to_string() }
}

/// A skill response of plain `simpleText` outputs and quick replies.
fn reply(texts: &[String], quick: &[Quick]) -> Value {
    let outputs: Vec<Value> = texts.iter().map(|text| text_output(text)).collect();
    reply_outputs(&outputs, quick)
}

fn reply_outputs(outputs: &[Value], quick: &[Quick]) -> Value {
    let outputs: Vec<&Value> = outputs.iter().take(OUTPUTS).collect();
    let mut template = json!({ "outputs": outputs });
    if !quick.is_empty() {
        template["quickReplies"] = Value::Array(quick.iter().take(10).map(|q| json!({ "action": "message", "label": q.label, "messageText": q.text })).collect());
    }
    json!({ "version": "2.0", "template": template })
}

/// Queues `text`; returns the approvals that lost their place.
fn push_text(chat: &mut Chat, text: &str) -> Vec<String> {
    let mut pieces = crate::render::split(text, PIECE);
    if pieces.len() > MAX_PIECES {
        pieces.truncate(MAX_PIECES);
        if let Some(last) = pieces.last_mut() {
            *last = format!("{}…", last.chars().take(PIECE - 1).collect::<String>());
        }
    }
    chat.outbox.extend(pieces.into_iter().filter(|piece| !piece.trim().is_empty()).map(Item::Text));
    cap(chat)
}

/// Keeps the outbox bounded; returns the approvals that went with its oldest part.
fn cap(chat: &mut Chat) -> Vec<String> {
    let mut unseen = Vec::new();
    while chat.outbox.len() > MAX_OUTBOX {
        if let Some(Item::Approval { id, .. }) = chat.outbox.pop_front() {
            chat.approvals.remove(&id);
            unseen.push(id);
        }
    }
    unseen
}

// -- the request ------------------------------------------------------------------------------

/// The parts of a skill request the adapter reads.
struct Request {
    media: Attached,
    user: String,
    utterance: String,
    callback: Option<String>,
    block: String,
    id: Option<String>,
    timestamp: Option<String>,
}

/// What the request carries under `params.media`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Attached {
    /// No media object, or an explicit null.
    None,
    /// A media object with a string type and a string url.
    Some(String, String),
    /// A non-null media value without those fields, refused when images are enabled.
    Malformed,
}

impl Attached {
    fn parse(media: Option<&Value>) -> Self {
        let Some(media) = media.filter(|value| !value.is_null()) else { return Self::None };
        match (media.get("type").and_then(Value::as_str), media.get("url").and_then(Value::as_str)) {
            (Some(kind), Some(url)) if !url.is_empty() => Self::Some(kind.to_string(), url.to_string()),
            _ => Self::Malformed,
        }
    }
}

/// The caption that goes with an image: the user's own words, bounded; none when the utterance only
/// repeats the media URL.
fn caption_of(utterance: &str, url: &str) -> String {
    let text = utterance.trim();
    if text.is_empty() || text == url.trim() {
        return String::new();
    }
    text.chars().take(MAX_UTTERANCE).collect()
}

/// Whether a skill request plainly names a group: a filled group or room key, or a kind that says
/// group, room or multi. Only the request, its `userRequest` and their `chat` and `user` objects are
/// read, never the utterance. Anything else is a direct chat, also one that carries a chat id.
fn from_a_group(body: &[u8]) -> bool {
    const GROUP: [&str; 8] =
        ["botGroupKey", "groupKey", "group_id", "groupId", "room_id", "roomId", "chatroom_id", "chatRoomId"];
    const KIND: [&str; 5] = ["type", "chat_type", "chatType", "conversation_type", "conversationType"];
    const PLACES: [&str; 8] = [
        "", "/userRequest", "/chat", "/user", "/userRequest/chat", "/userRequest/user", "/userRequest/chat/properties",
        "/userRequest/user/properties",
    ];
    let Ok(value) = serde_json::from_slice::<Value>(body) else { return false };
    let named = |field: &Value| match field {
        Value::String(text) => !text.is_empty(),
        Value::Number(id) => id.as_i64() != Some(0),
        _ => false,
    };
    let kind = |field: &Value| {
        let kind = field.as_str().unwrap_or_default().to_ascii_lowercase();
        ["group", "room", "multi"].iter().any(|word| kind.contains(word))
    };
    PLACES.iter().filter_map(|place| value.pointer(place)).any(|object| {
        GROUP.iter().filter_map(|key| object.get(*key)).any(named) || KIND.iter().filter_map(|key| object.get(*key)).any(kind)
    })
}

impl Request {
    fn parse(body: &[u8]) -> Option<Request> {
        let value: Value = serde_json::from_slice(body).ok()?;
        let user = value.pointer("/userRequest/user/id")?.as_str().filter(|id| valid_user_key(id))?.to_string();
        let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str).map(str::to_string);
        Some(Request {
            media: Attached::parse(value.pointer("/userRequest/params/media")),
            user,
            utterance: text("/userRequest/utterance").unwrap_or_default(),
            callback: text("/userRequest/callbackUrl").filter(|url| !url.is_empty()),
            block: text("/userRequest/block/id").unwrap_or_default(),
            id: text("/userRequest/requestId").or_else(|| text("/requestId")).filter(|id| !id.is_empty()),
            timestamp: value.pointer("/userRequest/timestamp").or_else(|| value.get("timestamp")).and_then(|v| match v {
                Value::Number(n) => Some(n.to_string()),
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            }),
        })
    }
}

// -- plain text -------------------------------------------------------------------------------

/// `simpleText` is plain: headings become lines, code blocks stay as text, links become
/// "text (url)", emphasis marks go.
pub fn flatten(markdown: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut fenced = false;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            out.push(line.to_string());
            continue;
        }
        let heading = trimmed.trim_start_matches('#');
        let line = if heading.len() < trimmed.len() && trimmed.len() - heading.len() <= 6 && heading.starts_with(' ') { heading.trim_start() } else { line };
        out.push(inline(line));
    }
    let mut text = out.join("\n");
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    text.trim().to_string()
}

fn inline(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            // What stands between two of them is code, as it is.
            '`' => match chars[i + 1..].iter().position(|c| *c == '`') {
                Some(end) => {
                    out.extend(&chars[i + 1..i + 1 + end]);
                    i += end + 2;
                }
                None => i += 1,
            },
            '*' if chars.get(i + 1) == Some(&'*') => i += 2,
            '!' if chars.get(i + 1) == Some(&'[') => i += 1,
            '[' => {
                // [text](url)
                let close = chars[i + 1..].iter().position(|c| *c == ']').map(|p| i + 1 + p);
                let link = close.filter(|c| chars.get(c + 1) == Some(&'(')).and_then(|c| chars[c + 2..].iter().position(|ch| *ch == ')').map(|p| (c, c + 2 + p)));
                match link {
                    Some((c, end)) => {
                        let label: String = chars[i + 1..c].iter().collect();
                        let url: String = chars[c + 2..end].iter().collect();
                        out.push_str(&if label.is_empty() { url } else { format!("{label} ({url})") });
                        i = end + 1;
                    }
                    None => {
                        out.push('[');
                        i += 1;
                    }
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    const HOOKS_ORIGIN: &str = "https://hooks.test";
    const TEST_WAIT: Duration = Duration::from_secs(3);

    fn paired_config(dir: &std::path::Path) -> KakaoConfig {
        let mut config = KakaoConfig::new("bot-1");
        config.users.insert("paired".into());
        config.save(dir).unwrap();
        config
    }

    /// A redeem task that dies (a panic, an abort) gives its place in the limit back, so it can never
    /// lock pairing for good, and charges no wrong code. A refused code is charged as before.
    #[tokio::test]
    async fn a_redeem_task_that_dies_frees_its_reservation() {
        use crate::bindings::Refused;
        let dir = tempfile::tempdir().unwrap();
        let config = paired_config(dir.path());
        let (hub, _inbound) = mpsc::channel(1);
        let shared = Kakao::new(dir.path().into(), &config, hub, Options::new(&config)).shared;
        let counts = || {
            let state = shared.lock();
            (state.pending_redemptions, state.wrong_codes)
        };
        let reserve = || Reservation::new(&shared, &mut shared.lock());

        let panicking = tokio::spawn(reserve().redeem::<()>(async { panic!("the redeem died") }));
        assert!(panicking.await.unwrap_err().is_panic());
        assert_eq!(counts(), (0, 0), "after a panic");

        let hanging = tokio::spawn(reserve().redeem::<()>(std::future::pending()));
        tokio::task::yield_now().await;
        assert_eq!(counts(), (1, 0), "held while the primary is asked");
        hanging.abort();
        assert!(hanging.await.unwrap_err().is_cancelled());
        assert_eq!(counts(), (0, 0), "after an abort");

        assert!(reserve().redeem::<()>(async { Err(Refused::Unreachable) }).await.is_err());
        assert_eq!(counts(), (0, 0), "an outage is no wrong code");
        assert!(reserve().redeem::<()>(async { Err(Refused::Invalid) }).await.is_err());
        assert_eq!(counts(), (0, 1), "a refused code is");
        assert!(reserve().redeem(async { Ok(()) }).await.is_ok());
        assert_eq!(counts(), (0, 0), "a right code clears the count");
    }

    fn request(text: &str, params: Value) -> Vec<u8> {
        json!({
            "bot": {"id": "bot-1"},
            "userRequest": {"user": {"id": "paired"}, "utterance": text, "params": params}
        }).to_string().into_bytes()
    }

    async fn send(adapter: &Kakao, text: &str, params: Value) -> Value {
        let response = (adapter.handler())(request(text, params)).await.unwrap();
        serde_json::from_slice(&response).unwrap()
    }

    fn response_text(response: &Value) -> &Value {
        &response["template"]["outputs"][0]["simpleText"]["text"]
    }

    fn local_media_client() -> reqwest::Client {
        media_client_builder().no_proxy().build().unwrap()
    }

    async fn serve(app: axum::Router) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, server)
    }

    fn image_file(bytes: Vec<u8>) -> Outbound {
        Outbound::File { chat: chat_key("paired"), name: "test.png".into(), bytes }
    }

    fn image_token(response: &Value) -> &str {
        response.pointer("/template/outputs/0/simpleImage/imageUrl")
            .and_then(Value::as_str)
            .and_then(|url| url.strip_prefix("https://hooks.test/kakao-media/"))
            .expect("image uses hooks origin")
    }

    #[tokio::test]
    async fn image_switch_controls_download_and_delivery() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = requests.clone();
        let app = axum::Router::new().route("/image", axum::routing::get(move || {
            let counted = counted.clone();
            async move {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                ([(axum::http::header::CONTENT_TYPE, "image/png")], b"\x89PNG\r\n\x1a\n".as_slice())
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for enabled in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let config = paired_config(dir.path());
            let (hub, mut inbound) = mpsc::channel(4);
            let image = format!("http://{address}/image");
            let allowed = image.clone();
            let adapter = Kakao::new(dir.path().into(), &config, hub, Options {
                images: enabled,
                media_base: Some(HOOKS_ORIGIN.into()),
                media_client: Some(local_media_client()),
                media_ok: Arc::new(move |url| url.as_str() == allowed),
                ..Options::new(&config)
            });
            let initial = send(&adapter, "a caption", json!({"media": {"type": "image", "url": image}})).await;
            if enabled {
                let received = timeout(TEST_WAIT, inbound.recv()).await.unwrap();
                let Some(Inbound::Media { text, attachments, .. }) = received else { panic!("expected an image turn") };
                assert_eq!(text, "a caption");
                assert_eq!(attachments[0].mime, "image/png");
                assert_eq!(attachments[0].bytes, PNG);
            } else {
                assert!(matches!(inbound.try_recv(), Ok(Inbound::Text { chat, text }) if chat == chat_key("paired") && text == "a caption"));
                assert_eq!(send(&adapter, "a caption", json!({})).await, initial, "ignored media does not change retry identity");
                assert!(matches!(inbound.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
            }
            assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), usize::from(enabled));

            send(&adapter, "ordinary text", json!({"media": null})).await;
            assert!(matches!(inbound.try_recv(), Ok(Inbound::Text { text, .. }) if text == "ordinary text"));
            send(&adapter, "ordinary text", json!({})).await;
            assert!(matches!(inbound.try_recv(), Err(mpsc::error::TryRecvError::Empty)));

            adapter.render(image_file(PNG.to_vec())).await;
            let response = send(&adapter, "/answer", json!({})).await;
            if enabled {
                let token = image_token(&response);
                let serve = adapter.media().expect("media route");
                let served = serve(token).expect("image available once");
                assert_eq!(served.mime, "image/png");
                assert_eq!(served.bytes.as_slice(), PNG);
                assert!(serve(token).is_none());
            } else {
                assert!(response.pointer("/template/outputs/0/simpleImage").is_none());
                assert!(adapter.media().is_none());
            }
        }
        server.abort();
    }

    #[tokio::test]
    async fn image_urls_use_the_default_https_host_allowlist() {
        let dir = tempfile::tempdir().unwrap();
        let config = paired_config(dir.path());
        let (hub, mut inbound) = mpsc::channel(4);
        let adapter = Kakao::new(dir.path().into(), &config, hub, Options {
            images: true,
            ..Options::new(&config)
        });
        for allowed in ["https://talk.kakaocdn.net/image", "https://k.kakaocdn.net/image"] {
            assert!(adapter.shared.accept_media(allowed).is_some(), "{allowed}");
        }
        for refused in [
            "https://images.example/image",
            "http://talk.kakaocdn.net/image",
            "https://talk.kakaocdn.net:8443/image",
            "https://bot-api.kakao.com/image",
        ] {
            // Check before starting a fetch, so even a failed assertion stays offline.
            assert!(adapter.shared.accept_media(refused).is_none(), "{refused}");
            let response = send(&adapter, "image", json!({"media": {"type": "image", "url": refused}})).await;
            assert_eq!(response_text(&response), &lines::render(&Line::ImageFailed, Lang::En));
        }
        assert!(matches!(inbound.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    }

    #[tokio::test]
    async fn image_download_checks_status_type_bytes_size_and_redirects() {
        use axum::body::{Body, Bytes};
        use axum::http::{StatusCode, header::CONTENT_TYPE};
        use axum::response::Redirect;
        use axum::routing::get;

        let app = axum::Router::new()
            .route("/png", get(|| async { ([(CONTENT_TYPE, "image/png")], PNG) }))
            .route("/redirect", get(|| async { Redirect::temporary("/png") }))
            .route("/missing", get(|| async { (StatusCode::NOT_FOUND, [(CONTENT_TYPE, "image/png")], PNG) }))
            .route("/text", get(|| async { ([(CONTENT_TYPE, "text/plain")], PNG) }))
            .route("/wrong-bytes", get(|| async { ([(CONTENT_TYPE, "image/png")], "plain text") }))
            .route("/stream", get(|| async {
                // The stream has no Content-Length. Cross 20 MiB in multiple chunks.
                let mut first = vec![0; 1024 * 1024];
                first[..PNG.len()].copy_from_slice(PNG);
                let rest = Bytes::from(vec![0; 1024 * 1024]);
                let stream = futures::stream::iter(
                    std::iter::once(Bytes::from(first)).chain(std::iter::repeat_n(rest, 20))
                        .map(Ok::<_, std::convert::Infallible>)
                );
                ([(CONTENT_TYPE, "image/png")], Body::from_stream(stream))
            }));
        let (base, server) = serve(app).await;
        let dir = tempfile::tempdir().unwrap();
        let config = paired_config(dir.path());
        let (hub, _) = mpsc::channel(4);
        let adapter = Kakao::new(dir.path().into(), &config, hub, Options {
            images: true,
            media_client: Some(local_media_client()),
            ..Options::new(&config)
        });
        let url = |path| reqwest::Url::parse(&format!("{base}/{path}")).unwrap();
        let png = adapter.shared.download(url("png")).await;
        assert!(matches!(png, Ok(media) if media.mime == "image/png" && media.bytes == PNG));
        for path in ["redirect", "missing", "text", "wrong-bytes"] {
            assert!(matches!(adapter.shared.download(url(path)).await, Err(Fetch::Failed)), "{path}");
        }
        let response = adapter.shared.media_client.as_ref().unwrap().get(url("stream")).send().await.unwrap();
        assert_eq!(response.content_length(), None);
        drop(response);
        assert!(matches!(adapter.shared.download(url("stream")).await, Err(Fetch::TooLarge)));
        server.abort();
    }

    // A loopback peer that accepts the request and then leaves the connection open. For HTTP it
    // can declare a body without producing it. For HTTPS it stops during connection setup.
    async fn stalled_peer(reply: &'static [u8]) -> (std::net::SocketAddr, tokio::sync::oneshot::Receiver<()>, JoinHandle<()>) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (ready, observed) = tokio::sync::oneshot::channel();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut first = [0; 1];
            socket.read_exact(&mut first).await.unwrap();
            socket.write_all(reply).await.unwrap();
            let _ = ready.send(());
            std::future::pending::<()>().await;
            drop(socket);
        });
        (addr, observed, peer)
    }

    #[tokio::test]
    async fn oversized_content_length_is_refused_before_reading_the_body() {
        let (addr, _, peer) = stalled_peer(b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 20971521\r\n\r\n").await;
        let dir = tempfile::tempdir().unwrap();
        let config = paired_config(dir.path());
        let (hub, _) = mpsc::channel(4);
        let adapter = Kakao::new(dir.path().into(), &config, hub, Options {
            images: true,
            media_client: Some(local_media_client()),
            ..Options::new(&config)
        });
        let url = reqwest::Url::parse(&format!("http://{addr}/image")).unwrap();
        assert!(matches!(timeout(TEST_WAIT, adapter.shared.download(url)).await, Ok(Err(Fetch::TooLarge))));
        peer.abort();
    }

    #[tokio::test]
    async fn image_client_bounds_connection_setup_and_the_whole_response() {
        let client = local_media_client();
        let (addr, connected, peer) = stalled_peer(b"").await;
        let connecting = tokio::spawn(client.get(format!("https://{addr}/image")).send());
        timeout(TEST_WAIT, connected).await.unwrap().unwrap();
        tokio::time::pause();
        let result = timeout(Duration::from_secs(9), connecting).await.expect("connection deadline").unwrap();
        assert!(result.unwrap_err().is_timeout());
        tokio::time::resume();
        peer.abort();

        let (addr, _, peer) = stalled_peer(b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 8\r\n\r\n").await;
        let response = timeout(TEST_WAIT, client.get(format!("http://{addr}/image")).send()).await.unwrap().unwrap();
        tokio::time::pause();
        let result = timeout(Duration::from_secs(61), response.bytes()).await.expect("whole response deadline");
        assert!(result.unwrap_err().is_timeout());
        peer.abort();
    }

    #[tokio::test]
    async fn air_gap_blocks_image_receipt_and_discards_an_in_flight_download() {
        use tokio::sync::{Notify, Semaphore};

        let requested = Arc::new(Notify::new());
        let release = Arc::new(Semaphore::new(0));
        let (request_seen, finish_response) = (requested.clone(), release.clone());
        let (base, server) = serve(axum::Router::new().route("/image", axum::routing::get(move || {
            let (request_seen, finish_response) = (request_seen.clone(), finish_response.clone());
            async move {
                request_seen.notify_one();
                let _permit = finish_response.acquire().await.unwrap();
                ([(axum::http::header::CONTENT_TYPE, "image/png")], PNG)
            }
        }))).await;
        let image = format!("{base}/image");
        let allowed = image.clone();
        let air_gap = Arc::new(AtomicBool::new(true));
        let read_air_gap = air_gap.clone();
        let dir = tempfile::tempdir().unwrap();
        let config = paired_config(dir.path());
        let (hub, mut inbound) = mpsc::channel(4);
        let adapter = Kakao::new(dir.path().into(), &config, hub, Options {
            images: true,
            airgapped: Arc::new(move || read_air_gap.load(Ordering::SeqCst)),
            media_ok: Arc::new(move |url| url.as_str() == allowed),
            media_client: Some(local_media_client()),
            ..Options::new(&config)
        });
        let params = json!({"media": {"type": "image", "url": image}});
        let blocked = send(&adapter, "blocked image", params.clone()).await;
        assert_eq!(response_text(&blocked), &lines::render(&Line::Airgapped, Lang::En));
        assert_eq!(adapter.shared.fetches.available_permits(), MAX_FETCHES);

        air_gap.store(false, Ordering::SeqCst);
        send(&adapter, "download started", params).await;
        timeout(TEST_WAIT, requested.notified()).await.unwrap();
        air_gap.store(true, Ordering::SeqCst);
        release.add_permits(1);
        let _fetches = timeout(TEST_WAIT, adapter.shared.fetches.acquire_many(MAX_FETCHES as u32)).await.unwrap().unwrap();
        assert!(matches!(inbound.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        let answer = send(&adapter, "/answer", json!({})).await;
        assert_eq!(response_text(&answer), &lines::render(&Line::Airgapped, Lang::En));
        server.abort();
    }

    #[test]
    fn image_delivery_checks_expiry_pairing_and_air_gap_at_use() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = paired_config(dir.path());
        let (hub, _) = mpsc::channel(4);
        let air_gap = Arc::new(AtomicBool::new(false));
        let read_air_gap = air_gap.clone();
        let adapter = Kakao::new(dir.path().into(), &config, hub, Options {
            images: true,
            media_base: Some(HOOKS_ORIGIN.into()),
            airgapped: Arc::new(move || read_air_gap.load(Ordering::SeqCst)),
            ..Options::new(&config)
        });
        let serve = adapter.media().unwrap();
        let bytes = Arc::new(PNG.to_vec());
        let mint = |window| adapter.shared.lock().media.mint(&bytes, "image/png", window, "paired").unwrap();
        let live = || mint(Duration::from_secs(30));

        assert!(serve(&live()).is_some());
        assert!(serve(&mint(Duration::ZERO)).is_none(), "expired");

        let token = live();
        air_gap.store(true, Ordering::SeqCst);
        assert!(serve(&token).is_none(), "air gap enabled after minting");
        air_gap.store(false, Ordering::SeqCst);
        assert!(serve(&token).is_none(), "denial consumes the token");

        let token = live();
        let second = live();
        config.users.clear();
        config.save(dir.path()).unwrap();
        assert!(serve(&token).is_none(), "pairing revoked after minting");
        config.users.insert("paired".into());
        config.save(dir.path()).unwrap();
        assert!(serve(&second).is_none(), "revocation cleared the user's other tokens");
    }

    #[tokio::test]
    async fn failed_image_callback_revokes_its_url_and_answer_mints_a_fresh_one() {
        let (posted, mut received) = mpsc::channel(1);
        let (base, server) = serve(axum::Router::new().route("/callback", axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let posted = posted.clone();
            async move {
                posted.send(body).await.unwrap();
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            }
        }))).await;
        let callback = format!("{base}/callback");
        let allowed = callback.clone();
        let dir = tempfile::tempdir().unwrap();
        let config = paired_config(dir.path());
        let (hub, _inbound) = mpsc::channel(4);
        let adapter = Kakao::new(dir.path().into(), &config, hub, Options {
            images: true,
            media_base: Some(HOOKS_ORIGIN.into()),
            callback_ok: Arc::new(move |url| url.as_str() == allowed),
            client: Some(client_builder().no_proxy().build().unwrap()),
            ..Options::new(&config)
        });
        let mut start: Value = serde_json::from_slice(&request("draw", json!({}))).unwrap();
        start["userRequest"]["callbackUrl"] = json!(callback);
        (adapter.handler())(serde_json::to_vec(&start).unwrap()).await.unwrap();
        adapter.render(image_file(PNG.to_vec())).await;
        let page = timeout(TEST_WAIT, received.recv()).await.unwrap().unwrap();
        let _posts = timeout(TEST_WAIT, adapter.shared.posts.acquire_many(MAX_POSTS as u32)).await.unwrap().unwrap();
        let old = image_token(&page);
        let serve = adapter.media().unwrap();
        assert!(serve(old).is_none());
        let answer = send(&adapter, "/answer", json!({})).await;
        let fresh = image_token(&answer);
        assert_ne!(old, fresh);
        assert_eq!(serve(fresh).unwrap().bytes.as_slice(), PNG);
        server.abort();
    }

    #[tokio::test]
    async fn image_delivery_limits_each_file_to_ten_mib() {
        let dir = tempfile::tempdir().unwrap();
        let config = paired_config(dir.path());
        let (hub, _inbound) = mpsc::channel(4);
        let adapter = Kakao::new(dir.path().into(), &config, hub, Options {
            images: true,
            media_base: Some(HOOKS_ORIGIN.into()),
            ..Options::new(&config)
        });
        send(&adapter, "draw", json!({})).await;
        let mut image = vec![0; 10 * 1024 * 1024 + 1];
        image[..PNG.len()].copy_from_slice(PNG);
        adapter.render(image_file(image.clone())).await;
        let response = send(&adapter, "/answer", json!({})).await;
        assert_eq!(response_text(&response), &lines::render(&Line::ImageNotSent, Lang::En));
        assert!(response.pointer("/template/outputs/0/simpleImage").is_none());
        image.pop();
        adapter.render(image_file(image)).await;
        let response = send(&adapter, "/more", json!({})).await;
        assert_eq!(adapter.media().unwrap()(image_token(&response)).unwrap().bytes.len(), 10 * 1024 * 1024);
    }

    #[test]
    fn refusing_a_callback_slot_releases_the_image_token() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = KakaoConfig::new("bot-1");
        config.users.insert("paired".into());
        config.save(dir.path()).unwrap();
        let (hub, _inbound) = mpsc::channel(4);
        let adapter = Kakao::new(dir.path().into(), &config, hub, Options::new(&config));
        let _held = adapter.shared.posts.clone().try_acquire_many_owned(MAX_POSTS as u32).unwrap();
        let bytes = Arc::new(b"\x89PNG\r\n\x1a\n".to_vec());
        let token = adapter.shared.lock().media.mint(&bytes, "image/png", Duration::from_secs(30), "paired").unwrap();
        adapter.spawn_post("paired".into(), Callback {
            url: reqwest::Url::parse("https://hooks.test/callback").unwrap(),
            at: Instant::now(),
        }, Value::Null, Vec::new(), vec![token.clone()]);
        assert!(adapter.shared.lock().media.take(&token).is_none(), "an undelivered image must release its live slot");
    }

    #[test]
    fn a_bot_user_key_is_short_plain_text() {
        assert!(valid_user_key("c3df6abc_09-x.="));
        assert!(valid_user_key(&"a".repeat(70)));
        assert!(!valid_user_key(&"a".repeat(71)));
        for bad in ["", "a:b", "a/b", "a b", "a\nb", "../x", "kakao:x", "é", ".", "..", ".hidden"] {
            assert!(!valid_user_key(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_callback_goes_only_to_an_https_host_on_the_list() {
        let policy = callback_policy(&[]);
        let ok = |text: &str| policy(&reqwest::Url::parse(text).unwrap());
        assert!(ok("https://bot-api.kakao.com/v1/callback/abc"));
        assert!(ok("https://BOT-API.kakao.com/x"));
        for bad in [
            "http://bot-api.kakao.com/x",
            "https://bot-api.kakao.com.evil.test/x",
            "https://evil.test/bot-api.kakao.com",
            "https://bot-api.kakao.com@evil.test/x",
            "https://user:pw@bot-api.kakao.com/x",
            "https://bot-api.kakao.com:8443/x",
            "https://127.0.0.1/x",
            "file:///etc/passwd",
        ] {
            assert!(!ok(bad), "{bad}");
        }
        let own = callback_policy(&["hooks.example".to_string()]);
        assert!(own(&reqwest::Url::parse("https://hooks.example/x").unwrap()));
        assert!(!own(&reqwest::Url::parse("https://bot-api.kakao.com/x").unwrap()), "a configured list replaces the default");
    }

    #[test]
    fn markdown_is_flattened_for_simple_text() {
        let md = "# Title\n\nSee [the docs](https://x.test/a) and **bold** `code`.\n\n```rust\nlet a = 1;\n```\n\n\n\nEnd";
        assert_eq!(flatten(md), "Title\n\nSee the docs (https://x.test/a) and bold code.\n\nlet a = 1;\n\nEnd");
        assert_eq!(flatten("a [b"), "a [b");
        assert_eq!(flatten("####### seven"), "####### seven");
    }

    fn texts(page: &Page) -> Vec<String> {
        page.outputs.iter().filter_map(|o| o.pointer("/simpleText/text").and_then(Value::as_str).map(str::to_string)).collect()
    }

    fn page(chat: &mut Chat, lang: Lang) -> Page {
        let mut live = Live::default();
        take_page(chat, lang, &mut Minter { media: &mut live, window: Duration::from_secs(1), base: None, user: "" })
    }

    #[test]
    fn a_page_is_three_outputs_and_the_third_says_more() {
        let mut chat = Chat::default();
        for n in 0..5 {
            chat.outbox.push_back(Item::Text(format!("piece {n}")));
        }
        let first = page(&mut chat, Lang::En);
        assert_eq!(texts(&first), ["piece 0", "piece 1", "piece 2… (more)"]);
        assert_eq!(first.quick.len(), 1);
        assert_eq!(first.quick[0].text, "/more");
        let second = page(&mut chat, Lang::En);
        assert_eq!(texts(&second), ["piece 3", "piece 4"]);
        assert!(second.quick.is_empty());
    }

    #[test]
    fn a_full_piece_still_fits_with_its_ending() {
        let mut chat = Chat::default();
        for _ in 0..4 {
            chat.outbox.push_back(Item::Text("x".repeat(PIECE)));
        }
        let page = page(&mut chat, Lang::Ko);
        let texts = texts(&page);
        assert!(texts.iter().all(|t| t.chars().count() <= 1000));
        assert!(texts[2].ends_with("(더 보기)"));
    }

    #[test]
    fn the_config_is_private_and_off_unless_complete() {
        let dir = std::env::temp_dir().join(format!("ragon-kakao-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(KakaoConfig::load(&dir), None);
        let mut config = KakaoConfig::new("bot1");
        config.users.insert("u1".into());
        config.save(&dir).unwrap();
        assert_eq!(KakaoConfig::load(&dir), Some(config.clone()));
        for broken in [
            r#"{"enabled":false,"bot_id":"b","consented":1}"#,
            r#"{"bot_id":"b","consented":1}"#,
            r#"{"enabled":true,"bot_id":"","consented":1}"#,
            r#"{"enabled":true,"bot_id":"b"}"#,
            "not json",
        ] {
            std::fs::write(KakaoConfig::path(&dir), broken).unwrap();
            assert_eq!(KakaoConfig::load(&dir), None, "{broken}");
        }
        std::fs::write(KakaoConfig::path(&dir), r#"{"enabled":true,"bot_id":"b","consented":1,"users":["ok","bad:key","a/b"]}"#).unwrap();
        assert_eq!(KakaoConfig::load(&dir).unwrap().users.into_iter().collect::<Vec<_>>(), ["ok"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_nonce_is_short_plain_text() {
        assert!(valid_nonce("ab-9_Z"));
        assert!(valid_nonce(&"a".repeat(64)));
        assert!(!valid_nonce(&"a".repeat(65)));
        for bad in ["", "a b", "a.b", "a/b", "é", "a\n"] {
            assert!(!valid_nonce(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_skill_request_needs_a_plain_user_key_and_reads_the_rest_loosely() {
        let parse = |v: Value| Request::parse(v.to_string().as_bytes());
        let full = parse(json!({ "requestId": "top", "userRequest": { "user": { "id": "u1" }, "utterance": "hi", "callbackUrl": "https://x.test/cb", "block": { "id": "b1" }, "requestId": "inner", "timestamp": 1700000000 } })).unwrap();
        assert_eq!((full.user.as_str(), full.utterance.as_str(), full.block.as_str()), ("u1", "hi", "b1"));
        assert_eq!(full.callback.as_deref(), Some("https://x.test/cb"));
        assert_eq!(full.id.as_deref(), Some("inner"), "the user request's id wins over the top-level one");
        assert_eq!(full.timestamp.as_deref(), Some("1700000000"));
        let bare = parse(json!({ "requestId": "top", "timestamp": "t1", "userRequest": { "user": { "id": "u1" }, "callbackUrl": "" } })).unwrap();
        assert_eq!((bare.utterance.as_str(), bare.block.as_str(), bare.callback.clone()), ("", "", None));
        assert_eq!((bare.id.as_deref(), bare.timestamp.as_deref()), (Some("top"), Some("t1")));
        assert!(parse(json!({ "userRequest": { "user": { "id": "u1" }, "requestId": "", "timestamp": "" } })).is_some_and(|r| r.id.is_none() && r.timestamp.is_none()));
        for bad in [json!({}), json!({ "userRequest": {} }), json!({ "userRequest": { "user": { "id": 5 } } }), json!({ "userRequest": { "user": { "id": "a:b" } } }), json!({ "userRequest": { "user": { "id": ".." } } })] {
            assert!(parse(bad.clone()).is_none(), "{bad}");
        }
        assert!(Request::parse(b"not json").is_none());
    }

    #[test]
    fn flatten_keeps_an_unclosed_link_and_a_bare_image_label() {
        assert_eq!(flatten("[a](b"), "[a](b");
        assert_eq!(flatten("[](https://x.test)"), "https://x.test");
        assert_eq!(flatten("![alt](https://x.test/i.png)"), "alt (https://x.test/i.png)");
        assert_eq!(flatten("~~~\n# not a heading\n~~~"), "# not a heading");
        assert_eq!(flatten("   \n\n"), "");
    }

    fn pairing_scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-kakao-pair-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_pairing_code_is_eight_digits_works_once_and_needs_kakao_on() {
        let dir = pairing_scratch("once");
        assert!(issue_pairing_code(&dir).is_err(), "no pairing code while Kakao is off");
        KakaoConfig::new("bot1").save(&dir).unwrap();
        let code = issue_pairing_code(&dir).unwrap();
        assert!(code.len() == 8 && code.bytes().all(|b| b.is_ascii_digit()));
        assert!(!take_pairing_code(&dir, "1234567"), "short");
        assert!(!take_pairing_code(&dir, &format!("{code}0")), "long");
        assert!(!take_pairing_code(&dir, "abcdefgh"));
        assert!(take_pairing_code(&dir, &code));
        assert!(!take_pairing_code(&dir, &code), "a code is spent by its first use");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_expired_pairing_code_and_a_withdrawn_one_do_not_pair() {
        let dir = pairing_scratch("expiry");
        KakaoConfig::new("bot1").save(&dir).unwrap();
        let old = issue_pairing_code(&dir).unwrap();
        let file = pairing_dir(&dir).join("pairing").join(ragon_web_server::auth::sha256_hex(&old));
        std::fs::write(&file, json!({ "expires": now_secs() - 1 }).to_string()).unwrap();
        assert!(!take_pairing_code(&dir, &old), "past its expiry");
        assert!(!file.exists(), "an expired code is still consumed");
        std::fs::write(&file, "not json").unwrap();
        assert!(!take_pairing_code(&dir, &old), "an unreadable record pairs nobody");
        let live = issue_pairing_code(&dir).unwrap();
        withdraw_pairing_codes(&dir).unwrap();
        assert!(!take_pairing_code(&dir, &live));
        withdraw_pairing_codes(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(withdraw_pairing_codes(&dir).is_ok(), "nothing to withdraw is fine");
    }
}

#[cfg(test)]
mod nonce_gap_tests {
    use super::*;

    #[test]
    fn a_nonce_is_short_and_made_of_letters_digits_dash_and_underscore() {
        assert!(valid_nonce("aZ09-_"));
        assert!(valid_nonce(&"a".repeat(64)));
        assert!(!valid_nonce(&"a".repeat(65)));
        for bad in ["", "a b", "a.b", "a=b", "a/b", "a\nb", "é", "a:b"] {
            assert!(!valid_nonce(bad), "{bad:?}");
        }
    }
}
