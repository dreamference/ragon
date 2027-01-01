//! Only the primary serves the web UI (owner 2026-12-20; specs/DREAMFERENCE_RAGON_ASK.md §4.6,
//! specs/DREAMFERENCE_AUTH.md §7).
//!
//! In an installation with several nodes the primary (`node-advertise.json` with `"auth":
//! "primary"`) serves the page and keeps the project folders. A secondary (one that pins `"primary":
//! "<node id>"`) serves none of it: its `ragon web serve` answers every request with a redirect to
//! the primary's page, so an old bookmark still lands there, and nothing else: no page, no static
//! files, no pairing, no API but one. The one is `/api/automations*`, which the primary dispatches
//! work to a member through (with that member's paired credential, checked by the server's own
//! router as before), because work started on the primary's page may still run on another node
//! (owner ruling 2); every other path is answered here and never reaches the server. The primary
//! is found by its node id when a request comes (the
//! `ragon` binary's network browse, given with [`set_finder`]); no address is ever stored, and an
//! answer is reused in memory for a few seconds only. A primary that cannot be found gets one plain
//! line. A single node (neither key) is its own primary and is unchanged.
//!
//! A redirect keeps the method and the body, so a sign-in is refused here and sent nowhere, and any
//! other request that is more than a read is handed on over HTTPS only. A read is a GET or a HEAD without
//! a body; one that brings a sign-in's code in its query is a sign-in too (tracker #4306).
//!
//! A secondary that also holds its cluster's certificate accepts only its primary
//! (specs/DREAMFERENCE_FRONTDOOR.md R36, R58, R59), and the primary reaches it over the link port,
//! never here. A browser that asks for a page is still sent to the primary's, everything else is
//! refused with a message that names the primary. The automations API is one of the refused, because no automation runs on a node (§2.8).
//!
//! A node that is not paired yet (`"unpaired": true` and neither key; FRONTDOOR R4) serves nothing at
//! all: every request gets one plain line that says how to pair it.
//!
//! On a node whose service keeps the pin and the certificate itself (Windows), pairing writes nothing
//! into this server's home. A server that such a service started also looks in the service's folder:
//! a pin and a certificate there make it a secondary, whatever its settings say. One that somebody
//! else started (a LaunchAgent, a person) may not read them, and reads what the service says to every
//! account ([`primary_only::published`]). A Mac or Windows node without such a service keeps both in
//! the home of the person who runs it, where its settings do not name them either.
//!
//! All three are one check in front of every route of the server ([`before_routes`]). The settings and
//! the certificate are read at each request, so pairing, and leaving the cluster, change a server that
//! is already running.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use axum::body::{Body, HttpBody as _};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use ragon_remote_node::node_account::Unsure;
use ragon_remote_node::primary_only::{self, Places, Said, certified};
pub use ragon_supervisor::followed_primary::{Installed, service_primary, service_primary_in};
use ragon_supervisor::followed_primary::{each_says, installed_now, usual_places};
use ragon_supervisor::node_state_folder;
pub use ragon_supervisor::node_state_folder::in_root as state_folder;
use serde_json::{Value, json};

use crate::node_sidecars;

/// How long one browse's answer is reused for the requests that follow it (memory only).
pub const FRESH: Duration = Duration::from_secs(5);

/// How long the answer with the role waits for the primary's name; a browse takes up to 2 s.
const NAME_WITHIN: Duration = Duration::from_secs(3);

/// This node's place in the installation, read as `NodeSettings.role()` reads it
/// (dreamference/node/node_settings.py): a pinned primary wins over `auth=primary`, and a missing,
/// unreadable or malformed file is a single node, so a broken file never turns a lone install's
/// page off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Single,
    Primary,
    /// The pinned primary's node id.
    Secondary(String),
    /// To be a node, and waiting for its primary (`NodeSettings.unpaired()`).
    Unpaired,
}

/// This machine's role: a node that its service paired follows the pinned primary, any other has
/// the role in `<home>/.config/dreamference/node-advertise.json`.
pub fn role(home: &Path) -> Role {
    role_beside(node_primary(home, installed), home)
}

fn role_beside(node: Option<String>, home: &Path) -> Role {
    node.map_or_else(|| settings_role(home), Role::Secondary)
}

/// The primary's id when this machine is a node without Python that serves its primary alone, as
/// [`primary_only::primary`] says it; empty when it is not known which. Asked at each request.
fn node_primary(home: &Path, installed: fn() -> Installed) -> Option<String> {
    // A test that says which system it runs on is not the node installed on the build host.
    #[cfg(test)]
    if crate::cli::says_its_system() {
        return None;
    }
    let without_python = cfg!(any(windows, target_os = "macos"));
    let primary = started_or_told(supervised(), installed, home, &usual_places(), without_python)?;
    say_unread(primary.as_ref().err());
    Some(primary.unwrap_or_default())
}

/// Whom the service that started this server follows, else what [`told`] finds. When it is not known which
/// service that was, all of them together decide as for a server that none started; when nothing is
/// known of any, not even whether there are others, it is not known.
fn started_or_told(
    supervised: Option<Result<PathBuf, Unsure>>, installed: fn() -> Installed, home: &Path, usual: &Places, without_python: bool,
) -> Option<Result<String, String>> {
    match supervised {
        Some(Ok(folder)) => primary_only::primary(&folder),
        Some(Err(Unsure::Unread(reason))) => Some(Err(reason)),
        Some(Err(several)) => told(Err(several), home, usual, without_python),
        None => told(installed(), home, usual, without_python),
    }
}

/// What a server that no service started learns of its node: from the installed service, which is
/// taken for the one with the `usual` places when this account may not look for it; of several, that it is closed
/// unless none of them is paired. Without a service, from from the `home` of the person who
/// runs a node here (`without_python`; elsewhere the settings say it).
fn told(installed: Installed, home: &Path, usual: &Places, without_python: bool) -> Option<Result<String, String>> {
    match installed {
        Ok(Some(places)) => primary_only::published(&places),
        Ok(None) if without_python => primary_only::primary(home),
        Ok(None) => None,
        Err(Unsure::Unread(_)) => primary_only::published(usual),
        Err(Unsure::Several { reason, nodes }) => {
            let open = each_says(nodes.as_deref(), |said| matches!(said, Said::Nobody | Said::Nothing));
            (!open).then_some(Err(reason))
        }
    }
}

