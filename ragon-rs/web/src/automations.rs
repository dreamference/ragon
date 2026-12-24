//! The automations API inside `ragon web` (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §§3.3, 4.1, 4.3).
//!
//! Each web server installs its store-backed handler before scheduler startup. On a primary node
//! (`node-advertise.json` with `"auth": "primary"` and no `"primary"`), authenticated requests
//! route through [`ragon_automations_sched::Api::handle_primary`] with a per-caller
//! [`PairedOwners`] provider backed by verified owner pairings; on member or standalone machines,
//! requests stay strictly local and fail closed on primary-only routes or foreign creates.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ragon_automations_sched::api::{PairedOwners, owner_collection};
use ragon_automations_sched::host::{node_refusal, primary_of_node};
use ragon_automations_sched::serve::now_ms;
use ragon_automations_sched::{Api, ApiResponse};
use rustls::pki_types::{CertificateDer, ServerName};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{auth, policy};
use crate::server::Server;

/// `(method, path, query, body) -> (status, JSON)`, or `None` for a path that is not an
/// automations route.
pub type Handler =
    dyn Fn(&str, &str, &HashMap<String, String>, &[u8]) -> Option<(u16, Value)> + Send + Sync;

/// Directory under `<state_dir>` holding private owner hop pairings (`0700` dir, `0600` JSON files).
pub const OWNERS_DIR: &str = "owners";
/// Response header emitted by `ragon web` on `/api/automations*` to bind the answering scheduler's machine ID.
pub const NODE_ID_HEADER: &str = "x-ragon-node-id";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PAIRING_FILE_BYTES: usize = 32 * 1024;
const MAX_ROLE_FILE_BYTES: usize = 64 * 1024;
const MAX_NODE_RECORD_BYTES: usize = 16 * 1024;
const MAX_CA_FILE_BYTES: usize = 128 * 1024;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Verified caller authority carried from `ragon web`'s HTTP guard into automations routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    kind: CallerKind,
    served_account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CallerKind {
    OwnerSession,
    ControlDevice { device_id: String },
    WatchDevice { device_id: String },
    BridgeBinding { user_id: String },
}

impl Caller {
    pub fn owner_session(served_account: Option<String>) -> Self {
        Self {
            kind: CallerKind::OwnerSession,
            served_account,
        }
    }

    pub fn control_device(device_id: String, served_account: Option<String>) -> Self {
        Self {
            kind: CallerKind::ControlDevice { device_id },
            served_account,
        }
    }

    pub fn watch_device(device_id: String, served_account: Option<String>) -> Self {
        Self {
            kind: CallerKind::WatchDevice { device_id },
            served_account,
        }
    }

    pub fn bridge_binding(user_id: String) -> Self {
        Self {
            served_account: Some(user_id.clone()),
            kind: CallerKind::BridgeBinding { user_id },
        }
    }

    /// Whether the caller signed in with a phone bridge's binding key.
    pub fn is_bridge(&self) -> bool {
        matches!(self.kind, CallerKind::BridgeBinding { .. })
    }

    fn check_route_permission(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<(), ApiResponse> {
        match &self.kind {
            CallerKind::OwnerSession | CallerKind::ControlDevice { .. } => Ok(()),
            CallerKind::WatchDevice { .. } => {
                if method == "GET" {
                    Ok(())
                } else {
                    Err(api_error(403, "watch devices cannot modify automations"))
                }
            }
            CallerKind::BridgeBinding { .. } => check_bridge_route_operation(method, path, body),
        }
    }

    fn check_dispatch_permission(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<(), ApiResponse> {
        match &self.kind {
            CallerKind::OwnerSession | CallerKind::ControlDevice { .. } => Ok(()),
            CallerKind::WatchDevice { .. } => {
                Err(api_error(403, "watch devices cannot modify automations"))
            }
            CallerKind::BridgeBinding { .. } => check_bridge_dispatch_operation(method, path, body),
        }
    }

    fn authorized_for_account(&self, pairing_account: Option<&str>) -> bool {
        let Some(expected) = pairing_account else {
            return true;
        };
        match &self.kind {
            CallerKind::BridgeBinding { user_id } => {
                user_id == expected && self.served_account.as_deref() == Some(expected)
            }
            _ => self.served_account.as_deref() == Some(expected),
        }
    }
}

/// Persisted primary-to-owner pairing record under `<state_dir>/owners/<encoded-owner>.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerPairing {
    /// Canonical owner machine/node identifier (`sidecar.node`).
    pub owner: String,
    /// Canonical fleet node ID when the scheduler's owner name differs from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Base URL of the owner's `ragon web` (`https://host:port`, or `http://127.0.0.1:port` on loopback).
    pub url: String,
    /// Dedicated `ragon_device=<token>` (or bare token) paired with that owner's `ragon web`.
    pub device_cookie: String,
    /// PEM-encoded CA certificate pinning the owner's TLS server certificate.
    /// Required for `https://` unless the node's CA is already pinned under `<codex_home>/nodes/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_pem: Option<String>,
    /// Optional account `user_id` bound to this pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// Whether `<home>/.config/dreamference/nodes/<node_id>.json` must also authorize this owner.
    /// Defaults to `true` for canonical owners or when the fleet pairing directory exists.
    /// An explicit `node_id` always requires a fleet pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_node_pairing: Option<bool>,
}

/// Validates and atomically writes an [`OwnerPairing`] into `<state_dir>/owners/` with `0700`/`0600` permissions.
pub fn save_owner_pairing(state_dir: &Path, pairing: &OwnerPairing) -> io::Result<PathBuf> {
    let invalid = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_string());
    let encoded_name = pairing_file_name(&pairing.owner).map_err(|e| invalid(&e))?;
    if pairing
        .node_id
        .as_deref()
        .is_some_and(|id| !policy::admin_node_id(id))
    {
        return Err(invalid("invalid pairing node_id"));
    }
    let _ = parse_device_cookie(&pairing.device_cookie).map_err(|e| invalid(&e))?;
    let endpoint = parse_owner_url(&pairing.url).map_err(|e| invalid(&e))?;
    if !endpoint.https && pairing.ca_pem.is_some() {
        return Err(invalid("plain HTTP owner pairing cannot carry a CA pin; use https://"));
    }
    if !endpoint.https && !is_loopback_host(&endpoint.host) {
        return Err(invalid("non-loopback owner pairings must use https://"));
    }
    if let Some(pem) = &pairing.ca_pem {
        let _ = parse_pinned_roots(pem.as_bytes()).map_err(|e| invalid(&e))?;
    }
    if pairing
        .account_id
        .as_deref()
        .is_some_and(|acct| acct.trim().is_empty())
    {
        return Err(invalid("account_id cannot be empty"));
    }

    let serialized = format!(
        "{}\n",
        serde_json::to_string_pretty(pairing).map_err(|e| invalid(&e.to_string()))?
    );
    if serialized.len() > MAX_PAIRING_FILE_BYTES {
        return Err(invalid("owner pairing exceeds the record size limit"));
    }
    let owners_dir = state_dir.join(OWNERS_DIR);
    if !check_private_directory(state_dir)? {
        auth::private_dir(state_dir)?;
    }
    if !check_private_directory(&owners_dir)? {
        auth::private_dir(&owners_dir)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging = state_dir.join(format!(".owner-pairing-{}-{seq}.tmp", std::process::id()));
    auth::write_private(&staging, &serialized)?;
    let target = owners_dir.join(encoded_name);
    if let Err(err) = std::fs::rename(&staging, &target) {
        let _ = std::fs::remove_file(&staging);
        return Err(err);
    }
    Ok(target)
}

/// Registers a fleet owner from the web CLI with the node check and an explicit HTTPS pin.
pub(crate) fn register_owner_pairing(
    state_dir: &Path,
    home: &Path,
    mut pairing: OwnerPairing,
    cookie_path: &Path,
    ca_path: &Path,
) -> io::Result<()> {
    let invalid = |msg| io::Error::new(io::ErrorKind::InvalidInput, msg);
    if !pairing.url.starts_with("https://") {
        return Err(invalid("owner registration requires an HTTPS URL"));
    }
    let cookie = read_regular_file(cookie_path, MAX_PAIRING_FILE_BYTES, true)?
        .ok_or_else(|| invalid("device cookie file is missing"))?;
    let cookie = std::str::from_utf8(&cookie).map_err(|_| invalid("device cookie is not UTF-8"))?;
    pairing.device_cookie = cookie.trim().to_owned();
    if !pairing.device_cookie.starts_with("ragon_device=") {
        return Err(invalid("owner registration requires a ragon_device cookie"));
    }
    let node_id = pairing
        .node_id
        .as_deref()
        .filter(|id| policy::admin_node_id(id))
        .ok_or_else(|| invalid("owner registration requires a canonical node_id"))?;
    if pairing.owner == ragon_automations_sched::host::machine_name(home) {
        return Err(invalid("owner registration requires a remote owner"));
    }
    let nodes_dir = home.join(".config/dreamference/nodes");
    let check_node = || -> io::Result<()> {
        match verify_node_record(&nodes_dir, node_id) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(invalid("owner node is not paired")),
            Err(_) => Err(invalid("owner node pairing is invalid or unreadable")),
        }
    };
    check_node()?;
    let ca = read_regular_file(ca_path, MAX_CA_FILE_BYTES, false)?
        .ok_or_else(|| invalid("pinned CA file is missing"))?;
    pairing.ca_pem = Some(String::from_utf8(ca).map_err(|_| invalid("pinned CA is not UTF-8"))?);
    pairing.require_node_pairing = Some(true);
    let path = save_owner_pairing(state_dir, &pairing)?;
    // An unpair may have removed the fleet record while the owner record was being written.
    if let Err(err) = check_node() {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        return Err(err);
    }
    Ok(())
}

