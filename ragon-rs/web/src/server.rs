//! The HTTP side of `ragon web` (specs/DREAMFERENCE_RAGON_ASK.md §4.1, §4.3): routes, the
//! credential check every request passes, and the pages a person sees before they have one.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::extract::Query;
use axum::extract::Request;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::any;
use axum::routing::get;
use axum::routing::post;
use futures::StreamExt;
use serde_json::json;
use tokio::io::AsyncWriteExt;

use crate::access_i18n;
use crate::app_server::AppServer;
use crate::app_server::Launch;
use crate::assets;
use crate::ask;
use crate::auth;
use crate::auth::Addresses;
use crate::documents;
use crate::policy::BusyTracker;
use crate::policy::Policy;
use crate::sidecars;

/// The port `ragon web` listens on: clear of 3000 and 80, and kept so bookmarks never move.
pub const DEFAULT_PORT: u16 = 3100;
/// The largest image `/api/upload` takes.
pub const IMAGE_CAP: u64 = 20 * 1024 * 1024;
/// The largest other file `/api/upload` takes.
pub const FILE_CAP: u64 = 100 * 1024 * 1024;
/// The account sign-in cookie of a browser. Each sign-in has its own, `ragon_browser_device_<session>`,
/// named by the number its tokens carry (`session_of`): an answer that sets or deletes one touches no
/// other sign-in's, in whatever order the answers arrive. Earlier releases had one cookie without a
/// number; it is read as the oldest and deleted, never set.
pub(crate) const BROWSER_DEVICE_COOKIE: &str = "ragon_browser_device";

/// The account sign-in cookies a request brings with their session numbers, the newest first.
pub(crate) fn browser_cookies(headers: &HeaderMap) -> Vec<(u64, &str)> {
    let mut found: Vec<(u64, &str)> = header_str(headers, header::COOKIE).unwrap_or("").split(';').filter_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        let session = match name.trim().strip_prefix(BROWSER_DEVICE_COOKIE)? {
            "" => 0,
            numbered => numbered.strip_prefix('_')?.parse::<u64>().ok().filter(|n| *n > 0 && numbered[1..] == n.to_string())?,
        };
        Some((session, value.trim()))
    }).collect();
    found.sort_by_key(|(session, _)| std::cmp::Reverse(*session));
    found
}

/// The one that counts, the newest sign-in's. When it is refused, an older one opens nothing instead:
/// a device removed under the account must not come back by the sign-in it had before.
pub(crate) fn browser_cookie(headers: &HeaderMap) -> Option<&str> {
    browser_cookies(headers).first().map(|(_, value)| *value)
}

pub(crate) fn browser_cookie_name(session: u64) -> String {
    if session == 0 { BROWSER_DEVICE_COOKIE.to_string() } else { format!("{BROWSER_DEVICE_COOKIE}_{session}") }
}

pub(crate) fn browser_cookie_shaped(cookie: &str) -> bool {
    cookie.len() == 43 && cookie.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

pub(crate) fn delete_browser_cookies(response: &mut Response, sessions: impl IntoIterator<Item = u64>) {
    for session in sessions {
        let gone = format!("{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0", browser_cookie_name(session));
        response.headers_mut().append(header::SET_COOKIE, HeaderValue::from_str(&gone).expect("a cookie name is ASCII"));
    }
}

/// The session number of the Bearer's token, which need not be a live one.
fn bearer_session(headers: &HeaderMap) -> Option<u64> {
    crate::app_session::session_of(crate::web_login::bearer(header_str(headers, header::AUTHORIZATION))?)
}

/// The sign-ins of this browser that are newer than the one the Bearer names: a sign-out leaves them,
/// and tells the page, which knows whether one of them is the sign-in it holds now.
pub(crate) fn newer_browsers(headers: &HeaderMap) -> Vec<u64> {
    let Some(of) = bearer_session(headers) else { return Vec::new() };
    browser_cookies(headers).into_iter().map(|(session, _)| session).filter(|session| *session > of).collect()
}

/// How long a device cookie lasts: as long as browsers allow.
/// What proves that a refresh comes from the browser that handed its session to the app-server
/// (`Login::browser_presents`). It opens nothing by itself.
pub const HANDOFF_COOKIE: &str = "ragon_handoff";

#[derive(Clone)]
struct BrowserDevice(String);

/// Set by `guard` on a request it let in on the desktop app's session.
#[derive(Clone, Copy)]
struct AppSession;

/// What the caller is that `guard` admitted. A handler takes the limits of a phone bridge and of a
/// `watch` device from this, not from the headers again: the session or device they name may have
/// ended since, and a request that names nothing any more has no limits (bug #3131).
#[derive(Clone, Copy)]
pub(crate) struct AdmittedCaller {
    /// A phone bridge: its session, its device or its binding key.
    pub(crate) bridge: bool,
    /// A paired device that may only watch.
    pub(crate) watch: bool,
}

impl AdmittedCaller {
    /// What the headers say now; `guard` asks before and after it checks the credential, so one that
    /// ends or changes in between leaves its limits here.
    fn read(server: &Server, headers: &HeaderMap) -> Self {
        Self { bridge: server.is_bridge_caller(headers), watch: server.watch_device(headers) }
    }

    fn or(self, other: Self) -> Self {
        Self { bridge: self.bridge || other.bridge, watch: self.watch || other.watch }
    }

    /// Whether the request is a phone bridge's; one that `guard` did not mark counts as one.
    pub(crate) fn is_bridge(caller: Option<axum::Extension<Self>>) -> bool {
        caller.is_none_or(|axum::Extension(caller)| caller.bridge)
    }
}

#[derive(PartialEq, Eq)]
pub(crate) enum BrowserDeviceStatus {
    Alive,
    Refused,
    Unavailable,
}

pub(crate) const DEVICE_COOKIE_MAX_AGE: u64 = 400 * 24 * 60 * 60;

/// Sent with every response. The UI build carries its own copy as a `<meta>` tag, whose rules this
/// header repeats, so the two together allow nothing either refuses.
pub const CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
font-src 'self' data:; img-src 'self' blob: data:; media-src 'self' blob:; connect-src 'self'; worker-src 'self' blob:; \
base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

pub(crate) const RESUME_CSP: &str = "default-src 'none'; script-src 'sha256-oAmQD761XsyKSVgtxVz0gVeZ976Ls4SN7colDlbdFFs='; form-action 'none'; frame-ancestors 'none'; base-uri 'none'";

/// Everything a running `ragon web` needs to know.
#[derive(Clone, Debug)]
pub struct Config {
    /// `ragon`'s home folder (`~/.ragon`): Ask folders, the served model, Night Shift's marker.
    pub codex_home: PathBuf,
    /// Tokens, devices and codes (`~/.ragon/web`).
    pub state_dir: PathBuf,
    /// The port, for the `Host` and `Origin` checks.
    pub port: u16,
    /// The LAN addresses and names served besides loopback; empty on loopback only.
    pub lan_names: Vec<String>,
    /// Names served behind an HTTPS front on the user's overlay, exactly as the browser sends them
    /// in `Host` (the Telegram Mini App's address, telegram_app.rs); empty unless one is set.
    pub public_names: Vec<String>,
    /// The app-server's socket.
    pub socket: PathBuf,
    /// How to start the app-server, and how `--composed` prompts are read.
    pub launch: Launch,
    /// The image search service's store, served at `/images/` (sidecars.rs).
    pub images_dir: PathBuf,
    /// The speech-to-text service `/api/transcribe` passes recordings to (sidecars.rs).
    pub speech_addr: String,
    /// The accounts service the sign-in pages and Bearer checks ask (web_login.rs).
    pub accounts_addr: String,
    /// The user's own configuration file (`~/.config/dreamference/config.toml`), read for the
    /// `[chat]` settings and Night Shift's phone repositories; None when there is no home. Tests
    /// point it into their scratch folder, never at the real file.
    pub user_config: Option<PathBuf>,
    /// The node's Forgejo base URL (`http://127.0.0.1:3200` when `None`), overridden by tests.
    pub forge_url: Option<String>,
    /// The `ragon-admin` that mints a phone's enrolment bundle for the Devices page (`remote code
    /// --bundle-file`); None unless this node is a remote-access peer.
    pub phone_admin: Option<PathBuf>,
    /// `ragon-node-monitor`, for `/status` and `/api/monitor/status` (monitor_status.rs); none: the routes answer 404.
    pub monitor: Option<PathBuf>,
    /// The node monitor's SQLite outbox. None when there is no configured store.
    pub monitor_store: Option<PathBuf>,
    /// The primary's accounts service for the Account page (`http://127.0.0.1:8000` when `None`), overridden by tests.
    pub accounts_url: Option<String>,
}

pub struct Server {
    pub config: Config,
    pub policy: Policy,
    pub addresses: Addresses,
    pub app_server: AppServer,
    pub chat_repos: crate::chat_repos::ChatRepos,
    owner_token: String,
    /// Held while [`Server::primary_credential`] checks and renews this node's sign-in.
    credential_lock: tokio::sync::Mutex<()>,
    sessions: Mutex<HashSet<String>>,
    pub(crate) public_requests: crate::public::ForwardedSessions,
    bridge_sessions: Mutex<HashSet<String>>,
    /// The desktop app's sessions. Never in `sessions`: they are no owner session.
    pub(crate) app_sessions: crate::app_session::AppSessions,
    /// Sessions of a messenger group's answers-only link: the websocket only, held to `answersOnly`.
    answers_sessions: Mutex<std::collections::VecDeque<String>>,
    /// Account sign-in cookies (`ragon_browser_device`) the accounts service confirmed for the
    /// request in hand: `guard` checks each request's cookie live and records it here, so the
    /// handlers' synchronous [`Server::owner_session`] sees the same answer (hash -> when).
    verified_browsers: Mutex<HashMap<String, std::time::Instant>>,
    pub(crate) pairing_failures: AtomicU32,
    busy: Mutex<HashMap<u64, BusyTracker>>,
    next_tab: AtomicU64,
    /// The sync hub's store, opened on the first request after `ragon sync enable` (sync_hub.rs).
    sync: Mutex<Option<Arc<crate::sync_store::Store>>>,
    /// The hub's live half: following and answering turns (sync_live.rs).
    live: Mutex<Option<Arc<crate::sync_live::Live>>>,
    /// The forge's signed-in cookies, for `/forge/` (forge.rs).
    pub forge: crate::forge::ForgeProxy,
    /// The node monitor's last result (monitor_status.rs).
    pub monitor: crate::monitor_status::Cache,
    pub public_certificate: std::sync::OnceLock<(PathBuf, String)>,
    /// The internet page's name and its live "closed" flag (`public_wiring::Running::closed_flag`), for the
    /// Admin page's standing notice (PW-54).
    pub public_page: std::sync::OnceLock<(String, tokio::sync::watch::Receiver<bool>)>,
    pub public_signin_counts: Arc<crate::public_log::Counts>,
    /// The way to the telemetry writer, while `[features] telemetry` is on.
    pub telemetry: ragon_log::telemetry::Channel,
    #[cfg(target_os = "linux")]
    monitor_notice_reads: Arc<tokio::sync::Semaphore>,
    /// The browser sign-in and the app-server's tokens (web_login.rs).
    pub login: Arc<crate::web_login::Login>,
    /// Admin mode's routes: the change lock, presence, nonces and the parts other rows fill in (admin/).
    pub admin: crate::admin::Admin,
    /// Automations management for this server's store.
    pub automations: crate::automations::Routes,
    /// The folder of the node's CA, set by `serve` when it serves TLS: `/ragon/v1/ca.pem` answers
    /// from it (a Windows node has no gate on port 8000 that would, node_tls.rs).
    node_ca_dir: std::sync::OnceLock<PathBuf>,
    /// The name other machines open this server by over HTTPS ([`network_name`]).
    network_name: std::sync::OnceLock<String>,
    /// The primary's door (door.rs), taken by `serve_with`.
    #[cfg(unix)]
    door: std::sync::Mutex<Option<tokio::net::UnixListener>>,
    /// Set by `serve` under a node's supervisor: its folders, whose state file names the sidecars'
    /// ports and states at each request (node_sidecars.rs).
    supervisor: std::sync::OnceLock<crate::node_sidecars::Supervisor>,
    /// The primary this machine follows, and whether it accepts only that one (primary_only.rs).
    pub primary: Arc<crate::primary_only::Primary>,
    /// Optional override for the primary gate's `cloud-notices.json` outbox.
    cloud_notices_file: std::sync::OnceLock<PathBuf>,
    /// The browsers that asked for the phone page's notifications (phone_push.rs).
    pub push: crate::phone_push::Push,
    /// The accounts' conversations on their messengers (views.rs).
    pub(crate) views: crate::views::Stores,
}

/// Why this node has nothing to sign a call to its own primary with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoCredential {
    /// No sign-in of the served account, or one that is over.
    SignedOut,
    /// The accounts service could not be asked now: it says nothing about the sign-in.
    Unchecked,
}

/// One token this node holds, as the accounts service sees it.
enum Credential {
    Good(HeaderValue),
    Refused,
    /// Absent, a key, or another account's: nothing to renew.
    NotOurs,
}

impl Config {
    /// A configuration for tests, with every path under `dir` and nothing real touched: no
    /// sidecars (the speech address is the discard port), no forge, no phone admin, no monitor,
    /// no user config, and a launcher naming a `ragon` that does not exist. Tests override the
    /// few fields they care about with struct-update syntax (`Config { forge_url, ..Config::for_test(..) }`),
    /// so a new field breaks none of them.
    pub fn for_test(dir: &Path, codex_home: PathBuf, port: u16) -> Config {
        let state_dir = crate::auth::state_dir(&codex_home);
        Config {
            codex_home,
            socket: dir.join("run").join("s.sock"),
            launch: Launch { ragon: dir.join("no-ragon"), env: Vec::new(), log: state_dir.join("app-server.log") },
            images_dir: dir.join("images"),
            speech_addr: "127.0.0.1:9".to_string(),
            accounts_addr: "127.0.0.1:9".to_string(),
            user_config: None,
            forge_url: None,
            state_dir,
            port,
            lan_names: Vec::new(),
            public_names: Vec::new(),
            phone_admin: None,
            monitor: None,
            monitor_store: None,
            accounts_url: None,
        }
    }
}

impl Server {
    pub fn new(config: Config) -> std::io::Result<Arc<Server>> {
        Self::with_ipv6(config, crate::cli::lan_ipv6_names())
    }

    /// The names the Host and Origin checks hold: on the LAN, the machine's IPv6 addresses too, as
    /// `ragon sync` reaches a node by one as `[addr]:port`; on loopback alone, none.
    fn served_names(lan_names: &[String], ipv6: Vec<String>) -> Vec<String> {
        let mut names = lan_names.to_vec();
        if !names.is_empty() {
            names.extend(ipv6);
        }
        names
    }

    /// `new` with the machine's IPv6 addresses given (tests).
    pub(crate) fn with_ipv6(config: Config, ipv6: Vec<String>) -> std::io::Result<Arc<Server>> {
        auth::private_dir(&config.state_dir)?;
        let owner_token = auth::owner_token(&config.state_dir)?;
        let addresses = Addresses::new(config.port, &Self::served_names(&config.lan_names, ipv6)).with_public(&config.public_names);
        let app_server = AppServer::new(config.socket.clone(), config.launch.clone()).with_config(config.codex_home.join("config.toml"));
        Ok(Arc::new(Server {
            policy: Policy::embedded(),
            addresses,
            app_server,
            chat_repos: crate::chat_repos::ChatRepos::new(),
            owner_token,
            credential_lock: tokio::sync::Mutex::new(()),
            sessions: Mutex::new(HashSet::new()),
            public_requests: Default::default(),
            bridge_sessions: Mutex::new(HashSet::new()),
            app_sessions: crate::app_session::AppSessions::new(),
            answers_sessions: Mutex::default(),
            verified_browsers: Mutex::new(HashMap::new()),
            pairing_failures: AtomicU32::new(0),
            busy: Mutex::new(HashMap::new()),
            next_tab: AtomicU64::new(1),
            sync: Mutex::new(None),
            live: Mutex::new(None),
            forge: crate::forge::ForgeProxy::new(),
            monitor: Default::default(),
            public_certificate: Default::default(),
            public_page: Default::default(),
            public_signin_counts: Default::default(),
            telemetry: ragon_log::telemetry::Channel::new("web", Some(config.codex_home.join("config.toml"))),
            #[cfg(target_os = "linux")]
            monitor_notice_reads: Arc::new(tokio::sync::Semaphore::new(4)),
            login: Arc::new(crate::web_login::Login::kept_in(&config.accounts_addr, &config.state_dir)),
            admin: crate::admin::Admin::new(),
            automations: crate::automations::Routes::default(),
            node_ca_dir: std::sync::OnceLock::new(),
            network_name: std::sync::OnceLock::new(),
            #[cfg(unix)]
            door: std::sync::Mutex::new(None),
            supervisor: std::sync::OnceLock::new(),
            primary: Default::default(),
            cloud_notices_file: std::sync::OnceLock::new(),
            push: Default::default(),
            views: Default::default(),
            config,
        }))
    }

    /// Marks this server as a sidecar of `supervisor`: the sidecars' ports and states are then read
    /// from its state file at each request.
    pub fn set_supervised(&self, supervisor: crate::node_sidecars::Supervisor) {
        let _ = self.supervisor.set(supervisor);
    }

    /// The forge's base URL now: on a supervised node from the supervisor's state file (empty when
    /// the node has none), else the configured one.
    pub fn forge_url(&self) -> Option<String> {
        match self.supervisor.get() {
            Some(supervisor) => Some(supervisor.state_dir.as_deref().map(crate::node_sidecars::forge_url).unwrap_or_default()),
            None => self.config.forge_url.clone(),
        }
    }

    /// The owner's forge password file now: on a supervised node the native forge's own
    /// (node_sidecars.rs), else the one beside the user's configuration, as before.
    pub fn forge_password_file(&self) -> Option<PathBuf> {
        match self.supervisor.get() {
            Some(supervisor) => Some(crate::node_sidecars::forge_password_file(&supervisor.node_dir)),
            None => crate::forge::password_file(self.config.user_config.as_deref()),
        }
    }

    /// Also serves the clients of the primary's door, under `names` and the cluster's name, which is
    /// read below `home` (door.rs).
    #[cfg(unix)]
    pub fn open_door(&self, listener: tokio::net::UnixListener, home: &std::path::Path, names: &[String]) {
        self.addresses.open_door((home.to_path_buf(), crate::door::cluster_host), names);
        *self.door.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(listener);
    }

    /// Closes the door that `open_door` opened and takes its socket away; another server's stays.
    #[cfg(unix)]
    pub fn close_door(&self, home: &std::path::Path) {
        if self.door.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take().is_some() {
            let _ = std::fs::remove_file(crate::door::socket_path(home));
        }
    }

    /// Names the folder of the node's CA, whose certificate `/ragon/v1/ca.pem` then serves. The server
    /// certificate beside it is the one this server was started with, so its name is taken here.
    pub fn set_node_ca_dir(&self, dir: PathBuf) {
        if let Some(name) = network_name(&crate::node_tls::certified_names(&dir), &self.config.lan_names, &crate::cli::node_label()) {
            let _ = self.network_name.set(name);
        }
        let _ = self.node_ca_dir.set(dir);
    }

    /// Names the primary gate's `cloud-notices.json` outbox read by `/api/sync/notices`.
    pub fn set_cloud_notices_file(&self, file: PathBuf) {
        let _ = self.cloud_notices_file.set(file);
    }

    fn default_cloud_notices_file(&self) -> Option<PathBuf> {
        if let Some(file) = self.cloud_notices_file.get() {
            return Some(file.clone());
        }
        let home = self
            .config
            .user_config
            .as_deref()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .or_else(|| self.config.codex_home.parent())?;
        let gate_dir = home.join(".local/state/dreamference/model-gate");
        let in_store = gate_dir.join("cloud-store/cloud-notices.json");
        if gate_dir.join("cloud-store").is_dir() {
            return Some(in_store);
        }
        Some(gate_dir.join("cloud-notices.json"))
    }

    pub fn ask_root(&self) -> PathBuf {
        ask::root(&self.config.codex_home)
    }

    /// The sync hub's store while the hub is on (specs/DREAMFERENCE_RAGON_SYNC.md): asked on
    /// every request, so `ragon sync enable` and `disable` need no restart, and nothing is opened
    /// or written while it is off.
    pub fn sync_store(&self) -> Option<Arc<crate::sync_store::Store>> {
        let mut cached = self.sync.lock().unwrap_or_else(|p| p.into_inner());
        if !crate::sync_store::enabled(&self.config.codex_home) {
            *cached = None;
            return None;
        }
        if cached.is_none() {
            *cached = crate::sync_store::Store::open(&self.config.codex_home).ok().map(Arc::new);
        }
        cached.clone()
    }

    /// The hub's live half while the hub is on: in memory, but for the queue of messages waiting
    /// for an offline device.
    pub fn sync_live(&self) -> Option<Arc<crate::sync_live::Live>> {
        let mut cached = self.live.lock().unwrap_or_else(|p| p.into_inner());
        if !crate::sync_store::enabled(&self.config.codex_home) {
            *cached = None;
            return None;
        }
        let notices_file = self.default_cloud_notices_file();
        let preview_cfg = self
            .config
            .user_config
            .clone()
            .or_else(|| Some(self.config.codex_home.join("config.toml")));
        Some(
            cached
                .get_or_insert_with(|| {
                    Arc::new(crate::sync_live::Live::with_cloud_notices(
                        crate::sync_store::hub_dir(&self.config.codex_home),
                        notices_file,
                        preview_cfg,
                    ))
                })
                .clone(),
        )
    }

    /// A wrong pairing code; ten withdraw every pending one (shared by `/pair` and `/api/sync/pair`).
    pub fn pairing_failed(&self) {
        if self.pairing_failures.fetch_add(1, Ordering::Relaxed) + 1 >= auth::PAIRING_ATTEMPTS {
            auth::withdraw_pairing_codes(&self.config.state_dir);
            self.pairing_failures.store(0, Ordering::Relaxed);
        }
    }

    pub fn pairing_succeeded(&self) {
        self.pairing_failures.store(0, Ordering::Relaxed);
    }

    /// Whether `token` is the owner token (the file a sandboxed command can read): no admin credential.
    pub fn is_owner_token(&self, token: &str) -> bool {
        same_owner_token(self, token)
    }

    pub fn new_tab_id(&self) -> u64 {
        self.next_tab.fetch_add(1, Ordering::Relaxed)
    }

    /// The account this `ragon web` serves (AUTH §14.1, §16 "own user only"): `served-account.json`
    /// in its state folder (`{"user_id", "username"}`, written for a second account's own root), else
    /// the account its home is signed in to (bound_sign_in.rs). None when neither says.
    pub fn served_account(&self) -> Option<String> {
        served_account_in(&self.config.state_dir, &self.config.codex_home)
    }

    /// A Bearer's identity when the accounts service accepts it AND it is the account this server
    /// serves; another account's JWT or binding key opens nothing here, so one person's threads are
    /// never served to another. A server that knows no account yet opens to no Bearer: its first
    /// browser sign-in from this machine or a paired device names it ([`Server::claim_account`]).
    pub async fn verify_served(&self, token: &str) -> Option<crate::web_login::Identity> {
        let identity = self.login.verify(token).await?;
        (self.served_account()? == identity.user_id).then_some(identity)
    }

    /// The `Authorization` value this node sends to its own primary for the account it serves
    /// (the gate refuses a cloud create with none): the sign-in handed to the app-server, else the
    /// home's recorded one at this machine's own primary, each only while the accounts service confirms it as a person's session
    /// of that account. Never anything a request carries. When the service refuses what is held (an
    /// access token lives one hour), the sign-in is renewed first, by whoever holds its refresh token:
    /// a spent one presented again ends the whole session. One caller at a time, so a second one
    /// finds the renewed sign-in instead of renewing it again.
    pub(crate) async fn primary_credential(&self) -> Result<HeaderValue, NoCredential> {
        let _one = self.credential_lock.lock().await;
        let recorded = || crate::app_session::recorded_here(self).map(|(_, token)| token);
        let (handed, home) = (self.login.access_token(), recorded());
        let handed_refused = match self.credential_of(handed.as_deref()).await? {
            Credential::Good(value) => return Ok(value),
            other => matches!(other, Credential::Refused),
        };
        let home_refused = match self.credential_of(home.as_deref()).await? {
            Credential::Good(value) => return Ok(value),
            other => matches!(other, Credential::Refused),
        };
        if handed_refused {
            self.login.refresh_answer(serde_json::Value::Null).await;
            if let Credential::Good(value) = self.credential_of(self.login.access_token().as_deref()).await? {
                return Ok(value);
            }
        }
        if home_refused && crate::app_session::renew_recorded(self).await
            && let Credential::Good(value) = self.credential_of(recorded().as_deref()).await?
        {
            return Ok(value);
        }
        Err(NoCredential::SignedOut)
    }