/// Tells the log why the pin cannot be read, once for each reason.
fn say_unread(reason: Option<&String>) {
    static SAID: Mutex<Option<String>> = Mutex::new(None);
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    if said.as_ref() != reason {
        if let Some(reason) = reason {
            eprintln!("This machine is a node of a cluster, but {reason}. This server stays closed to other machines.");
        }
        *said = reason.cloned();
    }
}

/// [`service_folder`], looked up until it is known.
fn supervised() -> Option<Result<PathBuf, Unsure>> {
    static SUPERVISED: OnceLock<Option<PathBuf>> = OnceLock::new();
    if let Some(known) = SUPERVISED.get() {
        return known.clone().map(Ok);
    }
    let found = service_folder();
    if !matches!(found, Some(Err(_))) {
        let _ = SUPERVISED.set(found.clone().and_then(Result::ok));
    }
    found
}

/// The state folder of the supervisor whose sidecars have their data in `node_dir`: that of the
/// service that started this server; without one, the folder a service has there by default.
///
/// # Errors
/// A service started this server, and it is not known which.
pub(crate) fn state_folder_in(node_dir: &Path) -> Result<PathBuf, Unsure> {
    supervised().unwrap_or_else(|| Ok(node_dir.join("node")))
}

/// The state folder of the service that started this server; None for a server that no supervisor
/// started. The supervisor names it to its sidecars; one from before 0.9.12 names only the folder it is in.
fn service_folder() -> Option<Result<PathBuf, Unsure>> {
    let root = node_sidecars::node_dir_from(std::env::var_os(node_sidecars::NODE_DIR_VAR))?;
    Some(node_state_folder::judge(&root, node_state_folder::named(), true, installed))
}

fn settings_role(home: &Path) -> Role {
    let Ok(bytes) = std::fs::read(home.join(".config/dreamference/node-advertise.json")) else {
        return Role::Single;
    };
    let Ok(Value::Object(settings)) = serde_json::from_slice::<Value>(&bytes) else {
        return Role::Single;
    };
    if let Some(Value::String(id)) = settings.get("primary")
        && !id.is_empty()
    {
        return Role::Secondary(id.clone());
    }
    if settings.get("auth").and_then(Value::as_str) == Some("primary") {
        return Role::Primary;
    }
    let chosen = ["auth", "primary"].iter().any(|key| settings.get(*key).is_some_and(|value| !value.is_null()));
    if !chosen && settings.get("unpaired") == Some(&Value::Bool(true)) {
        return Role::Unpaired;
    }
    Role::Single
}

/// The primary's node id on a node that accepts only its primary: the settings or the key pinned at
/// pairing name one, and the certificate or the persistent pairing record is here. The same rule as `NodePrimaryOnly.primary`
/// (dreamference/node/node_primary_only.py). A Linux machine that `ragon-admin node add` paired has the
/// key and no role: it is closed to other machines, and its own person keeps the page.
/// A node paired before 0.9.12 has no certificate and stays as it was until it gets one (R57).
pub fn only_primary(home: &Path) -> Option<String> {
    only_primary_beside(node_primary(home, installed), home)
}

fn only_primary_beside(node: Option<String>, home: &Path) -> Option<String> {
    if node.is_some() {
        return node;
    }
    match settings_role(home) {
        Role::Secondary(primary) => (primary_only::pairing_kept(home) || certified(home)).then_some(primary),
        Role::Single | Role::Unpaired if cfg!(target_os = "linux") => {
            let primary = primary_only::primary(home)?;
            say_unread(primary.as_ref().err());
            Some(primary.unwrap_or_default())
        }
        Role::Single | Role::Unpaired | Role::Primary => None,
    }
}

/// `[features] node_pairing_v2` in the user's configuration file CONFIG: on unless the user turned it
/// off. No file or no such key is on; a file that is there and cannot be read or parsed may hold the
/// opt-out and is off, as is any value but `true` (`NodeSettings._on_unless_refused` says the same).
pub fn node_pairing_v2(config: &Path) -> bool {
    let text = match ragon_airgapped::read_file(config) {
        None => return true,
        Some(Ok(text)) => text,
        Some(Err(_)) => return false,
    };
    toml::from_str::<toml::Table>(&text).is_ok_and(|document| {
        document.get("features").is_none_or(|features| {
            features.as_table().is_some_and(|table| table.get("node_pairing_v2").is_none_or(|value| value.as_bool() == Some(true)))
        })
    })
}

/// What an unpaired node says, in the words of `dreamference/node/unpaired_node.py`.
const WAITS: &str = "This machine is a Ragon node that is not paired with a primary, so it serves no model and accepts no client.";
const ASK_HERE: &str = "To pair it, run `ragon-admin node request` on this machine and approve the request on the primary.";
const ADD_THERE: &str = "To pair it, run `ragon-admin node add <this machine's name or address>` on the primary.";

/// The one line an unpaired node answers with: what it is, and the command that pairs it. The
/// request from the node needs `ragon-admin` here (Linux) and `[features] node_pairing_v2`.
pub fn unpaired_line(home: &Path) -> String {
    let asks = cfg!(target_os = "linux") && node_pairing_v2(&home.join(".config/dreamference/config.toml"));
    format!("{WAITS} {}", if asks { ASK_HERE } else { ADD_THERE })
}

/// The primary's web origin, resolved by the launcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrimaryPage {
    pub url: String,
}

/// Finds the name a node advertises by its node id, now; `None` when it does not answer.
pub type Namer = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

static NAMER: OnceLock<Namer> = OnceLock::new();

/// Sets how the primary's name is found, as [`set_finder`] does its page; without it [`NODE_ROLE`]
/// gives the primary's short id alone.
pub fn set_namer(namer: Namer) {
    let _ = NAMER.set(namer);
}

/// Finds the primary's page by its node id, now; `None` when it does not answer.
pub type Finder = Arc<dyn Fn(&str) -> Option<PrimaryPage> + Send + Sync>;

static FINDER: OnceLock<Finder> = OnceLock::new();

