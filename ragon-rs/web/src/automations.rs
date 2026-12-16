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
    BridgeBinding { user_id: String, confirmed: bool },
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
            kind: CallerKind::BridgeBinding { user_id, confirmed: false },
        }
    }

    /// A phone bridge's binding key on a call that carries the owner's YES (AUTOMATIONS §3.3, §5):
    /// the only caller of a phone that may create, edit or delete. `served_account` is the account
    /// this server serves; a binding of any other account never writes.
    pub fn bridge_binding_confirmed(user_id: String, served_account: Option<String>, confirmed: bool) -> Self {
        Self {
            served_account: Some(user_id.clone()),
            kind: CallerKind::BridgeBinding {
                confirmed: confirmed && served_account.as_deref() == Some(user_id.as_str()),
                user_id,
            },
        }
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
            CallerKind::BridgeBinding { confirmed, .. } => {
                check_bridge_binding_operation(method, path, body, *confirmed)
            }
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
            // Another machine's automations stay pause, resume and run from a phone; the one write it
            // may forward is its own confirmed `computer` create (routed by `route_phone_computer_create`).
            CallerKind::BridgeBinding { confirmed: true, .. } if method == "POST" && path == "/api/automations" => {
                validate_bridge_forwarded_create_body(body)
            }
            CallerKind::BridgeBinding { .. } => check_bridge_binding_operation(method, path, body, false),
        }
    }

    fn authorized_for_account(&self, pairing_account: Option<&str>) -> bool {
        let Some(expected) = pairing_account else {
            return true;
        };
        match &self.kind {
            CallerKind::BridgeBinding { user_id, .. } => {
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
                let routed = match peers.route_phone_computer_create(method, clean_path, body) {
                    Ok(routed) => routed,
                    Err(refused) => return Some((refused.status, refused.body)),
                };
                let (path, body) = match &routed {
                    Some((path, body)) => (path.as_str(), body.as_slice()),
                    None => (path, body),
                };
                self.api
                    .handle_primary(&peers, method, path, query, body, now)?
            }
            NodeMode::Local | NodeMode::Member => {
                if method == "POST"
                    && rest.is_empty()
                    && let Some(refused) =
                        check_local_create_owner(self.api.machine(), body, mode == NodeMode::Member)
                {
                    return Some((refused.status, refused.body));
                }
                self.api.handle(method, path, query, body, now)?
            }
        };
        Some((response.status, response.body))
    }
}

