//! Admin mode's routes on the primary: `/api/admin/*` (ADMIN_UI §3, §4.1, §10; row A14).
//!
//! This is the auth boundary of Admin mode. Every request passes the same checks, in this order,
//! and a request that fails the first group is answered exactly as a path that does not exist (a
//! 404 with the text of every other unknown path), so the section stays hidden (§3.1):
//!
//! 1. the credential: only a signed-in user's Bearer token, checked with the accounts service on
//!    every request (the role is read live, §3.2), or, with accounts off, the node's own session
//!    at the node itself (§3.4). The device cookie, the owner token, an ordinary API key, a
//!    service or `forwarder` account, the phone bridges and Ragon's own tools are refused (§3.3);
//! 2. then `Origin` (§10.1), the JSON content type, the message against the catalogue
//!    (`policy.json` `adminActions`), the nonce (§10.2), the resolved risk and step-up (§3.5), the
//!    node's change lock (§5.2), and finally the runner.
//!
//! One audit line is written for every request of an identified caller, refusals included (§10.4).
//! The parts other rows own (the runner, step-up, admin API keys, the node list, the account
//! directory) are traits in `seams.rs`, refused or "not available yet" until their rows land.

pub mod alerts;
pub mod ask;
mod arrival;
mod audit;
pub mod hop;
pub mod jobs;
pub mod key_actions;
pub mod keys;
mod lock;
pub mod placement;
pub mod registry;
pub mod openapi;
mod rest;
mod rest_adapters;
mod surfaces;
mod discovery;
mod wire_json;
pub mod runtime;
mod seams;
mod text;
pub mod warm_worker;

use std::net::IpAddr;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::extract::Query;
use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::any;
use serde_json::Value;
use serde_json::json;

pub use arrival::Interface;
pub use arrival::Reach;
pub use arrival::classify;
pub use audit::AuditFile;
pub use audit::AuditSink;
pub use audit::SECRET;
pub use jobs::BundleDownload;
pub use jobs::BundleError;
pub use jobs::JobBoard;
pub use keys::KeyRecord;
pub use keys::KeyStore;
pub use keys::MintError;
pub use jobs::JobError;
pub use jobs::NO_CANCEL;
pub use jobs::LogChunk;
pub use lock::Clock;
pub use seams::Boxed;
pub use seams::Directory;
pub use seams::Fleet;
pub use seams::Keys;
pub use seams::NodeInfo;
pub use seams::RunAnswer;
pub use seams::RunRequest;
pub use seams::SoleNode;
pub use seams::Runner;
pub use seams::StepUp;
pub use seams::StepUpFail;

use crate::policy::AdminLists;
use crate::server::Server;
use crate::server::header_str;
use crate::web_login;

/// The largest body an admin request may carry (uploads of the catalogue's `upload:` kinds).
const BODY_CAP: usize = 8 * 1024 * 1024;
/// The risk classes, lowest first.
const RISKS: [&str; 4] = ["read", "change", "risky", "danger"];
/// Words in a User-Agent that name one of Ragon's own tools.
const TOOL_AGENTS: [&str; 6] = ["ragon-search", "ragon-fetch", "ragon-code", "ragon-docs", "ragon-tool", "codex"];

/// The parts of the routes that other rows fill in (see `seams.rs`).
#[derive(Clone)]
pub struct Parts {
    pub runner: Arc<dyn Runner>,
    pub step_up: Arc<dyn StepUp>,
    pub fleet: Arc<dyn Fleet>,
    pub keys: Arc<dyn Keys>,
    pub directory: Arc<dyn Directory>,
    pub audit: Arc<dyn AuditSink>,
    /// Where the Ask Ragon box reaches the node's own model: its gate on loopback (`ask::MODEL_ADDR`).
    pub ask_model: String,
}

/// The node list of a primary that knows only itself: its id from the node-id file, read at each
/// request, and `primary` when there is none.
struct LocalNode;

impl Fleet for LocalNode {
    fn nodes(&self) -> Vec<NodeInfo> {
        let id = std::env::var_os("HOME")
            .map(|home| Path::new(&home).join(".config").join("dreamference").join("node-id"))
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| text.trim().to_string())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| "primary".to_string());
        vec![NodeInfo { name: id.clone(), id }]
    }

    fn primary(&self) -> Option<String> {
        self.nodes().into_iter().next().map(|node| node.id)
    }
}

pub(super) fn is_accounts_action(action: &str) -> bool {
    action.starts_with("node.user.") || action.starts_with("node.group.")
}

fn is_accounts_pick(list: &str) -> bool {
    matches!(
        list,
        "node.user.list"
            | "node.user.invites"
            | "node.user.removed"
            | "node.user.channels"
            | "node.user.keys"
            | "node.user.devices"
            | "node.user.sessions"
            | "node.group.list"
    )
}

fn authoritative_primary(fleet: &dyn Fleet) -> Option<String> {
    let primary = fleet.primary()?;
    fleet.nodes().into_iter().any(|known| known.id == primary).then_some(primary)
}

fn valid_pick_item(value: &str) -> bool {
    let chars = value.chars().count();
    (1..=256).contains(&chars)
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
        && !value.chars().any(|ch| matches!(ch as u32, 0x00..=0x1f | 0x7f..=0x9f))
}

fn valid_key_selector(value: &str) -> bool {
    let Some((user_id, key_ref)) = value.split_once(':') else {
        return false;
    };
    user_id.len() == 32
        && key_ref.len() == 32
        && user_id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && key_ref.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn extract_accounts_pick(list: &str, fields: &Value) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut push = |item: &str| {
        if valid_pick_item(item) && !out.iter().any(|seen| seen == item) {
            out.push(item.to_string());
        }
    };
    match list {
        "node.user.list" => {
            for user in fields.get("users")?.as_array()? {
                if user.get("service").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                push(user.get("username")?.as_str()?);
            }
        }
        "node.user.removed" => {
            for entry in fields.get("removed")?.as_array()? {
                let value = entry.get("selector").or_else(|| entry.get("name"))?.as_str()?;
                push(value);
            }
        }
        "node.user.invites" => {
            for invite in fields.get("invites")?.as_array()? {
                push(invite.get("id")?.as_str()?);
            }
        }
        "node.group.list" => {
            for group in fields.get("groups")?.as_array()? {
                push(group.get("name")?.as_str()?);
            }
        }
        "node.user.keys" => {
            if fields.get("keysUnavailable").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            for entry in fields.get("keys")?.as_array()? {
                let selector = entry.get("selector")?.as_str()?;
                if !valid_key_selector(selector) {
                    return None;
                }
                push(selector);
            }
        }
        "node.user.devices" => {
            for user in fields.get("users")?.as_array()? {
                if let Some(devices) = user.get("devices").and_then(Value::as_array) {
                    for device in devices {
                        push(device.as_str()?);
                    }
                }
            }
        }
        "node.user.sessions" => {
            for user in fields.get("users")?.as_array()? {
                if let Some(sessions) = user.get("sessions").and_then(Value::as_array) {
                    for session in sessions {
                        push(session.get("id")?.as_str()?);
                    }
                }
            }
        }
        "node.user.channels" => {
            for user in fields.get("users")?.as_array()? {
                if let Some(channels) = user.get("channels").and_then(Value::as_array) {
                    for channel in channels {
                        push(channel.get("id")?.as_str()?);
                    }
                }
            }
        }
        _ => return None,
    }
    Some(out)
}

fn invite_base_origin(headers: &HeaderMap) -> Option<String> {
    if let Some(origin) = header_str(headers, header::ORIGIN).map(str::trim)
        && (origin.starts_with("https://") || origin.starts_with("http://"))
    {
        return Some(origin.trim_end_matches('/').to_string());
    }
    header_str(headers, header::HOST)
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(|host| format!("https://{}", host.trim_end_matches('/')))
}

/// The audit of a node with no home folder: nothing can be written, and that is said once per line.
struct NoAudit;

impl AuditSink for NoAudit {
    fn record(&self, _line: &Value) {
        eprintln!("ragon web: no home folder, so the admin audit line was not written");
    }
}

/// Admin mode's state on the primary.
pub struct Admin {
    pub clock: Arc<Clock>,
    /// The job store and the live-log tickets (row A19).
    pub jobs: jobs::Jobs,
    parts: RwLock<Parts>,
    state: Arc<Mutex<lock::State>>,
    /// The Ask Ragon box's session-only conversations (spec §18.2).
    pub conversations: ask::Conversations,
}

impl Admin {
    /// The state of a new `ragon web`: the audit file under the user's state folder and no runner.
    pub fn new() -> Admin {
        let audit: Arc<dyn AuditSink> = match AuditFile::default_path() {
            Some(path) => Arc::new(AuditFile::new(path)),
            None => Arc::new(NoAudit),
        };
        let clock = Arc::new(Clock::default());
        Admin {
            jobs: jobs::Jobs::new(),
            parts: RwLock::new(Parts {
                runner: Arc::new(seams::NoRunner),
                step_up: Arc::new(crate::auth::StepUps::new(clock.clone())),
                fleet: Arc::new(LocalNode),
                keys: Arc::new(KeyStore::new(clock.clone(), KeyStore::default_path())),
                directory: Arc::new(seams::NoDirectory),
                audit,
                ask_model: ask::MODEL_ADDR.to_string(),
            }),
            state: Arc::new(Mutex::new(lock::State::default())),
            conversations: ask::Conversations::default(),
            clock,
        }
    }

    /// The current parts.
    pub fn parts(&self) -> Parts {
        self.parts.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Replaces parts: the owning rows at start-up, and tests.
    pub fn set_parts(&self, change: impl FnOnce(&mut Parts)) {
        change(&mut self.parts.write().unwrap_or_else(std::sync::PoisonError::into_inner));
    }

    /// A job ended: its node's change lock is let go, and every other lock it held (a move of the
    /// primary holds every node's).
    pub fn finished(&self, node: &str, job: &str) {
        self.state().release_job(node, job);
    }

    pub(super) fn shared_state(&self) -> Arc<Mutex<lock::State>> {
        self.state.clone()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, lock::State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Default for Admin {
    fn default() -> Admin {
        Admin::new()
    }
}

/// `/api/admin/*`, behind the server's `guard`, which leaves the credential and `Origin` to this module.
pub fn routes() -> Router<Arc<Server>> {
    Router::new().route("/api/admin/{*rest}", any(dispatch))
}

/// Who an admitted request is.
struct Caller {
    user_id: String,
    username: String,
    /// The API key's name when the credential is a key.
    key: Option<String>,
    /// SHA-256 of the key's value (empty for a person), which the key's rules are bound to.
    key_hash: String,
    client: &'static str,
    reach: Reach,
    /// Accounts are off: the node's own session, confirmed by the node's name.
    owner: bool,
}

impl Caller {
    fn request_key(&self, nonce: &str) -> String {
        crate::auth::sha256_hex(&json!([self.user_id, nonce]).to_string())
    }

    fn via(&self) -> &'static str {
        if self.key.is_some() { "apiKey" } else { "page" }
    }
}

/// What the accounts service says about the live Admin identity.
struct Profile {
    user_id: String,
    username: String,
    role: String,
    key_name: Option<String>,
    admin_key: bool,
    /// A service account (`ragon-node-*`), a `forwarder` or a disabled account.
    unfit: bool,
    /// False for an account whose password is empty: step-up proves nothing for it.
    has_password: bool,
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "Not found.\n").into_response()
}

fn answer(status: StatusCode, body: Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")], body.to_string()).into_response()
}

fn failure(status: StatusCode, key: &str, extra: Value) -> Response {
    let mut body = json!({ "error": text::say(key, &[]) });
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        body.extend(extra.clone());
    }
    answer(status, body)
}

fn risk_rank(risk: &str) -> usize {
    RISKS.iter().position(|known| *known == risk).unwrap_or(0)
}