/// Removes `<state_dir>/owners/<encoded-owner>.json` if present.
pub fn remove_owner_pairing(state_dir: &Path, owner: &str) -> io::Result<bool> {
    let encoded_name = pairing_file_name(owner)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
    let owners_dir = state_dir.join(OWNERS_DIR);
    if !check_private_directory(state_dir)? || !check_private_directory(&owners_dir)? {
        return Ok(false);
    }
    match std::fs::remove_file(owners_dir.join(encoded_name)) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Installs the production scheduler [`Api`] handler onto `server`, wiring primary vs member/local
/// routing and per-caller [`PairedOwners`] resolution.
pub fn install(server: &Server, home: &Path, api: Arc<Api>) -> bool {
    server.automations.install_scheduler(SchedulerRoutes {
        api,
        home: home.to_path_buf(),
        codex_home: server.config.codex_home.clone(),
        state_dir: server.config.state_dir.clone(),
        cache: Arc::new(Mutex::new(HashMap::new())),
    })
}

enum Installed {
    Plain(Arc<Handler>),
    Scheduler(SchedulerRoutes),
}

struct SchedulerRoutes {
    api: Arc<Api>,
    home: PathBuf,
    codex_home: PathBuf,
    state_dir: PathBuf,
    cache: Arc<Mutex<HashMap<String, CachedOwnerViews>>>,
}

#[derive(Clone)]
struct CachedOwnerViews {
    fingerprint: String,
    account_id: Option<String>,
    views: Vec<Value>,
}

#[derive(Default)]
pub struct Routes {
    installed: OnceLock<Installed>,
}

impl Routes {
    /// Installs a plain test/local handler; the first installation wins and later ones return `false`.
    pub fn install(&self, handler: Arc<Handler>) -> bool {
        self.installed.set(Installed::Plain(handler)).is_ok()
    }

    /// Whether this server answers automations itself; without a handler every call is a 503.
    pub fn installed(&self) -> bool {
        self.installed.get().is_some()
    }

    fn install_scheduler(&self, scheduler: SchedulerRoutes) -> bool {
        self.installed.set(Installed::Scheduler(scheduler)).is_ok()
    }

    /// Machine identifier of the installed scheduler [`Api`], when backed by one.
    pub fn machine(&self) -> Option<&str> {
        match self.installed.get()? {
            Installed::Plain(_) => None,
            Installed::Scheduler(routes) => Some(routes.api.machine()),
        }
    }

    /// Answers one request without explicit caller context (kept for plain handler unit tests;
    /// scheduler-backed routes fail closed with 401).
    pub fn answer(
        &self,
        method: &str,
        path: &str,
        query: &HashMap<String, String>,
        body: &[u8],
    ) -> (u16, Value) {
        match self.installed.get() {
            Some(Installed::Plain(handler)) => handler(method, path, query, body)
                .unwrap_or_else(|| (404, json!({ "error": "no such automations route" }))),
            Some(Installed::Scheduler(_)) => (401, json!({ "error": "authentication required" })),
            None => (
                503,
                json!({ "error": "automations are not built into this ragon web" }),
            ),
        }
    }

    /// Answers one authenticated request carrying verified [`Caller`] permissions.
    pub fn answer_for_caller(
        &self,
        caller: &Caller,
        method: &str,
        path: &str,
        query: &HashMap<String, String>,
        body: &[u8],
    ) -> (u16, Value) {
        match self.installed.get() {
            Some(Installed::Plain(handler)) => {
                if let Err(denied) = caller.check_route_permission(method, path, body) {
                    return (denied.status, denied.body);
                }
                handler(method, path, query, body)
                    .unwrap_or_else(|| (404, json!({ "error": "no such automations route" })))
            }
            Some(Installed::Scheduler(routes)) => routes
                .answer(caller, method, path, query, body)
                .unwrap_or_else(|| (404, json!({ "error": "no such automations route" }))),
            None => (
                503,
                json!({ "error": "automations are not built into this ragon web" }),
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeMode {
    Local,
    Member,
    Primary,
}

impl SchedulerRoutes {
    fn answer(
        &self,
        caller: &Caller,
        method: &str,
        path: &str,
        query: &HashMap<String, String>,
        body: &[u8],
    ) -> Option<(u16, Value)> {
        let trimmed = path.trim_end_matches('/');
        let clean_path = if trimmed.is_empty() { path } else { trimmed };
        let rest = clean_path.strip_prefix("/api/automations")?;
        if !rest.is_empty() && !rest.starts_with('/') {
            return None;
        }
        if let Err(denied) = caller.check_route_permission(method, clean_path, body) {
            return Some((denied.status, denied.body));
        }
        let mode = match resolve_node_mode(&self.home, self.api.machine()) {
            Ok(mode) => mode,
            Err(err) => return Some((err.status, err.body)),
        };
        let now = now_ms();
        let response = match mode {
            NodeMode::Primary => {
                let peers = ProductionPairedOwners {
                    caller,
                    local_machine: self.api.machine(),
                    home: &self.home,
                    codex_home: &self.codex_home,
                    state_dir: &self.state_dir,
                    cache: &self.cache,
                };
                self.api
                    .handle_primary(&peers, method, path, query, body, now)?
            }
            NodeMode::Member if method == "POST" && (rest.is_empty() || starts_run(rest)) => {
                let primary = primary_of_node(&self.home).unwrap_or_default();
                return Some((409, json!({ "error": node_refusal(&primary) })));
            }
            NodeMode::Local | NodeMode::Member => {
                if method == "POST"
                    && rest.is_empty()
                    && let Some(refused) =
                        check_local_create_owner(self.api.machine(), body)
                {
                    return Some((refused.status, refused.body));
                }
                self.api.handle(method, path, query, body, now)?
            }
        };
        Some((response.status, response.body))
    }
}

/// Whether `rest` (after `/api/automations`) is `/<id>/run`: a new run of an automation.
fn starts_run(rest: &str) -> bool {
    matches!(rest.trim_start_matches('/').split('/').collect::<Vec<_>>().as_slice(), [id, "run"] if *id != "runs")
}

fn check_local_create_owner(machine: &str, body: &[u8]) -> Option<ApiResponse> {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return None;
    };
    let node = value.get("sidecar")?.get("node")?;
    match node.as_str() {
        Some(owner) if owner == machine => None,
        Some(owner) if !owner.is_empty() => Some(api_error(
            409,
            "foreign create requires an owner-scoped route",
        )),
        _ if node.is_null() => None,
        _ => Some(api_error(400, "sidecar: invalid node")),
    }
}

fn resolve_node_mode(home: &Path, expected_machine: &str) -> Result<NodeMode, ApiResponse> {
    let config_dir = home.join(".config").join("dreamference");
    let advert_path = config_dir.join("node-advertise.json");
    let raw = match read_regular_file(&advert_path, MAX_ROLE_FILE_BYTES, false) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(NodeMode::Local),
        Err(_) => return Err(api_error(503, "node role configuration is unreadable")),
    };
    let parsed: Value = serde_json::from_slice(&raw)
        .map_err(|_| api_error(503, "node role configuration is malformed"))?;
    let Some(map) = parsed.as_object() else {
        return Err(api_error(503, "node role configuration must be an object"));
    };
    match map.get("primary") {
        Some(Value::String(primary_id)) => {
            if primary_id.trim().is_empty() {
                return Err(api_error(503, "node role primary id cannot be empty"));
            }
            return Ok(NodeMode::Member);
        }
        Some(Value::Null) | None => {}
        Some(_) => return Err(api_error(503, "node role primary field is invalid")),
    }
    match map.get("auth") {
        Some(Value::String(auth_mode)) if auth_mode == "primary" => {
            let node_id_path = config_dir.join("node-id");
            match read_regular_file(&node_id_path, 256, false) {
                Ok(Some(bytes)) => {
                    let id = std::str::from_utf8(&bytes)
                        .ok()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| api_error(503, "primary node-id is invalid"))?;
                    if id != expected_machine {
                        return Err(api_error(503, "primary node-id does not match scheduler machine"));
                    }
                }
                Ok(None) => {}
                Err(_) => return Err(api_error(503, "primary node-id is unreadable")),
            }
            Ok(NodeMode::Primary)
        }
        Some(Value::Null) | None => Ok(NodeMode::Local),
        Some(_) => Err(api_error(503, "node role auth field is invalid")),
    }
}

struct ProductionPairedOwners<'a> {
    caller: &'a Caller,
    local_machine: &'a str,
    home: &'a Path,
    codex_home: &'a Path,
    state_dir: &'a Path,
    cache: &'a Mutex<HashMap<String, CachedOwnerViews>>,
}

struct VerifiedPairing {
    owner: String,
    endpoint: OwnerEndpoint,
    cookie_token: String,
    tls_roots: Option<Arc<rustls::RootCertStore>>,
    account_id: Option<String>,
    fingerprint: String,
    /// A paired node, not a user's own computer.
    is_node: bool,
}

#[derive(Clone, Debug)]
struct OwnerEndpoint {
    https: bool,
    host: String,
    port: u16,
    authority: String,
}

enum OwnerFetchError {
    Offline,
    Failed(ApiResponse),
}

impl PairedOwners for ProductionPairedOwners<'_> {
    fn views(&self) -> Result<Vec<Value>, ApiResponse> {
        let pairings = self.load_authorized_pairings()?;
        let mut collected = Vec::new();
        for pairing in &pairings {
            match fetch_owner_views(pairing) {
                Ok(views) => {
                    let mut guard = self
                        .cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.insert(
                        pairing.owner.clone(),
                        CachedOwnerViews {
                            fingerprint: pairing.fingerprint.clone(),
                            account_id: pairing.account_id.clone(),
                            views: views.clone(),
                        },
                    );
                    collected.extend(views);
                }
                Err(OwnerFetchError::Offline) => {
                    let cached = {
                        let guard = self
                            .cache
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard
                            .get(&pairing.owner)
                            .filter(|entry| {
                                entry.fingerprint == pairing.fingerprint
                                    && entry.account_id == pairing.account_id
                            })
                            .cloned()
                    };
                    match cached {
                        Some(entry) => collected.extend(entry.views),
                        None => {
                            return Err(api_error(
                                503,
                                format!("paired owner {} is offline", pairing.owner),
                            ));
                        }
                    }
                }
                Err(OwnerFetchError::Failed(err)) => {
                    self.cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&pairing.owner);
                    return Err(err);
                }
            }
        }
        Ok(collected)
    }

    fn dispatch(&self, owner: &str, method: &str, path: &str, body: &[u8]) -> ApiResponse {
        if let Err(denied) = self.caller.check_dispatch_permission(method, path, body) {
            return denied;
        }
        let target_op = match classify_owner_dispatch_route(method, path) {
            Ok(op) => op,
            Err(err) => return err,
        };
        let pairings = match self.load_authorized_pairings() {
            Ok(pairings) => pairings,
            Err(err) => return err,
        };
        let Some(pairing) = pairings.iter().find(|p| p.owner == owner) else {
            return api_error(403, "owner is not paired");
        };
        // What a node already has can still be changed and deleted.
        if pairing.is_node && matches!(target_op, DispatchOp::Create | DispatchOp::Run) {
            return api_error(409, &node_refusal(self.local_machine));
        }
        let reply = match send_owner_once(pairing, method, path, body) {
            Ok(reply) => reply,
            Err(OwnerSendError::Offline) => {
                return api_error(503, format!("owner {owner} is offline"));
            }
            Err(OwnerSendError::DestinationAuth) => {
                self.evict_cache(owner);
                return api_error(502, format!("could not authenticate owner {owner}"));
            }
            Err(OwnerSendError::Indeterminate) => {
                return api_error(
                    502,
                    format!("indeterminate response from owner {owner}; delivery unconfirmed"),
                );
            }
        };

        if (200..300).contains(&reply.status) {
            if reply.node_id.as_deref() != Some(owner) {
                return api_error(
                    502,
                    format!("owner {owner} did not confirm destination identity"),
                );
            }
            let Ok(mut json_body) = serde_json::from_slice::<Value>(&reply.body) else {
                return api_error(502, format!("invalid JSON receipt from owner {owner}"));
            };
            if !json_body.is_object() {
                return api_error(502, format!("invalid JSON receipt from owner {owner}"));
            }
            match target_op {
                DispatchOp::Create => {
                    if reply.status != 201 || !bind_dispatched_automation_view(&mut json_body, owner) {
                        return api_error(502, format!("indeterminate create receipt from owner {owner}"));
                    }
                    if let Some(view) = json_body.get("automation").cloned() {
                        self.upsert_cached_view(pairing, view);
                    }
                }
                DispatchOp::Patch(id) => {
                    if reply.status != 200
                        || json_body.pointer("/automation/id").and_then(Value::as_str) != Some(id)
                        || !bind_dispatched_automation_view(&mut json_body, owner)
                    {
                        return api_error(502, format!("indeterminate patch receipt from owner {owner}"));
                    }
                    if let Some(view) = json_body.get("automation").cloned() {
                        self.upsert_cached_view(pairing, view);
                    }
                }
                DispatchOp::Delete(id) => {
                    if reply.status != 200
                        || json_body.get("deleted").and_then(Value::as_str) != Some(id)
                    {
                        return api_error(502, format!("indeterminate delete receipt from owner {owner}"));
                    }
                    self.remove_cached_view(pairing, id);
                }
                DispatchOp::Run => {
                    let valid_run = reply.status == 202
                        && json_body.get("accepted") == Some(&Value::Bool(true))
                        && json_body
                            .get("run_id")
                            .and_then(Value::as_str)
                            .is_some_and(|run_id| !run_id.is_empty());
                    if !valid_run {
                        return api_error(502, format!("indeterminate run receipt from owner {owner}"));
                    }
                }
            }
            return ApiResponse {
                status: reply.status,
                body: json_body,
            };
        }

        if (400..600).contains(&reply.status) {
            if reply.node_id_conflict
                || reply
                    .node_id
                    .as_deref()
                    .is_some_and(|reported| reported != owner)
            {
                self.evict_cache(owner);
                return api_error(502, format!("owner {owner} identity mismatch"));
            }
            if matches!(reply.status, 401 | 403) {
                self.evict_cache(owner);
            }
            let body_json = serde_json::from_slice::<Value>(&reply.body)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| {
                    json!({ "error": format!("owner {owner} refused request (HTTP {})", reply.status) })
                });
            return ApiResponse {
                status: reply.status,
                body: body_json,
            };
        }

        api_error(
            502,
            format!("indeterminate response from owner {owner}; delivery unconfirmed"),
        )
    }
}

