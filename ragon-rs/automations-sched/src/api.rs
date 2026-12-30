//! The `/api/automations/*` handlers (§4.1), independent of the web framework: `ragon web` calls
//! [`Api::handle`] from one axum route and the tests call it directly. Authentication is the
//! caller's (the same device credentials as `/api/night/*`).

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ragon_automations::{
    AutomationCreate, AutomationError, AutomationFile, AutomationKind, AutomationPatch, AutomationStatus, AutomationStore, LoadedAutomation, MAX_PROJECTS_PER_AUTOMATION,
    MAX_STANDALONE_PROMPT_CHARS, NO_FINDINGS_SENTINEL, NotifyPolicy, RunRecord, RunState, Sidecar, make_run_id, validate_automation_id, validate_heartbeat_prompt,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::engine::Control;

/// Active standalone automations per machine (§4.9, `[automations] max_active`).
pub const MAX_ACTIVE_STANDALONE: usize = 50;
/// Active heartbeats per machine (§4.9).
pub const MAX_ACTIVE_HEARTBEATS: usize = 20;
/// The character cap of a report text (§4.7, the same as the morning report).
pub const REPORT_CHARS: usize = 3_500;
/// Each free text of a report is cut at this many characters.
pub const REPORT_FIELD_CHARS: usize = 4_000;
/// The byte cap of one answer to a bridge; what does not fit comes with its next look.
const REPORT_PAGE_BYTES: usize = 1024 * 1024;
const ROUTE: &str = "/api/automations";
const SNAPSHOTS_REF_PREFIX: &str = "refs/ragon/snapshots";
const DIFF_LIMIT_BYTES: usize = 512 * 1024;
const GIT_LONG_TIMEOUT: Duration = Duration::from_secs(120);
static NEXT_GIT_INDEX: AtomicU64 = AtomicU64::new(1);

/// A status and a JSON body.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiResponse {
    pub status: u16,
    pub body: Value,
}

fn reply(status: u16, body: Value) -> ApiResponse {
    ApiResponse { status, body }
}

fn error(status: u16, message: impl Into<String>) -> ApiResponse {
    reply(status, json!({ "error": message.into() }))
}

fn from_store(err: &AutomationError) -> ApiResponse {
    let status = match err {
        AutomationError::NotFound(_) => 404,
        AutomationError::Conflict(_) => 409,
        AutomationError::InvalidId(_) | AutomationError::TomlParse(_) | AutomationError::Json(_) | AutomationError::Validation(_) | AutomationError::InvalidRrule(_) => 400,
        AutomationError::Io(_) => 500,
    };
    error(status, err.to_string())
}

#[derive(Deserialize)]
struct CreateBody {
    #[serde(flatten)]
    create: AutomationCreate,
    sidecar: Option<Value>,
}

#[derive(Deserialize)]
struct PatchBody {
    #[serde(flatten)]
    patch: AutomationPatch,
    sidecar: Option<Value>,
}

/// Overlays the keys of `edit` on `current`: only the keys sent change.
fn merged_sidecar(current: &Sidecar, edit: &Value) -> Result<Sidecar, ApiResponse> {
    let mut value = serde_json::to_value(current).map_err(|err| error(500, err.to_string()))?;
    let (Some(target), Some(edit)) = (value.as_object_mut(), edit.as_object()) else { return Err(error(400, "sidecar must be an object")) };
    for (key, item) in edit {
        target.insert(key.clone(), item.clone());
    }
    serde_json::from_value(value).map_err(|err| error(400, format!("sidecar: {err}")))
}

/// The primary's index and transport for the peers this authenticated caller may manage.
/// Index views must be attributed to their paired source. Dispatch must authenticate to
/// that owner, carry the caller's authority, and return its reply without retry or failover.
pub trait PairedOwners {
    /// Listing requests can collect the owners whose views are unavailable. A caller
    /// that requires a complete index passes `None` and receives the original error.
    fn views(&self, unavailable: Option<&mut Vec<String>>) -> Result<Vec<Value>, ApiResponse>;
    fn dispatch(&self, owner: &str, method: &str, path: &str, body: &[u8]) -> ApiResponse;
}

/// Resolve one id in an index built from the primary and its paired owners.
pub fn indexed_automation<'a>(index: &'a Value, id: &str) -> Result<(&'a str, &'a Value), ApiResponse> {
    if index.get("unavailable_owners").is_some_and(|owners| owners.as_array().is_none_or(|owners| !owners.is_empty())) {
        return Err(error(503, "primary ownership index is incomplete"));
    }
    let items = index["automations"].as_array().ok_or_else(|| error(503, "primary index unavailable"))?;
    let mut views = items.iter().filter(|view| view["id"].as_str() == Some(id));
    let view = views.next().ok_or_else(|| error(404, "automation has no indexed owner"))?;
    let owner = view["owner"].as_str().filter(|owner| !owner.is_empty())
        .ok_or_else(|| error(404, "automation has no indexed owner"))?;
    if views.next().is_some()
        || view
            .get("sidecar")
            .and_then(|sidecar| sidecar.get("node"))
            .is_some_and(|node| !node.is_null() && node.as_str() != Some(owner))
    {
        return Err(error(409, "automation ownership is ambiguous"));
    }
    Ok((owner, view))
}

/// An owner-scoped collection cannot match a legacy scheduler's mutating routes.
pub fn owner_collection(owner: &str) -> Result<String, String> {
    if owner.is_empty() || matches!(owner, "." | "..")
        || owner.contains(['/', '\\', '%']) || owner.chars().any(char::is_control)
    {
        return Err("invalid owner in primary route".into());
    }
    let mut segment = String::new();
    for byte in owner.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            segment.push(char::from(byte));
        } else {
            write!(&mut segment, "%{byte:02X}").expect("writing to a string");
        }
    }
    Ok(format!("{ROUTE}/owners/{segment}/entries"))
}

/// What a scheduler that was never admitted means for the reader (docs/night-shift/scheduled-tasks.md).
pub const NOT_RUN_HERE: &str = "Nothing on this PC runs scheduled automations now. They run only in the elevated Windows sandbox, which install.ps1 sets up.";

#[derive(Clone, Copy)]
pub(crate) enum DispatchAvailability {
    Stopped,
    Local,
    Standby,
}

pub struct Api {
    store: AutomationStore,
    machine: String,
    control: Arc<Control>,
    dispatch: Mutex<DispatchAvailability>,
    /// Whether this system may never admit a scheduler (Windows without the elevated sandbox).
    needs_sandbox: bool,
    wake: Arc<dyn Fn() + Send + Sync>,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Api {
    /// `wake` wakes the scheduler's loop after an edit or a run now; `airgapped` says whether
    /// `/airgapped` is `on` (no notifications then, §4.10).
    pub fn new(
        store: AutomationStore,
        machine: impl Into<String>,
        control: Arc<Control>,
        wake: Arc<dyn Fn() + Send + Sync>,
        airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self {
            store,
            machine: machine.into(),
            control,
            dispatch: Mutex::new(DispatchAvailability::Local),
            needs_sandbox: false,
            wake,
            airgapped,
        }
    }

    pub fn open(
        codex_home: impl Into<std::path::PathBuf>,
        machine: impl Into<String>,
        control: Arc<Control>,
        wake: Arc<dyn Fn() + Send + Sync>,
        airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self::new(
            AutomationStore::new(codex_home),
            machine,
            control,
            wake,
            airgapped,
        )
    }

    /// The system the scheduler is for, as [`std::env::consts::OS`] spells it.
    pub(crate) fn on_system(mut self, system: &str) -> Self {
        self.needs_sandbox = system == "windows";
        self
    }

    pub(crate) fn set_dispatch(&self, availability: DispatchAvailability) {
        *self.dispatch.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = availability;
    }

    fn dispatch_available(&self) -> bool {
        let availability = *self.dispatch.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match availability {
            DispatchAvailability::Stopped => false,
            DispatchAvailability::Local => true,
            DispatchAvailability::Standby => crate::host::loop_runs(&self.store),
        }
    }

    /// Why nothing on this machine runs automations now, or `None` once a scheduler was admitted.
    /// Linux and macOS admit theirs a moment after the start; Windows only with its sandbox.
    fn not_run_here(&self) -> Option<&'static str> {
        (self.needs_sandbox && !self.dispatch_available()).then_some(NOT_RUN_HERE)
    }

    /// 200 with `body`, which also says so when nothing here runs automations. A reason already in
    /// `body` stays: the list names an unreadable requirements file first, as the desktop's own does.
    fn done(&self, mut body: Value) -> ApiResponse {
        if let Some(why) = self.not_run_here()
            && body.get("not_run_here").is_none()
        {
            body["not_run_here"] = json!(why);
        }
        reply(200, body)
    }

    /// Canonical machine identifier of this store's scheduler.
    pub fn machine(&self) -> &str {
        &self.machine
    }

    /// Answers one request, or `None` when `path` is not under `/api/automations`.
    pub fn handle(&self, method: &str, path: &str, query: &HashMap<String, String>, body: &[u8], now_ms: i64) -> Option<ApiResponse> {
        let rest = path.strip_prefix(ROUTE)?;
        if !rest.is_empty() && !rest.starts_with('/') {
            return None;
        }
        let segments: Vec<&str> = rest.split('/').filter(|segment| !segment.is_empty()).collect();
        Some(match (method, segments.as_slice()) {
            ("GET", []) => self.list(),
            ("POST", []) => self.create(body, now_ms),
            ("GET", ["runs"]) => self.runs(query),
            ("GET", ["runs", run, "diff"]) => self.run_diff(run),
            ("GET", ["reports"]) => self.reports(query),
            ("POST", ["runs", run, action]) => self.run_action(run, action, body),
            ("PATCH", [id]) => self.patch(id, body, now_ms),
            ("DELETE", [id]) => self.delete(id, now_ms),
            ("POST", [id, "run"]) => self.run_now(id, now_ms),
            _ => error(404, "no such automations route"),
        })
    }