fn check_local_create_owner(machine: &str, body: &[u8], is_member: bool) -> Option<ApiResponse> {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return None;
    };
    let node = value.get("sidecar")?.get("node")?;
    match node.as_str() {
        Some(owner) if owner == machine => None,
        Some(owner) if !owner.is_empty() => Some(api_error(
            409,
            if is_member {
                "foreign create requires the primary"
            } else {
                "foreign create requires an owner-scoped route"
            },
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
    /// AU-1: a phone create answered `computer` is the owner's own computer's, never the primary's.
    /// It is forwarded to the one computer paired to the phone's account, by the owner-scoped create
    /// route, with that computer as `sidecar.node`; when none is paired, or several are, it is refused
    /// with the reason and nothing is stored. Any other request passes through (`Ok(None)`).
    fn route_phone_computer_create(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<Option<(String, Vec<u8>)>, ApiResponse> {
        let confirmed_phone = matches!(self.caller.kind, CallerKind::BridgeBinding { confirmed: true, .. });
        if !(confirmed_phone && method == "POST" && path == "/api/automations") {
            return Ok(None);
        }
        let Ok(Value::Object(mut map)) = serde_json::from_slice::<Value>(body) else {
            return Ok(None);
        };
        if map.get("sidecar") != Some(&json!({ "placement": "computer" })) {
            return Ok(None);
        }
        let owners: Vec<String> = self.load_authorized_pairings()?.into_iter().map(|pairing| pairing.owner).collect();
        let owner = choose_paired_computer(&owners)?;
        map.insert("sidecar".into(), json!({ "placement": "computer", "node": owner }));
        let collection = owner_collection(&owner).map_err(|err| api_error(500, err))?;
        let body = serde_json::to_vec(&Value::Object(map)).map_err(|err| api_error(500, err.to_string()))?;
        Ok(Some((collection, body)))
    }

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

/// The one computer paired to the phone's account, or the refusal that says why there is none.
fn choose_paired_computer(owners: &[String]) -> Result<String, ApiResponse> {
    match owners {
        [one] => Ok(one.clone()),
        [] => Err(api_error(
            409,
            "no computer of yours is paired with this node, so a computer run cannot be placed; pair it, or choose node",
        )),
        _ => Err(api_error(
            409,
            "more than one of your computers is paired; create a computer run in Work, or choose node",
        )),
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
        if has_node_id(&record) {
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

fn check_bridge_binding_operation(
    method: &str,
    path: &str,
    body: &[u8],
    confirmed: bool,
) -> Result<(), ApiResponse> {
    if path == "/api/automations" {
        return if method == "GET" {
            Ok(())
        } else if method == "POST" && confirmed {
            validate_bridge_create_body(body)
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
        ("POST", [id, "run"]) if valid_automation_id(id) => Ok(()),
        ("POST", ["owners", seg, "entries", id, "run"])
            if valid_owner_segment(seg) && valid_automation_id(id) =>
        {
            Ok(())
        }
        ("PATCH", [id]) if valid_automation_id(id) => validate_bridge_patch_body(body, confirmed),
        ("DELETE", [id]) if confirmed && valid_automation_id(id) => Ok(()),
        ("PATCH", ["owners", seg, "entries", id])
            if valid_owner_segment(seg) && valid_automation_id(id) =>
        {
            validate_bridge_patch_body(body, false)
        }
        _ => Err(api_error(403, "operation not permitted for phone bridge binding")),
    }
}

/// The keys a phone may send. Never the model, effort, destination, target thread or `extra`, and a
/// sidecar only as the node placement answer: a phone cannot change what an unattended run may reach (§5).
const BRIDGE_CREATE_KEYS: &[&str] = &["id", "kind", "name", "prompt", "status", "rrule", "cwds", "sidecar"];
const BRIDGE_PATCH_KEYS: &[&str] = &["name", "prompt", "status", "rrule", "cwds"];

fn bridge_object(body: &[u8]) -> Result<serde_json::Map<String, Value>, ApiResponse> {
    let parsed: Value = serde_json::from_slice(body)
        .map_err(|err| api_error(400, format!("send the automation as JSON: {err}")))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(api_error(400, "the body must be a JSON object")),
    }
}

fn validate_bridge_create_body(body: &[u8]) -> Result<(), ApiResponse> {
    let map = bridge_object(body)?;
    if let Some(key) = map.keys().find(|k| !BRIDGE_CREATE_KEYS.contains(&k.as_str())) {
        return Err(api_error(403, format!("a phone may not set {key}")));
    }
    if map.get("kind").is_some_and(|k| k.as_str() != Some("cron")) {
        return Err(api_error(403, "a phone creates scheduled (cron) automations only"));
    }
    // AU-1: the placement is asked, never defaulted. The phone sends the owner's answer, `node` or
    // `computer`, and nothing else in the sidecar (it cannot name a machine or any other setting).
    match map.get("sidecar") {
        None => Err(api_error(400, "say where the automation runs: sidecar {\"placement\":\"node\"} or {\"placement\":\"computer\"}")),
        Some(sidecar) if *sidecar == json!({ "placement": "node" }) || *sidecar == json!({ "placement": "computer" }) => Ok(()),
        Some(_) => Err(api_error(403, "a phone may only answer the placement: node or computer")),
    }
}

/// A phone's `computer` create as the primary forwards it: the create keys, and a sidecar naming
/// the computer the primary chose and nothing else.
fn validate_bridge_forwarded_create_body(body: &[u8]) -> Result<(), ApiResponse> {
    let mut map = bridge_object(body)?;
    match map.remove("sidecar") {
        Some(Value::Object(sidecar))
            if sidecar.len() == 2
                && sidecar.get("placement") == Some(&json!("computer"))
                && sidecar.get("node").and_then(Value::as_str).is_some_and(|node| !node.is_empty()) => {}
        _ => return Err(api_error(403, "a phone may only forward its computer create")),
    }
    map.insert("sidecar".into(), json!({ "placement": "computer" }));
    validate_bridge_create_body(&Value::Object(map).to_string().into_bytes())
}

fn validate_bridge_patch_body(body: &[u8], confirmed: bool) -> Result<(), ApiResponse> {
    let map = bridge_object(body)?;
    let status_only = map.len() == 1
        && matches!(map.get("status").and_then(Value::as_str), Some("PAUSED" | "ACTIVE"));
    if status_only {
        return Ok(());
    }
    if !confirmed {
        return Err(api_error(
            403,
            "phone bridge bindings may only pause or resume automations",
        ));
    }
    match map.keys().find(|k| !BRIDGE_PATCH_KEYS.contains(&k.as_str())) {
        Some(key) => Err(api_error(403, format!("a phone may not set {key}"))),
        None if map.is_empty() => Err(api_error(400, "nothing to change")),
        None => Ok(()),
    }
}

pub(crate) fn valid_automation_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && !matches!(id, "runs" | "reports" | "placed")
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
            let Ok(decoded) = u8::from_str_radix(hex_str, 16) else {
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

fn send_owner_once(
    pairing: &VerifiedPairing,
    method: &str,
    path: &str,
    payload: &[u8],
) -> Result<RawOwnerReply, OwnerSendError> {
    let addr = resolve_allowed_endpoint_addr(&pairing.endpoint)?;
    if !pairing.endpoint.https && !is_loopback_ip(addr.ip()) {
        return Err(OwnerSendError::DestinationAuth);
    }

    let mut tcp = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .map_err(|_| OwnerSendError::Offline)?;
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
        let size = usize::from_str_radix(hex, 16).map_err(|_| "invalid chunk size")?;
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
            p.parse::<u16>()
                .ok()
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
        let port = p
            .parse::<u16>()
            .ok()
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

fn resolve_allowed_endpoint_addr(endpoint: &OwnerEndpoint) -> Result<SocketAddr, OwnerSendError> {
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
    Ok(addrs[0])
}

fn is_allowed_node_ip(ip: IpAddr) -> bool {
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
mod phone_write_tests {
    use super::*;

    fn allowed(caller: &Caller, method: &str, path: &str, body: Value) -> Result<(), u16> {
        caller.check_route_permission(method, path, body.to_string().as_bytes()).map_err(|r| r.status)
    }

    fn yes(user: &str, served: &str) -> Caller {
        Caller::bridge_binding_confirmed(user.into(), Some(served.into()), true)
    }

    #[test]
    fn a_phone_writes_only_with_the_owners_yes() {
        let create = json!({ "kind": "cron", "name": "n", "prompt": "p", "status": "ACTIVE", "rrule": "FREQ=DAILY", "cwds": [], "sidecar": { "placement": "node" } });
        let no = Caller::bridge_binding("7".into());
        assert_eq!(allowed(&no, "POST", "/api/automations", create.clone()), Err(403));
        assert_eq!(allowed(&no, "DELETE", "/api/automations/a", json!({})), Err(403));
        assert_eq!(allowed(&no, "PATCH", "/api/automations/a", json!({ "prompt": "x" })), Err(403));
        assert_eq!(allowed(&no, "PATCH", "/api/automations/a", json!({ "status": "PAUSED" })), Ok(()));
        let owner = yes("7", "7");
        assert_eq!(allowed(&owner, "POST", "/api/automations", create), Ok(()));
        assert_eq!(allowed(&owner, "DELETE", "/api/automations/a", json!({})), Ok(()));
        assert_eq!(allowed(&owner, "PATCH", "/api/automations/a", json!({ "prompt": "x", "name": "y" })), Ok(()));
    }

    #[test]
    fn a_phone_create_must_carry_the_owners_node_or_computer_answer_and_nothing_else_in_the_sidecar() {
        let owner = yes("7", "7");
        let body = |sidecar: Option<Value>| {
            let mut body = json!({ "kind": "cron", "name": "n", "prompt": "p", "status": "ACTIVE", "rrule": "FREQ=DAILY", "cwds": [] });
            if let Some(sidecar) = sidecar {
                body["sidecar"] = sidecar;
            }
            body
        };
        // AU-1: no silent default: a create that does not answer the placement question is refused.
        assert_eq!(allowed(&owner, "POST", "/api/automations", body(None)), Err(400));
        assert_eq!(allowed(&owner, "POST", "/api/automations", body(Some(json!({ "placement": "node" })))), Ok(()));
        assert_eq!(allowed(&owner, "POST", "/api/automations", body(Some(json!({ "placement": "computer" })))), Ok(()));
        for sidecar in [json!({ "placement": "cloud" }), json!({ "placement": "node", "node": "m" }), json!({ "node": "m" }), json!("node")] {
            assert_eq!(allowed(&owner, "POST", "/api/automations", body(Some(sidecar.clone()))), Err(403), "{sidecar}");
        }
    }

    #[test]
    fn a_computer_run_goes_to_the_one_paired_computer_or_is_refused_with_the_reason() {
        let one = vec!["laptop".to_string()];
        assert_eq!(choose_paired_computer(&one).unwrap(), "laptop");
        assert_eq!(choose_paired_computer(&[]).unwrap_err().status, 409);
        assert_eq!(choose_paired_computer(&["a".to_string(), "b".to_string()]).unwrap_err().status, 409);
        // The forwarded create may carry only the chosen computer in its sidecar.
        let owner = yes("7", "7");
        let forward = |sidecar: Value| {
            let body = json!({ "kind": "cron", "name": "n", "prompt": "p", "status": "ACTIVE", "rrule": "FREQ=DAILY", "cwds": [], "sidecar": sidecar });
            owner.check_dispatch_permission("POST", "/api/automations", body.to_string().as_bytes()).map_err(|r| r.status)
        };
        assert_eq!(forward(json!({ "placement": "computer", "node": "laptop" })), Ok(()));
        assert_eq!(forward(json!({ "placement": "node", "node": "laptop" })), Err(403));
        assert_eq!(forward(json!({ "placement": "computer", "node": "laptop", "notify": "x" })), Err(403));
        assert_eq!(forward(json!({ "placement": "computer" })), Err(403));
        let unconfirmed = Caller::bridge_binding("7".into());
        assert!(unconfirmed.check_dispatch_permission("POST", "/api/automations", b"{}").is_err());
    }

    #[test]
    fn another_account_never_writes_even_with_the_header() {
        let other = yes("8", "7");
        assert_eq!(allowed(&other, "DELETE", "/api/automations/a", json!({})), Err(403));
        assert_eq!(allowed(&other, "PATCH", "/api/automations/a", json!({ "prompt": "x" })), Err(403));
        let unserved = Caller::bridge_binding_confirmed("7".into(), None, true);
        assert_eq!(allowed(&unserved, "DELETE", "/api/automations/a", json!({})), Err(403));
    }

    #[test]
    fn a_phone_cannot_set_permissions_models_or_heartbeats_or_touch_other_machines() {
        let owner = yes("7", "7");
        for key in ["model", "reasoning_effort", "destination", "target_thread_id", "extra", "sidecar"] {
            let mut body = json!({ "kind": "cron", "name": "n", "prompt": "p", "status": "ACTIVE", "rrule": "FREQ=DAILY", "cwds": [] });
            body[key] = json!("x");
            assert_eq!(allowed(&owner, "POST", "/api/automations", body), Err(403), "{key}");
            assert_eq!(allowed(&owner, "PATCH", "/api/automations/a", json!({ key: "x" })), Err(403), "{key}");
        }
        let heartbeat = json!({ "kind": "heartbeat", "name": "n", "prompt": "p", "status": "ACTIVE", "rrule": "FREQ=DAILY", "cwds": [] });
        assert_eq!(allowed(&owner, "POST", "/api/automations", heartbeat), Err(403));
        // Another machine's entries and owner routes stay pause, resume and run.
        assert_eq!(allowed(&owner, "DELETE", "/api/automations/owners/m/entries/a", json!({})), Err(403));
        assert_eq!(allowed(&owner, "PATCH", "/api/automations/owners/m/entries/a", json!({ "prompt": "x" })), Err(403));
        assert!(owner.check_dispatch_permission("PATCH", "/api/automations/a", br#"{"prompt":"x"}"#).is_err());
        assert_eq!(allowed(&owner, "POST", "/api/automations/runs/r/apply", json!({})), Err(403));
    }
}