/// Whether `[accounts] enabled` is off in the user's configuration (accounts are on when it says nothing).
fn accounts_enabled(server: &Server) -> bool {
    let Some(text) = server.config.user_config.as_deref().and_then(|path| std::fs::read_to_string(path).ok()) else { return true };
    toml::from_str::<toml::Table>(&text)
        .ok()
        .and_then(|table| table.get("accounts")?.get("enabled")?.as_bool())
        .unwrap_or(true)
}

/// Asks the accounts service who the token is, now: no cache, so a demotion, a removal or a
/// revoked token takes effect on the next request (§3.2). The error says whether the service definitely refused the token (401, 403,
/// 404) rather than being unreachable or answering something unreadable.
async fn live_profile_checked(server: &Server, token: &str) -> Result<Profile, bool> {
    let (status, profile) = server.login.as_user("GET", "/internal/admin/identity", token, None).await.map_err(|_| false)?;
    if status != 200 {
        return Err(matches!(status, 401 | 403 | 404));
    }
    let unreadable = || false;
    let username = profile.get("username").and_then(Value::as_str).ok_or_else(unreadable)?.to_string();
    let user_id = match profile.get("user_id").or_else(|| profile.get("id")) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => username.clone(),
    };
    let flag = |name: &str| profile.get(name).and_then(Value::as_bool).unwrap_or(false);
    let unfit = flag("forwarder")
        || flag("service")
        || flag("disabled")
        || profile.get("kind").and_then(Value::as_str) == Some("service")
        || username.starts_with("ragon-node-");
    Ok(Profile {
        user_id,
        username,
        role: profile.get("role").and_then(Value::as_str).unwrap_or("user").to_string(),
        key_name: profile.get("key_name").and_then(Value::as_str).map(str::to_string),
        admin_key: flag("admin_key"),
        unfit,
        has_password: profile.get("has_password").and_then(Value::as_bool).unwrap_or(true),
    })
}

/// A header a client of Ragon's own sets, or a User-Agent naming one of its tools: the calls of
/// Ask and Work (RQ-43.3) and of the primary's forwarder.
fn from_a_tool_or_forwarder(headers: &HeaderMap) -> bool {
    if headers.contains_key("x-ragon-user") || headers.contains_key("x-ragon-tool") {
        return true;
    }
    header_str(headers, header::USER_AGENT).is_some_and(|agent| {
        let agent = agent.to_ascii_lowercase();
        TOOL_AGENTS.iter().any(|tool| agent.contains(tool))
    })
}

/// Whether `Origin` is the page's own: the same host as `Host` over http or https, or the desktop
/// main process's `app://`. A missing one is refused.
fn own_origin(server: &Server, headers: &HeaderMap) -> bool {
    let Some(origin) = header_str(headers, header::ORIGIN).map(|origin| origin.trim().to_ascii_lowercase()) else { return false };
    if origin == "app://" || origin.starts_with("app://") {
        return true;
    }
    let host = header_str(headers, header::HOST).map(|host| host.trim().to_ascii_lowercase());
    let named = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"));
    server.addresses.origin_ok(Some(&origin)) && named.is_some() && named == host.as_deref()
}

/// Browsers can omit Origin on same-origin GETs, including on HTTP nodes where
/// Fetch Metadata is unavailable. Admission and the listener's Host check still apply.
fn rest_origin_ok(server: &Server, headers: &HeaderMap, method: &Method, caller: &Caller, scoped_key: bool) -> bool {
    if !headers.contains_key(header::ORIGIN) {
        if !matches!(rest::one_header(headers, "sec-fetch-site"), Ok(None | Some("same-origin"))) {
            return false;
        }
        return (caller.key.is_none() && method == Method::GET)
            || (scoped_key && headers.contains_key(header::AUTHORIZATION));
    }
    if let Some(origin) = header_str(headers, header::ORIGIN) {
        let origin = origin.trim().to_ascii_lowercase();
        if origin.starts_with("app:") {
            return matches!(origin.as_str(), "app://-" | "app://ragon");
        }
    }
    own_origin(server, headers)
}

fn is_json(headers: &HeaderMap) -> bool {
    header_str(headers, header::CONTENT_TYPE)
        .and_then(|value| value.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
}

fn client_kind(headers: &HeaderMap, key: bool) -> &'static str {
    if key {
        return "api";
    }
    if header_str(headers, header::ORIGIN).is_some_and(|origin| origin.to_ascii_lowercase().starts_with("app://")) {
        return "desktop";
    }
    if header_str(headers, header::USER_AGENT).is_some_and(|agent| agent.contains("Mobile")) { "phone" } else { "web" }
}

/// One audit line.
struct Record<'a> {
    node: &'a str,
    action: &'a str,
    inputs: Value,
    risk: &'a str,
    step_up: bool,
    result: String,
    job: Option<&'a str>,
}

impl Admin {
    fn write(&self, caller: &Caller, record: Record<'_>) {
        let event = audit::Event {
            time: self.clock.now(),
            user: &caller.username,
            user_id: &caller.user_id,
            client: caller.client,
            from: caller.reach.as_str(),
            via: caller.via(),
            key: caller.key.as_deref(),
            node: record.node,
            action: record.action,
            inputs: record.inputs,
            risk: record.risk,
            step_up: record.step_up,
            result: record.result,
            job: record.job,
        };
        self.parts().audit.record(&rest::tagged(event.line()));
    }
}

/// Checks the credential and the role (the first group above). `Err` is the 404 to send.
async fn admit(server: &Arc<Server>, headers: &HeaderMap, reach: Reach, path: &str) -> Result<Caller, Response> {
    let refused = |caller: Option<(&str, &str, Option<&str>)>, why: &str| {
        if let Some((user_id, username, key)) = caller {
            let who = Caller { user_id: user_id.to_string(), username: username.to_string(), key: key.map(str::to_string), key_hash: String::new(), client: client_kind(headers, key.is_some()), reach, owner: false };
            server.admin.write(&who, Record { node: "-", action: path, inputs: json!({}), risk: "read", step_up: false, result: format!("refused: {why}"), job: None });
        }
        not_found()
    };
    if from_a_tool_or_forwarder(headers) {
        return Err(refused(None, "tool"));
    }
    // The phone bridges pass only for the three calls of answer 55, which belong to row A37.
    if server.is_bridge_caller(headers) {
        return Err(refused(None, "bridge"));
    }
    let token = web_login::bearer(header_str(headers, header::AUTHORIZATION));
    if !accounts_enabled(server) {
        // No users and no roles: only someone at the node itself, with the node's own session.
        // The owner token file is no credential: a sandboxed command can read it.
        if reach == Reach::Node && server.owner_session(headers) {
            return Ok(Caller { user_id: "owner".to_string(), username: "owner".to_string(), key: None, key_hash: String::new(), client: client_kind(headers, false), reach, owner: true });
        }
        return Err(refused(None, "accounts off"));
    }
    // Cookies of every kind (the device's, the owner's) are not admin credentials with accounts on.
    let Some(token) = token else { return Err(refused(None, "no token")) };
    if server.is_owner_token(token) {
        return Err(refused(None, "owner token"));
    }
    let profile = match live_profile_checked(server, token).await {
        Ok(profile) => profile,
        Err(rejected) => {
            if rejected {
                // The service no longer knows the token (a revoked key, a deleted account): rules bound to it go too.
                server.admin.parts().keys.forget_hash(&crate::auth::sha256_hex(token));
            }
            return Err(refused(None, "not signed in"));
        }
    };
    let who = Some((profile.user_id.as_str(), profile.username.as_str(), profile.key_name.as_deref()));
    if profile.unfit {
        return Err(refused(who, "service account"));
    }
    if profile.key_name.as_deref().is_some_and(|name| name.starts_with(web_login::BINDING_KEY_PREFIX)) {
        return Err(refused(who, "bridge"));
    }
    if profile.role != "admin" {
        return Err(refused(who, "not an admin"));
    }
    if profile.key_name.is_some() && !profile.admin_key {
        return Err(refused(who, "ordinary key"));
    }
    // A session token is an admin credential only when the page's own client signed it in: the
    // launcher's `ragon` and `ragon-cli` tokens and a Forgejo grant sit where a sandboxed command can
    // read them. An API key keeps its own path (the `Keys` seam decides which actions it reaches).
    if profile.key_name.is_none() && !is_web_audience(token) {
        return Err(refused(who, "token audience"));
    }
    let key = profile.key_name.is_some();
    server.admin.parts().step_up.note_password(&profile.user_id, profile.has_password);
    let key_hash = if key { crate::auth::sha256_hex(token) } else { String::new() };
    Ok(Caller { user_id: profile.user_id, username: profile.username, key: profile.key_name, key_hash, client: client_kind(headers, key), reach, owner: false })
}

/// Whether the JWT `token` is addressed to `ragon web` alone: its `aud` claim is `ragon-web` (a
/// string, or an array holding only that). Anything that is not a readable JWT, or names another
/// audience, is no.
fn is_web_audience(token: &str) -> bool {
    let Some(payload) = token.split('.').nth(1) else { return false };
    let Some(bytes) = crate::telegram_app::base64url_decode(payload) else { return false };
    let Ok(claims) = serde_json::from_slice::<Value>(&bytes) else { return false };
    match claims.get("aud") {
        Some(Value::String(aud)) => aud == web_login::CLIENT_ID,
        Some(Value::Array(list)) => !list.is_empty() && list.iter().all(|aud| aud.as_str() == Some(web_login::CLIENT_ID)),
        _ => false,
    }
}

/// Every `/api/admin/*` request.
async fn dispatch(state: State<Arc<Server>>, request: Request) -> Response {
    if request.uri().path().starts_with("/api/admin/v1/") {
        rest::respond(dispatch_request(state, request)).await
    } else {
        dispatch_request(state, request).await
    }
}

