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
//! - an approval is acted on only through a nonce this adapter registered for this chat when the hub
//!   queued it (the nonce is a secret of the node and of the message that carries it, and it is
//!   dropped again when the approval closes or leaves the outbox); an approval nobody has read yet
//!   (its callback was spent) is shown first, and the message that finds it waiting is not
//!   forwarded, so a stray `yes` can never answer a request nobody has seen;
//! - a duplicate request (Kakao retries) gets the same reply and reaches the hub once.
//!
//! Not here: images and files (KW8), the no-edit progress form (KW8) and the shared relay (KW14).
//! The `ragon chat kakao setup|pair|users|remove|off` commands are in `cli.rs` (KW7b).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::hooks::{self, Gate, Handler};
use crate::hub::{Inbound, Outbound};
use crate::lines::{self, Lang, Line};
use crate::store::{now_secs, private_dir, write_private};

/// The adapter's name in a chat key (`kakao:<botUserKey>`).
pub const ADAPTER: &str = "kakao";

/// Kakao's callback host, until Phase 0 (KW0) records the real ones; `callback_hosts` in
/// `kakao.json` replaces the list.
pub const DEFAULT_CALLBACK_HOSTS: [&str; 1] = ["bot-api.kakao.com"];

/// `simpleText` holds 1,000 characters; a piece leaves room for the "… (more)" ending.
const PIECE: usize = 975;
/// Outputs in one reply (Kakao allows three).
const OUTPUTS: usize = 3;
/// An approval's text is cut to this (§5.5).
const APPROVAL_TEXT: usize = 900;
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
        let value: Value = std::fs::read_to_string(Self::path(dir)).ok().and_then(|text| serde_json::from_str(&text).ok())?;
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
            users: strings("users").into_iter().filter(|key| valid_user_key(key)).collect(),
            callback_hosts: strings("callback_hosts"),
        })
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = json!({ "enabled": true, "bot_id": self.bot_id, "consented": self.consented, "users": self.users, "callback_hosts": self.callback_hosts });
        write_private(&Self::path(dir), &serde_json::to_string_pretty(&text).unwrap_or_default())
    }

    pub fn new(bot_id: &str) -> KakaoConfig {
        KakaoConfig { bot_id: bot_id.to_string(), consented: now_secs(), ..KakaoConfig::default() }
    }
}

/// Where pending Kakao pairing codes live: their own folder, so no other messenger's code pairs a
/// Kakao key.
pub fn pairing_dir(dir: &Path) -> PathBuf {
    dir.join(ADAPTER)
}

pub fn issue_pairing_code(dir: &Path) -> std::io::Result<String> {
    private_dir(dir)?;
    private_dir(&pairing_dir(dir))?;
    ragon_web_server::auth::issue_pairing_code(&pairing_dir(dir))
}

fn take_pairing_code(dir: &Path, code: &str) -> bool {
    ragon_web_server::auth::take_pairing_code(&pairing_dir(dir), code)
}

pub fn withdraw_pairing_codes(dir: &Path) {
    ragon_web_server::auth::withdraw_pairing_codes(&pairing_dir(dir))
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
        }
    }
}

// -- the adapter ------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Item {
    Text(String),
    Approval { id: String, text: String, options: Vec<String> },
}

struct Callback {
    url: reqwest::Url,
    at: Instant,
}

#[derive(Default)]
struct Chat {
    callback: Option<Callback>,
    /// What waits on the node for a callback, Answer or More.
    outbox: VecDeque<Item>,
    /// The approvals this adapter showed or queued for this chat, with their option counts.
    approvals: BTreeMap<String, usize>,
    /// A turn is running for this chat.
    working: bool,
    /// The language of the user's last message (fixed lines follow it).
    lang: Option<Lang>,
}

impl Chat {
    /// Drops one approval nonce that is no longer queued (its text was shown); false when every
    /// registered nonce is still waiting in the outbox.
    fn make_room_for_an_approval(&mut self) -> bool {
        let shown = self.approvals.keys().find(|nonce| !self.outbox.iter().any(|item| matches!(item, Item::Approval { id, .. } if id == *nonce))).cloned();
        shown.is_some_and(|nonce| self.approvals.remove(&nonce).is_some())
    }
}

