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
pub mod ask_actions;
pub mod ask_pages;
mod audit;
pub mod emergency;
pub mod hop;
mod job_process;
pub mod jobs;
pub mod key_actions;
pub mod keys;
mod job_runner;
mod lock;
pub mod messages;
pub mod openapi;
mod operations;
pub mod native_runner;
pub mod placement;
pub mod ratelimit;
pub mod registry;
mod rest_adapters;
mod surfaces;
mod discovery;
mod rest;
pub mod runtime;
mod seams;
mod telemetry_export;
pub(crate) mod text;
mod traces;
pub mod warm_worker;
pub mod wire_json;

use std::collections::BTreeMap;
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
pub use audit::UPLOAD;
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
pub use seams::DurableReceipt;
pub use seams::Receipt;
pub use seams::Fleet;
pub use seams::Keys;
pub use seams::NodeInfo;
pub use seams::ChoicesError;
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
    /// Ask's acting path (proposal, review, confirm, cancel, run of a review): off by default, the 0.9.11
    /// advisor mode (`ask::ACTING_ENV`, read once at start). Off, the box only answers, explains and links.
    pub ask_acting: bool,
    /// The emergency page's actions on a secondary (row A31).
    pub emergency: Arc<dyn emergency::Emergency>,
}

/// The node list of a primary that knows only itself: its id from the node-id file, read at each
/// request, and `primary` when there is none.
struct LocalNode;

impl Fleet for LocalNode {
    fn nodes(&self) -> Vec<NodeInfo> {
        let id = ragon_node_locator::home_dir()
            .map(|home| home.join(".config").join("dreamference").join("node-id"))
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

/// A value the node offered for a catalogue picker: a folder or repository may carry `/`, but
/// never a control character, and it is bounded like every other pick value.
fn picker_choice_ok(value: &str) -> bool {
    (1..=256).contains(&value.chars().count())
        && !value.chars().any(|ch| matches!(ch as u32, 0x00..=0x1f | 0x7f..=0x9f))
}

/// The node's own lists for the picked values of a request that carry a `/`: the catalogue passes
/// such a value only when its list holds exactly it. Every other value needs no list here (the
/// node checks it), and a list that does not come leaves the value refused.
async fn lists_for_slashes(server: &Server, node: &str, action: &str, inputs_value: &Value, caller: &Caller, headers: &HeaderMap, named_route: bool) -> Result<AdminLists, ()> {
    let catalogue = &server.policy.admin_actions;
    let parts = server.admin.parts();
    let mut lists = AdminLists::new();
    let (Some(entry), Some(inputs)) = (catalogue.actions().get(action), inputs_value.as_object()) else { return Ok(lists) };
    let mut sources = std::collections::BTreeSet::new();
    for (field, value) in inputs {
        let slashed = |item: &Value| item.as_str().is_some_and(|text| text.contains('/'));
        if !slashed(value) && !value.as_array().is_some_and(|items| items.iter().any(slashed)) {
            continue;
        }
        let kind = entry["inputs"][field].as_str().unwrap_or_default().trim_end_matches('?');
        let Some(list) = kind.strip_prefix("list:").unwrap_or(kind).strip_prefix("pick:") else { continue };
        // The web server answers these itself, and no value of theirs has a `/`.
        if matches!(list, "node.list" | "cert.list" | "admin.keys") || is_accounts_pick(list) {
            continue;
        }
        sources.insert(list);
    }
    if !sources.is_empty() && caller.key.is_some() {
        let effective = resolve(server, caller, action, inputs_value);
        key_confirmation(server, caller, headers, named_route, action, inputs_value, &effective).ok_or(())?;
        let record = live_key_record(&parts, caller).ok_or(())?;
        // No list here is the primary's alone (`is_accounts_pick` is left out above).
        let granted = |op: &registry::Operation| discovery::granted(server, caller, Some(&record), op);
        if !sources.iter().all(|list| discovery::picker_permitted(list, granted)) {
            return Err(());
        }
    }
    // After both grants: an answer before them must not depend on which nodes are paired.
    // Without a list to read, no node is looked up here: the action's grant is not checked yet.
    if sources.is_empty() || !parts.fleet.nodes().iter().any(|known| known.id == node) {
        return Ok(lists);
    }
    for list in sources {
        let admin = (caller.user_id.clone(), caller.username.clone());
        if let Ok(Some(items)) = parts.runner.read_choices(node.to_string(), list.to_string(), admin).await {
            lists.insert(list.to_string(), items.into_iter().filter(|item| picker_choice_ok(item)).collect());
        }
    }
    Ok(lists)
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

/// Whether Admin's answer to this action shows a link: a reset that goes to the person's chat does not.
fn shows_link(action: &str, inputs: &Value) -> bool {
    let chat = || inputs.get("channel").and_then(Value::as_str).is_some_and(|channel| !channel.is_empty());
    action == "node.user.invite" || (action == "node.user.reset" && inputs.get("handOver") == Some(&Value::Bool(true)) && !chat())
}

/// What an invite or reset link starts with; None when no address here is fit for it. The person has
/// no account yet, is on another machine and types a password behind the link, so it is an HTTPS address
/// whose pages open without a sign-in: the one the admin's own page is on, or `lan`, this server's on
/// its network. The internet page asks for a sign-in first, so it always gives way to `lan`. An admin at
/// a loopback address without `lan` gets a link that is good on this machine only.
///
/// `proxied`: whether a proxy in front says that it was reached over HTTPS, None without one. The page is
/// refused through a proxy that does not say so (invite.rs), so its address is not given out.
fn invite_base_origin(headers: &HeaderMap, public: bool, front: bool, proxied: Option<bool>, lan: Option<String>) -> Option<String> {
    if public {
        return lan;
    }
    let origin = header_str(headers, header::ORIGIN).map(|origin| origin.trim().trim_end_matches('/')).unwrap_or_default();
    if let Some(host) = origin.strip_prefix("https://").filter(|host| proxied != Some(false) && !loopback_host(host)) {
        return Some(format!("https://{host}"));
    }
    if lan.is_some() {
        return lan;
    }
    let page = origin.strip_prefix("https://").map(|host| ("https", host)).or_else(|| origin.strip_prefix("http://").map(|host| ("http", host)));
    // The desktop app's own origin is no address: what it asks is in `Host`, behind an HTTPS `front` or here.
    let host = header_str(headers, header::HOST).map(|host| host.trim().trim_end_matches('/')).unwrap_or_default();
    let (scheme, host) = page.unwrap_or((if front { "https" } else { "http" }, host));
    (!host.is_empty() && (loopback_host(host) || (page.is_none() && front && proxied == Some(true)))).then(|| format!("{scheme}://{host}"))
}

/// Whether a `Host` (with or without a port) names the machine it is read on.
pub(crate) fn loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host.split(':').next().unwrap_or(host),
    }
    .to_ascii_lowercase();
    name == "localhost" || name.ends_with(".localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback())
}

/// The audit of a node with no home folder: nothing can be written, and that is said once per line.
struct NoAudit;

impl AuditSink for NoAudit {
    fn record(&self, _line: &Value) {
        eprintln!("ragon web: no home folder, so the admin audit line was not written");
    }
}

/// Where a v1 replay key stands (the design table in the Ask actions report): `Reserved` sent nothing,
/// `Dispatched` was handed to the runner without a recorded answer, `Retryable` got an ambiguous
/// failure the spec lets an identical retry repeat, `Answered` holds the first answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum ClaimPhase {
    #[default]
    Reserved,
    Dispatched,
    Retryable,
    Answered,
}

/// What a reviewed submission's ticket fixed, kept with its claim so a restart (which loses the
/// in-memory tickets) can rebuild the exact runner request: pinned fleet members, the fleet snapshot
/// the confirmation names, and the member the review was made from.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct AskBinding {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    picked_nodes: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    members: Vec<(String, String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<String>,
}

impl AskBinding {
    fn members(&self) -> Vec<ask_actions::FleetMember> {
        self.members
            .iter()
            .map(|(id, name, revision)| ask_actions::FleetMember { id: id.clone(), name: name.clone(), revision: revision.clone() })
            .collect()
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct DurableV1Claim {
    at: u64,
    intent: String,
    #[serde(default)]
    phase: ClaimPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ask: Option<AskBinding>,
}

/// A review ticket that was handed to the runner, keyed by a digest of (administrator, ticket), so
/// neither a restart nor a second card can make the page say "Nothing ran" about it.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct DurableTicket {
    at: u64,
    key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job: Option<String>,
}

/// The contents of `admin-v1-intents.json`.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct V1Store {
    #[serde(default)]
    claims: std::collections::HashMap<String, DurableV1Claim>,
    #[serde(default)]
    tickets: std::collections::HashMap<String, DurableTicket>,
}

/// A change to a dispatched-ticket record, written with its claim's phase.
enum TicketChange {
    /// Insert unless a record exists (a ticket handed over under another key keeps that key).
    Insert(DurableTicket),
    /// Name the job the ticket started.
    SetJob(String),
    /// Remove the record this request inserted (nothing was sent).
    Remove,
}

/// The fallback `Operation` of a job whose board record cannot be read yet.
fn queued_operation(job: &str, node: &str, action: &str, now: u64) -> Value {
    json!({
        "id": job,
        "node": node,
        "action": action,
        "state": "queued",
        "cancellable": !jobs::NO_CANCEL.contains(&action),
        "submittedAt": audit::stamp(now),
        "startedAt": Value::Null,
        "endedAt": Value::Null,
        "result": Value::Null,
        "error": Value::Null,
        "children": [],
    })
}

/// How binding a replay key went.
enum V1Bind {
    /// No claim existed: this request created it (`Reserved`).
    Created,
    /// The same intent was already bound; its phase and binding are unchanged.
    Existing(DurableV1Claim),
    /// Another intent holds the key.
    Conflict,
}

/// Whether `admin-v1-intents.json` was read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StoreLoad {
    NotYet,
    Loaded,
    /// Present but unreadable or corrupt: never overwritten, and every v1 change is refused.
    Broken,
}

fn ticket_digest(user_id: &str, ticket: &str) -> String {
    crate::auth::sha256_hex(&json!(["admin-v1-ticket", user_id, ticket]).to_string())
}