async fn dispatch_request(State(server): State<Arc<Server>>, request: Request) -> Response {
    let (head, body) = request.into_parts();
    let path = head.uri.path().to_string();
    let rest = path.strip_prefix("/api/admin/").unwrap_or_default().to_string();
    let peer_addr: Option<SocketAddr> = head.extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0);
    let peer: Option<IpAddr> = peer_addr.map(|addr| addr.ip());
    let interface = head.extensions.get::<Interface>().map(|interface| interface.0);
    let reach = classify(peer, interface, server.through_proxy(&head.headers));
    // The live log's WebSocket carries no Authorization header (a browser cannot set one): its
    // single-use ticket is the credential, checked in `jobs::log_socket`.
    if head.method == Method::GET {
        if let Some(id) = jobs::socket_job(&rest) {
            return jobs::log_socket(&server, head, id).await;
        }
    }
    let v1_path = rest.strip_prefix("v1/");
    let wire_path = path.strip_prefix(registry::PREFIX).unwrap_or_default();
    let command = v1_path.and_then(|_| registry::catalogue_route(head.method.as_str(), wire_path));
    let fixed = v1_path.and_then(|_| registry::resource_route(head.method.as_str(), wire_path));
    let resource = fixed.as_ref().map(|(op, _)| *op);
    if resource.is_some_and(|op| op.id == "getDescription") {
        return ([(header::CONTENT_TYPE, "application/json")], openapi::description()).into_response();
    }
    if let Some((op, params)) = &fixed
        && surfaces::is_pre_admit(&op.id)
    {
        return surfaces::pre_admit(&server, head, op, params, body).await;
    }
    // Never use a caller-supplied REST path (including an unknown path) as an audit label.
    let audit_action = match v1_path {
        None => path.as_str(),
        Some(_) => command.map(|(op, _)| op.id.as_str()).or_else(|| resource.map(|op| op.id.as_str())).unwrap_or("admin/rest"),
    };
    if v1_path.is_some() && ["authorization", "origin", "host"].iter()
        .any(|name| rest::one_header(&head.headers, name).is_err()) {
        return not_found();
    }
    let caller = match admit(&server, &head.headers, reach, audit_action).await {
        Ok(caller) => caller,
        Err(hidden) => return hidden,
    };
    let (method, headers) = (head.method.clone(), head.headers.clone());
    // The caller is an admin from here on: refusals say why, and are written to the audit.
    let refuse = |status: StatusCode, key: &str, why: &str| {
        server.admin.write(&caller, Record { node: "-", action: audit_action, inputs: json!({}), risk: "read", step_up: false, result: format!("refused: {why}"), job: None });
        failure(status, key, json!({}))
    };
    let key_record = if v1_path.is_some() {
        caller.key.as_ref().and_then(|name| server.admin.parts().keys.list(&caller.user_id).into_iter()
            .find(|r| r.name == *name && crate::auth::same_secret(&r.key_hash, &caller.key_hash)))
    } else { None };
    if v1_path.is_some() && caller.key.is_some() && key_record.is_none() { return not_found(); }
    if v1_path.is_some() && headers.contains_key(header::COOKIE)
        && (caller.key.is_some() || (caller.owner && headers.contains_key(header::AUTHORIZATION)))
    {
        return refuse(StatusCode::FORBIDDEN, text::WRONG_ORIGIN, "mixed credentials");
    }
    let origin_ok = if v1_path.is_some() {
        let scoped_key = key_record.as_ref().is_some_and(|record| record.scope.is_some());
        rest_origin_ok(&server, &headers, &method, &caller, scoped_key)
    } else {
        own_origin(&server, &headers)
    };
    if !origin_ok {
        return refuse(StatusCode::FORBIDDEN, text::WRONG_ORIGIN, "origin");
    }
    let now = server.admin.clock.now();
    server.admin.state().touch(&caller.user_id, &caller.username, now);
    // The idle lock (RQ-37.1): a person's Admin mode locks after 30 minutes without admin activity,
    // on the LAN and over the overlay alike, and asks for the password; Ask and Work do not pass here.
    // Reading the lists a page polls is no activity. Keys and the accounts-off owner have no password.
    let by_person = caller.key.is_none() && !caller.owner;
    if by_person {
        let unlocking = method == Method::POST && (rest == "unlock" || resource.is_some_and(|op| op.id == "unlock"));
        let mut state = server.admin.state();
        state.first_seen(&caller.user_id, now);
        if state.idle_locked(&caller.user_id, now) && !unlocking {
            drop(state);
            // The lock ends this administrator's Ask Ragon conversations and any review waiting for confirmation.
            server.admin.conversations.clear_user(&caller.user_id);
            server.admin.write(&caller, Record { node: "-", action: audit_action, inputs: json!({}), risk: "read", step_up: false, result: "refused: idle lock".to_string(), job: None });
            return failure(StatusCode::LOCKED, text::LOCKED_IDLE, json!({ "locked": "idle" }));
        }
        let passive_read = matches!(rest.as_str(), "nodes" | "jobs" | "job" | "pick");
        if !unlocking && !passive_read && (method != Method::GET || rest == "catalogue") {
            state.active(&caller.user_id, now);
        }
    }
    if let Some((op, node)) = command {
        if key_record.as_ref().is_some_and(|r| !r.permits(&server.policy.admin_actions, op)) {
            return rest::refusal(&server, &caller, &op.id, node, StatusCode::FORBIDDEN, "scope_refused");
        }
        return rest::command(&server, &caller, &headers, &head.uri, op, node, body).await;
    }
    if let Some((op, params)) = &fixed
        && matches!(op.id.as_str(), "nodes" | "session" | "capabilities" | "choices") {
        return discovery::read(&server, &caller, &headers, &head.uri, op, params, key_record.as_ref()).await;
    }
    if let Some((op, params)) = &fixed
        && surfaces::is_node_resource(&op.id)
    {
        return surfaces::node_resource(
            &server,
            &caller,
            &headers,
            &head.uri,
            peer_addr,
            op,
            params,
            key_record.as_ref(),
        )
        .await;
    }
    let (rest, body) = if v1_path.is_some() {
        // These resources use the same human-only adapters as the page. Other fixed
        // resources have separate access, account, job or discovery adapters.
        let Some(op) = resource else { return not_found() };
        match op.id.as_str() {
            "stepUp" | "unlock" | "askReview" | "askCancel" if caller.key.is_none() => {
                if head.uri.query().is_some() || !is_json(&headers) {
                    return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "request");
                }
                let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                    return refuse(StatusCode::PAYLOAD_TOO_LARGE, text::BAD_REQUEST, "body too large");
                };
                let Ok(mut fields) = wire_json::object(&bytes) else {
                    return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "body");
                };
                let bytes = if op.id == "askReview" {
                    // The review handler checks catalogue inputs with placeholders for private
                    // fields that only the trusted page can supply after the review.
                    if fields.len() != 4 || !["action", "node", "words"].iter().all(|k| fields.get(*k).is_some_and(Value::is_string))
                        || !fields.get("inputs").is_some_and(Value::is_object) {
                        return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "review fields");
                    }
                    if fields["action"].as_str().is_some_and(is_accounts_action) {
                        // Bind the card to the canonical resource used for account commands.
                        let fleet = server.admin.parts().fleet;
                        let selected = fields["node"].as_str();
                        if !fleet.nodes().iter().any(|known| Some(known.id.as_str()) == selected) {
                            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "unknown review node");
                        }
                        let Some(primary) = authoritative_primary(fleet.as_ref()) else {
                            return refuse(StatusCode::SERVICE_UNAVAILABLE, text::BAD_REQUEST, "primary unavailable");
                        };
                        fields.insert("node".into(), json!(primary));
                        axum::body::Bytes::from(serde_json::to_vec(&fields).expect("JSON object"))
                    } else { bytes }
                } else {
                    if op.id == "unlock" {
                        if fields.len() != 1 || !fields.get("password").is_some_and(Value::is_string) {
                            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "unlock fields");
                        }
                    } else {
                        if fields.contains_key("type") {
                            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "fields");
                        }
                        fields.insert("type".into(), json!(format!("admin/{}", op.id)));
                        if server.policy.admin_actions.vet_message(&Value::Object(fields), &AdminLists::new()).is_err() {
                            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "fields");
                        }
                    }
                    bytes
                };
                (op.id.clone(), axum::body::Body::from(bytes))
            }
            // The Ask Ragon box's answers and its reference, for interactive administrators only.
            "askAdmin" | "adminReference" if caller.key.is_none() => return assistant(&server, &caller, &headers, op, head.uri.query(), body).await,
            _ => return not_found(),
        }
    } else { (rest, body) };
    // An admin API key reaches `run` and nothing else.
    if caller.key.is_some() && !(method == Method::POST && rest == "run") {
        return not_found();
    }
    match (&method, rest.as_str()) {
        (&Method::GET, "catalogue") => catalogue(&server),
        (&Method::GET, "nodes") => nodes(&server),
        (&Method::GET, "pick") => {
            match Query::<Picker>::try_from_uri(&head.uri) {
                Ok(Query(query)) => pick(&server, &caller, &headers, query).await,
                Err(_) => failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({})),
            }
        }
        // Browsers send Origin on a same-origin POST. Keep the same gate for these reads.
        (&Method::POST, "catalogue" | "nodes" | "pick") => {
            if !is_json(&headers) {
                return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, text::WRONG_TYPE, "content type");
            }
            let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                return refuse(StatusCode::PAYLOAD_TOO_LARGE, text::BAD_REQUEST, "body too large");
            };
            if rest == "pick" {
                return match serde_json::from_slice::<Picker>(&bytes) {
                    Ok(query) => pick(&server, &caller, &headers, query).await,
                    Err(_) => failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({})),
                };
            }
            if !serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes).is_ok_and(|fields| fields.is_empty()) {
                return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
            }
            if rest == "nodes" { nodes(&server) } else { catalogue(&server) }
        }
        (&Method::POST, "run") => {
            if !is_json(&headers) {
                return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, text::WRONG_TYPE, "content type");
            }
            let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                return refuse(StatusCode::PAYLOAD_TOO_LARGE, text::BAD_REQUEST, "body too large");
            };
            run(&server, &caller, &headers, &bytes, None).await
        }
        (&Method::GET, "jobs") => jobs::list(&server, &head.uri).await,
        (&Method::GET, "job") => jobs::one(&server, &caller, &head.uri).await,
        (&Method::POST, "jobs" | "job") => {
            if !is_json(&headers) {
                return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, text::WRONG_TYPE, "content type");
            }
            let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                return refuse(StatusCode::PAYLOAD_TOO_LARGE, text::BAD_REQUEST, "body too large");
            };
            if rest == "jobs" {
                jobs::list_post(&server, &bytes).await
            } else {
                jobs::one_post(&server, &caller, &bytes).await
            }
        }
        (&Method::POST, "logTicket" | "cancel") => {
            if !is_json(&headers) {
                return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, text::WRONG_TYPE, "content type");
            }
            let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                return refuse(StatusCode::PAYLOAD_TOO_LARGE, text::BAD_REQUEST, "body too large");
            };
            if rest == "cancel" { jobs::cancel(&server, &caller, &bytes).await } else { jobs::ticket(&server, &caller, &bytes).await }
        }
        (&Method::POST, "stepUp") | (&Method::POST, "unlock") => {
            if !is_json(&headers) {
                return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, text::WRONG_TYPE, "content type");
            }
            let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                return refuse(StatusCode::PAYLOAD_TOO_LARGE, text::BAD_REQUEST, "body too large");
            };
            step_up_route(&server, &caller, &headers, rest == "unlock", &bytes).await
        }
        // Known to the catalogue, built by later rows: answered after every check above.
        (&Method::GET, "audit") => {
            failure(StatusCode::NOT_IMPLEMENTED, text::NOT_READY, json!({}))
        }
        _ if jobs::download_job(&rest).is_some() => {
            let id = jobs::download_job(&rest).unwrap_or_default();
            match &method {
                &Method::GET => {
                    let query = match head.uri.query() {
                        None => std::collections::HashMap::new(),
                        Some(_) => match Query::<std::collections::HashMap<String, String>>::try_from_uri(&head.uri) {
                            Ok(Query(pairs)) => pairs,
                            Err(_) => return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "query"),
                        },
                    };
                    if query.keys().any(|key| key != "node") {
                        return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "query");
                    }
                    let requested = query.get("node").map(String::as_str);
                    jobs::download(&server, &caller, id, requested).await
                }
                &Method::POST => {
                    if !is_json(&headers) {
                        return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, text::WRONG_TYPE, "content type");
                    }
                    let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                        return refuse(StatusCode::PAYLOAD_TOO_LARGE, text::BAD_REQUEST, "body too large");
                    };
                    let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(&bytes) else {
                        return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "body");
                    };
                    if fields.keys().any(|key| key != "node") {
                        return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "body");
                    }
                    let requested = match fields.get("node") {
                        None => None,
                        Some(Value::String(value)) => Some(value.as_str()),
                        Some(_) => return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "body"),
                    };
                    jobs::download(&server, &caller, id, requested).await
                }
                _ => not_found(),
            }
        }
        _ => not_found(),
    }
}

/// What the accounts service said to a typed password.
enum Typed {
    Right,
    Wrong,
    NoPassword,
    Locked,
    Unavailable,
}

/// The API's reply for one of the box's operations: its status, its body and `Retry-After` when set.
fn official(reply: ask::Reply) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = answer(status, reply.body);
    if let Some(seconds) = reply.retry_after {
        response.headers_mut().insert(header::RETRY_AFTER, header::HeaderValue::from(seconds));
    }
    response
}