#[derive(Default)]
struct State {
    chats: HashMap<String, Chat>,
    strangers: HashMap<String, Instant>,
    seen: VecDeque<(String, Instant, bool, Vec<u8>)>,
    wrong_codes: u32,
    /// When the last wrong code was tried; the count lapses a pairing window after it.
    wrong_at: Option<Instant>,
    /// Account redeems that have been asked of the primary and not yet answered. Each holds one
    /// try against the limit (so a burst cannot outrun it) but is not a wrong code until the
    /// primary says so.
    in_flight: u32,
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
        self.wrong_codes.saturating_add(self.in_flight) >= max
    }

    fn wrong_code(&mut self) {
        self.wrong_codes += 1;
        self.wrong_at = Some(Instant::now());
    }

    fn reserve(&mut self) {
        self.in_flight += 1;
    }

    /// Settles one reservation: a confirmed wrong code, a right one, or neither (the primary could
    /// not be asked, which says nothing about the code).
    fn settle(&mut self, outcome: Settled) {
        self.in_flight = self.in_flight.saturating_sub(1);
        match outcome {
            Settled::Wrong => self.wrong_code(),
            Settled::Right => self.right_code(),
            Settled::Unknown => {}
        }
    }

    fn right_code(&mut self) {
        self.wrong_codes = 0;
        self.wrong_at = None;
    }
}

#[derive(Clone, Copy)]
enum Settled {
    Wrong,
    Right,
    Unknown,
}

/// Settles a reserved try when dropped, so a redeem task that panics or is cancelled frees its
/// reservation (as "unknown") instead of holding the limit forever.
struct Reservation {
    shared: Arc<Shared>,
    settled: bool,
}

impl Reservation {
    fn settle(&mut self, outcome: Settled) {
        if !std::mem::replace(&mut self.settled, true) {
            self.shared.lock().settle(outcome);
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.settle(Settled::Unknown);
    }
}

struct Shared {
    dir: PathBuf,
    bot_id: String,
    options: Options,
    hub: mpsc::UnboundedSender<Inbound>,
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
    texts: Vec<String>,
    quick: Vec<Quick>,
    /// The items it was made of, as they were, to put back when the post fails.
    taken: Vec<Item>,
}

impl Kakao {
    pub fn new(dir: PathBuf, config: &KakaoConfig, hub: mpsc::UnboundedSender<Inbound>, mut options: Options) -> Kakao {
        let client = options.client.take().or_else(|| client_builder().build().ok());
        Kakao { shared: Arc::new(Shared { dir, bot_id: config.bot_id.clone(), options, hub, client, state: Mutex::new(State::default()) }) }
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
        let mut due: Vec<(String, reqwest::Url, Value, Vec<Item>)> = Vec::new();
        {
            let mut state = self.shared.lock();
            let options = &self.shared.options;
            for (user, chat) in state.chats.iter_mut() {
                let Some(age) = chat.callback.as_ref().map(|c| c.at.elapsed()) else { continue };
                if age >= options.callback_window {
                    chat.callback = None;
                } else if age >= options.still_working_after && chat.working {
                    let Some(callback) = chat.callback.take() else { continue };
                    let lang = chat.lang.unwrap_or(Lang::En);
                    if chat.outbox.is_empty() {
                        let body = reply(&[lines::render(&Line::StillWorking, lang)], &[quick(Line::LabelAnswer, "/answer", lang)]);
                        due.push((user.clone(), callback.url, body, Vec::new()));
                    } else {
                        let page = take_page(chat, lang);
                        due.push((user.clone(), callback.url, reply(&page.texts, &page.quick), page.taken));
                    }
                }
            }
        }
        for (user, url, body, taken) in due {
            self.spawn_post(user, url, body, taken);
        }
    }

    /// Posts off the renderer's loop, so one slow callback holds up no other chat; a post Kakao did
    /// not take puts the page back for the Answer reply.
    fn spawn_post(&self, user: String, url: reqwest::Url, body: Value, taken: Vec<Item>) {
        let shared = self.shared.clone();
        tokio::spawn(async move {
            if !shared.post(url, &body).await && !taken.is_empty() {
                let mut state = shared.lock();
                if let Some(chat) = state.chats.get_mut(&user) {
                    for item in taken.into_iter().rev() {
                        chat.outbox.push_front(item);
                    }
                }
            }
        });
    }