impl ProductionPairedOwners<'_> {
    fn evict_cache(&self, owner: &str) {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(owner);
    }

    fn upsert_cached_view(&self, pairing: &VerifiedPairing, view: Value) {
        let Some(id) = view.get("id").and_then(Value::as_str) else {
            return;
        };
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get_mut(&pairing.owner)
            && entry.fingerprint == pairing.fingerprint
            && entry.account_id == pairing.account_id
        {
            entry.views.retain(|v| v.get("id").and_then(Value::as_str) != Some(id));
            entry.views.push(view);
        }
    }

    fn remove_cached_view(&self, pairing: &VerifiedPairing, id: &str) {
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get_mut(&pairing.owner)
            && entry.fingerprint == pairing.fingerprint
            && entry.account_id == pairing.account_id
        {
            entry.views.retain(|v| v.get("id").and_then(Value::as_str) != Some(id));
        }
    }

    fn load_authorized_pairings(&self) -> Result<Vec<VerifiedPairing>, ApiResponse> {
        let owners_dir = self.state_dir.join(OWNERS_DIR);
        match check_private_directory(&owners_dir) {
            Ok(false) => {
                self.cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
                return Ok(Vec::new());
            }
            Ok(true) => {}
            Err(_) => return Err(api_error(503, "paired owner directory is unsafe or unreadable")),
        }

        let nodes_dir = self.home.join(".config").join("dreamference").join("nodes");
        let nodes_dir_exists = match std::fs::symlink_metadata(&nodes_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(api_error(503, "node pairings directory is invalid"));
                }
                true
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => false,
            Err(_) => return Err(api_error(503, "node pairings directory is unreadable")),
        };

        let entries = std::fs::read_dir(&owners_dir)
            .map_err(|_| api_error(503, "could not read paired owners directory"))?;
        let mut file_names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|_| api_error(503, "could not read paired owners entry"))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| api_error(503, "invalid paired owner filename"))?;
            if !name.ends_with(".json") {
                return Err(api_error(503, "unexpected entry in paired owners directory"));
            }
            file_names.push(name);
        }
        file_names.sort();

        let mut seen_owners = HashSet::new();
        let mut active_fingerprints: HashMap<String, String> = HashMap::new();
        let mut authorized = Vec::new();

        for file_name in file_names {
            let path = owners_dir.join(&file_name);
            let raw = read_regular_file(&path, MAX_PAIRING_FILE_BYTES, true)
                .map_err(|_| api_error(503, "paired owner record is unsafe or unreadable"))?
                .ok_or_else(|| api_error(503, "paired owner record disappeared"))?;
            let pairing: OwnerPairing = serde_json::from_slice(&raw)
                .map_err(|_| api_error(503, "paired owner record is malformed"))?;

            if pairing.owner.is_empty()
                || pairing.owner == self.local_machine
                || pairing_file_name(&pairing.owner).as_deref() != Ok(file_name.as_str())
                || !seen_owners.insert(pairing.owner.clone())
            {
                return Err(api_error(503, "paired owner record identity is invalid"));
            }

            let node_id = match pairing.node_id.as_deref() {
                Some(id) if policy::admin_node_id(id) => Some(id),
                Some(_) => return Err(api_error(503, "paired owner node_id is invalid")),
                None => Some(pairing.owner.as_str()).filter(|id| policy::admin_node_id(id)),
            };
            let require_node = pairing.node_id.is_some()
                || pairing
                    .require_node_pairing
                    .unwrap_or(nodes_dir_exists || node_id.is_some());
            let mut node_stamp = String::new();
            if require_node {
                let Some(node_id) = node_id else { continue };
                match verify_node_record(&nodes_dir, node_id)? {
                    Some(stamp) => node_stamp = stamp,
                    None => continue, // Unpaired via `ragon-admin node remove`; fail closed as unpaired.
                }
            }

            let cookie_token = parse_device_cookie(&pairing.device_cookie)
                .map_err(|_| api_error(503, "paired owner credential is invalid"))?;
            let endpoint = parse_owner_url(&pairing.url)
                .map_err(|_| api_error(503, "paired owner URL is invalid"))?;
            let pinned_ca_path = self
                .codex_home
                .join("nodes")
                .join(node_id.unwrap_or(&pairing.owner))
                .join("ca.pem");
            let file_ca = if pairing.ca_pem.is_none() {
                read_regular_file(&pinned_ca_path, MAX_CA_FILE_BYTES, false)
                    .map_err(|_| api_error(503, "pinned node CA is unreadable"))?
            } else {
                None
            };

            let (tls_roots, ca_digest) = if endpoint.https {
                let pem_bytes = match (&pairing.ca_pem, file_ca) {
                    (Some(inline), _) => inline.as_bytes().to_vec(),
                    (None, Some(disk)) => disk,
                    (None, None) => {
                        return Err(api_error(503, "HTTPS owner pairing requires a pinned CA"));
                    }
                };
                let roots = parse_pinned_roots(&pem_bytes)
                    .map_err(|_| api_error(503, "paired owner CA certificate is invalid"))?;
                (Some(Arc::new(roots)), hex_sha256(&pem_bytes))
            } else {
                if pairing.ca_pem.is_some() || file_ca.is_some() || !is_loopback_host(&endpoint.host) {
                    return Err(api_error(
                        503,
                        "non-loopback or CA-pinned owner pairing must use https://",
                    ));
                }
                (None, String::new())
            };

            let fingerprint = hex_sha256(
                format!(
                    "{}|{}|{}|{}|{}|{}",
                    pairing.owner,
                    pairing.url,
                    hex_sha256(cookie_token.as_bytes()),
                    ca_digest,
                    pairing.account_id.as_deref().unwrap_or(""),
                    node_stamp,
                )
                .as_bytes(),
            );
            active_fingerprints.insert(pairing.owner.clone(), fingerprint.clone());

            if !self
                .caller
                .authorized_for_account(pairing.account_id.as_deref())
            {
                continue;
            }

            authorized.push(VerifiedPairing {
                owner: pairing.owner,
                endpoint,
                cookie_token,
                tls_roots,
                account_id: pairing.account_id,
                fingerprint,
                is_node: !node_stamp.is_empty(),
            });
        }

        {
            let mut guard = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.retain(|owner, cached| {
                active_fingerprints
                    .get(owner)
                    .is_some_and(|fp| fp == &cached.fingerprint)
            });
        }

        Ok(authorized)
    }
}