/// `askAdmin` and `adminReference` (Admin REST API v1, interactive administrators only: an admin key
/// never gets here), as the registry's resource route found them.
async fn assistant(server: &Arc<Server>, caller: &Caller, headers: &HeaderMap, operation: &registry::Operation, query: Option<&str>, body: axum::body::Body) -> Response {
    match operation.id.as_str() {
        "adminReference" => official(ask::reference_page(ask::Reference::installed(), &caller.user_id, query)),
        "askAdmin" => {
            if !is_json(headers) {
                return official(ask::error(415, "unsupported_media_type", "Send the question as application/json.", &[]));
            }
            let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                return official(ask::error(413, "body_too_large", "The request is larger than the box takes.", &[]));
            };
            official(ask_admin(server, caller, headers, &bytes).await)
        }
        _ => not_found(),
    }
}

/// The Ask Ragon box (spec §18.2) as `askAdmin`: screens the question, asks the node's own model with
/// the fleet and its facts, and returns a Proposal. A proposal that passed every check gets a review
/// bound to this session, this administrator, the node, the action, its inputs and the words; the page
/// confirms it with its own typed confirmation. Nothing runs here.
async fn ask_admin(server: &Arc<Server>, caller: &Caller, headers: &HeaderMap, bytes: &[u8]) -> ask::Reply {
    let deadline = tokio::time::Instant::now() + ask::ANSWER_BUDGET;
    let (node, page, control, words) = match ask::question_of(bytes) {
        Ok(fields) => fields,
        Err(refused) => return refused,
    };
    let now = server.admin.clock.now();
    let fleet = server.admin.parts().fleet;
    let primary = fleet.primary();
    let fleet: Vec<ask::FleetNode> = fleet
        .nodes()
        .into_iter()
        .map(|info| ask::FleetNode { primary: primary.as_deref() == Some(info.id.as_str()), id: info.id, name: info.name })
        .collect();
    let mut question = ask::Question { node, page, control, words, fleet, facts: Vec::new() };
    let reference = ask::Reference::installed();
    if let Some(refused) = ask::screen(reference, &question) {
        return refused;
    }
    let session = ask::session_of(headers);
    let _ticket = match server.admin.conversations.begin(&session, &caller.user_id, std::time::Instant::now()) {
        Ok(ticket) => ticket,
        Err(ask::Throttle::InFlight) => {
            let mut busy = ask::error(429, "question_in_flight", "One question at a time: wait for the answer.", &[]);
            busy.retry_after = Some(1);
            return busy;
        }
        Err(ask::Throttle::Rate(wait)) => {
            let mut throttled = ask::error(429, "too_many_questions", "Six questions a minute: ask again shortly.", &[]);
            throttled.retry_after = Some(wait);
            return throttled;
        }
    };
    question.facts = status_facts(server, caller, &question).await;
    let history = server.admin.conversations.history(&session);
    // The node's own model through its gate on loopback, as this administrator: their quotas apply,
    // nothing leaves the node. Never `accounts_url`: on a Windows node that is the forwarder to the primary.
    let model = ask::LoopbackModel {
        addr: Some(server.admin.parts().ask_model),
        bearer: if caller.owner { None } else { web_login::bearer(header_str(headers, header::AUTHORIZATION)).map(str::to_string) },
        deadline: Some(deadline),
    };
    let mut reply = ask::answer(&model, reference, &server.policy.admin_actions, &question, &history).await;
    if reply.status == 200 {
        let review = reply.proposal.clone().map(|proposed| ask::Review {
            id: format!("rv-{}", crate::auth::random_hex(16)),
            expires_at: now + ask::REVIEW_LIFETIME_S,
            user_id: caller.user_id.clone(),
            node: proposed.node,
            action: proposed.action,
            inputs: proposed.inputs,
            words: question.words.clone(),
        });
        if let Some(review) = &review {
            reply.body["review"] = review.wire();
        }
        let shown = reply.body.get("summary").and_then(Value::as_str).unwrap_or_default().to_string();
        server.admin.conversations.remember(&session, &question.words, &shown, review);
    }
    reply
}

/// The facts the box may cite, read on the node for this question through the ordinary runner as this
/// administrator: `dashboard.summary` for the node in view and the rest of the fleet (at most
/// `READ_NODES_MAX` nodes), and `NODE_READS` for the node in view. Every read is a read-risk status
/// action, no job, no step-up, three at a time (below the runner's member limit), each within
/// `READ_TIMEOUT` and all within `READS_BUDGET`; each fact is stamped when its read came back.
async fn status_facts(server: &Arc<Server>, caller: &Caller, question: &ask::Question) -> Vec<ask::Fact> {
    let runner = server.admin.parts().runner;
    let in_view = question.node.clone();
    let mut reads: Vec<(String, &'static str)> = ask::NODE_READS.iter().map(|action| (in_view.clone(), *action)).collect();
    reads.push((in_view.clone(), ask::FLEET_READ));
    reads.extend(question.fleet.iter().filter(|node| node.id != in_view).take(ask::READ_NODES_MAX - 1).map(|node| (node.id.clone(), ask::FLEET_READ)));
    // Three at a time, all within `READS_BUDGET`: a read cut by the budget counts as unanswered; one
    // that never got its turn was never asked, so it says nothing.
    let gate = Arc::new(tokio::sync::Semaphore::new(3));
    let deadline = tokio::time::Instant::now() + ask::READS_BUDGET;
    let pending: Vec<_> = reads
        .into_iter()
        .map(|(node, action): (String, &'static str)| {
            let (runner, gate, server) = (runner.clone(), gate.clone(), server.clone());
            let request = RunRequest {
                node: node.clone(),
                action: action.to_string(),
                inputs: json!({}),
                risk: "read".to_string(),
                job: false,
                step_up: false,
                request_key: String::new(),
                admin_id: caller.user_id.clone(),
                admin_name: caller.username.clone(),
            };
            async move {
                let Ok(Ok(_turn)) = tokio::time::timeout_at(deadline, gate.acquire_owned()).await else {
                    return Vec::new();
                };
                // The turn can come as the budget ends (the turns free up at the deadline itself).
                if tokio::time::Instant::now() >= deadline {
                    return Vec::new();
                }
                let limit = deadline.min(tokio::time::Instant::now() + ask::READ_TIMEOUT);
                let read = match tokio::time::timeout_at(limit, runner.run(request)).await {
                    Ok(RunAnswer::Done { result }) => ask::Read::Answer(result),
                    Ok(RunAnswer::Failed { reason }) => ask::Read::Refused(reason),
                    _ => ask::Read::Unanswered,
                };
                ask::status_facts(&node, action, &read, &audit::stamp(server.admin.clock.now()))
            }
        })
        .collect();
    let mut facts: Vec<ask::Fact> = futures::future::join_all(pending).await.into_iter().flatten().collect();
    facts.extend(ask::standing_facts(&audit::stamp(server.admin.clock.now())));
    ask::ranked(facts, &in_view)
}

async fn check_password(server: &Server, headers: &HeaderMap, typed: &str) -> Typed {
    let Some(token) = web_login::bearer(header_str(headers, header::AUTHORIZATION)) else { return Typed::Wrong };
    let body = json!({ "password": typed });
    match server.login.as_user("POST", "/ragon/v1/users/me/step-up", token, Some(&body)).await {
        Ok((200, _)) => Typed::Right,
        Ok((429, _)) => Typed::Locked,
        Ok((403, answer)) if answer.pointer("/error/code").and_then(Value::as_str) == Some("no_password") => Typed::NoPassword,
        Ok((403, _)) => Typed::Wrong,
        _ => Typed::Unavailable,
    }
}

/// `admin/stepUp` (the password typed again, answered with a token for one request) and
/// `admin/unlock` (the same check, ending the idle lock).
async fn step_up_route(server: &Arc<Server>, caller: &Caller, headers: &HeaderMap, unlock: bool, bytes: &[u8]) -> Response {
    let admin = &server.admin;
    let name = if unlock { "admin/unlock" } else { "admin/stepUp" };
    let write = |node: &str, action: &str, result: &str| admin.write(caller, Record { node, action, inputs: json!({}), risk: "read", step_up: false, result: result.to_string(), job: None });
    if caller.owner {
        // Accounts off: the node's name is the confirmation and there is no password to check.
        return not_found();
    }
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(bytes) else {
        write("-", name, "refused: bad request");
        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
    };
    let text_of = |field: &str| body.get(field).and_then(Value::as_str).map(str::to_string);
    let Some(typed) = text_of("password") else {
        write("-", name, "refused: bad request");
        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
    };
    let (mut node, mut action, mut hash) = (String::new(), String::new(), String::new());
    if !unlock {
        let (Some(a), Some(n), Some(h)) = (text_of("action"), text_of("node"), text_of("inputsHash")) else {
            write("-", name, "refused: bad request");
            return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
        };
        let hex = h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit());
        if !hex || !server.policy.admin_actions.actions().contains_key(&a) {
            write("-", name, "refused: bad request");
            return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
        }
        if !admin.parts().fleet.nodes().iter().any(|known| known.id == n) {
            write("-", &a, "refused: unknown node");
            return failure(StatusCode::NOT_FOUND, text::UNKNOWN_NODE, json!({}));
        }
        (node, action, hash) = (n, a, h.to_ascii_lowercase());
    }
    let (shown_node, shown_action) = if unlock { ("-", name) } else { (node.as_str(), action.as_str()) };
    match check_password(server, headers, &typed).await {
        Typed::Right => {}
        Typed::Wrong => {
            write(shown_node, shown_action, "refused: wrong password");
            return failure(StatusCode::FORBIDDEN, text::WRONG_PASSWORD, json!({}));
        }
        Typed::NoPassword => {
            write(shown_node, shown_action, "refused: no password");
            return failure(StatusCode::FORBIDDEN, text::NEEDS_PASSWORD, json!({ "needsPassword": true }));
        }
        Typed::Locked => {
            write(shown_node, shown_action, "refused: step-up locked");
            return failure(StatusCode::TOO_MANY_REQUESTS, text::STEP_UP_LOCKED, json!({}));
        }
        Typed::Unavailable => {
            write(shown_node, shown_action, "refused: accounts unavailable");
            return failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({}));
        }
    }
    if unlock {
        let now = admin.clock.now();
        admin.state().active(&caller.user_id, now);
        write("-", name, "ok");
        return answer(StatusCode::OK, json!({ "ok": true, "state": "unlocked" }));
    }
    match admin.parts().step_up.mint(&caller.user_id, &action, &hash, &node) {
        Some(token) => {
            write(&node, &action, "ok");
            answer(StatusCode::OK, json!({ "token": token, "expiresIn": crate::auth::STEP_UP_LIFETIME }))
        }
        None => failure(StatusCode::NOT_IMPLEMENTED, text::NOT_READY, json!({})),
    }
}

/// The nodes with the change lock and who is on the page (presence, RQ-24.1).
fn nodes(server: &Server) -> Response {
    let now = server.admin.clock.now();
    let state = server.admin.state();
    let fleet = server.admin.parts().fleet;
    let list: Vec<Value> = fleet
        .nodes()
        .into_iter()
        .map(|node| {
            let lock = state.holder(&node.id).map(|held| json!({ "admin": held.username, "action": held.action, "since": audit::stamp(held.since) }));
            json!({ "id": node.id, "name": node.name, "lock": lock })
        })
        .collect();
    answer(StatusCode::OK, json!({ "nodes": list, "primary": fleet.primary(), "here": state.here(now) }))
}

fn catalogue(server: &Server) -> Response {
    let catalogue = &server.policy.admin_actions;
    answer(StatusCode::OK, json!({ "actions": catalogue.actions(), "messages": catalogue.messages() }))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Picker {
    node: String,
    list: String,
}

const NO_SOURCE_REASON: &str = "This node was installed without the source tree.";
const ENERGY_UNAVAILABLE_REASON: &str =
    "Power and temperature readings are unavailable on this node.";

fn known_unavailable_failure_code(reason: &str) -> Option<&'static str> {
    let trimmed = reason.trim();
    if trimmed.ends_with(" is off the network. The action was not sent.")
        || trimmed.ends_with(" did not answer the action.")
    {
        Some("node_unreachable")
    } else if trimmed.starts_with("Pair ") && trimmed.contains(" from the primary first:") {
        Some("node_unpaired")
    } else if trimmed.contains(" update it to use this page.") {
        Some("unsupported")
    } else {
        None
    }
}