    /// What the accounts service says now of a token this node holds; `Err` when it cannot be asked.
    async fn credential_of(&self, token: Option<&str>) -> Result<Credential, NoCredential> {
        let Some(token) = token else { return Ok(Credential::NotOurs) };
        let Some(identity) = self.login.check(token).await.map_err(|_| NoCredential::Unchecked)? else {
            return Ok(Credential::Refused);
        };
        if identity.key_name.is_some() || self.served_account().as_ref() != Some(&identity.user_id) {
            return Ok(Credential::NotOurs);
        }
        Ok(HeaderValue::from_str(&format!("Bearer {token}")).map_or(Credential::NotOurs, |mut value| {
            value.set_sensitive(true);
            Credential::Good(value)
        }))
    }

    /// A home with no account takes the first sign-in handed over from a caller this machine
    /// already trusts (its own session or a paired device's cookie): `served-account.json` names it
    /// from then on. Before this, any account's token opened a home that named none.
    pub fn claim_account(&self, headers: &HeaderMap, identity: &crate::web_login::Identity) -> bool {
        self.served_account().is_none()
            && self.authenticated("/api/auth/session", headers)
            && auth::private_dir(&self.config.state_dir).is_ok()
            && auth::write_private(
                &self.config.state_dir.join(SERVED_ACCOUNT),
                &format!("{}\n", json!({ "user_id": identity.user_id, "username": identity.username })),
            )
            .is_ok()
    }

    /// Whether a request carries a valid credential: an account sign-in cookie `guard` confirmed,
    /// one of this node's own sessions (a `ragon chat` bridge's, the public listener's), or a
    /// Signal bridge's device cookie. Browsers paired before sign-in count no more (auth.rs). The
    /// owner token counts only on `/healthz`: a sandboxed command can read the token file, so it
    /// must open nothing else (auth.rs). Which of these may open the UI pages is `guard`'s.
    pub fn authenticated(&self, path: &str, headers: &HeaderMap) -> bool {
        // An answers-only session opens the websocket and nothing else: no file, no upload, no page.
        if self.answers_session(headers) {
            return path == "/ws";
        }
        if self.owner_session(headers) || self.bridge_device(headers).is_some() {
            return true;
        }
        // A primary node's automations hop opens the automations API and nothing else (auth.rs).
        if (path == "/api/automations" || path.starts_with("/api/automations/"))
            && auth::node_device_for_cookie(&self.config.state_dir, header_str(headers, header::COOKIE)).is_some()
        {
            return true;
        }
        // A sync agent's secret opens the hub's routes and nothing else (sync_hub.rs).
        if path.starts_with("/api/sync/")
            && let Some(secret) = header_str(headers, header::AUTHORIZATION).and_then(|value| value.strip_prefix("Bearer "))
            && auth::sync_device_for_token(&self.config.state_dir, secret.trim()).is_some()
        {
            return true;
        }
        path == "/healthz"
            && header_str(headers, header::AUTHORIZATION)
                .and_then(|value| value.strip_prefix("Bearer "))
                .is_some_and(|token| auth::same_secret(token.trim(), &self.owner_token))
    }

    /// Whether a request carries the account's own authority: an account sign-in cookie `guard`
    /// confirmed for this request, or one of this node's sessions (a bridge's or the public
    /// listener's internal one), not a Signal bridge's device cookie.
    pub fn owner_session(&self, headers: &HeaderMap) -> bool {
        self.session_token(headers).is_some() || self.signed_in_browser(headers)
    }

    /// Whether the request's account sign-in cookie (`browser_cookie`) is one `guard` confirmed with the
    /// accounts service within the last minute (it confirms every request it passes).
    pub fn signed_in_browser(&self, headers: &HeaderMap) -> bool {
        let verified = self.verified_browsers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        browser_cookie(headers).is_some_and(|cookie| {
            verified.get(&auth::sha256_hex(cookie)).is_some_and(|at| at.elapsed() < Duration::from_secs(60))
        })
    }

    /// The Signal bridge whose device cookie the request carries. A browser paired before the
    /// account sign-in replaced pairing keeps its record in `devices.json` but is no credential.
    pub fn bridge_device(&self, headers: &HeaderMap) -> Option<auth::Device> {
        auth::device_for_cookie(&self.config.state_dir, header_str(headers, header::COOKIE))
            .filter(auth::Device::is_bridge)
    }

    /// Whether the request carries a session minted for a phone bridge (`/login?code=…&bridge=1`)
    /// or a Signal bridge's device cookie, and no account sign-in: a program, never a person's
    /// browser, so `guard` opens none of the UI's pages to it.
    pub fn machine_credential_only(&self, headers: &HeaderMap) -> bool {
        !self.signed_in_browser(headers) && (self.bridge_session(headers) || self.bridge_device(headers).is_some())
    }

    /// The request's session cookie that is one of this machine's sessions, trying each
    /// `ragon_session` the request carries (auth::cookies).
    pub fn session_token<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        let sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let answers = self.answers_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // An answers-only session is no owner session: every check of the owner's refuses it.
        auth::cookies(header_str(headers, header::COOKIE), auth::SESSION_COOKIE).find_map(|token| {
            let hash = auth::sha256_hex(token);
            if answers.contains(&hash) {
                None
            } else if sessions.contains(&hash) {
                Some(token)
            } else {
                self.public_requests.identity(token)
            }
        })
    }

    /// The paired device name when the request is authenticated by a paired device cookie and not
    /// by the owner's own session cookie.
    pub fn paired_device_name(&self, headers: &HeaderMap) -> Option<String> {
        if self.owner_session(headers) {
            return None;
        }
        auth::device_for_cookie(&self.config.state_dir, header_str(headers, header::COOKIE)).map(|device| device.name)
    }

    /// Whether the request is authenticated only by a paired device restricted to `watch`: it may
    /// read and follow threads, and nothing it sends may start or change work (SYNC §5.1, O4).
    pub fn watch_device(&self, headers: &HeaderMap) -> bool {
        if self.owner_session(headers) {
            return false;
        }
        auth::device_for_cookie(&self.config.state_dir, header_str(headers, header::COOKIE)).is_some_and(|device| device.scope == auth::Scope::Watch)
    }

    /// Whether `guard` verified this request's Bearer as a phone bridge's binding key (attested by
    /// the accounts service, for the account this node serves) on one of the bridge's own paths.
    pub fn binding_caller(&self, headers: &HeaderMap) -> bool {
        header_str(headers, BINDING_CALLER_HEADER).is_some_and(|value| auth::same_secret(value, binding_caller_mark()))
    }

    /// A stable id of the binding key a [`binding_caller`](Self::binding_caller) request carries.
    pub fn binding_caller_id(&self, headers: &HeaderMap) -> String {
        let token = crate::web_login::bearer(header_str(headers, header::AUTHORIZATION)).unwrap_or("");
        format!("binding:{}", auth::sha256_hex(token))
    }

    /// Whether the request carries a session cookie issued with `bridge=1` (`ragon chat`).
    pub fn bridge_session(&self, headers: &HeaderMap) -> bool {
        self.session_token(headers).is_some_and(|token| {
            self.bridge_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&auth::sha256_hex(token))
        })
    }

    /// Whether the request comes from a program on this machine itself: a loopback peer, and no
    /// front in between (a front connects from loopback too). An unknown peer is not this machine.
    pub(crate) fn from_this_machine(&self, peer: Option<std::net::IpAddr>, headers: &HeaderMap) -> bool {
        peer.is_some_and(|peer| peer.to_canonical().is_loopback()) && !self.through_proxy(headers)
    }

    /// The paired node serves its own user through loopback or the accepted socket's own interface.
    pub(crate) fn local_to_node(&self, peer: Option<std::net::IpAddr>, interface: Option<crate::admin::Interface>, headers: &HeaderMap) -> bool {
        peer.is_some_and(|peer| {
            let peer = peer.to_canonical();
            peer.is_loopback() || interface.is_some_and(|local| local.0.to_canonical() == peer)
        }) && !self.through_proxy(headers)
    }

    /// Whether the request carries the desktop app's session: from this machine, and still that of
    /// the sign-in it was given to (app_session.rs). It is no owner session: `guard` asks for it on
    /// [`app_call`]'s routes only.
    async fn app_session(&self, peer: Option<std::net::IpAddr>, headers: &HeaderMap) -> bool {
        if !self.from_this_machine(peer, headers) {
            return false;
        }
        let keys: Vec<String> = auth::cookies(header_str(headers, header::COOKIE), auth::APP_COOKIE).map(auth::sha256_hex).collect();
        // The app sends one cookie; several are not the app.
        matches!(keys.as_slice(), [key] if crate::app_session::admits(self, key).await)
    }

    /// Whether the request carries a session cookie issued with `profile=answers`.
    pub fn answers_session(&self, headers: &HeaderMap) -> bool {
        let answers = self.answers_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        auth::cookies(header_str(headers, header::COOKIE), auth::SESSION_COOKIE).any(|token| answers.contains(&auth::sha256_hex(token)))
    }

    /// The paired device a request carries, unless the owner's session comes with it; its scope holds
    /// for a socket whatever else opened it.
    fn paired_device(&self, headers: &HeaderMap) -> Option<PairedDevice> {
        if self.owner_session(headers) {
            return None;
        }
        auth::device_cookie(&self.config.state_dir, header_str(headers, header::COOKIE))
            .map(|(token, device)| PairedDevice { token: token.to_owned(), bridge: device.is_bridge(), watch: device.scope == auth::Scope::Watch })
    }

    /// Which of the request's cookies opens a socket, with the limits it brings; an answers-only
    /// session comes before any wider one. None when none does.
    pub fn socket_credential(&self, headers: &HeaderMap) -> Option<SocketCredential> {
        let cookies = header_str(headers, header::COOKIE);
        let device = self.paired_device(headers);
        let answers = {
            let answers = self.answers_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            auth::cookies(cookies, auth::SESSION_COOKIE).map(auth::sha256_hex).find(|hash| answers.contains(hash))
        };
        let by = if let Some(session) = answers {
            Admitted::Answers { session }
        } else if let Some(token) = self.session_token(headers) {
            Admitted::Session { session: auth::sha256_hex(token), bridge: self.bridge_session(headers) }
        } else if self.signed_in_browser(headers) {
            Admitted::Browser { cookie: auth::sha256_hex(browser_cookie(headers)?) }
        } else if device.as_ref().is_some_and(|device| device.bridge) {
            Admitted::Device
        } else {
            return None;
        };
        Some(SocketCredential { by, device })
    }

    /// Whether what opened a socket has ended since. A binding key ends on the accounts service's
    /// word only, not while the service cannot be asked: its open sockets outlast a restart of it.
    /// A person's Bearer opens a socket and is not asked about again; a browser's cookie and an
    /// internet session have their own checks (relay.rs).
    pub(crate) async fn socket_credential_ended(&self, credential: &SocketCredential) -> bool {
        if let Some(device) = &credential.device {
            let hash = auth::sha256_hex(&device.token);
            if !auth::load_devices(&self.config.state_dir).iter().any(|known| auth::same_secret(&known.token_sha256, &hash)) {
                return true;
            }
        }
        let bridge = matches!(&credential.by, Admitted::Device | Admitted::Bearer { binding: true, .. });
        if bridge && crate::bound_sign_in::elsewhere(self) {
            return true;
        }
        match &credential.by {
            Admitted::Answers { session } => !self.answers_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(session),
            Admitted::Bearer { token, binding: true } => match self.login.check(token).await {
                Ok(identity) => !identity.is_some_and(|identity| identity.is_binding() && self.served_account() == Some(identity.user_id)),
                Err(_) => false,
            },
            Admitted::Session { .. } | Admitted::Browser { .. } | Admitted::Device | Admitted::Bearer { .. } => false,
        }
    }

    /// Whether the caller is a phone bridge: a `bridge=1` session (`ragon chat`) or a Signal bridge device.
    pub fn is_bridge_caller(&self, headers: &HeaderMap) -> bool {
        self.bridge_session(headers)
            || (!self.owner_session(headers)
                && auth::device_for_cookie(&self.config.state_dir, header_str(headers, header::COOKIE)).is_some_and(|device| device.is_bridge()))
    }

    /// Whether `Host` names the configured HTTPS front (`telegram_mini_app_url` / `public_names`)
    /// and not loopback, the LAN or another address (specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §12.1 G2).
    /// Discord's front (`discord_web_url`) is a public name but not Telegram's: its launch carries
    /// nothing signed, so Telegram's launch pairing is not served there.
    pub fn front_host_ok(&self, headers: &HeaderMap) -> bool {
        let Some(host) = header_str(headers, header::HOST) else {
            return false;
        };
        let host = host.trim().to_ascii_lowercase();
        if host.is_empty() {
            return false;
        }
        if let Some(configured) = self
            .config
            .user_config
            .as_deref()
            .and_then(crate::telegram_app::mini_app_host)
        {
            return host == configured;
        }
        let discord = self.config.user_config.as_deref().and_then(crate::telegram_app::discord_web_host);
        !discord.is_some_and(|discord| discord.eq_ignore_ascii_case(&host))
            && self
                .config
                .public_names
                .iter()
                .any(|name| name.trim().eq_ignore_ascii_case(&host))
    }

    /// Whether a `Host` header is one of the overlay front's names (`public_names`), not the LAN's.
    pub fn public_host(&self, host: Option<&str>) -> bool {
        host.is_some_and(|host| {
            let host = host.trim().to_ascii_lowercase();
            self.config.public_names.iter().any(|name| name.trim().to_ascii_lowercase() == host)
        })
    }

    /// Whether a request came through a reverse proxy such as the overlay's HTTPS front: it names
    /// one of the front's names, or it carries a forwarding header. The front connects from
    /// loopback like a local client and may pass the client's own `Host` on (`tailscale serve`
    /// does), so `Host` alone cannot tell; the forwarding headers are written by the front itself,
    /// which drops a client's own (`tailscale serve` sets `X-Forwarded-For` and `X-Forwarded-Host`).
    /// A local client that sends one is only refused what the front is refused.
    pub fn through_proxy(&self, headers: &HeaderMap) -> bool {
        self.public_host(header_str(headers, header::HOST))
            || [header::FORWARDED.as_str(), "x-forwarded-for", "x-forwarded-host", "x-real-ip"].iter().any(|name| headers.contains_key(*name))
    }

    /// The address a browser's password and device-code attempts are counted by. A reverse proxy
    /// on this node names its client in the last entry of the last `X-Forwarded-For` line; a
    /// proxied request naming none, or naming a loopback address, or one with no known peer, is
    /// `unknown`: never the node's own console.
    pub fn sign_in_peer(&self, peer: Option<std::net::IpAddr>, headers: &HeaderMap) -> String {
        let unknown = || "unknown".to_string();
        let Some(peer) = peer.map(|peer| peer.to_canonical()) else {
            return unknown();
        };
        if !peer.is_loopback() || !self.through_proxy(headers) {
            return peer.to_string();
        }
        headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit(',').next())
            .and_then(|value| value.trim().parse::<std::net::IpAddr>().ok())
            .map(|client| client.to_canonical())
            .filter(|client| !client.is_loopback())
            .map_or_else(unknown, |client| client.to_string())
    }

    /// A proxy on this machine reports the browser's protocol. For a direct request the
    /// connection itself must be local or encrypted. TLS on the public listener ends at the node.
    pub(crate) fn private_way(&self, extensions: &axum::http::Extensions, headers: &HeaderMap) -> bool {
        if extensions.get::<crate::public::FromPublic>().is_some() {
            return true;
        }
        let loopback = extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().is_some_and(|info| info.0.ip().to_canonical().is_loopback());
        self.proxied_over_https(headers, loopback).unwrap_or_else(|| loopback || extensions.get::<crate::tls::Encrypted>().is_some_and(|connection| connection.0))
    }

    /// Whether the proxy in front says that this request came to it over HTTPS (the last
    /// `X-Forwarded-Proto`); None without a proxy. A protocol that is missing or unreadable is a no: a
    /// name set for the front says how it is meant to be reached, not how this request came.
    pub(crate) fn proxied_over_https(&self, headers: &HeaderMap, loopback_peer: bool) -> Option<bool> {
        let said = headers.get_all("x-forwarded-proto").iter().next_back();
        if said.is_none() && !self.through_proxy(headers) {
            return None;
        }
        let last = said.and_then(|value| value.to_str().ok()).and_then(|value| value.rsplit(',').next()).map(str::trim);
        Some(loopback_peer && last.is_some_and(|protocol| protocol.eq_ignore_ascii_case("https")))
    }

    /// The HTTPS address of this server for other machines, with a name that its certificate covers and
    /// that it answers to; None when it serves only its own machine, or has no such certificate or name.
    pub(crate) fn lan_https(&self) -> Option<String> {
        self.network_name.get().map(|name| format!("https://{name}:{}", self.config.port))
    }

    /// Why [`Self::lan_https`] has none, as Admin says it.
    pub(crate) fn no_lan_https(&self) -> &'static str {
        if self.config.lan_names.is_empty() {
            crate::admin::text::NO_LINK_ADDRESS
        } else if self.node_ca_dir.get().is_none() {
            crate::admin::text::NO_LINK_CERTIFICATE
        } else {
            crate::admin::text::NO_LINK_NAME
        }
    }

    /// Check the opaque cookie against the current account and its live device session.
    pub(crate) async fn browser_device_alive(&self, cookie: &str) -> bool {
        self.browser_device_status(cookie).await == BrowserDeviceStatus::Alive
    }

    pub(crate) async fn browser_device_status(&self, cookie: &str) -> BrowserDeviceStatus {
        use BrowserDeviceStatus::{Alive, Refused, Unavailable};
        let Some(account) = self.served_account() else { return Refused };
        if !browser_cookie_shaped(cookie) {
            return Refused;
        }
        let status = match self.login.as_user("POST", "/oauth/browser/session", cookie, None).await {
            Ok((200, body)) if body["user_id"].as_str() == Some(account.as_str()) => Alive,
            Ok((200 | 401 | 403, _)) => Refused,
            _ => Unavailable,
        };
        let mut verified = self.verified_browsers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        verified.retain(|_, at| at.elapsed() < Duration::from_secs(60));
        if status == Alive {
            verified.insert(auth::sha256_hex(cookie), std::time::Instant::now());
        } else {
            verified.remove(&auth::sha256_hex(cookie));
        }
        status
    }

    /// Who hands a session over with `token`: only the account this `ragon web` serves, or the first one
    /// it may claim. Another account's session would make the owner's agent run as that account.
    pub(crate) async fn handing_over(&self, headers: &HeaderMap, token: &str) -> Result<crate::web_login::Identity, HandOverRefusal> {
        let identity = self.login.check(token).await.map_err(HandOverRefusal::Unavailable)?.ok_or(HandOverRefusal::InvalidToken)?;
        if self.served_account().as_ref() == Some(&identity.user_id) || self.claim_account(headers, &identity) {
            Ok(identity)
        } else {
            Err(HandOverRefusal::WrongAccount)
        }
    }

    /// Whether the Bearer is a good token of the account served. Err: it could not be checked now.
    pub(crate) async fn known_bearer(&self, headers: &HeaderMap) -> Result<bool, String> {
        let Some(token) = crate::web_login::bearer(header_str(headers, header::AUTHORIZATION)) else { return Ok(false) };
        Ok(self.login.check(token).await?.is_some_and(|identity| self.served_account() == Some(identity.user_id)))
    }

    /// Hands a checked session to the app-servers. None when someone signed in or out since `mark`
    /// (`Login::mark`, taken before the check), or this session was signed out or replaced: the session stays as that left it. Otherwise how many
    /// app-servers were told, and the cookie to set in the browser that gave the session.
    pub(crate) fn attach_login(&self, mark: u64, headers: &HeaderMap, extensions: &axum::http::Extensions, token: &str, refresh: &str, identity: crate::web_login::Identity) -> Option<(usize, Option<HeaderValue>)> {
        if browser_cookie(headers).is_some() {
            // The browser owns this refresh token. Keep it out of the node-wide handoff.
            return Some((0, None));
        }
        let secret = auth::random_hex(32);
        let had = auth::cookie(header_str(headers, header::COOKIE), HANDOFF_COOKIE);
        let told = self.login.set_session_since(mark, token, refresh, identity, &secret, had)?;
        let secure = self.secure_cookie(headers, extensions);
        let cookie = format!("{HANDOFF_COOKIE}={secret}; HttpOnly; SameSite=Strict; Path=/; Max-Age={DEVICE_COOKIE_MAX_AGE}{secure}");
        let mut cookie = HeaderValue::from_str(&cookie).expect("a generated cookie is ASCII");
        cookie.set_sensitive(true);
        Some((told, Some(cookie)))
    }

    /// Takes the browser cookie out of a new token set, so that no page ever reads it, and makes the
    /// `Set-Cookie` that opens the web page with it. None when the set has none. Err when the set names
    /// no session: without its number the cookie could not be told from another sign-in's.
    pub(crate) fn take_browser_cookie(&self, set: &mut serde_json::Value, headers: &HeaderMap, extensions: &axum::http::Extensions) -> Result<Option<HeaderValue>, ()> {
        let cookie = set.as_object_mut().and_then(|set| set.remove("browser_cookie"));
        let Some(cookie) = cookie.as_ref().and_then(serde_json::Value::as_str).filter(|cookie| browser_cookie_shaped(cookie)) else { return Ok(None) };
        let session = set.get("access_token").and_then(serde_json::Value::as_str).and_then(crate::app_session::session_of);
        let session = session.filter(|session| *session > 0).ok_or(())?;
        let secure = self.secure_cookie(headers, extensions);
        let value = format!("{}={cookie}; HttpOnly; SameSite=Strict; Path=/; Max-Age={DEVICE_COOKIE_MAX_AGE}{secure}", browser_cookie_name(session));
        let mut value = HeaderValue::from_str(&value).map_err(|_| ())?;
        value.set_sensitive(true);
        Ok(Some(value))
    }

    /// The attribute that keeps a cookie on HTTPS, for a request that came over it.
    pub(crate) fn secure_cookie(&self, headers: &HeaderMap, extensions: &axum::http::Extensions) -> &'static str {
        let tls = extensions.get::<axum::extract::ConnectInfo<crate::tls::Peer>>().is_some_and(|peer| peer.0.tls);
        if tls || self.public_host(header_str(headers, header::HOST)) { "; Secure" } else { "" }
    }

    /// `sign_in_peer` as the socket address `account::forward` names to the accounts service; the
    /// port means nothing, and None is sent as `unknown`.
    pub(crate) fn relay_addr(&self, peer: Option<std::net::SocketAddr>, headers: &HeaderMap) -> Option<std::net::SocketAddr> {
        let named = self.sign_in_peer(peer.map(|peer| peer.ip()), headers);
        named.parse().ok().map(|ip| std::net::SocketAddr::new(ip, 0))
    }

    /// A session token only this node holds, for the public listener to present on behalf of a
    /// visitor it has signed in itself (public.rs): never sent to a browser.
    pub fn mint_internal_session(&self) -> String {
        self.new_session_with(false)
    }

    pub(crate) fn new_session_with(&self, bridge: bool) -> String {
        self.new_session_as(bridge, false)
    }

    /// A session; an answers-only one is never a bridge session, so the routes a bridge may reach are shut to it.
    fn new_session_as(&self, bridge: bool, answers: bool) -> String {
        let token = auth::random_hex(32);
        let token = if answers { format!("answers-{token}") } else { token };
        let hash = auth::sha256_hex(&token);
        if answers {
            let mut grants = self.answers_sessions.lock().unwrap_or_else(|p| p.into_inner());
            if grants.len() >= 128 {
                grants.pop_front();
            }
            grants.push_back(hash);
            return token;
        }
        self.sessions.lock().unwrap_or_else(|p| p.into_inner()).insert(hash.clone());
        if bridge {
            self.bridge_sessions.lock().unwrap_or_else(|p| p.into_inner()).insert(hash);
        }
        token
    }

    /// Notes a notification a tab's connection carried; keeps Night Shift's marker in step.
    pub fn observe_busy(&self, tab: u64, method: &str, params: Option<&serde_json::Value>) {
        let mut busy = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        if busy.entry(tab).or_default().observe(method, params) {
            self.sync_marker(&busy);
        }
    }

    /// Forgets a tab that closed: its turns are no longer anyone's to wait for here.
    pub fn forget_tab(&self, tab: u64) {
        self.chat_repos.forget_tab(tab);
        self.login.forget(tab);
        let mut busy = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        busy.remove(&tab);
        // Also with nothing removed: the tab may have left a turn behind that runs on.
        self.sync_marker(&busy);
    }

    /// Writes Night Shift's marker and the running threads again.
    pub fn sync_busy(&self) {
        let busy = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        self.sync_marker(&busy);
    }

    pub fn marker_path(&self) -> PathBuf {
        self.config.codex_home.join("night").join("busy").join(std::process::id().to_string())
    }

    fn sync_marker(&self, busy: &HashMap<u64, BusyTracker>) {
        let mut threads: BTreeSet<String> = busy.values().flat_map(|tracker| tracker.threads().cloned()).collect();
        threads.extend(self.chat_repos.unfollowed_threads());
        self.chat_repos.sync_running_threads(&threads);
        let path = self.marker_path();
        if threads.is_empty() {
            let _ = std::fs::remove_file(&path);
        } else {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, json!({ "threads": threads }).to_string());
        }
    }

    /// The model the launcher last wrote into the catalog, for the UI's start-up screen.
    pub fn served_model(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.config.codex_home.join("model_catalog.json")).ok()?;
        let catalog: serde_json::Value = serde_json::from_str(&text).ok()?;
        let first = catalog.get("models")?.get(0)?;
        first.get("slug").or_else(|| first.get("id")).and_then(|name| name.as_str()).map(str::to_string)
    }

    /// The Slower mode label the launcher left for a node on an older Mac (`slower_mode.txt`,
    /// ragon-rs `mac_engine.rs`); `None` when the file is missing or empty.
    pub fn slower_mode(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.config.codex_home.join("slower_mode.txt")).ok()?;
        let line = text.trim();
        (!line.is_empty()).then(|| line.to_string())
    }

    /// Whether the served model takes images: true only when the launcher wrote `image` into the
    /// catalog's `input_modalities`, which it does after asking the model server (ragon-rs
    /// `vision.rs`). A catalog that does not say is not taken as a yes.
    pub fn served_model_takes_images(&self) -> bool {
        let Ok(text) = std::fs::read_to_string(self.config.codex_home.join("model_catalog.json")) else { return false };
        let Ok(catalog) = serde_json::from_str::<serde_json::Value>(&text) else { return false };
        catalog
            .pointer("/models/0/input_modalities")
            .and_then(|modalities| modalities.as_array())
            .is_some_and(|modalities| modalities.iter().any(|m| m.as_str() == Some("image")))
    }
}