/// Sets how the primary is found (the `ragon` binary: one network browse for its id). Once per
/// process; without it no primary is ever found.
pub fn set_finder(finder: Finder) {
    let _ = FINDER.set(finder);
}

/// Finds this machine's installed node service.
pub type InstalledFinder = Arc<dyn Fn() -> Installed + Send + Sync>;

static INSTALLED: OnceLock<InstalledFinder> = OnceLock::new();

/// Sets how the installed node service is found, for a server in a process of its own that must not
/// go by this machine's (tests/primary_only.rs). Once per process; without it this machine is asked.
pub fn set_installed(find: InstalledFinder) {
    let _ = INSTALLED.set(find);
}

fn installed() -> Installed {
    INSTALLED.get().map_or_else(installed_now, |find| find())
}

/// The primary's page now, or `None`. Runs the launcher's blocking discovery and verification.
pub fn find(node_id: &str) -> Option<PrimaryPage> {
    let page = FINDER.get().and_then(|finder| finder(node_id))?;
    page_base(&page.url).map(|url| PrimaryPage { url })
}

/// A base URL fit for a `Location`: `http(s)://` and an authority, nothing after it.
fn page_base(url: &str) -> Option<String> {
    let url = url.trim_end_matches('/');
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"))?;
    let clean = !rest.is_empty()
        && !rest.contains(['/', '?', '#', '@', '\\'])
        && rest.chars().all(|c| c.is_ascii_graphic());
    clean.then(|| url.to_string())
}

const NEW_LINK: &str = "This link cannot be used here. Ask an administrator for a new link.";

/// Whether nobody on the network can read what a browser sends to this origin: HTTPS, or this machine.
fn private_origin(url: &str) -> bool {
    url.starts_with("https://") || url.strip_prefix("http://").is_some_and(crate::admin::loopback_host)
}

/// The short display form of a node id, `node-<8 hex>` (as `NodeSettings.short_id`): never a host
/// name or an address.
pub fn short_id(node_id: &str) -> String {
    let id = node_id.trim();
    let hex = |part: &str, len: usize| part.len() == len && part.chars().all(|c| c.is_ascii_hexdigit());
    if let Some(rest) = id.strip_prefix("node-")
        && hex(rest, 8)
    {
        return format!("node-{}", rest.to_ascii_lowercase());
    }
    let parts: Vec<&str> = id.split('-').collect();
    if parts.len() == 5 && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, len)| hex(part, len)) {
        return format!("node-{}", parts[0].to_ascii_lowercase());
    }
    "node-unknown".to_string()
}

/// The one line `ragon web serve` says on a secondary, and `ragon web open|pair|status` there.
pub fn secondary_line(node_id: &str, page: Option<&PrimaryPage>) -> String {
    match page {
        Some(page) => format!(
            "This node is not the primary: Ragon's web UI is on the primary node, {}, at {}/ (this node only sends browsers there).",
            short_id(node_id),
            page.url
        ),
        None => format!(
            "This node is not the primary: Ragon's web UI is on the primary node, {}, which cannot be found on the network right now (this node only sends browsers there).",
            short_id(node_id)
        ),
    }
}

/// The plain line a browser gets when the primary cannot be found.
pub fn not_found_line(node_id: &str) -> String {
    let at_the_node = if cfg!(target_os = "linux") {
        " If it stays away, `ragon-admin node emergency status` at this node shows what to do."
    } else {
        ""
    };
    format!(
        "Ragon's web UI is on the primary node, {}, and it cannot be found on the network right now. Try again once it is back.{at_the_node}",
        short_id(node_id)
    )
}

/// The redirect for one request: the primary's page at the same path. The query is dropped (it may
/// carry a one-time code meant for this node) and so is everything the request says about hosts:
/// the target comes from the primary's advertisement alone.
pub fn location(page: &PrimaryPage, path: &str) -> String {
    let path = if path.starts_with('/') && !path.starts_with("//") { path } else { "/" };
    format!("{}{path}", page.url)
}

/// One browse: the primary it asked for, when, and its page if it answered.
type Browse = (String, Instant, Option<PrimaryPage>);

/// How a server knows its primary: the home whose settings it reads, and the last browse.
#[derive(Default)]
pub struct Primary {
    home: OnceLock<PathBuf>,
    node_id: OnceLock<PathBuf>,
    /// Another way than this machine's to find the installed node.
    installed: OnceLock<fn() -> Installed>,
    last: tokio::sync::Mutex<Option<Browse>>,
    /// The last look for the primary's name, as `last` for its page.
    named: tokio::sync::Mutex<Option<(String, Instant, Option<String>)>>,
    said: AtomicBool,
    no_accounts: AtomicBool,
}

/// What a Mac without a primary answers where a person would sign in, and what its commands say.
pub(crate) const NO_ACCOUNTS: &str = "Nobody can sign in to this web UI, because this Mac keeps no accounts: use `ragon` in a terminal, or pair this Mac with a primary and open the web UI there.";

impl Primary {
    /// This server has no accounts service to sign a person in through: while the machine has no
    /// primary, its page and its sign-in answer [`NO_ACCOUNTS`]. Everything else is served.
    pub(crate) fn keep_no_accounts(&self) {
        self.no_accounts.store(true, Ordering::Relaxed);
    }

    /// Whether nobody can sign in here: [`Primary::keep_no_accounts`], and the machine has no
    /// primary now. Read now: a Mac that is paired later sends its people there.
    pub(crate) fn alone_without_accounts(&self) -> bool {
        self.no_accounts.load(Ordering::Relaxed) && matches!(self.role(), Role::Single | Role::Primary)
    }

    /// Names the home whose settings and certificate say what this server serves. Without it (a
    /// server made by a test) this is a single node.
    pub fn follow(&self, home: &Path) {
        let _ = self.home.set(home.to_path_buf());
    }

    /// [`Primary::follow`] on a machine whose installed node is the one `installed` finds.
    pub fn follow_beside(&self, home: &Path, installed: fn() -> Installed) {
        let _ = self.installed.set(installed);
        self.follow(home);
    }