async fn run_energy_show(server: &Arc<Server>, request: RunRequest) -> RunAnswer {
    let parts = server.admin.parts();
    if let Err(reason) = parts.runner.allow_inline(&request).await {
        return RunAnswer::Failed { reason };
    }
    match parts.runner.run(request).await {
        RunAnswer::Done { mut result } if result.get("ok") == Some(&Value::Bool(true)) => {
            if let Some(fields) = result.get_mut("fields").and_then(Value::as_object_mut)
                && fields.get("telemetry_unavailable").and_then(Value::as_bool) == Some(true)
                && fields
                    .get("telemetry_reason_code")
                    .and_then(Value::as_str)
                    .is_none_or(|code| code.trim().is_empty())
            {
                fields.insert("telemetry_reason_code".into(), json!("no_telemetry"));
            }
            RunAnswer::Done { result }
        }
        other => other,
    }
}
pub(super) const CERT_LIFECYCLE_UNAVAILABLE_REASON: &str =
    "Certificate renewal and revocation are unavailable pending authoritative provider enforcement.";
const CERT_SERVICES: [&str; 5] = [
    "model_gate_ca",
    "model_gate",
    "overlay_ca",
    "remote_control_plane",
    "remote_relay",
];
const CERT_STATES: [&str; 3] = ["available", "not_configured", "unavailable"];
const CERT_EVIDENCE: [&str; 4] = [
    "local_trust_anchor",
    "configured_listener_file",
    "locally_issued",
    "last_verified_push",
];
const CERT_REASONS: [&str; 8] = [
    "node_identity_unavailable",
    "remote_access_not_configured",
    "remote_settings_unavailable",
    "remote_node_binding_unverified",
    "control_plane_not_configured",
    "certificate_unverified",
    "certificate_name_unverified",
    "public_certificate_binding_unverified",
];

fn valid_hex_len(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_utc_timestamp(value: &str) -> bool {
    static UTC_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,6})?(?:Z|\+00:00)$")
            .expect("valid UTC regex")
    });
    UTC_RE.is_match(value)
}

fn sanitize_key_label(raw: &str) -> String {
    static SECRET_LABEL_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"sk-ragon-[A-Za-z0-9_-]{20,}|[0-9a-fA-F]{64}|Bearer\s+\S+|-----BEGIN[^\n]*|[\\/@]|[\x00-\x1f\x7f-\x9f]",
        )
        .expect("valid key label regex")
    });
    let replaced = SECRET_LABEL_RE.replace_all(raw, "[redacted]");
    replaced.chars().take(128).collect()
}

fn sanitize_certificate_row(
    row: &Value,
    expected_node: &str,
    local_web_leaf: Option<&str>,
) -> Option<Value> {
    let obj = row.as_object()?;
    let reported_node = obj
        .get("nodeId")
        .or_else(|| obj.get("node_id"))
        .and_then(Value::as_str)?;
    if !crate::policy::admin_node_id(reported_node)
        || !reported_node.eq_ignore_ascii_case(expected_node)
    {
        return None;
    }
    let service = obj.get("service").and_then(Value::as_str)?;
    let state = obj.get("state").and_then(Value::as_str)?;
    if !CERT_SERVICES.contains(&service) || !CERT_STATES.contains(&state) {
        return None;
    }
    if state == "available" {
        let evidence = obj.get("evidence").and_then(Value::as_str);
        let expires_at = obj
            .get("expiresAt")
            .or_else(|| obj.get("expires_at"))
            .and_then(Value::as_str);
        let fingerprint = obj.get("fingerprint").and_then(Value::as_str);
        let issuer_fp = obj
            .get("issuerFingerprint")
            .or_else(|| obj.get("issuer_fingerprint"))
            .and_then(Value::as_str);
        if let (Some(ev), Some(exp), Some(fp), Some(iss)) =
            (evidence, expires_at, fingerprint, issuer_fp)
            && CERT_EVIDENCE.contains(&ev)
            && valid_utc_timestamp(exp)
            && valid_hex_len(fp, 64)
            && valid_hex_len(iss, 64)
        {
            let mut clean = serde_json::Map::new();
            clean.insert("nodeId".into(), json!(expected_node));
            clean.insert("service".into(), json!(service));
            clean.insert("state".into(), json!("available"));
            clean.insert("renewal".into(), json!("unavailable"));
            clean.insert("revocation".into(), json!("unavailable"));
            clean.insert("renewable".into(), json!(false));
            clean.insert("revocable".into(), json!(false));
            clean.insert("evidence".into(), json!(ev));
            clean.insert("expiresAt".into(), json!(exp));
            clean.insert("fingerprint".into(), json!(fp));
            clean.insert("issuerFingerprint".into(), json!(iss));
            if service == "model_gate"
                && let Some(web_fp) = local_web_leaf
            {
                clean.insert("servesWebListener".into(), json!(web_fp == fp));
            }
            return Some(Value::Object(clean));
        }
        return Some(json!({
            "nodeId": expected_node,
            "service": service,
            "state": "unavailable",
            "renewal": "unavailable",
            "revocation": "unavailable",
            "renewable": false,
            "revocable": false,
            "reason": "certificate_unverified",
        }));
    }
    let reason = obj
        .get("reason")
        .and_then(Value::as_str)
        .filter(|why| CERT_REASONS.contains(why))
        .unwrap_or("certificate_unverified");
    Some(json!({
        "nodeId": expected_node,
        "service": service,
        "state": state,
        "renewal": "unavailable",
        "revocation": "unavailable",
        "renewable": false,
        "revocable": false,
        "reason": reason,
    }))
}

fn sanitize_regular_keys(fields: &serde_json::Map<String, Value>) -> (Vec<Value>, bool) {
    if fields.get("regularKeysUnavailable").and_then(Value::as_bool) == Some(true)
        || fields.get("keysUnavailable").and_then(Value::as_bool) == Some(true)
    {
        return (Vec::new(), true);
    }
    let raw_value = fields.get("regularKeys").or_else(|| fields.get("keys"));
    let Some(raw_value) = raw_value else {
        return (Vec::new(), false);
    };
    let Some(items) = raw_value.as_array() else {
        return (Vec::new(), true);
    };
    let valid_username = |u: &str| {
        !u.is_empty()
            && u.len() <= 32
            && u.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    let valid_revoked_id = |id: &str| {
        valid_hex_len(id, 32)
            || (id.starts_with("revoked-")
                && id.len() > 8
                && id.len() <= 16
                && id[8..].bytes().all(|b| b.is_ascii_digit()))
    };
    let finite_nonneg = |v: Option<&Value>| -> Option<f64> {
        v.and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)
    };
    let mut out = Vec::with_capacity(items.len());
    for entry in items {
        let Some(map) = entry.as_object() else {
            return (Vec::new(), true);
        };
        let status = map
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("active");
        let Some(username) = map.get("username").and_then(Value::as_str) else {
            return (Vec::new(), true);
        };
        let Some(raw_name) = map.get("name").and_then(Value::as_str) else {
            return (Vec::new(), true);
        };
        if !valid_username(username) || !matches!(status, "active" | "revoked") {
            return (Vec::new(), true);
        }
        let created = finite_nonneg(map.get("created"));
        let last_use = finite_nonneg(map.get("lastUse"));
        let revoked_at = finite_nonneg(map.get("revokedAt"));
        let safe_name = sanitize_key_label(raw_name);
        if status == "active" {
            let Some(selector) = map.get("selector").and_then(Value::as_str) else {
                return (Vec::new(), true);
            };
            if !valid_key_selector(selector) {
                return (Vec::new(), true);
            }
            let (account_id, key_id) = selector.split_once(':').unwrap_or_default();
            if map
                .get("accountId")
                .and_then(Value::as_str)
                .is_some_and(|aid| aid != account_id)
                || map
                    .get("keyId")
                    .and_then(Value::as_str)
                    .is_some_and(|kid| kid != key_id)
            {
                return (Vec::new(), true);
            }
            out.push(json!({
                "selector": selector,
                "accountId": account_id,
                "username": username,
                "keyId": key_id,
                "name": safe_name,
                "created": created,
                "lastUse": last_use,
                "revokedAt": Value::Null,
                "status": "active",
                "revocable": true,
            }));
        } else {
            let Some(account_id) = map.get("accountId").and_then(Value::as_str) else {
                return (Vec::new(), true);
            };
            let Some(key_id) = map.get("keyId").and_then(Value::as_str) else {
                return (Vec::new(), true);
            };
            if !valid_hex_len(account_id, 32) || !valid_revoked_id(key_id) {
                return (Vec::new(), true);
            }
            out.push(json!({
                "selector": Value::Null,
                "accountId": account_id,
                "username": username,
                "keyId": key_id,
                "name": safe_name,
                "created": created,
                "lastUse": last_use,
                "revokedAt": revoked_at,
                "status": "revoked",
                "revocable": false,
            }));
        }
    }
    (out, false)
}

fn local_web_listener_tls(
    server: &Server,
    node: &str,
    primary_id: Option<&str>,
) -> (Option<&'static str>, Option<String>) {
    if primary_id != Some(node) {
        return (None, None);
    }
    let Some(home) = server
        .config
        .user_config
        .as_deref()
        .and_then(Path::parent)
        .and_then(Path::parent)
    else {
        return (None, None);
    };
    match crate::tls::read_listener_certificate(&home.join(crate::tls::TLS_DIR)) {
        crate::tls::ListenerCertificate::Absent => (Some("not_configured"), None),
        crate::tls::ListenerCertificate::Invalid => (Some("invalid"), None),
        crate::tls::ListenerCertificate::Available {
            leaf_fingerprint, ..
        } => (Some("available"), Some(leaf_fingerprint)),
    }
}