/// Writes `name` in `dir` through a private temporary file, fsync and rename (and a directory fsync
/// on Unix), so a claim is on disk before the action it guards is handed to the runner.
fn write_private_file_synced(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{name}.{}", hop::fresh_nonce()));
    let wrote = (|| {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, dir.join(name))?;
        #[cfg(unix)]
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if wrote.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    wrote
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
    /// The Ask Ragon box's reviews, rates and running actions (§18.2).
    ask: Mutex<ask_actions::Desk>,
    /// Cached 32-byte node-private HMAC key loaded from `state_dir/admin-v1-intent.key`.
    v1_key: std::sync::OnceLock<[u8; 32]>,
    /// 24-hour v1 `(request_key -> DurableV1Claim)` claims and dispatched tickets persisted in
    /// `state_dir/admin-v1-intents.json`.
    v1_intents: Mutex<(StoreLoad, V1Store)>,
    /// The per-credential rate limit (row X13).
    limiter: Mutex<ratelimit::Limiter>,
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
                ask_acting: ask::acting_from_env(),
                emergency: Arc::new(emergency::NoEmergency),
            }),
            state: Arc::new(Mutex::new(lock::State::default())),
            conversations: ask::Conversations::default(),
            ask: Mutex::new(ask_actions::Desk::default()),
            v1_key: std::sync::OnceLock::new(),
            v1_intents: Mutex::new((StoreLoad::NotYet, V1Store::default())),
            limiter: Mutex::new(ratelimit::Limiter::new(ratelimit::Limits::from_env())),
            clock,
        }
    }

    /// Sets the rate limits (tests, and a later settings row).
    pub fn set_rate_limits(&self, limits: ratelimit::Limits) {
        self.limiter.lock().unwrap_or_else(|e| e.into_inner()).set_limits(limits);
    }

    fn v1_intent_key(&self, state_dir: &Path) -> [u8; 32] {
        *self.v1_key.get_or_init(|| {
            // A state directory not made yet must not leave a key that lives only in this process:
            // after a restart every bound request id would read as a changed intent.
            let _ = std::fs::create_dir_all(state_dir);
            let path = state_dir.join("admin-v1-intent.key");
            if let Ok(existing) = std::fs::read(&path)
                && existing.len() == 32
            {
                let mut key = [0u8; 32];
                key.copy_from_slice(&existing);
                return key;
            }
            let generated: [u8; 32] = rand::random();
            let tmp = state_dir.join(format!(".admin-v1-intent.key.{}", hop::fresh_nonce()));
            let created = {
                #[cfg(unix)]
                {
                    use std::io::Write;
                    use std::os::unix::fs::OpenOptionsExt;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&tmp)
                        .and_then(|mut f| f.write_all(&generated))
                }
                #[cfg(not(unix))]
                {
                    std::fs::write(&tmp, &generated)
                }
            };
            if created.is_ok() {
                #[cfg(unix)]
                {
                    let _ = std::fs::hard_link(&tmp, &path);
                }
                #[cfg(not(unix))]
                if !path.exists() {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
            let _ = std::fs::remove_file(&tmp);
            if let Ok(existing) = std::fs::read(&path)
                && existing.len() == 32
            {
                let mut key = [0u8; 32];
                key.copy_from_slice(&existing);
                return key;
            }
            generated
        })
    }

    /// Runs `change` on the loaded store and writes it before returning; the in-memory copy changes only
    /// when the write succeeded. `Err` when the file is unreadable or the write failed: the caller sends nothing.
    fn v1_store<R>(&self, state_dir: &Path, now: u64, change: impl FnOnce(&mut V1Store) -> (R, bool)) -> Result<R, ()> {
        let mut guard = self.v1_intents.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.0 == StoreLoad::NotYet {
            match std::fs::read(state_dir.join("admin-v1-intents.json")) {
                Ok(raw) => match serde_json::from_slice::<V1Store>(&raw) {
                    Ok(disk) => {
                        guard.1 = disk;
                        guard.0 = StoreLoad::Loaded;
                    }
                    Err(_) => guard.0 = StoreLoad::Broken,
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => guard.0 = StoreLoad::Loaded,
                Err(_) => guard.0 = StoreLoad::Broken,
            }
        }
        if guard.0 == StoreLoad::Broken {
            eprintln!("ragon web: admin-v1-intents.json cannot be read, so v1 changes are refused until it is repaired or removed");
            return Err(());
        }
        let mut next = guard.1.clone();
        let before = next.claims.len() + next.tickets.len();
        next.claims.retain(|_, claim| now.saturating_sub(claim.at) < lock::REST_RECEIPT_KEEP);
        next.tickets.retain(|_, ticket| now.saturating_sub(ticket.at) < lock::REST_RECEIPT_KEEP);
        let expired = next.claims.len() + next.tickets.len() != before;
        let (result, dirty) = change(&mut next);
        if dirty || expired {
            let bytes = serde_json::to_vec(&next).map_err(|_| ())?;
            write_private_file_synced(state_dir, "admin-v1-intents.json", &bytes).map_err(|_| ())?;
        }
        guard.1 = next;
        Ok(result)
    }

    fn v1_claim(&self, state_dir: &Path, request_key: &str, now: u64) -> Result<Option<DurableV1Claim>, ()> {
        self.v1_store(state_dir, now, |store| (store.claims.get(request_key).cloned(), false))
    }

    /// Binds `request_key` to `intent` (`Reserved`) unless a claim exists: the same intent keeps its
    /// phase, another intent is a conflict. A bound claim is never removed before it expires.
    fn bind_v1_intent(&self, state_dir: &Path, request_key: &str, intent: &str, ask: Option<AskBinding>, now: u64) -> Result<V1Bind, ()> {
        self.v1_store(state_dir, now, |store| match store.claims.get(request_key) {
            Some(claim) if claim.intent == intent => (V1Bind::Existing(claim.clone()), false),
            Some(_) => (V1Bind::Conflict, false),
            None => {
                store.claims.insert(
                    request_key.to_owned(),
                    DurableV1Claim { at: now, intent: intent.to_owned(), phase: ClaimPhase::Reserved, answer: None, ask },
                );
                (V1Bind::Created, true)
            }
        })
    }

    /// Moves a bound claim to `phase` (keeping an answer unless one is given); with `ticket`, also
    /// changes the dispatched-ticket record in the same write. `Ok(true)` when a ticket record was inserted.
    fn set_v1_phase(
        &self,
        state_dir: &Path,
        request_key: &str,
        phase: ClaimPhase,
        answer: Option<Value>,
        ticket: Option<(String, TicketChange)>,
        now: u64,
    ) -> Result<bool, ()> {
        self.v1_store(state_dir, now, |store| {
            if let Some(claim) = store.claims.get_mut(request_key) {
                claim.phase = phase;
                if answer.is_some() {
                    claim.answer = answer;
                }
            }
            let mut inserted = false;
            match ticket {
                Some((digest, TicketChange::Insert(record))) => {
                    if !store.tickets.contains_key(&digest) {
                        store.tickets.insert(digest, record);
                        inserted = true;
                    }
                }
                Some((digest, TicketChange::SetJob(job))) => {
                    if let Some(record) = store.tickets.get_mut(&digest) {
                        record.job = Some(job);
                    }
                }
                Some((digest, TicketChange::Remove)) => {
                    store.tickets.remove(&digest);
                }
                None => {}
            }
            (inserted, true)
        })
    }

    /// The dispatched-ticket record of `ticket` for this administrator, if any (`Err`: store unreadable).
    fn v1_ticket(&self, state_dir: &Path, user_id: &str, ticket: &str, now: u64) -> Result<Option<DurableTicket>, ()> {
        let digest = ticket_digest(user_id, ticket);
        self.v1_store(state_dir, now, |store| (store.tickets.get(&digest).cloned(), false))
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

    fn ask(&self) -> std::sync::MutexGuard<'_, ask_actions::Desk> {
        self.ask.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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
#[derive(Clone)]
pub(super) struct Caller {
    user_id: String,
    username: String,
    /// The API key's name when the credential is a key.
    key: Option<String>,
    /// SHA-256 of the key's value (empty for a person), which the key's rules are bound to.
    key_hash: String,
    client: &'static str,
    reach: Reach,
    /// Whether the socket peer can speak for a proxy on this node.
    loopback_peer: bool,
    /// Accounts are off: the node's own session, confirmed by the node's name.
    owner: bool,
    /// The screened words when the Ask Ragon box prepared the request (§18.2).
    ask: Option<String>,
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

fn answer_with_location(status: StatusCode, location: &str, body: Value) -> Response {
    let mut response = answer(status, body);
    if let Ok(loc) = axum::http::HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, loc);
    }
    response
}

/// The primary move's own answer (`MovePrimary.run`: ok, primary, steps, manual) as the Operation's
/// `result.move`, or nothing when the record does not carry a whole one.
fn move_answer(result: &Value) -> Option<Value> {
    let ok = result.get("ok")?.as_bool()?;
    let primary = result.get("primary")?.as_str()?;
    let steps = result
        .get("steps")?
        .as_array()?
        .iter()
        .map(|line| {
            Some(json!({
                "step": line.get("step")?.as_str()?,
                "ok": line.get("ok")?.as_bool()?,
                "summary": line.get("summary").and_then(Value::as_str).unwrap_or_default(),
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let manual = result
        .get("manual")?
        .as_array()?
        .iter()
        .map(|line| line.as_str().map(|text| json!(text)))
        .collect::<Option<Vec<_>>>()?;
    let mut answer = json!({ "ok": ok, "primary": primary, "steps": steps, "manual": manual });
    if ok && result.get("companySignInCarried").and_then(Value::as_bool) == Some(true) {
        answer["companySignInCarried"] = json!(true);
    }
    Some(answer)
}

fn project_v1_operation(
    job_id: &str,
    target_node: &str,
    action: &str,
    submitted_at: u64,
    board_record: Option<&Value>,
) -> Result<Value, Response> {
    let base_cancellable = !jobs::NO_CANCEL.contains(&action);
    let Some(record) = board_record else {
        return Ok(json!({
            "id": job_id,
            "node": target_node,
            "action": action,
            "state": "queued",
            "cancellable": base_cancellable,
            "submittedAt": audit::stamp(submitted_at),
            "startedAt": Value::Null,
            "endedAt": Value::Null,
            "result": Value::Null,
            "error": Value::Null,
            "children": [],
        }));
    };
    if record.get("unknown") == Some(&Value::Bool(true)) {
        return Err(answer(
            StatusCode::BAD_GATEWAY,
            json!({ "error": { "code": "operation_state_unknown", "message": "Operation state could not be confirmed on the target node." } }),
        ));
    }
    let raw_state = record.get("state").and_then(Value::as_str).unwrap_or("unknown");
    let mapped_state = match raw_state {
        "queued" => "queued",
        "running" => "running",
        "cancelling" => "cancelling",
        "cancelled" => "cancelled",
        "done" | "succeeded" => "succeeded",
        "failed" | "interrupted" => "failed",
        _ => {
            return Err(answer(
                StatusCode::BAD_GATEWAY,
                json!({ "error": { "code": "operation_state_unknown", "message": "Operation state could not be confirmed on the target node." } }),
            ));
        }
    };
    let effective_action = record.get("action").and_then(Value::as_str).unwrap_or(action);
    let cancellable = !matches!(mapped_state, "cancelled" | "succeeded" | "failed")
        && !jobs::NO_CANCEL.contains(&effective_action)
        && record.get("cancellable") != Some(&Value::Bool(false));
    let started_at = record
        .get("startedAt")
        .or_else(|| record.get("started"))
        .and_then(Value::as_str);
    let ended_at = record
        .get("endedAt")
        .or_else(|| record.get("ended"))
        .and_then(Value::as_str);
    let submitted_str = record
        .get("submittedAt")
        .or_else(|| record.get("submitted"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| started_at.map(str::to_owned))
        .unwrap_or_else(|| audit::stamp(submitted_at));

    let result_val = if mapped_state == "succeeded" {
        let raw_res = record.get("result").cloned().unwrap_or_else(|| json!({}));
        let mut clean = scrub(effective_action, &json!({}), &raw_res);
        if let Some(map) = clean.as_object_mut() {
            map.remove("once");
        }
        let summary = clean.get("summary").and_then(Value::as_str).unwrap_or("").to_owned();
        let changed = clean
            .get("changed")
            .and_then(Value::as_bool)
            .or_else(|| clean.pointer("/fields/changed").and_then(Value::as_bool))
            .unwrap_or(true);
        let mut out = json!({ "summary": summary, "changed": changed });
        if let Some(rr) = clean
            .get("restartRequired")
            .and_then(Value::as_bool)
            .or_else(|| clean.pointer("/fields/restartRequired").and_then(Value::as_bool))
        {
            out["restartRequired"] = json!(rr);
        }
        if effective_action == "node.primary"
            && let Some(answer) = move_answer(&clean)
        {
            out["move"] = answer;
        }
        out
    } else if mapped_state == "failed"
        && effective_action == "node.primary"
        && let Some(raw) = record.get("result")
        && let Some(answer) = move_answer(raw)
    {
        // A refused, rolled-back or half-done move finishes as failed (AdminJobs.execute) and still
        // has its answer: the steps and the manual commands are what the admin needs next.
        let summary = raw.get("summary").and_then(Value::as_str).unwrap_or("").to_owned();
        json!({ "summary": summary, "changed": false, "move": answer })
    } else if mapped_state == "failed"
        && matches!(effective_action, "update.rollback" | "update.run" | "update.roll")
        && let Some(raw) = record.get("result")
        && let Some(changed) = raw.pointer("/fields/changed").and_then(Value::as_bool)
    {
        // An update or rollback can fail its health check and still leave the other version installed.
        let summary = raw.get("summary").and_then(Value::as_str).unwrap_or("");
        let summary = ask_actions::screen(summary).unwrap_or_default();
        json!({ "summary": summary, "changed": changed })
    } else if mapped_state == "cancelled"
        && let Some(raw) = record.get("result")
        && let Some(summary) = raw.get("summary").and_then(Value::as_str).and_then(|said| ask_actions::screen(said).ok())
    {
        // What the cancel did not stop. Unless the job said otherwise, it may have changed something.
        json!({ "summary": summary, "changed": raw.pointer("/fields/changed").and_then(Value::as_bool).unwrap_or(true) })
    } else {
        Value::Null
    };

    let error_val = if mapped_state == "failed" {
        let code = if raw_state == "interrupted" {
            "operation_interrupted"
        } else {
            "operation_failed"
        };
        let default_msg = if raw_state == "interrupted" {
            "Operation was interrupted."
        } else {
            "Operation failed."
        };
        let raw_msg = record
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| record.get("error").and_then(|e| e.get("message")).and_then(Value::as_str))
            .or_else(|| record.get("result").and_then(|r| r.get("summary")).and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_msg);
        let scrubbed_err = scrub(effective_action, &json!({}), &json!({ "summary": raw_msg }));
        let candidate = scrubbed_err
            .get("summary")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_msg);
        let msg = ask_actions::screen(candidate).unwrap_or_else(|_| default_msg.to_owned());
        json!({
            "code": code,
            "message": msg,
            "requestId": rest::current_request_id(),
        })
    } else {
        Value::Null
    };

    let children: Vec<String> = record
        .get("children")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().or_else(|| item.get("id").and_then(Value::as_str)).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    Ok(json!({
        "id": job_id,
        "node": record.get("node").and_then(Value::as_str).unwrap_or(target_node),
        "action": effective_action,
        "state": mapped_state,
        "cancellable": cancellable,
        "submittedAt": submitted_str,
        "startedAt": started_at,
        "endedAt": ended_at,
        "result": result_val,
        "error": error_val,
        "children": children,
    }))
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

/// Whether accounts are on, by the one reader the desktop app's session uses too (app_session.rs).
fn accounts_enabled(server: &Server) -> bool {
    crate::app_session::accounts_on(server.config.user_config.as_deref())
}

/// Asks the accounts service who the token is, now: no cache, so a demotion, a removal or a
/// revoked token takes effect on the next request (§3.2). The error says whether the service definitely refused the token (401, 403,
/// 404) rather than being unreachable or answering something unreadable.
async fn live_profile_checked(server: &Server, token: &str, reach: Reach) -> Result<Profile, bool> {
    let result = if reach == Reach::Public {
        server.login.public_admin_identity(token).await
    } else {
        server.login.as_user("GET", "/internal/admin/identity", token, None).await
    };
    let (status, profile) = result.map_err(|_| false)?;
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

/// The one credential a request came with.
fn credential_id(caller: &Caller, session: &str) -> String {
    if caller.owner {
        format!("owner:{session}")
    } else if caller.key.is_some() {
        format!("key:{}", caller.key_hash)
    } else {
        format!("session:{session}")
    }
}

/// Whose request IDs these are on the v1 routes: one administrator's one credential, on one node.
fn v1_actor(caller: &Caller, session: &str, node: &str) -> String {
    crate::auth::sha256_hex(&json!(["admin-actor-v1", caller.user_id, credential_id(caller, session), node]).to_string())
}

/// The durable key of one request ID of `actor`, on the board's receipts and the intent store.
fn v1_request_key(actor: &str, nonce: &str) -> String {
    crate::auth::sha256_hex(&json!(["admin-durable-v1", actor, nonce]).to_string())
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

/// The admin's one running box action; ends when the request's answer is sent.
struct AskRunning {
    server: Arc<Server>,
    user_id: String,
}

impl Drop for AskRunning {
    fn drop(&mut self) {
        self.server.admin.ask().end(&self.user_id);
    }
}

/// The change locks one request holds: let go when the request ends or is dropped before it handed them to a job.
struct HeldLocks {
    server: Arc<Server>,
    nodes: Vec<String>,
    held: std::sync::atomic::AtomicBool,
}

impl HeldLocks {
    fn let_go(&self) {
        if self.held.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let mut state = self.server.admin.state();
            for each in &self.nodes {
                state.release(each, None);
            }
        }
    }

    fn keep(&self) {
        self.held.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for HeldLocks {
    fn drop(&mut self) {
        self.let_go();
    }
}

/// Gives back a v1 memory claim that never got its answer when the request ends (also when its
/// connection drops before the change is sent); the durable phase then answers an identical retry.
struct UnansweredNonce {
    server: Arc<Server>,
    actor: String,
    nonce: String,
}

impl Drop for UnansweredNonce {
    fn drop(&mut self) {
        self.server.admin.state().forget_unanswered(&self.actor, &self.nonce);
    }
}

/// Runs the unsent claim's rollback if an asynchronous admission is cancelled.
struct OnDrop<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> OnDrop<F> {
    fn disarm(mut self) {
        self.0.take();
    }
}

impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(rollback) = self.0.take() {
            rollback();
        }
    }
}

const INTENT_CHANGED_REASON: &str = "This request id was already used for different inputs.";

/// The 409 for a request ID that already names something else. The v1 routes have one code for it,
/// `conflict`, whichever store found it; the page's `run` reads `refused` and `error`.
fn intent_changed(reason: Value, page: bool) -> Response {
    let body = if page {
        json!({ "ok": false, "refused": "intent_changed", "error": reason, "error_description": reason })
    } else {
        json!({ "error": { "code": "conflict", "message": reason } })
    };
    answer(StatusCode::CONFLICT, body)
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
        self.write_targeted_receipt(caller, None, None, record);
    }

    fn write_targeted(&self, caller: &Caller, selected_node: Option<&str>, record: Record<'_>) {
        self.write_targeted_receipt(caller, selected_node, None, record);
    }

    fn write_targeted_receipt(
        &self,
        caller: &Caller,
        selected_node: Option<&str>,
        receipt_id: Option<&str>,
        record: Record<'_>,
    ) {
        let event = audit::Event {
            time: self.clock.now(),
            user: &caller.username,
            user_id: &caller.user_id,
            client: caller.client,
            from: caller.reach.as_str(),
            via: caller.via(),
            key: caller.key.as_deref(),
            node: record.node,
            selected_node,
            action: record.action,
            inputs: record.inputs,
            risk: record.risk,
            step_up: record.step_up,
            result: record.result,
            job: record.job,
            receipt_id,
            ask: caller.ask.as_deref(),
        };
        self.parts().audit.record(&rest::tagged(event.line()));
    }
}

/// Checks the credential and the role (the first group above). `Err` is the 404 to send.
async fn admit(server: &Arc<Server>, headers: &HeaderMap, reach: Reach, path: &str) -> Result<Caller, Response> {
    let refused = |caller: Option<(&str, &str, Option<&str>)>, why: &str| {
        if let Some((user_id, username, key)) = caller {
            let who = Caller { user_id: user_id.to_string(), username: username.to_string(), key: key.map(str::to_string), key_hash: String::new(), client: client_kind(headers, key.is_some()), reach, loopback_peer: false, owner: false, ask: None };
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
            return Ok(Caller { user_id: "owner".to_string(), username: "owner".to_string(), key: None, key_hash: String::new(), client: client_kind(headers, false), reach, loopback_peer: false, owner: true, ask: None });
        }
        return Err(refused(None, "accounts off"));
    }
    // Cookies of every kind (the device's, the owner's) are not admin credentials with accounts on.
    let Some(token) = token else { return Err(refused(None, "no token")) };
    if server.is_owner_token(token) {
        return Err(refused(None, "owner token"));
    }
    let profile = match live_profile_checked(server, token, reach).await {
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
    Ok(Caller { user_id: profile.user_id, username: profile.username, key: profile.key_name, key_hash, client: client_kind(headers, key), reach, loopback_peer: false, owner: false, ask: None })
}

/// The credential a rate-limit bucket belongs to: a key's hash, or the hash of the session's bearer token
/// (one browser session, not the whole account); the accounts-off owner has only the account.
fn rate_credential(server: &Server, caller: &Caller, headers: &HeaderMap) -> String {
    if caller.key.is_some() {
        return caller.key_hash.clone();
    }
    if caller.owner {
        // Accounts off: the verified session cookie, never a header the node did not check.
        return server.session_token(headers).map_or_else(|| "owner".to_string(), crate::auth::sha256_hex);
    }
    match web_login::bearer(header_str(headers, header::AUTHORIZATION)) {
        Some(token) => crate::auth::sha256_hex(token),
        None => caller.user_id.clone(),
    }
}

/// Moves a request already charged a read to the writes bucket: the write token is taken first, and
/// only when it is granted is the read token given back (a refused write stays charged as a read).
fn rate_upgrade(server: &Arc<Server>, caller: &Caller, headers: &HeaderMap, action: &str) -> Option<Response> {
    let credential = rate_credential(server, caller, headers);
    let now = server.admin.clock.now();
    {
        let mut limiter = server.admin.limiter.lock().unwrap_or_else(|e| e.into_inner());
        match limiter.take(&credential, true, now) {
            Ok(()) => {
                limiter.refund(&credential, false, now);
                return None;
            }
            Err(wait) => return Some(rate_refusal(server, caller, action, wait)),
        }
    }
}

fn rate_refusal(server: &Arc<Server>, caller: &Caller, action: &str, wait: u64) -> Response {
    server.admin.write(caller, Record { node: "-", action, inputs: json!({}), risk: "read", step_up: false, result: "refused: rate_limited".to_string(), job: None });
    let mut reply = failure(StatusCode::TOO_MANY_REQUESTS, text::RATE_LIMITED, json!({ "refused": "rate_limited", "retryAfter": wait }));
    reply.headers_mut().insert(header::RETRY_AFTER, wait.into());
    reply
}

/// Takes a token from the caller's read or write bucket; `Some` is the 429 to send (audited).
fn rate_limited(server: &Arc<Server>, caller: &Caller, headers: &HeaderMap, write: bool, action: &str) -> Option<Response> {
    let credential = rate_credential(server, caller, headers);
    let taken = server.admin.limiter.lock().unwrap_or_else(|e| e.into_inner()).take(&credential, write, server.admin.clock.now());
    taken.err().map(|wait| rate_refusal(server, caller, action, wait))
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
    let reach = if head.extensions.get::<crate::public::FromPublic>().is_some() { Reach::Public } else { classify(peer, interface, server.through_proxy(&head.headers)) };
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
    // The public page's log names every change by its id in the registry; the catalogue's run names its
    // action again, by the same name.
    if !matches!(head.method, Method::GET | Method::HEAD)
        && let Some(op) = command.map(|(op, _)| op).or(resource)
    {
        crate::public_log::admin_action(&op.id);
    }
    if let Some((op, params)) = &fixed
        && surfaces::is_pre_admit(&op.id)
    {
        return surfaces::pre_admit(&server, head, op, params, body).await;
    }
    // Never use a caller-supplied REST path (including an unknown path) as an audit label.
    let audit_action = match v1_path {
        None => path.as_str(),
        Some(_) => command
            .map(|(op, _)| op.id.as_str())
            .or_else(|| resource.map(|op| op.id.as_str()))
            .unwrap_or("admin/rest"),
    };
    if v1_path.is_some()
        && ["authorization", "origin", "host"]
            .iter()
            .any(|name| rest::one_header(&head.headers, name).is_err())
    {
        return not_found();
    }
    let caller = match admit(&server, &head.headers, reach, audit_action).await {
        Ok(caller) => Caller { loopback_peer: peer.is_some_and(|ip| ip.to_canonical().is_loopback()), ..caller },
        Err(hidden) => return hidden,
    };
    let (method, headers) = (head.method.clone(), head.headers.clone());
    // The caller is an admin from here on: refusals say why, and are written to the audit.
    let refuse = |status: StatusCode, key: &str, why: &'static str| {
        server.admin.write(&caller, Record { node: "-", action: audit_action, inputs: json!({}), risk: "read", step_up: false, result: format!("refused: {why}"), job: None });
        failure(status, key, json!({}))
    };
    let key_record = v1_path.and_then(|_| live_key_record(&server.admin.parts(), &caller));
    if v1_path.is_some() && caller.key.is_some() && key_record.is_none() {
        return not_found();
    }
    if v1_path.is_some()
        && headers.contains_key(header::COOKIE)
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
    // The rate limit (row X13). A catalogue action (legacy `run`, every v1 command) takes a read token
    // here, so every refusal after this point is bounded; `run` moves it to the writes bucket when the
    // resolved action changes something and is no replay. Other routes are charged where they are
    // known (below), so an unknown or hidden route still answers 404.
    if command.is_some() || (method == Method::POST && rest == "run") {
        if let Some(refused) = rate_limited(&server, &caller, &headers, false, audit_action) {
            return refused;
        }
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
            // The lock ends the box's reviews too (§18.2): a fresh review follows the password.
            server.admin.ask().forget_user(&caller.user_id);
            server.admin.write(&caller, Record { node: "-", action: audit_action, inputs: json!({}), risk: "read", step_up: false, result: "refused: idle lock".to_string(), job: None });
            return failure(StatusCode::LOCKED, text::LOCKED_IDLE, json!({ "locked": "idle" }));
        }
        let passive_read = matches!(rest.as_str(), "nodes" | "jobs" | "job" | "pick")
            || resource.is_some_and(|op| matches!(op.id.as_str(), "nodes" | "operations" | "getOperation" | "choices"));
        if !unlocking && !passive_read && (method != Method::GET || rest == "catalogue") {
            state.active(&caller.user_id, now);
        }
    }
    if let Some((op, node)) = command {
        if key_record.as_ref().is_some_and(|r| !r.permits(&server.policy.admin_actions, op)) {
            return rest::refusal(&server, &caller, &op.id, "-", StatusCode::FORBIDDEN, "scope_refused");
        }
        return rest::command(&server, &caller, &headers, &head.uri, op, node, body).await;
    }
    if let Some((op, params)) = &fixed
        && traces::handles(&op.id)
    {
        return traces::serve(&server, &caller, &headers, &head.uri, op, params.node.unwrap_or_default(), params.id).await;
    }
    if let Some((op, params)) = &fixed
        && op.id == "messageLog"
    {
        return message_log_page(&server, &caller, &headers, &head.uri, op, params.node.unwrap_or_default()).await;
    }
    if let Some((op, _)) = &fixed {
        let discovery_read = matches!(op.id.as_str(), "nodes" | "session" | "capabilities" | "choices");
        let key_reaches = discovery_read || surfaces::is_node_resource(&op.id) || op.id == "getOperation" || operations::handles(&op.id);
        if caller.key.is_none() || key_reaches {
            let write = !matches!(method, Method::GET | Method::HEAD) && !discovery_read;
            if let Some(refused) = rate_limited(&server, &caller, &headers, write, audit_action) {
                return refused;
            }
        }
    }
    if let Some((op, params)) = &fixed
        && matches!(op.id.as_str(), "nodes" | "session" | "capabilities" | "choices")
    {
        return discovery::read(&server, &caller, &headers, &head.uri, op, params, key_record.as_ref()).await;
    }
    if let Some((op, params)) = &fixed
        && operations::handles(&op.id)
    {
        let node = params.node.unwrap_or_default();
        return operations::serve(&server, &caller, key_record.as_ref(), &headers, &head.uri, &op.id, node, params.id, body).await;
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
            body,
        )
        .await;
    }
    if let Some((op, params)) = &fixed
        && op.id == "getOperation"
    {
        let node_id = params.node.unwrap_or_default();
        let op_id = params.id.unwrap_or_default();
        // A key made before scopes reached only `run`; it is never widened.
        if key_record.as_ref().is_some_and(|key| key.scope.is_none()) {
            return not_found();
        }
        if !server.admin.parts().fleet.nodes().iter().any(|known| known.id == node_id) || !jobs::is_job_id(op_id) {
            return not_found();
        }
        if head.uri.query().is_some() {
            return rest::refusal(&server, &caller, "getOperation", node_id, StatusCode::BAD_REQUEST, "invalid_request");
        }
        return match server.admin.jobs.read_one_for_rest(&server, op_id, &caller).await {
            Err(JobError::Missing) => not_found(),
            Err(JobError::Unavailable) => rest::refusal(&server, &caller, "getOperation", node_id, StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            Err(JobError::Unreadable | JobError::Refused(_)) => rest::refusal(&server, &caller, "getOperation", node_id, StatusCode::BAD_GATEWAY, "target_unavailable"),
            Ok(record) => {
                if record.get("node").and_then(Value::as_str) != Some(node_id) {
                    return not_found();
                }
                // A job this key may not know of answers like one that does not exist.
                if key_record.as_ref().is_some_and(|key| !operations::sees(&server, &caller, Some(key), node_id, &record)) {
                    return not_found();
                }
                jobs::release_ended(&server, std::slice::from_ref(&record));
                let act = record.get("action").and_then(Value::as_str).unwrap_or("getOperation");
                match project_v1_operation(op_id, node_id, act, now, Some(&record)) {
                    Ok(projected) => answer(StatusCode::OK, projected),
                    Err(err_resp) => err_resp,
                }
            }
        };
    }
    if v1_path.is_some() {
        let Some(op) = resource else { return not_found() };
        if caller.key.is_some() {
            return not_found();
        }
        return match op.id.as_str() {
            "askReview" | "askCancel" | "stepUp" | "unlock" => {
                if head.uri.query().is_some() {
                    return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "invalid_request");
                }
                if !is_json(&headers) {
                    return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, text::WRONG_TYPE, "content type");
                }
                let Ok(bytes) = axum::body::to_bytes(body, BODY_CAP).await else {
                    return refuse(StatusCode::PAYLOAD_TOO_LARGE, text::BAD_REQUEST, "body too large");
                };
                if matches!(op.id.as_str(), "askReview" | "askCancel") && !server.admin.parts().ask_acting {
                    // Advisor mode: Ask has no review to make or cancel; refused before anything is read or recorded.
                    return failure(StatusCode::FORBIDDEN, text::ASK_ADVISOR, json!({ "refused": ask::ADVISOR_REFUSED }));
                }
                if op.id == "askReview" {
                    let Ok(_) = wire_json::object(&bytes) else {
                        let unscreened = Caller { ask: Some(String::new()), ..caller.clone() };
                        server.admin.write(&unscreened, Record { node: "-", action: "admin/askReview", inputs: json!({}), risk: "read", step_up: false, result: "refused: invalid_json".to_string(), job: None });
                        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
                    };
                    ask_actions::review(&server, &caller, &headers, &bytes)
                } else if op.id == "askCancel" {
                    if wire_json::object(&bytes).is_err() {
                        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
                    }
                    ask_actions::cancel(&server, &caller, &headers, &bytes)
                } else {
                    let Ok(mut fields) = wire_json::object(&bytes) else {
                        return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "invalid_json");
                    };
                    if op.id == "unlock" {
                        if fields.len() != 1 || !fields.get("password").is_some_and(Value::is_string) {
                            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "invalid_message");
                        }
                    } else {
                        // The review travels in `Admin-Review`, never in the body.
                        if fields.contains_key("type") || fields.contains_key("ask") {
                            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "invalid_message");
                        }
                        fields.insert("type".into(), json!("admin/stepUp"));
                        if server.policy.admin_actions.vet_message(&Value::Object(fields), &AdminLists::new()).is_err() {
                            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "invalid_message");
                        }
                    }
                    step_up_route(&server, &caller, &headers, op.id == "unlock", &bytes).await
                }
            }
            // The Ask Ragon box's answers and its reference, for interactive administrators only
            // (an admin key was refused above).
            "askAdmin" | "adminReference" => assistant(&server, &caller, &headers, op, head.uri.query(), body).await,
            _ => not_found(),
        };
    }
    // An admin API key reaches `run` and nothing else.
    if caller.key.is_some() && !(method == Method::POST && rest == "run") {
        return not_found();
    }
    // Legacy routes that exist are charged (a `run` already is); the reads a page makes by POST are reads.
    let legacy_read = matches!(rest.as_str(), "catalogue" | "nodes" | "pick" | "jobs" | "job") || jobs::download_job(&rest).is_some();
    let legacy_known = legacy_read || matches!(rest.as_str(), "logTicket" | "cancel" | "stepUp" | "unlock" | "audit");
    if legacy_known && !(method == Method::POST && rest == "run") {
        let write = !matches!(method, Method::GET | Method::HEAD) && !legacy_read;
        if let Some(refused) = rate_limited(&server, &caller, &headers, write, audit_action) {
            return refused;
        }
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
    let ask::Asked { node, page, focus: control, row, words, pending_review } = match ask::question_of(bytes) {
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
    // The page's row stays out until the node finds it in its own list (below).
    let mut question = ask::Question { node, page, control, row: None, words, fleet, facts: Vec::new(), groups: Vec::new(), groups_read_at: None, pending: None };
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
    let checking = async {
        let row = row.as_ref()?;
        let limit = deadline.min(tokio::time::Instant::now() + ask::READ_TIMEOUT);
        Some(tokio::time::timeout_at(limit, row_list(server, caller, headers, &question.node, row)).await.ok().flatten())
    };
    let naming = async {
        // A group named in the words is looked up in the primary's list, to give a short name its full one.
        let limit = deadline.min(tokio::time::Instant::now() + ask::READ_TIMEOUT);
        // A selected group row's list is read by `checking` and serves the names too; no second read of it.
        if !question.words.to_lowercase().contains("group") || row.as_ref().is_some_and(|row| row.kind == "group") {
            return None;
        }
        let listed = ask::Row { kind: "group".to_string(), id: String::new() };
        tokio::time::timeout_at(limit, row_list(server, caller, headers, &question.node, &listed)).await.ok().flatten()
    };
    let (facts, known, groups) = tokio::join!(status_facts(server, caller, &question), checking, naming);
    question.facts = facts;
    // The list is cited only when it was read: an empty list is `Some(vec![])`, an unreachable primary is `None`.
    let group_list_read = match (&row, &known) {
        (Some(row), Some(known)) if row.kind == "group" => known.is_some(),
        _ => groups.is_some(),
    };
    let listed = !caller.owner && authoritative_primary(server.admin.parts().fleet.as_ref()).is_some() && group_list_read;
    question.groups_read_at = listed.then(|| audit::stamp(server.admin.clock.now()));
    question.groups = match (&row, &known) {
        (Some(row), Some(known)) if row.kind == "group" => known.clone().unwrap_or_default(),
        _ => groups.unwrap_or_default(),
    };
    // The page identifies the review it still displays ("none" when it shows none). A request that names no
    // review, or one the session does not hold, has none pending. Its parameters always come from the node.
    let acting = server.admin.parts().ask_acting;
    question.pending = pending_review
        .filter(|_| acting)
        .and_then(|id| server.admin.conversations.review(&session, &caller.user_id, &id, now));
    if let (Some(row), Some(known)) = (row, known) {
        match ask::row_checked(known.as_deref(), &row.id) {
            ask::RowCheck::Found => question.row = Some(row),
            // Deleted since the page drew it, another kind's id, or made up: never a target, never asked.
            ask::RowCheck::Unknown => return ask::no_such_row(),
            ask::RowCheck::Unread => {}
        }
    }
    let history = server.admin.conversations.history(&session);
    // The node's own model through its gate on loopback, as this administrator: their quotas apply,
    // nothing leaves the node. Never `accounts_url`: on a Windows node that is the forwarder to the primary.
    let model = ask::LoopbackModel {
        addr: Some(server.admin.parts().ask_model),
        bearer: if caller.owner { None } else { web_login::bearer(header_str(headers, header::AUTHORIZATION)).map(str::to_string) },
        deadline: Some(deadline),
    };
    // Checked once more before it is shown, and asked again once when it fails (`[ask] self_check`).
    let settings = ask::check::Settings { acting, ..ask::check::Settings::read(server.config.user_config.as_deref()) };
    let (mut reply, kept) = ask::answer_in_mode(&model, reference, &server.policy.admin_actions, &question, &history, settings).await;
    if reply.body.get("dismiss") == Some(&Value::Bool(true))
        || reply.body.get("refused") == Some(&Value::Bool(true))
        || reply.body.get("needs").is_some()
    {
        server.admin.conversations.drop_review(&session);
    }
    if reply.status == 200 {
        let review = reply.proposal.clone().map(|proposed| ask::Review {
            id: format!("rv-{}", crate::auth::random_hex(16)),
            expires_at: if reply.reissued_from.is_some() {
                question.pending.as_ref().map_or(now, |source| source.expires_at)
            } else {
                now + ask::REVIEW_LIFETIME_S
            },
            user_id: caller.user_id.clone(),
            node: proposed.node,
            action: proposed.action,
            inputs: proposed.inputs,
            words: question.words.clone(),
            context: ask::ReviewContext::of(&question),
        });
        let wire = review.as_ref().map(ask::Review::wire);
        // Kept as the object the model writes, so later answers keep its shape (citations, `go`, `propose`).
        // A held review offered again is kept only while the session still holds it: one discarded, cancelled
        // or confirmed while the model answered stays ended, and the card is not shown (x2-secrev-1473 round 5).
        let kept = match (kept, reply.reissued_from.clone()) {
            (said, Some(from)) => {
                let said = said.unwrap_or_else(|| ask::history_turn(&reply));
                server.admin.conversations.remember_reissue(&session, &caller.user_id, &question.words, &said, review, &from, || server.admin.clock.now())
            }
            (Some(said), None) => {
                server.admin.conversations.remember(&session, &question.words, &said, review);
                true
            }
            (None, None) => {
                server.admin.conversations.drop_review(&session);
                true
            }
        };
        if !kept {
            return ask::review_ended();
        }
        if let Some(wire) = wire {
            reply.body["review"] = wire;
        }
    }
    reply
}

/// The node's own list for the kind of row the page named (`askAdmin` `rowKind`/`rowId`), with the ids
/// the page's rows carry: accounts, invitations, groups, removed accounts and user keys read as this
/// administrator on the primary as the page's pickers read them; admin keys as the Keys page lists them;
/// a tag when a fleet node carries it. Accounts off (the owner) has none of the accounts' rows. `None`
/// when the list could not be read.
async fn row_list(server: &Arc<Server>, caller: &Caller, headers: &HeaderMap, node: &str, row: &ask::Row) -> Option<Vec<String>> {
    let parts = server.admin.parts();
    let list = match row.kind.as_str() {
        "account" => "node.user.list",
        "invitation" => "node.user.invites",
        "group" => "node.group.list",
        "removedAccount" => "node.user.removed",
        "userKey" => "node.user.keys",
        "adminKey" => {
            let (keys, unavailable) = key_actions::inventory_for_admin(server, caller, headers).await;
            return (!unavailable).then(|| keys.iter().filter_map(|key| key["id"].as_str().map(str::to_string)).collect());
        }
        "tag" => {
            let holders = ask_actions::tag_holders(server, parts.fleet.as_ref(), &row.id)?;
            let known = parts.fleet.nodes();
            let carried = holders.iter().any(|holder| known.iter().any(|node| &node.id == holder));
            return Some(if carried { vec![row.id.clone()] } else { Vec::new() });
        }
        _ => return None,
    };
    if caller.owner {
        return Some(Vec::new());
    }
    let primary = authoritative_primary(parts.fleet.as_ref())?;
    let (action, inputs) = match list {
        "node.user.invites" | "node.group.list" => (list, json!({})),
        _ => ("node.user.list", json!({ "sessions": true })),
    };
    let request = RunRequest {
        node: primary,
        action: action.to_string(),
        inputs,
        risk: "read".to_string(),
        job: false,
        step_up: false,
        request_key: String::new(),
        admin_id: caller.user_id.clone(),
        admin_name: caller.username.clone(),
    };
    let mut known = match parts.runner.run(request.clone()).await {
        RunAnswer::Done { result } if result["ok"] == true => extract_accounts_pick(list, &result["fields"])?,
        _ => return None,
    };
    // The Sign-in page's denied people are account rows too (`node.sso.clear-deny`), read on its node.
    if row.kind == "account" && !known.contains(&row.id) {
        let denied = RunRequest { node: node.to_string(), action: "node.sso.denied".to_string(), inputs: json!({}), ..request };
        if let RunAnswer::Done { result } = parts.runner.run(denied).await
            && result["ok"] == true
        {
            let records = result["fields"]["records"].as_array().into_iter().flatten();
            known.extend(records.filter_map(|record| record["username"].as_str()).filter(|name| valid_pick_item(name)).map(str::to_string));
        }
    }
    Some(known)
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
                    Ok(RunAnswer::Busy) => ask::Read::Refused(text::say(text::MEMBER_BUSY, &[])),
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
    // Advisor mode: Ask has nothing to step up for. A step-up naming an Ask review (`Admin-Review`, even a
    // malformed one, or `ask` on the old route) is refused before the password is read: nothing is checked,
    // counted against the lock-out or minted, whatever the review is (a card kept from an acting node).
    let tagged = !matches!(rest::one_header(headers, "admin-review"), Ok(None)) || body.contains_key("ask");
    if !unlock && tagged && !admin.parts().ask_acting {
        write("-", name, &format!("refused: {}", ask::ADVISOR_REFUSED));
        return failure(StatusCode::FORBIDDEN, text::ASK_ADVISOR, json!({ "refused": ask::ADVISOR_REFUSED }));
    }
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
    // A step-up for a request the Ask Ragon box prepared names its review (`Admin-Review`): its
    // lines then say `asked through the box` with the review's words, like every other line of
    // that request (§18.2). A review of another administrator, session, action or node marks nothing.
    let review = rest::one_header(headers, "admin-review").ok().flatten().map(str::to_string).or_else(|| text_of("ask"));
    let asked = match review.as_deref() {
        Some(id) if !unlock => box_review(admin, caller, headers, id, &action, &node),
        _ => None,
    };
    let write = |node: &str, action: &str, result: &str| match asked.as_ref() {
        Some(asked) => admin.write(asked, Record { node, action, inputs: json!({}), risk: "read", step_up: false, result: result.to_string(), job: None }),
        None => write(node, action, result),
    };
    match check_password(server, headers, &typed).await {
        Typed::Right => {}
        Typed::Wrong => {
            write(shown_node, shown_action, "refused: wrong password");
            return failure(StatusCode::FORBIDDEN, text::WRONG_PASSWORD, json!({ "refused": "password" }));
        }
        Typed::NoPassword => {
            write(shown_node, shown_action, "refused: no password");
            return failure(StatusCode::FORBIDDEN, text::NEEDS_PASSWORD, json!({ "needsPassword": true, "refused": "no_password" }));
        }
        Typed::Locked => {
            write(shown_node, shown_action, "refused: step-up locked");
            return failure(StatusCode::TOO_MANY_REQUESTS, text::STEP_UP_LOCKED, json!({ "refused": "step_up_locked" }));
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

/// The caller as the Ask Ragon box's request, when `id` (`Admin-Review`, or `ask` on the old route)
/// names this administrator's review in this session for this action on this node (or, for
/// accounts, on the primary it targets).
fn box_review(admin: &Admin, caller: &Caller, headers: &HeaderMap, id: &str, action: &str, node: &str) -> Option<Caller> {
    let session = ask_actions::session_of(headers);
    match admin.ask().lookup(&caller.user_id, &session, id) {
        ask_actions::Lookup::Found(ticket)
            if ticket.action == action && (ticket.node == node || (is_accounts_action(action) && ticket.target == node)) =>
        {
            Some(Caller { ask: Some(ticket.words), ..caller.clone() })
        }
        _ => None,
    }
}

/// The nodes with the change lock and who is on the page (presence, RQ-24.1).
fn nodes(server: &Server) -> Response {
    let now = server.admin.clock.now();
    let state = server.admin.state();
    let fleet = server.admin.parts().fleet;
    let local = fleet.local_node_id();
    let list: Vec<Value> = fleet
        .nodes()
        .into_iter()
        .map(|node| {
            let lock = state.holder(&node.id).map(|held| json!({ "admin": held.username, "action": held.action, "since": audit::stamp(held.since) }));
            let mut entry = json!({ "id": node.id, "name": node.name, "lock": lock });
            if local.as_deref() == Some(node.id.as_str()) {
                entry["state"] = json!("online");
            }
            entry
        })
        .collect();
    if list.is_empty() && fleet.requires_node_identity() {
        return failure(StatusCode::SERVICE_UNAVAILABLE, text::NODE_IDENTITY_MISSING, json!({ "refused": "node_identity_missing" }));
    }
    // Ask's mode on this node (`ask::ACTING_ENV`), read at every connect: the page drops any review card it
    // still holds when the node says `advisor` (a card kept from before a restart never sends).
    let ask_mode = if server.admin.parts().ask_acting { "acting" } else { "advisor" };
    let mut body = json!({ "nodes": list, "primary": fleet.primary(), "here": state.here(now), "askMode": ask_mode });
    drop(state);
    if server.telemetry.store().is_some() {
        body["telemetry"] = Value::Bool(true);
    }
    if messages::enabled_for(server) && fleet.serves_primary() {
        body["messageLog"] = Value::Bool(true);
    }
    // PW-54: while the internet page is on, every Admin page says so. Read live: `/airgapped on` closes
    // the page without a restart.
    if let Some((name, closed)) = server.public_page.get() {
        if !*closed.borrow() {
            body["publicPage"] = json!(name);
            body["publicSignInCounts"] = json!(server.public_signin_counts.recent(now));
        }
    }
    if let Some((folder, name)) = server.public_certificate.get() {
        if let Some(warning) = crate::public_cert::banner(folder, name, now) {
            body["publicCertificateWarning"] = Value::String(warning.text);
        }
    }
    answer(StatusCode::OK, body)
}

fn catalogue(server: &Server) -> Response {
    let catalogue = &server.policy.admin_actions;
    answer(StatusCode::OK, json!({ "actions": catalogue.actions(), "messages": catalogue.messages() }))
}

/// `GET /nodes/{nodeId}/message-log?after=<offset>&limit=<n>` (KW-6): one page of the primary's 30-day
/// message log, while `[features] message_log` is on. For a signed-in admin only: an admin key, another
/// node, a node without the primary role and a switch that is off all answer as a path that does not
/// exist. Every read or refusal is audited without message text, and any read error other than
/// `NotFound` answers 503 with no detail.
async fn message_log_page(
    server: &Arc<Server>,
    caller: &Caller,
    headers: &HeaderMap,
    uri: &axum::http::Uri,
    op: &registry::Operation,
    node: &str,
) -> Response {
    let fleet = server.admin.parts().fleet.clone();
    if caller.key.is_some() || authoritative_primary(fleet.as_ref()).as_deref() != Some(node) {
        return not_found();
    }
    if !messages::enabled_for(server) || !fleet.serves_primary() {
        return not_found();
    }
    if let Some(refused) = rate_limited(server, caller, headers, false, &op.id) {
        return refused;
    }
    let audit = |inputs: Value, result: &str| {
        server.admin.write(
            caller,
            Record {
                node,
                action: &op.id,
                inputs,
                risk: "read",
                step_up: false,
                result: result.to_string(),
                job: None,
            },
        );
    };
    if uri.query().is_some_and(|query| query.len() > 128) {
        audit(json!({}), "refused: query");
        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
    }
    let query = match Query::<Vec<(String, String)>>::try_from_uri(uri) {
        Ok(Query(pairs)) if pairs.len() <= 2 => pairs,
        _ => {
            audit(json!({}), "refused: query");
            return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
        }
    };
    let mut values = std::collections::HashMap::new();
    for (key, value) in query {
        if !matches!(key.as_str(), "after" | "limit") || values.insert(key, value).is_some() {
            audit(json!({}), "refused: query");
            return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
        }
    }
    let after = match values.get("after").map(|value| crate::ascii_uint::<u64>(value)) {
        None => 0,
        Some(Some(value)) if value <= (1 << 53) - 1 => value,
        _ => {
            audit(json!({}), "refused: query");
            return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
        }
    };
    let limit = match values.get("limit").map(|value| crate::ascii_uint::<usize>(value)) {
        None => messages::DEFAULT_PAGE,
        Some(Some(value)) if (1..=messages::MAX_PAGE).contains(&value) => value,
        _ => {
            audit(json!({}), "refused: query");
            return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
        }
    };
    let dir = messages::chat_dir(&server.config.codex_home, crate::telegram_app::telegram_node_dir().as_deref());
    let now = server.admin.clock.now();
    match tokio::task::spawn_blocking(move || messages::page(&dir, now, after, limit)).await {
        Ok(Ok(page)) => {
            audit(json!({ "after": after, "limit": limit }), "ok");
            answer(StatusCode::OK, page)
        }
        _ => {
            audit(json!({ "after": after, "limit": limit }), "error");
            failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({}))
        }
    }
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

/// The most days of a key's use that are passed on: what the node keeps.
const KEY_USAGE_DAYS: usize = 90;

/// A key's counted use by UTC day (RAGON_CLAUDE_API CL-47), of a node that counts it; None without
/// one whole row. A row passes only when it is a date and three counts.
fn sanitize_key_usage(raw: Option<&Value>) -> Option<Vec<Value>> {
    let rows: Vec<Value> = raw?
        .as_array()?
        .iter()
        .filter_map(|row| {
            let day = row.get("day")?.as_str()?;
            let count = |name: &str| row.get(name).and_then(Value::as_u64);
            let dated = day.len() == 10
                && day.bytes().enumerate().all(|(at, byte)| match at {
                    4 | 7 => byte == b'-',
                    _ => byte.is_ascii_digit(),
                });
            dated.then_some(json!({
                "day": day,
                "requests": count("requests")?,
                "inputTokens": count("input_tokens")?,
                "outputTokens": count("output_tokens")?,
            }))
        })
        .take(KEY_USAGE_DAYS)
        .collect();
    (!rows.is_empty()).then_some(rows)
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
            if let (Some(usage), Some(Value::Object(key))) = (sanitize_key_usage(map.get("usage")), out.last_mut()) {
                key.insert("usage".into(), Value::Array(usage));
            }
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
    if list == "admin.keys" && (caller.owner || caller.key.is_some()) {
        return failure(StatusCode::FORBIDDEN, text::KEY_REFUSED, json!({}));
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
            RunAnswer::Busy => failure(StatusCode::SERVICE_UNAVAILABLE, text::MEMBER_BUSY, json!({})),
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
            RunAnswer::Busy => failure(StatusCode::SERVICE_UNAVAILABLE, text::MEMBER_BUSY, json!({})),
            RunAnswer::Unavailable => failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({})),
            _ => failure(StatusCode::BAD_GATEWAY, text::NOT_READY, json!({})),
        };
    }
    let (collection, key) = match list.as_str() {
        "labs.list" => ("switches", "name"),
        // Every other catalogue picker: the node's own `choices` operation. A source this node
        // has no values for is a structured empty list; one that could not be read is an error.
        _ => {
            let admin = (caller.user_id.clone(), caller.username.clone());
            let values = match parts.runner.read_choices(node, list, admin).await {
                Ok(values) => values.unwrap_or_default(),
                Err(ChoicesError::Busy) => return failure(StatusCode::SERVICE_UNAVAILABLE, text::MEMBER_BUSY, json!({})),
                Err(ChoicesError::Failed(reason)) => return answer(StatusCode::BAD_GATEWAY, json!({ "error": reason })),
            };
            let items: Vec<String> = values
                .into_iter()
                .filter(|item| picker_choice_ok(item))
                .collect();
            return answer(StatusCode::OK, json!({ "items": items }));
        }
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
        RunAnswer::Busy => failure(StatusCode::SERVICE_UNAVAILABLE, text::MEMBER_BUSY, json!({})),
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
    let mut cleaned = clean(result);
    if shows_link(action, inputs)
        && let Some(link) = result.pointer("/once/link").and_then(Value::as_str).filter(|s| !s.is_empty())
        && let Some(map) = cleaned.as_object_mut()
    {
        map.insert("once".to_string(), json!({ "link": link }));
    }
    cleaned
}

fn decorate_once(action: &str, base: Option<&str>, mut once: Value) -> Value {
    if !matches!(action, "node.user.invite" | "node.user.reset") {
        return once;
    }
    let Some(map) = once.as_object_mut() else {
        return once;
    };
    if let Some(link) = map.get("link").and_then(Value::as_str).map(str::to_string) {
        let full = if link.starts_with('/')
            && let Some(base) = base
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

/// Whether this request destroys something: its resolved risk is `danger`, or the Admin REST
/// register marks the action destructive (which also covers actions classified below danger).
/// `/api/admin/run` and the v1 routes both decide by this.
fn is_destructive(action: &str, risk: &str) -> bool {
    risk == "danger"
        || registry::OPERATIONS
            .iter()
            .any(|op| op.binding == registry::Binding::Catalogue && op.destructive && op.id == action)
}

/// Whether the request needs the password again (step-up): every destructive action, and a risky
/// one over the overlay. The run checks this and the Ask review card announces it, so the card never
/// promises a confirmation that the node then refuses with `step-up required`.
/// A protection switched off: the confirmation also asks for the node's current name, typed (owner
/// Q76b). One list, read by the execution gate in `run`.
const TYPED_NODE_NAME: &[(&str, &str, &str)] = &[("airgap.set", "level", "off")];

pub(crate) fn typed_node_name(action: &str, inputs: &Value) -> bool {
    TYPED_NODE_NAME.iter().any(|(id, field, value)| *id == action && inputs.get(*field).and_then(Value::as_str) == Some(*value))
}

pub(crate) fn needs_step_up(action: &str, risk: &str, reach: Reach) -> bool {
    is_destructive(action, risk) || (risk == "risky" && reach == Reach::Overlay)
}

fn live_key_record(parts: &Parts, caller: &Caller) -> Option<KeyRecord> {
    let name = caller.key.as_deref()?;
    parts.keys.list(&caller.user_id).into_iter()
        .find(|r| r.name == name && crate::auth::same_secret(&r.key_hash, &caller.key_hash))
}

/// None refuses the action. An admin-scope key can supply confirmation for a destructive action.
fn key_confirmation(server: &Server, caller: &Caller, headers: &HeaderMap, named_route: bool, action: &str, inputs: &Value, effective: &crate::policy::AdminEffective) -> Option<bool> {
    let Some(key) = caller.key.as_deref() else { return Some(false) };
    let catalogue = &server.policy.admin_actions;
    let parts = server.admin.parts();
    let step_up = needs_step_up(action, &effective.risk, caller.reach);
    if catalogue.refuses_keys(action, inputs) {
        return None;
    }
    if let Some(scope) = named_route.then(|| parts.keys.scoped_grant(key, &caller.user_id, &caller.key_hash, action)).flatten() {
        let confirmed = scope == registry::Scope::Admin && is_destructive(action, &effective.risk);
        return (keys::scoped_action(catalogue, action, scope)
            && (scope != registry::Scope::Read || (effective.risk == "read" && !effective.long && !effective.cuts))
            && (!step_up || confirmed) && effective.root == "none").then_some(confirmed);
    }
    (!step_up && catalogue.key_may_hold(action) && own_origin(server, headers)
        && parts.keys.allows(key, &caller.user_id, &caller.key_hash, action)).then_some(false)
}

/// `admin/run` and v1 named catalogue operations.
async fn run(
    server: &Arc<Server>,
    caller: &Caller,
    headers: &HeaderMap,
    bytes: &[u8],
    checked_submission: Option<(&rest::Submission, AdminLists)>,
) -> Response {
    let (submission, checked_lists) = checked_submission.unzip();
    let admin = &server.admin;
    let catalogue = &server.policy.admin_actions;
    let parts = admin.parts();
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(bytes) else {
        admin.write(caller, Record { node: "-", action: "admin/run", inputs: json!({}), risk: "read", step_up: false, result: "refused: invalid_json".to_string(), job: None });
        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
    };
    // Advisor mode: a run that carries an Ask review never runs, whatever the review says, on either route.
    // Checked first, so this refusal is the one the old route answers too (not its shape check below).
    if body.contains_key("ask") && !parts.ask_acting {
        admin.write(caller, Record { node: "-", action: "admin/run", inputs: json!({}), risk: "read", step_up: false, result: format!("refused: {}", ask::ADVISOR_REFUSED), job: None });
        return failure(StatusCode::FORBIDDEN, text::ASK_ADVISOR, json!({ "refused": ask::ADVISOR_REFUSED }));
    }
    // Ask box reviews execute only on the official named v1 operations, never on unversioned `admin/run`.
    // `confirm` as an object is the target confirmation v1 takes; a string is an Ask phrase.
    let legacy_confirm = body.get("confirm").filter(|v| v.is_object() && submission.is_none());
    if submission.is_none()
        && (body.contains_key("ask")
            || (body.contains_key("confirm") && legacy_confirm.is_none())
            || body.contains_key("confirmTarget"))
    {
        admin.write(caller, Record { node: "-", action: "admin/run", inputs: json!({}), risk: "read", step_up: false, result: "refused: invalid_message".to_string(), job: None });
        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({ "detail": "Ask reviews execute only on named v1 routes" }));
    }
    // A request the Ask Ragon box prepared (§18.2): every audit line of it says so, with the
    // words its review recorded (none when the review is unknown).
    let ask_id = body.get("ask").and_then(Value::as_str).map(str::to_string);
    let session = ask_actions::session_of(headers);
    let asked;
    let caller = match ask_id.as_deref() {
        Some(id) => {
            let words = match admin.ask().lookup(&caller.user_id, &session, id) {
                ask_actions::Lookup::Found(ticket) => ticket.words,
                ask_actions::Lookup::Unknown => String::new(),
            };
            asked = Caller { ask: Some(words), ..caller.clone() };
            &asked
        }
        None => caller,
    };
    // Until catalogue and fleet inventory validate the identifiers, refusals record fixed values and fixed reason codes only.
    let bad = |audit_action: &str, code: &'static str, detail: &str| {
        admin.write(caller, Record { node: "-", action: audit_action, inputs: json!({}), risk: "read", step_up: false, result: format!("refused: {code}"), job: None });
        failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({ "detail": detail }))
    };
    let mut message = body.clone();
    if legacy_confirm.is_some() {
        message.remove("confirm");
    }
    message.insert("type".to_string(), json!("admin/run"));
    let named = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
    let lists = match checked_lists {
        Some(lists) => lists,
        None => match lists_for_slashes(server, named("node"), named("action"), body.get("inputs").unwrap_or(&Value::Null), caller, headers, false).await {
            Ok(lists) => lists,
            Err(()) => {
                admin.write(caller, Record { node: "-", action: "admin/run", inputs: json!({}), risk: "read", step_up: false, result: "refused: key".into(), job: None });
                return failure(StatusCode::FORBIDDEN, text::KEY_REFUSED, json!({}));
            }
        },
    };
    if let Err(why) = catalogue.vet_message(&Value::Object(message), &lists) {
        return bad("admin/run", "invalid_message", &why);
    }
    let raw_action = body.get("action").and_then(Value::as_str).unwrap_or_default();
    let Some((action, _)) = catalogue.actions().get_key_value(raw_action) else {
        return bad("admin/run", "unknown_action", "not an action of the catalogue");
    };
    crate::public_log::admin_action(action);
    let action = action.clone();
    let inputs = body.get("inputs").cloned().unwrap_or_else(|| json!({}));
    if let Err(why) = catalogue.vet_inputs(&action, &inputs, &lists) {
        return bad(&action, "invalid_inputs", &why);
    }
    if action == "admin.key.mint" && submission.is_some() != inputs.get("scope").is_some() {
        return bad(&action, "invalid_inputs", "invalid key scope");
    }
    if ask_id.is_none() && body.contains_key("confirm") && legacy_confirm.is_none() {
        return bad(&action, "invalid_message", "confirm without ask");
    }
    let nonce = body.get("nonce").and_then(Value::as_str).unwrap_or("-").to_string();
    let verified_ask = ask_id.as_deref().is_some_and(|id| {
        matches!(admin.ask().lookup(&caller.user_id, &session, id), ask_actions::Lookup::Found(_))
    });
    let receipt_id_owned = match ask_id.as_deref() {
        Some(id) if verified_ask => Some(ask_actions::ask_receipt_id(id, &nonce)),
        _ => None,
    };
    let receipt_id = receipt_id_owned.as_deref();
    if ask_id.is_some() {
        // The box speaks for a person at the page: never for an admin API key.
        if caller.key.is_some() {
            return bad(&action, "key_refused", "ask with a key");
        }
        if let Err(wait) = admin.ask().submission_allowed(&caller.user_id, admin.clock.now()) {
            admin.write_targeted_receipt(caller, None, receipt_id, Record { node: "-", action: &action, inputs: audit::redact(catalogue, &action, &inputs), risk: "read", step_up: false, result: "refused: ask_rate".to_string(), job: None });
            return failure(StatusCode::TOO_MANY_REQUESTS, text::ASK_RATE, json!({ "refused": "ask_rate", "retryAfter": wait }));
        }
    }
    let shown = audit::redact(catalogue, &action, &inputs);
    let raw_node = body.get("node").and_then(Value::as_str).unwrap_or_default();
    let burn_missing_target = || {
        let Some(id) = ask_id.as_deref() else { return false };
        let mut desk = admin.ask();
        matches!(desk.lookup(&caller.user_id, &session, id), ask_actions::Lookup::Found(ticket)
            if (ticket.node == raw_node || ticket.target == raw_node) && ticket.action == action)
            && desk.burn(&caller.user_id, id)
    };
    let effective = resolve(server, caller, &action, &inputs);
    // A key without the grant is refused before anything that depends on which nodes are paired.
    if key_confirmation(server, caller, headers, submission.is_some(), &action, &inputs, &effective).is_none() {
        admin.write_targeted_receipt(caller, None, receipt_id, Record { node: "-", action: &action, inputs: shown, risk: &effective.risk, step_up: false, result: "refused: key".into(), job: None });
        return failure(StatusCode::FORBIDDEN, text::KEY_REFUSED, json!({}));
    }
    let paired = parts.fleet.nodes().into_iter().find(|known| known.id == raw_node).map(|known| known.id);
    let Some(node) = paired else {
        if burn_missing_target() {
            admin.write_targeted_receipt(caller, None, receipt_id, Record { node: "-", action: &action, inputs: shown, risk: "read", step_up: false, result: "refused: ask: stale review".into(), job: None });
            return failure(StatusCode::CONFLICT, text::ASK_STALE, json!({ "refused": "ask_stale" }));
        }
        admin.write_targeted_receipt(caller, None, receipt_id, Record { node: "-", action: &action, inputs: shown, risk: "read", step_up: false, result: "refused: unknown_node".to_string(), job: None });
        return failure(StatusCode::NOT_FOUND, text::UNKNOWN_NODE, json!({}));
    };
    let risk = effective.risk.clone();
    let target_node = if is_accounts_action(&action) {
        if caller.owner {
            admin.write_targeted_receipt(caller, None, receipt_id, Record { node: &node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "refused: accounts_off".to_string(), job: None });
            return failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({}));
        }
        let Some(primary_id) = authoritative_primary(parts.fleet.as_ref()) else {
            if burn_missing_target() {
                admin.write_targeted_receipt(caller, None, receipt_id, Record { node: &node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "refused: ask: stale review".into(), job: None });
                return failure(StatusCode::CONFLICT, text::ASK_STALE, json!({ "refused": "ask_stale" }));
            }
            admin.write_targeted_receipt(caller, None, receipt_id, Record { node: &node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "refused: primary_unavailable".to_string(), job: None });
            return failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({}));
        };
        primary_id
    } else {
        node.clone()
    };
    let mut selected_owned = (node != target_node).then(|| node.clone());
    if let Some(id) = ask_id.as_deref() {
        let ticket_selected = match admin.ask().lookup(&caller.user_id, &session, id) {
            ask_actions::Lookup::Found(ticket)
                if ticket.action == action
                    && (ticket.node == node || (is_accounts_action(&action) && ticket.target == node))
                    && ticket.node != target_node =>
            {
                Some(ticket.node)
            }
            _ => None,
        };
        if let Some(sel) = ticket_selected {
            selected_owned = Some(sel);
        }
    }
    let refuse_with_selected = |selected_opt: Option<&str>, status: StatusCode, key: &str, why: &'static str, extra: Value| {
        admin.write_targeted_receipt(caller, selected_opt, receipt_id, Record { node: &target_node, action: &action, inputs: shown.clone(), risk: &risk, step_up: false, result: format!("refused: {why}"), job: None });
        failure(status, key, extra)
    };
    if action == "diag.bundle" && inputs.get("node").and_then(Value::as_str) != Some(node.as_str()) {
        return refuse_with_selected(selected_owned.as_deref(), StatusCode::BAD_REQUEST, text::BAD_REQUEST, "wrong node", json!({ "refused": "wrong_node" }));
    }
    if submission.is_some()
        && matches!(
            action.as_str(),
            "diag.bundle"
                | "energy.show"
                | "backup.destinations"
                | "services.restart"
                | "storage.clean"
                | "storage.usage"
                | "quiet-hours.set"
        )
        && inputs.get("node").and_then(Value::as_str) != Some(node.as_str())
    {
        return refuse_with_selected(selected_owned.as_deref(), StatusCode::BAD_REQUEST, text::BAD_REQUEST, "target mismatch", json!({ "code": "invalid_request" }));
    }
    if action.starts_with("chat.group.") {
        let home_owner = caller.owner || server.served_account().as_deref() == Some(&caller.user_id);
        if !home_owner || authoritative_primary(parts.fleet.as_ref()).as_deref() != Some(&node) {
            return refuse_with_selected(selected_owned.as_deref(), StatusCode::FORBIDDEN, text::KEY_REFUSED, "group policy belongs to the primary owner", json!({}));
        }
    }
    let destructive = is_destructive(&action, &risk);
    let needs_step_up = needs_step_up(&action, &risk, caller.reach);
    // Recheck the live grant after any asynchronous inventory read.
    let Some(confirmed_key) = key_confirmation(server, caller, headers, submission.is_some(), &action, &inputs, &effective) else {
        return refuse_with_selected(selected_owned.as_deref(), StatusCode::FORBIDDEN, text::KEY_REFUSED, "key", json!({}));
    };
    if submission.is_some() && action == "admin.key.mint" {
        let scope = inputs.get("scope").and_then(|v| serde_json::from_value(v.clone()).ok());
        let actions = inputs["actions"].as_array();
        if !scope.zip(actions).is_some_and(|(scope, actions)| {
            actions.iter().all(|v| v.as_str().is_some_and(|a| keys::scoped_action(catalogue, a, scope)))
        }) {
            return refuse_with_selected(selected_owned.as_deref(), StatusCode::FORBIDDEN, text::KEY_REFUSED, "invalid grant", json!({}));
        }
    }
    if submission.is_some() && is_accounts_action(&action) && authoritative_primary(parts.fleet.as_ref()).as_deref() != Some(&node) {
        let moved_ticket = match ask_id.as_deref() {
            Some(id) => match admin.ask().lookup(&caller.user_id, &session, id) {
                ask_actions::Lookup::Found(ticket) if ticket.target != target_node => Some(id),
                _ => None,
            },
            None => None,
        };
        if let Some(id) = moved_ticket {
            admin.ask().burn(&caller.user_id, id);
            return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_STALE, "ask: stale review", json!({ "refused": "ask_stale" }));
        }
        return refuse_with_selected(selected_owned.as_deref(), StatusCode::FORBIDDEN, text::KEY_REFUSED, "wrong_authority", json!({ "code": "wrong_authority" }));
    }
    // A move of the primary holds every node's lock until its job ends (§4.5, §5.2). Only a board
    // that reads member jobs to their end can see that end, so without one the move is not started
    // at all: nothing is sent and no lock is taken (row A30-F2 wires its caller and that board).
    if risk != "read" && lock::group_wide(&action, &inputs) && !admin.jobs.board().recovers_group_locks() {
        return refuse_with_selected(selected_owned.as_deref(), StatusCode::NOT_IMPLEMENTED, text::NOT_READY, "group lock needs a job board", json!({}));
    }
    // Bind replay to `(principal, credential_id, target_node, Idempotency-Key)` across 24h retention,
    // comparing the stored canonical intent before any durable receipt replay or runner dispatch.
    let canonical = rest::canonical_inputs(catalogue, &action, &inputs);
    let remember = submission.is_none_or(|s| s.operation.method != "GET") || ask_id.is_some();
    let receipt_actor = if submission.is_some() {
        v1_actor(caller, &session, &target_node)
    } else {
        crate::auth::sha256_hex(&json!(["admin-actor-legacy", caller.user_id, credential_id(caller, &session)]).to_string())
    };
    // What the confirmation is checked against: v1's own, or the object a legacy body carried.
    let legacy_checked = rest::Submission::legacy(&action, legacy_confirm);
    let checked = submission.or_else(|| legacy_checked.as_ref().ok().and_then(Option::as_ref));
    let confirm_meta = checked.and_then(|s| s.confirmation_tuple());
    let route_kind = if submission.is_some() { "v1" } else { "legacy" };
    let intent_payload = json!([
        route_kind,
        node,
        target_node,
        canonical,
        ask_id,
        body.get("confirm").and_then(Value::as_str).map(str::trim),
        confirm_meta,
    ]);
    let intent = if submission.is_some() {
        let key = admin.v1_intent_key(&server.config.state_dir);
        rest::intent_digest_with_key(&key, &action, &intent_payload)
    } else {
        rest::intent_digest(&action, &intent_payload)
    };
    let request_key = if submission.is_some() {
        v1_request_key(&receipt_actor, &nonce)
    } else {
        caller.request_key(&nonce)
    };
    let keep = if submission.is_some() {
        lock::REST_RECEIPT_KEEP
    } else {
        lock::NONCE_KEEP
    };
    let runs_as_job =
        (effective.long || effective.cuts) && !matches!(action.as_str(), "cert.renew" | "cert.revoke");
    let now = admin.clock.now();
    let state_dir = server.config.state_dir.as_path();
    // The durable claim of this replay key (see the Ask actions design table): a changed intent is
    // refused before anything else, and every later step reads where the key stands.
    let v1_durable = submission.is_some() && remember;
    let durable_claim = if v1_durable {
        match admin.v1_claim(state_dir, &request_key, now) {
            Ok(claim) => claim,
            Err(()) => {
                return refuse_with_selected(selected_owned.as_deref(), StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, "intent store", json!({ "code": "intent_store_unavailable" }));
            }
        }
    } else {
        None
    };
    if durable_claim.as_ref().is_some_and(|prev| prev.intent != intent) {
        return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({}));
    }
    let mut recovered: Option<AskBinding> = None;
    // The box's review (§18.2): the ticket must be this admin's, in this session, for exactly this
    // node, action, box-carried inputs, target and resolved risk, and the page's typed confirmation
    // must match. A mismatch or a stale review is burnt; nothing is taken from the model.
    let ask = match ask_id.as_deref() {
        None => None,
        Some(id) => {
            let ticket = match admin.ask().lookup(&caller.user_id, &session, id) {
                ask_actions::Lookup::Found(ticket) => Some(ticket),
                ask_actions::Lookup::Unknown => match durable_claim.as_ref() {
                    // The same reviewed request was handed to the runner before the tickets were lost
                    // (a restart): it may only be recovered below, never run again.
                    Some(claim) if claim.phase != ClaimPhase::Reserved => {
                        recovered = Some(claim.ask.clone().unwrap_or_default());
                        None
                    }
                    _ => {
                        // A ticket handed to the runner under another key (a second card, a new key)
                        // was used; only a ticket that never ran is "no longer valid, nothing ran".
                        let dispatched = admin.v1_ticket(state_dir, &caller.user_id, id, now).map_or(true, |found| found.is_some());
                        if dispatched {
                            return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_USED, "ask: replay", json!({ "refused": "ask_replay" }));
                        }
                        return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_STALE, "ask: unknown review", json!({ "refused": "ask_unknown" }));
                    }
                },
            };
            match ticket {
                None => None,
                Some(ticket) => {
                    let nodes = parts.fleet.nodes();
                    let target_name = nodes.iter().find(|known| known.id == target_node).map(|known| known.name.as_str()).unwrap_or_default();
                    let node_ok = ticket.node == node || (is_accounts_action(&action) && ticket.target == node);
                    if node_ok && ticket.action == action && ticket.target == target_node && ticket.node != target_node {
                        selected_owned = Some(ticket.node.clone());
                    }
                    if !node_ok || ticket.action != action || ticket.hash != ask_actions::inputs_hash(catalogue, &action, &inputs) {
                        admin.ask().burn(&caller.user_id, id);
                        return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_MISMATCH, "ask: wrong target", json!({ "refused": "ask_mismatch" }));
                    }
                    // If this ticket was already spent by another nonce, refuse replay immediately.
                    if ticket.used.as_deref().is_some_and(|used| used != nonce) {
                        return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_USED, "ask: replay", json!({ "refused": "ask_replay" }));
                    }
                    if ticket.used.is_none() {
                        if action == "fleet.run" {
                            if ask_actions::fleet_selector(&inputs) != ticket.selector {
                                admin.ask().burn(&caller.user_id, id);
                                return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_MISMATCH, "ask: wrong fleet selector", json!({ "refused": "ask_mismatch" }));
                            }
                            let Ok(live_members) = ask_actions::resolve_fleet_members(server, parts.fleet.as_ref(), &inputs) else {
                                admin.ask().burn(&caller.user_id, id);
                                return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_STALE, "ask: stale fleet targets", json!({ "refused": "ask_stale" }));
                            };
                            if live_members != ticket.members {
                                admin.ask().burn(&caller.user_id, id);
                                return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_STALE, "ask: stale fleet targets", json!({ "refused": "ask_stale" }));
                            }
                        }
                        let expired = admin.clock.now().saturating_sub(ticket.created) >= ask_actions::TICKET_LIFETIME;
                        let stale_picks = ask_actions::live_picks(catalogue, &action, &inputs, parts.fleet.as_ref(), &target_node).as_ref() != Some(&ticket.picked_nodes);
                        // A later answer, a discard or another confirm ended the review this ticket was
                        // issued from: the ticket ends with it (x2-secrev-1473 round 4).
                        let superseded = ticket.review.as_deref().is_some_and(|from| !admin.conversations.holds_review(&session, &caller.user_id, from));
                        if expired || superseded || ticket.risk != risk || ticket.target != target_node || ticket.target_name != target_name || stale_picks {
                            admin.ask().burn(&caller.user_id, id);
                            return refuse_with_selected(selected_owned.as_deref(), StatusCode::CONFLICT, text::ASK_STALE, "ask: stale review", json!({ "refused": "ask_stale" }));
                        }
                    }
                    if let Some(phrase) = ticket.confirm.as_deref() {
                        let typed = body.get("confirm").and_then(Value::as_str).unwrap_or_default();
                        if !crate::auth::same_secret(typed.trim(), phrase) {
                            admin.ask().wrong_confirm(id);
                            return refuse_with_selected(selected_owned.as_deref(), StatusCode::PRECONDITION_REQUIRED, text::ASK_CONFIRM, "ask: confirmation", json!({ "refused": "ask_confirm", "confirm": "required" }));
                        }
                    }
                    Some((id.to_string(), ticket))
                }
            }
        }
    };
    let recovered_receipt = match (&recovered, ask_id.as_deref()) {
        (Some(_), Some(id)) => Some(ask_actions::ask_receipt_id(id, &nonce)),
        _ => None,
    };
    let receipt_id = recovered_receipt.as_deref().or(receipt_id);
    if let Some(selected) = recovered.as_ref().and_then(|binding| binding.selected.clone()) {
        selected_owned = Some(selected);
    }
    let selected_audit = selected_owned.as_deref();
    let refuse = |status: StatusCode, key: &str, why: &'static str, extra: Value| {
        admin.write_targeted_receipt(caller, selected_audit, receipt_id, Record { node: &target_node, action: &action, inputs: shown.clone(), risk: &risk, step_up: false, result: format!("refused: {why}"), job: None });
        failure(status, key, extra)
    };
    // Before anything runs: an invite that nobody can be given must not exist. A key's caller is never
    // shown the link, so there is nothing to refuse for it.
    let shown_link = shows_link(&action, &inputs) && (submission.is_none() || caller.key.is_none());
    let front = server.public_host(header_str(headers, header::HOST));
    let public = caller.reach == Reach::Public;
    let proxied = server.proxied_over_https(headers, caller.loopback_peer);
    let link_base = invite_base_origin(headers, public, front, proxied, server.lan_https());
    if shown_link && link_base.is_none() {
        let key = if !public && proxied == Some(false) { text::NO_LINK_PROXY } else { server.no_lan_https() };
        let code = match key {
            text::NO_LINK_PROXY => "no_link_proxy",
            text::NO_LINK_CERTIFICATE => "no_link_certificate",
            text::NO_LINK_NAME => "no_link_name",
            _ => "no_link_address",
        };
        return refuse(StatusCode::CONFLICT, key, "no link address", json!({ "refused": code }));
    }
    if legacy_checked.is_err() {
        return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "invalid_confirmation", json!({ "code": "invalid_confirmation" }));
    }
    if let Some(s) = checked.filter(|s| s.confirmation_supplied()) {
        let fleet_snapshot = match (&ask, &recovered) {
            (Some((_, ticket)), _) => ticket.snapshot.as_deref(),
            (None, Some(binding)) => binding.snapshot.as_deref(),
            _ => None,
        };
        let named = if submission.is_none() { s.legacy_inputs(&inputs) } else { inputs.clone() };
        if !s.confirmed(&node, &named, fleet_snapshot) {
            return refuse(StatusCode::BAD_REQUEST, text::BAD_REQUEST, "invalid_confirmation", json!({ "code": "invalid_confirmation" }));
        }
    } else if destructive {
        return refuse(StatusCode::PRECONDITION_REQUIRED, text::BAD_REQUEST, "confirmation_required", json!({ "code": "confirmation_required" }));
    }
    // A protection switched off (owner Q76b) is confirmed by typing the node's current name on every
    // path: an Ask ticket's phrase is that name (checked above; a recovered one ran already), the owner's step-up is that name
    // (below); every other caller types it into the structured confirmation, checked here before the
    // step-up is spent so a wrong name never burns the password proof.
    if typed_node_name(&action, &inputs) && ask.is_none() && recovered.is_none() && !(caller.owner && needs_step_up && !confirmed_key) {
        let name = parts.fleet.nodes().into_iter().find(|known| known.id == node).map(|known| known.name).unwrap_or_default();
        match checked.and_then(rest::Submission::typed_node_name).map(str::trim).filter(|typed| !typed.is_empty()) {
            None => return refuse(StatusCode::PRECONDITION_REQUIRED, text::NODE_NAME_WRONG, "node name required", json!({ "stepUp": "required", "risk": risk, "confirm": "nodeName" })),
            Some(typed) if name.trim().is_empty() || !crate::auth::same_secret(typed, name.trim()) => {
                return refuse(StatusCode::FORBIDDEN, text::NODE_NAME_WRONG, "node name", json!({ "refused": "node_name" }));
            }
            Some(_) => {}
        }
    }
    // A ticket lost by a restart is replaced by what its claim kept (the intent digest proves the same
    // ticket, inputs, target and typed confirmation): pinned members, snapshot and the selected member.
    let mut exec_inputs = match (&ask, &recovered) {
        (Some((_, ticket)), _) if action == "fleet.run" => ask_actions::pinned_fleet_inputs(&inputs, &ticket.members),
        (None, Some(binding)) if action == "fleet.run" => ask_actions::pinned_fleet_inputs(&inputs, &binding.members()),
        _ => inputs.clone(),
    };
    if let Some(picks) = ask.as_ref().map(|(_, ticket)| &ticket.picked_nodes).or_else(|| recovered.as_ref().map(|binding| &binding.picked_nodes)) {
        for (field, id) in picks {
            exec_inputs[field] = id.clone();
        }
    }
    let request = RunRequest { node: target_node.clone(), action: action.clone(), inputs: exec_inputs, risk: risk.clone(), job: runs_as_job, step_up: false, request_key, admin_id: caller.user_id.clone(), admin_name: caller.username.clone() };
    let mut claimed = if remember {
        admin.state().peek_for(&receipt_actor, &nonce, &node, &intent, request.job, now, keep)
    } else {
        lock::Claim::Fresh
    };
    if matches!(claimed, lock::Claim::Fresh)
        && let Some(cached) = durable_claim.as_ref().and_then(|c| c.answer.clone())
    {
        claimed = lock::Claim::Answered(cached);
    }
    match claimed {
        lock::Claim::Answered(mut first) => {
            let cached_job_id = first
                .get("job")
                .or_else(|| first.get("id").filter(|_| request.job))
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(job) = cached_job_id.as_deref()
                && parts.runner.reconcile_cached_job(&request, job).await.is_err()
            {
                admin.write_targeted_receipt(caller, selected_audit, receipt_id, Record { node: &target_node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "failed".to_string(), job: None });
                return answer(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": "Could not reconcile the job receipt on the primary." }));
            }
            if submission.is_some() && let Some(job) = cached_job_id.as_deref() {
                admin.write_targeted_receipt(caller, selected_audit, receipt_id, Record { node: &target_node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "replayed".to_string(), job: Some(job) });
                let board_rec = admin.jobs.board().job(job).await.ok();
                let op_body = match project_v1_operation(job, &target_node, &action, now, board_rec.as_ref()) {
                    Ok(projected) => projected,
                    Err(_) => first,
                };
                let location = format!("/api/admin/v1/nodes/{target_node}/operations/{job}");
                return answer_with_location(StatusCode::ACCEPTED, &location, op_body);
            }
            if action == "forge.status" {
                project_forge_status(server, caller, headers, &node, &mut first);
            }
            if action == "dashboard.summary" {
                project_developer_capability(&mut first);
            }
            crate::sidecars::sanitize_admin_sidecar_response(&action, &mut first);
            if submission.is_some() {
                admin.write_targeted_receipt(caller, selected_audit, receipt_id, Record { node: &target_node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "replayed".to_string(), job: first["job"].as_str() });
            }
            return answer(StatusCode::OK, first);
        }
        lock::Claim::Conflict => return refuse(StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({})),
        lock::Claim::Running => return refuse(StatusCode::CONFLICT, text::SAME_NONCE_RUNNING, "nonce running", json!({})),
        lock::Claim::Fresh => {}
    }
    // Handed to the runner before, with no answer kept (a restart, or a dropped connection): reconcile
    // against the job store, and otherwise refuse; never send it again (spec :232).
    let durable_phase = durable_claim.as_ref().map(|claim| claim.phase);
    if recovered.is_some() || durable_phase == Some(ClaimPhase::Dispatched) {
        if request.job && (effective.root == "none" || action == "host.setup") {
            match parts.runner.durable_receipt(&request).await {
                seams::DurableReceipt::Conflict => {
                    return refuse(StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({}));
                }
                seams::DurableReceipt::Replay(job) => {
                    admin.write_targeted_receipt(caller, selected_audit, receipt_id, Record { node: &target_node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "replayed".to_string(), job: Some(&job) });
                    let board_rec = admin.jobs.board().job(&job).await.ok();
                    let op_body = project_v1_operation(&job, &target_node, &action, now, board_rec.as_ref())
                        .unwrap_or_else(|_| queued_operation(&job, &target_node, &action, now));
                    let ticket = ask_id.as_deref().map(|id| (ticket_digest(&caller.user_id, id), TicketChange::SetJob(job.clone())));
                    if admin.set_v1_phase(state_dir, &request.request_key, ClaimPhase::Answered, Some(op_body.clone()), ticket, now).is_err() {
                        eprintln!("ragon web: a recovered operation's receipt could not be written");
                    }
                    let location = format!("/api/admin/v1/nodes/{target_node}/operations/{job}");
                    return answer_with_location(StatusCode::ACCEPTED, &location, op_body);
                }
                seams::DurableReceipt::None => {}
            }
        }
        if recovered.is_some() {
            return refuse(StatusCode::CONFLICT, text::ASK_USED, "ask: replay", json!({ "refused": "ask_replay" }));
        }
        return refuse(StatusCode::CONFLICT, text::OUTCOME_UNCONFIRMED, "outcome unconfirmed", json!({ "code": "outcome_unconfirmed" }));
    }
    if (effective.root == "none" || action == "host.setup") && request.job {
        if submission.is_some() {
            match parts.runner.durable_receipt(&request).await {
                seams::DurableReceipt::Conflict => {
                    return refuse(StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({}));
                }
                seams::DurableReceipt::Replay(job) => {
                    if ask.as_ref().is_some_and(|(_, ticket)| ticket.used.is_none()) {
                        return refuse(StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({}));
                    }
                    admin.write_targeted_receipt(caller, selected_audit, receipt_id, Record { node: &target_node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "replayed".to_string(), job: Some(&job) });
                    let board_rec = admin.jobs.board().job(&job).await.ok();
                    let op_body = project_v1_operation(&job, &target_node, &action, now, board_rec.as_ref())
                        .unwrap_or_else(|_| json!({
                            "id": job,
                            "node": target_node,
                            "action": action,
                            "state": "queued",
                            "cancellable": !jobs::NO_CANCEL.contains(&action.as_str()),
                            "submittedAt": audit::stamp(now),
                            "startedAt": Value::Null,
                            "endedAt": Value::Null,
                            "result": Value::Null,
                            "error": Value::Null,
                            "children": [],
                        }));
                    let location = format!("/api/admin/v1/nodes/{target_node}/operations/{job}");
                    return answer_with_location(StatusCode::ACCEPTED, &location, op_body);
                }
                seams::DurableReceipt::None => {}
            }
        } else {
            match parts.runner.checked_receipt(&request).await {
                seams::Receipt::IntentChanged => {
                    admin.write(caller, Record { node: &node, action: &action, inputs: shown, risk: &risk, step_up: false, result: "refused: intent changed".into(), job: None });
                    return intent_changed(json!(INTENT_CHANGED_REASON), true);
                }
                seams::Receipt::Job(job) => {
                    return answer(StatusCode::OK, json!({ "ok": true, "job": job, "risk": risk }));
                }
                seams::Receipt::Miss => {}
            }
        }
    }
    if ask.as_ref().is_some_and(|(_, ticket)| ticket.used.is_some()) {
        return refuse(StatusCode::CONFLICT, text::ASK_USED, "ask: replay", json!({ "refused": "ask_replay" }));
    }
    // The rate limit (row X13): the request holds a read token since admission; a changing action that
    // reaches the runner (no replay: those returned above) moves to the writes bucket.
    if risk != "read"
        && let Some(refused) = rate_upgrade(server, caller, headers, &action)
    {
        return refused;
    }
    // One box action at a time per admin, held until its answer (a long one: until its job starts).
    let running = match &ask {
        None => None,
        Some(_) => {
            if !admin.ask().begin(&caller.user_id) {
                return refuse(StatusCode::CONFLICT, text::ASK_BUSY, "ask: one at a time", json!({ "refused": "ask_busy" }));
            }
            Some(AskRunning { server: Arc::clone(server), user_id: caller.user_id.clone() })
        }
    };
    let mut stepped = false;
    if needs_step_up && !confirmed_key {
        // The page's password prompt knows `risky` and `danger`; on `/api/admin/run` a destructive
        // action classified `change` must not answer with a class the page drops.
        let asked_risk = if destructive && submission.is_none() { "danger" } else { risk.as_str() };
        let given = body.get("stepUp").and_then(Value::as_str).filter(|given| !given.is_empty());
        if caller.owner {
            // Accounts off, at the node itself: the node's own name stands for the password. A blank
            // proof is no proof, and a node whose name cannot be read now (gone from the fleet, or
            // nameless) accepts none: nothing runs (x2-secrev-1696 round 2).
            let name = parts.fleet.nodes().into_iter().find(|known| known.id == node).map(|known| known.name).unwrap_or_default();
            match given.map(str::trim).filter(|typed| !typed.is_empty()) {
                None => return refuse(StatusCode::PRECONDITION_REQUIRED, text::NODE_NAME_WRONG, "step-up required", json!({ "stepUp": "required", "risk": asked_risk, "confirm": "nodeName" })),
                Some(typed) if name.trim().is_empty() || !crate::auth::same_secret(typed, name.trim()) => {
                    return refuse(StatusCode::FORBIDDEN, text::NODE_NAME_WRONG, "node name", json!({ "refused": "node_name" }));
                }
                Some(_) => {}
            }
        } else {
            if !parts.step_up.has_password(&caller.user_id) {
                return refuse(StatusCode::FORBIDDEN, text::NEEDS_PASSWORD, "no password", json!({ "needsPassword": true, "refused": "no_password" }));
            }
            let Some(token) = given else {
                return refuse(StatusCode::PRECONDITION_REQUIRED, text::STEP_UP_REQUIRED, "step-up required", json!({ "stepUp": "required", "risk": asked_risk }));
            };
            let hash_source = if submission.is_some() { &canonical } else { &inputs };
            let hash = crate::auth::sha256_hex(&hash_source.to_string());
            match parts.step_up.consume(&caller.user_id, &action, &hash, &node, token) {
                Ok(()) => {}
                Err(StepUpFail::Locked) => return refuse(StatusCode::TOO_MANY_REQUESTS, text::STEP_UP_LOCKED, "step-up locked", json!({ "refused": "step_up_locked" })),
                Err(StepUpFail::Invalid) => return refuse(StatusCode::FORBIDDEN, text::STEP_UP_REFUSED, "step-up", json!({ "refused": "step_up" })),
            }
        }
        stepped = true;
    }
    let claimed = if remember {
        admin.state().claim_for(&receipt_actor, &nonce, &node, &intent, request.job, now, keep)
    } else {
        lock::Claim::Fresh
    };
    match claimed {
        lock::Claim::Fresh => {}
        lock::Claim::Conflict => return refuse(StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({})),
        lock::Claim::Running | lock::Claim::Answered(_) => {
            return refuse(StatusCode::CONFLICT, text::SAME_NONCE_RUNNING, "nonce running", json!({}));
        }
    }
    // From here an unanswered memory claim must not outlive this request: a dropped connection leaves
    // the durable `Dispatched` phase to answer an identical retry instead of "still running" forever.
    let unanswered = v1_durable.then(|| UnansweredNonce { server: Arc::clone(server), actor: receipt_actor.clone(), nonce: nonce.clone() });
    let mut prior_phase = ClaimPhase::Reserved;
    if v1_durable {
        let binding = ask.as_ref().map(|(_, ticket)| AskBinding {
            picked_nodes: ticket.picked_nodes.clone(),
            selected: selected_owned.clone(),
            members: if action == "fleet.run" {
                ticket.members.iter().map(|member| (member.id.clone(), member.name.clone(), member.revision.clone())).collect()
            } else {
                Vec::new()
            },
            snapshot: ticket.snapshot.clone(),
        });
        match admin.bind_v1_intent(state_dir, &request.request_key, &intent, binding, now) {
            Ok(V1Bind::Created) => {}
            Ok(V1Bind::Existing(claim)) if matches!(claim.phase, ClaimPhase::Reserved | ClaimPhase::Retryable) => prior_phase = claim.phase,
            Ok(V1Bind::Existing(_)) => {
                admin.state().forget(&receipt_actor, &nonce);
                return refuse(StatusCode::CONFLICT, text::SAME_NONCE_RUNNING, "nonce running", json!({}));
            }
            Ok(V1Bind::Conflict) => {
                admin.state().forget(&receipt_actor, &nonce);
                return refuse(StatusCode::CONFLICT, text::NONCE_USED, "nonce used", json!({}));
            }
            Err(()) => {
                admin.state().forget(&receipt_actor, &nonce);
                return refuse(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, "intent store", json!({ "code": "intent_store_unavailable" }));
            }
        }
    }
    // One changing action per node at a time; reads never wait for it and never take it (RQ-24.1, RQ-24.2).
    let changing = risk != "read";
    // A move of the primary changes every node, so it holds every node's lock, all or none.
    let mut locked: Vec<String> = if !changing {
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
    }
    if changing {
        let holder = lock::Holder { user_id: caller.user_id.clone(), username: caller.username.clone(), action: action.clone(), since: now, job: None };
        let taken = admin.state().take_all(&locked, holder);
        if taken.is_err() && lock::forced_power(&action, &inputs) {
            // Forced past the holder, whose lock stays as it is: this request holds none.
            locked.clear();
        } else if let Err((busy, held)) = taken {
            // Nothing was sent: the memory claim goes so an identical retry can run, while the durable
            // claim stays bound (to this intent and phase) so a changed request under the key is refused.
            if remember {
                admin.state().forget(&receipt_actor, &nonce);
            }
            let message = text::say(text::BUSY, &[("admin", &held.username), ("action", &held.action), ("node", &busy), ("since", &audit::stamp(held.since))]);
            admin.write_targeted_receipt(caller, selected_audit, receipt_id, Record { node: &target_node, action: &action, inputs: shown.clone(), risk: &risk, step_up: stepped, result: "refused: busy".to_string(), job: None });
            return answer(StatusCode::CONFLICT, json!({ "error": message, "busy": true, "holder": { "admin": held.username, "action": held.action, "since": audit::stamp(held.since) } }));
        }
    }
    // A request dropped mid-run (its caller gave up or the connection closed) must not keep the lock.
    let held = HeldLocks { server: Arc::clone(server), nodes: locked, held: std::sync::atomic::AtomicBool::new(true) };
    let release = || held.let_go();
    // On disk before anything is handed to the runner: this key (and, for the box, this ticket) may have run.
    let ticket_key = ask.as_ref().map(|(id, _)| ticket_digest(&caller.user_id, id));
    let mut ticket_inserted = false;
    if v1_durable {
        let ticket = ticket_key.clone().map(|digest| (digest, TicketChange::Insert(DurableTicket { at: now, key: nonce.clone(), job: None })));
        match admin.set_v1_phase(state_dir, &request.request_key, ClaimPhase::Dispatched, None, ticket, now) {
            Ok(inserted) => ticket_inserted = inserted,
            Err(()) => {
                release();
                admin.state().forget(&receipt_actor, &nonce);
                return refuse(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, "intent store", json!({ "code": "intent_store_unavailable" }));
            }
        }
    }
    // The accounts service is independent of the desk. Read it after all job waits,
    // change-lock acquisition and durable claim I/O. If admission is cancelled, undo
    // this unsent dispatch before releasing the change locks.
    let rollback_unsent = || {
        if v1_durable {
            let ticket = ticket_key.clone().filter(|_| ticket_inserted).map(|digest| (digest, TicketChange::Remove));
            if admin.set_v1_phase(state_dir, &request.request_key, prior_phase, None, ticket, now).is_err() {
                eprintln!("ragon web: an unsent submission's claim could not be written back");
            }
        }
        release();
    };
    let authorized = if ask.is_some() {
        let undo = OnDrop(Some(&rollback_unsent));
        let live = admit(server, headers, caller.reach, &action).await;
        undo.disarm();
        live.is_ok_and(|who| who.user_id == caller.user_id && who.username == caller.username && who.owner == caller.owner && who.key.is_none())
    } else {
        true
    };
    let mut stale = false;
    let spent = match &ask {
        Some((id, ticket)) => {
            let live = admin.parts();
            let fleet = live.fleet.as_ref();
            let mut desk = admin.ask();
            let target_current = fleet.reviewed_node(&ticket.target).is_some_and(|node| node.name == ticket.target_name)
                && (ticket.node == ticket.target || fleet.reviewed_node(&ticket.node).is_some());
            // The review a spent ticket came from must still be the conversation's, and ends here: it never
            // issues a second ticket.
            let current = ticket.review.as_deref().is_none_or(|from| admin.conversations.holds_review(&session, &caller.user_id, from));
            stale = !authorized || !target_current || !current
                || (is_accounts_action(&action) && fleet.primary().as_ref() != Some(&ticket.target))
                || (action == "fleet.run" && ask_actions::resolve_fleet_members(server, fleet, &inputs).as_ref().ok() != Some(&ticket.members))
                || (action != "fleet.run" && ask_actions::list_members(server, fleet, &ticket.picked_nodes).as_ref().ok() != Some(&ticket.members))
                || ask_actions::live_picks(catalogue, &action, &inputs, fleet, &target_node).as_ref() != Some(&ticket.picked_nodes)
                || resolve(server, caller, &action, &inputs) != effective
                || admin.clock.now().saturating_sub(ticket.created) >= ask_actions::TICKET_LIFETIME;
            if stale {
                desk.burn(&caller.user_id, id);
                false
            } else {
                // One decision under the conversation lock: the review still held, the ticket spent and the
                // review ended together, so a discard or a later answer never falls in between (x2-secrev-1473 round 5).
                match ticket.review.as_deref() {
                    Some(from) => admin.conversations.spend_review(&session, &caller.user_id, from, || desk.spend(&caller.user_id, id, &nonce, || admin.clock.now())),
                    None => desk.spend(&caller.user_id, id, &nonce, || admin.clock.now()),
                }
            }
        }
        None => true,
    };
    if !spent {
        rollback_unsent();
        if remember {
            admin.state().forget(&receipt_actor, &nonce);
        }
        if stale {
            return refuse(StatusCode::CONFLICT, text::ASK_STALE, "ask: stale review", json!({ "refused": "ask_stale" }));
        }
        if ask.as_ref().is_some_and(|(_, ticket)| admin.clock.now().saturating_sub(ticket.created) >= ask_actions::TICKET_LIFETIME) {
            return refuse(StatusCode::CONFLICT, text::ASK_STALE, "ask: stale review", json!({ "refused": "ask_stale" }));
        }
        return refuse(StatusCode::CONFLICT, text::ASK_USED, "ask: replay", json!({ "refused": "ask_replay" }));
    }
    let sent = Sent {
        server: Arc::clone(server),
        caller: caller.clone(),
        headers: headers.clone(),
        runner: parts.runner,
        v1: submission.is_some(),
        node,
        target_node,
        action,
        inputs,
        shown,
        risk,
        stepped,
        confirmed_key,
        selected_audit: selected_audit.map(str::to_owned),
        receipt_id: receipt_id.map(str::to_owned),
        receipt_actor,
        nonce,
        now,
        remember,
        v1_durable,
        ticket_key,
        ask,
        link_base,
        request,
        running,
        unanswered,
        held,
    };
    if !changing {
        return dispatched(sent).await;
    }
    // A change that was sent runs to its end, whoever still waits for it: its page may be closed, and
    // the node's lock, the audit line and the answer kept for a retry must still be the change's own.
    match tokio::spawn(rest::with_request_id(dispatched(sent))).await {
        Ok(response) => response,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({})),
    }
}