    /// Follow an isolated node whose identity file is independent of the installed node.
    pub fn follow_with_node_id(&self, home: &Path, node_id: PathBuf) {
        let _ = self.node_id.set(node_id);
        self.follow_beside(home, || Ok(None));
    }

    fn node_id_file(&self, home: &Path) -> Option<PathBuf> {
        self.node_id.get().cloned().or_else(|| crate::bound_sign_in::node_id_file(home))
    }

    fn node_primary(&self, home: &Path) -> Option<String> {
        node_primary(home, self.installed.get().copied().unwrap_or(installed))
    }

    /// This machine's place in the installation, read now.
    fn role(&self) -> Role {
        self.home.get().map_or(Role::Single, |home| role_beside(self.node_primary(home), home))
    }

    /// The primary that answers on this machine's loopback, read now; None for a server that was told
    /// no home.
    pub(crate) fn here(&self, codex_home: &Path) -> Option<crate::bound_sign_in::Here> {
        let home = self.home.get()?;
        crate::bound_sign_in::Here::of(&self.role(), home, codex_home, self.node_id_file(home).as_deref())
    }

    /// The authority this machine answers for ([`crate::bound_sign_in::authority_named`]), read now.
    pub(crate) fn authority(&self, machine: &[u8]) -> Option<String> {
        crate::bound_sign_in::authority_named(self.home.get().map(PathBuf::as_path), machine)
    }

    /// Whether this machine is a node, also one whose id cannot be read.
    pub(crate) fn is_node(&self) -> bool {
        let id = self.home.get().and_then(|home| self.node_id_file(home));
        self.role() != Role::Single || id.is_some_and(|file| file.symlink_metadata().is_ok())
    }

    /// The primary's id while this machine accepts only it ([`only_primary`]), read now.
    pub fn closed(&self) -> Option<String> {
        let home = self.home.get()?;
        let primary = only_primary_beside(self.node_primary(home), home)?;
        if !self.said.swap(true, Ordering::Relaxed) {
            eprintln!("This machine is a node of the cluster of {}: this server is closed to other machines.", short_id(&primary));
        }
        Some(primary)
    }

    /// Whether an open tab must end: this machine accepts only its primary, or waits for one. A tab
    /// of this machine itself (`here`) goes on where the machine keeps its own page ([`only_primary`]).
    pub fn ends_tabs(&self, here: bool) -> bool {
        match self.role() {
            Role::Unpaired => true,
            Role::Secondary(_) => self.closed().is_some(),
            Role::Single | Role::Primary => !here && self.closed().is_some(),
        }
    }

    /// What [`NODE_ROLE`] answers. A node that waits for its primary counts as single, as in
    /// `NodeSettings.role()`.
    pub(crate) async fn told_role(&self) -> Response {
        let body = match self.role() {
            Role::Single | Role::Unpaired => json!({ "role": "single" }),
            Role::Primary => json!({ "role": "primary" }),
            Role::Secondary(id) => {
                let mut body = json!({ "role": "secondary", "primary_id": short_id(&id) });
                // The bridge gives up after 5 s, and the role is worth more to it than the name.
                if let Ok(Some(name)) = tokio::time::timeout(NAME_WITHIN, self.name(&id)).await {
                    body["primary_name"] = json!(name);
                }
                body
            }
        };
        let mut response = plain(StatusCode::OK, &body.to_string());
        response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        response
    }

    /// What a machine that waits for its primary answers.
    fn waits(&self) -> Response {
        let line = self.home.get().map_or_else(|| WAITS.to_string(), |home| unpaired_line(home));
        plain(StatusCode::SERVICE_UNAVAILABLE, &line)
    }

    /// The name the primary `id` advertises: one look at a time, its answer reused for [`FRESH`].
    async fn name(&self, id: &str) -> Option<String> {
        let mut named = self.named.lock().await;
        if let Some((asked, at, name)) = named.as_ref()
            && asked == id
            && at.elapsed() < FRESH
        {
            return name.clone();
        }
        let namer = NAMER.get()?.clone();
        let asked = id.to_string();
        let found = tokio::task::spawn_blocking(move || namer(&asked)).await.ok().flatten();
        let name = found.as_deref().and_then(ragon_node_locator::clean_display_node_name);
        *named = Some((id.to_string(), Instant::now(), name.clone()));
        name
    }

    /// The page of the primary `id`: one browse at a time, its answer reused for [`FRESH`].
    async fn page(&self, id: &str) -> Option<PrimaryPage> {
        let mut last = self.last.lock().await;
        if let Some((asked, at, page)) = last.as_ref()
            && asked == id
            && at.elapsed() < FRESH
        {
            return page.clone();
        }
        let asked = id.to_string();
        let page = tokio::task::spawn_blocking(move || find(&asked)).await.ok().flatten();
        *last = Some((id.to_string(), Instant::now(), page.clone()));
        page
    }
}