async fn run_cert_list(
    server: &Arc<Server>,
    caller: &Caller,
    headers: &HeaderMap,
    selected_node: &str,
    request: RunRequest,
) -> RunAnswer {
    let parts = server.admin.parts();
    if let Err(reason) = parts.runner.allow_inline(&request).await {
        return RunAnswer::Failed { reason };
    }
    let primary_id = authoritative_primary(parts.fleet.as_ref());
    let (web_listener_state, local_web_leaf) =
        local_web_listener_tls(server, selected_node, primary_id.as_deref());

    let cert_answer = parts.runner.run(request).await;
    let mut certs_unavailable = true;
    let mut certs_reason: Option<&'static str> = Some("node_disconnected");
    let mut certificates: Vec<Value> = Vec::new();
    let mut primary_fields_from_cert: Option<serde_json::Map<String, Value>> = None;

    if let RunAnswer::Done { result } = cert_answer
        && result.get("ok") == Some(&Value::Bool(true))
        && let Some(fields) = result.get("fields").and_then(Value::as_object)
    {
        if primary_id.as_deref() == Some(selected_node) {
            primary_fields_from_cert = Some(fields.clone());
        }
        let marked_unavail =
            fields.get("certificatesUnavailable").and_then(Value::as_bool) == Some(true);
        let reported_node = fields.get("nodeId").and_then(Value::as_str);
        match (marked_unavail, reported_node) {
            (true, _) | (false, None) => {
                certs_unavailable = true;
                certs_reason = Some("node_identity_unavailable");
            }
            (false, Some(reported)) if !reported.eq_ignore_ascii_case(selected_node) => {
                certs_unavailable = true;
                certs_reason = Some("node_identity_mismatch");
            }
            (false, Some(_)) => match fields.get("certificates").and_then(Value::as_array) {
                Some(raw_rows) => {
                    let mut clean_rows = Vec::with_capacity(raw_rows.len());
                    let mut seen_services = Vec::with_capacity(raw_rows.len());
                    let mut valid_all = true;
                    for raw_row in raw_rows {
                        let Some(clean) = sanitize_certificate_row(
                            raw_row,
                            selected_node,
                            local_web_leaf.as_deref(),
                        ) else {
                            valid_all = false;
                            break;
                        };
                        let svc = clean["service"].as_str().unwrap_or_default().to_string();
                        if seen_services.contains(&svc) {
                            valid_all = false;
                            break;
                        }
                        seen_services.push(svc);
                        clean_rows.push(clean);
                    }
                    if valid_all {
                        certs_unavailable = false;
                        certs_reason = None;
                        certificates = clean_rows;
                    } else {
                        certs_unavailable = true;
                        certs_reason = Some("node_identity_mismatch");
                    }
                }
                None => {
                    certs_unavailable = true;
                    certs_reason = Some("node_identity_unavailable");
                }
            },
        }
    }

    let (regular_keys, regular_keys_unavailable) = if caller.owner {
        (Vec::new(), false)
    } else if primary_id.as_deref() == Some(selected_node) {
        match primary_fields_from_cert.as_ref() {
            Some(fields) => sanitize_regular_keys(fields),
            None => (Vec::new(), true),
        }
    } else if let Some(primary) = primary_id.clone() {
        let primary_req = RunRequest {
            node: primary,
            action: "node.user.list".to_string(),
            inputs: json!({ "sessions": false }),
            risk: "read".to_string(),
            job: false,
            step_up: false,
            request_key: String::new(),
            admin_id: caller.user_id.clone(),
            admin_name: caller.username.clone(),
        };
        match parts.runner.run(primary_req).await {
            RunAnswer::Done { result }
                if result.get("ok") == Some(&Value::Bool(true))
                    && result.get("fields").and_then(Value::as_object).is_some() =>
            {
                sanitize_regular_keys(result["fields"].as_object().unwrap())
            }
            _ => (Vec::new(), true),
        }
    } else {
        (Vec::new(), true)
    };

    let (admin_keys, admin_keys_unavailable) =
        key_actions::inventory_for_admin(server, caller, headers).await;

    let summary = if certs_unavailable {
        "Certificate inventory is unavailable for this node."
    } else {
        "Certificate and API key inventory ready."
    };
    let mut out_fields = serde_json::Map::new();
    out_fields.insert(
        "nodeId".into(),
        if certs_unavailable {
            Value::Null
        } else {
            json!(selected_node)
        },
    );
    out_fields.insert("certificatesUnavailable".into(), json!(certs_unavailable));
    out_fields.insert(
        "certificatesReason".into(),
        match certs_reason {
            Some(why) => json!(why),
            None => Value::Null,
        },
    );
    if let Some(web_state) = web_listener_state {
        out_fields.insert("webListenerTls".into(), json!(web_state));
    }
    out_fields.insert("certificates".into(), Value::Array(certificates));
    out_fields.insert("regularKeys".into(), Value::Array(regular_keys));
    out_fields.insert(
        "regularKeysUnavailable".into(),
        json!(regular_keys_unavailable),
    );
    out_fields.insert("adminKeys".into(), Value::Array(admin_keys));
    out_fields.insert("adminKeysUnavailable".into(), json!(admin_keys_unavailable));

    RunAnswer::Done {
        result: json!({
            "ok": true,
            "summary": summary,
            "fields": Value::Object(out_fields),
            "log": [],
        }),
    }
}

fn swe_bench_pick_field(list: &str) -> Option<&'static str> {
    match list {
        "swe-bench.runs" => Some("runs"),
        "swe-bench.lists" => Some("lists"),
        "swe-bench.files" => Some("files"),
        "swe-bench.images" => Some("images"),
        _ => None,
    }
}

fn project_developer_capability(response: &mut Value) {
    if response.get("ok").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let Some(fields) = response
        .get_mut("result")
        .and_then(|result| result.get_mut("fields"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let (codex, desktop) = match fields.get("sources").and_then(Value::as_object) {
        Some(sources) => (
            sources.get("codex").and_then(Value::as_bool).unwrap_or(false),
            sources.get("desktop").and_then(Value::as_bool).unwrap_or(false),
        ),
        None => (false, false),
    };
    fields.insert("hasSource".to_string(), json!(codex || desktop));
    fields.insert(
        "sources".to_string(),
        json!({ "codex": codex, "desktop": desktop }),
    );
}

/// A picker runs only an explicitly projected read on the requested node. Its result exposes
/// only picker values, never the action's original fields, log or once-only values.
async fn pick(server: &Server, caller: &Caller, headers: &HeaderMap, Picker { node, list }: Picker) -> Response {
    let catalogue = &server.policy.admin_actions;
    let bad = || failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
    let message = json!({ "type": "admin/pick", "node": node, "list": list });
    if catalogue.vet_message(&message, &AdminLists::new()).is_err() || !catalogue.is_picker(&list) {
        return bad();
    }
    let parts = server.admin.parts();
    if !parts.fleet.nodes().iter().any(|known| known.id == node) {
        return failure(StatusCode::NOT_FOUND, text::UNKNOWN_NODE, json!({}));
    }
    if list == "node.list" {
        let items: Vec<String> = parts.fleet.nodes().into_iter().map(|known| known.id).collect();
        return answer(StatusCode::OK, json!({ "items": items }));
    }
    if list == "cert.list" {
        // Certificate mutations stay parked pending provider enforcement; no mutable cert IDs exist.
        return answer(StatusCode::OK, json!({ "items": [] }));
    }
    if list == "admin.keys" {
        if caller.owner || caller.key.is_some() {
            return failure(StatusCode::FORBIDDEN, text::KEY_REFUSED, json!({}));
        }
        return match key_actions::live_for_caller(server, caller, headers).await {
            Some(records) => {
                let items: Vec<String> = records
                    .into_iter()
                    .map(|record| record.name)
                    .filter(|name| valid_pick_item(name))
                    .collect();
                answer(StatusCode::OK, json!({ "items": items }))
            }
            None => failure(StatusCode::BAD_GATEWAY, text::NOT_READY, json!({})),
        };
    }
    if is_accounts_pick(&list) {
        if caller.owner {
            return failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({}));
        }
        let Some(primary_id) = authoritative_primary(parts.fleet.as_ref()) else {
            return failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({}));
        };
        let (read_action, read_inputs) = match list.as_str() {
            "node.user.invites" => ("node.user.invites", json!({})),
            "node.group.list" => ("node.group.list", json!({})),
            _ => ("node.user.list", json!({ "sessions": true })),
        };
        let request = RunRequest {
            node: primary_id,
            action: read_action.to_string(),
            inputs: read_inputs,
            risk: "read".to_string(),
            job: false,
            step_up: false,
            request_key: String::new(),
            admin_id: caller.user_id.clone(),
            admin_name: caller.username.clone(),
        };
        return match parts.runner.run(request).await {
            RunAnswer::Done { result } if result["ok"] == true => {
                match extract_accounts_pick(&list, &result["fields"]) {
                    Some(items) => answer(StatusCode::OK, json!({ "items": items })),
                    None => failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({})),
                }
            }
            RunAnswer::Unavailable => failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({})),
            _ => failure(StatusCode::BAD_GATEWAY, text::NOT_READY, json!({})),
        };
    }
    if let Some(field) = swe_bench_pick_field(&list) {
        let is_primary =
            authoritative_primary(parts.fleet.as_ref()).as_deref() == Some(node.as_str());
        let initial_inputs = if is_primary {
            json!({ "_picker": true })
        } else {
            json!({})
        };
        let make_request = |inputs: Value| RunRequest {
            node: node.clone(),
            action: "swe-bench.status".to_string(),
            inputs,
            risk: "read".to_string(),
            job: false,
            step_up: false,
            request_key: String::new(),
            admin_id: caller.user_id.clone(),
            admin_name: caller.username.clone(),
        };
        let mut outcome = parts.runner.run(make_request(initial_inputs)).await;
        if is_primary
            && (matches!(
                &outcome,
                RunAnswer::Done { result }
                    if result.get("ok") == Some(&Value::Bool(false))
                        && result.get("refused").and_then(Value::as_str) == Some("inputs")
            ) || matches!(
                &outcome,
                RunAnswer::Failed { reason } if reason.contains("catalogue does not name")
            ))
        {
            outcome = parts.runner.run(make_request(json!({}))).await;
        }
        return match outcome {
            RunAnswer::Done { result } if result.get("ok") == Some(&Value::Bool(true)) => {
                let items = result["fields"][field].as_array().and_then(|values| {
                    values
                        .iter()
                        .map(Value::as_str)
                        .collect::<Option<Vec<_>>>()
                        .filter(|list| list.iter().all(|item| valid_pick_item(item)))
                });
                match items {
                    Some(items) => answer(StatusCode::OK, json!({ "items": items })),
                    None => failure(StatusCode::BAD_GATEWAY, text::NOT_READY, json!({})),
                }
            }
            RunAnswer::Done { result }
                if result.get("ok") == Some(&Value::Bool(false))
                    && result.get("refused").and_then(Value::as_str) == Some("no_source") =>
            {
                let reason = result
                    .get("summary")
                    .and_then(Value::as_str)
                    .filter(|summary| !summary.trim().is_empty())
                    .unwrap_or(NO_SOURCE_REASON);
                answer(
                    StatusCode::FORBIDDEN,
                    json!({ "ok": false, "refused": "no_source", "error": reason }),
                )
            }
            RunAnswer::Done { result }
                if result.get("ok") == Some(&Value::Bool(false))
                    && result.get("greyed") == Some(&Value::Bool(true)) =>
            {
                answer(StatusCode::OK, json!({ "items": [] }))
            }
            RunAnswer::Failed { reason } if known_unavailable_failure_code(&reason).is_some() => {
                answer(StatusCode::OK, json!({ "items": [] }))
            }
            RunAnswer::Unavailable => failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({})),
            _ => failure(StatusCode::BAD_GATEWAY, text::NOT_READY, json!({})),
        };
    }
    let (collection, key) = match list.as_str() {
        "labs.list" => ("switches", "name"),
        _ => return failure(StatusCode::NOT_IMPLEMENTED, text::NOT_READY, json!({})),
    };
    let inputs = json!({});
    if catalogue.vet_inputs(&list, &inputs, &AdminLists::new()).is_err() {
        return bad();
    }
    let effective = resolve(server, caller, &list, &inputs);
    if effective.risk != "read" || effective.long || effective.cuts || effective.root != "none" {
        return bad();
    }
    let request = RunRequest {
        node, action: list, inputs, risk: effective.risk, job: false, step_up: false, request_key: String::new(),
        admin_id: caller.user_id.clone(), admin_name: caller.username.clone(),
    };
    match parts.runner.run(request).await {
        RunAnswer::Done { result } if result["ok"] == true => {
            let items = result["fields"][collection].as_array()
                .and_then(|values| values.iter().map(|value| value[key].as_str()).collect::<Option<Vec<_>>>());
            match items {
                Some(items) => answer(StatusCode::OK, json!({ "items": items })),
                None => failure(StatusCode::BAD_GATEWAY, text::NOT_READY, json!({})),
            }
        }
        RunAnswer::Unavailable => failure(StatusCode::NOT_IMPLEMENTED, text::NOT_READY, json!({})),
        _ => failure(StatusCode::BAD_GATEWAY, text::NOT_READY, json!({})),
    }
}

/// The primary's own rules on top of the catalogue's `when` rules (§3.5): a pair code for an
/// admin, or for a person the primary cannot name, is `danger`; demoting oneself cuts the connection.
fn resolve(server: &Server, caller: &Caller, action: &str, inputs: &Value) -> crate::policy::AdminEffective {
    let mut effective = server.policy.admin_actions.effective(action, inputs);
    let named = |field: &str| inputs.get(field).and_then(Value::as_str).unwrap_or_default().to_string();
    if matches!(action, "signal.pair-code" | "chat.pair-code") && server.admin.parts().directory.role_of(&named("user")).as_deref() != Some("user") && risk_rank(&effective.risk) < risk_rank("danger") {
        effective.risk = "danger".to_string();
    }
    if action == "node.user.demote" && named("name") == caller.username {
        effective.cuts = true;
    }
    effective
}