pub fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The only requests other than a read that a `watch` device may send (see [`guard`]): the Mini
/// App's launch check, which verifies Telegram's signature and writes nothing, and without which a
/// watch device's Mini App never opens (bridge.js; CHAT_REPOS §12.1 G2).
pub const WATCH_MAY_SEND: &[&str] = &["/api/telegram/check"];

/// The application, every route behind [`guard`].
pub fn router(server: Arc<Server>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/assets/{*path}", get(asset))
        .route("/bridge.js", get(bridge_js))
        .route("/ws", get(websocket))
        .route("/ws/answers", get(answers_websocket))
        .route("/api/upload", post(upload).layer(DefaultBodyLimit::disable()))
        .route("/api/projects/folder", post(project_folder).delete(project_folder_remove))
        .route("/api/projects/own", get(project_own))
        .route("/api/projects/file", post(project_file).layer(DefaultBodyLimit::disable()))
        .route("/api/transcribe", post(transcribe).layer(DefaultBodyLimit::disable()))
        .route("/api/apps", get(not_built))
        .route("/images/{*path}", get(image))
        .route("/docs/{collection}/{id}", get(document))
        .route("/api/docs", get(docs_status))
        .route("/api/docs/{action}", post(docs_change))
        .route("/healthz", get(healthz))
        .route("/api/airgapped", get(airgapped))
        .route("/api/chat/settings", get(chat_settings))
        .route("/api/node/role", get(node_role))
        .route("/api/bridge/conversation", get(bridge_conversation_get).post(bridge_conversation_put))
        .route("/api/ask/files", get(ask_files))
        .route("/api/night/repos", get(night_repos))
        .route("/api/night/add", post(night_add))
        .route("/api/night/status", get(night_status))
        .route("/api/night/reports", get(night_reports))
        .route("/api/automations", any(automations_route))
        .route("/api/automations/{*rest}", any(automations_route))
        .route("/api/ask/file", get(ask_file))
        .route("/api/ask/download", get(ask_download))
        .route("/api/telegram/check", post(telegram_check))
        .route("/api/telegram/launch-pair", get(telegram_pairing_removed).post(telegram_pairing_removed))
        .route("/api/telegram/pending-pairs", get(telegram_pairing_removed))
        .route("/api/telegram/pending-pairs/approve", post(telegram_pairing_removed))
        .route("/api/telegram/pending-pairs/decline", post(telegram_pairing_removed))
        .route("/api/monitor/status", get(monitor_json))
        .route("/api/monitor/notices", any(monitor_notices))
        .route("/status", get(monitor_page))
        .route("/api/forge", get(forge_status))
        .route("/forge", any(forge_proxy))
        .route("/forge/", any(forge_proxy))
        .route("/forge/{*path}", any(forge_proxy).layer(DefaultBodyLimit::disable()))
        .route("/phone", get(phone_page))
        .route("/phone.js", get(phone_js))
        .route("/phone-sw.js", get(phone_sw_js))
        .route("/api/phone/route", get(phone_route))
        .route("/api/phone/push", get(phone_push_state).post(phone_push_add).delete(phone_push_remove))
        .route("/api/phone/cloud-task", post(phone_cloud_task))
        .route("/login", get(login))
        .route("/signin", get(signin_page))
        .route("/signin.js", get(signin_js))
        .route("/device", get(signin_page))
        .route("/oauth/authorize", get(signin_page))
        .route("/codex/device", get(codex_device))
        .merge(crate::enterprise::routes())
        .merge(crate::invite::routes())
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/refresh", post(auth_refresh))
        .route("/api/auth/session", post(auth_session).delete(auth_logout))
        .route("/api/auth/device", post(auth_device))
        .route("/api/auth/authorize", post(auth_authorize))
        .route("/pair.css", get(pair_css))
        .route("/ragon-app-icon.png", get(app_icon))
        .route("/account", get(crate::account::page))
        .route("/account.js", get(crate::account::script))
        .route("/oauth/token", any(crate::account::proxy))
        .route("/oauth/revoke", any(crate::account::proxy))
        .route("/ragon/v1/ca.pem", get(node_ca))
        .route("/ragon/v1/{*path}", any(crate::account::proxy))
        .merge(crate::admin::routes())
        .merge(crate::admin::emergency::routes())
        .merge(crate::sync_hub::routes())
        .merge(crate::chat_repos::routes())
        .merge(crate::views::routes())
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(server.clone(), guard))
        .layer(axum::middleware::from_fn_with_state(server.clone(), crate::primary_only::before_routes))
        .with_state(server)
}

/// What every request passes first: the `Host` it names, its `Origin` when it changes something
/// or opens the bridge, and a credential everywhere but the three pages that hand one out.
async fn guard(State(server): State<Arc<Server>>, mut request: Request, next: Next) -> Response {
    // Only this guard may say a request came with a verified phone-bridge binding key.
    request.headers_mut().remove(BINDING_CALLER_HEADER);
    let headers = request.headers();
    if !server.addresses.host_ok(header_str(headers, header::HOST)) {
        return secured(page_refusal(StatusCode::MISDIRECTED_REQUEST, headers, request.uri().path(), "This server does not answer to that name.\n"));
    }
    let path = request.uri().path();
    // The notices route checks its Bearer binding before the method. Cookies carry no authority here.
    if path == "/api/monitor/notices" {
        return secured(next.run(request).await);
    }
    // An account sign-in cookie is checked with the accounts service first, on every request, so
    // a device removed under the account, a removed account or a session unused for 30 days opens
    // nothing from its next request on; `owner_session` below sees this answer.
    let (browser, browser_unavailable) = match browser_cookie(headers) {
        Some(cookie) => match server.browser_device_status(cookie).await {
            BrowserDeviceStatus::Alive => (Some(BrowserDevice(cookie.to_owned())), false),
            BrowserDeviceStatus::Refused => (None, false),
            BrowserDeviceStatus::Unavailable => (None, true),
        },
        None => (None, false),
    };
    let changes = !matches!(*request.method(), Method::GET | Method::HEAD);
    // A `watch` device changes nothing (SYNC §5.1, O4): every request but a read is refused here,
    // on every route and on a path that does not exist, so a new route is covered without a check
    // of its own. Only what is in `WATCH_MAY_SEND` passes; `/ws` filters its messages (relay.rs).
    if changes
        && !WATCH_MAY_SEND.contains(&request.uri().path())
        && let Some(refused) = refuse_watch(&server, headers)
    {
        return secured(refused);
    }
    // Git over HTTP to the forge carries the forge's own credentials, as on the forge's own port,
    // and is passed on only to a client on the LAN or this machine, never through a front (forge.rs).
    if crate::forge::is_git(request.uri().path()) && !server.through_proxy(headers) {
        return secured(next.run(request).await);
    }
    let upgrade = header_str(headers, header::UPGRADE).is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    // Admin mode's routes check the credential first and `Origin` after it, so a non-admin sees the
    // 404 of any unknown path, and accept the desktop main process's `app://` (admin/mod.rs).
    let admin_path = request.uri().path().starts_with("/api/admin/");
    if (upgrade || changes) && !admin_path && !server.addresses.origin_ok(header_str(headers, header::ORIGIN)) {
        let refusal = page_refusal(
            StatusCode::FORBIDDEN, headers, path,
            "Requests from other sites are refused.\n",
        );
        return secured(refusal);
    }
    // A signed-in user's JWT opens the socket and the voice upload as a Bearer (AUTH §5.9, §14.4),
    // beside the cookies; it is checked with the accounts service.
    // A phone bridge's binding key is a Bearer too (§14.1): the socket, uploads and the files an
    // Ask thread made.
    // The bridge's other calls (the air-gap level, its chat settings, Night Shift from the phone,
    // the sync notices) open to a binding key only, never to a person's JWT.
    let bridge_call = bridge_only_path(path) || bridge_automations_route(request.method(), path);
    // The air-gap level and the node's role stay readable: without the one a bridge may not even say that
    // it stopped, and without the other it does not connect to say it.
    let stopped = || !matches!(path, "/api/airgapped" | crate::primary_only::NODE_ROLE) && crate::bound_sign_in::elsewhere(&server);
    if server.bridge_device(headers).is_some() && !server.owner_session(headers) && stopped() {
        return secured(bridge_stopped());
    }
    // One Accounts lookup per request decides both: the served account's own credential opens the
    // route, and a phone bridge's binding key of an account that is not served, whoever is served now
    // and also when nobody is (AUTH §14.6), is told so: 403, not the sign-in page's 401, so the bridge
    // stops retrying and tells its chat once. A failed lookup, an unknown or revoked key, a server that
    // cannot tell whom it serves and a person's JWT of another account keep the 401.
    if (matches!(path, "/ws" | "/ws/answers" | "/api/transcribe" | "/api/upload" | "/api/ask/files" | "/api/ask/file") || bridge_call)
        && !server.authenticated(path, headers)
        && let Some(token) = crate::web_login::bearer(header_str(headers, header::AUTHORIZATION))
        && !same_owner_token(&server, token)
        && let Some(identity) = server.login.verify(token).await
    {
        let served = served_if_known(&server.config.state_dir, &server.config.codex_home);
        // Another account's bridge learns the level and the role and nothing else: it needs both to say that it stopped.
        let level = matches!(path, "/api/airgapped" | crate::primary_only::NODE_ROLE) && request.uri().query().is_none();
        match served {
            Ok(served) if served.as_ref() == Some(&identity.user_id) || level && identity.is_binding() => {
                if identity.is_binding() && stopped() {
                    return secured(bridge_stopped());
                }
                if !bridge_call || identity.is_binding() {
                    let credential = SocketCredential {
                        by: Admitted::Bearer { token: token.to_owned(), binding: identity.is_binding() },
                        device: server.paired_device(headers),
                    };
                    if bridge_call && let Ok(value) = HeaderValue::from_str(binding_caller_mark()) {
                        request.headers_mut().insert(BINDING_CALLER_HEADER, value);
                    }
                    request.extensions_mut().insert(AdmittedCaller {
                        bridge: identity.is_binding(),
                        watch: credential.device.as_ref().is_some_and(|device| device.watch),
                    });
                    request.extensions_mut().insert(credential);
                    return secured(next.run(request).await);
                }
            }
            Ok(_) if identity.is_binding() => {
                let mut refusal = json_response(StatusCode::FORBIDDEN, json!({ "error": "wrong_account", "error_description": WRONG_ACCOUNT.trim_end() }));
                if let Ok(account) = HeaderValue::from_str(&identity.user_id) {
                    refusal.headers_mut().insert(REFUSED_ACCOUNT_HEADER, account);
                }
                return secured(refusal);
            }
            _ => {}
        }
    }
    // Admin routes take a Bearer only, never a cookie: they judge the credential themselves. So do
    // the emergency page's: at the node itself, on a secondary, with a code minted by sudo.
    if admin_path || crate::admin::emergency::is_emergency_path(path) {
        return secured(next.run(request).await);
    }
    // `/api/sync/pair` answers 404 while the hub is off, and pairs an agent only with a code.
    // Nothing here hands a browser a way in but the account sign-in (`/api/auth/login`): `/login`
    // mints only a phone bridge's session, which opens no page of the UI below, and the desktop
    // app's, which opens the routes of `app_call` and `app_run_call` alone.
    let public = matches!(
        path,
        "/login" | "/pair.css" | "/ragon-app-icon.png" | "/signin" | "/signin.js" | "/device" | "/codex/device" | "/oauth/authorize" | "/api/auth/login" | "/api/auth/refresh" | "/api/auth/device" | "/api/auth/authorize" | "/api/auth/session" | "/api/sync/pair" | "/api/telegram/launch-pair" | "/ragon/v1/ca.pem"
    ) || crate::enterprise::PUBLIC_PATHS.contains(&path)
        || crate::invite::PUBLIC_PATHS.contains(&path)
        || (path == "/bridge.js" && server.front_host_ok(headers));
    // A person's browser gets the UI only with an account sign-in. A bridge's session or a Signal
    // bridge's device cookie is a program's credential: it keeps its routes, never a page.
    let peer = request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|info| info.0.ip());
    let app_route = app_call(request.method(), path)
        || (app_run_call(request.method(), path) && crate::app_session::scheduled_view_on(&server.config.codex_home));
    let app = app_route && server.app_session(peer, headers).await;
    let named = AdmittedCaller::read(&server, headers);
    let refused = !public
        && !app
        && (!server.authenticated(path, headers) || (ui_page(path) && server.machine_credential_only(headers)));
    if refused {
        // The authorization page is HTTPS and the registered Forge callback can be HTTP.
        // Establish a document at the callback origin before trying its Strict browser cookie.
        // This response never reaches Forgejo. The second request goes through the same guard.
        if path == crate::forge::OAUTH_CALLBACK && request.method() == Method::GET
            && header_str(headers, header::ACCEPT).is_some_and(|accept| accept.contains("text/html"))
        {
            const RESUME: &str = r"<!doctype html>
<meta charset=utf-8>
<title>Forge sign-in</title>
<p>Sign in to Ragon in this browser before returning to Forge.</p>
<script>
const state = new URLSearchParams(location.search).get('state');
if (state && sessionStorage.getItem('ragon-forge-return') !== state) {
    sessionStorage.setItem('ragon-forge-return', state);
    location.replace(location.pathname + location.search);
}
</script>";
            let mut response = html(StatusCode::UNAUTHORIZED, RESUME);
            // The script asks for the same address once more, now from this origin, so the browser adds
            // the cookie. The address must not differ by a fragment alone: that would move within this
            // page and send nothing. The tab remembers the `state` it retried, so a browser that is not
            // signed in stays here instead of looping.
            // The hash permits only the fixed script in RESUME. Callback parameters stay in the URL.
            response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
                RESUME_CSP,
            ));
            return secured(response);
        }
        if path == "/phone" && request.method() == Method::GET
            && matches!(header_str(headers, header::HeaderName::from_static("sec-fetch-site")), Some("cross-site" | "none"))
            && header_str(headers, header::HeaderName::from_static("sec-fetch-mode")) == Some("navigate")
            && header_str(headers, header::HeaderName::from_static("sec-fetch-dest")) == Some("document")
            && !request.uri().query().is_some_and(|query| {
                query.split('&').any(|item| item == "phone_retry=1")
            })
        {
            return phone_signin_retry();
        }
        // A browser paired before sign-in replaced pairing carries a device cookie that opens
        // nothing now: the sign-in page says why, once, and the cookie is cleared.
        let paired_before = auth::cookie(header_str(headers, header::COOKIE), auth::DEVICE_COOKIE).is_some()
            && server.bridge_device(headers).is_none();
        let mut response = if path == "/" || path == "/index.html" {
            let offered = server.served_account().is_some() && !server.config.accounts_addr.is_empty();
            let page = assets::locked_page(server.front_host_ok(headers), offered, paired_before, headers);
            password_page(StatusCode::UNAUTHORIZED, page, server.from_this_machine(peer, headers))
        } else if path == "/ragon/v1/users/me" && browser_unavailable {
            // The profile request lost its browser authorization before the Bearer could be checked.
            json_response(StatusCode::UNAUTHORIZED, json!({ "error": { "code": "accounts_unavailable" } }))
        } else {
            page_refusal(StatusCode::UNAUTHORIZED, headers, path, SIGN_IN_FIRST)
        };
        if paired_before {
            let clear = format!("{}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0", auth::DEVICE_COOKIE);
            if let Ok(value) = HeaderValue::from_str(&clear) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
        }
        return secured(response);
    }
    let caller = named.or(AdmittedCaller::read(&server, headers));
    if matches!(path, "/ws" | "/ws/answers")
        && let Some(credential) = server.socket_credential(headers)
    {
        request.extensions_mut().insert(credential);
    }
    request.extensions_mut().insert(caller);
    if let Some(device) = browser {
        request.extensions_mut().insert(device);
    }
    if app {
        request.extensions_mut().insert(AppSession);
    }
    secured(next.run(request).await)
}

/// What the sign-in page says once to a browser paired before, and what the pairing routes answer.
pub const PAIRING_REPLACED: &str = "Pairing was replaced by sign-in. Use your Ragon username and password.";

/// What a request without an account sign-in is told on any path but the root page.
pub const SIGN_IN_FIRST: &str = "Sign in first with your Ragon username and password.\n";

/// The UI's own pages: what only an account sign-in opens, never a program's credential.
pub fn ui_page(path: &str) -> bool {
    matches!(path, "/" | "/index.html" | "/account" | "/account.js" | "/status")
        || path.starts_with("/assets/")
        || path == "/forge"
        || path.starts_with("/forge/")
}

/// See [`Server::served_account`]: the user id `served-account.json` names, else the account
/// `<codex_home>` is signed in to.
pub fn served_account_in(state_dir: &Path, codex_home: &Path) -> Option<String> {
    let read = |path: PathBuf| std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    if let Some(value) = read(state_dir.join(SERVED_ACCOUNT)) {
        return value.get("user_id").map(|id| id.as_str().map_or_else(|| id.to_string(), str::to_string)).filter(|id| !id.is_empty());
    }
    crate::bound_sign_in::account(codex_home)
}

/// [`served_account_in`] for one who must know that nobody is served: an error means that it cannot be told.
fn served_if_known(state_dir: &Path, codex_home: &Path) -> std::io::Result<Option<String>> {
    if let Some(account) = served_account_in(state_dir, codex_home) {
        return Ok(Some(account));
    }
    match std::fs::read(state_dir.join(SERVED_ACCOUNT)) {
        Ok(kept) => serde_json::from_slice::<serde_json::Value>(&kept).map(|_| None).map_err(Into::into),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => crate::bound_sign_in::account_if_known(codex_home),
        Err(err) => Err(err),
    }
}

/// The file in `ragon web`'s state folder that names the account it serves.
pub const SERVED_ACCOUNT: &str = "served-account.json";

/// What `ragon web pair` answers a Signal bridge on a home with an account.
pub const BRIDGE_PAIRS_THROUGH_ITS_ACCOUNT: &str =
    "A Signal bridge pairs through your Ragon account now: run `ragon signal setup` (or `ragon signal migrate` for a bridge paired before).\n";

/// What the desktop app is told when it is not signed in to the account this server serves.
pub const APP_OTHER_ACCOUNT: &str = "Sign in to the app with the account this machine's ragon web serves.";

/// What a phone bridge gets once this home was signed in to another primary ([`crate::bound_sign_in::elsewhere`]).
fn bridge_stopped() -> Response {
    json_response(StatusCode::FORBIDDEN, json!({
        "error": "set_up_elsewhere",
        "error_description": "This computer is signed in to another Ragon primary now. Set this bridge up again.",
    }))
}

/// What a valid credential of another account gets (AUTH §14.6).
pub const WRONG_ACCOUNT: &str = "This ragon web belongs to another account: its threads and files are not yours to open.\n";

/// On the 403 of a binding key whose account is not served: the user id of the key's own account, never of the
/// one that is served. Its bridge asks again once that account is served.
pub const REFUSED_ACCOUNT_HEADER: &str = "x-ragon-refused-account";

/// Why a hand-over sets no session (`Server::handing_over`). `Unavailable` says nothing about the token:
/// the browser keeps its session and asks again.
pub(crate) enum HandOverRefusal {
    WrongAccount,
    InvalidToken,
    Unavailable(String),
}

/// What a hand-over gets when someone signed in or out while its token was checked.
pub(crate) const SESSION_CHANGED: &str = "The session changed while it was handed over: try again.";

/// The paths a phone bridge's binding key opens beside the socket and the uploads: what the
/// Signal and chat bridges ask `ragon web` besides their turns (signal/src/agent.rs,
/// signal/src/serve.rs, chat/src/hub.rs). Run actions (`/api/automations/runs/…`) stay closed.
pub fn bridge_only_path(path: &str) -> bool {
    matches!(path, "/api/airgapped" | "/api/chat/settings" | crate::primary_only::NODE_ROLE | "/api/sync/notices" | BRIDGE_CONVERSATION | BRIDGE_REPO_PATHS_CURRENT | BRIDGE_REPO_PATHS_STATE | BRIDGE_REPO_PATHS_PUSH | BRIDGE_REPO_PATHS_MERGE)
        || path.starts_with("/api/night/")
        || path.starts_with(crate::views::PATH)
}

/// The checkout calls behind the chat's `/push` and `/merge` (hub.rs `repo_confirm`,
/// `repo_confirmed`): a binding key opens these four and no other `/api/repos/` route.
const BRIDGE_REPO_PATHS_CURRENT: &str = "/api/repos/current";
const BRIDGE_REPO_PATHS_STATE: &str = "/api/repos/state";
const BRIDGE_REPO_PATHS_PUSH: &str = "/api/repos/push";
const BRIDGE_REPO_PATHS_MERGE: &str = "/api/repos/merge";

/// The header only `guard` sets, to a per-process secret, on a request whose Bearer is a binding
/// key the accounts service attested for the account this `ragon web` serves. A client's own copy
/// is removed first.
const BINDING_CALLER_HEADER: header::HeaderName = header::HeaderName::from_static("x-ragon-binding-caller");

fn binding_caller_mark() -> &'static str {
    static MARK: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    MARK.get_or_init(|| auth::random_hex(16))
}

fn valid_bridge_automation_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && !matches!(id, "runs" | "reports")
}