/// An admitted request at its hand-over to the runner, with all that it holds until its answer.
struct Sent {
    server: Arc<Server>,
    caller: Caller,
    headers: HeaderMap,
    runner: Arc<dyn Runner>,
    /// A named v1 operation, not `/api/admin/run`.
    v1: bool,
    node: String,
    target_node: String,
    action: String,
    inputs: Value,
    shown: Value,
    risk: String,
    stepped: bool,
    confirmed_key: bool,
    selected_audit: Option<String>,
    receipt_id: Option<String>,
    receipt_actor: String,
    nonce: String,
    now: u64,
    remember: bool,
    v1_durable: bool,
    ticket_key: Option<String>,
    ask: Option<(String, ask_actions::Ticket)>,
    link_base: Option<String>,
    request: RunRequest,
    running: Option<AskRunning>,
    unanswered: Option<UnansweredNonce>,
    held: HeldLocks,
}

/// Runs the request and settles it: the change lock, the audit line and the answer a retry gets.
async fn dispatched(sent: Sent) -> Response {
    let Sent {
        server, caller, headers, runner, v1, node, target_node, action, inputs, shown, risk, stepped, confirmed_key,
        selected_audit, receipt_id, receipt_actor, nonce, now, remember, v1_durable, ticket_key, ask, link_base,
        mut request, running: _running, unanswered: _unanswered, held,
    } = sent;
    let (server, caller, headers) = (&server, &caller, &headers);
    let admin = &server.admin;
    let state_dir = server.config.state_dir.as_path();
    let (selected_audit, receipt_id) = (selected_audit.as_deref(), receipt_id.as_deref());
    let release = || held.let_go();
    // After the hand-over: a failed write is reported, never undone.
    let recorded_key_for_settle = request.request_key.clone();
    let settle = |phase: ClaimPhase, answer: Option<Value>, job: Option<&str>| {
        if v1_durable {
            let ticket = match (&ticket_key, job) {
                (Some(digest), Some(job)) => Some((digest.clone(), TicketChange::SetJob(job.to_string()))),
                _ => None,
            };
            if admin.set_v1_phase(state_dir, &recorded_key_for_settle, phase, answer, ticket, now).is_err() {
                eprintln!("ragon web: an operation's receipt could not be written");
            }
        }
    };
    request.step_up = stepped || confirmed_key;
    let outcome = if action.starts_with("admin.key.") {
        match runner.allow_inline(&request).await {
            Ok(()) => key_actions::run(server, caller, headers, &action, &inputs).await,
            Err(reason) => RunAnswer::Failed { reason },
        }
    } else if matches!(action.as_str(), "cert.renew" | "cert.revoke") {
        match runner.allow_inline(&request).await {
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
        runner.run(request).await
    };
    let write = |result: &str, job: Option<&str>| {
        admin.write_targeted_receipt(
            caller,
            selected_audit,
            receipt_id,
            Record { node: &target_node, action: &action, inputs: shown.clone(), risk: &risk, step_up: stepped, result: result.to_string(), job },
        )
    };
    match outcome {
        RunAnswer::Started { job, member } => {
            // Without a member job board no read here can see the job end, so the primary lets go
            // once the member has started it, and the member's own job record holds its node until
            // the job ends (`AdminJobs.change_holder`, §5.2). A group lock is never let go here:
            // without such a board it is refused before anything runs, above.
            if member && held.nodes.len() == 1 && !admin.jobs.board().tracks_member_jobs() {
                release();
            } else {
                admin.state().bind_group(&held.nodes, &job);
                // A job holds it now; the job's end lets it go.
                held.keep();
            }
            if let Some((id, _)) = &ask {
                admin.ask().finish(&caller.user_id, id, &nonce, ask_actions::TicketOutcome::Job { job: job.clone() });
            }
            write("ok", Some(&job));
            if v1 {
                let board_rec = admin.jobs.board().job(&job).await.ok();
                let op_body = project_v1_operation(&job, &target_node, &action, now, board_rec.as_ref())
                    .unwrap_or_else(|_| queued_operation(&job, &target_node, &action, now));
                if remember {
                    admin.state().answer(&receipt_actor, &nonce, op_body.clone());
                }
                settle(ClaimPhase::Answered, Some(op_body.clone()), Some(&job));
                let location = format!("/api/admin/v1/nodes/{target_node}/operations/{job}");
                return answer_with_location(StatusCode::ACCEPTED, &location, op_body);
            }
            let first = json!({ "ok": true, "job": job, "risk": risk });
            if remember {
                admin.state().answer(&receipt_actor, &nonce, first.clone());
            }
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
                // The runner ran nothing; the key stays bound to this intent and an identical retry may run.
                if remember {
                    admin.state().forget(&receipt_actor, &nonce);
                }
                settle(ClaimPhase::Retryable, None, None);
                let reason = result
                    .get("summary")
                    .and_then(Value::as_str)
                    .filter(|summary| !summary.trim().is_empty())
                    .unwrap_or(NO_SOURCE_REASON);
                if let Some((id, _)) = &ask {
                    admin.ask().finish(&caller.user_id, id, &nonce, ask_actions::TicketOutcome::Failed { summary: reason.to_string() });
                }
                write("refused: no source", None);
                return answer(
                    StatusCode::FORBIDDEN,
                    json!({ "ok": false, "refused": "no_source", "error": reason }),
                );
            }
            if !ok
                && action == "energy.show"
                && result.get("greyed").and_then(Value::as_bool) == Some(true)
            {
                if remember {
                    admin.state().forget(&receipt_actor, &nonce);
                }
                settle(ClaimPhase::Retryable, None, None);
                if let Some((id, _)) = &ask {
                    admin.ask().finish(&caller.user_id, id, &nonce, ask_actions::TicketOutcome::Failed { summary: ENERGY_UNAVAILABLE_REASON.to_string() });
                }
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
            // Nothing ran. Kept out of the retry memory: the first inputs must still find their receipt.
            if !ok && result.get("refused").and_then(Value::as_str) == Some("intent_changed") {
                if remember {
                    admin.state().forget(&receipt_actor, &nonce);
                }
                settle(ClaimPhase::Retryable, None, None);
                if let Some((id, _)) = &ask {
                    let summary = result.get("summary").and_then(Value::as_str).unwrap_or(INTENT_CHANGED_REASON);
                    admin.ask().finish(&caller.user_id, id, &nonce, ask_actions::TicketOutcome::Failed { summary: summary.to_string() });
                }
                write("refused: intent changed", None);
                return intent_changed(result["summary"].clone(), !v1);
            }
            // "Not now" and "no answer yet" are not the request's answer: the retry must reach the
            // node, whose own receipt says whether it ran.
            let unanswered = !ok && matches!(result.get("refused").and_then(Value::as_str), Some("conflict" | "busy" | "busy_now"));
            // Before anybody gets it: the answer, its replay and Ask's ticket.
            let mut wire = json!({ "ok": ok, "result": result });
            crate::sidecars::sanitize_admin_sidecar_response(&action, &mut wire);
            let result = wire["result"].take();
            let summary_text = result.get("summary").and_then(Value::as_str).unwrap_or_default().to_string();
            if let Some((id, _)) = &ask {
                let ticket_outcome = if ok {
                    ask_actions::TicketOutcome::Succeeded { summary: summary_text }
                } else {
                    ask_actions::TicketOutcome::Failed { summary: summary_text }
                };
                admin.ask().finish(&caller.user_id, id, &nonce, ticket_outcome);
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
            if remember {
                if unanswered {
                    admin.state().forget(&receipt_actor, &nonce);
                } else {
                    admin.state().answer(&receipt_actor, &nonce, first.clone());
                }
            }
            // An unanswered one stays bound to its intent and may be sent again: the node holds its
            // request ID, so sending it again cannot run it twice.
            if unanswered {
                settle(ClaimPhase::Retryable, None, None);
            } else {
                settle(ClaimPhase::Answered, Some(first.clone()), None);
            }
            if ok && action == "forge.status" {
                project_forge_status(server, caller, headers, &node, &mut first);
            }
            if ok && (!v1 || caller.key.is_none()) && let Some(once) = once {
                first["result"]["once"] = decorate_once(&action, link_base.as_deref(), once);
            }
            answer(StatusCode::OK, first)
        }
        RunAnswer::Failed { reason } => {
            release();
            // Release the running slot so an identical retry of the same accepted intent can retry (REST_API:229),
            // while the durable claim stays bound (`Retryable`) so any changed intent under that key 409s.
            if remember {
                admin.state().forget(&receipt_actor, &nonce);
            }
            settle(ClaimPhase::Retryable, None, None);
            if let Some((id, _)) = &ask {
                admin.ask().finish(&caller.user_id, id, &nonce, ask_actions::TicketOutcome::Failed { summary: reason.clone() });
            }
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
            // Any other read on a member that is off the network, unpaired or too old is an
            // unavailable area, not a gateway fault: the page shows the reason in place.
            if risk == "read"
                && !v1
                && known_unavailable_failure_code(&reason).is_some()
            {
                return answer(
                    StatusCode::OK,
                    json!({
                        "ok": false,
                        "risk": risk,
                        "result": { "ok": false, "greyed": true, "reason": reason, "summary": reason },
                    }),
                );
            }
            answer(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": reason }))
        }
        RunAnswer::Busy | RunAnswer::Unavailable => {
            let busy = matches!(outcome, RunAnswer::Busy);
            release();
            if remember {
                admin.state().forget(&receipt_actor, &nonce);
            }
            settle(ClaimPhase::Retryable, None, None);
            if let Some((id, _)) = &ask {
                admin.ask().finish(&caller.user_id, id, &nonce, ask_actions::TicketOutcome::Failed { summary: if busy { text::say(text::MEMBER_BUSY, &[]) } else { String::new() } });
            }
            write("failed", None);
            failure(StatusCode::SERVICE_UNAVAILABLE, if busy { text::MEMBER_BUSY } else { text::NOT_READY }, json!({}))
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn primary_listener_certificate_is_read_from_the_configured_home() {
        let home = tempfile::tempdir().unwrap();
        let tls = home.path().join(crate::tls::TLS_DIR);
        std::fs::create_dir_all(&tls).unwrap();
        let identity = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        std::fs::write(tls.join("server.pem"), identity.cert.pem()).unwrap();

        let mut config = crate::server::Config::for_test(home.path(), home.path().join("client"), 3100);
        config.user_config = Some(home.path().join(".config/dreamference/config.toml"));
        let server = super::Server::new(config).unwrap();
        let (state, fingerprint) = super::local_web_listener_tls(&server, "primary", Some("primary"));
        assert_eq!(state, Some("available"));
        assert_eq!(fingerprint.unwrap().len(), 64);
    }

    #[test]
    fn the_v1_intent_key_is_kept_across_a_restart_even_when_the_state_dir_is_new() {
        let dir = std::env::temp_dir().join(format!("ragon-v1-key-{}", rand::random::<u64>())).join("state");
        let first = Admin::default().v1_intent_key(&dir);
        let second = Admin::default().v1_intent_key(&dir);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        assert_eq!(first, second);
    }

    use super::*;

    #[test]
    fn an_invite_link_names_an_address_that_another_machine_can_open_over_https() {
        let lan = "https://box.local:3100";
        let from = |pairs: &[(header::HeaderName, &'static str)]| {
            pairs.iter().map(|(name, value)| (name.clone(), header::HeaderValue::from_static(value))).collect::<HeaderMap>()
        };
        for (origin, host, public, front, with_lan, without) in [
            ("https://box.example", "box.example", false, true, "https://box.example", Some("https://box.example")),
            ("https://box.local:3100", "box.local:3100", false, false, lan, Some("https://box.local:3100")),
            ("http://192.0.2.9:3100", "192.0.2.9:3100", false, false, lan, None),
            ("http://127.0.0.1.example:3100", "127.0.0.1.example:3100", false, false, lan, None),
            ("http://127.0.0.1:3100", "127.0.0.1:3100", false, false, lan, Some("http://127.0.0.1:3100")),
            ("http://localhost:3100", "localhost:3100", false, false, lan, Some("http://localhost:3100")),
            ("https://localhost:3100", "localhost:3100", false, false, lan, Some("https://localhost:3100")),
            ("http://[::1]:3100", "[::1]:3100", false, false, lan, Some("http://[::1]:3100")),
            ("app://-", "box.local:3100", false, false, lan, None),
            ("app://-", "box.example", false, true, lan, Some("https://box.example")),
            ("app://-", "127.0.0.1:3100", false, false, lan, Some("http://127.0.0.1:3100")),
            ("https://node.example.org", "node.example.org", true, true, lan, None),
        ] {
            let headers = from(&[(header::ORIGIN, origin), (header::HOST, host)]);
            let proxied = front.then_some(true);
            assert_eq!(invite_base_origin(&headers, public, front, proxied, Some(lan.to_string())).as_deref(), Some(with_lan), "{origin} {host}");
            assert_eq!(invite_base_origin(&headers, public, front, proxied, None).as_deref(), without, "{origin} {host}");
        }
        assert_eq!(invite_base_origin(&HeaderMap::new(), false, false, None, None), None);
    }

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

    fn move_record(answer: Value) -> Value {
        json!({"id": "job1", "node": "n1", "action": "node.primary", "state": if answer["ok"] == true { "done" } else { "failed" }, "started": "2026-01-01T00:00:00Z", "result": answer})
    }

    fn move_result(answer: Value) -> Value {
        let record = move_record(answer);
        project_v1_operation("job1", "n1", "node.primary", 0, Some(&record)).ok().expect("projects")["result"].clone()
    }

    #[test]
    fn a_finished_move_carries_its_answer_moved() {
        let step = json!({"step": "seal", "ok": true, "summary": "sealed"});
        let result = move_result(json!({"ok": true, "summary": "Moved.", "primary": "n2", "steps": [step], "manual": []}));
        assert_eq!(result["summary"], "Moved.");
        assert_eq!(result["move"], json!({"ok": true, "primary": "n2", "steps": [step], "manual": []}));
    }

    #[test]
    fn a_finished_move_can_report_that_company_sign_in_was_carried_over() {
        let result = move_result(json!({
            "ok": true, "summary": "Moved.", "primary": "n2", "steps": [], "manual": [],
            "companySignInCarried": true, "enterpriseKey": "private fixture"
        }));
        assert_eq!(result["move"]["companySignInCarried"], true);
        assert!(result["move"].get("enterpriseKey").is_none());
    }

    #[test]
    fn a_keys_counts_pass_the_allowlist_and_nothing_else_of_them_does() {
        let day = json!({"day": "2026-12-22", "requests": 3, "input_tokens": 300, "output_tokens": 60, "key": "sk-ragon-secret"});
        let keys = |usage: Value| {
            let id = "a".repeat(32);
            let row = json!({
                "selector": format!("{id}:{id}"), "accountId": id, "username": "ana", "keyId": id, "name": "work",
                "status": "active", "usage": usage,
            });
            let fields = json!({"regularKeys": [row]});
            let (rows, unavailable) = sanitize_regular_keys(fields.as_object().unwrap());
            assert!(!unavailable && rows.len() == 1);
            rows[0].clone()
        };
        let passed = json!({"day": "2026-12-22", "requests": 3, "inputTokens": 300, "outputTokens": 60});
        assert_eq!(keys(json!([day]))["usage"], json!([passed]));
        let odd = json!([
            day, 3, {"day": "2026-12-22"}, {"day": "<b>today</b>", "requests": 1, "input_tokens": 1, "output_tokens": 1},
            {"day": "2026-12-22", "requests": -1, "input_tokens": 1, "output_tokens": 1},
        ]);
        assert_eq!(keys(odd)["usage"], json!([passed]));
        for none in [json!([]), json!("x"), json!(null), json!([{"day": "2026-12-22"}])] {
            assert!(keys(none).get("usage").is_none());
        }
        assert_eq!(keys(Value::Array(vec![day; 200]))["usage"].as_array().unwrap().len(), KEY_USAGE_DAYS);
    }

    #[test]
    fn a_rolled_back_move_carries_its_steps() {
        let steps = json!([{"step": "seal", "ok": false, "summary": "refused"}]);
        let result = move_result(json!({"ok": false, "summary": "Rolled back.", "primary": "n1", "steps": steps, "manual": []}));
        assert_eq!(result["summary"], "Rolled back.");
        assert_eq!(result["move"]["ok"], false);
        assert_eq!(result["move"]["primary"], "n1");
        assert_eq!(result["move"]["steps"], steps);
        assert_eq!(result["move"]["manual"], json!([]));
    }

    #[test]
    fn a_move_that_needs_hands_carries_its_manual_commands() {
        let manual = json!(["On n3: ragon-admin node primary n1"]);
        let result = move_result(json!({"ok": false, "summary": "Not rolled back.", "primary": "n2", "steps": [], "manual": manual}));
        assert_eq!(result["move"]["manual"], manual);
    }

    #[test]
    fn only_a_move_and_only_a_whole_answer_gets_the_move_field() {
        let whole = json!({"ok": true, "summary": "x", "primary": "n2", "steps": [], "manual": []});
        let record = json!({"id": "j", "node": "n1", "action": "update.roll", "state": "done", "started": "2026-01-01T00:00:00Z", "result": whole});
        let other = project_v1_operation("j", "n1", "update.roll", 0, Some(&record)).ok().expect("projects");
        assert!(other["result"].get("move").is_none());
        let partial = move_result(json!({"ok": true, "summary": "x", "primary": "n2"}));
        assert!(partial.get("move").is_none());
    }

    #[test]
    fn a_cancelled_operation_says_what_the_cancel_did_not_stop() {
        let shown = |result: Value| {
            let record = json!({"id": "j", "node": "n1", "action": "diag.bundle", "state": "cancelled", "started": "2026-01-01T00:00:00Z", "result": result});
            project_v1_operation("j", "n1", "diag.bundle", 0, Some(&record)).ok().expect("projects")["result"].clone()
        };
        assert_eq!(shown(json!({"summary": "Nothing was stopped."})), json!({"summary": "Nothing was stopped.", "changed": true}));
        assert_eq!(shown(Value::Null), Value::Null);
    }

    #[test]
    fn a_succeeded_operation_projects_the_stored_changed_field() {
        let unchanged = json!({
            "id": "j",
            "node": "n1",
            "action": "index.budget",
            "state": "done",
            "started": "2026-01-01T00:00:00Z",
            "result": {
                "ok": true,
                "summary": "Memory budget remains 1024 MB.",
                "fields": { "memoryMb": 1024, "changed": false },
            },
        });
        let projected = project_v1_operation("j", "n1", "index.budget", 0, Some(&unchanged))
            .ok()
            .expect("projects");
        assert_eq!(projected["result"]["changed"], json!(false));
        assert_eq!(projected["result"]["summary"], json!("Memory budget remains 1024 MB."));
    }
}