/// What a reset's answer may not carry: a chat reset goes to the person's own chat only (T21),
/// while a hand-over reset keeps only `once.link` for the first answer and scrubs fields and logs.
fn scrub(action: &str, inputs: &Value, result: &Value) -> Value {
    if action != "node.user.reset" {
        return result.clone();
    }
    fn clean(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter(|(name, _)| {
                        let name = name.to_ascii_lowercase();
                        !["once", "link", "url", "token", "code", "secret"].iter().any(|word| name.contains(word))
                    })
                    .map(|(name, value)| (name.clone(), clean(value)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().filter(|item| !item.as_str().is_some_and(|line| line.contains("://") || line.contains("/invite") || line.contains("/reset"))).map(clean).collect()),
            Value::String(line) if line.contains("://") || line.contains("/invite") || line.contains("/reset") => Value::Null,
            other => other.clone(),
        }
    }
    let hand_over = inputs.get("handOver") == Some(&Value::Bool(true))
        && !inputs.get("channel").and_then(Value::as_str).is_some_and(|ch| !ch.is_empty());
    let mut cleaned = clean(result);
    if hand_over
        && let Some(link) = result.pointer("/once/link").and_then(Value::as_str).filter(|s| !s.is_empty())
        && let Some(map) = cleaned.as_object_mut()
    {
        map.insert("once".to_string(), json!({ "link": link }));
    }
    cleaned
}

fn decorate_once(action: &str, headers: &HeaderMap, mut once: Value) -> Value {
    if !matches!(action, "node.user.invite" | "node.user.reset") {
        return once;
    }
    let Some(map) = once.as_object_mut() else {
        return once;
    };
    if let Some(link) = map.get("link").and_then(Value::as_str).map(str::to_string) {
        let full = if link.starts_with('/')
            && let Some(base) = invite_base_origin(headers)
        {
            format!("{base}{link}")
        } else {
            link
        };
        if action == "node.user.invite"
            && !map.contains_key("qr")
            && let Some(svg) = crate::qr::svg(&full)
        {
            map.insert("qr".to_string(), Value::String(svg));
        }
        map.insert("link".to_string(), Value::String(full));
    }
    once
}