    async fn render(&self, out: Outbound) {
        let chat_key = out.chat().to_string();
        let Some(user) = chat_key.strip_prefix("kakao:").filter(|user| valid_user_key(user)) else { return };
        let user = user.to_string();
        {
            let mut state = self.shared.lock();
            // Only a chat that has written: nothing is queued for a key this node never heard from.
            let Some(chat) = state.chats.get_mut(&user) else { return };
            match out {
                Outbound::Message { markdown, .. } => push_text(chat, &flatten(&markdown)),
                Outbound::Notice { text, .. } => push_text(chat, &flatten(&text)),
                Outbound::RepoTypedRefusal { .. } => push_text(chat, "Repo work happens in the app."),
                Outbound::Approval { id, text, options, .. } => {
                    if !valid_nonce(&id) || options.is_empty() {
                        return;
                    }
                    // Bounded: a nonce already shown (no longer in the outbox) makes room first; with none to
                    // spare the approval is not registered, so it stays answerable in the app only.
                    if chat.approvals.len() >= MAX_APPROVALS && !chat.make_room_for_an_approval() {
                        return;
                    }
                    chat.approvals.insert(id.clone(), options.len());
                    chat.outbox.push_back(Item::Approval { id, text: cut(&flatten(&text), APPROVAL_TEXT), options });
                    cap(chat);
                }
                Outbound::ApprovalClosed { id, .. } => {
                    chat.approvals.remove(&id);
                    chat.outbox.retain(|item| !matches!(item, Item::Approval { id: queued, .. } if *queued == id));
                    return;
                }
                Outbound::TurnEnded { .. } => {
                    chat.working = false;
                    return;
                }
                // Drafts need an edit call (none here, KW8's no-edit form), files and images are KW8,
                // the rest is for other messengers.
                Outbound::Draft { .. } | Outbound::RepoNotice { .. } | Outbound::ThreadNamed { .. } | Outbound::File { .. } => return,
            }
        }
        self.deliver(&user).await;
    }