/// The `/api/automations` routes a phone bridge's binding key opens (AUTOMATIONS §3.3, §4.7):
/// `GET`/`POST /api/automations`, `GET /api/automations/index` and `/api/automations/reports`,
/// `PATCH`/`DELETE /api/automations/<id>`, `POST /api/automations/<id>/run`, and paired-owner
/// `PATCH`/`POST .../run`. `/api/automations/runs/…` and non-`GET` `/reports` stay closed.
fn bridge_automations_route(method: &Method, path: &str) -> bool {
    if path == "/api/automations" {
        return matches!(*method, Method::GET | Method::POST);
    }
    let Some(rest) = path.strip_prefix("/api/automations/") else { return false };
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return false;
    }
    match (method, parts.as_slice()) {
        (&Method::GET, ["index" | "reports"]) => true,
        (&Method::PATCH | &Method::DELETE, [id]) => valid_bridge_automation_id(id),
        (&Method::POST, [id, "run"]) => valid_bridge_automation_id(id),
        (&Method::PATCH, ["owners", segment, "entries", id]) => {
            crate::automations::valid_owner_segment(segment) && valid_bridge_automation_id(id)
        }
        (&Method::POST, ["owners", segment, "entries", id, "run"]) => {
            crate::automations::valid_owner_segment(segment) && valid_bridge_automation_id(id)
        }
        _ => false,
    }
}

/// What the desktop app's session always opens (desktop/electron/src/automations.ts
/// `allowedRoute`, monitor.ts): the automations list and its edits, and the node monitor's state.
/// With `[features] scheduled_view` on it opens [`app_run_call`]'s routes as well.
fn app_call(method: &Method, path: &str) -> bool {
    match path {
        "/api/automations" => matches!(*method, Method::GET | Method::POST),
        "/api/monitor/status" => *method == Method::GET,
        _ => {
            matches!(*method, Method::PATCH | Method::DELETE)
                && path.strip_prefix("/api/automations/").is_some_and(valid_bridge_automation_id)
        }
    }
}

/// What the desktop app's session opens besides while `[features] scheduled_view` is on
/// (desktop/electron/src/automations.ts `WEB_ROUTES`): the runs, their reports, marks, diff, Apply
/// and Discard, "Run now", and the automations of a paired machine.
fn app_run_call(method: &Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/automations/") else { return false };
    let parts: Vec<&str> = rest.split('/').collect();
    match (method, parts.as_slice()) {
        (&Method::GET, ["runs" | "reports"]) => true,
        (&Method::GET, ["runs", run, "diff"]) => valid_bridge_automation_id(run),
        (&Method::POST, ["runs", run, "read" | "archive" | "pin" | "apply" | "discard"]) => valid_bridge_automation_id(run),
        (&Method::POST, [id, "run"]) => *id != "owners" && valid_bridge_automation_id(id),
        (&Method::POST, ["owners", segment, "entries"]) => crate::automations::valid_owner_segment(segment),
        (&Method::PATCH | &Method::DELETE, ["owners", segment, "entries", id])
        | (&Method::POST, ["owners", segment, "entries", id, "run"]) => {
            crate::automations::valid_owner_segment(segment) && valid_bridge_automation_id(id)
        }
        _ => false,
    }
}

fn secured(mut response: Response) -> Response {
    let headers = response.headers_mut();
    // A served document carries a stricter policy of its own (documents.rs).
    headers.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(CSP));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    // The forge's pages may be framed by this server's own (forge.rs); nothing else may be.
    headers.entry(header::X_FRAME_OPTIONS).or_insert(HeaderValue::from_static("DENY"));
    headers.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
    response
}

/// Keep plain-text responses for API clients. A browser navigation (`Accept: text/html`) uses the public page frame.
pub(crate) fn page_refusal(status: StatusCode, headers: &HeaderMap, path: &str, message: &str) -> Response {
    let wants_html = header_str(headers, header::ACCEPT).is_some_and(|accept| {
        accept.split(',').any(|item| item.split(';').next().is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html")))
    });
    if !wants_html {
        let mut response = text(status, message);
        response.headers_mut().insert(header::VARY, HeaderValue::from_static("Accept"));
        return response;
    }
    let sign_in_links: &[(&str, &str)] = &[("/", "Sign in")];
    let home_links: &[(&str, &str)] = &[("/", "Back to Ragon")];
    let status_links: &[(&str, &str)] = &[("/status", "Retry"), ("/", "Back to Ragon")];
    let account_links: &[(&str, &str)] = &[("/account", "Back to Account"), ("/", "Back to Ragon")];
    let empty_links: &[(&str, &str)] = &[];

    // The sign-in refusal is in the reader's language; the other frames are English.
    let localized = status == StatusCode::UNAUTHORIZED && message == SIGN_IN_FIRST;
    let language = if localized { access_i18n::locale(headers) } else { "en" };
    let (title, links): (&str, &[(&str, &str)]) = if status == StatusCode::MISDIRECTED_REQUEST {
        ("Wrong server address", empty_links)
    } else if path == "/account" {
        ("Account", if status == StatusCode::UNAUTHORIZED { sign_in_links } else { account_links })
    } else if path == "/status" {
        ("Node status", if status == StatusCode::UNAUTHORIZED { sign_in_links } else { status_links })
    } else if status == StatusCode::UNAUTHORIZED {
        ("Sign in required", sign_in_links)
    } else if status == StatusCode::FORBIDDEN {
        ("Access refused", sign_in_links)
    } else if status == StatusCode::NOT_FOUND {
        ("Not found", home_links)
    } else if status == StatusCode::PAYLOAD_TOO_LARGE {
        ("Request too large", home_links)
    } else {
        ("Request refused", home_links)
    };
    let title = if localized { access_i18n::text("access.locked.title", language).to_string() } else { title.to_string() };
    let mut response = html(status, &assets::refusal_page_in(&title, message, language, links));
    response.headers_mut().insert(header::VARY, HeaderValue::from_static("Accept"));
    if wants_html && localized {
        access_i18n::vary(&mut response);
    }
    response
}

fn text(status: StatusCode, body: &str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body.to_string()).into_response()
}

fn html(status: StatusCode, body: &str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body.to_string()).into_response()
}

/// A page in the reader's language: the answer depends on `Accept-Language` and the language cookie.
pub(crate) fn html_localized(status: StatusCode, body: &str) -> Response {
    let mut response = html(status, body);
    access_i18n::vary(&mut response);
    response
}

fn json_response(status: StatusCode, value: serde_json::Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

/// Only the signed-in UI document gets the explicit same-origin WebSocket source
/// required by Safari 15.4. The public guard recognises this locally built response.
#[derive(Clone)]
pub(crate) struct UiDocumentPolicy(pub HeaderValue);

fn ui_socket(server: &Server, request: &Request) -> Option<String> {
    let headers = request.headers();
    let host = crate::public::single(headers, header::HOST)?.to_ascii_lowercase();
    // Only literal authorities can go into a CSP source and a quoted HTML attribute.
    if !server.addresses.host_ok(Some(&host))
        || !host.bytes().all(|c| c.is_ascii_alphanumeric() || b".-:[]".contains(&c))
        || host.parse::<axum::http::uri::Authority>().is_err()
    {
        return None;
    }
    let extensions = request.extensions();
    let loopback = extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .is_some_and(|peer| peer.0.ip().to_canonical().is_loopback());
    let https = extensions.get::<crate::public::FromPublic>().is_some()
        || extensions.get::<crate::tls::Encrypted>().is_some_and(|connection| connection.0)
        || server.proxied_over_https(headers, loopback) == Some(true);
    if headers.contains_key(header::ORIGIN) {
        let origin = crate::public::single(headers, header::ORIGIN)?;
        let scheme = if https { "https" } else { "http" };
        if !origin.eq_ignore_ascii_case(&format!("{scheme}://{host}")) {
            return None;
        }
    }
    Some(format!("{}://{host}", if https { "wss" } else { "ws" }))
}

async fn index(State(server): State<Arc<Server>>, request: Request) -> Response {
    let page = assets::index_page(request.headers());
    let Some(socket) = ui_socket(&server, &request) else {
        return html_localized(StatusCode::OK, &page);
    };
    // Older WebKit checks child-src for the bundled PDF worker. Preserve the
    // existing frame restriction explicitly when adding the worker fallback.
    let directives = format!("connect-src 'self' {socket}; child-src 'self'; frame-src 'none';");
    let policy = CSP.replace("connect-src 'self';", &directives);
    let mut response = html_localized(StatusCode::OK, &page.replace("connect-src 'self';", &directives));
    let policy = HeaderValue::from_str(&policy).expect("validated socket source");
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, policy.clone());
    response.extensions_mut().insert(UiDocumentPolicy(policy));
    response
}

async fn asset(headers: HeaderMap, axum::extract::Path(path): axum::extract::Path<String>) -> Response {
    match assets::ui_asset(&format!("assets/{path}")) {
        Some(bytes) => {
            let mut response = (StatusCode::OK, [(header::CONTENT_TYPE, assets::content_type(&path))], bytes).into_response();
            // Vite names every asset after its content.
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
            response
        }
        None => not_found(headers).await,
    }
}

async fn bridge_js(
    public: Option<axum::Extension<crate::public::FromPublic>>,
    session: Option<axum::Extension<crate::public_signin::PublicSession>>,
) -> Response {
    let source = if public.is_some() {
        let account = session.map(|axum::Extension(session)| {
            format!("document.documentElement.dataset.publicAccount = {};\n", serde_json::json!(session.0.account))
        }).unwrap_or_default();
        format!("document.documentElement.dataset.publicSession = '1';\n{account}{}", assets::BRIDGE_JS).into()
    } else {
        std::borrow::Cow::Borrowed(assets::BRIDGE_JS)
    };
    let mut response = (StatusCode::OK, [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], source).into_response();
    if public.is_some() {
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// The phone page's checks, run in the handler as well as in `guard`: the page's own switch, off
/// by default, before anything is served or a primary is asked; then the credential on every
/// route, the internet route only when switched on, a watch device never changing anything.
fn phone_check(server: &Server, path: &str, headers: &HeaderMap, from_public: bool, changes: bool) -> Result<crate::phone::Route, Response> {
    if !crate::phone::page_on(&server.config.state_dir) {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let route = if from_public {
        crate::phone::Route::Internet
    } else {
        let overlay = server.public_host(header_str(headers, header::HOST));
        crate::phone::route_of(
            crate::phone::host_of(headers),
            overlay,
            server.through_proxy(headers) && !overlay,
        )
    };
    let signed_in = server.authenticated(path, headers) && !server.machine_credential_only(headers);
    let internet = crate::phone::internet_on(&server.config.state_dir);
    crate::phone::decide(route, signed_in, server.watch_device(headers), internet, changes).map_err(|refusal| {
        secured(json_response(StatusCode::from_u16(refusal.status()).unwrap_or(StatusCode::FORBIDDEN), json!({ "error": refusal.sentence() })))
    })?;
    Ok(route)
}

/// A committed document at the phone origin makes one same-site navigation. The second request
/// still passes the ordinary sign-in and phone checks. Its query marker prevents another retry.
fn phone_signin_retry() -> Response {
    const PAGE: &str = r"<!doctype html>
<meta charset=utf-8>
<title>Sign in to Ragon</title>
<p>Sign in to Ragon to open the phone page.</p>
<p><a href='/'>Sign in</a></p>
<script>
const retry = new URL(location.href);
retry.searchParams.set('phone_retry', '1');
location.replace(retry.href);
</script>";
    const POLICY: &str = "default-src 'none'; script-src 'sha256-sz/SqMr0yiBIIuju0rr2r64EoEPTyxUy4u7X46Fl2bA='; form-action 'none'; frame-ancestors 'none'; base-uri 'none'";
    let mut response = html(StatusCode::UNAUTHORIZED, PAGE);
    let policy = HeaderValue::from_static(POLICY);
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, policy.clone());
    response.extensions_mut().insert(UiDocumentPolicy(policy));
    secured(response)
}

async fn phone_page(State(server): State<Arc<Server>>, headers: HeaderMap, from_public: Option<axum::Extension<crate::public::FromPublic>>) -> Response {
    match phone_check(&server, "/phone", &headers, from_public.is_some(), false) {
        Ok(_) => html(StatusCode::OK, crate::phone::PHONE_HTML),
        Err(refused) => refused,
    }
}

async fn phone_js(State(server): State<Arc<Server>>, headers: HeaderMap, from_public: Option<axum::Extension<crate::public::FromPublic>>) -> Response {
    match phone_check(&server, "/phone.js", &headers, from_public.is_some(), false) {
        Ok(_) => (StatusCode::OK, [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], crate::phone::PHONE_JS).into_response(),
        Err(refused) => refused,
    }
}

async fn phone_sw_js(State(server): State<Arc<Server>>, headers: HeaderMap, from_public: Option<axum::Extension<crate::public::FromPublic>>) -> Response {
    match phone_check(&server, "/phone-sw.js", &headers, from_public.is_some(), false) {
        Ok(_) if crate::phone::notifications_on(&server.config.codex_home) => {
            (StatusCode::OK, [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], crate::phone::PHONE_SW_JS).into_response()
        }
        Ok(_) => StatusCode::NOT_FOUND.into_response(),
        Err(refused) => refused,
    }
}

async fn phone_route(State(server): State<Arc<Server>>, headers: HeaderMap, from_public: Option<axum::Extension<crate::public::FromPublic>>) -> Response {
    match phone_check(&server, "/api/phone/route", &headers, from_public.is_some(), false) {
        Ok(route) => json_response(StatusCode::OK, json!({
            "route": route.name(),
            "risk": crate::phone::risk_for(route),
            "notifications": crate::phone::notifications_on(&server.config.codex_home),
        })),
        Err(refused) => refused,
    }
}

/// The checks of `/api/phone/push`, and the browser it is for: a person's account sign-in, never on the
/// internet route, and nothing at all while `remote_sessions` is off.
fn phone_push_check(server: &Server, headers: &HeaderMap, from_public: bool, changes: bool, browser: Option<axum::Extension<BrowserDevice>>) -> Result<String, Response> {
    let route = phone_check(server, "/api/phone/push", headers, from_public, changes)?;
    if !crate::phone::notifications_on(&server.config.codex_home) {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    browser.filter(|_| route != crate::phone::Route::Internet).map(|browser| browser.0.0)
        .ok_or_else(|| json_response(StatusCode::FORBIDDEN, json!({ "error": "Notifications need your own sign-in, on the LAN or your overlay." })))
}

/// This node's key for the browser, and whether a session on `?host=` (this node without it) may be
/// opened now: what the page asks before it opens a tapped thread and the worker before it shows one.
async fn phone_push_state(State(server): State<Arc<Server>>, headers: HeaderMap, from_public: Option<axum::Extension<crate::public::FromPublic>>, browser: Option<axum::Extension<BrowserDevice>>, axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>) -> Response {
    if let Err(refused) = phone_push_check(&server, &headers, from_public.is_some(), false, browser) {
        return refused;
    }
    let host = match query.get("host") {
        None => true,
        Some(host) => crate::phone_hosts::id_ok(host) && crate::phone_hosts::is_linked(&server, host).await,
    };
    // Read after the question to the primary, which takes a moment.
    let facts = crate::phone_hosts::Facts {
        switch: crate::phone::notifications_on(&server.config.codex_home),
        page: crate::phone::page_on(&server.config.state_dir),
        signed_in: true,
        host,
    };
    match server.push.public_key(&server.config.state_dir) {
        Ok(key) => json_response(StatusCode::OK, json!({ "allowed": facts.may_open(), "key": key })),
        Err(why) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": why })),
    }
}

/// Switches the notifications of this browser on, with the subscription its push service gave it.
async fn phone_push_add(State(server): State<Arc<Server>>, headers: HeaderMap, from_public: Option<axum::Extension<crate::public::FromPublic>>, browser: Option<axum::Extension<BrowserDevice>>, body: axum::body::Body) -> Response {
    let cookie = match phone_push_check(&server, &headers, from_public.is_some(), true, browser) {
        Ok(cookie) => cookie,
        Err(refused) => return refused,
    };
    let fail = |status: StatusCode, why: &str| json_response(status, json!({ "error": why }));
    if public_airgap_on() {
        return fail(StatusCode::FORBIDDEN, "/airgapped is on: nothing is sent to a push service.");
    }
    let Ok(body) = axum::body::to_bytes(body, crate::phone_push::SUBSCRIPTION_MAX).await else {
        return fail(StatusCode::PAYLOAD_TOO_LARGE, "Too large.");
    };
    let Some(subscription) = serde_json::from_slice(&body).ok().and_then(|body| crate::phone_push::Subscription::read(&body)) else {
        return fail(StatusCode::BAD_REQUEST, "Not a subscription of a push service Ragon knows.");
    };
    if !server.push.add(&cookie, subscription) {
        return fail(StatusCode::TOO_MANY_REQUESTS, "Too many browsers are notified already.");
    }
    json_response(StatusCode::OK, json!({ "ok": true }))
}

/// Switches them off again.
async fn phone_push_remove(State(server): State<Arc<Server>>, headers: HeaderMap, from_public: Option<axum::Extension<crate::public::FromPublic>>, browser: Option<axum::Extension<BrowserDevice>>) -> Response {
    match phone_push_check(&server, &headers, from_public.is_some(), true, browser) {
        Ok(cookie) => {
            server.push.remove(&cookie);
            json_response(StatusCode::OK, json!({ "ok": true }))
        }
        Err(refused) => refused,
    }
}

/// A cloud task from the phone: the primary's create call (`/backend-api/wham/tasks`, §7.5),
/// made on loopback with the page's own fields only and the node's own credential for the account it
/// serves; the page's credential is not passed on.
async fn phone_cloud_task(State(server): State<Arc<Server>>, headers: HeaderMap, from_public: Option<axum::Extension<crate::public::FromPublic>>, body: axum::body::Body) -> Response {
    if let Err(refused) = phone_check(&server, "/api/phone/cloud-task", &headers, from_public.is_some(), true) {
        return refused;
    }
    let fail = |status: StatusCode, why: &str| json_response(status, json!({ "error": why }));
    let Some(gate) = crate::phone::gate(&server) else {
        return fail(StatusCode::SERVICE_UNAVAILABLE, "The gate for cloud tasks is not on this machine. Set its address on this machine with `ragon web phone on --primary 127.0.0.1:PORT`.");
    };
    let Ok(body) = axum::body::to_bytes(body, crate::phone::PROMPT_MAX + 1024).await else {
        return fail(StatusCode::PAYLOAD_TOO_LARGE, "Too large.");
    };
    let Ok(input) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return fail(StatusCode::BAD_REQUEST, "Not JSON.");
    };
    let payload = match crate::phone::cloud_task_body(&input) {
        Ok(payload) => payload,
        Err(why) => return fail(StatusCode::BAD_REQUEST, why),
    };
    let credential = match server.primary_credential().await {
        Ok(credential) => credential,
        Err(NoCredential::SignedOut) => return fail(StatusCode::SERVICE_UNAVAILABLE, "This node is not signed in for cloud tasks. Run `ragon login` on it."),
        Err(NoCredential::Unchecked) => return fail(StatusCode::SERVICE_UNAVAILABLE, "The node's sign-in could not be checked now. Try again in a moment."),
    };
    match crate::phone::post_to_primary(&gate, credential, &payload).await {
        Ok((status, answer)) => json_response(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), answer),
        Err(why) => fail(StatusCode::BAD_GATEWAY, &why),
    }
}

async fn pair_css() -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=300")], assets::PAIR_CSS).into_response()
}

async fn app_icon() -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "public, max-age=300")], assets::APP_ICON).into_response()
}

/// The node monitor's `status --json`, cached for ten seconds.
async fn monitor_json(State(server): State<Arc<Server>>) -> Response {
    let Some(program) = server.config.monitor.as_deref() else {
        return json_response(StatusCode::NOT_FOUND, json!({ "error": "no node monitor" }));
    };
    match server.monitor.status(program).await {
        Ok(value) => json_response(StatusCode::OK, value),
        Err(reason) => json_response(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": reason })),
    }
}

/// The bound admin's outbox after an exclusive delivery id, independent of sync.
async fn monitor_notices(State(server): State<Arc<Server>>, headers: HeaderMap, method: Method, uri: axum::http::Uri) -> Response {
    let binding = match crate::web_login::bearer(header_str(&headers, header::AUTHORIZATION)) {
        Some(token) if !same_owner_token(&server, token) => server.login.verify_live_binding(token).await,
        _ => None,
    };
    let Some(binding) = binding.filter(|binding| server.policy.monitor_notices.permits(uri.path(), binding)) else {
        return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "an admin phone bridge's binding key is needed" }));
    };
    if !matches!(method, Method::GET | Method::HEAD) {
        return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET, HEAD")]).into_response();
    }
    let Ok(Query(query)) = Query::<Vec<(String, String)>>::try_from_uri(&uri) else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "invalid query" }));
    };
    let after = match query.as_slice() {
        [] => Some(0),
        [(key, value)] if key == "after" && value.is_empty() => Some(0),
        [(key, value)] if key == "after" && value.bytes().all(|byte| byte.is_ascii_digit()) => value.parse::<i64>().ok(),
        _ => None,
    };
    let Some(after) = after else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "after must be a non-negative delivery id" }));
    };
    read_monitor_notices(&server, after, binding.user_id).await
}

#[cfg(target_os = "linux")]
async fn read_monitor_notices(server: &Server, after: i64, recipient: String) -> Response {
    let Some(path) = server.config.monitor_store.clone() else {
        return json_response(StatusCode::NOT_FOUND, json!({ "error": "no node monitor store" }));
    };
    // A stalled SQLite read must leave room for the rest of the web server.
    let permit = tokio::time::timeout(std::time::Duration::from_millis(250), server.monitor_notice_reads.clone().acquire_owned()).await;
    let Ok(Ok(permit)) = permit else {
        return json_response(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the monitor outbox is busy" }));
    };
    let read = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        ragon_node_monitor::store::Store::read_recipient_notices(&path, after, &recipient)
    });
    match read.await {
        Ok(Ok((mut batch, last_sample))) => {
            let alert_home = server
                .config
                .user_config
                .as_deref()
                .and_then(|p| p.parent()?.parent()?.parent())
                .or_else(|| server.config.codex_home.parent());
            if let Some(alert_settings) = alert_home.and_then(crate::admin::alerts::Settings::load_from_home) {
                let now = now_secs();
                let now_min = ((now / 60) % 1440) as u32;
                batch.notices.retain(|notice| {
                    notice.events.iter().any(|ev| match ev.repair {
                        Some(urgency) => {
                            let urgent = urgency == ragon_node_monitor::fleet_alerts::Urgency::Now;
                            alert_settings.allows_repair(urgent, notice.ts, now as i64)
                        }
                        None => alert_settings.allows_component(&ev.component, now_min),
                    })
                });
            }
            let heartbeat_age_secs = last_sample.map(|ts| now_secs().saturating_sub(ts));
            json_response(StatusCode::OK, json!({
                "notices": batch.notices,
                "latest": batch.latest,
                "heartbeat_age_secs": heartbeat_age_secs,
            }))
        }
        _ => json_response(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the monitor outbox is unavailable" })),
    }
}

#[cfg(not(target_os = "linux"))]
async fn read_monitor_notices(_server: &Server, _after: i64, _recipient: String) -> Response {
    json_response(StatusCode::NOT_FOUND, json!({ "error": "no node monitor store" }))
}