fn project_forge_status(
    server: &Server,
    caller: &Caller,
    headers: &HeaderMap,
    node: &str,
    response: &mut Value,
) {
    if response.get("ok").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let Some(fields) = response
        .get_mut("result")
        .and_then(|result| result.get_mut("fields"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let parts = server.admin.parts();
    let nodes = parts.fleet.nodes();
    let primary = authoritative_primary(parts.fleet.as_ref());
    let selected_name = nodes
        .iter()
        .find(|known| known.id == node)
        .map(|known| known.name.as_str());
    // The same password file and forge address the `/forge/` route uses (supervised: the native
    // forge's credential and the supervisor's live state).
    let local_password_ready = server.forge_password_file().map(|file| file.is_file());
    let forge_url = server.forge_url();
    let overlay = caller.reach == Reach::Overlay || server.through_proxy(headers);
    let context = if caller.key.is_some() || caller.client == "api" {
        crate::forge::AdminLinkContext::ApiKey
    } else if caller.client == "desktop" {
        let host = header_str(headers, header::HOST).map(str::trim).unwrap_or_default();
        crate::forge::AdminLinkContext::Desktop { host }
    } else {
        let origin = header_str(headers, header::ORIGIN).map(str::trim).unwrap_or_default();
        let may_sign_in = crate::forge::may_sign_in(
            &server.config.state_dir,
            server.owner_session(headers),
            headers,
        );
        crate::forge::AdminLinkContext::Web { origin, may_sign_in }
    };
    crate::forge::project_admin_link(
        fields,
        node,
        primary.as_deref(),
        selected_name,
        server.config.port,
        forge_url.as_deref(),
        local_password_ready,
        overlay,
        context,
    );
}

/// `admin/run`.
async fn run(server: &Arc<Server>, caller: &Caller, headers: &HeaderMap, bytes: &[u8], submission: Option<&rest::Submission>) -> Response {
    let admin = &server.admin;
    let catalogue = &server.policy.admin_actions;
    let parts = admin.parts();
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(bytes) else {
        admin.write(caller, Record { node: "-", action: "admin/run", inputs: json!({}), risk: "read", step_up: false, result: "refused: bad request".to_string(), job: None });
        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
    };
    // What the audit names of an unchecked request is cut short: a name the catalogue refuses may be anything.
    let text_of = |name: &str| body.get(name).and_then(Value::as_str).unwrap_or("-").chars().take(80).collect::<String>();
    let (node, action) = (text_of("node"), text_of("action"));
    let bad = |why: &str| {
        admin.write(caller, Record { node: &node, action: &action, inputs: json!({}), risk: "read", step_up: false, result: format!("refused: {why}"), job: None });
        failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({ "detail": why }))
    };
    let mut message = body.clone();
    message.insert("type".to_string(), json!("admin/run"));
    let lists = AdminLists::new();
    if let Err(why) = catalogue.vet_message(&Value::Object(message), &lists) {
        return bad(&why);
    }
    let inputs = body.get("inputs").cloned().unwrap_or_else(|| json!({}));
    if let Err(why) = catalogue.vet_inputs(&action, &inputs, &lists) {
        return bad(&why);
    }
    if action == "admin.key.mint" && submission.is_some() != inputs.get("scope").is_some() {
        return bad("invalid key scope");
    }
    let nonce = text_of("nonce");
    let shown = audit::redact(catalogue, &action, &inputs);
    if !parts.fleet.nodes().iter().any(|known| known.id == node) {
        admin.write(caller, Record { node: &node, action: &action, inputs: shown, risk: "read", step_up: false, result: "refused: unknown node".to_string(), job: None });
        return failure(StatusCode::NOT_FOUND, text::UNKNOWN_NODE, json!({}));
    }
    let effective = resolve(server, caller, &action, &inputs);
    let risk = effective.risk.clone();
    let refuse = |status: StatusCode, key: &str, why: &str, extra: Value| {
        admin.write(caller, Record { node: &node, action: &action, inputs: shown.clone(), risk: &risk, step_up: false, result: format!("refused: {why}"), job: None });
        failure(status, key, extra)
    };
    if action == "diag.bundle" && inputs.get("node").and_then(Value::as_str) != Some(node.as_str()) {
        return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "wrong node", json!({ "refused": "wrong_node" }));
    }
    if action.starts_with("chat.group.") {
        let home_owner = caller.owner || server.served_account().as_deref() == Some(&caller.user_id);
        if !home_owner || authoritative_primary(parts.fleet.as_ref()).as_deref() != Some(&node) {
            return refuse(StatusCode::FORBIDDEN, text::KEY_REFUSED, "group policy belongs to the primary owner", json!({}));
        }
    }
    let destructive = risk == "danger" || submission.is_some_and(|s| s.operation.destructive);
    let needs_step_up = destructive || (risk == "risky" && caller.reach == Reach::Overlay);
    let mut confirmed_key = false;
    if let Some(key) = caller.key.as_deref() {
        let scoped = submission.and_then(|_| parts.keys.scoped_grant(key, &caller.user_id, &caller.key_hash, &action));
        let permitted = if let Some(scope) = scoped {
            confirmed_key = scope == registry::Scope::Admin && destructive;
            keys::scoped_action(catalogue, &action, scope)
                && (scope != registry::Scope::Read || (risk == "read" && !effective.long && !effective.cuts))
                && (!needs_step_up || confirmed_key)
                && effective.root == "none"
        } else {
            // Existing records retain their exact allowlist and legacy Origin requirement.
            !needs_step_up && catalogue.key_may_hold(&action) && own_origin(server, headers)
                && parts.keys.allows(key, &caller.user_id, &caller.key_hash, &action)
        };
        if !permitted {
            return refuse(StatusCode::FORBIDDEN, text::KEY_REFUSED, "key", json!({}));
        }
    }
    if let Some(s) = submission {
        if action == "admin.key.mint" {
            let scope = inputs.get("scope").and_then(|v| serde_json::from_value(v.clone()).ok());
            let actions = inputs["actions"].as_array();
            if !scope.zip(actions).is_some_and(|(scope, actions)| actions.iter().all(|v|
                v.as_str().is_some_and(|a| keys::scoped_action(catalogue, a, scope)))) {
                return refuse(StatusCode::FORBIDDEN, text::KEY_REFUSED, "invalid grant", json!({}));
            }
        }
        if is_accounts_action(&action) && authoritative_primary(parts.fleet.as_ref()).as_deref() != Some(&node) {
            return refuse(StatusCode::FORBIDDEN, text::KEY_REFUSED, "wrong authority", json!({}));
        }
        if matches!(action.as_str(), "diag.bundle" | "energy.show" | "backup.destinations" |
            "services.restart" | "storage.clean" | "storage.usage" | "quiet-hours.set")
            && inputs.get("node").and_then(Value::as_str) != Some(node.as_str()) {
            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "target mismatch", json!({}));
        }
        if destructive && !s.confirmation_supplied() {
            return refuse(StatusCode::PRECONDITION_REQUIRED, text::BAD_REQUEST, "target confirmation required", json!({"code":"confirmation_required"}));
        }
        if s.confirmation_supplied() && !s.confirmed(&node, &inputs) {
            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "confirmation mismatch", json!({"code":"invalid_confirmation"}));
        }
    }
    // A move of the primary holds every node's lock until its job ends (§4.5, §5.2). Only a board
    // that reads member jobs to their end can see that end, so without one the move is not started
    // at all: nothing is sent and no lock is taken (row A30-F2 wires its caller and that board).
    if risk != "read" && lock::group_wide(&action, &inputs) && !admin.jobs.board().recovers_group_locks() {
        return refuse(StatusCode::NOT_IMPLEMENTED, text::NOT_READY, "group lock needs a job board", json!({}));
    }
    let target_node = if is_accounts_action(&action) {
        if caller.owner {
            return refuse(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, "accounts off", json!({}));
        }
        let Some(primary_id) = authoritative_primary(parts.fleet.as_ref()) else {
            return refuse(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, "primary unavailable", json!({}));
        };
        primary_id
    } else {
        node.clone()
    };
    // A repeated nonce does not run the action again. Its cached answer omits once-only output,
    // and a cached job answer is reconciled against durable receipt and index state first.
    // Independent clients of the same administrator never share a REST retry namespace.
    let canonical = submission.map(|_| rest::canonical_inputs(catalogue, &action, &inputs));
    let remember = submission.is_none_or(|s| s.operation.method != "GET") || body.contains_key("ask");
    let (receipt_actor, intent, request_key) = if !remember {
        (String::new(), String::new(), String::new())
    } else if let Some(canonical) = &canonical {
        let identity = if caller.owner { "owner" } else {
            web_login::bearer(header_str(headers, header::AUTHORIZATION)).unwrap_or_default()
        };
        let actor = crate::auth::sha256_hex(&json!(["admin/v1", caller.user_id, crate::auth::sha256_hex(identity), node]).to_string());
        let key = crate::auth::sha256_hex(&json!([actor, nonce]).to_string());
        (actor, rest::intent_digest(&action, &json!([canonical, body.get("ask"), body.get("confirm")])), key)
    } else {
        (caller.user_id.clone(), action.clone(), caller.request_key(&nonce))
    };
    let runs_as_job =
        (effective.long || effective.cuts) && !matches!(action.as_str(), "cert.renew" | "cert.revoke");
    let mut request = RunRequest { node: target_node.clone(), action: action.clone(), inputs: inputs.clone(), risk: risk.clone(), job: runs_as_job, step_up: false, request_key, admin_id: caller.user_id.clone(), admin_name: caller.username.clone() };
    let now = admin.clock.now();
    let claimed = if remember { admin.state().peek(&receipt_actor, &nonce, &node, &intent, request.job, now) } else { lock::Claim::Fresh };
    match claimed {
        lock::Claim::Answered(mut first) => {
            if let Some(job) = first.get("job").and_then(Value::as_str)
                && parts.runner.reconcile_cached_job(&request, job).await.is_err()
            {
                admin.write(caller, Record { node: &node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "failed".to_string(), job: None });
                return answer(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": "Could not reconcile the job receipt on the primary." }));
            }
            if action == "forge.status" {
                project_forge_status(server, caller, headers, &node, &mut first);
            }
            if action == "dashboard.summary" {
                project_developer_capability(&mut first);
            }
            crate::sidecars::sanitize_admin_sidecar_response(&action, &mut first);
            if submission.is_some() {
                admin.write(caller, Record { node: &node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "replayed".into(), job: first["job"].as_str() });
            }
            return answer(StatusCode::OK, first);
        }
        lock::Claim::Conflict => return refuse(StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({})),
        lock::Claim::Running => return refuse(StatusCode::CONFLICT, text::SAME_NONCE_RUNNING, "nonce running", json!({})),
        lock::Claim::Fresh => {}
    }
    if (effective.root == "none" || action == "host.setup") && request.job
        && let Some(job) = parts.runner.local_receipt(&request).await
    {
        if submission.is_some() {
            admin.write(caller, Record { node: &node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "replayed".into(), job: Some(&job) });
        }
        return answer(StatusCode::OK, json!({ "ok": true, "job": job, "risk": risk }));
    }
    let mut stepped = false;
    if needs_step_up && !confirmed_key {
        let given = body.get("stepUp").and_then(Value::as_str).filter(|given| !given.is_empty());
        if caller.owner {
            // Accounts off, at the node itself: the node's own name stands for the password.
            let name = parts.fleet.nodes().into_iter().find(|known| known.id == node).map(|known| known.name).unwrap_or_default();
            match given {
                None => return refuse(StatusCode::PRECONDITION_REQUIRED, text::NODE_NAME_WRONG, "step-up required", json!({ "stepUp": "required", "risk": risk, "confirm": "nodeName" })),
                Some(typed) if !crate::auth::same_secret(typed.trim(), &name) => return refuse(StatusCode::FORBIDDEN, text::NODE_NAME_WRONG, "node name", json!({})),
                Some(_) => {}
            }
        } else {
            if !parts.step_up.has_password(&caller.user_id) {
                return refuse(StatusCode::FORBIDDEN, text::NEEDS_PASSWORD, "no password", json!({ "needsPassword": true }));
            }
            let Some(token) = given else {
                return refuse(StatusCode::PRECONDITION_REQUIRED, text::STEP_UP_REFUSED, "step-up required", json!({ "stepUp": "required", "risk": risk }));
            };
            let hash = crate::auth::sha256_hex(&canonical.as_ref().unwrap_or(&inputs).to_string());
            match parts.step_up.consume(&caller.user_id, &action, &hash, &node, token) {
                Ok(()) => {}
                Err(StepUpFail::Locked) => return refuse(StatusCode::TOO_MANY_REQUESTS, text::STEP_UP_LOCKED, "step-up locked", json!({})),
                Err(StepUpFail::Invalid) => return refuse(StatusCode::FORBIDDEN, text::STEP_UP_REFUSED, "step-up", json!({})),
            }
        }
        stepped = true;
    }
    let claimed = if remember { admin.state().claim(&receipt_actor, &nonce, &node, &intent, request.job, now) } else { lock::Claim::Fresh };
    match claimed {
        lock::Claim::Fresh => {}
        lock::Claim::Conflict => return refuse(StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({})),
        lock::Claim::Running | lock::Claim::Answered(_) => {
            return refuse(StatusCode::CONFLICT, text::SAME_NONCE_RUNNING, "nonce running", json!({}));
        }
    }
    // One changing action per node at a time; reads never wait for it and never take it (RQ-24.1, RQ-24.2).
    let changing = risk != "read";
    // A move of the primary changes every node, so it holds every node's lock, all or none.
    let locked: Vec<String> = if !changing {
        Vec::new()
    } else if lock::group_wide(&action, &inputs) {
        std::iter::once(target_node.clone()).chain(parts.fleet.nodes().into_iter().map(|known| known.id).filter(|id| *id != target_node)).collect()
    } else {
        vec![target_node.clone()]
    };
    if changing {
        let held_jobs: Vec<String> = {
            let state = admin.state();
            let mut seen = Vec::new();
            for each in &locked {
                if let Some(job) = state.holder(each).and_then(|held| held.job)
                    && !seen.contains(&job)
                {
                    seen.push(job);
                }
            }
            seen
        };
        for held_job in held_jobs {
            if let Ok(record) = admin.jobs.board().job(&held_job).await {
                jobs::release_ended(server, std::slice::from_ref(&record));
            }
        }
        let holder = lock::Holder { user_id: caller.user_id.clone(), username: caller.username.clone(), action: action.clone(), since: now, job: None };
        let taken = admin.state().take_all(&locked, holder);
        if let Err((busy, held)) = taken {
            admin.state().forget(&receipt_actor, &nonce);
            let message = text::say(text::BUSY, &[("admin", &held.username), ("action", &held.action), ("node", &busy), ("since", &audit::stamp(held.since))]);
            admin.write(caller, Record { node: &node, action: &action, inputs: shown.clone(), risk: &risk, step_up: stepped, result: "refused: busy".to_string(), job: None });
            return answer(StatusCode::CONFLICT, json!({ "error": message, "busy": true, "holder": { "admin": held.username, "action": held.action, "since": audit::stamp(held.since) } }));
        }
    }
    request.step_up = stepped || confirmed_key;
    let outcome = if action.starts_with("admin.key.") {
        match parts.runner.allow_inline(&request).await {
            Ok(()) => key_actions::run(server, caller, headers, &action, &inputs).await,
            Err(reason) => RunAnswer::Failed { reason },
        }
    } else if matches!(action.as_str(), "cert.renew" | "cert.revoke") {
        match parts.runner.allow_inline(&request).await {
            Ok(()) => RunAnswer::Done {
                result: json!({
                    "ok": false,
                    "greyed": true,
                    "refused": "cert_lifecycle_unavailable",
                    "reason": CERT_LIFECYCLE_UNAVAILABLE_REASON,
                    "summary": CERT_LIFECYCLE_UNAVAILABLE_REASON,
                }),
            },
            Err(reason) => RunAnswer::Failed { reason },
        }
    } else if action == "cert.list" {
        run_cert_list(server, caller, headers, &node, request).await
    } else if action == "energy.show" {
        run_energy_show(server, request).await
    } else {
        parts.runner.run(request).await
    };
    let write = |result: &str, job: Option<&str>| admin.write(caller, Record { node: &node, action: &action, inputs: shown.clone(), risk: &risk, step_up: stepped, result: result.to_string(), job });
    let release = || {
        let mut state = admin.state();
        for each in &locked {
            state.release(each, None);
        }
    };
    match outcome {
        RunAnswer::Started { job, member } => {
            // Without a member job board no read here can see the job end, so the primary lets go
            // once the member has started it, and the member's own job record holds its node until
            // the job ends (`AdminJobs.change_holder`, §5.2). A group lock is never let go here:
            // without such a board it is refused before anything runs, above.
            if member && locked.len() == 1 && !admin.jobs.board().tracks_member_jobs() {
                release();
            } else {
                admin.state().bind_group(&locked, &job);
            }
            write("ok", Some(&job));
            let first = json!({ "ok": true, "job": job, "risk": risk });
            admin.state().answer(&receipt_actor, &nonce, first.clone());
            answer(StatusCode::ACCEPTED, first)
        }
        RunAnswer::Done { result } => {
            release();
            let ok = match result.get("ok") {
                None => true,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => false,
            };
            if !ok && result.get("refused").and_then(Value::as_str) == Some("no_source") {
                admin.state().forget(&receipt_actor, &nonce);
                write("refused: no source", None);
                let reason = result
                    .get("summary")
                    .and_then(Value::as_str)
                    .filter(|summary| !summary.trim().is_empty())
                    .unwrap_or(NO_SOURCE_REASON);
                return answer(
                    StatusCode::FORBIDDEN,
                    json!({ "ok": false, "refused": "no_source", "error": reason }),
                );
            }
            if !ok
                && action == "energy.show"
                && result.get("greyed").and_then(Value::as_bool) == Some(true)
            {
                admin.state().forget(&caller.user_id, &nonce);
                write("failed", None);
                return answer(
                    StatusCode::OK,
                    json!({
                        "ok": true,
                        "risk": risk,
                        "result": {
                            "ok": true,
                            "summary": ENERGY_UNAVAILABLE_REASON,
                            "fields": {
                                "quiet_hours": Value::Null,
                                "telemetry_unavailable": true,
                                "telemetry_reason_code": "unsupported",
                                "quiet_hours_unavailable": true,
                            },
                            "log": [],
                        },
                    }),
                );
            }
            write(if ok { "ok" } else { "failed" }, None);
            let mut result = scrub(&action, &inputs, &result);
            if action == "forge.status"
                && let Some(fields) = result.get_mut("fields").and_then(Value::as_object_mut)
            {
                fields.remove("adminUrl");
                fields.remove("linkRefused");
            }
            let once = result.as_object_mut().and_then(|fields| fields.remove("once"));
            let mut first = json!({ "ok": ok, "result": result, "risk": risk });
            if ok && action == "dashboard.summary" {
                project_developer_capability(&mut first);
            }
            if ok {
                crate::sidecars::sanitize_admin_sidecar_response(&action, &mut first);
            }
            admin.state().answer(&receipt_actor, &nonce, first.clone());
            if ok && action == "forge.status" {
                project_forge_status(server, caller, headers, &node, &mut first);
            }
            if ok && (submission.is_none() || caller.key.is_none()) && let Some(once) = once {
                first["result"]["once"] = decorate_once(&action, headers, once);
            }
            answer(StatusCode::OK, first)
        }
        RunAnswer::Failed { reason } => {
            release();
            admin.state().forget(&receipt_actor, &nonce);
            write("failed", None);
            if action == "energy.show"
                && let Some(code) = known_unavailable_failure_code(&reason)
            {
                return answer(
                    StatusCode::OK,
                    json!({
                        "ok": true,
                        "risk": risk,
                        "result": {
                            "ok": true,
                            "summary": ENERGY_UNAVAILABLE_REASON,
                            "fields": {
                                "quiet_hours": Value::Null,
                                "telemetry_unavailable": true,
                                "telemetry_reason_code": code,
                                "quiet_hours_unavailable": true,
                            },
                            "log": [],
                        },
                    }),
                );
            }
            answer(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": reason }))
        }
        RunAnswer::Unavailable => {
            release();
            admin.state().forget(&receipt_actor, &nonce);
            write("failed", None);
            failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_unavailable_failure_code_tracks_hop_formatter_strings() {
        assert_eq!(
            known_unavailable_failure_code(&hop::text("hop.unreachable", "node-beta")),
            Some("node_unreachable")
        );
        assert_eq!(
            known_unavailable_failure_code(&hop::text("hop.transport", "node-beta")),
            Some("node_unreachable")
        );
        assert_eq!(
            known_unavailable_failure_code(&hop::text("hop.no_pairing", "node-beta")),
            Some("node_unpaired")
        );
        assert_eq!(
            known_unavailable_failure_code(
                "This node runs 0.9.9; update it to use this page."
            ),
            Some("unsupported")
        );
        assert_eq!(
            known_unavailable_failure_code(&hop::text("hop.sign", "node-beta")),
            None
        );
        assert_eq!(
            known_unavailable_failure_code(&hop::text("hop.garbled", "node-beta")),
            None
        );
    }
}