    /// Sends the waiting page through the callback, when there is one in its window.
    async fn deliver(&self, user: &str) {
        let (url, page) = {
            let mut state = self.shared.lock();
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
            (callback.url, take_page(chat, lang))
        };
        let body = reply(&page.texts, &page.quick);
        self.spawn_post(user.to_string(), url, body, page.taken);
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_paired(&self, user: &str) -> bool {
        if !valid_user_key(user) {
            return false;
        }
        let Some(config) = KakaoConfig::load(&self.dir).filter(|config| config.bot_id == self.bot_id) else { return false };
        if self.options.accounts {
            // With accounts only a binding the primary minted counts, never `users` of kakao.json.
            crate::bindings::Bindings::load(&self.dir).get(ADAPTER, user).is_some()
        } else {
            config.users.contains(user)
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
        // KW-5: channel chatbots are one-to-one only. A group-shaped request is never passed on; to the
        // configured bot it gets one fixed line, to anyone else nothing.
        if crate::groups::body_is_group_shaped(body) {
            if hooks::gate(body, Some(&self.bot_id), &|_| true) != Gate::Pass {
                return None;
            }
            let utterance = Request::parse(body).map(|request| request.utterance).unwrap_or_default();
            return serde_json::to_vec(&reply(&[lines::render(&Line::GroupsUnsupported, lines::pick(&utterance, None))], &[])).ok();
        }
        let paired = |user: &str| self.is_paired(user);
        let value = match hooks::gate(body, Some(&self.bot_id), &paired) {
            Gate::Refuse => return self.stranger(body),
            Gate::Pair if self.options.accounts => self.pair_account(body).await,
            Gate::Pair => self.pair(body),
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
        serde_json::to_vec(&reply(&[lines::render(&Line::NotPaired, lines::pick(&request.utterance, None))], &[])).ok()
    }

    fn pair(&self, body: &[u8]) -> Option<Value> {
        let request = Request::parse(body)?;
        let lang = lines::pick(&request.utterance, None);
        let say = |line: Line<'_>| Some(reply(&[lines::render(&line, lang)], &[]));
        let code = request.utterance.trim_start().strip_prefix("/pair")?;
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
        let Some(mut config) = KakaoConfig::load(&self.dir).filter(|config| config.bot_id == self.bot_id) else { return say(Line::Failed) };
        config.users.insert(request.user.clone());
        if config.save(&self.dir).is_err() {
            return say(Line::Failed);
        }
        say(Line::Paired)
    }


    /// `/pair <code>` on a node with accounts: the code is redeemed at the primary, which binds this
    /// `botUserKey` to the code's user; the binding (and its key) is saved in `bindings.json`. The
    /// redeem runs as its own task, so a slow primary costs this reply (a "try again" line) but never
    /// strands a code that was redeemed. Wrong codes count like the local ones; a primary that cannot be asked does not count.
    async fn pair_account(self: &Arc<Self>, body: &[u8]) -> Option<Value> {
        let request = Request::parse(body)?;
        let lang = lines::pick(&request.utterance, None);
        let say = |line: Line<'_>| Some(reply(&[lines::render(&line, lang)], &[]));
        let code = request.utterance.trim_start().strip_prefix("/pair")?;
        if !(code.is_empty() || code.starts_with(char::is_whitespace)) {
            let mut state = self.lock();
            return self.stranger_line(&mut state, &request).and_then(|bytes| serde_json::from_slice(&bytes).ok());
        }
        let code = code.trim().to_ascii_uppercase();
        {
            // The try is counted before the redeem starts and stays counted unless the code turns out
            // right: counting after the call let a burst of parallel wrong codes all pass the check.
            let mut state = self.lock();
            if state.pairing_locked(self.options.pairing_attempts, self.options.pairing_window) {
                return None;
            }
            state.reserve();
        }
        if !crate::bindings::looks_like_code(&code) || !valid_user_key(&request.user) || KakaoConfig::load(&self.dir).is_none_or(|config| config.bot_id != self.bot_id) {
            self.lock().settle(Settled::Wrong);
            return say(Line::WrongCode);
        }
        let (dir, user) = (self.dir.clone(), request.user.clone());
        // The task settles its own reservation, whenever the primary answers: a caller that has
        // already timed out must not leave a binding behind with a wrong code charged for it.
        let mut reservation = Reservation { shared: self.clone(), settled: false };
        let task = tokio::spawn(async move {
            let home = crate::bindings::home_of(&dir);
            let result = crate::bindings::pair(&dir, &home, ADAPTER, &code, &user, &chat_key(&user)).await;
            reservation.settle(match &result {
                Ok(_) => Settled::Right,
                Err(crate::bindings::Refused::Invalid) => Settled::Wrong,
                // Only the primary's explicit `invalid_code` is a wrong code; a service-credential
                // error (401/403) or any other refusal says nothing about the code.
                Err(_) => Settled::Unknown,
            });
            result
        });
        match tokio::time::timeout(self.options.pair_wait, task).await {
            Ok(Ok(Ok(_))) => say(Line::Paired),
            Ok(Ok(Err(crate::bindings::Refused::Invalid))) => say(Line::WrongCode),
            _ => say(Line::Failed),
        }
    }

    /// A request from a paired key.
    fn pass(&self, body: &[u8]) -> Option<Value> {
        let request = Request::parse(body)?;
        let callback = request.callback.as_deref().and_then(|text| self.accept_callback(text));
        let dedup_key = format!("{}\u{1}{}\u{1}{}\u{1}{}", request.user, request.callback.as_deref().unwrap_or(""), request.block, request.utterance);
        let mut state = self.lock();
        let now = Instant::now();
        let has_callback = request.callback.is_some();
        // A callback url is unique to its request, so the same one is a retry however late; without
        // one, only a repeat within the window is.
        if let Some((_, _, _, reply)) = state.seen.iter().find(|(key, at, with_callback, _)| *key == dedup_key && (*with_callback || now.duration_since(*at) < self.options.duplicate_window)) {
            return serde_json::from_slice(reply).ok();
        }
        let value = self.route(&mut state, &request, callback);
        if let Ok(bytes) = serde_json::to_vec(&value) {
            state.seen.push_back((dedup_key, now, has_callback, bytes));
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

    fn route(&self, state: &mut State, request: &Request, callback: Option<reqwest::Url>) -> Value {
        let lang = lines::pick(&request.utterance, None);
        let user = request.user.clone();
        let chat = state.chats.entry(user.clone()).or_default();
        chat.lang = Some(lang);
        let window = self.options.callback_window;
        if chat.callback.as_ref().is_some_and(|c| c.at.elapsed() >= window) {
            chat.callback = None;
        }
        let text = request.utterance.trim();
        let (command, argument) = match text.split_once(char::is_whitespace) {
            Some((command, rest)) => (command, rest.trim()),
            None => (text, ""),
        };
        match command {
            "/answer" | "/more" => fetch(chat, lang),
            "/approve" | "/decline" | "/pick" => {
                let mut words = argument.split_whitespace();
                let nonce = words.next().unwrap_or("");
                // A tap is exactly `/approve n`, `/decline n` or `/pick n i`: trailing words are not one.
                let expected = if command == "/pick" { 2 } else { 1 };
                let options = chat.approvals.get(nonce).copied().filter(|_| valid_nonce(nonce) && argument.split_whitespace().count() == expected);
                let choice = match (command, options) {
                    (_, None) => None,
                    ("/approve", Some(_)) => Some(0),
                    ("/decline", Some(count)) => Some(count - 1),
                    (_, Some(count)) => words.next().and_then(|n| n.parse::<usize>().ok()).filter(|n| *n < count),
                };
                let Some(choice) = choice else { return reply(&[lines::render(&Line::NothingPending, lang)], &[]) };
                // The nonce is spent only once the hub has the answer: a hub that is gone leaves the
                // approval waiting, so a tap after it is back still works.
                if self.hub.send(Inbound::Answer { chat: chat_key(&user), approval: nonce.to_string(), choice }).is_err() {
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
                    return fetch(chat, lang);
                }
                let text: String = text.chars().take(MAX_UTTERANCE).collect();
                if self.hub.send(Inbound::Text { chat: chat_key(&user), text }).is_err() {
                    return reply(&[lines::render(&Line::Failed, lang)], &[]);
                }
                self.started(chat, callback, lang)
            }
        }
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
fn fetch(chat: &mut Chat, lang: Lang) -> Value {
    if !chat.outbox.is_empty() {
        let page = take_page(chat, lang);
        return reply(&page.texts, &page.quick);
    }
    if chat.working {
        return reply(&[lines::render(&Line::StillWorking, lang)], &[quick(Line::LabelAnswer, "/answer", lang)]);
    }
    reply(&[lines::render(&Line::NothingPending, lang)], &[])
}

/// Takes the next page: up to three text pieces, or one approval.
fn take_page(chat: &mut Chat, lang: Lang) -> Page {
    let mut texts = Vec::new();
    let mut taken = Vec::new();
    let mut quick_replies = Vec::new();
    while texts.len() < OUTPUTS {
        match chat.outbox.front() {
            Some(Item::Text(_)) => {
                if let Some(item) = chat.outbox.pop_front() {
                    if let Item::Text(text) = &item {
                        texts.push(text.clone());
                    }
                    taken.push(item);
                }
            }
            Some(Item::Approval { .. }) if texts.is_empty() => {
                if let Some(item) = chat.outbox.pop_front() {
                    let Item::Approval { id, text, options } = item.clone() else { break };
                    let last = options.len() - 1;
                    quick_replies.push(Quick { label: lines::render(&Line::LabelApprove, lang), text: format!("/approve {id}") });
                    for (n, option) in options.iter().enumerate().take(last).skip(1) {
                        quick_replies.push(Quick { label: option.chars().take(14).collect(), text: format!("/pick {id} {n}") });
                    }
                    quick_replies.push(Quick { label: lines::render(&Line::LabelDecline, lang), text: format!("/decline {id}") });
                    // One option is only a decline.
                    if options.len() == 1 {
                        quick_replies.remove(0);
                    }
                    taken.push(item);
                    return Page { texts: vec![text], quick: quick_replies, taken };
                }
            }
            _ => break,
        }
    }
    if !chat.outbox.is_empty() {
        if let Some(last) = texts.last_mut() {
            let ending = lines::render(&Line::More, lang);
            let keep = 1000 - ending.chars().count();
            *last = format!("{}{ending}", last.chars().take(keep.min(PIECE)).collect::<String>());
        }
        quick_replies.push(quick(Line::LabelMore, "/more", lang));
    }
    Page { texts, quick: quick_replies, taken }
}

fn quick(label: Line<'_>, text: &str, lang: Lang) -> Quick {
    Quick { label: lines::render(&label, lang), text: text.to_string() }
}

/// A skill response of plain `simpleText` outputs and quick replies.
fn reply(texts: &[String], quick: &[Quick]) -> Value {
    let outputs: Vec<Value> = texts.iter().take(OUTPUTS).map(|text| json!({ "simpleText": { "text": text } })).collect();
    let mut template = json!({ "outputs": outputs });
    if !quick.is_empty() {
        template["quickReplies"] = Value::Array(quick.iter().take(10).map(|q| json!({ "action": "message", "label": q.label, "messageText": q.text })).collect());
    }
    json!({ "version": "2.0", "template": template })
}

fn push_text(chat: &mut Chat, text: &str) {
    let mut pieces = crate::render::split(text, PIECE);
    if pieces.len() > MAX_PIECES {
        pieces.truncate(MAX_PIECES);
        if let Some(last) = pieces.last_mut() {
            *last = format!("{}…", last.chars().take(PIECE - 1).collect::<String>());
        }
    }
    chat.outbox.extend(pieces.into_iter().filter(|piece| !piece.trim().is_empty()).map(Item::Text));
    cap(chat);
}

/// Keeps the outbox bounded. An approval pushed out of it takes its nonce along: a request the user
/// can no longer be shown is not answerable by a stale entry.
fn cap(chat: &mut Chat) {
    while chat.outbox.len() > MAX_OUTBOX {
        if let Some(Item::Approval { id, .. }) = chat.outbox.pop_front() {
            chat.approvals.remove(&id);
        }
    }
}

fn cut(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit { text.to_string() } else { format!("{}…", text.chars().take(limit - 1).collect::<String>()) }
}

// -- the request ------------------------------------------------------------------------------

/// The parts of a skill request the adapter reads.
struct Request {
    user: String,
    utterance: String,
    callback: Option<String>,
    block: String,
}

impl Request {
    fn parse(body: &[u8]) -> Option<Request> {
        let value: Value = serde_json::from_slice(body).ok()?;
        let user = value.pointer("/userRequest/user/id")?.as_str().filter(|id| valid_user_key(id))?.to_string();
        let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str).map(str::to_string);
        Some(Request {
            user,
            utterance: text("/userRequest/utterance").unwrap_or_default(),
            callback: text("/userRequest/callbackUrl").filter(|url| !url.is_empty()),
            block: text("/userRequest/block/id").unwrap_or_default(),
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
            '`' => i += 1,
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

    #[test]
    fn a_page_is_three_outputs_and_the_third_says_more() {
        let mut chat = Chat::default();
        for n in 0..5 {
            chat.outbox.push_back(Item::Text(format!("piece {n}")));
        }
        let first = take_page(&mut chat, Lang::En);
        assert_eq!(first.texts, ["piece 0", "piece 1", "piece 2… (more)"]);
        assert_eq!(first.quick.len(), 1);
        assert_eq!(first.quick[0].text, "/more");
        let second = take_page(&mut chat, Lang::En);
        assert_eq!(second.texts, ["piece 3", "piece 4"]);
        assert!(second.quick.is_empty());
    }

    #[test]
    fn a_full_piece_still_fits_with_its_ending() {
        let mut chat = Chat::default();
        for _ in 0..4 {
            chat.outbox.push_back(Item::Text("x".repeat(PIECE)));
        }
        let page = take_page(&mut chat, Lang::Ko);
        assert!(page.texts.iter().all(|t| t.chars().count() <= 1000));
        assert!(page.texts[2].ends_with("(더 보기)"));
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
}