fn plain(status: StatusCode, line: &str) -> Response {
    let mut response = Response::new(Body::from(format!("{line}\n")));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

/// This node's role, for the Signal bridge: its system account cannot read the home (BRIDGES_ON_PRIMARY §2.1).
pub const NODE_ROLE: &str = "/api/node/role";

/// The code of a refusal by a node that accepts only its primary, as its model port gives it
/// (`PRIMARY_ONLY_CODE`, dreamference/vllm_server/model_gate_service.py).
pub const PRIMARY_ONLY_CODE: &str = "primary_only";

/// Whether a request is a browser opening a page, which may be sent on. A program's call is not:
/// following a redirect it would send its credential to another address.
fn asks_for_a_page(request: &Request<Body>) -> bool {
    let path = request.uri().path();
    let html = request.headers().get_all(header::ACCEPT).iter().any(|value| value.to_str().is_ok_and(|text| text.contains("text/html")));
    let program = path == "/healthz" || path == "/ws" || ["/ws/", "/api/", "/ragon/", "/oauth/"].iter().any(|api| path.starts_with(api));
    // The one page among them: the sign-in page a program opens in the browser.
    let program = program && path != "/oauth/authorize";
    html && !program && matches!(*request.method(), Method::GET | Method::HEAD)
}

/// Whether a request is more than a read. A redirect keeps its method and its body, whatever is in it, so a
/// GET or a HEAD is a read only when it is known here that no body follows (tracker #4306).
fn sends(request: &Request<Body>) -> bool {
    !matches!(*request.method(), Method::GET | Method::HEAD) || !request.body().is_end_stream()
}

/// Whether a request signs somebody in or out: it carries a password, a code or a token. The pages where
/// a person does that are reads, and are the primary's like every other page; a read that brings the code
/// itself is a sign-in ([`brings_a_code`]).
fn signs_in(request: &Request<Body>) -> bool {
    let path = request.uri().path();
    path.starts_with("/api/auth/")
        || brings_a_code(request)
        || sends(request)
            && (["/login", "/signin", "/device", "/pair", "/api/sync/pair"].contains(&path) || ["/auth/", "/oauth/"].iter().any(|routes| path.starts_with(routes)))
}

/// Whether a request, whatever its method, is one of the reads that take a sign-in's code from their
/// query: `/login` with a query (a phone bridge's or the app's one-time code; the bare page has none), and
/// the addresses a provider sends the browser back to, which are no pages at all.
fn brings_a_code(request: &Request<Body>) -> bool {
    match request.uri().path() {
        "/login" => request.uri().query().is_some_and(|query| !query.is_empty()),
        "/auth/enterprise/callback" | crate::forge::OAUTH_CALLBACK => true,
        _ => false,
    }
}

/// Whether a request, whatever it accepts, would be answered with a sign-in page or handed to the
/// accounts service: what a Mac that keeps no accounts refuses. `/login` with the desktop app's header
/// or a bridge's `bridge=1` is one of this machine's own programs, and the node's certificate is a file.
fn needs_accounts(request: &Request<Body>) -> bool {
    let path = request.uri().path();
    match path {
        "/" | "/index.html" | "/account" | "/status" | "/signin" | "/device" | "/codex/device" | "/invite" => true,
        "/login" => {
            !request.headers().contains_key(crate::auth::APP_HEADER)
                && !request.uri().query().is_some_and(|query| query.split('&').any(|pair| pair == "bridge=1"))
        }
        "/ragon/v1/ca.pem" => false,
        _ => {
            path.starts_with("/api/auth/") && sends(request)
                || ["/oauth/", "/ragon/v1/", "/auth/enterprise/"].iter().any(|routes| path.starts_with(routes))
        }
    }
}

/// Refuses a call that this node neither serves nor hands on, naming the primary: a program's on a node
/// that accepts only its primary (R59), a sign-in, and what would cross the network in the clear.
async fn refuse(primary: &Primary, id: &str) -> Response {
    let name = primary.page(id).await.map_or_else(|| short_id(id), |page| page.url);
    let message = format!(
        "This machine is a node of a Ragon cluster and serves only its primary, {name}. Use {name} instead: update Ragon on this computer, or set its address to that of {name}."
    );
    let body = json!({ "type": "error", "error": { "message": message, "type": "permission_error", "code": PRIMARY_ONLY_CODE, "param": null } });
    let mut response = plain(StatusCode::FORBIDDEN, &body.to_string());
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// In front of every route of the server. A node that is not paired says so and serves nothing, the
/// public page included. A secondary serves the [`kept`] paths alone, refuses a sign-in and sends the
/// rest to its primary. Once it holds the cluster's certificate it serves nothing to another machine,
/// signed in or not, and the kept paths to its own programs only. A machine that `node add` paired
/// has no role: it serves its own person as before, and nobody else.
pub(crate) async fn before_routes(State(server): State<Arc<crate::server::Server>>, request: Request<Body>, next: Next) -> Response {
    if request.extensions().get::<crate::public::FromPublic>().is_some() {
        return before_public(State(server), request, next).await;
    }
    let primary = &server.primary;
    let peer = request.extensions().get::<ConnectInfo<std::net::SocketAddr>>().map(|info| info.0.ip());
    let interface = request.extensions().get::<crate::admin::Interface>().copied();
    let here = server.local_to_node(peer, interface, request.headers());
    let id = match primary.role() {
        Role::Secondary(id) => id,
        Role::Unpaired => return primary.waits(),
        Role::Single | Role::Primary => match primary.closed() {
            Some(id) if !here => return refuse(primary, &id).await,
            _ if primary.alone_without_accounts() && (asks_for_a_page(&request) || needs_accounts(&request)) =>
            {
                return plain(StatusCode::FORBIDDEN, NO_ACCOUNTS);
            }
            _ => return next.run(request).await,
        },
    };
    let path = request.uri().path();
    // The accounts are on the primary, so a bridge of this machine is told without its credential what
    // every refusal and redirect below says to anybody.
    if path == NODE_ROLE && here && request.method() == Method::GET {
        return primary.told_role().await;
    }
    let closed = primary.closed().is_some();
    if kept(path) && (!closed || here) {
        return next.run(request).await;
    }
    // The secret and the new password of an invite or reset: a redirect would keep the method and send
    // them on, perhaps in the clear, so they stop here, whatever is known of the primary.
    if path == "/api/auth/invite" || path.starts_with("/api/auth/invite/") {
        return plain(StatusCode::FORBIDDEN, NEW_LINK);
    }
    if signs_in(&request) || (closed && !asks_for_a_page(&request)) {
        return refuse(primary, &id).await;
    }
    answer(primary, &id, path, request.uri().query(), sends(&request)).await
}

/// The same in front of the whole public page, its sign-in included. That page ends with the restart;
/// until then the internet learns no address of the cluster.
pub(crate) async fn before_public(State(server): State<Arc<crate::server::Server>>, request: Request<Body>, next: Next) -> Response {
    match server.primary.role() {
        Role::Secondary(_) => plain(StatusCode::SERVICE_UNAVAILABLE, "Ragon's web UI is not served here."),
        Role::Unpaired => server.primary.waits(),
        Role::Single | Role::Primary if server.primary.closed().is_some() => plain(StatusCode::FORBIDDEN, "Ragon's web UI is not served here."),
        Role::Single | Role::Primary if server.primary.alone_without_accounts() => plain(StatusCode::FORBIDDEN, NO_ACCOUNTS),
        Role::Single | Role::Primary => next.run(request).await,
    }
}

async fn answer(primary: &Primary, id: &str, path: &str, query: Option<&str>, sends: bool) -> Response {
    let Some(page) = primary.page(id).await else {
        return plain(StatusCode::SERVICE_UNAVAILABLE, &not_found_line(id));
    };
    // The page of an invite or reset link: a one-time secret and a new password. Not over the network in
    // the clear; and the secret of an old link is in its query, which is not handed on.
    if path == "/invite" && (query.is_some() || !private_origin(&page.url)) {
        return plain(StatusCode::FORBIDDEN, NEW_LINK);
    }
    if sends && !private_origin(&page.url) {
        return refuse(primary, id).await;
    }
    let target = location(&page, path);
    let Ok(value) = HeaderValue::from_str(&target) else {
        return plain(StatusCode::SERVICE_UNAVAILABLE, &not_found_line(id));
    };
    // 307: temporary, so no browser keeps this node as moved for good when the primary moves.
    let mut response = plain(StatusCode::TEMPORARY_REDIRECT, &format!("Ragon's web UI is on the primary node: {target}"));
    response.headers_mut().insert(header::LOCATION, value);
    response
}

/// The paths a secondary still serves: the automations API the primary dispatches work through
/// (only to this machine itself once the node accepts only its primary).
pub fn kept(path: &str) -> bool {
    path == "/api/automations" || path.starts_with("/api/automations/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ragon_remote_node::cluster_certificate::{self, NODE_FILE, TRUST_FILE};
    use ragon_remote_node::node_account::FoundNode;

    fn home_with(text: Option<&str>) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        if let Some(text) = text {
            let dir = home.path().join(".config/dreamference");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("node-advertise.json"), text).unwrap();
        }
        home
    }

    #[test]
    fn the_services_folder_is_found_whatever_its_name() {
        let root = Path::new("/srv/ragon");
        let (one, other, elsewhere) = (root.join("node"), root.join("other-node"), PathBuf::from("/elsewhere/node"));
        let found = |installed: Installed| state_folder(root, installed);
        let only = |state: &PathBuf| found(Ok(Some(Places::only(state))));
        assert_eq!(only(&other), Ok(other.clone()));
        assert_eq!(found(Ok(None)), Ok(one.clone()));
        assert_eq!(only(&elsewhere), Ok(one.clone()), "not the service that started this server");
        let several = |nodes: Option<[&PathBuf; 2]>| {
            let node = |state: &PathBuf| FoundNode { name: "a".into(), program: "/x/ragon".into(), state: state.clone() };
            Unsure::Several { reason: "two".into(), nodes: nodes.map(|nodes| nodes.map(node).to_vec()) }
        };
        assert_eq!(found(Err(several(Some([&elsewhere, &other])))), Ok(other.clone()), "one of two services");
        // Tracker #2182: the folder `node` was taken, which may be the other service's.
        for unsure in [several(Some([&one, &other])), several(None), Unsure::Unread("closed".into())] {
            assert_eq!(found(Err(unsure.clone())), Err(unsure));
        }
    }

    /// Tracker #2182: whom a server follows whose service is not known, beside a folder `node` that says one
    /// is paired, or that nobody is.
    #[test]
    fn a_server_of_an_unknown_service_does_not_go_by_the_usual_folder() {
        let (root, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for usual in [Holds::Nobody, Holds::Primary] {
            let nodes = vec![service(root.path(), "node", usual), service(root.path(), "two", Holds::Nobody)];
            let places = Places::only(&nodes[0].state);
            let follows = |unsure| started_or_told(Some(Err(unsure)), || panic!("looked up already"), home.path(), &places, true);
            let closed = |found: &Option<Result<String, String>>| matches!(found, Some(Err(_)));
            for unsure in [Unsure::Unread("closed".into()), Unsure::Several { reason: "closed".into(), nodes: None }] {
                assert!(closed(&follows(unsure.clone())), "{unsure:?}, {usual:?}");
            }
            let two = follows(Unsure::Several { reason: "two".into(), nodes: Some(nodes) });
            assert_eq!(closed(&two), matches!(usual, Holds::Primary), "open only when both follow nobody: {two:?}");
        }
    }

    /// Tracker #1744: the service names its primary while a shell asks for it. The shell finds that, or
    /// nothing yet; never that the node follows nobody.
    #[test]
    fn a_service_that_speaks_while_it_is_asked_is_not_taken_for_one_that_follows_nobody() {
        let state = tempfile::tempdir().unwrap();
        let (places, file) = (Places::only(state.path()), state.path().join(primary_only::FACT_FILE));
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let (published, first) = std::sync::mpsc::channel();
            let (sampled, resume) = std::sync::mpsc::channel();
            let (done, places, file) = (&done, &places, &file);
            scope.spawn(move || {
                let name = Ok("node-7c1e0c7a".into());
                primary_only::publish(places, Some(&name)).unwrap();
                published.send(()).unwrap();
                // Keep the first published fact until the reader has sampled it.
                if resume.recv().is_err() {
                    return;
                }
                // Where a file that is being read cannot be replaced or removed, the next turn does it.
                while !done.load(Ordering::Relaxed) {
                    let _ = std::fs::remove_file(file);
                    let _ = primary_only::publish(places, Some(&name));
                }
            });
            first.recv().unwrap();
            let read = || service_primary_in(Ok(Some(places.clone())), places);
            let initial = read();
            sampled.send(()).unwrap();
            let until = Instant::now() + Duration::from_secs(2);
            let mut found = std::collections::BTreeSet::new();
            while Instant::now() < until {
                found.insert(read());
            }
            done.store(true, Ordering::Relaxed);
            assert_eq!(initial, Some(Some("node-7c1e0c7a".into())));
            assert!(found.iter().all(|says| matches!(says, Some(Some(_)))), "None: follows nobody: {found:?}");
        });
    }

    /// Tracker #1744.
    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_that_is_not_there_says_nothing() {
        let state = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(state.path().join("gone"), state.path().join(primary_only::FACT_FILE)).unwrap();
        let places = Places::only(state.path());
        for installed in [Ok(Some(places.clone())), Err(Unsure::Unread("closed".into()))] {
            assert_eq!(service_primary_in(installed, &places), Some(Some(String::new())));
        }
    }

    const OFFICE: &str = "node-7c1e0c7a";

    /// What stands in the folder of a service.
    #[derive(Clone, Copy, Debug)]
    enum Holds {
        Primary,
        Nobody,
        Damaged,
        /// The service has not said anything, and runs a program of this release; empty: nothing says which.
        Nothing(&'static str),
        /// The same, beside a pin.
        Pinned(&'static str),
        /// Not even the folder.
        NoFolder,
    }

    /// A service `name` in `root`, with the program and the record that Ragon's installer puts there.
    fn service(root: &Path, name: &str, holds: Holds) -> FoundNode {
        let (installed, state) = (root.join(format!("{name}-program")), root.join(name));
        let node = FoundNode { name: name.into(), program: installed.join("current/bin/ragon.exe"), state };
        if matches!(holds, Holds::NoFolder) {
            return node;
        }
        std::fs::create_dir_all(&node.state).unwrap();
        std::fs::create_dir_all(&installed).unwrap();
        let publish = |primary| primary_only::publish(&Places::only(&node.state), primary).unwrap();
        match holds {
            Holds::Primary => publish(Some(&Ok(OFFICE.into()))),
            Holds::Nobody => publish(None),
            Holds::Damaged => std::fs::write(node.state.join(primary_only::FACT_FILE), "{").unwrap(),
            Holds::Nothing("") | Holds::NoFolder => {}
            Holds::Nothing(tag) | Holds::Pinned(tag) => {
                std::fs::write(installed.join("node-install"), format!("tag={tag}\r\nservice={name}\r\n")).unwrap();
            }
        }
        if let Holds::Pinned(_) = holds {
            let pin = ragon_remote_node::primary_pin::path(&node.state);
            std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
            std::fs::write(&pin, "Primary-Node: node-7c1e0c7a\nkey").unwrap();
        }
        node
    }

    /// Tracker #1744: what the search for the service finds, and what each service says, decide whom a shell and
    /// a web server take this machine to follow. The words: a primary's id, "nobody", "not known".
    #[test]
    fn only_a_machine_whose_every_service_follows_nobody_follows_nobody() {
        use Holds::{Damaged, NoFolder, Nobody, Nothing, Pinned, Primary};
        let word = |found: Option<Result<String, String>>| match found {
            None => "nobody".to_string(),
            Some(Ok(id)) if !id.is_empty() => id,
            Some(_) => "not known".to_string(),
        };
        let answers = |installed: Installed, usual: &Places| {
            let home = tempfile::tempdir().unwrap();
            let shell = service_primary_in(installed.clone(), usual).flatten().map(Ok);
            (word(shell), word(told(installed, home.path(), usual, true)))
        };
        let (old, new, unknown) = (Nothing("v0.9.11"), Nothing("v0.9.12"), Nothing(""));
        let (nobody, closed, silent) = (("nobody", "nobody"), ("not known", "not known"), ("not known", "nobody"));
        let mut wrong = Vec::new();
        let mut check = |case: String, found: (String, String), wanted: (&str, &str)| {
            if (found.0.as_str(), found.1.as_str()) != wanted {
                wrong.push(format!("{case}: {found:?}, not {wanted:?}"));
            }
        };

        for (holds, one, unread) in [
            (Primary, (OFFICE, OFFICE), (OFFICE, OFFICE)),
            (Nobody, nobody, nobody),
            (Damaged, closed, closed),
            (new, silent, silent),
            (Nothing("v0.9.12-rc.1"), silent, silent),
            (unknown, silent, silent),
            // An account that may not look for the service does not know its program either.
            (old, nobody, silent),
            (Nothing("v0.9.9.2"), nobody, silent),
            (Pinned("v0.9.11"), silent, silent),
            (NoFolder, silent, nobody),
        ] {
            let root = tempfile::tempdir().unwrap();
            let node = service(root.path(), "node", holds);
            let places = Places::only(&node.state);
            check(format!("one, {holds:?}"), answers(Ok(Some(places.clone().run_by(&node.program))), &places), one);
            check(format!("may not look, {holds:?}"), answers(Err(Unsure::Unread("closed".into())), &places), unread);
            check(format!("no service, {holds:?}"), answers(Ok(None), &places), nobody);
        }

        for (first, second, wanted) in [
            (Nobody, Nobody, nobody),
            (Nobody, old, nobody),
            (old, old, nobody),
            (Nobody, Primary, closed),
            (old, Primary, closed),
            (Primary, Primary, closed),
            (Nobody, Damaged, closed),
            (Nobody, new, silent),
            (Nobody, unknown, silent),
            (Nobody, Pinned("v0.9.11"), silent),
            (Nobody, NoFolder, silent),
        ] {
            for turned in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (one, other) = if turned { (second, first) } else { (first, second) };
                // The usual service is the first one.
                let nodes = vec![service(root.path(), "node", one), service(root.path(), "custom", other)];
                let usual = Places::only(&nodes[0].state);
                let several = Err(Unsure::Several { reason: "two nodes are installed".into(), nodes: Some(nodes) });
                check(format!("two, {one:?} and {other:?}"), answers(several, &usual), wanted);
            }
        }
        let root = tempfile::tempdir().unwrap();
        let usual = Places::only(&service(root.path(), "node", Nobody).state);
        let unclear = Err(Unsure::Several { reason: "a service does not say where its folder is".into(), nodes: None });
        check("one of them is unclear".into(), answers(unclear, &usual), closed);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn a_server_that_no_service_started_learns_whom_its_node_follows() {
        let (home, state, usual) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let learns = |installed: Installed, without_python| told(installed, home.path(), &Places::only(usual.path()), without_python);
        let service = || Ok(Some(Places::only(state.path())));
        assert_eq!(learns(service(), true), None, "a service from before it said so");
        primary_only::publish(&Places::only(state.path()), Some(&Ok("node-7c1e0c7a".into()))).unwrap();
        assert_eq!(learns(service(), true), Some(Ok("node-7c1e0c7a".into())));
        // Which service is installed cannot be found out: the usual one is asked.
        let unknown = || Err(Unsure::Unread("closed".into()));
        assert_eq!(learns(unknown(), true), None);
        primary_only::publish(&Places::only(usual.path()), Some(&Ok("node-0c7a7c1e".into()))).unwrap();
        assert_eq!(learns(unknown(), true), Some(Ok("node-0c7a7c1e".into())));
        assert_eq!(learns(Ok(None), true), None, "no node is installed");

        // The node of the person who runs it: a pin and a certificate in that home.
        let pin = ragon_remote_node::primary_pin::path(home.path());
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, "Primary-Node: node-7c1e0c7a\nkey").unwrap();
        assert_eq!(learns(Ok(None), true), None, "without a certificate it is open");
        let folder = cluster_certificate::directory(home.path());
        std::fs::create_dir_all(&folder).unwrap();
        [NODE_FILE, TRUST_FILE].iter().for_each(|name| std::fs::write(folder.join(name), "x").unwrap());
        assert_eq!(learns(Ok(None), true), Some(Ok("node-7c1e0c7a".into())));
        assert_eq!(learns(Ok(None), false), None, "a Linux node's settings say it");
        primary_only::publish(&Places::only(state.path()), None).unwrap();
        assert_eq!(learns(service(), true), None, "the installed service decides, not what is left in a home");
    }

    #[test]
    fn the_role_is_read_as_the_python_reader_reads_it() {
        let id = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        assert_eq!(role(home_with(None).path()), Role::Single);
        assert_eq!(role(home_with(Some("not json")).path()), Role::Single);
        assert_eq!(role(home_with(Some("[1]")).path()), Role::Single);
        assert_eq!(role(home_with(Some(r#"{"advertise": true}"#)).path()), Role::Single);
        assert_eq!(role(home_with(Some(r#"{"auth": "primary"}"#)).path()), Role::Primary);
        assert_eq!(role(home_with(Some(&format!(r#"{{"primary": "{id}"}}"#))).path()), Role::Secondary(id.into()));
        // The pin wins over auth=primary; an empty pin is no pin.
        assert_eq!(role(home_with(Some(&format!(r#"{{"auth": "primary", "primary": "{id}"}}"#))).path()), Role::Secondary(id.into()));
        assert_eq!(role(home_with(Some(r#"{"auth": "primary", "primary": ""}"#)).path()), Role::Primary);
        assert_eq!(role(home_with(Some(r#"{"primary": 5}"#)).path()), Role::Single);
        // Waiting for a primary: any role, also one that cannot be read, ends it.
        assert_eq!(role(home_with(Some(r#"{"unpaired": true, "auth": null}"#)).path()), Role::Unpaired);
        assert_eq!(role(home_with(Some(r#"{"unpaired": true, "auth": "primary"}"#)).path()), Role::Primary);
        assert_eq!(role(home_with(Some(&format!(r#"{{"unpaired": true, "primary": "{id}"}}"#))).path()), Role::Secondary(id.into()));
        for text in [r#"{"unpaired": "yes"}"#, r#"{"unpaired": false}"#, r#"{"unpaired": true, "primary": 5}"#] {
            assert_eq!(role(home_with(Some(text)).path()), Role::Single, "{text}");
        }
    }

    #[test]
    fn a_node_accepts_only_its_primary_once_it_holds_the_clusters_certificate() {
        let pinned = home_with(Some(r#"{"primary": "node-7c1e0c7a"}"#));
        let hold = |home: &Path, name: &str| {
            let folder = cluster_certificate::directory(home);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(name), "x").unwrap();
        };
        assert_eq!(only_primary(pinned.path()), None);
        hold(pinned.path(), NODE_FILE);
        assert_eq!(only_primary(pinned.path()), None, "a certificate without the trust is half a pairing");
        hold(pinned.path(), TRUST_FILE);
        assert_eq!(only_primary(pinned.path()).as_deref(), Some("node-7c1e0c7a"));
        // A primary and a single box hold certificates of the cluster too, and stay open.
        for settings in [Some(r#"{"auth": "primary"}"#), Some(r#"{"advertise": true}"#), None] {
            let home = home_with(settings);
            hold(home.path(), NODE_FILE);
            hold(home.path(), TRUST_FILE);
            assert_eq!(only_primary(home.path()), None, "{settings:?}");
        }
    }

    #[test]
    fn the_redirect_keeps_the_path_and_drops_everything_else() {
        let page = PrimaryPage { url: "http://192.0.2.7:3100".into() };
        assert_eq!(location(&page, "/pair"), "http://192.0.2.7:3100/pair");
        assert_eq!(location(&page, "/"), "http://192.0.2.7:3100/");
        // A scheme-relative path could name another host: it becomes the root.
        assert_eq!(location(&page, "//evil.example/x"), "http://192.0.2.7:3100/");
        assert_eq!(location(&page, ""), "http://192.0.2.7:3100/");
        assert_eq!(page_base("http://192.0.2.7:3100/").as_deref(), Some("http://192.0.2.7:3100"));
        assert_eq!(page_base("http://[fe80::1%25eth0]:3100").as_deref(), Some("http://[fe80::1%25eth0]:3100"));
        assert_eq!(page_base("http://user@host:3100"), None);
        assert_eq!(page_base("http://host:3100/x"), None);
        assert_eq!(page_base("javascript:alert(1)"), None);
    }

    #[test]
    fn lines_name_the_primary_by_its_short_id_only() {
        let id = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        assert_eq!(short_id(id), "node-7c1e0c7a");
        assert_eq!(short_id("node-7C1E0C7A"), "node-7c1e0c7a");
        assert_eq!(short_id("host.local"), "node-unknown");
        let found = secondary_line(id, Some(&PrimaryPage { url: "http://192.0.2.7:3100".into() }));
        assert!(found.contains("node-7c1e0c7a") && found.contains("http://192.0.2.7:3100/"), "{found}");
        assert!(secondary_line(id, None).contains("cannot be found"));
        assert_eq!(not_found_line(id).lines().count(), 1);
    }

    #[test]
    fn only_the_automations_api_is_kept() {
        assert!(kept("/api/automations") && kept("/api/automations/runs/1"));
        for path in ["/", "/api/automationsx", "/api/threads", "/healthz", "/pair", "/api", "/api/automations/../x"] {
            assert_eq!(kept(path), path.starts_with("/api/automations/"), "{path}");
        }
    }
}