    /// Primary-side extension of the scheduler API. The web adapter supplies a
    /// caller-authorized peer directory after checking device credentials and Origin.
    pub fn handle_primary(
        &self, peers: &dyn PairedOwners, method: &str, path: &str,
        query: &HashMap<String, String>, body: &[u8], now_ms: i64,
    ) -> Option<ApiResponse> {
        let trimmed = path.trim_end_matches('/');
        let path = if trimmed.is_empty() { path } else { trimmed };
        let rest = path.strip_prefix(ROUTE)?;
        if !rest.is_empty() && !rest.starts_with('/') {
            return None;
        }
        let parts: Vec<&str> = if rest.is_empty() {
            Vec::new()
        } else {
            let split: Vec<&str> = rest[1..].split('/').collect();
            if split.iter().any(|segment| segment.is_empty()) {
                return Some(error(404, "no such automations route"));
            }
            split
        };
        match (method, parts.as_slice()) {
            ("GET", [] | ["index"]) => Some(self.primary_index(peers, true)),
            ("POST", []) => {
                if let Ok(value) = serde_json::from_slice::<Value>(body)
                    && let Some(node) = value.get("sidecar").and_then(|sidecar| sidecar.get("node"))
                {
                    match node.as_str() {
                        Some(owner) if owner == self.machine => {}
                        Some(owner) if !owner.is_empty() => {
                            return Some(error(409, "foreign create requires an owner-scoped route"));
                        }
                        _ if node.is_null() => {}
                        _ => return Some(error(400, "sidecar: invalid node")),
                    }
                }
                Some(self.create(body, now_ms))
            }
            ("GET", ["runs"]) | ("GET", ["runs", _, "diff"]) | ("GET", ["reports"]) | ("POST", ["runs", _, _]) => {
                self.handle(method, path, query, body, now_ms)
            }
            ("PATCH" | "DELETE", [id]) | ("POST", [id, "run"]) if !matches!(*id, "runs" | "reports") => {
                if let Err(err) = ragon_automations::validate_automation_id(id) {
                    return Some(from_store(&err));
                }
                let patch_payload = if method == "PATCH" {
                    match serde_json::from_slice::<Value>(body) {
                        Ok(value) => Some(value),
                        Err(err) => return Some(error(400, format!("send a patch as JSON: {err}"))),
                    }
                } else {
                    None
                };
                let index = self.primary_index(peers, false);
                if index.status != 200 {
                    return Some(index);
                }
                let owner = match indexed_automation(&index.body, id) {
                    Ok((owner, _)) => owner,
                    Err(err) => {
                        if err.status == 404
                            && let Ok(local) = self.store.load(id)
                            && let Some(refused) = self.owned_elsewhere(&local)
                        {
                            return Some(refused);
                        }
                        return Some(err);
                    }
                };
                if owner != self.machine {
                    return Some(error(409, format!("owned by {owner}")));
                }
                if let Some(payload) = &patch_payload
                    && let Some(sidecar) = payload.get("sidecar")
                    && let Some(refused) = self.validate_local_sidecar_owner(sidecar)
                {
                    return Some(refused);
                }
                self.handle(method, path, query, body, now_ms)
            }
            (_, ["owners", segment, tail @ ..]) => {
                if tail.is_empty() {
                    return Some(error(404, "no such owner route"));
                }
                let id = match (method, tail) {
                    ("POST", ["entries"]) => None,
                    ("PATCH" | "DELETE", ["entries", id]) | ("POST", ["entries", id, "run"])
                        if !matches!(*id, "runs" | "reports")
                            && ragon_automations::validate_automation_id(id).is_ok() =>
                    {
                        Some(*id)
                    }
                    _ => return Some(error(404, "no such owner route")),
                };
                let payload = if body.is_empty() {
                    Value::Null
                } else {
                    match serde_json::from_slice(body) {
                        Ok(value) => value,
                        Err(_) => return Some(error(400, "invalid owner request body")),
                    }
                };
                let owner = if let Some(id) = id {
                    let index = self.primary_index(peers, false);
                    if index.status != 200 {
                        return Some(index);
                    }
                    match indexed_automation(&index.body, id) {
                        Ok((owner, _)) => owner.to_owned(),
                        Err(err) => return Some(err),
                    }
                } else {
                    let Some(owner) = payload["sidecar"]["node"].as_str() else {
                        return Some(error(400, "forwarded create requires an owner"));
                    };
                    owner.to_owned()
                };
                let collection = format!("{ROUTE}/owners/{segment}/entries");
                if owner == self.machine
                    || owner_collection(&owner).as_ref() != Ok(&collection)
                    || payload
                        .get("sidecar")
                        .and_then(|sidecar| sidecar.get("node"))
                        .is_some_and(|node| node.as_str() != Some(&owner))
                {
                    return Some(error(409, "owner does not match the requested route"));
                }
                let rest_joined = tail.join("/");
                let suffix = &rest_joined["entries".len()..];
                Some(peers.dispatch(&owner, method, &format!("{ROUTE}{suffix}"), body))
            }
            _ => Some(error(404, "no such automations route")),
        }
    }

    fn primary_index(&self, peers: &dyn PairedOwners, allow_partial: bool) -> ApiResponse {
        let mut list = self.list();
        if list.status != 200 {
            return list;
        }
        let mut unavailable = Vec::new();
        let foreign = match peers.views(allow_partial.then_some(&mut unavailable)) {
            Ok(views) => views,
            Err(err) => return err,
        };
        let items = list.body["automations"].as_array_mut().expect("local list of automations");
        // Copied files aren't authoritative. Each peer supplies its own indexed entries.
        items.retain(|view| view["owner"].as_str() == Some(&self.machine));
        items.extend(
            foreign
                .into_iter()
                .filter(|view| view["owner"].as_str().is_some_and(|o| !o.is_empty() && o != self.machine)),
        );
        if !unavailable.is_empty() {
            list.body["unavailable_owners"] = json!(unavailable);
        }
        list
    }

    fn view(&self, automation: &LoadedAutomation, next_due: &HashMap<String, Option<i64>>) -> Value {
        let owner = automation.sidecar.node.clone().unwrap_or_else(|| self.machine.clone());
        let mut view = json!({
            "id": automation.id,
            "file": automation.file.as_ref().and_then(|file| serde_json::to_value(file).ok()),
            "sidecar": automation.sidecar,
            "owner": owner,
            "foreign": owner != self.machine,
            "valid": automation.is_valid(),
            "validation_error": automation.validation_error,
            "next_due_ms": next_due.get(&automation.id).copied().flatten(),
        });
        // Only the machine that runs a schedule knows the zone of its local times; a primary
        // passes a peer's on as the peer sent it.
        if owner == self.machine {
            view["timezone"] = json!(crate::host::local_timezone());
        }
        view
    }

    fn next_due(&self) -> HashMap<String, Option<i64>> {
        self.store.load_scheduler_state().map(|state| state.next_due_ms.into_iter().collect()).unwrap_or_default()
    }

    fn owned_elsewhere(&self, automation: &LoadedAutomation) -> Option<ApiResponse> {
        let owner = automation.sidecar.node.as_deref().filter(|node| *node != self.machine)?;
        Some(error(409, format!("owned by {owner}")))
    }

    fn validate_local_sidecar_owner(&self, sidecar: &Value) -> Option<ApiResponse> {
        let Some(map) = sidecar.as_object() else {
            return Some(error(400, "sidecar must be an object"));
        };
        let node = map.get("node")?;
        match node.as_str() {
            Some(owner) if owner == self.machine => None,
            Some(owner) if !owner.is_empty() => Some(error(409, format!("owned by {owner}"))),
            _ => Some(error(400, "sidecar: node must name this machine")),
        }
    }

    fn list(&self) -> ApiResponse {
        match self.store.list() {
            Ok(all) => {
                let next_due = self.next_due();
                let mut body = json!({ "machine": self.machine, "timezone": crate::host::local_timezone(), "automations": all.iter().map(|automation| self.view(automation, &next_due)).collect::<Vec<_>>() });
                // The page says it where it says why nothing runs: the scheduler fires nothing then.
                let files = [self.store.codex_home().join("requirements.toml")].into_iter().chain(crate::host::system_requirements_path());
                if let Some(fault) = crate::host::requirements_fault(files) {
                    body["not_run_here"] = fault.into();
                }
                self.done(body)
            }
            Err(err) => from_store(&err),
        }
    }

    /// 409 when making this automation active would pass §4.9's limit for its kind.
    fn active_limit(&self, kind: AutomationKind, except: Option<&str>) -> Option<ApiResponse> {
        let all = self.store.list().ok()?;
        let active = all
            .iter()
            .filter(|automation| Some(automation.id.as_str()) != except && automation.sidecar.node.as_deref().is_none_or(|node| node == self.machine))
            .filter(|automation| automation.is_active() && automation.file.as_ref().is_some_and(|file| file.kind == kind))
            .count();
        let limit = if kind == AutomationKind::Heartbeat { MAX_ACTIVE_HEARTBEATS } else { MAX_ACTIVE_STANDALONE };
        (active >= limit).then(|| error(409, format!("{limit} active {} automations on this machine is the limit", kind.as_str())))
    }

    fn check_sizes(kind: AutomationKind, prompt: &str, cwds: &[String]) -> Option<ApiResponse> {
        if kind == AutomationKind::Cron && prompt.chars().count() > MAX_STANDALONE_PROMPT_CHARS {
            return Some(error(400, format!("the prompt is longer than {MAX_STANDALONE_PROMPT_CHARS} characters")));
        }
        (cwds.len() > MAX_PROJECTS_PER_AUTOMATION).then(|| error(400, format!("at most {MAX_PROJECTS_PER_AUTOMATION} projects per automation")))
    }