fn verify_node_record(nodes_dir: &Path, node_id: &str) -> Result<Option<String>, ApiResponse> {
    if !policy::admin_node_id(node_id) {
        return Ok(None);
    }
    match std::fs::symlink_metadata(nodes_dir) {
        Ok(meta) if meta.is_dir() => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        _ => return Err(api_error(503, "node pairings directory is invalid or unreadable")),
    }
    let has_node_id = |record: &Value| record.get("node").and_then(Value::as_str) == Some(node_id);
    let has_user = |record: &Value| {
        record
            .get("user")
            .and_then(Value::as_str)
            .is_some_and(|user| !user.trim().is_empty())
    };

    let direct_path = nodes_dir.join(format!("{node_id}.json"));
    if let Some(raw) = read_regular_file(&direct_path, MAX_NODE_RECORD_BYTES, false)
        .map_err(|_| api_error(503, "paired node record is unreadable"))?
    {
        let record: Value = serde_json::from_slice(&raw)
            .map_err(|_| api_error(503, "paired node record is malformed"))?;
        if !has_node_id(&record) || !has_user(&record) {
            return Err(api_error(503, "paired node record does not match node_id"));
        }
        if policy::unpaired_record(&record) || policy::unchecked_record(&record) {
            return Ok(None);
        }
        return Ok(Some(hex_sha256(&raw)));
    }

    // Some records may use a different filename. Only their canonical node field can authorize.
    let entries = std::fs::read_dir(nodes_dir)
        .map_err(|_| api_error(503, "could not read node pairings directory"))?;
    let mut matched = None;
    for entry in entries {
        let entry = entry.map_err(|_| api_error(503, "could not read node pairing entry"))?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json")
            || path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(policy::admin_node_id)
        {
            continue;
        }
        let Ok(Some(raw)) = read_regular_file(&path, MAX_NODE_RECORD_BYTES, false) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        if has_node_id(&record) && !policy::unpaired_record(&record) && !policy::unchecked_record(&record) {
            if !has_user(&record) || matched.is_some() {
                return Err(api_error(503, "paired node records are invalid or ambiguous"));
            }
            matched = Some(hex_sha256(&raw));
        }
    }
    Ok(matched)
}