fn clean_display_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(' ');
    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_')) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn server_node_name(server: &Server) -> Option<String> {
    if let Some(config_path) = server.config.user_config.as_deref()
        && let Some(dir) = config_path.parent()
        && let Ok(raw) = std::fs::read_to_string(dir.join("node-advertise.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(name) = val.get("display_name").and_then(serde_json::Value::as_str).and_then(clean_display_name)
    {
        return Some(name);
    }
    if let Some(label) = server
        .config
        .lan_names
        .iter()
        .find(|n| n.bytes().any(|b| b.is_ascii_alphabetic()) && !n.ends_with(".local"))
    {
        return Some(label.clone());
    }
    if let Some(local) = server
        .config
        .lan_names
        .iter()
        .find_map(|n| n.strip_suffix(".local"))
        .filter(|s| s.bytes().any(|b| b.is_ascii_alphabetic()))
    {
        return Some(local.to_string());
    }
    Some(crate::cli::node_label())
}

/// The same, as a page.
async fn monitor_page(State(server): State<Arc<Server>>) -> Response {
    let node_name = server_node_name(&server);
    let Some(program) = server.config.monitor.as_deref() else {
        return html(
            StatusCode::NOT_FOUND,
            &crate::monitor_status::page_for(node_name.as_deref(), &Err("this node has no monitor".to_string())),
        );
    };
    let status = server.monitor.status(program).await;
    let code = if status.is_ok() { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    html(code, &crate::monitor_status::page_for(node_name.as_deref(), &status))
}

/// Whether the page offers its Code view: the node has a forge, and this device may see it.
async fn forge_status(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    let available = server.forge_password_file().is_some_and(|file| file.is_file());
    let control = crate::forge::may_sign_in(&server.config.state_dir, server.owner_session(&headers), &headers);
    json_response(StatusCode::OK, json!({ "available": available, "control": control, "path": "/forge/" }))
}

/// `/forge/`: the node's forge, signed in as its owner. An account browser that signed in on the
/// forge's own page keeps that Forgejo session instead.
async fn forge_proxy(State(server): State<Arc<Server>>, request: Request) -> Response {
    let git = crate::forge::is_git(request.uri().path());
    if !git && !crate::forge::may_sign_in(&server.config.state_dir, server.owner_session(request.headers()), request.headers()) {
        return crate::forge::watch_only();
    }
    let browser_device = request.extensions().get::<BrowserDevice>().map(|device| device.0.clone());
    server.forge.handle(
        server.forge_url().as_deref(), server.forge_password_file().as_deref(), browser_device.as_deref(), request,
    ).await
}

async fn not_found(headers: HeaderMap) -> Response {
    page_refusal(StatusCode::NOT_FOUND, &headers, "", "Not found.\n")
}

/// Routes the spec names whose services are not built yet in this release.
async fn not_built() -> Response {
    json_response(StatusCode::NOT_IMPLEMENTED, json!({ "error": "not available in this release of ragon web" }))
}

/// A picture the image search service kept (specs/DREAMFERENCE_RAGON_ASK.md §6): read-only,
/// from its store, by the only names it writes.
async fn image(State(server): State<Arc<Server>>, headers: HeaderMap, axum::extract::Path(path): axum::extract::Path<String>) -> Response {
    let mac_sidecar = cfg!(target_os = "macos").then_some(
        std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, sidecars::IMAGE_SEARCH_PORT)),
    );
    match sidecars::read_image(&server.config.images_dir, &path, mac_sidecar).await {
        Some(bytes) => {
            let mut response = (StatusCode::OK, [(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response();
            // A stored image never changes under its name.
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=604800, immutable"));
            response
        }
        None => not_found(headers).await,
    }
}

/// A document a citation names (specs/DREAMFERENCE_RAGON_LOCAL_INDEX.md §8.3), found by the
/// local file index inside its collection, never by a path from the request (documents.rs).
async fn document(State(server): State<Arc<Server>>, headers: HeaderMap, axum::extract::Path((collection, id)): axum::extract::Path<(String, String)>) -> Response {
    if !documents::valid(&collection, &id) {
        return not_found(headers).await;
    }
    let located = match documents::locate(&server.config.launch, &collection, &id).await {
        Ok(located) => located,
        Err(reason) => return page_refusal(StatusCode::NOT_FOUND, &headers, "/docs", &format!("{reason}\n")),
    };
    if located.size > documents::DOCUMENT_CAP {
        return page_refusal(StatusCode::PAYLOAD_TOO_LARGE, &headers, "/docs", "This document is too large to open here.\n");
    }
    let bytes = match tokio::fs::read(&located.path).await {
        Ok(bytes) => bytes,
        Err(_) => return not_found(headers).await,
    };
    let (content_type, inline, policy) = documents::presentation(&located.kind);
    let mut response = (StatusCode::OK, [(header::CONTENT_TYPE, content_type)], bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(policy));
    if let Ok(value) = HeaderValue::from_str(&documents::disposition(inline, &located.rel)) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// Settings › Your documents: the collections and their state (`ragon docs status --json`).
async fn docs_status(State(server): State<Arc<Server>>) -> Response {
    match documents::docs_cli(&server.config.launch, &["status", "--json"]).await {
        Ok(said) => match serde_json::from_str::<serde_json::Value>(&said) {
            Ok(value) => json_response(StatusCode::OK, value),
            Err(_) => json_response(StatusCode::BAD_GATEWAY, json!({ "error": "the local file index gave no answer" })),
        },
        Err(reason) => json_response(StatusCode::BAD_GATEWAY, json!({ "error": reason })),
    }
}

/// Settings › Your documents: add a folder (`{"folder": "/abs/path"}`), remove or rebuild a
/// collection (`{"name": "notes"}`), each through `ragon docs`.
async fn docs_change(
    State(server): State<Arc<Server>>,
    axum::extract::Path(action): axum::extract::Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Some(refused) = refuse_watch(&server, &headers) {
        return refused;
    }
    let bad = |why: &str| json_response(StatusCode::BAD_REQUEST, json!({ "error": why }));
    let Ok(request) = serde_json::from_slice::<serde_json::Value>(&body) else { return bad("send JSON") };
    let field = |key: &str| request.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let (args, value) = match action.as_str() {
        "add" => {
            let folder = field("folder");
            if !std::path::Path::new(&folder).is_absolute() || folder.len() > 4096 {
                return bad("name a folder by its full path");
            }
            ("add", folder)
        }
        "remove" | "reindex" => {
            let name = field("name");
            if !documents::valid_collection(&name) {
                return bad("not a collection");
            }
            (if action == "remove" { "remove" } else { "reindex" }, name)
        }
        _ => return not_found(headers).await,
    };
    match documents::docs_cli(&server.config.launch, &[args, &value]).await {
        Ok(said) => json_response(StatusCode::OK, json!({ "said": said })),
        Err(reason) => json_response(StatusCode::UNPROCESSABLE_ENTITY, json!({ "error": reason })),
    }
}

/// Where the voice of `supervisor` listens, started when it was not; None also when its state folder is not known.
async fn supervised_voice(server: &Server, supervisor: &crate::node_sidecars::Supervisor) -> Option<String> {
    let state_dir = supervisor.state_dir.as_deref()?;
    crate::node_sidecars::running_addr(&server.config.launch.ragon, state_dir, "voice", crate::node_sidecars::START_WAIT).await
}

/// The microphone's recording, turned into text by the speech-to-text service on this machine
/// (§7). The text goes back to the page, which puts it in the composer; nothing is sent to the model.
async fn transcribe(State(server): State<Arc<Server>>, request: Request) -> Response {
    let Some(media) = sidecars::audio_type(header_str(request.headers(), header::CONTENT_TYPE)) else {
        return json_response(StatusCode::UNSUPPORTED_MEDIA_TYPE, json!({ "error": "send the recording as audio/*" }));
    };
    let too_large = || json_response(StatusCode::PAYLOAD_TOO_LARGE, json!({ "error": format!("The limit is {} MB.", sidecars::AUDIO_CAP >> 20) }));
    let declared = header_str(request.headers(), header::CONTENT_LENGTH).and_then(|value| crate::ascii_uint::<u64>(value));
    if declared.is_some_and(|length| length > sidecars::AUDIO_CAP) {
        return too_large();
    }
    let mut audio = Vec::new();
    let mut stream = request.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return json_response(StatusCode::BAD_REQUEST, json!({ "error": "the recording did not arrive whole" }));
        };
        if (audio.len() + chunk.len()) as u64 > sidecars::AUDIO_CAP {
            return too_large();
        }
        audio.extend_from_slice(&chunk);
    }
    if audio.is_empty() {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "the recording is empty" }));
    }
    // On a supervised node voice is where the supervisor's state says, once it says running; it may
    // start on demand (a 64 GB node). The recording stays here until then.
    let speech_addr = match server.supervisor.get() {
        Some(supervisor) => match supervised_voice(&server, supervisor).await {
            Some(addr) => addr,
            None => {
                return json_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({ "error": "Speech-to-text is not running on this node: `ragon server status` says why." }),
                );
            }
        },
        None => server.config.speech_addr.clone(),
    };
    match sidecars::transcribe(&speech_addr, &audio, &media).await {
        Ok(text) => json_response(StatusCode::OK, json!({ "text": text })),
        Err(sidecars::SpeechError::Unavailable) => json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "Speech-to-text is not running on this machine: start it with `ragon-admin voice start`." }),
        ),
        Err(sidecars::SpeechError::Failed(reason)) => {
            json_response(StatusCode::BAD_GATEWAY, json!({ "error": format!("Speech-to-text failed: {reason}") }))
        }
    }
}

/// Whether the page was opened from this node's bot by a paired Telegram user (telegram_app.rs).
/// Behind the credential like every route: the answer lets nothing in on its own.
async fn telegram_check(State(server): State<Arc<Server>>, body: axum::body::Bytes) -> Response {
    let request: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    let init_data = request.get("initData").and_then(|value| value.as_str()).unwrap_or_default();
    let verdict = match crate::telegram_app::bot(&server.config.codex_home) {
        None => Err(crate::telegram_app::Refusal::NoBot),
        Some((token, users)) => crate::telegram_app::check_launch(init_data, &token, &users, now_secs()),
    };
    match verdict {
        Ok(user) => json_response(StatusCode::OK, json!({ "ok": true, "user": { "id": user } })),
        Err(refusal) => json_response(StatusCode::OK, json!({ "ok": false, "reason": refusal.reason() })),
    }
}

/// The Telegram Mini App's launch pairing (`/api/telegram/launch-pair`, and the pending requests
/// `ragon chat` approved under `/api/telegram/pending-pairs`) is retired with every other pairing:
/// the Mini App signs in with the account's username and password like any browser (web sign-in
/// rulings A and B3). Each answers 410 and records, mints and hands out nothing; the reason is in
/// `reason` so bridge.js shows it as it showed any refusal, and `ragon chat`'s poller sees no list.
async fn telegram_pairing_removed() -> Response {
    json_response(
        StatusCode::GONE,
        json!({
            "ok": false,
            "reason": PAIRING_REPLACED,
            "error": { "code": "pairing_removed", "message": PAIRING_REPLACED },
        }),
    )
}

/// The node's CA certificate, which a client pins at its first contact (AUTH §6): public, like the
/// gate's on port 8000; 404 while the server serves no TLS of the node's own.
async fn node_ca(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    match server.node_ca_dir.get().and_then(|dir| crate::node_tls::ca_pem(dir)) {
        Some(pem) => {
            let authority = server.primary.authority(pem.as_ref());
            let mut response = ([(header::CONTENT_TYPE, "application/x-pem-file")], pem).into_response();
            // What a person who confirms this node for the first time compares: in a cluster not the body's.
            if let Some(value) = authority.and_then(|hash| hash.parse().ok()) {
                response.headers_mut().insert("x-ragon-authority", value);
            }
            // For the lines Admin shows (OP21): the page's address may be a relay's or a forward's.
            if let Some(value) = server.lan_https().and_then(|origin| origin.parse().ok()) {
                response.headers_mut().insert("x-ragon-lan-web", value);
            }
            response
        }
        None => page_refusal(StatusCode::NOT_FOUND, &headers, "/ragon/v1/ca.pem", "This server has no node certificate.\n"),
    }
}

/// The name for the node's own web address: one that its certificate covers and that the server answers
/// to. First `<own>.local`, then another `.local` name, then a full name such as the overlay's; never one
/// that means the machine it is read on.
fn network_name(certified: &[String], served: &[String], own: &str) -> Option<String> {
    let own = format!("{own}.local");
    certified
        .iter()
        .filter(|name| name.contains('.') && *name != "localhost.local" && served.iter().any(|served| served.eq_ignore_ascii_case(name)))
        .min_by_key(|name| (**name != own, !name.ends_with(".local")))
        .cloned()
}

async fn healthz(State(server): State<Arc<Server>>) -> Response {
    json_response(
        StatusCode::OK,
        json!({
            "ok": true, "pid": std::process::id(), "lan": !server.config.lan_names.is_empty(),
            // The commands of a Mac ask it (`cli::nobody_signs_in`).
            "sign_in": !server.primary.alone_without_accounts(),
        }),
    )
}

/// A 403 for a `watch` device on a route that changes something (SYNC §5.1, O4).
fn refuse_watch(server: &Server, headers: &HeaderMap) -> Option<Response> {
    server.watch_device(headers).then(watch_refusal)
}

fn watch_refusal() -> Response {
    json_response(StatusCode::FORBIDDEN, json!({ "error": "This device may watch threads only." }))
}

/// The largest message a socket takes: 64 MiB, 64 KiB for an answers-only link (short text only),
/// and never more than an internet session's own limit.
fn socket_message_max(answers: bool, public: Option<usize>) -> usize {
    let own = if answers { 64 << 10 } else { 64 << 20 };
    public.map_or(own, |public| own.min(public))
}

/// The websocket of a phone bridge that asks for less: whatever its credential opens on `/ws`, this
/// socket is held to the answers-only profile (GR-9), for a question of someone in a messenger group
/// who is not a named member. The Signal bridge needs it: it runs as its own system account and
/// cannot make the sign-in code of `profile=answers`. A path of its own, so that an older `ragon web`
/// answers 404 and never opens a wider socket. For phone bridges only, never from the internet.
async fn answers_websocket(
    state: State<Arc<Server>>,
    from_public: Option<axum::Extension<crate::public::FromPublic>>,
    credential: Option<axum::Extension<SocketCredential>>,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    interface: Option<axum::Extension<crate::admin::Interface>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if from_public.is_some() {
        return StatusCode::NOT_FOUND.into_response();
    }
    websocket(state, None, None, None, Some(axum::Extension(AnswersOnly)), credential, peer, interface, headers, upgrade).await
}

/// What `guard` admitted a socket's request with. The upgrade takes the tab's limits from this and
/// never works them out again from the headers: what they say may have changed since.
#[derive(Clone, PartialEq, Eq)]
pub struct SocketCredential {
    by: Admitted,
    /// The paired device that came with it, or that it is.
    pub(crate) device: Option<PairedDevice>,
}

/// See [`SocketCredential`].
#[derive(Clone, PartialEq, Eq)]
enum Admitted {
    /// An answers-only session, by the hash of its cookie.
    Answers { session: String },
    /// Another session of this node, by the hash of its token.
    Session { session: String, bridge: bool },
    /// An account sign-in cookie, by its hash.
    Browser { cookie: String },
    /// A phone bridge's device cookie.
    Device,
    /// A Bearer of the served account; `binding`: a phone bridge's key, not a person's.
    Bearer { token: String, binding: bool },
}

/// A paired device's cookie, as it was when `guard` read it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PairedDevice {
    pub(crate) token: String,
    bridge: bool,
    watch: bool,
}

impl SocketCredential {
    /// Whether it is a program's, held to the phone-bridge limits.
    fn is_bridge(&self) -> bool {
        match &self.by {
            Admitted::Session { bridge, .. } => *bridge,
            // A signed-in browser is a person's, whatever device cookie it still has.
            Admitted::Browser { .. } => false,
            Admitted::Bearer { binding: true, .. } => true,
            Admitted::Answers { .. } | Admitted::Device | Admitted::Bearer { .. } => self.device.as_ref().is_some_and(|device| device.bridge),
        }
    }
}

/// Marks an upgrade that [`answers_websocket`] narrows.
#[derive(Clone, Copy)]
struct AnswersOnly;

async fn websocket(
    State(server): State<Arc<Server>>,
    browser: Option<axum::Extension<BrowserDevice>>,
    from_public: Option<axum::Extension<crate::public::FromPublic>>,
    public: Option<axum::Extension<crate::public::PublicSocketSlot>>,
    narrowed: Option<axum::Extension<AnswersOnly>>,
    credential: Option<axum::Extension<SocketCredential>>,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    interface: Option<axum::Extension<crate::admin::Interface>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    // An internet session's socket is held to the session and to the public limits (PW-30, PW-31,
    // §8: 1 MiB messages, five sockets per account); from the public listener without that hold,
    // no socket (fail closed).
    let public = match from_public {
        Some(_) => match public.and_then(|slot| slot.take()) {
            Some(hold) => Some(hold),
            None => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
        None => None,
    };
    // Only what `guard` admitted opens a socket, and only while it is still good.
    let Some(axum::Extension(credential)) = credential else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let live = match &credential.by {
        Admitted::Bearer { token, binding } => {
            server.verify_served(token).await.is_some_and(|identity| identity.is_binding() == *binding)
                && server.paired_device(&headers) == credential.device
        }
        _ => server.socket_credential(&headers).as_ref() == Some(&credential),
    };
    if !live {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let answers = narrowed.is_some() || matches!(credential.by, Admitted::Answers { .. });
    if !answers && auth::cookies(header_str(&headers, header::COOKIE), auth::SESSION_COOKIE)
        .any(|token| token.starts_with("answers-"))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let bridge = credential.is_bridge() || answers;
    if narrowed.is_some() && !credential.is_bridge() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let watch = credential.device.as_ref().is_some_and(|device| device.watch);
    let limit = socket_message_max(answers, public.as_ref().map(|hold| hold.message_max));
    let upgrade = upgrade.max_message_size(limit);
    let upgrade = if public.is_some() || answers { upgrade.max_frame_size(limit) } else { upgrade };
    // A page can put its CSRF value (checked at the public door) only in a subprotocol, and a browser
    // drops a socket whose answer selects none of those it offered.
    let upgrade = match public.as_ref().and_then(|_| crate::public_signin::csrf_subprotocol(&headers)) {
        Some(offered) => upgrade.protocols([offered]),
        None => upgrade,
    };
    let overlay = server.public_host(header_str(&headers, header::HOST));
    let route = crate::phone::route_of(crate::phone::host_of(&headers), overlay, server.through_proxy(&headers) && !overlay);
    let local_route = route != crate::phone::Route::Internet;
    let here = public.is_none() && server.local_to_node(peer.map(|info| info.0.0.ip()), interface.map(|local| local.0), &headers);
    let audit = crate::public_log::socket_audit();
    upgrade.on_upgrade(move |socket| crate::public_log::serve_socket(audit,
        crate::relay::run_tab_held(socket, server, Some(credential), browser.map(|d| d.0.0), bridge, answers, watch, public, local_route, here)))
}

/// The air-gap level, for clients that cannot read the user's configuration: the Signal bridge runs
/// as its own system account with no access to the home folder, and must send nothing at `on`
/// (specs/DREAMFERENCE_RAGON_SIGNAL.md §11). Without `?thread=` it is the user-level setting,
/// with no session consulted. With `?thread=<id>` it is that one thread's level, the strictest of
/// its own, its folder's `dreamference.toml` and the user's, and the answer names the thread, so a
/// phone bridge can tell it from the user-level answer an older `ragon web` gives and refuse a
/// thread at `on`. A malformed id gets 400, never the user-level answer.
async fn airgapped(State(server): State<Arc<Server>>, Query(query): Query<HashMap<String, String>>) -> Response {
    let Some(thread) = query.get("thread") else {
        let resolved = user_airgap_level();
        return json_response(StatusCode::OK, json!({ "level": resolved.level.name(), "source": resolved.source.label() }));
    };
    if !ask::valid_thread_id(thread) {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "not a thread id" }));
    }
    let settings = crate::chat_settings::ChatSettings::load_for(Some(&server.config.codex_home), server.config.user_config.as_deref());
    let desk = crate::desk_phone::checked_thread(&server.config.codex_home, thread, settings.desk_folder.as_deref().filter(|_| settings.desk_work), server.config.user_config.as_deref());
    if desk.is_err() {
        return json_response(StatusCode::OK, json!({"level":"on", "thread":thread}));
    }
    let folder = ask::folder_of(&server.ask_root(), thread).or_else(|| crate::chat_repos::repo_thread_cwd(&server.config.codex_home, thread).map(PathBuf::from));
    let on = thread_airgapped_on(Some(thread), folder.as_deref()) || user_airgap_level().level == ragon_airgapped::Level::On;
    json_response(StatusCode::OK, json!({ "level": if on { "on" } else { "off" }, "thread": thread }))
}

/// This node's role. A secondary answers before the guard (`primary_only::before_routes`).
async fn node_role(State(server): State<Arc<Server>>) -> Response {
    server.primary.told_role().await
}

/// How the phone bridges behave, from the `[chat]` table of the user's configuration
/// (chat_settings.rs), for the Signal bridge, which cannot read the home folder.
/// Where a bound phone bridge keeps its conversation (the thread in use, the recent ones, the
/// messages it has seen): in the account's own home, never in the bridge's folder (AUTH §14.1).
pub const BRIDGE_CONVERSATION: &str = "/api/bridge/conversation";

/// The largest conversation a bridge may store.
const BRIDGE_CONVERSATION_MAX: usize = 256 << 10;

/// The file of the bridge whose binding key the request carries: `chat/bridges/<key name>.json`
/// in the served home. Only a binding key names one: a person's credential opens none.
async fn bridge_conversation_file(server: &Server, headers: &HeaderMap) -> Option<PathBuf> {
    let token = crate::web_login::bearer(header_str(headers, header::AUTHORIZATION))?;
    let identity = server.verify_served(token).await.filter(crate::web_login::Identity::is_binding)?;
    let key = identity.key_name?;
    let safe = !key.is_empty() && key.len() <= 64 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    safe.then(|| server.config.codex_home.join("chat").join("bridges").join(format!("{key}.json")))
}

/// `{"conversation": …}`: what the bridge stored last, null when it stored nothing yet.
async fn bridge_conversation_get(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    let Some(file) = bridge_conversation_file(&server, &headers).await else {
        return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "a phone bridge's binding key is needed" }));
    };
    let stored = match std::fs::read_to_string(&file) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(value) => value,
            Err(_) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "the stored conversation is unreadable" })),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => serde_json::Value::Null,
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err.to_string() })),
    };
    json_response(StatusCode::OK, json!({ "conversation": stored }))
}

/// Stores the bridge's conversation (a JSON object), replacing it whole.
async fn bridge_conversation_put(State(server): State<Arc<Server>>, headers: HeaderMap, raw: axum::body::Bytes) -> Response {
    let Some(file) = bridge_conversation_file(&server, &headers).await else {
        return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "a phone bridge's binding key is needed" }));
    };
    let value = match serde_json::from_slice::<serde_json::Value>(&raw) {
        Ok(value) if value.is_object() && raw.len() <= BRIDGE_CONVERSATION_MAX => value,
        _ => return json_response(StatusCode::BAD_REQUEST, json!({ "error": "a conversation is one JSON object" })),
    };
    match auth::write_private(&file, &format!("{value}\n")) {
        Ok(()) => json_response(StatusCode::OK, json!({ "ok": true })),
        Err(err) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err.to_string() })),
    }
}

async fn chat_settings(State(server): State<Arc<Server>>) -> Response {
    json_response(StatusCode::OK, crate::chat_settings::ChatSettings::load_for(Some(&server.config.codex_home), server.config.user_config.as_deref()).to_json())
}

/// The files an Ask thread's agent changed since a time (`?thread=<id>&since=<ms>`), for a phone
/// bridge to offer back (ask_files.rs).
async fn ask_files(State(server): State<Arc<Server>>, Query(query): Query<HashMap<String, String>>) -> Response {
    let thread = query.get("thread").map(String::as_str).unwrap_or_default();
    let since = query.get("since").and_then(|s| crate::ascii_uint::<u64>(s)).unwrap_or(0);
    if let Some(folder) = desk_thread_folder(&server, thread) {
        // A desk thread's files leave the machine only with the air gap off for it as well.
        if crate::desk_phone::sealed(Some(thread), &folder) {
            return json_response(StatusCode::FORBIDDEN, json!({ "error": "The air gap is on, so no file is sent off this machine." }));
        }
        return json_response(StatusCode::OK, json!({ "files": crate::desk_phone::changed_since(&folder, since) }));
    }
    let Some(folder) = ask::folder_of(&server.ask_root(), thread) else {
        return json_response(StatusCode::NOT_FOUND, json!({ "error": "not an Ask thread" }));
    };
    json_response(StatusCode::OK, json!({ "files": crate::ask_files::changed_since(&folder, since) }))
}