    fn create(&self, body: &[u8], now_ms: i64) -> ApiResponse {
        let parsed: CreateBody = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(err) => return error(400, format!("send an automation as JSON: {err}")),
        };
        let CreateBody { create, sidecar } = parsed;
        if matches!(create.id.as_deref(), Some("runs" | "reports")) {
            return error(400, "that id is a route name");
        }
        if let Some(refused) = Self::check_sizes(create.kind, &create.prompt, &create.cwds) {
            return refused;
        }
        let file = match AutomationFile::new(create, now_ms) {
            Ok(file) => file,
            Err(err) => return from_store(&err),
        };
        if matches!(file.id.as_str(), "runs" | "reports") {
            return error(400, "that id is a route name");
        }
        if file.kind == AutomationKind::Heartbeat
            && let Err(err) = validate_heartbeat_prompt(&file.id, &file.prompt)
        {
            return from_store(&err);
        }
        let mut sidecar = match sidecar {
            Some(value) => match merged_sidecar(&Sidecar::default(), &value) {
                Ok(sidecar) => sidecar,
                Err(refused) => return refused,
            },
            None => Sidecar::default(),
        };
        sidecar.node.get_or_insert_with(|| self.machine.clone());
        if let Err(err) = sidecar.validate() {
            return from_store(&err);
        }
        if let Some(why) = self.not_run_here() {
            return error(409, format!("The automation was not saved. {why}"));
        }
        if file.status == AutomationStatus::Active
            && let Some(refused) = self.active_limit(file.kind, None)
        {
            return refused;
        }
        match self.store.create(&file, Some(&sidecar)) {
            Ok(created) => {
                (self.wake)();
                reply(201, json!({ "automation": self.view(&created, &self.next_due()) }))
            }
            Err(err) => from_store(&err),
        }
    }

    fn patch(&self, id: &str, body: &[u8], now_ms: i64) -> ApiResponse {
        let current = match self.store.load(id) {
            Ok(current) => current,
            Err(err) => return from_store(&err),
        };
        if let Some(refused) = self.owned_elsewhere(&current).or_else(|| self.broken_sidecar(id)) {
            return refused;
        }
        let parsed: PatchBody = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(err) => return error(400, format!("send a patch as JSON: {err}")),
        };
        let PatchBody { patch, sidecar } = parsed;
        let Some(file) = current.file.as_ref() else { return error(409, "the automation file is invalid; fix the file first") };
        let kind = patch.kind.unwrap_or(file.kind);
        let prompt = patch.prompt.as_deref().unwrap_or(&file.prompt);
        if let Some(refused) = Self::check_sizes(kind, prompt, patch.cwds.as_deref().unwrap_or(&file.cwds)) {
            return refused;
        }
        if kind == AutomationKind::Heartbeat
            && (patch.prompt.is_some() || patch.kind.is_some())
            && let Err(err) = validate_heartbeat_prompt(id, prompt)
        {
            return from_store(&err);
        }
        let merged = match sidecar {
            Some(value) => {
                if let Some(refused) = self.validate_local_sidecar_owner(&value) {
                    return refused;
                }
                match merged_sidecar(&current.sidecar, &value) {
                    Ok(merged) => {
                        if let Some(owner) = merged.node.as_deref().filter(|node| *node != self.machine) {
                            return error(409, format!("owned by {owner}"));
                        }
                        if let Err(err) = merged.validate() {
                            return from_store(&err);
                        }
                        Some(merged)
                    }
                    Err(refused) => return refused,
                }
            }
            None => None,
        };
        let activating = patch.status == Some(AutomationStatus::Active) && file.status != AutomationStatus::Active;
        if activating && let Some(why) = self.not_run_here() {
            return error(409, format!("The automation was not resumed. {why}"));
        }
        if (activating || (kind != file.kind && file.status == AutomationStatus::Active))
            && let Some(refused) = self.active_limit(kind, Some(id))
        {
            return refused;
        }
        match self.store.update(id, &patch, merged.as_ref(), now_ms) {
            Ok(updated) => {
                (self.wake)();
                self.done(json!({ "automation": self.view(&updated, &self.next_due()) }))
            }
            Err(err) => from_store(&err),
        }
    }

    fn delete(&self, id: &str, now_ms: i64) -> ApiResponse {
        let current = match self.store.load(id) {
            Ok(current) => current,
            Err(err) => return from_store(&err),
        };
        if let Some(refused) = self.owned_elsewhere(&current).or_else(|| self.broken_sidecar(id)) {
            return refused;
        }
        match self.store.remove_to_trash(id, now_ms) {
            Ok(_) => {
                (self.wake)();
                self.done(json!({ "deleted": id }))
            }
            Err(err) => from_store(&err),
        }
    }

    fn run_now(&self, id: &str, now_ms: i64) -> ApiResponse {
        if !self.dispatch_available() {
            return error(503, "automation dispatch is paused while the runner is unavailable");
        }
        let current = match self.store.load(id) {
            Ok(current) => current,
            Err(err) => return from_store(&err),
        };
        if let Some(refused) = self.owned_elsewhere(&current) {
            return refused;
        }
        if !current.is_valid() {
            return error(409, "the automation file is invalid; fix the file first");
        }
        let run_id = make_run_id(now_ms);
        match self.control.request_saved_run(id, &run_id, |run| crate::engine::admit_request(&self.store, run)) {
            Ok(true) => {}
            Ok(false) => return error(409, "a run of this automation is already waiting to start"),
            Err(err) => return error(500, &format!("the run request could not be saved: {err}")),
        }
        (self.wake)();
        reply(202, json!({ "accepted": true, "run_id": run_id }))
    }

    fn stamp(record: &RunRecord) -> i64 {
        record.ended_at_ms.or(record.started_at_ms).unwrap_or(record.scheduled_at_ms)
    }

    fn runs(&self, query: &HashMap<String, String>) -> ApiResponse {
        let after = query.get("after").and_then(|value| value.parse::<i64>().ok());
        match self.store.list_runs(None, None) {
            Ok(mut runs) => {
                for record in &mut runs {
                    self.refresh_night_run(record);
                }
                runs.extend(self.synthesize_legacy_night_runs(&runs));
                if let Some(floor) = after {
                    runs.retain(|record| Self::stamp(record) > floor);
                }
                if query.get("archived").is_some_and(|value| value == "false") {
                    runs.retain(|record| !record.archived);
                }
                runs.sort_by(|a, b| {
                    a.scheduled_at_ms
                        .cmp(&b.scheduled_at_ms)
                        .then_with(|| a.run_id.cmp(&b.run_id))
                });
                let latest = runs.iter().map(Self::stamp).max().or(after);
                let out: Vec<Value> = runs.iter().map(|record| self.enrich_run_json(record)).collect();
                reply(200, json!({ "runs": out, "latest": latest }))
            }
            Err(err) => from_store(&err),
        }
    }

    fn run_action(&self, run_id: &str, action: &str, body: &[u8]) -> ApiResponse {
        if let Err(err) = validate_automation_id(run_id) {
            return from_store(&err);
        }
        if matches!(action, "apply" | "discard") {
            let record = match self.find_run_with_night(run_id) {
                Ok(record) => record,
                Err(err) => return from_store(&err),
            };
            if let Some(refused) = self.run_owned_elsewhere(&record) {
                return refused;
            }
            return if action == "apply" {
                self.apply_run(&record, body)
            } else {
                self.discard_run(record)
            };
        }
        if !matches!(action, "read" | "archive" | "pin") {
            return error(404, "no such run action");
        }
        let value = serde_json::from_slice::<Value>(body).ok().and_then(|parsed| parsed.get("value").and_then(Value::as_bool)).unwrap_or(true);
        let edited = self.store.edit_run(|| {
            let mut record = self.find_run_with_night(run_id).map_err(|err| from_store(&err))?;
            if let Some(refused) = self.run_owned_elsewhere(&record) {
                return Err(refused);
            }
            match action {
                "read" => record.read = value,
                "archive" => record.archived = value,
                _ => record.pinned = value,
            }
            self.prepare_run_with_night(&record).map_err(|err| from_store(&err))?;
            Ok(record)
        });
        match edited {
            Ok(Ok(record)) => reply(200, json!({ "run": self.enrich_run_json(&record) })),
            Ok(Err(refused)) => refused,
            Err(err) => from_store(&err),
        }
    }

    fn find_run_with_night(&self, run_id: &str) -> Result<RunRecord, AutomationError> {
        match self.store.find_run(run_id) {
            Ok(mut record) => {
                self.refresh_night_run(&mut record);
                Ok(record)
            }
            Err(AutomationError::NotFound(_)) => {
                if let Some(task_id) = run_id.strip_prefix("night-")
                    && let Some(synthesized) = self.synthesize_night_run_for_task(task_id)
                {
                    return Ok(synthesized);
                }
                Err(AutomationError::NotFound(format!("run '{run_id}'")))
            }
            Err(err) => Err(err),
        }
    }

    /// A stored Night Shift run (made when the user marked it read, pinned or archived it) keeps the
    /// user's marks but takes everything else from the task as it is now: an interrupted task that is
    /// run again and finishes must not stay "interrupted". A task still queued or running changes nothing.
    fn refresh_night_run(&self, record: &mut RunRecord) {
        if record.automation_id != "night-shift" {
            return;
        }
        let Some(task_id) = record.night_task_id.clone() else { return };
        let Some(fresh) = self.synthesize_night_run_for_task(&task_id) else { return };
        if fresh.run_id != record.run_id {
            return;
        }
        // A read refreshes the stored record only when the task has moved on since it was stored. An unchanged task
        // must not undo what the record holds: a discarded branch (#2651), the machine that stored it, the person's marks.
        // Only a later end is news: before 0.9.12 a record stored at the window end carried that clock.
        if fresh.state == record.state && fresh.ended_at_ms <= record.ended_at_ms {
            return;
        }
        // A new result is unread and, when it has findings, unarchived again (#2360); the pin stays.
        let (pinned, machine) = (record.pinned, record.machine.take());
        *record = fresh;
        record.pinned = pinned;
        if machine.as_deref().is_some_and(|m| !m.is_empty()) {
            record.machine = machine;
        }
    }

    fn save_run_with_night(&self, record: &RunRecord) -> Result<(), AutomationError> {
        self.prepare_run_with_night(record)?;
        self.store.save_run(record)
    }

    fn prepare_run_with_night(&self, record: &RunRecord) -> Result<(), AutomationError> {
        if record.automation_id == "night-shift" {
            let sidecar_dir = self.store.codex_home().join("ragon-automations/night-shift");
            if !sidecar_dir.exists() {
                std::fs::create_dir_all(&sidecar_dir)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&sidecar_dir, std::fs::Permissions::from_mode(0o700));
                }
            }
        }
        Ok(())
    }

    fn read_night_task_json(&self, task_id: &str, include_archive: bool) -> Option<(Value, Option<i64>)> {
        if validate_automation_id(task_id).is_err() {
            return None;
        }
        let night = self.store.codex_home().join("night");
        let primary = night.join("tasks").join(format!("{task_id}.json"));
        let path = if primary.is_file() {
            primary
        } else if include_archive {
            let archived = night.join("archive/tasks").join(format!("{task_id}.json"));
            if archived.is_file() { archived } else { return None }
        } else {
            return None;
        };
        let mtime_ms = std::fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_millis()).ok());
        let raw = std::fs::read_to_string(&path).ok()?;
        let parsed = serde_json::from_str::<Value>(&raw).ok()?;
        parsed.is_object().then_some((parsed, mtime_ms))
    }

    fn enrich_run_json(&self, record: &RunRecord) -> Value {
        let mut val = serde_json::to_value(record).unwrap_or(Value::Null);
        if let Some(task_id) = record.night_task_id.as_deref()
            && let Some((parsed, _)) = self.read_night_task_json(task_id, true)
            && let Some(obj) = val.as_object_mut()
        {
            if let Some(repo) = parsed.get("repo").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                obj.insert("night_repo".to_owned(), Value::String(repo.to_owned()));
            }
            if let Some(task) = parsed.get("task").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                obj.insert("night_task".to_owned(), Value::String(task.to_owned()));
            }
        }
        val
    }

    fn synthesize_legacy_night_runs(&self, existing: &[RunRecord]) -> Vec<RunRecord> {
        let tasks_dir = self.store.codex_home().join("night/tasks");
        let Ok(entries) = std::fs::read_dir(&tasks_dir) else { return Vec::new() };
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                names.push(stem.to_owned());
            }
        }
        names.sort();
        let mut out = Vec::new();
        for task_id in names {
            let expected_run_id: String = format!("night-{task_id}").chars().take(128).collect();
            // A repeating automation's own run also names the task it queued ("Queued ..."); it is not the task's result.
            if existing.iter().any(|r| (r.automation_id == "night-shift" && r.night_task_id.as_deref() == Some(task_id.as_str())) || r.run_id == expected_run_id) {
                continue;
            }
            if let Some(rec) = self.synthesize_night_run_for_task(&task_id) {
                out.push(rec);
            }
        }
        out
    }

    fn synthesize_night_run_for_task(&self, task_id: &str) -> Option<RunRecord> {
        let (parsed, mtime_ms) = self.read_night_task_json(task_id, false)?;
        let raw_id = parsed.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(task_id);
        if raw_id != task_id || validate_automation_id(task_id).is_err() {
            return None;
        }
        let status = parsed.get("status").and_then(Value::as_str).unwrap_or("");
        if status.is_empty() || matches!(status, "queued" | "running") {
            return None;
        }
        let result = parsed.get("result");
        let (state, findings, error_msg, skip_reason) = match status {
            "done" => (RunState::Done, true, None, None),
            "no-change" => (RunState::Done, false, None, None),
            "cancelled" | "cancel-requested" => (RunState::Skipped, false, None, Some("cancelled".to_owned())),
            "interrupted" => (RunState::TimedOut, true, Some("interrupted at window end".to_owned()), None),
            "stalled" => (RunState::Failed, true, Some("stalled".to_owned()), None),
            _ => {
                let hint = result
                    .and_then(|r| r.get("hint").and_then(Value::as_str).or_else(|| r.get("error").and_then(Value::as_str)))
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(status);
                (RunState::Failed, true, Some(hint.to_owned()), None)
            }
        };
        let dropped = parsed.get("decision").and_then(Value::as_str) == Some("dropped");
        let fallback = mtime_ms.unwrap_or(0);
        let sched_ms = night_history_ms(&parsed, Some("queued"))
            .or_else(|| night_history_ms(&parsed, None))
            .unwrap_or(fallback);
        let start_ms = night_history_ms(&parsed, Some("running")).unwrap_or(sched_ms);
        let end_ms = night_history_ms(&parsed, None).unwrap_or(fallback.max(start_ms));

        let chosen = result
            .and_then(|r| r.get("best_of"))
            .and_then(|b| b.get("chosen"))
            .and_then(Value::as_u64)
            .filter(|n| *n >= 1);
        let night_dir = self.store.codex_home().join("night");
        let thread_id = parsed
            .get("session")
            .and_then(Value::as_str)
            .or_else(|| result.and_then(|r| r.get("session")).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| night_session_from_logs(&night_dir, task_id, chosen));
        let wt_dir = night_dir.join("worktrees").join(task_id);
        let worktree = wt_dir.is_dir().then(|| wt_dir.to_string_lossy().into_owned());
        let branch = if status == "done" && !dropped {
            result
                .and_then(|r| r.get("branch"))
                .and_then(Value::as_str)
                .or_else(|| parsed.get("branch").and_then(Value::as_str))
                .filter(|s| is_night_branch(s))
                .map(str::to_owned)
        } else {
            None
        };
        let diff_stat = result
            .and_then(|r| r.get("diff_stat"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let final_message = result
            .and_then(|r| r.get("last_message"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| night_last_message_from_logs(&night_dir, task_id, chosen))
            .or_else(|| {
                let task_txt = parsed.get("task").and_then(Value::as_str).unwrap_or("").trim();
                let fallback_msg = format!("{task_txt} ({status})").trim().to_owned();
                (!fallback_msg.is_empty()).then_some(fallback_msg)
            });
        let run_id: String = format!("night-{task_id}").chars().take(128).collect();
        validate_automation_id(&run_id).ok()?;

        Some(RunRecord {
            run_id,
            automation_id: "night-shift".to_owned(),
            scheduled_at_ms: sched_ms,
            started_at_ms: Some(start_ms),
            ended_at_ms: Some(end_ms),
            state,
            machine: Some(self.machine.clone()),
            thread_id,
            turn_id: None,
            person_turns: Default::default(),
            worktree,
            branch,
            diff_stat,
            final_message,
            error: error_msg,
            sandbox: Some("workspace-write".to_owned()),
            approval_policy: Some("never".to_owned()),
            findings,
            report_eligible: false,
            read: false,
            archived: !findings || dropped,
            pinned: false,
            skip_reason,
            night_task_id: Some(task_id.to_owned()),
            attempts: 0,
            earlier_attempts: Vec::new(),
        })
    }

    fn run_owned_elsewhere(&self, record: &RunRecord) -> Option<ApiResponse> {
        if let Some(owner) = record.machine.as_deref().filter(|m| !m.is_empty() && !crate::host::is_our_name(&self.store, &self.machine, m)) {
            return Some(error(409, format!("owned by {owner}")));
        }
        if let Ok(automation) = self.store.load(&record.automation_id)
            && let Some(refused) = self.owned_elsewhere(&automation)
        {
            return Some(refused);
        }
        None
    }

    fn night_task_meta(&self, record: &RunRecord) -> (Option<PathBuf>, Option<String>, Option<u64>) {
        let Some(task_id) = record.night_task_id.as_deref() else { return (None, None, None) };
        let Some((parsed, _)) = self.read_night_task_json(task_id, true) else { return (None, None, None) };
        let repo = parsed.get("repo").and_then(Value::as_str).filter(|s| Path::new(s).is_absolute()).map(PathBuf::from);
        let base = parsed.get("base").and_then(Value::as_str).filter(|s| is_object_id(s)).map(str::to_owned);
        let chosen = parsed
            .get("result")
            .and_then(|r| r.get("best_of"))
            .and_then(|b| b.get("chosen"))
            .and_then(Value::as_u64)
            .filter(|n| *n >= 1);
        (repo, base, chosen)
    }

    /// The branch the Night task recorded for itself (`result.branch`), if the record is a Night one.
    /// `ragon-admin night archive` moves the task's file, not its branch, so the archive counts too.
    fn night_task_branch(&self, record: &RunRecord) -> Option<String> {
        let (parsed, _) = self.read_night_task_json(record.night_task_id.as_deref()?, true)?;
        parsed.get("result")?.get("branch")?.as_str().filter(|s| is_night_branch(s)).map(str::to_owned)
    }

    /// One check shared by apply, discard and diff: a run record only names a worktree and a branch
    /// that Ragon itself made (`<codex_home>/session-worktrees/<checkout>` or `night/worktrees/<task>`,
    /// `automation/<id>/<checkout>` or the Night task's own branch). Anything else is a 409 and nothing is
    /// touched. `linked_only` also demands a registered linked (never main) worktree, for discard.
    fn validate_run_paths(&self, record: &RunRecord, linked_only: bool) -> Result<(), ApiResponse> {
        let refuse = |what: &str| Err(error(409, format!("not touched: the run's {what} is not one Ragon created")));
        if validate_automation_id(&record.run_id).is_err() {
            return refuse("id");
        }
        if validate_automation_id(&record.automation_id).is_err() {
            return refuse("automation id");
        }
        let checkout_id = record.checkout_id();
        if let Some(branch) = record.branch.as_deref() {
            let ok = if record.night_task_id.is_some() {
                is_night_branch(branch) && self.night_task_branch(record).as_deref() == Some(branch)
            } else {
                branch == format!("automation/{}/{checkout_id}", record.automation_id)
            };
            if !ok {
                return refuse("branch");
            }
        }
        if let Some(raw) = record.worktree.as_deref() {
            let sub = match record.night_task_id.as_deref() {
                Some(task) if validate_automation_id(task).is_ok() => PathBuf::from("night/worktrees").join(task),
                Some(_) => return refuse("worktree"),
                None => PathBuf::from("session-worktrees").join(&checkout_id),
            };
            let home = self.store.codex_home();
            let expected = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf()).join(sub);
            let wt = Path::new(raw);
            match std::fs::symlink_metadata(wt) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return refuse("worktree");
                    }
                    if std::fs::canonicalize(wt).ok().as_deref() != Some(expected.as_path()) {
                        return refuse("worktree");
                    }
                    self.repair_moved_source(record, wt);
                    if linked_only {
                        let linked = git_worktrees(wt).is_some_and(|paths| {
                            paths.into_iter().skip(1).any(|p| std::fs::canonicalize(p).ok().as_ref() == Some(&expected))
                        });
                        if !linked {
                            return refuse("worktree");
                        }
                    }
                }
                Err(_) => {
                    // The home may be reached through a symlink (macOS `/var`), so resolve what is left of the path.
                    if crate::host::canonicalize_existing_prefix(wt) != expected {
                        return refuse("worktree");
                    }
                }
            }
        }
        Ok(())
    }

    /// Reconnect only the managed checkout whose exact registration moved with its source.
    /// The caller has already checked the run's expected worktree and branch.
    fn repair_moved_source(&self, record: &RunRecord, wt: &Path) {
        if record.night_task_id.is_some()
            || matches!(record.state, RunState::Starting | RunState::Running | RunState::NeedsApproval)
        {
            return;
        }
        let Some(branch) = &record.branch else { return };
        let gitfile = wt.join(".git");
        let Some(original) = read_git_metadata(&gitfile) else { return };
        let Some(old_dir) = original.trim_end_matches(['\r', '\n']).strip_prefix("gitdir: ") else { return };
        let old_dir = wt.join(old_dir);
        let Some(registration) = old_dir.file_name() else { return };
        if old_dir.parent().and_then(Path::file_name) != Some(std::ffi::OsStr::new("worktrees"))
            || !matches!(old_dir.try_exists(), Ok(false))
        {
            return;
        }
        let Ok(expected_gitfile) = std::fs::canonicalize(&gitfile) else { return };
        let expected_head = format!("ref: refs/heads/{branch}");
        let mut registrations = Vec::new();
        for root in self.candidate_roots(record) {
            let Ok(common) = git_trimmed(&root, &["rev-parse", "--path-format=absolute", "--git-common-dir"]) else { continue };
            let common = Path::new(&common);
            let dir = common.join("worktrees").join(registration);
            let Ok(canonical_dir) = std::fs::canonicalize(&dir) else { continue };
            let Ok(canonical_common) = std::fs::canonicalize(common) else { continue };
            if canonical_dir != canonical_common.join("worktrees").join(registration) {
                continue;
            }
            let backlink = read_git_metadata(&dir.join("gitdir"));
            let common_link = read_git_metadata(&dir.join("commondir"));
            let head = read_git_metadata(&dir.join("HEAD"));
            if backlink.and_then(|path| std::fs::canonicalize(dir.join(path.trim_end_matches(['\r', '\n']))).ok()).as_ref() != Some(&expected_gitfile)
                || common_link.and_then(|path| std::fs::canonicalize(dir.join(path.trim_end_matches(['\r', '\n']))).ok()).as_ref() != Some(&canonical_common)
                || head.as_deref().map(str::trim_end) != Some(expected_head.as_str())
                || !git_ok(&root, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")])
            {
                continue;
            }
            if !registrations.iter().any(|(known, _)| known == &canonical_dir) {
                registrations.push((canonical_dir, dir));
            }
        }
        let [(_, dir)] = registrations.as_slice() else { return };
        if let Some(dir) = dir.to_str() {
            let _ = replace_gitfile(&gitfile, &original, &format!("gitdir: {dir}\n"));
        }
    }

    fn candidate_roots(&self, record: &RunRecord) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        let mut push_unique = |root: PathBuf| {
            let canon = std::fs::canonicalize(&root).unwrap_or(root);
            if !roots.contains(&canon) {
                roots.push(canon);
            }
        };
        if let Some(wt) = record.worktree.as_deref().map(Path::new).filter(|p| p.is_dir())
            && let Some(main_root) = main_worktree_of(wt)
        {
            push_unique(main_root);
        }
        let (night_repo, _, _) = self.night_task_meta(record);
        if let Some(repo) = night_repo.filter(|p| p.is_dir())
            && let Some(top) = git_toplevel(&repo)
        {
            push_unique(top);
        }
        if let Ok(automation) = self.store.load(&record.automation_id)
            && let Some(file) = automation.file.as_ref()
        {
            for cwd in &file.cwds {
                let path = Path::new(cwd);
                if path.is_dir()
                    && let Some(top) = git_toplevel(path)
                {
                    push_unique(top);
                }
            }
        }
        roots
    }

    fn resolve_target_root(&self, record: &RunRecord, requested_cwd: Option<&str>) -> Result<PathBuf, ApiResponse> {
        let allowed = self.candidate_roots(record);
        if let Some(raw) = requested_cwd.map(str::trim).filter(|s| !s.is_empty()) {
            let asked = Path::new(raw);
            if !asked.is_absolute() || !asked.is_dir() {
                return Err(error(400, "cwd must be an existing absolute directory"));
            }
            let Some(top) = git_toplevel(asked) else {
                return Err(error(400, "cwd is not inside a Git work tree"));
            };
            let canon = std::fs::canonicalize(&top).unwrap_or(top);
            if !allowed.contains(&canon) {
                return Err(error(403, "cwd does not match a project of this run"));
            }
            return Ok(canon);
        }
        match allowed.len() {
            0 => Err(error(409, "could not locate the project repository for this run")),
            1 => Ok(allowed.into_iter().next().expect("single root")),
            _ => {
                if let Some(wt) = record.worktree.as_deref().map(Path::new).filter(|p| p.is_dir())
                    && let Some(main_root) = main_worktree_of(wt)
                {
                    return Ok(std::fs::canonicalize(&main_root).unwrap_or(main_root));
                }
                if let Some(branch) = record.branch.as_deref() {
                    let matching: Vec<PathBuf> = allowed
                        .into_iter()
                        .filter(|root| git_ok(root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]))
                        .collect();
                    if matching.len() == 1 {
                        return Ok(matching.into_iter().next().expect("single matching root"));
                    }
                }
                Err(error(400, "choose which project checkout to apply into"))
            }
        }
    }

    fn apply_run(&self, record: &RunRecord, body: &[u8]) -> ApiResponse {
        if matches!(record.state, RunState::Starting | RunState::Running | RunState::NeedsApproval) {
            return error(409, "the run is still in progress");
        }
        if let Err(refused) = self.validate_run_paths(record, false) {
            return refused;
        }
        let requested_cwd = if body.is_empty() {
            None
        } else {
            match serde_json::from_slice::<Value>(body) {
                Ok(parsed) => match parsed.get("cwd") {
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(Value::Null) | None => None,
                    _ => return error(400, "cwd must be a string"),
                },
                Err(err) => return error(400, format!("send JSON: {err}")),
            }
        };
        let wt_dir = record.worktree.as_deref().map(Path::new).filter(|p| p.is_dir());
        if wt_dir.is_none() && record.branch.is_none() {
            return error(409, "the run has no worktree or branch to apply");
        }
        let into = match self.resolve_target_root(record, requested_cwd.as_deref()) {
            Ok(root) => root,
            Err(refused) => return refused,
        };
        let (_, night_base, _) = self.night_task_meta(record);
        let (from, to, label, read_error) = if let Some(wt) = wt_dir {
            let (wt_head, _, tree) = match worktree_tree(wt) {
                Ok(found) => found,
                Err(msg) => return error(500, format!("could not read the run's worktree: {msg}")),
            };
            let base = night_base
                .filter(|b| git_ok(&into, &["cat-file", "-e", &format!("{b}^{{commit}}")]))
                .or_else(|| git_trimmed(&into, &["merge-base", "HEAD", &wt_head]).ok())
                .unwrap_or(wt_head);
            let name = record.branch.clone().unwrap_or_else(|| record.run_id.clone());
            (base, tree, name, "could not read the changes from the run's worktree")
        } else {
            let branch = record.branch.as_deref().expect("branch checked above");
            let branch_ref = format!("refs/heads/{branch}");
            let branch_head = match git_trimmed(&into, &["rev-parse", "--verify", "--quiet", &branch_ref]) {
                Ok(head) => head,
                Err(_) => return error(409, format!("branch `{branch}` is not present in {}", into.display())),
            };
            let base = match night_base
                .filter(|b| git_ok(&into, &["cat-file", "-e", &format!("{b}^{{commit}}")]))
                .or_else(|| git_trimmed(&into, &["merge-base", "HEAD", &branch_head]).ok())
            {
                Some(base) => base,
                None => return error(500, format!("could not determine base commit for `{branch}`")),
            };
            (base, branch_head, branch.to_owned(), "could not read the changes from the run's branch")
        };

        let patch = match git_long(&into, &["diff", "--binary", "--full-index", &from, &to, "--"]) {
            Ok(out) if out.status.success() => out.stdout,
            _ => return error(500, read_error),
        };
        if let Err(detail) = check_unindexed_apply(&into, &from, &to) {
            return error(409, format!("Not applied: {detail} The changes on {label} were kept."));
        }

        if patch.is_empty() {
            return reply(
                200,
                json!({
                    "applied": false,
                    "message": format!("Nothing to apply: {label} has no changes beyond {}.", into.display()),
                    "run": self.enrich_run_json(record),
                }),
            );
        }

        let check = git_with_stdin(&into, &["apply", "--check", "--binary", "--whitespace=nowarn", "-"], &patch);
        if !check.as_ref().is_ok_and(|out| out.status.success()) {
            let detail = check
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stderr).trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "patch does not apply cleanly".to_owned());
            return error(
                409,
                format!("Not applied: the changes on {label} conflict with {} ({detail}). Nothing was changed.", into.display()),
            );
        }
        let applied = git_with_stdin(&into, &["apply", "--binary", "--whitespace=nowarn", "-"], &patch);
        if !applied.as_ref().is_ok_and(|out| out.status.success()) {
            let detail = applied
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stderr).trim().to_owned())
                .unwrap_or_default();
            return error(500, format!("Not applied: git apply failed in {} ({detail}).", into.display()));
        }
        reply(
            200,
            json!({
                "applied": true,
                "cwd": into.to_string_lossy(),
                "message": format!("Applied {label} to {} as uncommitted changes.", into.display()),
                "run": self.enrich_run_json(record),
            }),
        )
    }

    fn discard_run(&self, mut record: RunRecord) -> ApiResponse {
        if matches!(record.state, RunState::Starting | RunState::Running | RunState::NeedsApproval) {
            return error(409, "the run is still in progress");
        }
        if record.pinned {
            return error(409, "pinned runs keep their worktrees; unpin the run first");
        }
        if let Err(refused) = self.validate_run_paths(&record, true) {
            return refused;
        }
        let wt_path = record.worktree.as_deref().map(PathBuf::from);
        let wt_exists = wt_path.as_deref().is_some_and(Path::is_dir);
        if !wt_exists && record.branch.is_none() && record.worktree.is_none() {
            return reply(200, json!({ "discarded": false, "snapshot": null, "snapshot_ref": null, "run": self.enrich_run_json(&record) }));
        }

        let roots = self.candidate_roots(&record);
        let repo_root = wt_path
            .as_deref()
            .filter(|p| p.is_dir())
            .and_then(main_worktree_of)
            .or_else(|| {
                // Without a worktree, the project that has the branch: the automation may have several.
                let branch_ref = record.branch.as_deref().map(|branch| format!("refs/heads/{branch}"));
                let holder = branch_ref.and_then(|branch_ref| {
                    roots.iter().find(|root| git_ok(root, &["rev-parse", "--verify", "--quiet", &branch_ref])).cloned()
                });
                holder.or_else(|| roots.into_iter().next())
            });

        let snapshot_ref_name = format!("{SNAPSHOTS_REF_PREFIX}/{}", record.run_id);
        let mut snapshot_sha: Option<String> = None;
        let mut staged_ref: Option<String> = None;

        if let Some(wt) = wt_path.as_deref().filter(|p| p.is_dir()) {
            match damaged_bare_repository(wt) {
                Ok(Some(path)) => {
                    let folder = path.strip_prefix(wt).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                    return error(409, format!("not discarded: {folder} contains a Git object store without HEAD"));
                }
                Ok(None) => {}
                Err(err) => return error(409, format!("not discarded: could not check for damaged repositories ({err})")),
            }
            let state = worktree_tree(wt);
            // Before anything is written: a snapshot holds another repository only as a commit id.
            match nested_repository(wt, state.as_ref().map_or("HEAD", |(_, _, tree)| tree)) {
                Ok(None) => {}
                Ok(Some((folder, place))) => {
                    return error(
                        409,
                        format!(
                            "not discarded: {folder} is a git repository of its own, and a snapshot cannot keep its files and commits. Move {} elsewhere, or delete it, then discard the run again.",
                            place.display()
                        ),
                    );
                }
                Err(msg) => return error(409, format!("not discarded: could not look for other git repositories in the worktree ({msg})")),
            }
            let (wt_head, head_tree, tree) = match state {
                Ok(found) => found,
                Err(msg) => return error(500, format!("not discarded: could not snapshot worktree ({msg})")),
            };
            let wt_head_for_branch = wt_head.clone();
            if tree != head_tree {
                let msg = format!("Ragon snapshot of {}", record.run_id);
                let commit = match git_commit_tree(wt, &tree, &wt_head, &msg) {
                    Ok(sha) => sha,
                    Err(err) => return error(500, format!("not discarded: could not write snapshot commit ({err})")),
                };
                match keep_discard_snapshot(wt, &snapshot_ref_name, &commit) {
                    Ok(kept) => snapshot_sha = Some(kept),
                    Err(err) => return error(500, format!("not discarded: could not update snapshot ref ({err})")),
                }
            } else if record.branch.is_some()
                || repo_root
                    .as_deref()
                    .is_some_and(|root| !git_ok(root, &["merge-base", "--is-ancestor", &wt_head, "HEAD"]))
            {
                match keep_discard_snapshot(wt, &snapshot_ref_name, &wt_head) {
                    Ok(kept) => snapshot_sha = Some(kept),
                    Err(err) => return error(500, format!("not discarded: could not update snapshot ref ({err})")),
                }
            } else {
                snapshot_sha = git_trimmed(wt, &["rev-parse", "--verify", "--quiet", &snapshot_ref_name]).ok();
            }
            // The snapshot above holds the files on disk. A staged version that differs from them
            // exists only in the worktree's index, which the removal below deletes.
            let staged_tree = match git_trimmed(wt, &["write-tree"]) {
                Ok(tree) => tree,
                Err(msg) => return error(409, format!("not discarded: could not snapshot staged changes ({msg})")),
            };
            let staged_name = format!("{snapshot_ref_name}-staged");
            if staged_tree != head_tree && staged_tree != tree {
                let msg = format!("Ragon snapshot of staged changes in {}", record.run_id);
                if let Err(err) = git_commit_tree(wt, &staged_tree, &wt_head_for_branch, &msg)
                    .and_then(|commit| keep_discard_snapshot(wt, &staged_name, &commit))
                {
                    return error(500, format!("not discarded: could not snapshot staged changes ({err})"));
                }
                staged_ref = Some(staged_name);
            } else if git_ok(wt, &["rev-parse", "--verify", "--quiet", &staged_name]) {
                staged_ref = Some(staged_name);
            }
            let Some(root) = repo_root.as_deref() else {
                return error(500, "not discarded: could not locate main repository to remove worktree");
            };
            if let Some(branch) = record.branch.as_deref()
                && let Ok(tip) = git_trimmed(root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])
                && tip != wt_head_for_branch
            {
                let tip_ref = format!("{snapshot_ref_name}-branch");
                if let Err(err) = keep_discard_snapshot(root, &tip_ref, &tip) {
                    return error(500, format!("not discarded: could not snapshot branch ({err})"));
                }
                if snapshot_sha.is_none() {
                    snapshot_sha = Some(tip);
                }
            }
            if remove_worktree_folder(wt).is_err() {
                return error(500, "could not remove the run's worktree");
            }
        } else if let (Some(root), Some(branch)) = (repo_root.as_deref(), record.branch.as_deref()) {
            let branch_ref = format!("refs/heads/{branch}");
            if let Ok(sha) = git_trimmed(root, &["rev-parse", "--verify", "--quiet", &branch_ref]) {
                match keep_branch_tip(root, &snapshot_ref_name, &sha) {
                    Ok(kept) => snapshot_sha = Some(kept),
                    Err(err) => return error(500, format!("not discarded: could not snapshot branch ({err})")),
                }
            }
        }

        // Git can unregister the worktree even when it fails to remove its folder. Only ask it
        // to remove this entry once the folder is gone, including for a detached checkout.
        if let (Some(root), Some(wt)) = (repo_root.as_deref(), wt_path.as_deref().filter(|wt| !wt.exists()))
            && !remove_worktree_entry(root, wt)
        {
            return error(500, "could not remove the run's worktree registration");
        }

        if let (Some(root), Some(branch)) = (repo_root.as_deref(), record.branch.as_deref()) {
            let deleted = git_long(root, &["branch", "-D", "--", branch]).is_ok_and(|o| o.status.success());
            if !deleted && git_ok(root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]) {
                // The run keeps its worktree path: the next discard needs it to remove the entry that
                // may still hold the branch.
                return error(500, format!("not discarded: could not delete branch `{branch}`; it is kept on the run"));
            }
        }

        record.worktree = None;
        record.branch = None;
        let snapshot_ref_out = snapshot_sha.as_ref().map(|_| snapshot_ref_name);
        match self.save_run_with_night(&record) {
            Ok(()) => reply(
                200,
                json!({
                    "discarded": true,
                    "snapshot": snapshot_sha,
                    "snapshot_ref": snapshot_ref_out,
                    "staged_snapshot_ref": staged_ref,
                    "run": self.enrich_run_json(&record),
                }),
            ),
            Err(err) => from_store(&err),
        }
    }

    fn run_diff(&self, run_id: &str) -> ApiResponse {
        if let Err(err) = validate_automation_id(run_id) {
            return from_store(&err);
        }
        let record = match self.find_run_with_night(run_id) {
            Ok(record) => record,
            Err(err) => return from_store(&err),
        };
        if let Err(refused) = self.validate_run_paths(&record, false) {
            return refused;
        }
        let (_, night_base, night_chosen) = self.night_task_meta(&record);
        let roots = self.candidate_roots(&record);
        let repo_root = roots.first().cloned();
        let mut diff_text: Option<String> = None;

        if let Some(wt) = record.worktree.as_deref().map(Path::new).filter(|p| p.is_dir())
            && let Ok((wt_head, _, tree)) = worktree_tree(wt)
        {
            let diff_dir = repo_root.as_deref().unwrap_or(wt);
            let base = night_base
                .clone()
                .filter(|b| git_ok(diff_dir, &["cat-file", "-e", &format!("{b}^{{commit}}")]))
                .or_else(|| repo_root.as_deref().and_then(|r| git_trimmed(r, &["merge-base", "HEAD", &wt_head]).ok()))
                .unwrap_or(wt_head);
            if let Ok(out) = git_long(diff_dir, &["diff", "--no-color", &base, &tree])
                && out.status.success()
            {
                diff_text = Some(cap_diff_bytes(&out.stdout));
            }
        }
        if diff_text.is_none()
            && let (Some(root), Some(branch)) = (repo_root.as_deref(), record.branch.as_deref())
        {
            let branch_ref = format!("refs/heads/{branch}");
            if git_ok(root, &["rev-parse", "--verify", "--quiet", &branch_ref]) {
                let base = night_base
                    .clone()
                    .filter(|b| git_ok(root, &["cat-file", "-e", &format!("{b}^{{commit}}")]))
                    .or_else(|| git_trimmed(root, &["merge-base", "HEAD", &branch_ref]).ok());
                if let Some(base) = base
                    && let Ok(out) = git_long(root, &["diff", "--no-color", &format!("{base}..{branch_ref}")])
                    && out.status.success()
                {
                    diff_text = Some(cap_diff_bytes(&out.stdout));
                }
            }
        }
        if diff_text.is_none()
            && let Some(root) = repo_root.as_deref()
        {
            let snap_ref = format!("{SNAPSHOTS_REF_PREFIX}/{}", record.run_id);
            if git_ok(root, &["rev-parse", "--verify", "--quiet", &snap_ref]) {
                let spec = night_base
                    .filter(|b| git_ok(root, &["cat-file", "-e", &format!("{b}^{{commit}}")]))
                    .map(|b| format!("{b}..{snap_ref}"))
                    .unwrap_or_else(|| format!("{snap_ref}^..{snap_ref}"));
                if let Ok(out) = git_long(root, &["diff", "--no-color", &spec])
                    && out.status.success()
                {
                    diff_text = Some(cap_diff_bytes(&out.stdout));
                }
            }
        }
        if diff_text.is_none()
            && let Some(task_id) = record.night_task_id.as_deref()
            && validate_automation_id(task_id).is_ok()
        {
            let night = self.store.codex_home().join("night");
            for logs_dir in [night.join("logs"), night.join("archive/logs")] {
                if let Some(chosen) = night_chosen
                    && let Ok(bytes) = std::fs::read(logs_dir.join(format!("{task_id}-a{chosen}.diff")))
                {
                    diff_text = Some(cap_diff_bytes(&bytes));
                    break;
                }
                if let Ok(bytes) = std::fs::read(logs_dir.join(format!("{task_id}.diff"))) {
                    diff_text = Some(cap_diff_bytes(&bytes));
                    break;
                }
            }
        }

        let diff_clean = diff_text.filter(|s| !s.trim().is_empty());
        reply(
            200,
            json!({
                "run_id": record.run_id,
                "branch": record.branch,
                "diff_stat": record.diff_stat,
                "diff": diff_clean,
            }),
        )
    }

    /// The project(s) of an automation: the last path component of each cwd, joined with `, ` (§4.7).
    fn project_names(cwds: &[String]) -> String {
        cwds.iter()
            .filter(|cwd| !cwd.is_empty())
            .map(|cwd| {
                std::path::Path::new(cwd)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| cwd.clone())
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The first non-empty line of `text`, trimmed.
    fn first_line(text: &str) -> Option<String> {
        text.lines().find(|line| !line.trim().is_empty()).map(|line| line.trim().to_string())
    }

    /// The one-line result of a run for a report (§4.7).
    fn report_summary(record: &RunRecord) -> String {
        match record.state {
            RunState::NeedsApproval => record
                .error
                .as_deref()
                .and_then(Self::first_line)
                .or_else(|| record.final_message.as_deref().and_then(Self::first_line))
                .unwrap_or_else(|| "Needs approval in Ragon".to_string()),
            RunState::Skipped => record
                .error
                .as_deref()
                .and_then(Self::first_line)
                .or_else(|| record.skip_reason.as_deref().and_then(Self::first_line).map(|reason| format!("Skipped: {reason}")))
                .unwrap_or_else(|| "Skipped".to_string()),
            RunState::Failed => record
                .error
                .as_deref()
                .and_then(Self::first_line)
                .map(|err| if err.to_ascii_lowercase().starts_with("failed") { err } else { format!("Failed: {err}") })
                .or_else(|| record.final_message.as_deref().and_then(Self::first_line))
                .unwrap_or_else(|| "Failed".to_string()),
            RunState::TimedOut => record.error.as_deref().and_then(Self::first_line).unwrap_or_else(|| "Timed out".to_string()),
            _ => record
                .final_message
                .as_deref()
                .and_then(Self::first_line)
                .filter(|line| line != NO_FINDINGS_SENTINEL)
                .or_else(|| record.diff_stat.as_deref().and_then(Self::first_line))
                .unwrap_or_else(|| "Completed with no findings".to_string()),
        }
    }

    /// What a bridge gets of a run (AU-2): the state and counts, never file contents, a message
    /// or an error text ("Done, 3 files changed, findings").
    fn bridge_summary(record: &RunRecord) -> String {
        let state = match record.state {
            RunState::Done => "Done",
            RunState::Failed => "Failed",
            RunState::TimedOut => "Timed out",
            RunState::NeedsApproval => "Needs approval in Ragon",
            _ => "Skipped",
        };
        let mut parts = vec![state.to_string()];
        let files = record
            .diff_stat
            .as_deref()
            .and_then(|stat| stat.lines().rev().find(|line| line.contains("changed")))
            .and_then(|line| line.split_whitespace().next())
            .and_then(|count| count.parse::<u32>().ok());
        if let Some(files) = files {
            parts.push(format!("{files} file{} changed", if files == 1 { "" } else { "s" }));
        }
        if record.findings {
            parts.push("findings".to_string());
        }
        parts.join(", ")
    }

    /// The report text: automation name, project, one line of result, the link, cut at [`REPORT_CHARS`] (§4.7).
    fn format_report_text(display_name: &str, project: &str, summary: &str, link: &str) -> String {
        let header = if project.is_empty() {
            format!("**{display_name}**")
        } else {
            format!("**{display_name}** ({project})")
        };
        let body = format!("{header}\n{summary}");
        let footer = format!("\n{link}");
        if body.chars().count() + footer.chars().count() <= REPORT_CHARS {
            return format!("{body}{footer}");
        }
        let keep = REPORT_CHARS.saturating_sub(footer.chars().count() + 1);
        let mut text: String = body.chars().take(keep).collect();
        text.push('\u{2026}');
        text.push_str(&footer);
        text.chars().take(REPORT_CHARS).collect()
    }

    /// A free text of a report, cut at [`REPORT_FIELD_CHARS`].
    fn bounded_field(text: &str) -> String {
        let mut chars = text.chars();
        let mut cut: String = chars.by_ref().take(REPORT_FIELD_CHARS).collect();
        if chars.next().is_some() {
            cut.push('\u{2026}');
        }
        cut
    }

    /// Runs worth a notification after `?after=` (§4.7): findings, or all, or none, as each
    /// automation's `notify` says, and the inbox item of three skips. None at `/airgapped on`.
    /// The desktop app's own notifications ask with `desktop=1`; the bridges do not (AU-2).
    fn reports(&self, query: &HashMap<String, String>) -> ApiResponse {
        let after = query.get("after").and_then(|value| value.parse::<i64>().ok()).unwrap_or(0);
        let desktop = query.get("desktop").is_some_and(|value| value == "1");
        if (self.airgapped)() {
            return Self::reports_held(after);
        }
        let answer = if desktop { self.desktop_reports(after) } else { self.bridge_reports(after) };
        // Switched on while the reports were gathered: none of them leaves.
        if (self.airgapped)() { Self::reports_held(after) } else { answer }
    }

    fn reports_held(after: i64) -> ApiResponse {
        reply(200, json!({ "reports": [], "latest": after, "airgapped": true }))
    }

    /// Whether this machine reports the run at all: a finished one of its own automations. Night
    /// Shift has its own reports.
    fn reports_run(&self, record: &RunRecord) -> bool {
        matches!(record.state, RunState::Done | RunState::Failed | RunState::TimedOut | RunState::NeedsApproval | RunState::Skipped)
            && record.automation_id != "night-shift"
            && record.night_task_id.is_none()
            && record.machine.as_deref().is_none_or(|name| crate::host::is_our_name(&self.store, &self.machine, name))
    }

    fn reports_automation(&self, automation: &LoadedAutomation) -> bool {
        !automation.sidecar.is_night() && automation.sidecar.node.as_deref().is_none_or(|node| node == self.machine)
    }

    fn report_wanted(automation: &LoadedAutomation, record: &RunRecord) -> bool {
        let inbox_skip = record.state == RunState::Skipped && !record.archived;
        match automation.sidecar.effective_notify() {
            NotifyPolicy::Never => false,
            NotifyPolicy::Always => record.state != RunState::Skipped || inbox_skip,
            NotifyPolicy::Findings => record.findings || inbox_skip || record.state == RunState::NeedsApproval,
        }
    }

    fn report_item(automation: &LoadedAutomation, record: &RunRecord, summary: &str) -> Value {
        let name = automation.file.as_ref().map(|file| Self::bounded_field(&file.name));
        let display_name = name.as_deref().filter(|name| !name.is_empty()).unwrap_or(&record.automation_id);
        let project = Self::bounded_field(&automation.file.as_ref().map(|file| Self::project_names(&file.cwds)).unwrap_or_default());
        let summary = Self::bounded_field(summary);
        let link = format!("ragon://automations/{}", record.run_id);
        json!({
            "run_id": record.run_id,
            "automation_id": record.automation_id,
            "name": name,
            "state": record.state,
            "findings": record.findings,
            "ended_at_ms": record.ended_at_ms,
            "project": project,
            "summary": summary,
            "link": link,
            "text": Self::format_report_text(display_name, &project, &summary, &link),
            "stamp_ms": Self::stamp(record),
        })
    }

    fn desktop_reports(&self, after: i64) -> ApiResponse {
        let (mut runs, automations) = match (self.store.list_runs(None, Some(after)), self.store.list()) {
            (Ok(runs), Ok(automations)) => (runs, automations),
            (Err(err), _) | (_, Err(err)) => return from_store(&err),
        };
        runs.sort_by(|a, b| (Self::stamp(a), &a.run_id).cmp(&(Self::stamp(b), &b.run_id)));
        let mut latest = after;
        let mut reports = Vec::new();
        for record in runs.iter().filter(|record| self.reports_run(record)) {
            let Some(automation) = automations.iter().find(|automation| automation.id == record.automation_id) else { continue };
            if !self.reports_automation(automation) {
                continue;
            }
            latest = latest.max(Self::stamp(record));
            if Self::report_wanted(automation, record) {
                let mut item = Self::report_item(automation, record, &Self::report_summary(record));
                for (key, text) in [("final_message", &record.final_message), ("error", &record.error), ("skip_reason", &record.skip_reason)] {
                    item[key] = json!(text.as_deref().map(Self::bounded_field));
                }
                reports.push(item);
            }
        }
        reply(200, json!({ "reports": reports, "latest": latest }))
    }

    fn sidecar_reads(&self, id: &str) -> bool {
        self.broken_sidecar(id).is_none()
    }

    /// The refusal of a change while the sidecar, which names the owner and the settings, cannot be read.
    fn broken_sidecar(&self, id: &str) -> Option<ApiResponse> {
        let why = match std::fs::read_to_string(self.store.sidecar_toml_path(id)) {
            Ok(text) => Sidecar::parse(&text).err()?.to_string(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(err) => err.to_string(),
        };
        Some(error(409, format!("ragon.toml is invalid; fix the file first: {why}")))
    }

    /// One page for a messenger bridge. `after`, `latest` and each report's `cursor` are places in the
    /// store's report index, so older runs are not read. `head` is the newest place: a bridge that looks
    /// for the first time starts there (`bootstrap_latest`).
    fn bridge_reports(&self, after: i64) -> ApiResponse {
        // The store's own words may hold text of a run.
        let unverified = || error(503, "the automation reports could not be verified");
        let Ok(page) = self.store.report_page(after) else { return unverified() };
        let mut automations: HashMap<&str, Option<LoadedAutomation>> = HashMap::new();
        let mut reports = Vec::new();
        let mut latest = page.latest;
        let (mut passed, mut size) = (after, 0);
        for (cursor, record) in page.runs.iter().filter(|(_, record)| self.reports_run(record)) {
            let automation = match automations.entry(&record.automation_id) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => new.insert(match self.store.load(&record.automation_id) {
                    // Its settings say whether a messenger may have it; unread, they say nothing.
                    Ok(automation) if automation.validation_error.is_some() && !self.sidecar_reads(&automation.id) => return unverified(),
                    Ok(automation) => Some(automation),
                    Err(AutomationError::NotFound(_)) => None,
                    Err(_) => return unverified(),
                }),
            };
            if let Some(automation) = automation
                && self.reports_automation(automation)
                && automation.sidecar.effective_bridge()
                && Self::report_wanted(automation, record)
            {
                let mut item = Self::report_item(automation, record, &Self::bridge_summary(record));
                item["cursor"] = json!(cursor);
                size += item.to_string().len() + 1;
                if size > REPORT_PAGE_BYTES && !reports.is_empty() {
                    latest = passed;
                    break;
                }
                reports.push(item);
            }
            passed = *cursor;
        }
        let mut body = json!({ "reports": reports, "latest": latest });
        if after == 0 {
            body["bootstrap_latest"] = json!(page.head);
        }
        reply(200, body)
    }
}

fn night_history_ms(parsed: &Value, wanted_status: Option<&str>) -> Option<i64> {
    let history = parsed.get("history")?.as_array()?;
    let iter: Box<dyn Iterator<Item = &Value>> = if wanted_status.is_some() {
        Box::new(history.iter())
    } else {
        Box::new(history.iter().rev())
    };
    for entry in iter {
        if let Some(wanted) = wanted_status
            && entry.get("status").and_then(Value::as_str) != Some(wanted)
        {
            continue;
        }
        if let Some(at) = entry.get("at").and_then(Value::as_str)
            && let Some(ms) = parse_iso_ms(at)
        {
            return Some(ms);
        }
    }
    None
}

fn parse_iso_ms(raw: &str) -> Option<i64> {
    let s = raw.trim().as_bytes();
    if s.len() < 19 || s[4] != b'-' || s[7] != b'-' || (s[10] != b'T' && s[10] != b't' && s[10] != b' ') || s[13] != b':' || s[16] != b':' {
        return None;
    }
    let dec = |slice: &[u8]| std::str::from_utf8(slice).ok()?.parse::<i64>().ok();
    let year = dec(&s[0..4])?;
    let month = dec(&s[5..7])?;
    let day = dec(&s[8..10])?;
    let hour = dec(&s[11..13])?;
    let minute = dec(&s[14..16])?;
    let second = dec(&s[17..19])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }
    let mut idx = 19;
    let mut frac_ms = 0i64;
    if idx < s.len() && s[idx] == b'.' {
        idx += 1;
        let start = idx;
        while idx < s.len() && s[idx].is_ascii_digit() {
            idx += 1;
        }
        let digits = &s[start..idx];
        let mut mul = 100i64;
        for &b in digits.iter().take(3) {
            frac_ms += i64::from(b - b'0') * mul;
            mul /= 10;
        }
    }
    let offset_sec = if idx == s.len() || ((s[idx] == b'Z' || s[idx] == b'z') && idx + 1 == s.len()) {
        0i64
    } else if s[idx] == b'+' || s[idx] == b'-' {
        let sign = if s[idx] == b'+' { 1i64 } else { -1i64 };
        let tz = &s[idx + 1..];
        let (oh, om) = if tz.len() == 5 && tz[2] == b':' {
            (dec(&tz[0..2])?, dec(&tz[3..5])?)
        } else if tz.len() == 4 {
            (dec(&tz[0..2])?, dec(&tz[2..4])?)
        } else if tz.len() == 2 {
            (dec(&tz[0..2])?, 0)
        } else {
            return None;
        };
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let utc_secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_sec;
    Some(utc_secs * 1000 + frac_ms)
}

fn night_session_from_logs(night_dir: &Path, task_id: &str, chosen: Option<u64>) -> Option<String> {
    let logs = night_dir.join("logs");
    let mut paths = Vec::new();
    if let Some(c) = chosen {
        paths.push(logs.join(format!("{task_id}-a{c}.jsonl")));
    }
    paths.push(logs.join(format!("{task_id}.jsonl")));
    for path in paths {
        let Ok(raw) = std::fs::read_to_string(&path) else { continue };
        for line in raw.lines() {
            if !line.contains("thread.started") {
                continue;
            }
            if let Ok(event) = serde_json::from_str::<Value>(line)
                && event.get("type").and_then(Value::as_str) == Some("thread.started")
                && let Some(tid) = event.get("thread_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            {
                return Some(tid.to_owned());
            }
        }
    }
    None
}

fn night_last_message_from_logs(night_dir: &Path, task_id: &str, chosen: Option<u64>) -> Option<String> {
    let logs = night_dir.join("logs");
    let mut paths = Vec::new();
    if let Some(c) = chosen {
        paths.push(logs.join(format!("{task_id}-a{c}.last.txt")));
    }
    paths.push(logs.join(format!("{task_id}.last.txt")));
    for path in paths {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn cap_diff_bytes(bytes: &[u8]) -> String {
    if bytes.len() <= DIFF_LIMIT_BYTES {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut text = String::from_utf8_lossy(&bytes[..DIFF_LIMIT_BYTES]).into_owned();
    text.push_str("\n[cut at 512 KB]");
    text
}

fn git_long(dir: &Path, args: &[&str]) -> Result<Output, String> {
    ragon_safegit::command(dir, args).and_then(|cmd| ragon_safegit::run(cmd, GIT_LONG_TIMEOUT)).map_err(|err| err.to_string())
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    ragon_safegit::output(dir, args).is_ok_and(|out| out.status.success())
}

fn git_trimmed(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = ragon_safegit::output(dir, args).map_err(|err| err.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn git_toplevel(dir: &Path) -> Option<PathBuf> {
    let top = git_trimmed(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    (!top.is_empty()).then(|| PathBuf::from(top))
}

fn read_git_metadata(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 64 * 1024 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn replace_gitfile(path: &Path, original: &str, updated: &str) -> std::io::Result<()> {
    let seq = NEXT_GIT_INDEX.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("ragon-link-{}-{seq}", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
    let written = file.write_all(updated.as_bytes()).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| {
        if read_git_metadata(path).as_deref() == Some(original) {
            std::fs::rename(&temp, path)
        } else {
            Ok(())
        }
    });
    let _ = std::fs::remove_file(temp);
    result
}

fn git_worktrees(wt: &Path) -> Option<Vec<PathBuf>> {
    let out = ragon_safegit::output(wt, &["worktree", "list", "--porcelain", "-z"]).ok()?;
    let (out, record_separator, field_separator) = if out.status.success() {
        (out, "\0\0", '\0')
    } else {
        // Git before 2.36 only supports newline-delimited porcelain.
        let out = ragon_safegit::output(wt, &["worktree", "list", "--porcelain"]).ok()?;
        if !out.status.success() {
            return None;
        }
        (out, "\n\n", '\n')
    };
    String::from_utf8_lossy(&out.stdout)
        .split_terminator(record_separator)
        .map(|record| {
            let (header, _) = record.split_once(field_separator)?;
            let path = PathBuf::from(header.strip_prefix("worktree ")?);
            path.is_absolute().then_some(path)
        })
        .collect()
}

fn main_worktree_of(wt: &Path) -> Option<PathBuf> {
    git_worktrees(wt)?.into_iter().next()
}

fn remove_worktree_folder(wt: &Path) -> std::io::Result<()> {
    let path = std::fs::canonicalize(wt)?;
    let link = wt.join(".git");
    let metadata = std::fs::symlink_metadata(&link)?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return Err(std::io::Error::other("invalid linked worktree Git file"));
    }
    let contents = std::fs::read(&link)?;
    if let Err(err) = std::fs::remove_dir_all(wt) {
        // A recursive delete can remove the Git file before hitting an occupied file. Restore
        // the backlink for the next identity check, without replacing an existing entry.
        if std::fs::canonicalize(wt).ok().as_ref() == Some(&path) {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&link) {
                Ok(mut file) => file.write_all(&contents)?,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err),
            }
        }
        return Err(err);
    }
    Ok(())
}

fn remove_worktree_entry(root: &Path, wt: &Path) -> bool {
    // Git finds a missing folder by its real path only. Twice --force for a locked entry.
    let path = crate::host::canonicalize_existing_prefix(wt);
    let gone = crate::host::git_path(&path);
    git_long(root, &["worktree", "remove", "--force", &gone]).is_ok_and(|o| o.status.success())
        || git_long(root, &["worktree", "remove", "--force", "--force", &gone]).is_ok_and(|o| o.status.success())
        || git_worktrees(root).is_some_and(|paths| paths.iter().skip(1).all(|p| crate::host::canonicalize_existing_prefix(p) != path))
}

/// A failed delete may leave a partly removed checkout. Keep its original snapshot and retain
/// any distinct state captured by a later attempt under a separate ref.
fn keep_discard_snapshot(root: &Path, reference: &str, commit: &str) -> Result<String, String> {
    if let Ok(earlier) = git_trimmed(root, &["rev-parse", "--verify", "--quiet", reference]) {
        if earlier != commit {
            let retry = format!("{reference}-retry-{commit}");
            git_trimmed(root, &["update-ref", &retry, commit])?;
        }
        return Ok(earlier);
    }
    git_trimmed(root, &["update-ref", reference, commit, ""])?;
    Ok(commit.to_owned())
}

/// Keeps the tip of the branch of a run whose folder is gone, without moving a snapshot an earlier
/// discard wrote before it could not delete the branch. Answers what `reference` names then.
fn keep_branch_tip(root: &Path, reference: &str, tip: &str) -> Result<String, String> {
    let resolve = |name: &str| git_trimmed(root, &["rev-parse", "--verify", "--quiet", name]).ok();
    let Some(earlier) = resolve(reference) else {
        git_trimmed(root, &["update-ref", reference, tip])?;
        return Ok(tip.to_string());
    };
    if !git_ok(root, &["merge-base", "--is-ancestor", tip, &earlier]) {
        // The branch moved since: its tip gets the first free name of its own.
        let mut name = format!("{reference}-branch");
        let mut number = 1;
        while resolve(&name).is_some_and(|kept| kept != tip) {
            number += 1;
            name = format!("{reference}-branch-{number}");
        }
        git_trimmed(root, &["update-ref", &name, tip])?;
    }
    Ok(earlier)
}

/// A bare store without HEAD is invisible to Git, and ignored files are left out of the snapshot.
fn damaged_bare_repository(root: &Path) -> std::io::Result<Option<PathBuf>> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let (mut head, mut refs, mut objects) = (false, false, false);
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            // A disk that ignores case may list these names in any case.
            head |= name.eq_ignore_ascii_case("HEAD");
            if entry.file_type()?.is_dir() {
                refs |= name.eq_ignore_ascii_case("refs");
                objects |= name.eq_ignore_ascii_case("objects");
                pending.push(entry.path());
            }
        }
        if dir != root && refs && objects && !head && has_git_objects(&dir)? {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// Whether the `objects` folder of `dir`, in any case, holds a pack or a loose object.
/// A link does not count: only the link goes with `dir`, not the store it points to.
fn has_git_objects(dir: &Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().eq_ignore_ascii_case("objects") && entry.file_type()?.is_dir() && holds_objects(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn holds_objects(objects: &Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(objects)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        let is_pack_dir = name.eq_ignore_ascii_case(b"pack");
        if !is_pack_dir && !(name.len() == 2 && name.iter().all(u8::is_ascii_hexdigit)) {
            continue;
        }
        for object in std::fs::read_dir(entry.path())? {
            let object = object?;
            let name = object.file_name().to_ascii_lowercase();
            let name = name.as_encoded_bytes();
            let looks_like_object = if is_pack_dir {
                name.starts_with(b"pack-") && name.ends_with(b".pack")
            } else {
                matches!(name.len(), 38 | 62) && name.iter().all(u8::is_ascii_hexdigit)
            };
            if looks_like_object && object.file_type()?.is_file() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn worktree_tree(wt: &Path) -> Result<(String, String, String), String> {
    let wt_head = git_trimmed(wt, &["rev-parse", "HEAD"])?;
    let head_tree = git_trimmed(wt, &["rev-parse", "HEAD^{tree}"])?;
    let git_dir = git_trimmed(wt, &["rev-parse", "--path-format=absolute", "--git-dir"])?;
    let seq = NEXT_GIT_INDEX.fetch_add(1, Ordering::Relaxed);
    let index_path = PathBuf::from(git_dir).join(format!("ragon-auto-index-{}-{seq}.idx", std::process::id()));

    struct Guard(PathBuf);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _guard = Guard(index_path.clone());

    let run_idx = |args: &[&str]| -> Result<Output, String> {
        let mut cmd = ragon_safegit::command(wt, args).map_err(|e| e.to_string())?;
        cmd.env("GIT_INDEX_FILE", &index_path);
        ragon_safegit::run(cmd, GIT_LONG_TIMEOUT).map_err(|e| e.to_string())
    };
    let rt = run_idx(&["read-tree", "HEAD"])?;
    if !rt.status.success() {
        return Err(String::from_utf8_lossy(&rt.stderr).trim().to_owned());
    }
    let add = run_idx(&["add", "-A"])?;
    if !add.status.success() {
        return Err(String::from_utf8_lossy(&add.stderr).trim().to_owned());
    }
    let wt_out = run_idx(&["write-tree"])?;
    if !wt_out.status.success() {
        return Err(String::from_utf8_lossy(&wt_out.stderr).trim().to_owned());
    }
    let tree = String::from_utf8_lossy(&wt_out.stdout).trim().to_owned();
    Ok((wt_head, head_tree, tree))
}

/// The first folder in the worktree, or in the git data that is removed with it, that belongs to
/// another repository: a clone, a submodule that was checked out, or files in the folder of one that
/// was not. Answers its name and where it is. `tree` is the snapshot's. The desktop app's check (`nestedWork` in worktree.ts, tracker
/// #4773) also lets a clone go when a repository on this machine has all its commits; this one does not.
fn nested_repository(wt: &Path, tree: &str) -> Result<Option<(String, PathBuf)>, String> {
    let listed = git_long(wt, &["ls-tree", "-r", "-d", "-z", "--full-tree", tree])?;
    if !listed.status.success() {
        return Err(String::from_utf8_lossy(&listed.stderr).trim().to_owned());
    }
    for line in listed.stdout.split(|byte| *byte == 0).filter(|line| line.starts_with(b"160000 ")) {
        let Some(tab) = line.iter().position(|byte| *byte == b'\t') else { continue };
        let link = wt.join(git_path(&line[tab + 1..])?);
        let held = match std::fs::symlink_metadata(&link) {
            Ok(meta) if meta.is_dir() => entries(&link)?.next().is_some(),
            Ok(_) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => return Err(format!("{}: {err}", link.display())),
        };
        if held {
            return Ok(Some((shown(&link, wt), link)));
        }
    }
    let git_dir = PathBuf::from(git_trimmed(wt, &["rev-parse", "--path-format=absolute", "--git-dir"])?);
    // Where the worktree's own submodules keep their commits, also after `git submodule deinit`.
    let modules = git_dir.join("modules");
    // Git does not recognise a damaged store, nor one whose names have another case on a disk that
    // tells them apart; its objects are somebody's commits all the same.
    let is_store = |dir: &Path| Ok(is_git_dir(dir)? || has_git_objects(dir).map_err(|err| format!("{}: {err}", dir.display()))?);
    if let Some(found) = repository_under(wt, is_store)? {
        return Ok(Some((shown(&found, wt), found)));
    }
    match std::fs::symlink_metadata(&modules) {
        Ok(_) => Ok(repository_under(&modules, |_| Ok(true))?.map(|found| (shown(&found, &modules), found))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{}: {err}", modules.display())),
    }
}

/// A path as git wrote it, byte for byte; an error where the system has no such name.
fn git_path(bytes: &[u8]) -> Result<PathBuf, String> {
    #[cfg(unix)]
    return Ok(PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes)));
    #[cfg(not(unix))]
    std::str::from_utf8(bytes).map(PathBuf::from).map_err(|_| format!("{} is not UTF-8", String::from_utf8_lossy(bytes)))
}

/// Whether git takes the folder itself for a repository's data (HEAD, objects and refs, each of its kind).
fn is_git_dir(dir: &Path) -> Result<bool, String> {
    let parent = dir.parent().unwrap_or(dir);
    let mut cmd = ragon_safegit::command(parent, &["rev-parse", "--resolve-git-dir"]).map_err(|err| err.to_string())?;
    cmd.arg(dir);
    let out = ragon_safegit::run(cmd, GIT_LONG_TIMEOUT).map_err(|err| err.to_string())?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(128) => Ok(false),
        _ => Err(format!("{}: git rev-parse ended with {}", dir.display(), out.status)),
    }
}

fn shown(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

fn entries(dir: &Path) -> Result<std::fs::ReadDir, String> {
    std::fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))
}

/// The first folder below `root` that is a repository, with a work tree or bare. Links are not followed.
/// `is_bare` has the last word on a folder with the names of a bare one: in a worktree ordinary files may
/// have them, in git's own `modules` folder nothing else does, so there a damaged one counts too.
fn repository_under(root: &Path, is_bare: impl Fn(&Path) -> Result<bool, String>) -> Result<Option<PathBuf>, String> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let (mut dot_git, mut head, mut refs, mut objects) = (false, false, false, false);
        for entry in entries(&dir)? {
            let entry = entry.map_err(|err| format!("{}: {err}", dir.display()))?;
            let name = entry.file_name();
            // The file systems of Windows and macOS find these names under any case.
            dot_git |= name.eq_ignore_ascii_case(".git");
            head |= name.eq_ignore_ascii_case("HEAD");
            refs |= name.eq_ignore_ascii_case("refs");
            objects |= name.eq_ignore_ascii_case("objects");
            if entry.file_type().map_err(|err| format!("{}: {err}", entry.path().display()))?.is_dir() {
                pending.push(entry.path());
            }
        }
        if dir != root && (dot_git || (objects && (head || refs) && is_bare(&dir)?)) {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

fn git_commit_tree(wt: &Path, tree: &str, parent: &str, message: &str) -> Result<String, String> {
    let mut cmd = ragon_safegit::command(wt, &["commit-tree", tree, "-p", parent, "-m", message]).map_err(|e| e.to_string())?;
    cmd.env("GIT_AUTHOR_NAME", "Ragon")
        .env("GIT_AUTHOR_EMAIL", "ragon@localhost")
        .env("GIT_COMMITTER_NAME", "Ragon")
        .env("GIT_COMMITTER_EMAIL", "ragon@localhost");
    let out = ragon_safegit::run(cmd, GIT_LONG_TIMEOUT).map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Refuse paths that an unindexed working-tree patch cannot safely transfer.
/// Check both input trees and the destination's current attributes without changing its index.
pub fn check_unindexed_apply(dir: &Path, from: &str, to: &str) -> Result<(), String> {
    let changes = git_long(dir, &["diff", "--raw", "-z", "--no-renames", "--ignore-submodules=none", from, to, "--"])?;
    if !changes.status.success() {
        return Err("Could not check the changed paths.".to_owned());
    }
    let mut fields = changes.stdout.strip_suffix(&[0]).unwrap_or(&changes.stdout).split(|byte| *byte == 0);
    let mut paths = Vec::new();
    while let Some(header) = fields.next().filter(|header| !header.is_empty()) {
        let path = fields.next().ok_or("Could not read the changed paths.")?;
        let mut modes = header.strip_prefix(b":").ok_or("Could not read the changed modes.")?.split(|byte| *byte == b' ');
        if modes.by_ref().take(2).any(|mode| mode == b"160000") {
            return Err(format!("Submodule {:?} cannot be transferred by Apply.", String::from_utf8_lossy(path)));
        }
        paths.extend_from_slice(path);
        paths.push(0);
    }
    if paths.is_empty() {
        return Ok(());
    }

    let private = tempfile::tempdir().map_err(|error| error.to_string())?;
    let index = private.path().join("index");
    for tree in [None, Some(from), Some(to)] {
        let mut args = vec!["check-attr", "-z", "--stdin", "filter"];
        if let Some(tree) = tree {
            let mut read = ragon_safegit::command(dir, &["read-tree", tree]).map_err(|error| error.to_string())?;
            read.env("GIT_INDEX_FILE", &index);
            if !ragon_safegit::run(read, GIT_LONG_TIMEOUT).is_ok_and(|output| output.status.success()) {
                return Err("Could not read the Git attributes from the source trees.".to_owned());
            }
            args.insert(1, "--cached");
        }
        let mut check = ragon_safegit::command(dir, &args).map_err(|error| error.to_string())?;
        if tree.is_some() {
            check.env("GIT_INDEX_FILE", &index);
        }
        let attributes = git_with_stdin_command(check, &paths)?;
        if !attributes.status.success() {
            return Err("Could not check the Git attributes of changed paths.".to_owned());
        }
        let fields: Vec<_> = attributes.stdout.split(|byte| *byte == 0).collect();
        if let Some([path, _, _]) = fields.chunks_exact(3).find(|parts| parts[2] == b"lfs") {
            return Err(format!("Git LFS path {:?} cannot be transferred by Apply.", String::from_utf8_lossy(path)));
        }
    }
    Ok(())
}

fn git_with_stdin(dir: &Path, args: &[&str], input: &[u8]) -> Result<Output, String> {
    let cmd = ragon_safegit::command(dir, args).map_err(|e| e.to_string())?;
    git_with_stdin_command(cmd, input)
}

fn git_with_stdin_command(mut cmd: std::process::Command, input: &[u8]) -> Result<Output, String> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let payload = input.to_vec();
    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        })
    });
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + GIT_LONG_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(w) = writer {
                let _ = w.join();
            }
            let _ = (out.join(), err.join());
            return Err("git apply timed out".to_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if let Some(w) = writer {
        let _ = w.join();
    }
    Ok(Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// A full object id (SHA-1 or SHA-256), never anything that git could read as an option.
/// A branch Night Shift manages: `night/<name>` in `git check-ref-format` shape (never `-`-leading,
/// no `..`, `@{`, control characters or ref-special characters, no empty, dotted or `.lock` parts).
fn is_night_branch(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("night/") else { return false };
    if s.len() > 200 || rest.is_empty() || s.ends_with('.') || s.contains("..") || s.contains("@{") {
        return false;
    }
    if s.bytes().any(|b| b <= b' ' || b == 0x7f || b"~^:?*[\\".contains(&b)) {
        return false;
    }
    rest.split('/').all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

fn is_object_id(s: &str) -> bool {
    (40..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