fn fetch_owner_views(pairing: &VerifiedPairing) -> Result<Vec<Value>, OwnerFetchError> {
    let reply = match send_owner_once(pairing, "GET", "/api/automations", &[]) {
        Ok(reply) => reply,
        Err(OwnerSendError::Offline) => return Err(OwnerFetchError::Offline),
        Err(OwnerSendError::DestinationAuth) => {
            return Err(OwnerFetchError::Failed(api_error(
                502,
                format!("could not authenticate paired owner {}", pairing.owner),
            )));
        }
        Err(OwnerSendError::Indeterminate) => {
            return Err(OwnerFetchError::Failed(api_error(
                502,
                format!("paired owner {} returned an invalid HTTP response", pairing.owner),
            )));
        }
    };

    // A node of the cluster accepts only the link: it runs no automation, so it has none to list.
    if reply.status == 403
        && serde_json::from_slice::<Value>(&reply.body)
            .is_ok_and(|body| body.pointer("/error/code").and_then(Value::as_str) == Some(crate::primary_only::PRIMARY_ONLY_CODE))
    {
        return Ok(Vec::new());
    }
    if reply.status != 200 {
        return Err(OwnerFetchError::Failed(api_error(
            502,
            format!(
                "paired owner {} refused index query (HTTP {})",
                pairing.owner, reply.status
            ),
        )));
    }
    if reply.node_id.as_deref() != Some(pairing.owner.as_str()) {
        return Err(OwnerFetchError::Failed(api_error(
            502,
            format!("paired owner {} did not confirm destination identity", pairing.owner),
        )));
    }
    let body: Value = serde_json::from_slice(&reply.body).map_err(|_| {
        OwnerFetchError::Failed(api_error(
            502,
            format!("paired owner {} returned invalid JSON", pairing.owner),
        ))
    })?;
    if body.get("machine").and_then(Value::as_str) != Some(pairing.owner.as_str()) {
        return Err(OwnerFetchError::Failed(api_error(
            502,
            format!("paired owner {} reported unexpected machine identity", pairing.owner),
        )));
    }
    let Some(items) = body.get("automations").and_then(Value::as_array) else {
        return Err(OwnerFetchError::Failed(api_error(
            502,
            format!("paired owner {} returned a malformed automations list", pairing.owner),
        )));
    };

    let mut bound = Vec::new();
    for item in items {
        let Some(mut obj) = item.as_object().cloned() else {
            return Err(OwnerFetchError::Failed(api_error(
                502,
                format!("paired owner {} returned a non-object automation view", pairing.owner),
            )));
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            return Err(OwnerFetchError::Failed(api_error(
                502,
                format!("paired owner {} returned an entry without id", pairing.owner),
            )));
        };
        if !valid_automation_id(id) {
            return Err(OwnerFetchError::Failed(api_error(
                502,
                format!("paired owner {} returned an invalid automation id", pairing.owner),
            )));
        }
        match obj.get("foreign") {
            Some(Value::Bool(true)) => continue,
            Some(Value::Bool(false)) | None => {}
            Some(_) => {
                return Err(OwnerFetchError::Failed(api_error(
                    502,
                    format!("paired owner {} returned an invalid foreign flag", pairing.owner),
                )));
            }
        }
        match obj.get("owner") {
            Some(Value::String(claimed)) if claimed == &pairing.owner => {}
            Some(Value::String(claimed)) if !claimed.is_empty() => continue,
            None => {}
            Some(_) => {
                return Err(OwnerFetchError::Failed(api_error(
                    502,
                    format!("paired owner {} returned an invalid owner field", pairing.owner),
                )));
            }
        }
        if obj
            .get("sidecar")
            .and_then(|s| s.get("node"))
            .and_then(Value::as_str)
            .is_some_and(|node| !node.is_empty() && node != pairing.owner)
        {
            continue;
        }
        obj.insert("owner".to_string(), json!(pairing.owner));
        obj.insert("foreign".to_string(), json!(true));
        bound.push(Value::Object(obj));
    }
    Ok(bound)
}

fn bind_dispatched_automation_view(response_body: &mut Value, owner: &str) -> bool {
    let Some(automation) = response_body
        .get_mut("automation")
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let Some(id) = automation.get("id").and_then(Value::as_str) else {
        return false;
    };
    if !valid_automation_id(id) {
        return false;
    }
    if automation.get("owner").and_then(Value::as_str) != Some(owner) {
        return false;
    }
    if automation.get("foreign") == Some(&Value::Bool(true)) {
        return false;
    }
    if automation
        .get("sidecar")
        .and_then(|s| s.get("node"))
        .is_some_and(|node| !node.is_null() && node.as_str() != Some(owner))
    {
        return false;
    }
    automation.insert("owner".to_string(), json!(owner));
    automation.insert("foreign".to_string(), json!(true));
    true
}

enum DispatchOp<'a> {
    Create,
    Patch(&'a str),
    Delete(&'a str),
    Run,
}

fn classify_owner_dispatch_route<'a>(
    method: &str,
    path: &'a str,
) -> Result<DispatchOp<'a>, ApiResponse> {
    if path.bytes().any(|b| b <= b' ' || b == 0x7f) || path.contains(['?', '#']) {
        return Err(api_error(400, "invalid owner dispatch path"));
    }
    if path == "/api/automations" {
        return if method == "POST" {
            Ok(DispatchOp::Create)
        } else {
            Err(api_error(404, "no such owner route"))
        };
    }
    let Some(rest) = path.strip_prefix("/api/automations/") else {
        return Err(api_error(404, "no such owner route"));
    };
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(api_error(404, "no such owner route"));
    }
    match (method, parts.as_slice()) {
        ("PATCH", [id]) if valid_automation_id(id) => Ok(DispatchOp::Patch(id)),
        ("DELETE", [id]) if valid_automation_id(id) => Ok(DispatchOp::Delete(id)),
        ("POST", [id, "run"]) if valid_automation_id(id) => Ok(DispatchOp::Run),
        _ => Err(api_error(404, "no such owner route")),
    }
}

fn check_bridge_route_operation(
    method: &str,
    path: &str,
    body: &[u8],
) -> Result<(), ApiResponse> {
    if path == "/api/automations" {
        return if matches!(method, "GET" | "POST") {
            Ok(())
        } else {
            Err(api_error(403, "operation not permitted for phone bridge binding"))
        };
    }
    let Some(rest) = path.strip_prefix("/api/automations/") else {
        return Err(api_error(403, "operation not permitted for phone bridge binding"));
    };
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(api_error(403, "operation not permitted for phone bridge binding"));
    }
    match (method, parts.as_slice()) {
        ("GET", ["index" | "reports"]) => Ok(()),
        ("PATCH" | "DELETE", [id]) if valid_automation_id(id) => Ok(()),
        ("POST", [id, "run"]) if valid_automation_id(id) => Ok(()),
        ("POST", ["owners", seg, "entries", id, "run"])
            if valid_owner_segment(seg) && valid_automation_id(id) =>
        {
            Ok(())
        }
        ("PATCH", ["owners", seg, "entries", id])
            if valid_owner_segment(seg) && valid_automation_id(id) =>
        {
            validate_bridge_patch_body(body)
        }
        _ => Err(api_error(403, "operation not permitted for phone bridge binding")),
    }
}

fn check_bridge_dispatch_operation(
    method: &str,
    path: &str,
    body: &[u8],
) -> Result<(), ApiResponse> {
    let Some(rest) = path.strip_prefix("/api/automations/") else {
        return Err(api_error(403, "operation not permitted for phone bridge binding"));
    };
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(api_error(403, "operation not permitted for phone bridge binding"));
    }
    match (method, parts.as_slice()) {
        ("POST", [id, "run"]) if valid_automation_id(id) => Ok(()),
        ("PATCH", [id]) if valid_automation_id(id) => validate_bridge_patch_body(body),
        ("POST", ["owners", seg, "entries", id, "run"])
            if valid_owner_segment(seg) && valid_automation_id(id) =>
        {
            Ok(())
        }
        ("PATCH", ["owners", seg, "entries", id])
            if valid_owner_segment(seg) && valid_automation_id(id) =>
        {
            validate_bridge_patch_body(body)
        }
        _ => Err(api_error(403, "operation not permitted for phone bridge binding")),
    }
}

fn validate_bridge_patch_body(body: &[u8]) -> Result<(), ApiResponse> {
    let parsed: Value = serde_json::from_slice(body)
        .map_err(|err| api_error(400, format!("send a patch as JSON: {err}")))?;
    let Some(map) = parsed.as_object() else {
        return Err(api_error(400, "patch must be a JSON object"));
    };
    if map.len() == 1
        && matches!(
            map.get("status").and_then(Value::as_str),
            Some("PAUSED" | "ACTIVE")
        )
    {
        Ok(())
    } else {
        Err(api_error(
            403,
            "phone bridge bindings may only pause or resume automations",
        ))
    }
}

pub(crate) fn valid_automation_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && !matches!(id, "runs" | "reports")
}

pub(crate) fn valid_owner_segment(segment: &str) -> bool {
    if segment.is_empty() || segment.len() > 256 || matches!(segment, "." | "..") {
        return false;
    }
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            i += 1;
        } else if b == b'%' {
            let Some(hex) = bytes.get(i + 1..i + 3) else {
                return false;
            };
            let Ok(hex_str) = std::str::from_utf8(hex) else {
                return false;
            };
            let Some(decoded) = crate::ascii_hex_u64(hex_str).and_then(|value| u8::try_from(value).ok()) else {
                return false;
            };
            if matches!(decoded, b'/' | b'\\' | b'%') || decoded < 0x20 || decoded == 0x7f {
                return false;
            }
            i += 3;
        } else {
            return false;
        }
    }
    true
}

struct RawOwnerReply {
    status: u16,
    node_id: Option<String>,
    node_id_conflict: bool,
    body: Vec<u8>,
}

enum OwnerSendError {
    Offline,
    DestinationAuth,
    Indeterminate,
}

/// The first of the vetted addresses that accepts a connection, tried in order.
fn connect_first(addrs: &[SocketAddr]) -> Option<TcpStream> {
    addrs.iter().find_map(|addr| TcpStream::connect_timeout(addr, CONNECT_TIMEOUT).ok())
}