/// The folder of a desk thread from a phone, while it is still the folder the user chose (desk_phone.rs).
fn desk_thread_folder(server: &Server, thread: &str) -> Option<PathBuf> {
    let settings = crate::chat_settings::ChatSettings::load_for(Some(&server.config.codex_home), server.config.user_config.as_deref());
    crate::desk_phone::folder_of(&server.config.codex_home, thread, settings.desk_folder.as_deref().filter(|_| settings.desk_work), server.config.user_config.as_deref())
}

/// One file of an Ask thread's folder (`?thread=<id>&name=<relative name>`), never at a user-level
/// `/airgapped on`: sent back, it would leave the machine (ask_files.rs).
pub(crate) async fn ask_file(State(server): State<Arc<Server>>, Query(query): Query<HashMap<String, String>>) -> Response {
    if user_airgap_level().level == ragon_airgapped::Level::On {
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "The air gap is on, so no file is sent off this machine." }));
    }
    let thread = query.get("thread").map(String::as_str).unwrap_or_default();
    let name = query.get("name").map(String::as_str).unwrap_or_default();
    if let Some(folder) = desk_thread_folder(&server, thread) {
        if crate::desk_phone::sealed(Some(thread), &folder) {
            return json_response(StatusCode::FORBIDDEN, json!({ "error": "The air gap is on, so no file is sent off this machine." }));
        }
        // DW2's send check, run on the blocking pool: it opens and reads the file once.
        let name = name.to_string();
        return match tokio::task::spawn_blocking(move || crate::desk_phone::file_of(&folder, &name)).await {
            Ok(Ok(bytes)) => ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response(),
            Ok(Err(error)) => json_response(StatusCode::NOT_FOUND, json!({ "error": error })),
            Err(_) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "the file could not be read" })),
        };
    }
    let Some(folder) = ask::folder_of(&server.ask_root(), thread) else {
        return json_response(StatusCode::NOT_FOUND, json!({ "error": "not an Ask thread" }));
    };
    let Some(path) = crate::ask_files::file_in(&folder, name) else {
        return json_response(StatusCode::NOT_FOUND, json!({ "error": "no such file in the thread's folder" }));
    };
    match tokio::fs::metadata(&path).await {
        Ok(metadata) if metadata.len() > crate::ask_files::MAX_FILE_BYTES => {
            return json_response(StatusCode::PAYLOAD_TOO_LARGE, json!({ "error": "the file is too large to send" }));
        }
        Err(err) => return json_response(StatusCode::NOT_FOUND, json!({ "error": err.to_string() })),
        _ => {}
    }
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response(),
        Err(err) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err.to_string() })),
    }
}

/// Saves an Ask file in the owner's browser with its original name.
async fn ask_download(State(server): State<Arc<Server>>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    if !server.owner_session(&headers) || server.machine_credential_only(&headers) || server.answers_session(&headers) {
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "Only the owner can download an Ask file." }));
    }
    if user_airgap_level().level == ragon_airgapped::Level::On {
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "The air gap is on, so no file is sent off this machine." }));
    }
    let thread = query.get("thread").cloned().unwrap_or_default();
    let name = query.get("name").cloned().unwrap_or_default();
    let disposition = documents::disposition(false, &name);
    let root = server.ask_root();
    match tokio::task::spawn_blocking(move || crate::ask_files::download(&root, &thread, &name)).await {
        Ok(Ok(bytes)) => ([(header::CONTENT_TYPE, "application/octet-stream"), (header::CONTENT_DISPOSITION, disposition.as_str())], bytes).into_response(),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::FileTooLarge => {
            json_response(StatusCode::PAYLOAD_TOO_LARGE, json!({ "error": "The file is too large to download." }))
        }
        Ok(Err(_)) => json_response(StatusCode::NOT_FOUND, json!({ "error": "No such file in the question's folder." })),
        Err(_) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "The file could not be read." })),
    }
}

pub(crate) fn night_dir(server: &Server) -> PathBuf {
    server.config.codex_home.join("night")
}

fn night_candidates(server: &Server) -> Vec<PathBuf> {
    let user_config = server.config.user_config.as_deref();
    let settings = crate::chat_settings::ChatSettings::load_from(user_config);
    // `~` in `night_repos` is the home the file is under (`<home>/.config/dreamference/config.toml`).
    let home = user_config.and_then(|file| Some(file.parent()?.parent()?.parent()?.to_path_buf()));
    crate::night_phone::repos(&night_dir(server), &settings.night_repos, home.as_deref())
}

/// Where a phone's `/night add` may queue (night_phone.rs).
async fn night_repos(State(server): State<Arc<Server>>) -> Response {
    let repos: Vec<serde_json::Value> = night_candidates(&server)
        .iter()
        .map(|repo| json!({ "path": repo.to_string_lossy(), "name": crate::night_phone::name_of(repo) }))
        .collect();
    json_response(StatusCode::OK, json!({ "repos": repos }))
}

/// Queues a phone's task (`{repo, task}`), in one of the repositories `/api/night/repos` names,
/// with `ragon night add` there; the bridge asked the owner first.
async fn night_add(State(server): State<Arc<Server>>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Some(refused) = refuse_watch(&server, &headers) {
        return refused;
    }
    let Ok(request) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "send {repo, task}" }));
    };
    let (Some(repo), Some(task)) = (request.get("repo").and_then(|v| v.as_str()), request.get("task").and_then(|v| v.as_str())) else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "send {repo, task}" }));
    };
    if task.trim().is_empty() {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "the task is empty" }));
    }
    let repo = PathBuf::from(repo);
    if !night_candidates(&server).contains(&repo) {
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "not a repository Night Shift may queue in from the phone" }));
    }
    let (queued, lines) = crate::night_phone::add(&server.config.launch, &repo, task).await;
    json_response(StatusCode::OK, json!({ "queued": queued, "lines": lines }))
}

/// `/api/automations/*` (automations.rs): behind the same credentials as `/api/night/*`; carries
/// verified caller authority (`Origin`, binding-key, and watch-device restrictions) into the
/// primary `PairedOwners` provider or local scheduler API.
async fn automations_route(
    State(server): State<Arc<Server>>,
    browser: Option<axum::Extension<BrowserDevice>>,
    app: Option<axum::Extension<AppSession>>,
    admitted: Option<axum::Extension<AdmittedCaller>>,
    headers: HeaderMap,
    method: Method,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> Response {
    let changes = !matches!(method, Method::GET | Method::HEAD);
    // A primary node's hop (auth::DeviceKind::Node): the guard let it in on this route only.
    let node_hop = auth::node_device_for_cookie(&server.config.state_dir, header_str(&headers, header::COOKIE));
    let node_watch = !server.owner_session(&headers) && node_hop.as_ref().is_some_and(|device| device.scope == auth::Scope::Watch);
    let admitted_watch = admitted.is_none_or(|axum::Extension(admitted)| admitted.watch);
    if changes && (admitted_watch || server.watch_device(&headers) || node_watch) {
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "watch devices cannot modify automations" }));
    }
    if changes && !server.addresses.origin_ok(header_str(&headers, header::ORIGIN)) {
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "requests from other sites are refused" }));
    }
    let served_account = server.served_account();
    let caller = if server.owner_session(&headers) {
        crate::automations::Caller::owner_session(served_account)
    } else if let Some(device) = auth::device_for_cookie(&server.config.state_dir, header_str(&headers, header::COOKIE)) {
        match device.scope {
            auth::Scope::Watch => crate::automations::Caller::watch_device(device.id, served_account),
            auth::Scope::Control => crate::automations::Caller::control_device(device.id, served_account),
        }
    } else if let Some(device) = node_hop {
        match device.scope {
            auth::Scope::Watch => crate::automations::Caller::watch_device(device.id, served_account),
            auth::Scope::Control => crate::automations::Caller::control_device(device.id, served_account),
        }
    } else if app.is_some() {
        crate::automations::Caller::control_device("desktop-app".to_string(), served_account)
    } else if let Some(device) = browser {
        crate::automations::Caller::control_device(auth::sha256_hex(&device.0.0), served_account)
    } else if bridge_automations_route(&method, uri.path())
        && let Some(token) = crate::web_login::bearer(header_str(&headers, header::AUTHORIZATION))
        && !same_owner_token(&server, token)
        && let Some(identity) = server.verify_served(token).await
        && identity.is_binding()
    {
        crate::automations::Caller::bridge_binding(identity.user_id)
    } else {
        return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "authentication required" }));
    };

    let mut query: HashMap<String, String> = uri
        .query()
        .map(form_urlencoded_pairs)
        .unwrap_or_default();
    // `desktop=1` asks for the whole report of a run. A phone bridge gets the summary its automation
    // allows, whatever its request says (AU-2).
    if caller.is_bridge() || AdmittedCaller::is_bridge(admitted) {
        query.remove("desktop");
    }
    let method_str = method.as_str().to_owned();
    let path_str = uri.path().to_owned();
    let machine = server.automations.machine().map(str::to_owned);
    let server_for_task = server.clone();
    let (status, value) = match tokio::task::spawn_blocking(move || {
        server_for_task
            .automations
            .answer_for_caller(&caller, &method_str, &path_str, &query, &body)
    })
    .await
    {
        Ok(answer) => answer,
        Err(_) => (500, json!({ "error": "automations request failed" })),
    };
    let mut response = json_response(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        value,
    );
    if let Some(machine) = machine
        && let Ok(val) = HeaderValue::from_str(&machine)
    {
        response
            .headers_mut()
            .insert(crate::automations::NODE_ID_HEADER, val);
    }
    response
}

/// `a=b&c=d` into a map, percent-decoded (the keys the automations API reads are plain).
fn form_urlencoded_pairs(raw: &str) -> HashMap<String, String> {
    let decode = |part: &str| {
        let bytes = part.replace('+', " ").into_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%'
                && let Some(code) = bytes.get(index + 1..index + 3).and_then(|hex| std::str::from_utf8(hex).ok()).filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit())).and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                out.push(code);
                index += 3;
            } else {
                out.push(bytes[index]);
                index += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(key), decode(value))
        })
        .collect()
}

/// The queue, for `/night status` on a phone.
async fn night_status(State(server): State<Arc<Server>>) -> Response {
    json_response(StatusCode::OK, json!({ "tasks": crate::night_phone::status(&night_dir(&server), std::time::SystemTime::now()) }))
}

/// The morning reports after `?after=<name>`, and the newest name, for the bridges' push.
async fn night_reports(State(server): State<Arc<Server>>, Query(query): Query<HashMap<String, String>>) -> Response {
    let after = query.get("after").map(String::as_str).unwrap_or_default();
    let (reports, latest) = crate::night_phone::reports_after(&night_dir(&server), after);
    json_response(StatusCode::OK, json!({ "reports": reports, "latest": latest }))
}

/// The air-gap level without a session: `DREAMFERENCE_RAGON_AIRGAPPED`, then the strictest of
/// the file `DREAMFERENCE_CONFIG_PATH` names and the user-level file.
pub fn user_airgap_level() -> ragon_airgapped::Resolved {
    let environment = std::env::var(ragon_airgapped::ENV_VAR).ok();
    let files = user_airgap_files();
    let configs: Vec<(PathBuf, String)> = files.into_iter().filter_map(|path| std::fs::read_to_string(&path).ok().map(|text| (path, text))).collect();
    ragon_airgapped::resolve_from(None, environment.as_deref(), &configs)
}

fn user_airgap_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(path) = std::env::var_os("DREAMFERENCE_CONFIG_PATH").filter(|path| !path.is_empty()) {
        files.push(PathBuf::from(path));
    }
    for user in ragon_airgapped::user_config_file().iter().flat_map(|user| ragon_airgapped::with_old_home(user)) {
        if !files.contains(&user) {
            files.push(user);
        }
    }
    files
}

/// The gate of the public page (PW-55): whether `/airgapped` is on, where a configuration file that
/// exists and cannot be read counts as `on` (AIRGAPPED §6.5), unlike `user_airgap_level`, which skips it.
/// A missing file is not an error. Asked at start and again on every poll of a running listener.
pub fn public_airgap_on() -> bool {
    airgap_on_strict(std::env::var(ragon_airgapped::ENV_VAR).ok().as_deref(), &user_airgap_files())
}

/// `public_airgap_on` for a given environment value and file list.
pub fn airgap_on_strict(environment: Option<&str>, files: &[PathBuf]) -> bool {
    let configs: Vec<(PathBuf, ragon_airgapped::FileRead)> = files
        .iter()
        .filter_map(|path| match std::fs::read_to_string(path) {
            Ok(text) => Some((path.clone(), Ok(text))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => Some((path.clone(), Err(format!("{}: {error}", path.display())))),
        })
        .collect();
    ragon_airgapped::resolve_read(None, environment, &configs).level == ragon_airgapped::Level::On
}

/// Whether `/airgapped` is `on` for a thread (the configured level for none), as the launcher
/// resolves it (`ragon_airgapped::resolve`, what `ragon airgapped --thread` prints): read in this
/// process's folder and, when the thread's own folder `cwd` is known, in that one too, the stricter
/// winning, so a repository whose `dreamference.toml` asks for `on` is not missed.
pub fn thread_airgapped_on(thread: Option<&str>, cwd: Option<&std::path::Path>) -> bool {
    let ids = [thread.unwrap_or_default()];
    ragon_airgapped::resolve(&ids).level == ragon_airgapped::Level::On
        || cwd.is_some_and(|cwd| {
            ragon_airgapped::resolve_in(&ids, std::env::var(ragon_airgapped::ENV_VAR).ok(), cwd).level == ragon_airgapped::Level::On
        })
}

/// The desktop app's sign-in: its own code, redeemed with [`auth::APP_HEADER`] by the app's main
/// process on this machine, for a session that opens [`app_call`]'s routes and no page. A request
/// a browser made (it names its origin or its fetch site) is refused, and the code is spent. The
/// app keeps the answer open for as long as it runs: closing it ends the session.
async fn app_login(server: &Arc<Server>, peer: Option<std::net::IpAddr>, headers: &HeaderMap, code: &str) -> Response {
    let valid = auth::take_app_code(&server.config.state_dir, code);
    let browser = [header::ORIGIN.as_str(), "sec-fetch-site", "sec-fetch-mode"].iter().any(|name| headers.contains_key(*name));
    if !valid || browser || !server.from_this_machine(peer, headers) {
        return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "invalid_code", "error_description": "This code does not sign the app in." }));
    }
    let token = auth::random_hex(32);
    let Some(body) = crate::app_session::open(server, auth::sha256_hex(&token)).await else {
        // Where no scheduler runs, the app keeps its automations itself, signed in or not.
        if !server.automations.installed() {
            return json_response(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "no scheduler" }));
        }
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "wrong_account", "error_description": APP_OTHER_ACCOUNT }));
    };
    let mut response = Response::new(body);
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(value) = HeaderValue::from_str(&format!("{}={token}; HttpOnly; SameSite=Strict; Path=/api/", auth::APP_COOKIE)) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// A phone bridge's sign-in (`/login?code=…&bridge=1`): trades the one-time code for its session cookie.
async fn login(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let code = query.get("code").map(String::as_str).unwrap_or_default();
    if headers.contains_key(auth::APP_HEADER) {
        let peer = extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|info| info.0.ip());
        return app_login(&server, peer, &headers, code).await;
    }
    let valid = auth::take_login_code(&server.config.state_dir, code);
    // Without the app's header a one-time code signs in a phone bridge (`ragon chat`,
    // ask_client.rs) and nothing else, and a code issued for the app signs in nobody: a
    // person's browser signs in with the account's username and password (`/`), never with a
    // link from the terminal. An old `ragon web open` link lands on the sign-in page, and its
    // code is spent either way.
    if query.get("bridge").map(String::as_str) != Some("1") {
        return (StatusCode::SEE_OTHER, [(header::LOCATION, "/")]).into_response();
    }
    if !valid {
        return html_localized(StatusCode::UNAUTHORIZED, &access_i18n::localize(assets::LOGIN_FAILED_HTML, &headers));
    }
    let answers = query.get("profile").map(String::as_str) == Some("answers");
    let token = server.new_session_as(true, answers);
    redirect_with_cookie(format!("{}={token}; HttpOnly; SameSite=Strict; Path=/", auth::SESSION_COOKIE))
}

fn same_owner_token(server: &Server, token: &str) -> bool {
    auth::same_secret(token, &server.owner_token)
}

/// The sign-in page: one page for the sign-in, the device code and Forgejo's authorization step
/// (the page reads its own path and query, `signin.js`).
async fn signin_page(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let path = uri.path();
    let app_session = server.authenticated(path, &headers) || server.served_account().is_some();
    let (title, heading) = match path {
        "/device" => ("Approve a device", "Approve a device"),
        "/oauth/authorize" => ("Allow an application", "Allow an application"),
        _ => ("Sign in", "Sign in"),
    };
    let verified = if path == "/oauth/authorize" { verified_authorize_client(&server, &query).await } else { None };
    let verified_ref = verified.as_ref().map(|(app, host)| (app.as_str(), host.as_str()));
    let peer = peer.map(|axum::Extension(axum::extract::ConnectInfo(addr))| addr.ip());
    let local = server.from_this_machine(peer, &headers);
    password_page(StatusCode::OK, assets::login_page(title, heading, app_session, verified_ref, &headers), local)
}

pub(crate) const REMOTE_EMPTY_PASSWORD: &str = "An empty password works only on the node itself. Choose a new one there, or ask an administrator for a one-time password.";

fn password_page(status: StatusCode, page: String, local: bool) -> Response {
    let page = if local { page } else { page.replacen("<html ", "<html data-remote-password=\"1\" ", 1) };
    let mut response = html_localized(status, &page);
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn signin_js() -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], assets::LOGIN_JS).into_response()
}

/// Codex prints `{issuer}/codex/device`; the code is entered on `/device` (AUTH §5.5).
async fn codex_device() -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, "/device")]).into_response()
}

pub(crate) fn field<'a>(body: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    body.get(name).and_then(serde_json::Value::as_str)
}

/// The password grant, or account creation, for the page. The password is passed as typed.
async fn auth_login(State(server): State<Arc<Server>>, headers: HeaderMap, extensions: axum::http::Extensions, raw: axum::body::Bytes) -> Response {
    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null);
    let (Some(username), Some(password)) = (field(&body, "username"), field(&body, "password")) else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "invalid_request", "error_description": "username and password are required." }));
    };
    let create = body.get("create").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let mut fields = vec![("grant_type", "password"), ("username", username), ("password", password), ("client_id", crate::web_login::CLIENT_ID)];
    if create {
        fields.push(("create", "true"));
    }
    if let Some(new_password) = field(&body, "new_password") {
        fields.push(("new_password", new_password));
    }
    let peer = extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|info| info.0.ip());
    limited(server.login.token_from(&server.sign_in_peer(peer, &headers), &fields).await)
}

/// `forwarded`, keeping the `Retry-After` of a limited answer.
pub(crate) fn limited(answer: Result<(u16, serde_json::Value, Option<String>), String>) -> Response {
    match answer {
        Ok((status, body, wait)) => {
            let mut response = forwarded(Ok((status, body)));
            if let Some(value) = wait.and_then(|wait| HeaderValue::from_str(&wait).ok()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
        }
        Err(reason) => forwarded(Err(reason)),
    }
}

async fn auth_refresh(State(server): State<Arc<Server>>, headers: HeaderMap, raw: axum::body::Bytes) -> Response {
    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null);
    let Some(refresh) = field(&body, "refresh_token") else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "invalid_request", "error_description": "refresh_token is required." }));
    };
    let renewal = server.login.browser_presents(refresh, auth::cookie(header_str(&headers, header::COOKIE), HANDOFF_COOKIE));
    let sent = renewal.as_ref().map_or(refresh, |renewal| renewal.token()).to_string();
    let fields = [("grant_type", "refresh_token"), ("refresh_token", sent.as_str()), ("client_id", crate::web_login::CLIENT_ID)];
    match server.login.token(&fields).await {
        Ok((status, body)) => forwarded(Ok(server.login.browser_answered(renewal, status, body).await)),
        Err(reason) => forwarded(Err(reason)),
    }
}

fn forwarded(answer: Result<(u16, serde_json::Value), String>) -> Response {
    match answer {
        Ok((status, body)) => json_response(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), body),
        Err(reason) => json_response(StatusCode::BAD_GATEWAY, crate::web_login::unavailable(&reason)),
    }
}

/// The page hands its session over (after sign-in and after each refresh): the app-server works
/// under it from now on. The access token must be one the accounts service accepts.
async fn auth_session(State(server): State<Arc<Server>>, headers: HeaderMap, extensions: axum::http::Extensions, raw: axum::body::Bytes) -> Response {
    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null);
    let Some(token) = crate::web_login::bearer(header_str(&headers, header::AUTHORIZATION)) else {
        return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "invalid_token" }));
    };
    let mark = server.login.mark();
    let identity = match server.handing_over(&headers, token).await {
        Ok(identity) => identity,
        Err(HandOverRefusal::WrongAccount) => return json_response(StatusCode::FORBIDDEN, json!({ "error": "wrong_account", "error_description": WRONG_ACCOUNT.trim_end() })),
        Err(HandOverRefusal::InvalidToken) => return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "invalid_token" })),
        Err(HandOverRefusal::Unavailable(reason)) => return forwarded(Err(reason)),
    };
    let refresh = field(&body, "refresh_token").unwrap_or_default();
    let Some((told, cookie)) = server.attach_login(mark, &headers, &extensions, token, refresh, identity.clone()) else {
        return json_response(StatusCode::CONFLICT, json!({ "error": "session_changed", "error_description": SESSION_CHANGED }));
    };
    let mut response = json_response(StatusCode::OK, json!({ "username": identity.username, "role": identity.role, "app_servers": told }));
    if let Some(cookie) = cookie {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    response
}

/// Ends the account sign-ins of this browser that `chosen` picks at the accounts service, each by its own
/// cookie, even after its access token expired. Returns those that are over, whose cookies the answer
/// deletes, and whether that is all of them.
async fn end_browsers(server: &Server, headers: &HeaderMap, chosen: impl Fn(u64) -> bool) -> (Vec<u64>, bool) {
    let (mut over, mut all) = (Vec::new(), true);
    for (session, cookie) in browser_cookies(headers).into_iter().filter(|(session, _)| chosen(*session)) {
        let ended = !browser_cookie_shaped(cookie)
            || matches!(server.login.as_user("DELETE", "/oauth/browser/session", cookie, None).await, Ok((200 | 401, _)));
        if ended { over.push(session) } else { all = false }
    }
    (over, all)
}

/// A sign-out: ends the browser sign-in the Bearer names with the older ones of this browser (all of them
/// without a Bearer), and the session the node holds for it. Both are done before the answer, whichever
/// of them the request brings. Ok(false): nothing was ended. Err: something is left, and what a next try
/// could no longer end, because the sign-in that names it is over, is ended all the same. The answer deletes the cookies of `.1`, each
/// by its own name, so it takes no other sign-in's, whenever it arrives.
pub(crate) async fn sign_out(server: &Server, headers: &HeaderMap) -> (Result<bool, String>, Vec<u64>) {
    let of = bearer_session(headers);
    // First whose token it is: afterwards the service no longer knows it.
    let known = match server.known_bearer(headers).await {
        Ok(known) => known,
        Err(reason) => return (Err(reason), Vec::new()),
    };
    let (over, all) = end_browsers(server, headers, |session| of.is_none_or(|of| session <= of)).await;
    let own = of.map_or(!over.is_empty(), |of| over.contains(&of));
    let had = auth::cookie(header_str(headers, header::COOKIE), HANDOFF_COOKIE);
    match crate::web_login::bearer(header_str(headers, header::AUTHORIZATION)) {
        Some(token) if known && (all || own) => server.login.sign_out(token, had),
        // The token ran out, and a cookie's number is only what the client says: the hand-over's own
        // cookie tells what this browser brought.
        _ if own => server.login.leave(of, had),
        _ => {}
    }
    (if all { Ok(known || own) } else { Err("The accounts service could not be reached.".into()) }, over)
}

/// The sign-in pages name here the sign-ins to end that another one of this browser overtook before they
/// were stored: their numbers, separated by commas. Nobody ever used them.
pub(crate) const OVERTAKEN_HEADER: &str = "admin-overtaken-sessions";