#[cfg(test)]
mod connect_first_tests {
    use super::*;

    #[test]
    fn a_dead_first_address_falls_through_to_the_live_one() {
        // Port 1: no test beside this one can be given it, so the connection is refused.
        let dead_addr = SocketAddr::from(([127, 0, 0, 1], 1));
        let live = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let live_addr = live.local_addr().unwrap();
        let tcp = connect_first(&[dead_addr, live_addr]).expect("the second address connects");
        assert_eq!(tcp.peer_addr().unwrap(), live_addr);
        assert!(live.accept().is_ok());
    }

    #[test]
    fn no_live_address_is_offline() {
        // Port 1: no test beside this one can be given it, so the connection is refused.
        let dead_addr = SocketAddr::from(([127, 0, 0, 1], 1));
        assert!(connect_first(&[dead_addr]).is_none());
        assert!(connect_first(&[]).is_none());
    }
}

fn send_owner_once(
    pairing: &VerifiedPairing,
    method: &str,
    path: &str,
    payload: &[u8],
) -> Result<RawOwnerReply, OwnerSendError> {
    let addrs = resolve_allowed_endpoint_addrs(&pairing.endpoint)?;
    if !pairing.endpoint.https && !addrs.iter().all(|addr| is_loopback_ip(addr.ip())) {
        return Err(OwnerSendError::DestinationAuth);
    }

    // `localhost` may resolve to `::1` first while the owner listens on `127.0.0.1` only (macOS lists
    // `::1` first), so every vetted address is tried in order and the first that connects is used.
    let mut tcp = connect_first(&addrs).ok_or(OwnerSendError::Offline)?;
    let peer = tcp.peer_addr().map_err(|_| OwnerSendError::DestinationAuth)?;
    if !is_allowed_node_ip(peer.ip()) || (!pairing.endpoint.https && !is_loopback_ip(peer.ip())) {
        return Err(OwnerSendError::DestinationAuth);
    }
    let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
    let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));

    let wire = build_http_request(&pairing.endpoint, &pairing.cookie_token, method, path, payload)?;

    let raw = if let Some(roots) = &pairing.tls_roots {
        let client_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| OwnerSendError::DestinationAuth)?
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
        let clean_host = pairing
            .endpoint
            .host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let server_name =
            ServerName::try_from(clean_host).map_err(|_| OwnerSendError::DestinationAuth)?;
        let mut conn = rustls::ClientConnection::new(Arc::new(client_config), server_name)
            .map_err(|_| OwnerSendError::DestinationAuth)?;
        while conn.is_handshaking() {
            conn.complete_io(&mut tcp)
                .map_err(|_| OwnerSendError::DestinationAuth)?;
        }
        let mut tls_stream = rustls::StreamOwned::new(conn, tcp);
        tls_stream
            .write_all(&wire)
            .and_then(|()| tls_stream.flush())
            .map_err(|_| OwnerSendError::Indeterminate)?;
        read_stream_bounded(&mut tls_stream).map_err(|_| OwnerSendError::Indeterminate)?
    } else {
        tcp.write_all(&wire)
            .and_then(|()| tcp.flush())
            .map_err(|_| OwnerSendError::Indeterminate)?;
        read_stream_bounded(&mut tcp).map_err(|_| OwnerSendError::Indeterminate)?
    };

    parse_strict_http_response(&raw).map_err(|_| OwnerSendError::Indeterminate)
}

fn build_http_request(
    endpoint: &OwnerEndpoint,
    cookie_token: &str,
    method: &str,
    path: &str,
    payload: &[u8],
) -> Result<Vec<u8>, OwnerSendError> {
    let scheme = if endpoint.https { "https" } else { "http" };
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nOrigin: {scheme}://{authority}\r\nCookie: {}={cookie_token}\r\nAccept: application/json\r\nConnection: close\r\n",
        auth::DEVICE_COOKIE,
        authority = endpoint.authority,
    );
    if !payload.is_empty() || matches!(method, "POST" | "PATCH" | "PUT") {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    head.push_str("\r\n");
    let mut wire = Vec::with_capacity(head.len() + payload.len());
    wire.extend_from_slice(head.as_bytes());
    wire.extend_from_slice(payload);
    Ok(wire)
}

fn read_stream_bounded<R: Read>(reader: &mut R) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n > MAX_HTTP_RESPONSE_BYTES {
                    return Err("owner response exceeded size limit".into());
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            // Peer closing TLS without close_notify after sending full Content-Length/chunked body:
            // strict Content-Length / chunked-terminator framing below rejects any actual truncation.
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(err.to_string()),
        }
    }
    if out.is_empty() {
        return Err("empty HTTP response".into());
    }
    Ok(out)
}

fn parse_strict_http_response(raw: &[u8]) -> Result<RawOwnerReply, String> {
    let Some(header_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("malformed HTTP response headers".into());
    };
    let head = std::str::from_utf8(&raw[..header_end]).map_err(|_| "non-UTF8 HTTP headers")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or("missing status line")?;
    let mut status_parts = status_line.split_whitespace();
    let version = status_parts.next().ok_or("missing HTTP version")?;
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return Err("unsupported HTTP version".into());
    }
    let code_str = status_parts.next().ok_or("missing HTTP status")?;
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid HTTP status code".into());
    }
    let status: u16 = code_str.parse().map_err(|_| "invalid HTTP status code")?;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut node_id: Option<String> = None;
    let mut node_id_conflict = false;

    for line in lines {
        if line.starts_with([' ', '\t']) {
            return Err("obs-fold header rejected".into());
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err("malformed header line".into());
        };
        if !is_http_token(name.as_bytes()) {
            return Err("invalid header name".into());
        }
        let trimmed = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || content_length.is_some() || !trimmed.eq_ignore_ascii_case("chunked") {
                return Err("ambiguous or unsupported Transfer-Encoding".into());
            }
            chunked = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            if chunked || content_length.is_some() || trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err("ambiguous or invalid Content-Length".into());
            }
            content_length = Some(trimmed.parse::<usize>().map_err(|_| "invalid Content-Length")?);
        } else if name.eq_ignore_ascii_case(NODE_ID_HEADER) {
            if trimmed.is_empty() || node_id.is_some() {
                node_id_conflict = true;
            } else {
                node_id = Some(trimmed.to_string());
            }
        }
    }

    let body_raw = &raw[header_end + 4..];
    let body = if chunked {
        decode_chunked_strict(body_raw)?
    } else if let Some(expected_len) = content_length {
        if body_raw.len() != expected_len {
            return Err("Content-Length mismatch or truncated response".into());
        }
        body_raw.to_vec()
    } else {
        return Err("missing explicit response framing".into());
    };

    Ok(RawOwnerReply {
        status,
        node_id,
        node_id_conflict,
        body,
    })
}

fn decode_chunked_strict(mut input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = input.windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated chunk size line".into());
        };
        let size_line =
            std::str::from_utf8(&input[..line_end]).map_err(|_| "invalid chunk size")?;
        let hex = size_line.split(';').next().unwrap_or("").trim();
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid chunk size".into());
        }
        let size = crate::ascii_hex_u64(hex).and_then(|size| usize::try_from(size).ok()).ok_or(()).map_err(|_| "invalid chunk size")?;
        input = &input[line_end + 2..];
        if size == 0 {
            loop {
                let Some(trailer_end) = input.windows(2).position(|w| w == b"\r\n") else {
                    return Err("truncated chunked trailer".into());
                };
                if trailer_end == 0 {
                    if input.len() != 2 {
                        return Err("unexpected bytes after chunked response".into());
                    }
                    return Ok(out);
                }
                validate_trailer_line(&input[..trailer_end])?;
                input = &input[trailer_end + 2..];
            }
        }
        if input.len() < size + 2 {
            return Err("truncated chunk payload".into());
        }
        if out.len().saturating_add(size) > MAX_HTTP_RESPONSE_BYTES {
            return Err("chunked body exceeded size limit".into());
        }
        out.extend_from_slice(&input[..size]);
        if &input[size..size + 2] != b"\r\n" {
            return Err("missing chunk CRLF".into());
        }
        input = &input[size + 2..];
    }
}

fn validate_trailer_line(line: &[u8]) -> Result<(), String> {
    let Some(colon) = line.iter().position(|&b| b == b':') else {
        return Err("malformed chunked trailer".into());
    };
    let (name, value) = (&line[..colon], &line[colon + 1..]);
    if !is_http_token(name) || !value.iter().all(|&b| matches!(b, b'\t' | b' '..=b'~' | 0x80..=0xff)) {
        return Err("invalid chunked trailer".into());
    }
    Ok(())
}

fn is_http_token(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn pairing_file_name(owner: &str) -> Result<String, String> {
    let collection = owner_collection(owner)?;
    let segment = collection
        .strip_prefix("/api/automations/owners/")
        .and_then(|rest| rest.strip_suffix("/entries"))
        .filter(|seg| !seg.is_empty())
        .ok_or_else(|| "invalid owner name".to_string())?;
    Ok(format!("{segment}.json"))
}

fn parse_device_cookie(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains([';', ',', ' ', '\t', '\r', '\n', '\0'])
        || trimmed.starts_with("ragon_session=")
    {
        return Err("owner pairing requires a single ragon_device credential".into());
    }
    let token = if let Some((name, val)) = trimmed.split_once('=') {
        if name != auth::DEVICE_COOKIE {
            return Err("owner pairing cookie must be ragon_device".into());
        }
        val
    } else {
        trimmed
    };
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic() && b != b';') {
        return Err("owner pairing token is invalid".into());
    }
    Ok(token.to_string())
}

fn parse_owner_url(raw: &str) -> Result<OwnerEndpoint, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let (https, rest) = if let Some(rest) = trimmed.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err("owner URL must start with https:// or http://".into());
    };
    if rest.is_empty()
        || rest.contains(['@', '/', '?', '#'])
        || rest.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("owner URL authority is invalid".into());
    }
    let default_port = 3100u16;
    let (host, port, authority) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let Some((v6, suffix)) = after_bracket.split_once(']') else {
            return Err("invalid IPv6 literal in owner URL".into());
        };
        if v6.is_empty() || v6.parse::< std::net::Ipv6Addr >().is_err() {
            return Err("invalid IPv6 literal in owner URL".into());
        }
        let port = if suffix.is_empty() {
            default_port
        } else if let Some(p) = suffix.strip_prefix(':') {
            crate::ascii_uint::<u16>(p)
                .filter(|&p| p > 0)
                .ok_or("invalid port in owner URL")?
        } else {
            return Err("invalid authority in owner URL".into());
        };
        (format!("[{v6}]"), port, format!("[{v6}]:{port}"))
    } else if let Some((h, p)) = rest.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return Err("invalid host in owner URL".into());
        }
        let port = crate::ascii_uint::<u16>(p)
            .filter(|&p| p > 0)
            .ok_or("invalid port in owner URL")?;
        (h.to_string(), port, format!("{h}:{port}"))
    } else {
        (rest.to_string(), default_port, format!("{rest}:{default_port}"))
    };
    Ok(OwnerEndpoint {
        https,
        host,
        port,
        authority,
    })
}

fn parse_pinned_roots(pem: &[u8]) -> Result<rustls::RootCertStore, String> {
    let mut roots = rustls::RootCertStore::empty();
    let mut count = 0usize;
    for cert in rustls::pki_types::pem::PemObject::pem_slice_iter(pem) {
        let cert: CertificateDer<'static> = cert.map_err(|_| "invalid PEM certificate")?;
        roots.add(cert).map_err(|_| "rejected CA certificate")?;
        count += 1;
    }
    if count == 0 {
        return Err("no CA certificate found in PEM".into());
    }
    Ok(roots)
}

fn resolve_allowed_endpoint_addrs(endpoint: &OwnerEndpoint) -> Result<Vec<SocketAddr>, OwnerSendError> {
    let clean_host = endpoint
        .host
        .trim_start_matches('[')
        .trim_end_matches(']');
    let addrs: Vec<SocketAddr> = (clean_host, endpoint.port)
        .to_socket_addrs()
        .map_err(|_| OwnerSendError::Offline)?
        .collect();
    if addrs.is_empty() {
        return Err(OwnerSendError::Offline);
    }
    if !addrs.iter().all(|a| is_allowed_node_ip(a.ip())) {
        return Err(OwnerSendError::DestinationAuth);
    }
    if !endpoint.https && !addrs.iter().all(|a| is_loopback_ip(a.ip())) {
        return Err(OwnerSendError::DestinationAuth);
    }
    Ok(addrs)
}

pub(crate) fn is_allowed_node_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || is_cgnat
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_allowed_node_ip(IpAddr::V4(v4)),
            None => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
        },
    }
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or_else(|| v6.is_loopback(), |v4| v4.is_loopback()),
    }
}

fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare.parse::<IpAddr>().is_ok_and(is_loopback_ip)
}

fn check_private_directory(path: &Path) -> io::Result<bool> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a real directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o077) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "directory must be private (0700)",
            ));
        }
    }
    Ok(true)
}

fn read_regular_file(
    path: &Path,
    limit: usize,
    require_private_mode: bool,
) -> io::Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        }
    };
    #[cfg(not(unix))]
    let file = {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "symlink refused"));
        }
        std::fs::File::open(path)?
    };

    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a regular file"));
    }
    #[cfg(unix)]
    if require_private_mode {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o077) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "secret file must not be group/world accessible",
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = require_private_mode;

    let mut raw = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut raw)?;
    if raw.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file exceeds size limit"));
    }
    Ok(Some(raw))
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn api_error(status: u16, message: impl Into<String>) -> ApiResponse {
    ApiResponse {
        status,
        body: json!({ "error": message.into() }),
    }
}

#[cfg(test)]
mod radix_plus_tests {
    use super::*;

    #[test]
    fn owner_text_refuses_a_sign_and_a_non_ascii_digit() {
        assert!(valid_owner_segment("a%41"));
        assert!(!valid_owner_segment("a%+1"));
        assert!(!valid_owner_segment("a%\u{661}1"));
        assert_eq!(decode_chunked_strict(b"1\r\nx\r\n0\r\n\r\n").unwrap(), b"x");
        assert!(decode_chunked_strict(b"+1\r\nx\r\n0\r\n\r\n").is_err());
        assert!(decode_chunked_strict("\u{661}\r\nx\r\n0\r\n\r\n".as_bytes()).is_err());
        assert!(parse_owner_url("https://example.org:443").is_ok());
        assert!(parse_owner_url("https://example.org:+443").is_err());
        assert!(parse_owner_url("https://example.org:\u{664}43").is_err());
        assert!(parse_owner_url("https://[::1]:+443").is_err());
    }
}

#[cfg(test)]
mod owner_wire_tests {
    use super::*;

    fn reply(head: &str, body: &[u8]) -> Vec<u8> {
        let mut raw = format!("HTTP/1.1 200 OK\r\n{head}\r\n\r\n").into_bytes();
        raw.extend_from_slice(body);
        raw
    }