/// Ends exactly the sign-ins the request names as overtaken. None: it names none, so it is a sign-out.
pub(crate) async fn end_overtaken(server: &Server, headers: &HeaderMap) -> Option<Response> {
    let named = headers.get(OVERTAKEN_HEADER)?.to_str().unwrap_or("");
    let Ok(only) = named.split(',').map(|n| n.trim().parse()).collect::<Result<Vec<u64>, _>>() else {
        return Some(json_response(StatusCode::BAD_REQUEST, json!({ "error": { "code": "invalid_request", "message": "Session numbers are required." } })));
    };
    // The node's own hand-over of such a sign-in goes with the token that proves it.
    if let Some(session) = bearer_session(headers).filter(|session| only.contains(session))
        && let Some(token) = crate::web_login::bearer(header_str(headers, header::AUTHORIZATION))
        && server.verify_served(token).await.is_some()
    {
        server.login.discard(session);
    }
    let (over, all) = end_browsers(server, headers, |session| only.contains(&session)).await;
    let (status, state) = if all { (StatusCode::OK, "signed_out") } else { (StatusCode::BAD_GATEWAY, "unavailable") };
    let mut response = json_response(status, json!({ "ok": all, "state": state }));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    delete_browser_cookies(&mut response, over);
    Some(response)
}

/// Logout: the app-server's session is forgotten (the page clears its local storage itself).
async fn auth_logout(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    // Signing out ends the Ask Ragon conversation (and any review) of the credential presented, even
    // one the accounts service no longer knows: only its holder can name that session.
    server.admin.conversations.end_session(&crate::admin::ask::session_of(&headers));
    let (signed_out, ended) = sign_out(&server, &headers).await;
    let mut response = match signed_out {
        Ok(true) => json_response(StatusCode::OK, json!({ "ok": true, "newer": newer_browsers(&headers) })),
        Ok(false) => json_response(StatusCode::UNAUTHORIZED, json!({ "error": "invalid_token", "newer": newer_browsers(&headers) })),
        Err(reason) => forwarded(Err(reason)),
    };
    delete_browser_cookies(&mut response, ended);
    response
}

/// Approves a device user code for the signed-in user (AUTH §5.5): the accounts service
/// marks the code and answers Codex's or the RFC 8628 client's poll.
async fn auth_device(State(server): State<Arc<Server>>, headers: HeaderMap, extensions: axum::http::Extensions, raw: axum::body::Bytes) -> Response {
    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null);
    let Some(token) = crate::web_login::bearer(header_str(&headers, header::AUTHORIZATION)) else {
        return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "invalid_token" }));
    };
    let Some(code) = field(&body, "user_code") else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "invalid_request", "error_description": "user_code is required." }));
    };
    let peer = extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|info| info.0.ip());
    let peer = server.sign_in_peer(peer, &headers);
    // The page's Deny sends `decision: "deny"`; anything else approves, as before.
    let mut asked = json!({ "user_code": code });
    if field(&body, "decision") == Some("deny") {
        asked["decision"] = json!("deny");
    }
    limited(server.login.as_user_from(&peer, "POST", "/oauth/device/approve", token, Some(&asked)).await)
}

/// Forgejo's authorization step (AUTH §14.2, §14.4): the signed-in user allows the client; the
/// accounts service answers where to send the browser back, with the code.
async fn auth_authorize(State(server): State<Arc<Server>>, headers: HeaderMap, raw: axum::body::Bytes) -> Response {
    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null);
    let Some(token) = crate::web_login::bearer(header_str(&headers, header::AUTHORIZATION)) else {
        return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "invalid_token" }));
    };
    forwarded(server.login.as_user("POST", "/oauth/authorize/approve", token, Some(&body)).await)
}

/// Verified metadata for `/oauth/authorize`: identifies the requesting application and host only
/// when the accounts service confirms a registered client and matching callback URI.
async fn verified_authorize_client(server: &Server, query: &HashMap<String, String>) -> Option<(String, String)> {
    if server.config.accounts_addr == crate::web_login::ACCOUNTS_OFF {
        return None;
    }
    let client_id = query.get("client_id").map(String::as_str).unwrap_or_default();
    let redirect_uri = query.get("redirect_uri").map(String::as_str).unwrap_or_default();
    if client_id.is_empty() || redirect_uri.is_empty() {
        return None;
    }
    let encoded = crate::web_login::form_encode(&[("client_id", client_id), ("redirect_uri", redirect_uri)]);
    let path = format!("/oauth/authorize/info?{encoded}");
    if let Ok((200, body)) = crate::web_login::call(&server.config.accounts_addr, "GET", &path, &[], None).await
        && body.get("verified").and_then(serde_json::Value::as_bool) == Some(true)
        && let Some(app) = body.get("application").and_then(serde_json::Value::as_str).filter(|s| !s.is_empty())
    {
        let host = body.get("host").and_then(serde_json::Value::as_str).unwrap_or_default();
        return Some((app.to_string(), host.to_string()));
    }
    None
}

fn redirect_with_cookie(cookie: String) -> Response {
    let mut response = (StatusCode::SEE_OTHER, [(header::LOCATION, "/")]).into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

const MAX_ATTACHMENT_NAME_BYTES: usize = 255;

fn attachment_name(name: &str, suffix: &str) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let extension = &extension[..extension.floor_char_boundary(MAX_ATTACHMENT_NAME_BYTES - suffix.len() - 1)];
    let stem = &stem[..stem.floor_char_boundary(MAX_ATTACHMENT_NAME_BYTES - suffix.len() - extension.len())];
    let stem = if stem.is_empty() { "_" } else { stem };
    format!("{stem}{suffix}{extension}")
}

/// A file name a browser sent, made safe to write: its last component, printable, not hidden.
pub fn clean_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = base.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim().trim_start_matches('.');
    if cleaned.is_empty() { "attachment".to_string() } else { attachment_name(cleaned, "") }
}

/// The paths in `folder` an upload of `name` may take, in order: `name`, then `stem-1.ext`, ...
fn upload_paths(folder: &Path, name: &str) -> impl Iterator<Item = PathBuf> {
    let name = name.to_string();
    let folder = folder.to_path_buf();
    std::iter::once(folder.join(&name))
        .chain((1..).map(move |n| folder.join(attachment_name(&name, &format!("-{n}")))))
}

/// A file an upload is writing. It is removed when this is dropped, which is also what happens when
/// the visitor leaves or the request is cut in the middle, unless `keep` said that it is whole.
struct Partial {
    path: PathBuf,
    whole: bool,
}

impl Partial {
    /// Makes the file; refuses a name something holds. A caller who is gone by then leaves none.
    async fn create(path: PathBuf) -> std::io::Result<(Self, tokio::fs::File)> {
        let made = tokio::task::spawn_blocking(move || {
            let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
            Ok::<_, std::io::Error>((Self { path, whole: false }, file))
        });
        let (partial, file) = made.await.map_err(std::io::Error::other)??;
        Ok((partial, tokio::fs::File::from_std(file)))
    }

    fn keep(mut self) {
        self.whole = true;
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.whole {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// An attachment into an Ask thread's folder: `?thread=<id>&name=<file>&kind=image|file`, the
/// bytes as the body. Answers the path the UI then sends as `localImage` or names in the prompt.
/// With `read=1` (the phone bridges), an image's text is read too (ocr.rs) and the answer adds
/// `text` (null when none was read) and `vision`, whether the served model takes images, so a
/// bridge knows what the model can be given (specs/DREAMFERENCE_RAGON_CHAT.md §16).
async fn upload(State(server): State<Arc<Server>>, Query(query): Query<HashMap<String, String>>, request: Request) -> Response {
    if let Some(refused) = refuse_watch(&server, request.headers()) {
        return refused;
    }
    let req_headers = request.headers().clone();
    let cap = match query.get("kind").map(String::as_str) {
        Some("image") => IMAGE_CAP,
        Some("file") | None => FILE_CAP,
        Some(_) => return page_refusal(StatusCode::BAD_REQUEST, &req_headers, "/api/upload", "kind is image or file\n"),
    };
    let thread = query.get("thread").map(String::as_str).unwrap_or_default();
    let Some(folder) = ask::folder_of(&server.ask_root(), thread) else {
        return page_refusal(StatusCode::NOT_FOUND, &req_headers, "/api/upload", "Attachments go to an Ask thread, and that is not one.\n");
    };
    let declared = header_str(&req_headers, header::CONTENT_LENGTH).and_then(|value| crate::ascii_uint::<u64>(value));
    if declared.is_some_and(|length| length > cap) {
        return page_refusal(StatusCode::PAYLOAD_TOO_LARGE, &req_headers, "/api/upload", &format!("The limit is {} MB.\n", cap >> 20));
    }
    // The first name nothing holds: a check before the create would race another upload of the name.
    let name = clean_file_name(query.get("name").map(String::as_str).unwrap_or_default());
    let mut paths = upload_paths(&folder, &name);
    let (partial, mut file) = loop {
        match Partial::create(paths.next().unwrap_or_default()).await {
            Ok(made) => break made,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return page_refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &req_headers,
                    "/api/upload",
                    &format!("Could not write the attachment: {err}\n"),
                );
            }
        }
    };
    let mut stream = request.into_body().into_data_stream();
    let mut written: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => return page_refusal(StatusCode::BAD_REQUEST, &req_headers, "/api/upload", "The upload broke off.\n"),
        };
        written += chunk.len() as u64;
        if written > cap {
            return page_refusal(StatusCode::PAYLOAD_TOO_LARGE, &req_headers, "/api/upload", &format!("The limit is {} MB.\n", cap >> 20));
        }
        if let Err(err) = file.write_all(&chunk).await {
            return page_refusal(StatusCode::INTERNAL_SERVER_ERROR, &req_headers, "/api/upload", &format!("Could not write the attachment: {err}\n"));
        }
    }
    // A write's error (a full disk) comes back from the next call on the file, here the flush.
    if let Err(err) = file.flush().await {
        return page_refusal(StatusCode::INTERNAL_SERVER_ERROR, &req_headers, "/api/upload", &format!("Could not write the attachment: {err}\n"));
    }
    drop(file);
    let path = partial.path.clone();
    let mut answer = json!({ "path": path.to_string_lossy(), "bytes": written });
    if query.get("read").map(String::as_str) == Some("1") {
        let text = if query.get("kind").map(String::as_str) == Some("image") { crate::ocr::read_text(&path).await } else { None };
        answer["text"] = json!(text);
        answer["vision"] = json!(server.served_model_takes_images());
    }
    partial.keep();
    json_response(StatusCode::OK, answer)
}

/// A refusal of the project routes, as the page shows it: a code and a sentence for the user.
fn project_refusal(refusal: &crate::project_folders::Refusal) -> Response {
    use crate::project_folders::Refusal;
    let status = match refusal {
        Refusal::Taken(_) => StatusCode::CONFLICT,
        Refusal::NotOwn => StatusCode::FORBIDDEN,
        Refusal::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
        Refusal::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        Refusal::NoName | Refusal::BadPath(_) => StatusCode::BAD_REQUEST,
    };
    json_response(status, json!({ "error": refusal.code(), "message": refusal.message() }))
}

/// The project routes are the owner's page's: never a watch device's or a phone bridge's.
fn refuse_project_caller(server: &Server, caller: Option<axum::Extension<AdmittedCaller>>, headers: &HeaderMap) -> Option<Response> {
    let watch = caller.is_some_and(|axum::Extension(caller)| caller.watch);
    refuse_watch(server, headers).or_else(|| watch.then(watch_refusal)).or_else(|| {
        AdmittedCaller::is_bridge(caller)
            .then(|| json_response(StatusCode::FORBIDDEN, json!({ "error": "bridge", "message": "A phone bridge makes no projects." })))
    })
}

/// The served account's folder segment (project_folders.rs).
fn project_account(server: &Server) -> String {
    crate::project_folders::account_segment(&server.config.state_dir, &server.config.codex_home)
}

/// A new project's own folder, from its name (`{"name"}`): answers `{"path"}`, the root the page
/// then sends in `project/create`, or a refusal (a name the account already has: 409 `taken`).
async fn project_folder(State(server): State<Arc<Server>>, caller: Option<axum::Extension<AdmittedCaller>>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Some(refused) = refuse_project_caller(&server, caller, &headers) {
        return refused;
    }
    let name = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value.get("name").and_then(serde_json::Value::as_str).map(str::to_string))
        .unwrap_or_default();
    if name.chars().count() > 200 {
        return project_refusal(&crate::project_folders::Refusal::NoName);
    }
    match crate::project_folders::create(&server.config.codex_home, &project_account(&server), &name) {
        Ok(path) => json_response(StatusCode::OK, json!({ "path": crate::relay::plain_path(path.to_string_lossy().into_owned()) })),
        Err(refusal) => project_refusal(&refusal),
    }
}

/// Takes back a folder [`project_folder`] made when the project itself could not be made: only one
/// of this account's project folders, and only while it is empty (`remove_dir` refuses any other).
async fn project_folder_remove(
    State(server): State<Arc<Server>>,
    caller: Option<axum::Extension<AdmittedCaller>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = refuse_project_caller(&server, caller, &headers) {
        return refused;
    }
    let folder = query.get("folder").map(String::as_str).unwrap_or_default();
    let Some(folder) = crate::project_folders::own_folder(&server.config.codex_home, &project_account(&server), folder) else {
        return project_refusal(&crate::project_folders::Refusal::NotOwn);
    };
    match std::fs::remove_dir(&folder) {
        Ok(()) => json_response(StatusCode::OK, json!({ "removed": true })),
        Err(_) => json_response(StatusCode::OK, json!({ "removed": false })),
    }
}

/// Whether `?folder=` is one of this account's project folders (files may be added to it).
async fn project_own(State(server): State<Arc<Server>>, Query(query): Query<HashMap<String, String>>) -> Response {
    let folder = query.get("folder").map(String::as_str).unwrap_or_default();
    let own = crate::project_folders::own_folder(&server.config.codex_home, &project_account(&server), folder).is_some();
    json_response(StatusCode::OK, json!({ "own": own }))
}

/// One file into a project's own folder: `?folder=<the project's folder>&path=<relative path>`,
/// the bytes as the body (at most 25 MB). The folders on the way are made; a name already there
/// is numbered. Answers the relative path written.
async fn project_file(
    State(server): State<Arc<Server>>,
    caller: Option<axum::Extension<AdmittedCaller>>,
    Query(query): Query<HashMap<String, String>>,
    request: Request,
) -> Response {
    use crate::project_folders::Refusal;
    if let Some(refused) = refuse_project_caller(&server, caller, request.headers()) {
        return refused;
    }
    let account = project_account(&server);
    let Some(folder) = crate::project_folders::own_folder(
        &server.config.codex_home,
        &account,
        query.get("folder").map(String::as_str).unwrap_or_default(),
    ) else {
        return project_refusal(&Refusal::NotOwn);
    };
    let relative = query.get("path").map(String::as_str).unwrap_or_default();
    let parts = match crate::project_folders::relative_parts(relative) {
        Ok(parts) => parts,
        Err(refusal) => return project_refusal(&refusal),
    };
    let declared = header_str(request.headers(), header::CONTENT_LENGTH).and_then(|value| crate::ascii_uint::<u64>(value));
    if declared.is_some_and(|length| length > crate::project_folders::FILE_LIMIT) {
        return project_refusal(&Refusal::TooLarge(relative.to_string()));
    }
    let (partial, shown, mut file) = loop {
        let (path, shown) = match crate::project_folders::file_target(&folder, &parts) {
            Ok(target) => target,
            Err(refusal) => return project_refusal(&refusal),
        };
        // `create_new` never follows a link put there since the check, nor overwrites a file.
        match Partial::create(path).await {
            Ok((partial, file)) => break (partial, shown, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return project_refusal(&Refusal::Io(err.to_string())),
        }
    };
    let mut stream = request.into_body().into_data_stream();
    let mut written: u64 = 0;
    let failed = loop {
        let Some(chunk) = stream.next().await else { break None };
        let Ok(chunk) = chunk else { break Some(Refusal::BadPath(relative.to_string())) };
        written += chunk.len() as u64;
        if written > crate::project_folders::FILE_LIMIT {
            break Some(Refusal::TooLarge(relative.to_string()));
        }
        if let Err(err) = file.write_all(&chunk).await {
            break Some(Refusal::Io(err.to_string()));
        }
    };
    let failed = match failed {
        None => file.flush().await.err().map(|err| Refusal::Io(err.to_string())),
        some => some,
    };
    drop(file);
    if let Some(refusal) = failed {
        return project_refusal(&refusal);
    }
    partial.keep();
    json_response(StatusCode::OK, json!({ "path": shown, "bytes": written }))
}

/// Serves until `shutdown` resolves, on every address in `binds`.
pub async fn serve(
    server: Arc<Server>,
    listeners: Vec<tokio::net::TcpListener>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_with(server, listeners, None, shutdown).await
}

/// Serves as `serve` does, and HTTPS beside plain HTTP on the same ports when `tls` is given
/// (specs/DREAMFERENCE_AUTH.md §6, tls.rs).
pub async fn serve_with(
    server: Arc<Server>,
    listeners: Vec<tokio::net::TcpListener>,
    tls: Option<Arc<rustls::ServerConfig>>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_with_lan_policy(server, listeners, tls, false, shutdown).await
}

pub(crate) async fn serve_with_lan_policy(
    server: Arc<Server>,
    listeners: Vec<tokio::net::TcpListener>,
    tls: Option<Arc<rustls::ServerConfig>>,
    require_lan_tls: bool,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    if require_lan_tls && tls.is_none() {
        return Err(std::io::Error::other("LAN web access requires TLS"));
    }
    let (stop, _) = tokio::sync::broadcast::channel::<()>(1);
    let mut tasks = Vec::new();
    for listener in listeners {
        let mut stopped = stop.subscribe();
        let stopped = async move {
            let _ = stopped.recv().await;
        };
        match &tls {
            None => {
                let app = router(server.clone())
                    .layer(axum::middleware::map_request(crate::tls::peer_as_socket_addr))
                    .into_make_service_with_connect_info::<crate::tls::Peer>();
                tasks.push(tokio::spawn(async move { axum::serve(listener, app).with_graceful_shutdown(stopped).await }));
            }
            Some(config) => {
                let listener = crate::tls::SniffingListener::with_lan_policy(listener, config.clone(), require_lan_tls)?;
                let app = router(server.clone())
                    .layer(axum::middleware::map_request(crate::tls::peer_as_socket_addr))
                    .into_make_service_with_connect_info::<crate::tls::Peer>();
                tasks.push(tokio::spawn(async move { axum::serve(listener, app).with_graceful_shutdown(stopped).await }));
            }
        }
    }
    #[cfg(unix)]
    if let Some(listener) = server.door.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
        let mut stopped = stop.subscribe();
        let stopped = async move {
            let _ = stopped.recv().await;
        };
        let app = router(server.clone())
            .layer(axum::middleware::map_request(crate::tls::peer_as_socket_addr))
            .into_make_service_with_connect_info::<crate::tls::Peer>();
        let listener = crate::door::DoorListener::new(listener);
        tasks.push(tokio::spawn(async move { axum::serve(listener, app).with_graceful_shutdown(stopped).await }));
    }
    // Full Access ends within one interval of the node taking it away, not at the thread's next turn.
    // A repository turn that no page follows any more gets its bounds held from here, too.
    let mut stopped = stop.subscribe();
    let sweeper = server.clone();
    tasks.push(tokio::spawn(async move {
        let mut tick = tokio::time::interval(crate::chat_repos::FULL_ACCESS_SWEEP_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = stopped.recv() => break,
                // Inside the branch, so stopping does not wait for a sweep's app-server answers.
                _ = async {
                    tick.tick().await;
                    crate::chat_repos::sweep_full_access(&sweeper).await;
                } => {}
            }
        }
        Ok(())
    }));
    let mut stopped = stop.subscribe();
    let push = server.clone();
    tasks.push(tokio::spawn(async move {
        tokio::select! {
            _ = stopped.recv() => {}
            () = crate::phone_push::listen(push) => {}
        }
        Ok(())
    }));
    shutdown.await;
    let _ = stop.send(());
    server.app_sessions.stop();
    for task in tasks {
        let _ = task.await;
    }
    server.app_server.stop_child().await;
    let _ = std::fs::remove_file(server.marker_path());
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_lan_server_answers_to_the_machines_ipv6_host_and_origin_and_a_loopback_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let v6 = || vec!["fd00::5".to_string()];
        let lan = Config { lan_names: vec!["192.168.1.2".into()], ..Config::for_test(dir.path(), dir.path().join("home"), 3100) };
        let server = Server::with_ipv6(lan, v6()).unwrap();
        assert!(server.addresses.host_ok(Some("[fd00::5]:3100")));
        assert!(server.addresses.origin_ok(Some("http://[fd00::5]:3100")));
        assert!(!server.addresses.host_ok(Some("[fd00::6]:3100")));
        let loopback = Config::for_test(dir.path(), dir.path().join("home2"), 3100);
        let server = Server::with_ipv6(loopback, v6()).unwrap();
        assert!(!server.addresses.host_ok(Some("[fd00::5]:3100")));
    }

    use super::*;

    #[tokio::test]
    async fn phone_route_uses_the_public_front_marker() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::new(Config::for_test(dir.path(), dir.path().join("home"), 3100)).unwrap();
        std::fs::write(server.config.state_dir.join(crate::phone::PAGE_MARKER), "").unwrap();
        let mut headers = HeaderMap::new();
        let owner = format!("{}={}", auth::SESSION_COOKIE, server.new_session_with(false));
        headers.insert(header::COOKIE, HeaderValue::from_str(&owner).unwrap());
        let local = phone_route(State(server.clone()), headers.clone(), None).await;
        assert_eq!(local.status(), StatusCode::OK);

        let from_public = || Some(axum::Extension(crate::public::FromPublic));
        let closed = phone_route(State(server.clone()), headers.clone(), from_public()).await;
        assert_eq!(closed.status(), StatusCode::FORBIDDEN);
        std::fs::write(server.config.state_dir.join(crate::phone::INTERNET_MARKER), "").unwrap();
        let open = phone_route(State(server), headers, from_public()).await;
        assert_eq!(open.status(), StatusCode::OK);
        let body = axum::body::to_bytes(open.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            json!({"route": "internet", "risk": crate::phone::RISK_SENTENCE, "notifications": false})
        );
    }

    #[tokio::test]
    async fn phone_routes_require_a_browser_credential() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::new(Config::for_test(dir.path(), dir.path().join("home"), 3100)).unwrap();
        std::fs::write(server.config.state_dir.join(crate::phone::PAGE_MARKER), "").unwrap();
        let bridge = format!("{}={}", auth::SESSION_COOKIE, server.new_session_with(true));
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(&bridge).unwrap());
        let responses = [
            phone_page(State(server.clone()), headers.clone(), None).await,
            phone_js(State(server.clone()), headers.clone(), None).await,
            phone_route(State(server.clone()), headers.clone(), None).await,
            phone_cloud_task(State(server), headers, None, axum::body::Body::empty()).await,
        ];
        for response in responses {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }

    #[tokio::test]
    async fn mini_app_check_finds_the_bot_that_telegram_setup_stored() {
        const HOME: &str = "RAGON_TEST_MINI_APP_HOME";
        const TOKEN: &str = "RAGON_TEST_MINI_APP_TOKEN";
        const NAME: &str = "server::tests::mini_app_check_finds_the_bot_that_telegram_setup_stored";
        if let (Some(home), Some(token)) = (std::env::var_os(HOME), std::env::var_os(TOKEN)) {
            let home = PathBuf::from(home);
            let server = Server::new(Config::for_test(&home, home.join(".ragon"), 3100)).unwrap();
            let app = Router::new().route("/api/telegram/check", post(telegram_check)).with_state(server);
            let reason = || async {
                let request = axum::http::Request::post("/api/telegram/check").body(axum::body::Body::from("{}")).unwrap();
                let response = tower::ServiceExt::oneshot(app.clone(), request).await.unwrap();
                let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
                serde_json::from_slice::<serde_json::Value>(&body).unwrap()["reason"].clone()
            };
            assert_eq!(reason().await, crate::telegram_app::Refusal::BadSignature.reason());
            std::fs::remove_file(token).unwrap();
            assert_eq!(reason().await, crate::telegram_app::Refusal::NoBot.reason());
            return;
        }

        // What Admin's setup writes (tests/test_admin_x14_2.py holds it to this file), and the token in
        // the user's own secret store, where an earlier setup may have left it.
        let mut cases: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/telegram_setup_files.json")).unwrap();
        cases["home store"] = json!({
            "home/.ragon/chat/telegram.json": r#"{"consented":1,"users":[]}"#,
            "home/.config/dreamference/secrets/telegram-bot-token": "9:fixture",
        });
        for case in ["user", "supervised", "home store"] {
            let dir = tempfile::tempdir().unwrap();
            let mut token = None;
            for (name, text) in cases[case].as_object().unwrap() {
                let path = dir.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text.as_str().unwrap()).unwrap();
                if name.ends_with("telegram-bot-token") {
                    token = Some(path);
                }
            }
            let home = dir.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME])
                .env(HOME, &home)
                .env(TOKEN, token.unwrap())
                .env("HOME", &home)
                .env("USERPROFILE", &home)
                .env(crate::node_sidecars::NODE_DIR_VAR, dir.path().join("node"))
                .output()
                .unwrap();
            assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{case}: {}", String::from_utf8_lossy(&output.stdout));
        }
    }

    #[test]
    fn only_the_guards_own_binding_marker_makes_a_binding_caller() {
        // The marker is a per-process secret the guard sets; a client's copy of the header, whatever
        // it says, is no binding caller (a guess, an empty value, a near miss of the real mark).
        let dir = tempfile::tempdir().unwrap();
        let server = Server::new(Config::for_test(dir.path(), dir.path().join("home"), 3100)).unwrap();
        let with = |value: Option<&str>| {
            let mut headers = HeaderMap::new();
            if let Some(value) = value {
                headers.insert(BINDING_CALLER_HEADER, header::HeaderValue::from_str(value).unwrap());
            }
            headers
        };
        let mark = binding_caller_mark();
        assert!(server.binding_caller(&with(Some(mark))));
        assert!(!server.binding_caller(&with(None)));
        assert!(!server.binding_caller(&with(Some("guess"))));
        assert!(!server.binding_caller(&with(Some(""))));
        assert!(!server.binding_caller(&with(Some(&mark[..mark.len() - 1]))));
        assert!(!server.binding_caller(&with(Some(&format!("{mark}0")))));
    }

    /// The status `/ws` or `/ws/answers` gives a request whose credential `end` changes after `guard`
    /// passed it and before the upgrade.
    async fn upgrade_after(server: &Arc<Server>, path: &str, credentials: &[(&str, String)], end: impl Fn() + Clone + Send + Sync + 'static) -> u16 {
        use tokio::io::AsyncReadExt;
        let app = Router::new()
            .route("/ws", get(websocket))
            .route("/ws/answers", get(answers_websocket))
            .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
                end();
                next.run(request)
            }))
            .layer(axum::middleware::from_fn_with_state(server.clone(), guard))
            .with_state(server.clone());
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let serving = tokio::spawn(async move { axum::serve(listener, app).await });
        let host = format!("localhost:{}", server.config.port);
        let mut request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n"
        );
        for (name, value) in credentials {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = [0_u8; 12];
        tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut head)).await.unwrap().unwrap();
        serving.abort();
        String::from_utf8_lossy(&head[9..]).parse().unwrap()
    }

    /// An accounts service that knows one phone bridge's binding key of user 7.
    async fn binding_accounts() -> String {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let me = axum::Json(json!({ "user_id": "7", "username": "user", "key_name": "bridge-test", "binding_verified": true }));
        let answer = move |headers: HeaderMap| async move {
            if header_str(&headers, header::AUTHORIZATION) == Some("Bearer key") { me.into_response() } else { StatusCode::UNAUTHORIZED.into_response() }
        };
        let app = Router::new().route("/ragon/v1/users/me", get(answer));
        tokio::spawn(async move { axum::serve(listener, app).await });
        addr
    }

    /// Bug #3131: a phone bridge's device or session that ends after `guard` admitted its request is
    /// a phone bridge's to the handler still, and one that only watches still only watches.
    #[tokio::test]
    async fn a_handler_holds_a_bridge_to_its_limits_when_its_credential_ends_after_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::new(Config::for_test(dir.path(), dir.path().join("home"), 3100)).unwrap();
        std::fs::create_dir_all(&server.config.state_dir).unwrap();
        let state = server.config.state_dir.clone();
        let ask = |method: &'static str, path: &'static str, cookie: String, end: Arc<dyn Fn() + Send + Sync>| {
            let app = Router::new()
                .route("/api/projects/folder", post(project_folder).delete(project_folder_remove))
                .route("/api/projects/file", post(project_file))
                .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
                    end();
                    next.run(request)
                }))
                .layer(axum::middleware::from_fn_with_state(server.clone(), guard))
                .with_state(server.clone());
            async move {
                let request = axum::http::Request::builder()
                    .method(method)
                    .uri(path)
                    .header("host", "localhost:3100")
                    .header("origin", "http://localhost:3100")
                    .header("cookie", cookie)
                    .body(axum::body::Body::from(r#"{"name":"From a phone"}"#))
                    .unwrap();
                let response = tower::ServiceExt::oneshot(app, request).await.unwrap();
                let status = response.status().as_u16();
                let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
                (status, serde_json::from_slice::<serde_json::Value>(&body).unwrap()["error"].clone())
            }
        };
        for (method, path) in [
            ("POST", "/api/projects/folder"),
            ("DELETE", "/api/projects/folder?folder=x"),
            ("POST", "/api/projects/file?folder=x&path=y"),
        ] {
            let (id, token) = auth::add_device(&state, "signal-bridge").unwrap();
            let cookie = format!("{}={token}", auth::DEVICE_COOKIE);
            assert_eq!(ask(method, path, cookie.clone(), Arc::new(|| ())).await, (403, json!("bridge")), "{method} {path}: a live device");
            let state = state.clone();
            let revoke = Arc::new(move || drop(auth::revoke_device(&state, &id)));
            assert_eq!(ask(method, path, cookie, revoke).await, (403, json!("bridge")), "{method} {path}: a device revoked after the guard");
        }
        assert!(!crate::project_folders::projects_root(&server.config.codex_home).exists(), "no folder was made");
    }

    #[tokio::test]
    async fn an_upgrade_keeps_the_credential_the_guard_admitted() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config { accounts_addr: binding_accounts().await, ..Config::for_test(dir.path(), dir.path().join("home"), 3100) };
        let state = config.state_dir.clone();
        std::fs::create_dir_all(&state).unwrap();
        let serve = |user: &str| std::fs::write(state.join(SERVED_ACCOUNT), json!({ "user_id": user, "username": "user" }).to_string()).unwrap();
        serve("7");
        let server = Server::new(config).unwrap();
        let bearer = |token: &str| ("Authorization", format!("Bearer {token}"));
        let device = || {
            let (id, token) = auth::add_device(&state, "signal-bridge").unwrap();
            (id, ("Cookie", format!("{}={token}", auth::DEVICE_COOKIE)))
        };

        let mut wrong = Vec::new();
        let mut expect = |case: String, got: u16, want: u16| if got != want { wrong.push(format!("{case}: {got}, not {want}")) };
        for path in ["/ws", "/ws/answers"] {
            let (id, cookie) = device();
            expect(format!("{path}: a good device"), upgrade_after(&server, path, &[cookie.clone()], || ()).await, 101);
            let revoke = {
                let state = state.clone();
                move || drop(auth::revoke_device(&state, &id))
            };
            expect(format!("{path}: a device"), upgrade_after(&server, path, &[cookie], revoke).await, 401);

            let (id, cookie) = device();
            let revoke = {
                let state = state.clone();
                move || drop(auth::revoke_device(&state, &id))
            };
            expect(format!("{path}: a device and a Bearer"), upgrade_after(&server, path, &[cookie, bearer("another")], revoke).await, 401);

            let (id, cookie) = device();
            let narrow = {
                let state = state.clone();
                move || drop(auth::set_scope(&state, &id, auth::Scope::Watch))
            };
            expect(format!("{path}: a narrowed device"), upgrade_after(&server, path, &[cookie], narrow).await, 401);

            expect(format!("{path}: a good key"), upgrade_after(&server, path, &[bearer("key")], || ()).await, 101);
            let elsewhere = {
                let state = state.clone();
                move || std::fs::write(state.join(SERVED_ACCOUNT), json!({ "user_id": "8", "username": "other" }).to_string()).unwrap()
            };
            expect(format!("{path}: a key"), upgrade_after(&server, path, &[bearer("key")], elsewhere).await, 401);
            serve("7");
        }

        let session = |answers| format!("{}={}", auth::SESSION_COOKIE, server.new_session_as(false, answers));
        let evict = {
            let server = server.clone();
            move || (0..128).for_each(|_| drop(server.new_session_as(false, true)))
        };
        expect("a good session".to_string(), upgrade_after(&server, "/ws", &[("Cookie", session(true))], || ()).await, 101);
        let both = format!("{}; {}", session(true), session(false));
        expect(format!("an answers-only session beside an owner's"), upgrade_after(&server, "/ws", &[("Cookie", both), bearer("key")], evict).await, 401);
        expect("a good session".to_string(), upgrade_after(&server, "/ws", &[("Cookie", session(false))], || ()).await, 101);
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(clean_file_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_file_name("C:\\Users\\me\\photo.jpg"), "photo.jpg");
        assert_eq!(clean_file_name(".bashrc"), "bashrc");
        assert_eq!(clean_file_name(""), "attachment");
        assert_eq!(clean_file_name("a\u{0}b\nc.txt"), "abc.txt");
    }

    #[tokio::test]
    async fn a_cookie_set_by_another_local_port_does_not_shadow_the_real_one() {
        // Cookies ignore the port: another service on this host can set a `ragon_session` or
        // `ragon_device` that the browser sends ahead of ours.
        let dir = std::env::temp_dir().join(format!("ragon-web-server-tossed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state_dir = dir.join("codex").join("web");
        std::fs::create_dir_all(&state_dir).unwrap();
        let server = Server::new(Config {
            codex_home: dir.join("codex"),
            state_dir: state_dir.clone(),
            port: 9,
            lan_names: Vec::new(),
            public_names: Vec::new(),
            socket: dir.join("app.sock"),
            launch: Launch {
                ragon: PathBuf::from("/bin/true"),
                env: Vec::new(),
                log: dir.join("app-server.log"),
            },
            images_dir: dir.join("images"),
            speech_addr: "127.0.0.1:9".to_string(),
            accounts_addr: "127.0.0.1:9".to_string(),
            user_config: None,
            forge_url: None,
            phone_admin: None,
            monitor: None,
            monitor_store: None,
            accounts_url: None,
        })
        .unwrap();
        let with = |cookie: String| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
            headers
        };
        let session = auth::SESSION_COOKIE;
        let device = auth::DEVICE_COOKIE;

        let owner = with(format!("{session}=tossed; {session}={}", server.new_session_with(false)));
        assert!(server.authenticated("/", &owner));
        assert!(server.owner_session(&owner));

        let bridge = with(format!("{session}=tossed; {session}={}", server.new_session_with(true)));
        assert!(server.bridge_session(&bridge));
        assert!(server.is_bridge_caller(&bridge));

        assert_eq!(socket_message_max(false, None), 64 << 20);
        assert_eq!(socket_message_max(false, Some(1 << 20)), 1 << 20);
        assert_eq!(socket_message_max(true, None), 64 << 10);
        assert_eq!(socket_message_max(true, Some(1 << 20)), 64 << 10);
        assert_eq!(socket_message_max(true, Some(1 << 10)), 1 << 10);

        // An answers-only session (GR-9) opens the websocket and nothing else: it is no owner
        // session and no bridge session, whatever other cookie rides with it.
        let answers_token = server.new_session_as(true, true);
        let answers = with(format!("{session}={answers_token}"));
        assert!(server.answers_session(&answers));
        assert!(server.authenticated("/ws", &answers));
        for path in ["/", "/api/upload", "/api/files", "/api/repos/state", "/healthz", "/api/night/status"] {
            assert!(!server.authenticated(path, &answers), "{path}");
        }
        assert!(!server.owner_session(&answers) && !server.bridge_session(&answers) && !server.is_bridge_caller(&answers));
        let both = with(format!("{session}={answers_token}; {session}={}", server.new_session_with(false)));
        assert!(server.answers_session(&both) && !server.authenticated("/", &both), "an owner cookie beside it does not widen it");
        assert!(!server.answers_session(&owner) && !server.answers_session(&bridge));
        for _ in 0..128 {
            server.new_session_as(false, true);
        }
        assert!(!server.authenticated("/ws", &answers));
        assert!(!server.owner_session(&answers));
        assert!(server.owner_session(&owner));

        let (_, token) = auth::add_device(&state_dir, "signal-bridge").unwrap();
        let phone = with(format!("{device}=tossed; {device}={token}"));
        assert!(server.authenticated("/", &phone));
        assert_eq!(server.paired_device_name(&phone).as_deref(), Some("signal-bridge"));
        assert!(crate::forge::may_sign_in(&state_dir, false, &phone));
        // A record from before bridges were issued by kind, named like a bridge, is no bridge
        // (rel11 sec 3): the browser device keeps no machine authority.
        let legacy = auth::load_devices(&state_dir);
        let mut kept: Vec<serde_json::Value> = legacy
            .iter()
            .map(|d| serde_json::json!({"id": d.id, "name": d.name, "token_sha256": d.token_sha256, "created": d.created, "last_used": d.last_used, "kind": "browser", "scope": "control"}))
            .collect();
        kept.truncate(1);
        std::fs::write(state_dir.join("devices.json"), serde_json::to_string(&kept).unwrap()).unwrap();
        assert!(!server.authenticated("/", &phone));
        assert!(server.bridge_device(&phone).is_none());
        assert!(!server.is_bridge_caller(&phone));
        let (_, token) = auth::add_device(&state_dir, "signal-bridge").unwrap();
        let phone = with(format!("{device}=tossed; {device}={token}"));
        // The token an open tab looks up again on every call (relay.rs) is the real one.
        let tab_token = auth::device_cookie(&state_dir, header_str(&phone, header::COOKIE)).map(|(token, _)| token);
        assert_eq!(tab_token, Some(token.as_str()));

        let (watch_id, watch_token) = auth::add_device(&state_dir, "watcher").unwrap();
        auth::set_scope(&state_dir, &watch_id, auth::Scope::Watch).unwrap();
        assert!(server.watch_device(&with(format!("{device}=tossed; {device}={watch_token}"))));
    }

    #[tokio::test]
    async fn bridge_login_session_cannot_start_default_thread_while_owner_session_can() {
        let dir = std::env::temp_dir().join(format!("ragon-web-server-bridge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let codex_home = dir.join("codex");
        let state_dir = codex_home.join("web");
        std::fs::create_dir_all(&state_dir).unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Server::new(Config {
            codex_home: codex_home.clone(),
            state_dir: state_dir.clone(),
            port,
            lan_names: Vec::new(),
            public_names: Vec::new(),
            socket: dir.join("app.sock"),
            launch: Launch {
                ragon: PathBuf::from("/bin/true"),
                env: Vec::new(),
                log: dir.join("app-server.log"),
            },
            images_dir: dir.join("images"),
            speech_addr: "127.0.0.1:9".to_string(),
            accounts_addr: "127.0.0.1:9".to_string(),
            user_config: None,
            forge_url: None,
            phone_admin: None,
            monitor: None,
            monitor_store: None,
            accounts_url: None,
        })
        .unwrap();

        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let server_task = {
            let server = server.clone();
            tokio::spawn(async move {
                let _ = serve(server, vec![listener], async move {
                    let _ = stop_rx.await;
                })
                .await;
            })
        };

        let bridge_cookie = crate::ask_client::sign_in(&state_dir, port).await.unwrap();
        let owner_cookie = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());

        let mut bridge_headers = HeaderMap::new();
        bridge_headers.insert(header::COOKIE, HeaderValue::from_str(&bridge_cookie).unwrap());
        assert!(server.owner_session(&bridge_headers));
        assert!(server.bridge_session(&bridge_headers));
        assert!(server.is_bridge_caller(&bridge_headers));

        let mut owner_headers = HeaderMap::new();
        owner_headers.insert(header::COOKIE, HeaderValue::from_str(&owner_cookie).unwrap());
        assert!(server.owner_session(&owner_headers));
        assert!(!server.bridge_session(&owner_headers));
        assert!(!server.is_bridge_caller(&owner_headers));

        let ask_root = server.ask_root();
        std::fs::create_dir_all(&ask_root).unwrap();
        let start_default = json!({
            "id": 1,
            "method": "thread/start",
            "params": { "prompt": "default", "cwd": "/work/repo" }
        });

        let bridge_prompts = ask::MessagePrompts {
            root: &ask_root,
            composed: None,
            created: Mutex::new(None),
            airgapped_on: false,
            thread_folder: None,
        }
        .with_bridge(server.is_bridge_caller(&bridge_headers));
        let bridge_res = server.policy.vet_outgoing(&start_default, &mut HashSet::new(), &bridge_prompts);
        assert!(bridge_res.is_err(), "bridge=1 session must not start a default thread: {bridge_res:?}");

        let owner_prompts = ask::MessagePrompts {
            root: &ask_root,
            composed: None,
            created: Mutex::new(None),
            airgapped_on: false,
            thread_folder: None,
        }
        .with_bridge(server.is_bridge_caller(&owner_headers));
        let owner_res = server.policy.vet_outgoing(&start_default, &mut HashSet::new(), &owner_prompts);
        assert!(owner_res.is_ok(), "session without bridge=1 must be able to start a default thread: {owner_res:?}");

        let _ = stop_tx.send(());
        let _ = server_task.await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn plain_server(tag: &str, public: &[&str]) -> Arc<Server> {
        let dir = std::env::temp_dir().join(format!("ragon-web-server-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state_dir = dir.join("codex").join("web");
        std::fs::create_dir_all(&state_dir).unwrap();
        Server::new(Config {
            codex_home: dir.join("codex"),
            state_dir,
            port: 9,
            lan_names: Vec::new(),
            public_names: public.iter().map(|s| s.to_string()).collect(),
            socket: dir.join("app.sock"),
            launch: Launch { ragon: PathBuf::from("/bin/true"), env: Vec::new(), log: dir.join("app-server.log") },
            images_dir: dir.join("images"),
            speech_addr: "127.0.0.1:9".to_string(),
            accounts_addr: "127.0.0.1:9".to_string(),
            user_config: None,
            forge_url: None,
            phone_admin: None,
            monitor: None,
            monitor_store: None,
            accounts_url: None,
        })
        .unwrap()
    }

    #[test]
    fn public_host_matches_names_ignoring_case_and_space() {
        let server = plain_server("public-host", &[" Front.Example "]);
        assert!(server.public_host(Some("front.example")));
        assert!(server.public_host(Some("FRONT.EXAMPLE ")));
        assert!(!server.public_host(Some("other.example")));
        assert!(!server.public_host(None));
    }

    #[test]
    fn through_proxy_sees_forwarding_headers_and_public_host() {
        let server = plain_server("through-proxy", &["front.example"]);
        assert!(!server.through_proxy(&HeaderMap::new()));
        let mut forwarded = HeaderMap::new();
        forwarded.insert("x-forwarded-for", HeaderValue::from_static("10.0.0.1"));
        assert!(server.through_proxy(&forwarded));
        let mut named = HeaderMap::new();
        named.insert(header::HOST, HeaderValue::from_static("front.example"));
        assert!(server.through_proxy(&named));
    }

    async fn assert_long_attachment_uploads_keep_the_extension(stem: String) {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::new(Config::for_test(dir.path(), dir.path().join("home"), 3100)).unwrap();
        let root = server.ask_root();
        let folder = ask::new_folder_for(&root, "ask").unwrap();
        ask::link_thread(&root, "t1", &folder).unwrap();
        let name = format!("{stem}.md");
        for (index, content) in ["first", "second"].into_iter().enumerate() {
            let query = HashMap::from([("thread".into(), "t1".into()), ("name".into(), name.clone())]);
            let request = Request::new(axum::body::Body::from(content));
            let response = upload(State(server.clone()), Query(query), request).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let answer: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let path = Path::new(answer["path"].as_str().unwrap());
            assert_eq!(path.parent(), Some(folder.as_path()));
            let saved = path.file_name().unwrap().to_str().unwrap();
            assert!(saved.ends_with(if index == 0 { ".md" } else { "-1.md" }), "{saved:?}");
            assert!(saved.len() <= 255);
            assert_eq!(std::fs::read_to_string(path).unwrap(), content);
        }
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn uploads_keep_extension_on_duplicate_long_unicode_names() {
        assert_long_attachment_uploads_keep_the_extension("界".repeat(84)).await;
    }

    #[tokio::test]
    async fn uploads_keep_extension_on_long_ascii_names() {
        assert_long_attachment_uploads_keep_the_extension("a".repeat(180)).await;
    }

    #[test]
    fn upload_paths_number_the_name_before_the_extension() {
        let folder = Path::new("/tmp/x");
        let got: Vec<PathBuf> = upload_paths(folder, "a.png").take(3).collect();
        assert_eq!(got, vec![folder.join("a.png"), folder.join("a-1.png"), folder.join("a-2.png")]);
    }

    #[test]
    fn upload_paths_treat_a_leading_dot_or_no_dot_as_no_extension() {
        let folder = Path::new("/tmp/x");
        let got: Vec<PathBuf> = upload_paths(folder, "notes").take(2).collect();
        assert_eq!(got, vec![folder.join("notes"), folder.join("notes-1")]);
        let got: Vec<PathBuf> = upload_paths(folder, ".env").take(2).collect();
        assert_eq!(got, vec![folder.join(".env"), folder.join(".env-1")]);
    }

    #[test]
    fn secured_adds_headers_but_keeps_a_documents_own_policy() {
        let plain = secured(text(StatusCode::OK, "x"));
        assert_eq!(plain.headers()[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(plain.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        let mut custom = text(StatusCode::OK, "x");
        custom.headers_mut().insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
        assert_eq!(secured(custom).headers()[header::X_FRAME_OPTIONS], "SAMEORIGIN");
    }

    #[test]
    fn new_tab_ids_increase_and_unauthenticated_requests_are_refused() {
        let server = plain_server("tabs", &[]);
        let a = server.new_tab_id();
        let b = server.new_tab_id();
        assert!(b > a);
        assert!(!server.authenticated("/api/x", &HeaderMap::new()));
    }

    #[test]
    fn response_helpers_set_status_and_content_type() {
        let r = json_response(StatusCode::CREATED, serde_json::json!({ "a": 1 }));
        assert_eq!(r.status(), StatusCode::CREATED);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "application/json");
        assert!(html(StatusCode::OK, "").headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    }
}

#[cfg(test)]
mod radix_plus_tests {
    use super::*;

    #[test]
    fn a_plus_or_non_ascii_percent_escape_is_left_as_text() {
        assert_eq!(form_urlencoded_pairs("a=%41").get("a").map(String::as_str), Some("A"));
        assert_eq!(form_urlencoded_pairs("a=%2BF").get("a").map(String::as_str), Some("+F"));
        assert_eq!(form_urlencoded_pairs("a=%+F").get("a").map(String::as_str), Some("% F"));
        assert_eq!(form_urlencoded_pairs("a=%\u{661}1").get("a").map(String::as_str), Some("%\u{661}1"));
    }

    #[test]
    fn the_certificate_names_the_nodes_own_web_address_or_none() {
        let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        let served = names(&["192.0.2.4", "box", "box.local", "old", "old.local", "ragon-ab12.example"]);
        for (certified, served, own, expected) in [
            (&["box.local", "box", "localhost"][..], &served, "box", Some("box.local")),
            // The file of the name says another one than the certificate (tracker #4025).
            (&["box.local", "box", "localhost"], &served, "old", Some("box.local")),
            (&["box.local", "old.local"], &served, "old", Some("old.local")),
            (&["localhost", "ragon-ab12.example"], &served, "ragon-node", Some("ragon-ab12.example")),
            // Covered but not answered to, answered to but not covered, this machine only, no network.
            (&["elsewhere.local", "localhost"], &served, "elsewhere", None),
            (&["localhost"], &served, "box", None),
            (&["localhost.local", "localhost"], &names(&["localhost.local"]), "localhost", None),
            (&["box.local"], &names(&[]), "box", None),
        ] {
            assert_eq!(super::network_name(&names(certified), served, own).as_deref(), expected, "{certified:?} {own}");
        }
    }
}