    #[test]
    fn a_reply_is_read_only_with_one_explicit_framing() {
        let ok = parse_strict_http_response(&reply("Content-Length: 2", b"hi")).unwrap();
        assert_eq!((ok.status, ok.body.as_slice(), ok.node_id.is_none()), (200, &b"hi"[..], true));
        let chunked = parse_strict_http_response(&reply("Transfer-Encoding: chunked", b"2\r\nhi\r\n0\r\n\r\n")).unwrap();
        assert_eq!(chunked.body, b"hi");
        for (head, body) in [
            ("Content-Length: 3", &b"hi"[..]),
            ("Content-Length: 2\r\nContent-Length: 2", b"hi"),
            ("Content-Length: +2", b"hi"),
            ("Content-Length: 2\r\nTransfer-Encoding: chunked", b"hi"),
            ("Transfer-Encoding: chunked\r\nContent-Length: 2", b"hi"),
            ("Transfer-Encoding: gzip", b"hi"),
            ("X-Other: 1", b"hi"),
            ("Content-Length: 2\r\n folded", b"hi"),
            ("Content-Length: 2\r\nno colon", b"hi"),
            ("Bad Name: 1\r\nContent-Length: 2", b"hi"),
        ] {
            assert!(parse_strict_http_response(&reply(head, body)).is_err(), "{head}");
        }
        assert!(parse_strict_http_response(b"HTTP/2 200 OK\r\nContent-Length: 0\r\n\r\n").is_err());
        assert!(parse_strict_http_response(b"HTTP/1.1 20 OK\r\nContent-Length: 0\r\n\r\n").is_err());
        assert!(parse_strict_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n").is_err());
        assert_eq!(parse_strict_http_response(b"HTTP/1.0 404 Nope\r\nContent-Length: 0\r\n\r\n").unwrap().status, 404);
    }

    #[test]
    fn the_node_id_header_is_flagged_when_empty_or_repeated() {
        let one = parse_strict_http_response(&reply(&format!("{NODE_ID_HEADER}: n1\r\nContent-Length: 0"), b"")).unwrap();
        assert_eq!((one.node_id.as_deref(), one.node_id_conflict), (Some("n1"), false));
        let twice = parse_strict_http_response(&reply(&format!("{NODE_ID_HEADER}: n1\r\n{NODE_ID_HEADER}: n1\r\nContent-Length: 0"), b"")).unwrap();
        assert!(twice.node_id_conflict);
        let empty = parse_strict_http_response(&reply(&format!("{NODE_ID_HEADER}:  \r\nContent-Length: 0"), b"")).unwrap();
        assert!(empty.node_id_conflict && empty.node_id.is_none());
    }

    #[test]
    fn a_chunked_body_keeps_extensions_and_trailers_but_refuses_damage() {
        assert_eq!(decode_chunked_strict(b"3;ext=1\r\nabc\r\n2\r\nde\r\n0\r\nX-T: v\r\n\r\n").unwrap(), b"abcde");
        for bad in [
            &b"3\r\nabc\r\n"[..],
            b"3\r\nab",
            b"3\r\nabcXX0\r\n\r\n",
            b"zz\r\n",
            b"\r\n0\r\n\r\n",
            b"0\r\n\r\nextra",
            b"0\r\nno colon\r\n\r\n",
            b"0\r\nBad Name: v\r\n\r\n",
            b"0\r\nX-T: v\x01\r\n\r\n",
            b"0\r\nX-T: v",
        ] {
            assert!(decode_chunked_strict(bad).is_err(), "{:?}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn an_owner_url_names_one_host_and_a_port() {
        let d = parse_owner_url(" https://node.example/ ").unwrap();
        assert_eq!((d.https, d.host.as_str(), d.port, d.authority.as_str()), (true, "node.example", 3100, "node.example:3100"));
        let h = parse_owner_url("http://10.0.0.5:8080").unwrap();
        assert_eq!((h.https, h.port, h.authority.as_str()), (false, 8080, "10.0.0.5:8080"));
        let v6 = parse_owner_url("http://[fd00::1]").unwrap();
        assert_eq!((v6.host.as_str(), v6.port, v6.authority.as_str()), ("[fd00::1]", 3100, "[fd00::1]:3100"));
        assert_eq!(parse_owner_url("https://[fd00::1]:9").unwrap().authority, "[fd00::1]:9");
        for bad in [
            "ftp://h", "h:80", "https://", "https://u@h", "https://h/path", "https://h?q", "https://h#f", "https://h :80",
            "https://h:0", "https://h:65536", "https://h:x", "https://:80", "https://a:b:c", "https://[::1", "https://[]:80",
            "https://[nope]", "https://[::1]x", "https://[::1]:0",
        ] {
            assert!(parse_owner_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_pairing_cookie_is_one_device_token() {
        assert_eq!(parse_device_cookie(" tok123 ").unwrap(), "tok123");
        assert_eq!(parse_device_cookie(&format!("{}=tok", auth::DEVICE_COOKIE)).unwrap(), "tok");
        for bad in ["", "  ", "a b", "a;b", "a,b", "ragon_session=x", "other=tok", &format!("{}=", auth::DEVICE_COOKIE), "t\u{0}k", "a\nb"] {
            assert!(parse_device_cookie(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_private_and_loopback_addresses_are_allowed_nodes() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for ok in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.1.1", "100.64.0.1", "::1", "fd00::1", "fe80::1", "::ffff:10.0.0.1"] {
            assert!(is_allowed_node_ip(ip(ok)), "{ok}");
        }
        assert!(is_allowed_node_ip(std::net::Ipv4Addr::new(100, 127, 255, 255).into()), "top of the overlay range");
        for no in ["8.8.8.8", "100.63.255.255", "100.128.0.1", "172.32.0.1", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!is_allowed_node_ip(ip(no)), "{no}");
        }
        assert!(is_loopback_host("LocalHost") && is_loopback_host("[::1]") && is_loopback_host("127.0.0.2") && is_loopback_host("::ffff:127.0.0.1"));
        assert!(!is_loopback_host("10.0.0.1") && !is_loopback_host("localhost.example") && !is_loopback_host(""));
    }

    #[test]
    fn a_dispatched_view_is_bound_to_its_owner_or_refused() {
        let view = |auto: Value| json!({ "automation": auto });
        let mut good = view(json!({ "id": "a-1", "owner": "n1", "sidecar": { "node": "n1" } }));
        assert!(bind_dispatched_automation_view(&mut good, "n1"));
        assert_eq!(good["automation"]["foreign"], json!(true));
        let mut null_node = view(json!({ "id": "a1", "owner": "n1", "sidecar": { "node": null } }));
        assert!(bind_dispatched_automation_view(&mut null_node, "n1"));
        for bad in [
            json!({ "id": "runs", "owner": "n1" }),
            json!({ "id": "a/b", "owner": "n1" }),
            json!({ "owner": "n1" }),
            json!({ "id": "a1", "owner": "n2" }),
            json!({ "id": "a1" }),
            json!({ "id": "a1", "owner": "n1", "foreign": true }),
            json!({ "id": "a1", "owner": "n1", "sidecar": { "node": "n2" } }),
        ] {
            let mut v = view(bad.clone());
            assert!(!bind_dispatched_automation_view(&mut v, "n1"), "{bad}");
        }
        assert!(!bind_dispatched_automation_view(&mut json!({ "other": 1 }), "n1"));
        assert!(!bind_dispatched_automation_view(&mut json!({ "automation": [] }), "n1"));
    }

    #[test]
    fn a_phone_bridge_may_only_pause_or_resume() {
        for ok in [r#"{"status":"PAUSED"}"#, r#"{"status":"ACTIVE"}"#] {
            assert!(validate_bridge_patch_body(ok.as_bytes()).is_ok(), "{ok}");
        }
        for (bad, status) in [
            (r#"{"status":"DELETED"}"#, 403),
            (r#"{"status":"PAUSED","name":"x"}"#, 403),
            (r#"{"status":"paused"}"#, 403),
            (r#"{}"#, 403),
            (r#"{"status":1}"#, 403),
            (r#"[]"#, 400),
            (r#"nope"#, 400),
        ] {
            let err = validate_bridge_patch_body(bad.as_bytes()).unwrap_err();
            assert_eq!(err.status, status, "{bad}");
        }
    }

    #[test]
    fn automation_ids_and_pairing_files_refuse_path_tricks() {
        assert!(valid_automation_id("a_B-9") && valid_automation_id(&"x".repeat(128)));
        for bad in ["", "runs", "reports", "a.b", "a/b", "a b", "é"] {
            assert!(!valid_automation_id(bad), "{bad}");
        }
        assert!(!valid_automation_id(&"x".repeat(129)));
        assert!(valid_owner_segment("node-1.x_y~z") && valid_owner_segment("a%20b"));
        for bad in ["", ".", "..", "a/b", "a%2Fb", "a%5Cb", "a%25b", "a%00b", "a%7f", "a%2", "a%zz", "a b"] {
            assert!(!valid_owner_segment(bad), "{bad}");
        }
        assert!(!valid_owner_segment(&"a".repeat(257)));
        assert_eq!(pairing_file_name("node1").unwrap(), "node1.json");
        assert!(pairing_file_name("a/b").is_err());
    }
}

#[cfg(test)]
mod node_record_tests {
    use super::*;

    /// Trackers #1813, #1950: a machine that only may have the key, or whose account gave it back, stands
    /// for no paired owner.
    #[test]
    fn a_pairing_that_is_not_confirmed_authorizes_no_owner() {
        let dir = tempfile::tempdir().unwrap();
        let id = "22222222-2222-4222-8222-222222222222";
        for file in [format!("{id}.json"), "attic.json".into()] {
            let path = dir.path().join(file);
            // Paired by an older release and not checked since (tracker #1871), then checked.
            let mut older = serde_json::json!({ "node": id, "user": "sample" });
            std::fs::write(&path, older.to_string()).unwrap();
            assert!(verify_node_record(dir.path(), id).unwrap().is_none());
            older["checked_after_upgrade"] = true.into();
            std::fs::write(&path, older.to_string()).unwrap();
            assert!(verify_node_record(dir.path(), id).unwrap().is_some());
            let record = serde_json::json!({ "node": id, "user": "sample", "membership": "m" });
            std::fs::write(&path, record.to_string()).unwrap();
            assert!(verify_node_record(dir.path(), id).unwrap().is_some());
            for mark in ["unconfirmed", "unpair_confirmed", "wipe_confirmed"] {
                let mut record = record.clone();
                record[mark] = true.into();
                std::fs::write(&path, record.to_string()).unwrap();
                assert!(verify_node_record(dir.path(), id).unwrap().is_none(), "{mark}");
            }
            std::fs::remove_file(path).unwrap();
        }
    }
}
