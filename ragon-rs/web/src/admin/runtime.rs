//! Production startup for local Admin actions, local/member jobs, and the signed member hop.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::hop::{self, Hop};
use super::jobs::{BUNDLE_CAP, BundleDownload, BundleError};

use super::{
    Boxed, ChoicesError, DurableReceipt, Fleet, JobBoard, JobError, LogChunk, NodeInfo, Receipt, RunAnswer,
    RunRequest, Runner,
};
use crate::policy::AdminCatalogue;
use crate::server::Server;

const RESPONSE_CAP: u64 = 8 * 1024 * 1024;
const LOG_RESPONSE_CAP: u64 = 16 * 1024 * 1024;
const CONTROL_CAP: u64 = 8192;
const SIGN_TIMEOUT: Duration = Duration::from_secs(10);
const ACTION_TIMEOUT: Duration = Duration::from_secs(90);
/// How many requests of one kind (reads, or changes) members are sent at a time.
const MEMBER_PLACES: usize = 4;
/// How long a request to a member waits for a place before it is refused as busy.
const PLACE_WAIT: Duration = Duration::from_secs(10);
const NO_SOURCE_REASON: &str = "This node was installed without the source tree.";

/// One of `places`, waited for at most `PLACE_WAIT`.
async fn place(places: &Arc<Semaphore>) -> Option<OwnedSemaphorePermit> {
    tokio::time::timeout(PLACE_WAIT, places.clone().acquire_owned()).await.ok()?.ok()
}

fn is_developer_action(action: &str) -> bool {
    matches!(action, "audit.egress" | "codex.build" | "codex.test" | "desktop.build")
        || action.starts_with("swe-bench.")
}

fn allows_runtime_root(action: &str, root: &str) -> bool {
    root == "none"
        || action == "host.setup"
        || matches!(
            action,
            "host.root-helper.install" | "host.root-helper.remove" | "update.full"
        )
}

/// Fleet files from older releases recorded the node's name before it had a paired account.
fn imported_placeholder(record: &Value, id: &str) -> bool {
    crate::policy::admin_node_id(id)
        && record["node"] == id
        && record["imported"] == true
        && record["name"].as_str().is_some_and(|name| !name.is_empty())
        && record.as_object().is_some_and(|fields| {
            fields.keys().all(|key| {
                matches!(key.as_str(), "node" | "name" | "address" | "imported" | "unconfirmed")
            })
        })
}

fn member_has_developer_source(action: &str, summary_result: &Value) -> bool {
    if summary_result.get("ok").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let Some(sources) = summary_result
        .pointer("/fields/sources")
        .and_then(Value::as_object)
    else {
        return false;
    };
    let key = if action == "desktop.build" { "desktop" } else { "codex" };
    sources.get(key).and_then(Value::as_bool) == Some(true)
}

fn process_home(is_windows: bool) -> Option<PathBuf> {
    if is_windows {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

/// Whether `program` is a `ragon-admin.exe` with an `advisor-runtime` beside it: the Advisor's
/// (scripts/package_windows_advisor.py). Windows reads names without regard to case.
fn is_advisor_program(program: &Path) -> bool {
    program.file_name().is_some_and(|name| name.eq_ignore_ascii_case("ragon-admin.exe"))
        && program.with_file_name("advisor-runtime").is_dir()
}

/// The `name` in `dir`, if it may serve Admin mode. On Windows the Advisor's program, or a link to it, may
/// not: its Python runner is made for Linux nodes, so it serves the command line only.
fn admin_program_in(dir: &Path, name: &str, is_windows: bool) -> Option<PathBuf> {
    let candidate = Some(dir.join(name)).filter(|candidate| candidate.is_file())?;
    let refused = is_windows
        && (is_advisor_program(&candidate) || candidate.canonicalize().is_ok_and(|file| is_advisor_program(&file)));
    (!refused).then_some(candidate)
}

/// The `ragon-admin` to run. One that the user named is that file or an error with its name: another
/// installation never stands in for it.
pub(super) fn resolve_admin_executable_for(
    home: &Path,
    launcher: &Path,
    env_override: Option<&OsStr>,
    path_env: Option<&OsStr>,
    is_windows: bool,
) -> std::io::Result<PathBuf> {
    resolve_admin_executable_on(home, launcher, env_override, path_env, is_windows, cfg!(target_os = "macos"))
}

fn resolve_admin_executable_on(
    home: &Path,
    launcher: &Path,
    env_override: Option<&OsStr>,
    path_env: Option<&OsStr>,
    is_windows: bool,
    is_macos: bool,
) -> std::io::Result<PathBuf> {
    if let Some(raw) = env_override.filter(|v| !v.is_empty()) {
        let explicit = ragon_safegit::programs::chosen(raw, Path::new("."))?;
        if !explicit.is_file() {
            let why = format!("RAGON_ADMIN_BIN names {}, which is no file", raw.to_string_lossy());
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, why));
        }
        return Ok(explicit);
    }
    let names: &[&str] = if is_windows {
        &["ragon-admin.exe", "ragon-admin.cmd", "ragon-admin"]
    } else {
        &["ragon-admin"]
    };
    let mut dirs: Vec<PathBuf> = vec![home.join(".local/bin")];
    if is_windows {
        dirs.extend([
            home.join(".local/share/dreamference/venv/Scripts"),
            home.join("AppData/Local/dreamference/venv/Scripts"),
            home.join("AppData/Local/Ragon/venv/Scripts"),
            home.join("AppData/Local/Programs/dreamference/Scripts"),
            home.join(".local/share/dreamference/venv/bin"),
        ]);
    } else {
        dirs.extend([
            home.join(".local/share/dreamference/venv/bin"),
            home.join("Library/Application Support/dreamference/venv/bin"),
            home.join("Library/Application Support/Ragon/venv/bin"),
        ]);
    }
    if let Some(parent) = launcher.parent().filter(|p| !p.as_os_str().is_empty()) {
        dirs.push(parent.to_path_buf());
        if is_windows {
            dirs.push(parent.join("Scripts"));
        } else {
            dirs.push(parent.join("bin"));
        }
    }
    for dir in &dirs {
        for name in names {
            if let Some(candidate) = admin_program_in(dir, name, is_windows) {
                return Ok(candidate);
            }
        }
    }
    if let Some(raw_path) = path_env.filter(|v| !v.is_empty()) {
        let path_dirs: Vec<PathBuf> = if is_windows && !cfg!(windows) {
            raw_path
                .to_string_lossy()
                .split(';')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()
        } else {
            std::env::split_paths(raw_path).collect()
        };
        // An entry that names no full folder is read in the working folder, which may be a project.
        for dir in path_dirs.into_iter().filter(|dir| ragon_safegit::programs::is_full(dir) || (is_windows && !cfg!(windows))) {
            for name in names {
                if let Some(candidate) = admin_program_in(&dir, name, is_windows) {
                    return Ok(candidate);
                }
            }
        }
    }
    if supports_native_admin(home, is_windows, is_macos) && launcher.is_absolute() && launcher.is_file() {
        return Ok(launcher.to_path_buf());
    }
    let last = home.join(".local/bin").join(names[0]);
    // The search looked here too, so a file here is one that it refused: name a path below it, where no file can be.
    Ok(if is_windows && last.is_file() { last.join(names[0]) } else { last })
}

// A Mac node can run its own Admin protocol. A Mac client and Linux use ragon-admin.
fn supports_native_admin(home: &Path, is_windows: bool, is_macos: bool) -> bool {
    is_windows || (is_macos && (home == Path::new(ragon_supervisor::macos_launchd::NODE_HOME)
        || std::fs::read_to_string(home.join(".config/dreamference/node-id"))
            .is_ok_and(|id| crate::policy::admin_node_id(id.trim()))))
}

pub(crate) fn resolve_admin_executable(home: &Path, launcher: &Path) -> std::io::Result<PathBuf> {
    let is_windows = cfg!(windows);
    let use_ambient = process_home(is_windows).as_deref() == Some(home);
    let env_override = use_ambient
        .then(|| std::env::var_os("RAGON_ADMIN_BIN"))
        .flatten();
    let path_env = use_ambient.then(|| std::env::var_os("PATH")).flatten();
    resolve_admin_executable_for(
        home,
        launcher,
        env_override.as_deref(),
        path_env.as_deref(),
        is_windows,
    )
}

pub fn install(server: &Server, home: &Path) {
    install_for_platform(server, home, cfg!(windows));
}

fn install_for_platform(server: &Server, home: &Path, windows: bool) {
    let home_buf = home.to_path_buf();
    let launcher = server.config.launch.ragon.clone();
    let resolver_home = home_buf.clone();
    let resolver_launcher = launcher.clone();
    let resolver: super::warm_worker::ExecutableResolver =
        Arc::new(move || resolve_admin_executable(&resolver_home, &resolver_launcher));
    let read_worker = Arc::new(super::warm_worker::WarmReadWorker::with_resolver(
        home_buf.clone(),
        resolver.clone(),
        ACTION_TIMEOUT,
    ));
    let runtime = Arc::new(LocalRuntime {
        home: home_buf,
        windows,
        launcher,
        resolver,
        catalogue: server.policy.admin_actions.clone(),
        member_reads: Arc::new(Semaphore::new(MEMBER_PLACES)),
        member_changes: Arc::new(Semaphore::new(MEMBER_PLACES)),
        locks: server.admin.shared_state(),
        read_worker,
    });
    server.admin.jobs.set_board(runtime.clone());
    let reader = runtime.clone();
    server
        .admin
        .jobs
        .set_backup_command(Arc::new(move || reader.command()));
    let emergency: Arc<dyn super::emergency::Emergency> = match runtime.executable() {
        Ok(executable) if runtime.is_native_runner(&executable) => Arc::new(super::emergency::NoEmergency),
        Ok(executable) => Arc::new(super::emergency::AdminCommand { home: runtime.home.clone(), executable }),
        Err(error) => {
            eprintln!("Admin mode does not start ragon-admin: {error}");
            Arc::new(super::emergency::NoEmergency)
        }
    };
    server.admin.set_parts(move |parts| {
        parts.emergency = emergency;
        parts.fleet = runtime.clone();
        parts.runner = runtime;
    });
}

#[derive(Clone)]
struct LocalRuntime {
    home: PathBuf,
    windows: bool,
    launcher: PathBuf,
    resolver: super::warm_worker::ExecutableResolver,
    catalogue: AdminCatalogue,
    /// Places for reads of members. A page opens several at once, so changes have their own.
    member_reads: Arc<Semaphore>,
    /// Places for what an administrator starts, changes or cancels on a member.
    member_changes: Arc<Semaphore>,
    locks: Arc<Mutex<super::lock::State>>,
    read_worker: Arc<super::warm_worker::WarmReadWorker>,
}

impl Fleet for LocalRuntime {
    fn local_node_id(&self) -> Option<String> {
        self.local_node().map(|node| node.id)
    }

    fn requires_node_identity(&self) -> bool {
        self.windows
    }

    fn serves_primary(&self) -> bool {
        super::messages::LogDir::role_advertisement(&self.config())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes).ok())
            .is_some_and(|settings| Self::primary_role(&settings))
    }

    fn nodes(&self) -> Vec<NodeInfo> {
        let Some(local) = self.local_node() else {
            return Vec::new();
        };
        let mut nodes = Vec::new();
        if self.is_primary() {
            if let Ok(records) = std::fs::read_dir(self.config().join("nodes")) {
                for entry in records.filter_map(Result::ok) {
                    let path = entry.path();
                    let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                        continue;
                    };
                    if id != local.id
                        && path.extension().is_some_and(|ext| ext == "json")
                        && crate::policy::admin_node_id(id)
                    {
                        if let Some(node) = self.member(id) {
                            nodes.push(node);
                        }
                    }
                }
            }
        }
        nodes.push(local);
        nodes.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        nodes
    }

    fn reviewed_node(&self, id: &str) -> Option<NodeInfo> {
        let local = self.local_node()?;
        if local.id == id {
            self.role_settings().ok()?;
            Some(local)
        } else if self.primary()? == local.id {
            self.member(id)
        } else {
            None
        }
    }

    fn complete_nodes(&self) -> Option<Vec<NodeInfo>> {
        let local = self.local_node()?;
        if self.primary()? != local.id {
            return None;
        }
        let mut nodes = Vec::new();
        for entry in std::fs::read_dir(self.config().join("nodes")).ok()? {
            let path = entry.ok()?.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let id = path.file_stem()?.to_str()?;
            if id == local.id {
                return None;
            }
            // Not a node of the fleet, and no reason to call the fleet incomplete.
            if read_json(&path).is_some_and(|record| {
                crate::policy::unpaired_record(&record) || imported_placeholder(&record, id)
            }) {
                continue;
            }
            nodes.push(self.member(id)?);
        }
        nodes.push(local);
        Some(nodes)
    }

    fn primary(&self) -> Option<String> {
        let local = self.local_node()?;
        let settings = self.role_settings().ok()?;
        let Some(settings) = settings else {
            return Some(local.id);
        };
        if let Some(primary) = settings.get("primary")
            && !primary.is_null()
        {
            return primary
                .as_str()
                .filter(|id| crate::policy::admin_node_id(id))
                .map(str::to_owned);
        }
        settings
            .get("auth")
            .is_none_or(|auth| auth.is_null() || auth == "primary")
            .then_some(local.id)
    }

    fn tagged_nodes(&self, tag: &str, _fallback: &Path) -> Option<Vec<String>> {
        super::ask_actions::read_tagged_nodes(
            &super::ask_actions::fleet_tags_path(&self.home),
            tag,
        )
    }

    fn rollback_nodes(&self, target: &str) -> Option<Vec<String>> {
        if self.local_node()?.id != target {
            return None;
        }
        let path = self.home.join(".local/share/dreamference/admin/update-roll.json");
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(vec![target.into()]),
            Err(_) => return None,
        };
        let record: Value = serde_json::from_slice(&bytes).ok()?;
        let nodes = record.get("nodes")?.as_array()?;
        if nodes.is_empty() {
            return Some(vec![target.into()]);
        }
        nodes.iter().rev().map(|value| value.as_str().map(str::to_owned)).collect()
    }

    fn node_revision(&self, node: &NodeInfo) -> Option<String> {
        let member_raw = if self.local_node()?.id == node.id {
            String::new()
        } else {
            std::fs::read_to_string(self.config().join("nodes").join(format!("{}.json", node.id))).ok()?
        };
        let tags = super::ask_actions::node_tags_in(
            &super::ask_actions::fleet_tags_path(&self.home),
            &node.id,
        )?;
        Some(crate::auth::sha256_hex(&json!([node.id, node.name, member_raw, tags]).to_string()))
    }
}

impl Runner for LocalRuntime {
    fn availability(&self, node: String) -> Boxed<Option<Value>> {
        let runtime = self.clone();
        Box::pin(async move {
            if runtime.ready().ok()?.id != node {
                return None;
            }
            let payload = json!({"op": "availability"});
            let result = match runtime.read_worker.query(&payload, RESPONSE_CAP).await {
                Ok(answer) => answer,
                Err(super::warm_worker::WarmError::LegacyOneshot) => {
                    runtime.exec_json(payload, RESPONSE_CAP).await.ok()?
                }
                Err(_) => return None,
            };
            (result["ok"] == true).then(|| result["fields"]["actions"].clone())
        })
    }

    fn read_choices(&self, node: String, list: String, admin: (String, String)) -> Boxed<Result<Option<Vec<String>>, ChoicesError>> {
        let runtime = self.clone();
        Box::pin(async move {
            let unread = || ChoicesError::Failed(super::text::say(super::text::NOT_READY, &[]));
            let result = if runtime.ready().map_err(|_| unread())?.id == node {
                let payload = json!({"op": "choices", "list": list});
                match runtime.read_worker.query(&payload, RESPONSE_CAP).await {
                    Ok(answer) => answer,
                    Err(super::warm_worker::WarmError::LegacyOneshot) => {
                        runtime.exec_json(payload, RESPONSE_CAP).await.map_err(|_| unread())?
                    }
                    Err(_) => return Err(unread()),
                }
            } else {
                runtime.member_choices(node, list, admin).await?
            };
            let items = result["fields"]["items"].as_array().filter(|_| result["ok"] == true);
            let Some(items) = items else {
                let said = result["summary"].as_str().filter(|text| !text.trim().is_empty());
                return Err(said.map_or_else(unread, |text| ChoicesError::Failed(text.to_owned())));
            };
            // One row without its value, and what the node offers is not known.
            let values: Option<Vec<String>> = items.iter().map(|item| item["id"].as_str().map(str::to_owned)).collect();
            values.map(Some).ok_or_else(unread)
        })
    }

    fn local_receipt(&self, request: &RunRequest) -> Boxed<Option<String>> {
        let runtime = self.clone();
        let request = request.clone();
        Box::pin(async move {
            match runtime.recover_receipt(&request, None).await {
                Receipt::Job(job) => Some(job),
                Receipt::Miss | Receipt::IntentChanged => None,
            }
        })
    }

    fn checked_receipt(&self, request: &RunRequest) -> Boxed<Receipt> {
        let runtime = self.clone();
        let request = request.clone();
        Box::pin(async move { runtime.recover_receipt(&request, None).await })
    }

    fn durable_receipt(&self, request: &RunRequest) -> Boxed<DurableReceipt> {
        let runtime = self.clone();
        let request = request.clone();
        Box::pin(async move { runtime.recover_durable_receipt(&request).await })
    }

    fn reconcile_cached_job(&self, request: &RunRequest, job: &str) -> Boxed<Result<(), ()>> {
        let runtime = self.clone();
        let request = request.clone();
        let job = job.to_owned();
        Box::pin(async move {
            let root = runtime.catalogue.effective(&request.action, &request.inputs).root;
            if !allows_runtime_root(&request.action, &root) {
                return Err(());
            }
            match runtime.recover_receipt(&request, Some(&job)).await {
                Receipt::Job(_) => Ok(()),
                Receipt::Miss | Receipt::IntentChanged => Err(()),
            }
        })
    }

    fn allow_inline(&self, request: &RunRequest) -> Boxed<Result<(), String>> {
        let runtime = self.clone();
        let request = request.clone();
        Box::pin(async move {
            let local = runtime
                .ready()
                .map_err(|_| "Could not read the primary's job receipts.".to_string())?;
            let mut local_check = request;
            local_check.node = local.id;
            runtime.check_inline_key(&local_check, false).await.map_err(|refused| match refused {
                RunAnswer::Failed { reason } => reason,
                _ => INTENT_CHANGED_REASON.to_string(),
            })
        })
    }

    fn run(&self, mut request: RunRequest) -> Boxed<RunAnswer> {
        let runtime = self.clone();
        Box::pin(async move {
            let effective = runtime.catalogue.effective(&request.action, &request.inputs);
            // The ticket-issuing dispatcher must own §6.2 root-ticket actions; `host.setup` uses
            // only existing non-ticket helper verbs and root-helper manual actions display commands.
            if !allows_runtime_root(&request.action, &effective.root)
                || super::lock::group_wide(&request.action, &request.inputs)
            {
                return RunAnswer::Unavailable;
            }
            if matches!(request.action.as_str(), "cert.renew" | "cert.revoke") {
                let reason = super::CERT_LIFECYCLE_UNAVAILABLE_REASON;
                return RunAnswer::Done {
                    result: json!({
                        "ok": false,
                        "greyed": true,
                        "refused": "cert_lifecycle_unavailable",
                        "reason": reason,
                        "summary": reason,
                    }),
                };
            }
            if request.action == "diag.bundle"
                && request.inputs.get("node").and_then(Value::as_str) != Some(request.node.as_str())
            {
                return RunAnswer::Failed {
                    reason: "Target node does not match the support bundle input.".into(),
                };
            }
            let self_demote = request.action == "node.user.demote"
                && request.inputs.get("name").and_then(Value::as_str) == Some(request.admin_name.as_str());
            if request.job && !(effective.long || effective.cuts || self_demote) {
                return RunAnswer::Unavailable;
            }
            let Some(local) = runtime.local_node() else {
                return RunAnswer::Unavailable;
            };
            if super::is_accounts_action(&request.action) {
                if !runtime.owns_local() || runtime.primary().as_deref() != Some(local.id.as_str()) {
                    return RunAnswer::Unavailable;
                }
                request.node = local.id.clone();
            }
            if request.node == local.id {
                if !runtime.owns_local() {
                    return RunAnswer::Unavailable;
                }
                if !request.job
                    && let Err(refused) = runtime.check_inline_key(&request, false).await
                {
                    return refused;
                }
                return if request.job {
                    runtime.local_job(request).await
                } else {
                    runtime.short_action(request).await
                };
            }
            if !runtime.is_primary() {
                return RunAnswer::Unavailable;
            }
            let places = if request.job || request.risk != "read" { &runtime.member_changes } else { &runtime.member_reads };
            let Some(_place) = place(places).await else {
                return RunAnswer::Busy;
            };
            if is_developer_action(&request.action) {
                let probe_runtime = Arc::new(runtime.clone());
                let names_runtime = probe_runtime.clone();
                let probe = Hop {
                    signer: probe_runtime.clone(),
                    clock: probe_runtime.clone(),
                    resolver: probe_runtime.clone(),
                    transport: probe_runtime,
                    ticket: None,
                    names: Arc::new(move |id| {
                        names_runtime
                            .member(id)
                            .map_or_else(|| id.into(), |node| node.name)
                    }),
                }
                .run(RunRequest {
                    node: request.node.clone(),
                    action: "dashboard.summary".into(),
                    inputs: json!({}),
                    risk: "read".into(),
                    job: false,
                    step_up: false,
                    request_key: String::new(),
                    admin_id: request.admin_id.clone(),
                    admin_name: request.admin_name.clone(),
                })
                .await;
                match probe {
                    RunAnswer::Done { result }
                        if member_has_developer_source(&request.action, &result) => {}
                    RunAnswer::Done { .. } => {
                        return RunAnswer::Done {
                            result: json!({
                                "ok": false,
                                "refused": "no_source",
                                "summary": NO_SOURCE_REASON,
                            }),
                        };
                    }
                    RunAnswer::Failed { reason }
                        if reason.contains("update it") || reason.contains("no_source") =>
                    {
                        return RunAnswer::Done {
                            result: json!({
                                "ok": false,
                                "refused": "no_source",
                                "summary": NO_SOURCE_REASON,
                            }),
                        };
                    }
                    RunAnswer::Failed { reason } => return RunAnswer::Failed { reason },
                    RunAnswer::Unavailable | RunAnswer::Busy | RunAnswer::Started { .. } => {
                        return RunAnswer::Unavailable;
                    }
                }
            }
            // The request's destination is committed on the primary before anything is sent: a
            // request already bound to this member's job is settled here (its index entry bound
            // again), and one bound or reserved for another node or action (or for a job when
            // this request is inline) reaches no member.
            if request.job {
                match runtime.request_receipt(&request, "job.reserve").await {
                    Ok(Some(job)) => {
                        return match runtime.record_member_start(&request, &job, "job.repair").await {
                            Ok(()) => RunAnswer::Started { job, member: true },
                            Err(_) => RunAnswer::Failed { reason: "Could not record the member job on the primary.".into() },
                        };
                    }
                    Ok(None) => {}
                    Err(ReceiptError::IntentChanged) => return intent_changed_answer(),
                    Err(ReceiptError::Unreadable) => return RunAnswer::Failed { reason: "Could not read the primary's job receipts.".into() },
                }
            } else if let Err(refused) = runtime.check_inline_key(&request, request.risk != "read").await {
                return refused;
            }
            let hop_runtime = Arc::new(runtime.clone());
            let names_runtime = hop_runtime.clone();
            let answer = Hop {
                signer: hop_runtime.clone(),
                clock: hop_runtime.clone(),
                resolver: hop_runtime.clone(),
                transport: hop_runtime,
                ticket: None,
                names: Arc::new(move |id| {
                    names_runtime
                        .member(id)
                        .map_or_else(|| id.into(), |node| node.name)
                }),
            }
            .run(request.clone())
            .await;
            // The member committed the request's receipt before it started the unit, so a retry of
            // this request after a failure here recovers the same job and binds it then.
            if let RunAnswer::Started { ref job, member: true } = answer
                && runtime.record_member_start(&request, job, "job.index").await.is_err()
            {
                return RunAnswer::Failed { reason: "Could not record the member job on the primary.".into() };
            }
            answer
        })
    }
}

impl JobBoard for LocalRuntime {
    fn tracks_member_jobs(&self) -> bool {
        self.is_primary()
    }

    fn list(&self, node: Option<&str>) -> Boxed<Result<Vec<Value>, JobError>> {
        let runtime = self.clone();
        let wanted_node = node.map(str::to_owned);
        Box::pin(async move { runtime.board_list(wanted_node.as_deref()).await })
    }

    fn job(&self, id: &str) -> Boxed<Result<Value, JobError>> {
        let runtime = self.clone();
        let id = id.to_owned();
        Box::pin(async move { runtime.board_job(&id).await })
    }

    fn allow_cancel(&self, request_key: &str) -> Boxed<Result<(), JobError>> {
        let runtime = self.clone();
        let key = request_key.to_owned();
        Box::pin(async move {
            runtime.ready()?;
            let payload = json!({ "op": "job.claimed", "requestKey": key });
            let answer = runtime.exec_json(payload, CONTROL_CAP).await.map_err(|_| JobError::Unreadable)?;
            match (answer["ok"].as_bool(), answer["claimed"].as_bool()) {
                (Some(true), Some(false)) => Ok(()),
                (Some(true), Some(true)) => Err(JobError::Refused(super::text::say(super::text::NONCE_USED, &[]))),
                _ => Err(JobError::Unreadable),
            }
        })
    }

    fn cancel(&self, node: &str, id: &str, by_id: &str, by_name: &str) -> Boxed<Result<Value, JobError>> {
        let runtime = self.clone();
        let (node, id, by_id, by_name) = (node.to_owned(), id.to_owned(), by_id.to_owned(), by_name.to_owned());
        Box::pin(async move { runtime.board_cancel(&node, &id, &by_id, &by_name).await })
    }

    fn log(&self, node: &str, id: &str, from: usize) -> Boxed<Result<LogChunk, JobError>> {
        let runtime = self.clone();
        let id = id.to_owned();
        let node = node.to_owned();
        Box::pin(async move { runtime.board_log(&node, id.as_str(), from).await })
    }

    fn bundle(
        &self,
        node: Option<&str>,
        id: &str,
        caller_id: &str,
        caller_name: &str,
    ) -> Boxed<Result<BundleDownload, BundleError>> {
        let runtime = self.clone();
        let wanted_node = node.map(str::to_owned);
        let id = id.to_owned();
        let caller_id = caller_id.to_owned();
        let caller_name = caller_name.to_owned();
        Box::pin(async move {
            runtime
                .board_bundle(wanted_node.as_deref(), &id, &caller_id, &caller_name)
                .await
        })
    }
}

impl LocalRuntime {
    /// A paired member's own `choices` answer, over the signed hop that carries its reads.
    async fn member_choices(&self, node: String, list: String, (admin_id, admin_name): (String, String)) -> Result<Value, ChoicesError> {
        if !self.is_primary() {
            return Err(ChoicesError::Failed(super::text::say(super::text::NOT_READY, &[])));
        }
        let Some(_place) = place(&self.member_reads).await else {
            return Err(ChoicesError::Busy);
        };
        let runtime = Arc::new(self.clone());
        let names_runtime = runtime.clone();
        let answer = Hop {
            signer: runtime.clone(),
            clock: runtime.clone(),
            resolver: runtime.clone(),
            transport: runtime,
            ticket: None,
            names: Arc::new(move |id| names_runtime.member(id).map_or_else(|| id.into(), |node| node.name)),
        }
        .run(RunRequest {
            node, action: "choices".into(), inputs: json!({ "list": list }), risk: "read".into(), job: false,
            step_up: false, request_key: String::new(), admin_id, admin_name,
        })
        .await;
        match answer {
            RunAnswer::Done { result } => Ok(result),
            RunAnswer::Failed { reason } => Err(ChoicesError::Failed(reason)),
            RunAnswer::Busy => Err(ChoicesError::Busy),
            RunAnswer::Started { .. } | RunAnswer::Unavailable => {
                Err(ChoicesError::Failed(super::text::say(super::text::NOT_READY, &[])))
            }
        }
    }

    fn config(&self) -> PathBuf {
        self.home.join(".config/dreamference")
    }

    fn advertisement(&self) -> Value {
        read_json(&self.config().join("node-advertise.json")).unwrap_or(Value::Null)
    }

    fn role_settings(&self) -> Result<Option<serde_json::Map<String, Value>>, ()> {
        let path = self.config().join("node-advertise.json");
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(()),
        };
        match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(map)) => Ok(Some(map)),
            _ => Err(()),
        }
    }

    fn owns_local(&self) -> bool {
        let Ok(settings) = self.role_settings() else {
            return false;
        };
        let Some(settings) = settings else {
            return true;
        };
        settings.get("primary").is_none_or(Value::is_null)
            && settings
                .get("auth")
                .is_none_or(|auth| auth.is_null() || auth == "primary")
    }

    fn is_primary(&self) -> bool {
        let Ok(Some(settings)) = self.role_settings() else {
            return false;
        };
        Self::primary_role(&settings)
    }

    fn primary_role(settings: &serde_json::Map<String, Value>) -> bool {
        settings.get("auth").and_then(Value::as_str) == Some("primary")
            && settings.get("primary").is_none_or(Value::is_null)
    }

    fn local_node(&self) -> Option<NodeInfo> {
        let id = std::fs::read_to_string(crate::cli::admin_node_id_file(&self.home)).ok()?;
        let id = id.trim();
        if !crate::policy::admin_node_id(id) {
            return None;
        }
        let settings = self.advertisement();
        let name = settings["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        Some(NodeInfo {
            id: id.into(),
            name: name.into(),
        })
    }

    fn member(&self, id: &str) -> Option<NodeInfo> {
        if !crate::policy::admin_node_id(id) {
            return None;
        }
        let record = read_json(&self.config().join("nodes").join(format!("{id}.json")))?;
        if crate::policy::unpaired_record(&record) || record["node"] != id || record["user"].as_str().is_none_or(str::is_empty) {
            return None;
        }
        let name = record["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        Some(NodeInfo {
            id: id.into(),
            name: name.into(),
        })
    }

    fn executable(&self) -> std::io::Result<PathBuf> {
        (self.resolver)()
    }

    fn is_native_runner(&self, executable: &Path) -> bool {
        executable == self.launcher
            && supports_native_admin(&self.home, cfg!(windows), cfg!(target_os = "macos"))
    }

    async fn control(&self, payload: Value) -> Result<Value, ()> {
        let executable = self.executable().map_err(|_| ())?;
        if self.is_native_runner(&executable) {
            return Err(());
        }
        let mut child = self
            .command_of(executable)
            .map_err(|_| ())?
            .args(["node", "admin-hop"])
            .spawn()
            .map_err(|_| ())?;
        let output = collect(&mut child, &payload.to_string(), CONTROL_CAP).await?;
        // The resolver can emit its normal progress before its machine-readable last line.
        serde_json::from_str(output.lines().last().ok_or(())?).map_err(|_| ())
    }

    /// The local `admin-exec` runner, ready to start.
    fn command(&self) -> std::io::Result<Command> {
        self.command_of(self.executable()?)
    }

    fn command_of(&self, program: impl AsRef<OsStr>) -> std::io::Result<Command> {
        let mut command = Command::from(ragon_safegit::programs::given(program)?.into_program()?);
        command
            .current_dir(&self.home)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok(command)
    }

    fn finish_short_result(result: Value) -> RunAnswer {
        if result["ok"] == false && result["refused"] == "ownership" {
            let reason = result["summary"]
                .as_str()
                .filter(|summary| !summary.trim().is_empty())
                .unwrap_or("Could not read the primary's job receipts.")
                .to_string();
            return RunAnswer::Failed { reason };
        }
        RunAnswer::Done { result }
    }

    async fn short_action(&self, request: RunRequest) -> RunAnswer {
        let warm_eligible = super::warm_worker::is_warm_read(&self.catalogue, &request);
        let mut payload = json!({
            "action": request.action,
            "inputs": request.inputs,
            "admin": { "id": request.admin_id, "username": request.admin_name },
        });
        if !request.request_key.is_empty() {
            payload["requestKey"] = json!(request.request_key);
        }
        if request.step_up {
            payload["stepUp"] = json!(true);
        }
        if warm_eligible {
            match self.read_worker.query(&payload, RESPONSE_CAP).await {
                Ok(result) => return Self::finish_short_result(result),
                Err(super::warm_worker::WarmError::LegacyOneshot) => {}
                Err(super::warm_worker::WarmError::Unavailable) => return RunAnswer::Unavailable,
                Err(super::warm_worker::WarmError::Failed) => {
                    return RunAnswer::Done {
                        result: json!({ "ok": false, "summary": "The node did not confirm the action's result." }),
                    };
                }
            }
        }
        let payload = payload.to_string();
        let Ok(mut child) = self.command().and_then(|mut command| command.arg("admin-exec").spawn()) else {
            return RunAnswer::Unavailable;
        };
        let collect = async {
            let output = collect(&mut child, &payload, RESPONSE_CAP).await?;
            let result: Value = serde_json::from_str(&output).map_err(|_| ())?;
            result["ok"].as_bool().ok_or(())?;
            Ok::<_, ()>(result)
        };
        match tokio::time::timeout(ACTION_TIMEOUT, collect).await {
            Ok(Ok(result)) => Self::finish_short_result(result),
            _ => {
                // A child that started may already have applied the action. Keep the nonce answer, and do
                // not let a change pass for a refusal: the page then keeps what it cannot know.
                let mut result = json!({ "ok": false, "summary": "The node did not confirm the action's result." });
                if request.risk != "read" {
                    result["refused"] = json!("outcome_unconfirmed");
                }
                RunAnswer::Done { result }
            }
        }
    }

    async fn local_job(&self, request: RunRequest) -> RunAnswer {
        let mut payload = json!({
            "op": "job.start",
            "node": request.node,
            "action": request.action,
            "inputs": request.inputs,
            "requestKey": request.request_key,
            "admin": { "id": request.admin_id, "username": request.admin_name },
        });
        if request.step_up {
            payload["stepUp"] = json!(true);
        }
        let result = self.exec_json(payload, RESPONSE_CAP).await;
        if let Ok(ref reply) = result
            && let Some(job) = super::jobs::started_job(reply, &request.node, &request.action)
        {
            return RunAnswer::Started { job, member: false };
        }
        // No answer, a malformed one, or a start whose identities conflict: only the durable
        // receipt says which job (if any) this request started; the reply's id is never taken.
        let result = match result {
            Ok(reply) if reply["ok"] == false => reply,
            _ => return match self.checked_receipt(&request).await {
                Receipt::Job(job) => RunAnswer::Started { job, member: false },
                Receipt::IntentChanged => intent_changed_answer(),
                Receipt::Miss => RunAnswer::Unavailable,
            },
        };
        if result["refused"] == "no_source" || super::hop::answers_as_refused(&result) {
            return RunAnswer::Done { result };
        }
        if result["greyed"] == true
            && result["reason"]
                .as_str()
                .is_some_and(|reason| !reason.trim().is_empty())
        {
            return RunAnswer::Done { result };
        }
        let reason = result["summary"]
            .as_str()
            .filter(|summary| !summary.trim().is_empty())
            .unwrap_or("The action was refused.")
            .to_string();
        RunAnswer::Failed { reason }
    }

    async fn exec_json(&self, payload: Value, cap: u64) -> Result<Value, ()> {
        let mut child = self
            .command()
            .map_err(|_| ())?
            .arg("admin-exec")
            .spawn()
            .map_err(|_| ())?;
        let text = tokio::time::timeout(
            ACTION_TIMEOUT,
            collect(&mut child, &payload.to_string(), cap),
        )
        .await
        .map_err(|_| ())??;
        serde_json::from_str(text.trim()).map_err(|_| ())
    }

    fn ready(&self) -> Result<NodeInfo, JobError> {
        let local = self.local_node().ok_or(JobError::Unavailable)?;
        if !self.owns_local() || !self.executable().is_ok_and(|admin| admin.is_file()) {
            return Err(JobError::Unavailable);
        }
        Ok(local)
    }

    fn note_settled(&self, entry: &Value) {
        if entry
            .get("state")
            .and_then(Value::as_str)
            .is_some_and(super::jobs::ended)
            && let (Some(node), Some(id)) = (
                entry.get("node").and_then(Value::as_str),
                entry.get("id").and_then(Value::as_str),
            )
        {
            self.locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .release_job(node, id);
        }
    }

    /// With `claim`, for a member's change, the primary also records the request ID as used by
    /// this inline call: the member keeps the answer, and the primary's cancel and job paths
    /// must know the ID is taken.
    async fn check_inline_key(&self, request: &RunRequest, claim: bool) -> Result<(), RunAnswer> {
        if request.request_key.is_empty() {
            return Ok(());
        }
        let payload = json!({
            "op": "job.receipt",
            "node": request.node,
            "action": request.action,
            "requestKey": request.request_key,
            "inline": true,
        });
        let mut payload = payload;
        if claim {
            payload["claim"] = json!(true);
            payload["inputs"] = request.inputs.clone();
        }
        let reply = if super::warm_worker::is_warm_read(&self.catalogue, request) {
            match self.read_worker.query(&payload, CONTROL_CAP).await {
                Ok(answer) => Ok(answer),
                Err(super::warm_worker::WarmError::LegacyOneshot) => {
                    self.exec_json(payload, CONTROL_CAP).await
                }
                Err(_) => Err(()),
            }
        } else {
            self.exec_json(payload, CONTROL_CAP).await
        };
        if reply.as_ref().is_ok_and(|answer| answer["refused"] == "intent_changed") {
            return Err(intent_changed_answer());
        }
        match reply.and_then(|answer| receipt_job(&answer, &request.node, &request.action)) {
            Ok(None) => Ok(()),
            Ok(Some(_)) | Err(()) => Err(RunAnswer::Failed { reason: "Could not read the primary's job receipts.".into() }),
        }
    }

    /// The job the primary's receipt binds this request to (`op` is `job.receipt` to read it,
    /// `job.reserve` to commit the request's node and action first when it has none). None when
    /// it binds none: the helper's `{"ok": true, "node": <node>, "job": null}`, the `job` field
    /// present. An error when the store cannot be read, or binds or reserves the request for
    /// another node or action, or the answer has any other shape.
    async fn request_receipt(&self, request: &RunRequest, op: &str) -> Result<Option<String>, ReceiptError> {
        // The inputs let the receipt store refuse a retried request id that asks for something else.
        let payload = json!({ "op": op, "node": request.node, "action": request.action, "inputs": request.inputs, "requestKey": request.request_key });
        let answer = self.exec_json(payload, CONTROL_CAP).await.map_err(|()| ReceiptError::Unreadable)?;
        if answer["refused"] == "intent_changed" {
            return Err(ReceiptError::IntentChanged);
        }
        receipt_job(&answer, &request.node, &request.action).map_err(|()| ReceiptError::Unreadable)
    }

    /// Finds the caller's durable job while surfacing `intent_changed` / `ownership` conflicts.
    async fn recover_durable_receipt(&self, request: &RunRequest) -> DurableReceipt {
        let Ok(local) = self.ready() else {
            return DurableReceipt::None;
        };
        let own = local.id == request.node;
        if !own && !(self.is_primary() && self.member(&request.node).is_some()) {
            return DurableReceipt::None;
        }
        let payload = json!({
            "op": "job.receipt",
            "node": request.node,
            "action": request.action,
            "inputs": request.inputs,
            "requestKey": request.request_key,
        });
        let Ok(answer) = self.exec_json(payload, CONTROL_CAP).await else {
            return DurableReceipt::None;
        };
        match classify_receipt_answer(&answer, &request.node, &request.action) {
            Ok(DurableReceipt::Replay(job)) => {
                if !own && self.record_member_start(request, &job, "job.repair").await.is_err() {
                    return DurableReceipt::None;
                }
                DurableReceipt::Replay(job)
            }
            Ok(other) => other,
            Err(()) => DurableReceipt::None,
        }
    }

    /// Finds the caller's durable job and restores its member index entry. A cached answer
    /// constrains the lookup to the job Web already acknowledged.
    async fn recover_receipt(&self, request: &RunRequest, expected: Option<&str>) -> Receipt {
        let Ok(local) = self.ready() else { return Receipt::Miss };
        let own = local.id == request.node;
        if !own && !(self.is_primary() && self.member(&request.node).is_some()) {
            return Receipt::Miss;
        }
        let job = match self.request_receipt(request, "job.receipt").await {
            Ok(Some(job)) => job,
            Err(ReceiptError::IntentChanged) => return Receipt::IntentChanged,
            Ok(None) | Err(ReceiptError::Unreadable) => return Receipt::Miss,
        };
        if expected.is_some_and(|id| id != job) {
            return Receipt::Miss;
        }
        if !own && self.record_member_start(request, &job, "job.repair").await.is_err() {
            return Receipt::Miss;
        }
        Receipt::Job(job)
    }

    /// Binds a member start in the primary's index with the request's receipt, in one claim: an
    /// existing entry (a recovered start) is kept as it is, and the receipt lets the same request
    /// find the job before its step-up after a restart of `ragon web`.
    async fn record_member_start(&self, request: &RunRequest, job: &str, op: &str) -> Result<(), JobError> {
        let entry = json!({
            "id": job,
            "node": request.node,
            "action": request.action,
            "admin": { "id": request.admin_id, "username": request.admin_name },
            "started": super::audit::stamp(hop::Clock::now(self)),
            "ended": Value::Null,
            "state": "queued",
        });
        let payload = json!({ "op": op, "record": entry, "requestKey": request.request_key });
        let answer = self.exec_json(payload, CONTROL_CAP).await.map_err(|_| JobError::Unavailable)?;
        if answer["ok"] != true
            || answer["entry"]["node"] != entry["node"]
            || answer["entry"]["id"] != entry["id"]
            || answer["entry"]["action"] != entry["action"]
            || starter_id(&answer["entry"]) != Some(request.admin_id.as_str())
        {
            return Err(JobError::Unreadable);
        }
        Ok(())
    }

    async fn refresh_member(&self, record: &Value) -> Result<Value, JobError> {
        let mut clean = scrub_job_record(record.clone());
        let saved_log = clean.as_object_mut().and_then(|map| map.remove("log"));
        let payload = json!({ "op": "job.index", "record": clean, "refresh": true });
        let answer = self.exec_json(payload, CONTROL_CAP).await.map_err(|_| JobError::Unavailable)?;
        let entry = &answer["entry"];
        let starter = starter_id(entry).ok_or(JobError::Unreadable)?;
        let action = entry["action"].as_str().filter(|s| !s.trim().is_empty()).ok_or(JobError::Unreadable)?;
        if answer["ok"] != true || entry["node"] != clean["node"] || entry["id"] != clean["id"]
            || clean.get("action").is_some_and(|given| given != action)
            || clean["admin"].get("id").is_some_and(|id| id != starter)
        {
            return Err(JobError::Unreadable);
        }
        clean["action"] = entry["action"].clone();
        clean["admin"] = entry["admin"].clone();
        if let Some(log) = saved_log
            && let Some(map) = clean.as_object_mut()
        {
            map.insert("log".to_string(), log);
        }
        Ok(clean)
    }

    async fn call_member(
        &self,
        address: &str,
        operation: &str,
        envelope: &str,
        cap: u64,
    ) -> Result<String, ()> {
        let command = serde_json::from_str::<Vec<String>>(address).map_err(|_| ())?;
        let (program, args) = command.split_first().ok_or(())?;
        let mut child = self
            .command_of(program)
            .map_err(|_| ())?
            .args(args)
            .arg(operation)
            .spawn()
            .map_err(|_| ())?;
        let payload = format!("{envelope}\n");
        tokio::time::timeout(ACTION_TIMEOUT, collect(&mut child, &payload, cap))
            .await
            .map_err(|_| ())?
    }

    async fn member_job_op(
        &self,
        node: &str,
        verb: &str,
        job_id: &str,
        inputs: Value,
        admin: Option<(&str, &str)>,
        cap: u64,
    ) -> Result<Value, JobError> {
        self.member_job_call(node, verb, job_id, inputs, admin, cap)
            .await
            .map_err(MemberFailure::into_job_error)
    }

    /// One signed `admin-job` call to a member, telling an unreachable member (no address, or
    /// no reply line from the hop) apart from a reply it did send that refuses or is invalid.
    async fn member_job_call(
        &self,
        node: &str,
        verb: &str,
        job_id: &str,
        inputs: Value,
        admin: Option<(&str, &str)>,
        cap: u64,
    ) -> Result<Value, MemberFailure> {
        if !self.is_primary() || self.member(node).is_none() {
            return Err(MemberFailure::Reply(JobError::Unreadable));
        }
        let _place = if verb == "cancel" {
            place(&self.member_changes).await.ok_or_else(|| {
                MemberFailure::Reply(JobError::Refused(super::text::say(super::text::MEMBER_BUSY, &[])))
            })?
        } else {
            self.member_reads
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| MemberFailure::Reply(JobError::Unreadable))?
        };
        let Some(address) = hop::Resolver::resolve(self, node)
            .await
            .map_err(|_| MemberFailure::Unreachable)?
        else {
            return Err(MemberFailure::Unreachable);
        };
        let op = format!("admin-job.{verb}");
        let (sub, name) = admin.unwrap_or(("", ""));
        let now = hop::Clock::now(self);
        let claims = json!({
            "iss": hop::ISSUER,
            "sub": sub,
            "name": name,
            "op": op,
            "node": node,
            "act": op,
            "ih": hop::inputs_hash(&op, &inputs),
            "th": "",
            "nonce": hop::fresh_nonce(),
            "iat": now,
            "exp": now + hop::ENVELOPE_LIFE,
        });
        let token = hop::Signer::sign(self, claims)
            .await
            .ok_or(MemberFailure::Reply(JobError::Unreadable))?;
        let mut envelope = json!({
            "token": token,
            "action": op,
            "inputs": inputs,
            "ticket": "",
        });
        if let Some((id, username)) = admin {
            envelope["admin"] = json!({ "id": id, "username": username });
        }
        let line = self
            .call_member(
                &address,
                &format!("admin-job {verb} {job_id}"),
                &envelope.to_string(),
                cap,
            )
            .await
            .map_err(|_| MemberFailure::Unreachable)?;
        let reply: Value = serde_json::from_str(line.trim())
            .map_err(|_| MemberFailure::Reply(JobError::Unreadable))?;
        if reply["ok"] == true {
            return Ok(reply);
        }
        Err(MemberFailure::Reply(match reply["refused"].as_str() {
            Some("no_job") => JobError::Missing,
            Some("cancel") => {
                let summary = reply["summary"]
                    .as_str()
                    .unwrap_or("This job cannot be cancelled.");
                if summary.contains("no such job") {
                    JobError::Missing
                } else {
                    JobError::Refused(summary.to_string())
                }
            }
            _ => JobError::Unreadable,
        }))
    }

    /// Marks one job of an unreachable member `unknown` in the primary's index (§4.5, §5.4) and
    /// answers that job's row as it stands under the index lock: an open job shows `unknown`,
    /// and a job settled since the caller's snapshot keeps its terminal state.
    async fn mark_member_unknown(&self, node: &str, id: &str) -> Result<Value, JobError> {
        let reply = self.exec_json(json!({ "op": "job.unknown", "node": node, "job": id }), CONTROL_CAP)
            .await.map_err(|_| JobError::Unavailable)?;
        if reply["ok"] != true {
            return Err(if reply["refused"] == "no_job" { JobError::Missing } else { JobError::Unreadable });
        }
        let entry = &reply["entry"];
        if reply["node"] != node || reply["job"] != id || !valid_index_row(entry) || !valid_job_record(entry, node, id) {
            return Err(JobError::Unreadable);
        }
        let mut row = index_projection(entry);
        match entry["state"].as_str() {
            Some("queued" | "running") if entry["unknown"] == true => row["state"] = json!("unknown"),
            Some("done" | "failed" | "cancelled" | "interrupted") => {}
            _ => return Err(JobError::Unreadable),
        }
        Ok(row)
    }

    async fn board_list(&self, node: Option<&str>) -> Result<Vec<Value>, JobError> {
        let local = self.ready()?;
        let answer = self.exec_json(json!({ "op": "job.list", "node": node }), RESPONSE_CAP)
            .await.map_err(|_| JobError::Unavailable)?;
        if answer["ok"] != true {
            return Err(JobError::Unreadable);
        }
        let mut entries = answer["jobs"].as_array().cloned().ok_or(JobError::Unreadable)?;
        // Every returned row, the primary's own included and completed ones too, names a valid
        // job id, its node and a complete starter before anything is projected.
        let mut ids = std::collections::HashSet::new();
        for entry in &entries {
            if !valid_index_row(entry) || !ids.insert(entry["id"].as_str()) {
                return Err(JobError::Unreadable);
            }
        }
        if self.is_primary() {
            for entry in &mut entries {
                let (Some(entry_node), Some(entry_id)) = (
                    entry.get("node").and_then(Value::as_str).map(str::to_owned),
                    entry.get("id").and_then(Value::as_str).map(str::to_owned),
                ) else {
                    continue;
                };
                if entry_node == local.id {
                    continue;
                }
                let state = entry.get("state").and_then(Value::as_str).unwrap_or("unknown");
                if !matches!(state, "queued" | "running" | "unknown") {
                    continue;
                }
                match self
                    .member_job_call(
                        &entry_node,
                        "status",
                        &entry_id,
                        json!({ "job": entry_id }),
                        None,
                        RESPONSE_CAP,
                    )
                    .await
                {
                    Ok(reply) if valid_job_record(&reply["record"], &entry_node, &entry_id) => {
                        let clean = self.refresh_member(&reply["record"]).await?;
                        *entry = index_projection(&clean);
                    }
                    // A reply the member did send, naming another job or node, refusing, or
                    // unreadable, fails the list closed: it never reaches `job.unknown`.
                    Ok(_) | Err(MemberFailure::Reply(_)) => return Err(JobError::Unreadable),
                    Err(MemberFailure::Unreachable) => {
                        *entry = self
                            .mark_member_unknown(&entry_node, &entry_id)
                            .await
                            .map_err(|error| if error == JobError::Missing { JobError::Unreadable } else { error })?;
                    }
                }
            }
        }
        for entry in &entries {
            self.note_settled(entry);
        }
        Ok(entries)
    }

    async fn board_job(&self, id: &str) -> Result<Value, JobError> {
        let local = self.ready()?;
        if !super::jobs::is_job_id(id) {
            return Err(JobError::Missing);
        }
        let target = match self
            .exec_json(json!({ "op": "job.status", "job": id }), RESPONSE_CAP)
            .await
        {
            Ok(answer) if answer["ok"] == true && answer["local"] == true => {
                if !valid_job_record(&answer["record"], &local.id, id) { return Err(JobError::Unreadable); }
                let record = scrub_job_record(answer["record"].clone());
                self.note_settled(&record);
                return Ok(record);
            }
            Ok(answer) if answer["ok"] == true => {
                let member = answer["memberNode"].as_str().filter(|node| *node != local.id)
                    .ok_or(JobError::Unreadable)?.to_owned();
                if answer["entry"]["action"] == "backup.now"
                    && answer["entry"]["unknown"] == true
                    && valid_index_row(&answer["entry"])
                    && answer["entry"]["node"] == member
                    && answer["entry"]["id"] == id
                    && matches!(answer["entry"]["state"].as_str(), Some("queued" | "running" | "unknown"))
                {
                    let mut entry = index_projection(&answer["entry"]);
                    entry["state"] = json!("unknown");
                    entry["unknown"] = json!(true);
                    return Ok(entry);
                }
                member
            }
            Ok(answer) if answer["refused"] == "no_job" => return Err(JobError::Missing),
            Ok(_) => return Err(JobError::Unreadable),
            Err(()) => return Err(JobError::Unavailable),
        };
        let reply = match self
            .member_job_call(&target, "status", id, json!({ "job": id }), None, RESPONSE_CAP)
            .await
        {
            Ok(reply) => reply,
            Err(MemberFailure::Reply(error)) => return Err(error),
            Err(MemberFailure::Unreachable) => {
                let row = self.mark_member_unknown(&target, id).await?;
                if row["state"] == "unknown" {
                    return Err(JobError::Unreadable);
                }
                self.note_settled(&row);
                return Ok(row);
            }
        };
        if !valid_job_record(&reply["record"], &target, id) {
            return Err(JobError::Unreadable);
        }
        let clean = self.refresh_member(&reply["record"]).await?;
        self.note_settled(&clean);
        Ok(clean)
    }

    async fn board_cancel(
        &self,
        owner: &str,
        id: &str,
        by_id: &str,
        by_name: &str,
    ) -> Result<Value, JobError> {
        let local = self.ready()?;
        if !super::jobs::is_job_id(id) {
            return Err(JobError::Missing);
        }
        let target = match self
            .exec_json(
                json!({
                    "op": "job.cancel",
                    "owner": owner,
                    "job": id,
                    "admin": { "id": by_id, "username": by_name },
                }),
                RESPONSE_CAP,
            )
            .await
        {
            Ok(answer) if answer["local"] == true && owner == local.id => {
                if answer["ok"] == true {
                    if !valid_job_record(&answer["record"], &local.id, id) { return Err(JobError::Unreadable); }
                    let record = scrub_job_record(answer["record"].clone());
                    self.note_settled(&record);
                    return Ok(record);
                }
                return match answer["refused"].as_str() {
                    Some("no_job") => Err(JobError::Missing),
                    _ => Err(JobError::Refused(
                        answer["summary"]
                            .as_str()
                            .unwrap_or("This job cannot be cancelled.")
                            .to_string(),
                    )),
                };
            }
            Ok(answer) if answer["ok"] == true => {
                answer["memberNode"].as_str().filter(|node| *node != local.id && *node == owner)
                    .ok_or(JobError::Unreadable)?.to_owned()
            }
            Ok(answer) if answer["refused"] == "no_job" => return Err(JobError::Missing),
            Ok(_) => return Err(JobError::Unreadable),
            Err(()) => return Err(JobError::Unavailable),
        };
        let reply = self
            .member_job_op(
                &target,
                "cancel",
                id,
                json!({ "job": id }),
                Some((by_id, by_name)),
                RESPONSE_CAP,
            )
            .await?;
        if !valid_job_record(&reply["record"], &target, id) {
            return Err(JobError::Unreadable);
        }
        let clean = self.refresh_member(&reply["record"]).await?;
        self.note_settled(&clean);
        Ok(clean)
    }

    async fn board_log(&self, owner: &str, id: &str, from: usize) -> Result<LogChunk, JobError> {
        let local = self.ready()?;
        if !super::jobs::is_job_id(id) {
            return Err(JobError::Missing);
        }
        let target = match self
            .exec_json(
                json!({ "op": "job.log", "owner": owner, "job": id, "from": from }),
                LOG_RESPONSE_CAP,
            )
            .await
        {
            Ok(answer) if answer["ok"] == true && answer["local"] == true && owner == local.id => {
                if answer["node"] != owner || answer["job"] != id { return Err(JobError::Unreadable); }
                let ended = answer["ended"].as_bool().unwrap_or(false);
                if ended {
                    self.locks
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .release_job(&local.id, id);
                }
                let lines = answer["lines"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                return Ok(LogChunk { lines, ended });
            }
            Ok(answer) if answer["ok"] == true => {
                answer["memberNode"].as_str().filter(|node| *node != local.id && *node == owner)
                    .ok_or(JobError::Unreadable)?.to_owned()
            }
            Ok(answer) if answer["refused"] == "no_job" => return Err(JobError::Missing),
            Ok(_) => return Err(JobError::Unreadable),
            Err(()) => return Err(JobError::Unavailable),
        };
        let status_reply = self
            .member_job_op(&target, "status", id, json!({ "job": id }), None, RESPONSE_CAP)
            .await?;
        if !valid_job_record(&status_reply["record"], &target, id) {
            return Err(JobError::Unreadable);
        }
        let clean = self.refresh_member(&status_reply["record"]).await?;
        self.note_settled(&clean);
        let ended = clean
            .get("state")
            .and_then(Value::as_str)
            .is_some_and(super::jobs::ended);
        let log_reply = self
            .member_job_op(
                &target,
                "log",
                id,
                json!({ "job": id, "offset": 0 }),
                None,
                LOG_RESPONSE_CAP,
            )
            .await?;
        if log_reply["node"] != target || log_reply["job"] != id {
            return Err(JobError::Unreadable);
        }
        let text = log_reply["text"].as_str().ok_or(JobError::Unreadable)?;
        let all: Vec<String> = text.lines().map(str::to_owned).collect();
        let start = if from <= all.len() { from } else { 0 };
        Ok(LogChunk {
            lines: all[start..].to_vec(),
            ended,
        })
    }

    async fn board_bundle(
        &self,
        node: Option<&str>,
        id: &str,
        caller_id: &str,
        caller_name: &str,
    ) -> Result<BundleDownload, BundleError> {
        let local = self.ready().map_err(|_| BundleError::Unavailable)?;
        if !super::jobs::is_job_id(id) {
            return Err(BundleError::Missing);
        }
        if node.is_some_and(|wanted| !is_node_id(wanted)) {
            return Err(BundleError::WrongNode);
        }
        let payload = json!({
            "op": "job.bundle",
            "job": id,
            "node": node,
            "admin": { "id": caller_id, "username": caller_name },
        });
        let answer = self
            .exec_json(payload, CONTROL_CAP)
            .await
            .map_err(|_| BundleError::Unavailable)?;
        if answer["ok"] != true {
            return Err(match answer["refused"].as_str() {
                Some("wrong_node") => BundleError::WrongNode,
                Some("unowned_job") => BundleError::Forbidden("unowned job"),
                Some("no_job" | "no_bundle") => BundleError::Missing,
                Some("not_ready") => BundleError::NotReady,
                Some("unavailable") => BundleError::Unavailable,
                _ => BundleError::Failed,
            });
        }
        if answer["local"] != true || answer["node"] != local.id || answer["job"] != id {
            return Err(BundleError::Failed);
        }
        let Some(expected_size) = answer["byteSize"]
            .as_u64()
            .and_then(|size| usize::try_from(size).ok())
            .filter(|size| *size > 0 && *size <= BUNDLE_CAP)
        else {
            return Err(BundleError::Failed);
        };
        let Some(expected_sha) = answer["sha256"]
            .as_str()
            .filter(|sha| sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            return Err(BundleError::Failed);
        };
        let file_name = answer["fileName"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("ragon-support-{}-{id}.tar.gz", local.id));
        let path = self
            .home
            .join(".local/state/dreamference/admin-jobs")
            .join(id)
            .join("bundle.tar.gz");
        let bytes = read_verified_bundle_file(&path, expected_size, expected_sha)?;
        Ok(BundleDownload {
            node: local.id,
            file_name,
            bytes,
        })
    }
}

fn read_verified_bundle_file(
    path: &Path,
    expected_size: usize,
    expected_sha: &str,
) -> Result<Vec<u8>, BundleError> {
    use std::io::Read;

    let sym = std::fs::symlink_metadata(path).map_err(|_| BundleError::Failed)?;
    if sym.file_type().is_symlink() || !sym.file_type().is_file() {
        return Err(BundleError::Failed);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|_| BundleError::Failed)?;
    let meta = file.metadata().map_err(|_| BundleError::Failed)?;
    if !meta.is_file() || meta.len() != expected_size as u64 {
        return Err(BundleError::Failed);
    }
    let mut bytes = Vec::with_capacity(expected_size);
    file.take((BUNDLE_CAP + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| BundleError::Failed)?;
    if bytes.len() != expected_size || !bytes.starts_with(&[0x1f, 0x8b]) {
        return Err(BundleError::Failed);
    }
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let actual_sha: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if !crate::auth::same_secret(&actual_sha, &expected_sha.to_ascii_lowercase()) {
        return Err(BundleError::Failed);
    }
    Ok(bytes)
}

fn classify_receipt_answer(answer: &Value, node: &str, action: &str) -> Result<DurableReceipt, ()> {
    if action.is_empty() || answer.get("record").is_some() {
        return Err(());
    }
    if answer["ok"] == false
        && matches!(answer["refused"].as_str(), Some("intent_changed" | "ownership"))
    {
        return Ok(DurableReceipt::Conflict);
    }
    if answer["ok"] != true {
        return Err(());
    }
    if answer["node"] != node {
        return Ok(DurableReceipt::Conflict);
    }
    match answer.get("job") {
        Some(Value::Null) if answer.get("action").map_or(true, |given| given == action) => {
            Ok(DurableReceipt::None)
        }
        Some(Value::String(job)) if super::jobs::is_job_id(job) => {
            if answer["action"] == action {
                Ok(DurableReceipt::Replay(job.clone()))
            } else {
                Ok(DurableReceipt::Conflict)
            }
        }
        Some(Value::Null) => Ok(DurableReceipt::Conflict),
        _ => Err(()),
    }
}

/// Why the receipt store gave no answer to go on.
enum ReceiptError {
    /// The request ID already names other inputs.
    IntentChanged,
    Unreadable,
}

fn intent_changed_answer() -> RunAnswer {
    RunAnswer::Done { result: json!({ "ok": false, "refused": "intent_changed", "summary": INTENT_CHANGED_REASON }) }
}

const INTENT_CHANGED_REASON: &str = "This request id was already used for different inputs.";

/// The job a `job.receipt` or `job.reserve` answer names for `node` and `action`: None for the
/// helper's miss, `{"ok": true, "node": <node>, "job": null}` with the `job` field present; the
/// job for a hit, `{"ok": true, "job": <id>, "node": <node>, "action": <action>}`. A refusal, a
/// record, another node or action, or an absent `job` is an error: nothing is dispatched then.
fn receipt_job(answer: &Value, node: &str, action: &str) -> Result<Option<String>, ()> {
    if action.is_empty() || answer["ok"] != true || answer["node"] != node || answer.get("record").is_some() {
        return Err(());
    }
    match answer.get("job") {
        Some(Value::Null) if answer.get("action").map_or(true, |given| given == action) => Ok(None),
        Some(Value::String(job)) if super::jobs::is_job_id(job) && answer["action"] == action => Ok(Some(job.clone())),
        _ => Err(()),
    }
}

fn starter_id(record: &Value) -> Option<&str> {
    let admin = &record["admin"];
    admin["username"].as_str().filter(|name| !name.trim().is_empty())?;
    admin["id"].as_str().filter(|id| !id.trim().is_empty())
}

/// Why a signed call to a member failed: no reply reached the primary, or the member's reply
/// refused or was invalid.
enum MemberFailure {
    Unreachable,
    Reply(JobError),
}

impl MemberFailure {
    fn into_job_error(self) -> JobError {
        match self {
            MemberFailure::Unreachable => JobError::Unreadable,
            MemberFailure::Reply(error) => error,
        }
    }
}

/// Whether `id` is a node id as the job store writes them (`NODE_ID` in `admin/jobs.py`).
fn is_node_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 128
        && bytes.next().is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Whether an index row names a valid job id, a valid node id and a complete starter.
fn valid_index_row(entry: &Value) -> bool {
    entry["id"].as_str().is_some_and(super::jobs::is_job_id)
        && entry["node"].as_str().is_some_and(is_node_id)
        && starter_id(entry).is_some()
}

fn valid_job_record(record: &Value, expected_node: &str, expected_id: &str) -> bool {
    record.is_object()
        && record.get("id").and_then(Value::as_str) == Some(expected_id)
        && record.get("node").and_then(Value::as_str) == Some(expected_node)
}

fn scrub_job_record(mut record: Value) -> Value {
    if let Some(result) = record.get_mut("result").and_then(Value::as_object_mut) {
        result.remove("once");
    }
    record
}

fn index_projection(record: &Value) -> Value {
    json!({
        "id": record.get("id").cloned().unwrap_or(Value::Null),
        "node": record.get("node").cloned().unwrap_or(Value::Null),
        "action": record.get("action").cloned().unwrap_or(Value::Null),
        "admin": record.get("admin").cloned().unwrap_or(Value::Null),
        "started": record.get("started").cloned().unwrap_or(Value::Null),
        "ended": record.get("ended").cloned().unwrap_or(Value::Null),
        "state": record.get("state").cloned().unwrap_or(Value::Null),
    })
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_reader(std::fs::File::open(path).ok()?).ok()
}

async fn collect(child: &mut Child, payload: &str, cap: u64) -> Result<String, ()> {
    let mut input = child.stdin.take().ok_or(())?;
    let stdout = child.stdout.take().ok_or(())?;
    let send = async {
        input.write_all(payload.as_bytes()).await.map_err(|_| ())?;
        drop(input);
        Ok::<_, ()>(())
    };
    let receive = async {
        let mut bytes = Vec::new();
        stdout
            .take(cap + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| ())?;
        if bytes.len() as u64 > cap {
            return Err(());
        }
        String::from_utf8(bytes).map_err(|_| ())
    };
    let (_, output) = tokio::try_join!(send, receive)?;
    if !child.wait().await.map_err(|_| ())?.success() {
        return Err(());
    }
    Ok(output)
}

impl hop::Clock for LocalRuntime {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    fn sleep(&self, duration: Duration) -> Boxed<()> {
        Box::pin(tokio::time::sleep(duration))
    }
}

impl hop::Signer for LocalRuntime {
    fn sign(&self, claims: Value) -> Boxed<Option<String>> {
        let runtime = self.clone();
        Box::pin(async move {
            let received = tokio::time::timeout(
                SIGN_TIMEOUT,
                runtime.control(json!({"op": "sign", "claims": claims})),
            )
            .await
            .ok()?
            .ok()?;
            received.as_str().map(str::to_owned)
        })
    }
}

impl hop::Resolver for LocalRuntime {
    fn resolve(&self, node: &str) -> Boxed<Result<Option<String>, ()>> {
        let node = node.to_string();
        let runtime = self.clone();
        Box::pin(async move {
            if runtime.member(&node).is_none() {
                return Err(());
            }
            let answer = runtime
                .control(json!({"op": "resolve", "node": node}))
                .await?;
            if answer.is_null() {
                return Ok(None);
            }
            if !answer.is_array() {
                return Err(());
            }
            Ok(Some(answer.to_string()))
        })
    }
}

impl hop::Transport for LocalRuntime {
    fn call(&self, address: &str, operation: &str, envelope: &str) -> Boxed<Result<String, ()>> {
        let command = serde_json::from_str::<Vec<String>>(address).map_err(|_| ());
        let operation = operation.to_string();
        let envelope = format!("{envelope}\n");
        let runtime = self.clone();
        Box::pin(async move {
            let command = command?;
            let (program, args) = command.split_first().ok_or(())?;
            let mut child = runtime
                .command_of(program)
                .map_err(|_| ())?
                .args(args)
                .arg(operation)
                .spawn()
                .map_err(|_| ())?;
            tokio::time::timeout(ACTION_TIMEOUT, collect(&mut child, &envelope, RESPONSE_CAP))
                .await
                .map_err(|_| ())?
        })
    }
}

#[cfg(test)]
#[tokio::test]
async fn windows_web_without_its_own_node_identity_explains_admin_entry() {
    use axum::body::{Body, to_bytes};
    use axum::extract::ConnectInfo;
    use axum::http::{Request, StatusCode, header};
    use tower::ServiceExt;

    let home = tempfile::tempdir().unwrap();
    let mut config = crate::server::Config::for_test(home.path(), home.path().join(".ragon"), 3102);
    let account_config = home.path().join("accounts.toml");
    std::fs::write(&account_config, "[accounts]\nenabled = false\n").unwrap();
    config.user_config = Some(account_config);
    let server = Server::new(config).unwrap();
    if cfg!(windows) {
        install(&server, home.path());
    } else {
        install_for_platform(&server, home.path(), true);
    }
    let cookie = format!("{}={}", crate::auth::SESSION_COOKIE, server.mint_internal_session());
    let router = crate::server::router(server);
    let enter = |cookie: &str| {
        let request = Request::builder()
            .method("POST")
            .uri("/api/admin/nodes")
            .header(header::HOST, "127.0.0.1:3102")
            .header(header::ORIGIN, "http://127.0.0.1:3102")
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .extension(ConnectInfo("127.0.0.1:50000".parse::<std::net::SocketAddr>().unwrap()))
            .body(Body::from("{}"))
            .unwrap();
        router.clone().oneshot(request)
    };

    assert_eq!(enter("").await.unwrap().status(), StatusCode::NOT_FOUND);
    let response = enter(&cookie).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
    assert_eq!(body["refused"], "node_identity_missing");
    assert!(body["error"].as_str().unwrap().contains("node identity"));

    let id_file = crate::cli::admin_node_id_file(home.path());
    std::fs::create_dir_all(id_file.parent().unwrap()).unwrap();
    let id = "11111111-1111-4111-8111-111111111111";
    std::fs::write(id_file, format!("{id}\n")).unwrap();
    let response = enter(&cookie).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
    assert_eq!(body["nodes"][0]["id"], id);
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::server::Config;

    /// The primary's receipt answers as the real helper writes them (tests/test_admin_exec.py
    /// replays every step against it).
    const RECEIPTS: &str = include_str!("../../vectors/admin-job-receipts.json");

    /// For a fixture script: the request on its input with every object's keys sorted. The order
    /// they are sent in depends on the build (serde_json's `preserve_order`), and means nothing.
    const SORTED_REQUEST: &str =
        r#"$(python3 -c 'import json, sys; print(json.dumps(json.load(sys.stdin), sort_keys=True, separators=(",", ":")))')"#;

    fn receipts() -> Value {
        serde_json::from_str(RECEIPTS).unwrap()
    }

    fn receipt_reply(name: &str) -> String {
        let vector = receipts();
        let step = vector["steps"].as_array().unwrap().iter().find(|step| step["name"] == name).unwrap();
        step["reply"].to_string()
    }

    #[test]
    fn receipt_answers_are_read_exactly_as_the_helper_writes_them() {
        let vector = receipts();
        let job = vector["job"].as_str().unwrap();
        let mut read = 0;
        for step in vector["steps"].as_array().unwrap() {
            let request = &step["request"];
            if !matches!(request["op"].as_str(), Some("job.receipt" | "job.reserve")) {
                continue;
            }
            let (node, action) = (request["node"].as_str().unwrap(), request["action"].as_str().unwrap_or(""));
            let got = receipt_job(&step["reply"], node, action);
            let want = match step["expect"].as_str().unwrap() {
                "miss" => Ok(None),
                "hit" => Ok(Some(job.to_owned())),
                _ => Err(()),
            };
            assert_eq!(got, want, "{}", step["name"]);
            read += 1;
        }
        assert!(read >= 10);
        let (node, action) = (vector["node"].as_str().unwrap(), vector["action"].as_str().unwrap());
        let miss: Value = serde_json::from_str(&receipt_reply("receipt-miss")).unwrap();
        let hit: Value = serde_json::from_str(&receipt_reply("receipt-hit")).unwrap();
        // A miss names the node and carries `job: null`; an absent `job` or node is no miss.
        for field in ["job", "node"] {
            let mut cut = miss.clone();
            cut.as_object_mut().unwrap().remove(field);
            assert_eq!(receipt_job(&cut, node, action), Err(()), "{field}");
        }
        assert_eq!(receipt_job(&miss, vector["other"].as_str().unwrap(), action), Err(()));
        // A miss carrying a conflicting or non-string `action`, or checked with an empty action, fails closed.
        let mut matching_miss = miss.clone();
        matching_miss["action"] = json!(action);
        assert_eq!(receipt_job(&matching_miss, node, action), Ok(None));
        for bad_action in [json!("adapter.install"), json!(null), json!(7), json!({})] {
            let mut wrong_miss = miss.clone();
            wrong_miss["action"] = bad_action.clone();
            assert_eq!(receipt_job(&wrong_miss, node, action), Err(()), "{bad_action}");
        }
        assert_eq!(receipt_job(&miss, node, ""), Err(()));
        // A hit for another action, or one carrying a record, starts nothing.
        assert_eq!(receipt_job(&hit, node, "adapter.install"), Err(()));
        let mut with_record = hit.clone();
        with_record["record"] = json!({ "id": job, "node": node, "action": action });
        assert_eq!(receipt_job(&with_record, node, action), Err(()));
    }

    #[test]
    fn complete_inventory_requires_readable_member_records() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config/dreamference");
        let records = config.join("nodes");
        std::fs::create_dir_all(&records).unwrap();
        let id = "11111111-1111-4111-8111-111111111111";
        let peer = "22222222-2222-4222-8222-222222222222";
        std::fs::write(config.join("node-id"), id).unwrap();
        std::fs::write(config.join("node-advertise.json"), r#"{"auth":"primary"}"#).unwrap();
        let server = Server::new(Config::for_test(home.path(), home.path().join("ragon"), 3100)).unwrap();
        install(&server, home.path());
        let fleet = server.admin.parts().fleet.clone();
        assert_eq!(fleet.complete_nodes().unwrap().len(), 1);
        std::fs::write(records.join(format!("{peer}.json")), "{").unwrap();
        assert!(fleet.complete_nodes().is_none());
        // Trackers #1813, #1950: a machine that only may have the key, or whose account gave it back, is no
        // node, and hides none.
        for mark in ["unconfirmed", "unpair_confirmed", "wipe_confirmed"] {
            let mut record = json!({"node": peer, "name": "Attic", "user": "sample"});
            record[mark] = json!(true);
            std::fs::write(records.join(format!("{peer}.json")), record.to_string()).unwrap();
            assert_eq!(fleet.complete_nodes().unwrap().len(), 1, "{mark}");
            assert_eq!(fleet.nodes().len(), 1, "{mark}");
            assert!(fleet.reviewed_node(peer).is_none(), "{mark}");
        }
        std::fs::remove_dir_all(records).unwrap();
        assert!(fleet.complete_nodes().is_none());
    }

    #[test]
    fn imported_unpaired_placeholder_does_not_block_confirmed_fleet() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config/dreamference");
        let records = config.join("nodes");
        std::fs::create_dir_all(&records).unwrap();
        let local = "11111111-1111-4111-8111-111111111111";
        let peer = "22222222-2222-4222-8222-222222222222";
        let imported = "33333333-3333-4333-8333-333333333333";
        std::fs::write(config.join("node-id"), local).unwrap();
        std::fs::write(config.join("node-advertise.json"), r#"{"auth":"primary"}"#).unwrap();
        let record = |id| records.join(format!("{id}.json"));
        std::fs::write(record(peer), json!({"node": peer, "name": "Peer", "user": "sample"}).to_string()).unwrap();
        std::fs::write(record(imported), json!({"node": imported, "name": "Imported", "imported": true}).to_string()).unwrap();
        let server = Server::new(Config::for_test(home.path(), home.path().join("ragon"), 3100)).unwrap();
        install(&server, home.path());
        let fleet = server.admin.parts().fleet.clone();
        let ids = || {
            let mut ids: Vec<_> = fleet.complete_nodes().unwrap().into_iter().map(|node| node.id).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(), [local, peer]);
        std::fs::write(record(imported), json!({"node": imported, "name": "Imported", "user": "sample"}).to_string()).unwrap();
        assert_eq!(ids(), [local, peer, imported]);
        std::fs::write(record(imported), json!({"node": imported, "name": "Imported", "imported": true, "user": 3}).to_string()).unwrap();
        assert!(fleet.complete_nodes().is_none());
    }

    #[tokio::test]
    async fn startup_dispatches_only_the_local_node_through_admin_exec() {
        let home =
            std::env::temp_dir().join(format!("ragon-admin-runtime-{}", rand::random::<u64>()));
        let config = home.join(".config/dreamference");
        let bin = home.join(".local/bin");
        let result = async {
            std::fs::create_dir_all(&config)?;
            std::fs::create_dir_all(&bin)?;
            let id = "11111111-1111-4111-8111-111111111111";
            std::fs::write(config.join("node-id"), id)?;
            let script = bin.join("ragon-admin");
            std::fs::write(&script, r#"#!/bin/sh
[ "$#" = 1 ] && [ "$1" = admin-exec ] || exit 1
request=SORTED_REQUEST
case "$request" in
  '{"action":"labs.list","admin":{"id":"sample","username":"sample"},"inputs":{}}')
    printf '{"ok":true,"fields":{"switches":[]}}\n'
    ;;
  '{"action":"backup.destinations","inline":true,"node":"11111111-1111-4111-8111-111111111111","op":"job.receipt","requestKey":"fixture-request"}')
    printf '{"ok":true,"node":"11111111-1111-4111-8111-111111111111","job":null}\n'
    ;;
  '{"action":"backup.destinations","admin":{"id":"sample","username":"sample"},"inputs":{"node":"22222222-2222-4222-8222-222222222222"},"requestKey":"fixture-request"}')
    printf '{"ok":true,"fields":{"node":"22222222-2222-4222-8222-222222222222","items":["member-share"]}}\n'
    ;;
  *)
    exit 1
    ;;
esac
"#.replace("SORTED_REQUEST", SORTED_REQUEST))?;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;
            let server = Server::new(Config::for_test(&home, home.join("ragon"), 3100))?;
            install(&server, &home);
            let parts = server.admin.parts();
            assert_eq!(parts.fleet.nodes()[0].id, id);
            let request = RunRequest {
                node: id.into(), action: "labs.list".into(), inputs: json!({}),
                risk: "read".into(), job: false, step_up: false, request_key: String::new(), admin_id: "sample".into(), admin_name: "sample".into(),
            };
            assert!(matches!(parts.runner.run(request.clone()).await, RunAnswer::Done { result } if result["ok"] == true));
            let member = "22222222-2222-4222-8222-222222222222";
            let destinations = RunRequest {
                action: "backup.destinations".into(),
                inputs: json!({ "node": member }),
                request_key: "fixture-request".into(),
                ..request.clone()
            };
            assert!(matches!(parts.runner.run(destinations).await, RunAnswer::Done { result }
                if result["ok"] == true && result["fields"] == json!({ "node": member, "items": ["member-share"] })));
            let remote = RunRequest { node: member.into(), ..request.clone() };
            assert!(matches!(parts.runner.run(remote).await, RunAnswer::Unavailable));
            let job = RunRequest { job: true, ..request };
            assert!(matches!(parts.runner.run(job).await, RunAnswer::Unavailable));
            Ok::<_, std::io::Error>(())
        }.await;
        let _ = std::fs::remove_dir_all(&home);
        result.unwrap();
    }

    #[tokio::test]
    async fn t9_startup_registers_paired_inventory_and_the_member_hop() {
        let home = std::env::temp_dir().join(format!("ragon-admin-t9-{}", rand::random::<u64>()));
        let config = home.join(".config/dreamference");
        let bin = home.join(".local/bin");
        let result = async {
            std::fs::create_dir_all(config.join("nodes"))?;
            std::fs::create_dir_all(&bin)?;
            let primary = "11111111-1111-4111-8111-111111111111";
            let member = "22222222-2222-4222-8222-222222222222";
            let unpaired = "33333333-3333-4333-8333-333333333333";
            std::fs::write(config.join("node-id"), primary)?;
            std::fs::write(config.join("node-advertise.json"), r#"{"name":"Z Primary","auth":"primary"}"#)?;
            std::fs::write(
                config.join(format!("nodes/{member}.json")),
                json!({"node": member, "name":"A Member", "user":"sample"}).to_string(),
            )?;
            std::fs::write(
                config.join(format!("nodes/{unpaired}.json")),
                json!({"node": member, "name":"Wrong file", "user":"sample"}).to_string(),
            )?;
            let admin = bin.join("ragon-admin");
            let ssh = bin.join("fixture-ssh");
            std::fs::write(&admin, format!(r#"#!/bin/sh
request={SORTED_REQUEST}
if [ "$*" = "admin-exec" ]; then
  case "$request" in
    *'"claim":true'*) : > claimed; printf '%s\n' '{miss}'; exit 0 ;;
    *'"changed":true'*) printf '%s\n' '{changed}'; exit 0 ;;
    *'"action":"update.rollback"'*'"op":"job.start"'*) printf '%s\n' '{{"ok":false,"refused":"confirmation_required","summary":"name both versions"}}'; exit 0 ;;
    *'"op":"job.index"'*) printf '%s\n' '{{"ok":true,"entry":{{"node":"{member}","id":"0123456789abcdef","action":"server.stop","admin":{{"id":"sample","username":"sample"}}}}}}'; exit 0 ;;
    *'"op":"job.reserve"'*) printf '%s\n' '{miss}'; exit 0 ;;
    *'"action":"node.user.stop"'*'"stepUp":true'*) printf '%s\n' '{{"ok":true,"summary":"API key revoked.","fields":{{"name":"work","last_use":null}}}}'; exit 0 ;;
  esac
fi
[ "$*" = "node admin-hop" ] || exit 1
case "$request" in
  *'"node":"{member}"'*'"op":"resolve"'*) printf '%s\n' '["{}"]' ;;
  *'"iss":"ragon-primary"'*'"node":"{member}"'*'"op":"sign"'*) printf '%s\n' '"fixture-signature"' ;;
  *) exit 1 ;;
esac
"#, ssh.display(), miss = receipt_reply("reserve-miss"), changed = receipt_reply("reserve-changed-inputs")))?;
            std::fs::write(&ssh, r#"#!/bin/sh
request=SORTED_REQUEST
case "$request" in
  *'"token":"fixture-signature"'*) ;;
  *) exit 2 ;;
esac
case "$1:$request" in
  admin-action:*'"unanswered":true'*) printf '%s\n' '{"ok":false,"refused":"conflict","summary":"no answer yet"}' ;;
  'admin-job start:'*'"changedThere":true'*) printf '%s\n' 'HOP_INTENT_CHANGED' ;;
  'admin-job start:'*'"action":"update.rollback"'*) printf '%s\n' '{"ok":false,"refused":"rollback_disabled","summary":"switched off"}' ;;
  admin-action:*'"action":"labs.list"'*) printf '%s\n' '{"ok":true,"summary":"member replied"}' ;;
  admin-action:*'"action":"dashboard.summary"'*) printf '%s\n' '{"ok":false,"refused":"update_node","summary":"This node runs 0.9.9; update it to use this page."}' ;;
  'admin-job start:'*'"action":"server.stop"'*) printf '%s\n' '{"ok":true,"job":"0123456789abcdef","record":{"id":"0123456789abcdef","node":"22222222-2222-4222-8222-222222222222","action":"server.stop"}}' ;;
  *) exit 3 ;;
esac
"#.replace("HOP_INTENT_CHANGED", &receipts()["hopIntentChanged"].to_string()).replace("SORTED_REQUEST", SORTED_REQUEST))?;
            for script in [&admin, &ssh] {
                std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700))?;
            }
            let server = Server::new(Config::for_test(&home, home.join("ragon"), 3100))?;
            install(&server, &home);
            let parts = server.admin.parts();
            assert_eq!(parts.fleet.nodes().into_iter().map(|node| node.id).collect::<Vec<_>>(), [member, primary]);
            let response = super::super::nodes(&server);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let inventory: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(inventory["primary"], primary);
            assert_eq!(inventory["nodes"][0]["id"], member);

            let request = RunRequest {
                node: member.into(), action: "labs.list".into(), inputs: json!({}),
                risk: "read".into(), job: false, step_up: false, request_key: String::new(), admin_id: "sample".into(), admin_name: "sample".into(),
            };
            assert!(matches!(parts.runner.run(request.clone()).await, RunAnswer::Done { result } if result["summary"] == "member replied"));

            let old = RunRequest { action: "dashboard.summary".into(), ..request.clone() };
            // The public route vets actions against the primary policy before dispatch.
            assert!(matches!(parts.runner.run(old).await, RunAnswer::Failed { reason } if reason.contains("update it")));

            let job = RunRequest { action: "server.stop".into(), job: true, ..request.clone() };
            assert!(matches!(parts.runner.run(job).await, RunAnswer::Started { job, member: true } if job == "0123456789abcdef"));

            // A request ID that already names other inputs is a conflict wherever it is found: the
            // primary's reservation, the member's receipt, or the local start.
            for (node, inputs) in [
                (member, json!({ "changed": true })),
                (member, json!({ "changedThere": true })),
                (primary, json!({ "changed": true })),
            ] {
                let again = RunRequest { node: node.into(), action: "server.stop".into(), job: true, inputs, ..request.clone() };
                let answer = parts.runner.run(again).await;
                assert!(matches!(answer, RunAnswer::Done { result } if result["refused"] == "intent_changed"), "{node}");
            }

            // A refused rollback keeps its code, on this node and on a member (tracker #218).
            for (node, code) in [(primary, "confirmation_required"), (member, "rollback_disabled")] {
                let back = RunRequest { node: node.into(), action: "update.rollback".into(), job: true, risk: "risky".into(), ..request.clone() };
                let answer = parts.runner.run(back).await;
                assert!(matches!(&answer, RunAnswer::Done { result } if result["refused"] == code), "{node}: {answer:?}");
            }

            // A member's change that has no answer yet is a conflict, not a failed node, and the
            // primary holds its request ID before anything is sent.
            let unanswered = RunRequest { action: "labs.set".into(), inputs: json!({ "unanswered": true }), risk: "change".into(), request_key: "ab".repeat(32), ..request.clone() };
            let answer = parts.runner.run(unanswered).await;
            assert!(matches!(answer, RunAnswer::Done { result } if result["refused"] == "conflict"));
            assert!(home.join("claimed").is_file());

            let dev_member_job = RunRequest { action: "codex.build".into(), job: true, ..request.clone() };
            assert!(matches!(parts.runner.run(dev_member_job).await, RunAnswer::Done { result }
                if result["ok"] == false && result["refused"] == "no_source"));
            assert!(!member_has_developer_source("codex.build", &json!({ "ok": true, "fields": { "sources": { "codex": false, "desktop": true } } })));
            assert!(member_has_developer_source("desktop.build", &json!({ "ok": true, "fields": { "sources": { "codex": false, "desktop": true } } })));

            let missing = RunRequest { node: unpaired.into(), ..request.clone() };
            assert!(matches!(parts.runner.run(missing).await, RunAnswer::Failed { reason } if reason.contains("Pair ")));
            let accounts_on_member = RunRequest {
                action: "node.user.stop".into(),
                inputs: json!({ "name": "sample", "key": format!("{}:{}", "a".repeat(32), "b".repeat(32)) }),
                risk: "risky".into(),
                step_up: true,
                ..request.clone()
            };
            assert!(matches!(parts.runner.run(accounts_on_member.clone()).await, RunAnswer::Done { result }
                if result["ok"] == true && result["fields"] == json!({ "name": "work", "last_use": Value::Null })));
            let root = RunRequest { action: "node.reboot".into(), ..request };
            assert!(matches!(parts.runner.run(root).await, RunAnswer::Unavailable));
            std::fs::write(config.join("node-advertise.json"), "{corrupt")?;
            assert_eq!(parts.fleet.primary(), None);
            assert!(matches!(parts.runner.run(accounts_on_member).await, RunAnswer::Unavailable));
            Ok::<_, std::io::Error>(())
        }.await;
        let _ = std::fs::remove_dir_all(&home);
        result.unwrap();
    }

    /// The page's pick for a paired member asks that member, signed like every other read of it
    /// (tracker #4273): the list was always empty there.
    #[tokio::test]
    async fn a_pick_for_a_member_is_answered_by_that_member() {
        let home = std::env::temp_dir().join(format!("ragon-admin-picks-{}", rand::random::<u64>()));
        let (config, bin) = (home.join(".config/dreamference"), home.join(".local/bin"));
        std::fs::create_dir_all(config.join("nodes")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let primary = "11111111-1111-4111-8111-111111111111";
        let member = "22222222-2222-4222-8222-222222222222";
        std::fs::write(config.join("node-id"), primary).unwrap();
        std::fs::write(config.join("node-advertise.json"), r#"{"name":"Primary","auth":"primary"}"#).unwrap();
        std::fs::write(
            config.join(format!("nodes/{member}.json")),
            json!({"node": member, "name": "Attic", "user": "sample"}).to_string(),
        )
        .unwrap();
        let (admin, ssh) = (bin.join("ragon-admin"), bin.join("fixture-ssh"));
        std::fs::write(&admin, format!(r#"#!/bin/sh
request={SORTED_REQUEST}
case "$request" in
  *'"op":"choices"'*) printf '%s\n' '{{"ok":true,"fields":{{"list":"model.list","items":[{{"id":"org/here","label":"org/here"}}]}}}}' ;;
  *'"op":"resolve"'*) printf '%s\n' '["{ssh}"]' ;;
  *'"act":"choices"'*'"name":"root"'*'"op":"admin-action"'*'"sub":"u1"'*'"op":"sign"'*) printf '%s\n' '"fixture-signature"' ;;
  *) exit 1 ;;
esac
"#, ssh = ssh.display())).unwrap();
        std::fs::write(&ssh, format!(r#"#!/bin/sh
request={SORTED_REQUEST}
[ "$1" = admin-action ] || exit 2
case "$request" in
  '{{"action":"choices",'*'"inputs":{{"list":"model.list"}}'*'"token":"fixture-signature"'*)
    printf '%s\n' '{{"ok":true,"fields":{{"list":"model.list","items":[{{"id":"org/there","label":"org/there"}},{{"id":"plain","label":"plain"}}]}}}}' ;;
  '{{"action":"choices",'*'"inputs":{{"list":"node.jobs"}}'*)
    printf '%s\n' '{{"ok":false,"refused":"update_node","summary":"This node runs 0.9.11; update it to use this page."}}' ;;
  '{{"action":"choices",'*'"inputs":{{"list":"adapter.list"}}'*) printf '%s\n' '{{"ok":true,"fields":{{}}}}' ;;
  '{{"action":"choices",'*'"inputs":{{"list":"node.services"}}'*) printf '%s\n' '{{"ok":true,"fields":{{"items":[]}}}}' ;;
  '{{"action":"choices",'*'"inputs":{{"list":"index.dirs"}}'*)
    printf '%s\n' '{{"ok":true,"fields":{{"items":[{{"id":"one"}},{{"label":"two"}}]}}}}' ;;
  '{{"action":"choices",'*'"inputs":{{"list":"swe-bench.runs"}}'*) printf '%s\n' '{{"ok":true,"fields":{{"items":[{{"id":7}}]}}}}' ;;
  '{{"action":"choices",'*'"inputs":{{"list":"swe-bench.files"}}'*) printf '%s\n' '{{"ok":true,"fields":{{"items":["one"]}}}}' ;;
  *) exit 3 ;;
esac
"#)).unwrap();
        for script in [&admin, &ssh] {
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let server = Server::new(Config::for_test(&home, home.join("ragon"), 3100)).unwrap();
        install(&server, &home);
        let caller = super::super::Caller {
            user_id: "u1".into(), username: "root".into(), key: None, key_hash: String::new(), client: "web",
            reach: super::super::Reach::Node, loopback_peer: false, owner: false, ask: None,
        };
        let headers = axum::http::HeaderMap::new();
        let pick = async |node: &str, list: &str| {
            let picker = super::super::Picker { node: node.into(), list: list.into() };
            let response = super::super::pick(&server, &caller, &headers, picker).await;
            let status = response.status().as_u16();
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            (status, serde_json::from_slice::<Value>(&body).unwrap())
        };
        assert_eq!(pick(primary, "model.list").await, (200, json!({ "items": ["org/here"] })));
        assert_eq!(pick(member, "model.list").await, (200, json!({ "items": ["org/there", "plain"] })));
        // A list that did not come is no empty list: the page gets the member's own words.
        let (status, body) = pick(member, "node.jobs").await;
        assert_eq!(status, 502, "{body}");
        assert_eq!(body["error"], "This node runs 0.9.11; update it to use this page.");
        // Read and empty is a list; one row that cannot be read makes the whole answer unread.
        assert_eq!(pick(member, "node.services").await, (200, json!({ "items": [] })));
        for list in ["adapter.list", "remote.peers", "index.dirs", "swe-bench.runs", "swe-bench.files"] {
            let (status, body) = pick(member, list).await;
            assert_eq!(status, 502, "{list}: {body}");
            assert!(body["error"].as_str().is_some_and(|text| !text.is_empty()) && body.get("items").is_none(), "{list}: {body}");
        }
        // A picked value with a `/` is one the member itself offered, or it is refused.
        let catalogue = &server.policy.admin_actions;
        let lists = async |node: &str| {
            let inputs = json!({ "modelName": "org/there" });
            super::super::lists_for_slashes(&server, node, "main-model.set", &inputs, &caller, &headers, false).await.unwrap()
        };
        let inputs = json!({ "modelName": "org/there" });
        assert!(catalogue.vet_inputs("main-model.set", &inputs, &lists(member).await).is_ok());
        assert!(catalogue.vet_inputs("main-model.set", &inputs, &lists(primary).await).is_err());
        std::fs::remove_file(&ssh).unwrap();
        assert!(catalogue.vet_inputs("main-model.set", &inputs, &lists(member).await).is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]

    async fn the_board_reports_why_a_local_job_cannot_be_cancelled() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let node = "11111111-1111-4111-8111-111111111111";
        let id = "0123456789abcdef";
        let config = home.join(".config/dreamference");
        let jobs = home.join(".local/state/dreamference/admin-jobs");
        let admin = home.join(".local/bin/ragon-admin");
        for dir in [&config, &jobs, admin.parent().unwrap()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(config.join("node-id"), node).unwrap();
        let record = json!({ "id": id, "node": node, "action": "diag.bundle", "state": "running" });
        std::fs::write(jobs.join(format!("{id}.json")), record.to_string()).unwrap();

        // Use the native runner's actual refusal. The script only carries it across the process boundary.
        let reply = super::super::native_runner::run_one(
            home,
            &json!({ "op": "job.cancel", "owner": node, "job": id }),
        );
        assert_eq!(reply["refused"], "not_stopped", "{reply}");
        let summary = reply["summary"].as_str().filter(|text| !text.is_empty()).unwrap();
        std::fs::write(home.join("cancel-reply.json"), reply.to_string()).unwrap();
        std::fs::write(&admin, "#!/bin/sh\ncat >/dev/null\ncat cancel-reply.json\n").unwrap();
        std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o700)).unwrap();

        let server = Server::new(Config::for_test(home, home.join("ragon"), 3100)).unwrap();
        install(&server, home);
        let cancel = server.admin.jobs.board().cancel(node, id, "sample", "sample").await;
        assert_eq!(cancel, Err(JobError::Refused(summary.to_owned())));
    }

    #[tokio::test]
    async fn the_board_reads_a_log_the_native_runner_answers() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let node = "11111111-1111-4111-8111-111111111111";
        let id = "0123456789abcdef";
        let config = home.join(".config/dreamference");
        let jobs = home.join(".local/state/dreamference/admin-jobs");
        let admin = home.join(".local/bin/ragon-admin");
        for dir in [&config, &jobs, admin.parent().unwrap()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(config.join("node-id"), node).unwrap();
        std::fs::write(jobs.join(format!("{id}.log")), "first\nsecond\n").unwrap();
        std::fs::write(&admin, "#!/bin/sh\ncat >/dev/null\ncat log-reply.json\n").unwrap();
        std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let server = Server::new(Config::for_test(home, home.join("ragon"), 3100)).unwrap();
        install(&server, home);

        for (state, ended) in [("running", false), ("done", true), ("interrupted", true)] {
            server.admin.state().take_all(
                &[node.to_string()],
                super::super::lock::Holder {
                    user_id: "fixture".into(),
                    username: "fixture".into(),
                    action: "diag.bundle".into(),
                    since: 0,
                    job: Some(id.to_string()),
                },
            ).unwrap();
            let record = json!({ "id": id, "node": node, "action": "diag.bundle", "state": state });
            std::fs::write(jobs.join(format!("{id}.json")), record.to_string()).unwrap();
            // The native runner's actual answer. The script only carries it across the process boundary.
            let reply = super::super::native_runner::run_one(
                home,
                &json!({ "op": "job.log", "owner": node, "job": id, "from": 0 }),
            );
            assert_eq!((&reply["ok"], &reply["local"]), (&json!(true), &json!(true)), "{reply}");
            assert_eq!(reply["lines"], json!(["first", "second"]), "{reply}");
            std::fs::write(home.join("log-reply.json"), reply.to_string()).unwrap();

            let chunk = server.admin.jobs.board().log(node, id, 0).await;

            let chunk = chunk.unwrap_or_else(|error| panic!("{state}: {error:?}"));
            assert_eq!(chunk.lines, ["first", "second"], "{state}");
            assert_eq!(chunk.ended, ended, "{state}");
            let mut locks = server.admin.state();
            assert_eq!(locks.holder(node).is_none(), ended, "{state}: change lock");
            locks.release(node, Some(id));
        }
    }

    #[tokio::test]
    async fn a_start_and_a_cancel_go_through_while_reads_hold_every_member_place() {
        let home = std::env::temp_dir().join(format!("ragon-admin-places-{}", rand::random::<u64>()));
        let (config, bin) = (home.join(".config/dreamference"), home.join(".local/bin"));
        std::fs::create_dir_all(config.join("nodes")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let primary = "11111111-1111-4111-8111-111111111111";
        let member = "22222222-2222-4222-8222-222222222222";
        let id = "0123456789abcdef";
        std::fs::write(config.join("node-id"), primary).unwrap();
        std::fs::write(config.join("node-advertise.json"), r#"{"name":"Primary","auth":"primary"}"#).unwrap();
        std::fs::write(
            config.join(format!("nodes/{member}.json")),
            json!({"node": member, "name": "Attic", "user": "sample"}).to_string(),
        )
        .unwrap();
        let (admin, ssh) = (bin.join("ragon-admin"), bin.join("fixture-ssh"));
        std::fs::write(&admin, format!(r#"#!/bin/sh
request=$(cat)
case "$request" in
  *'"op":"job.index"'*) printf '%s\n' '{{"ok":true,"entry":{{"node":"{member}","id":"{id}","action":"server.stop","admin":{{"id":"sample","username":"sample"}}}}}}' ;;
  *'"op":"job.reserve"'*) printf '%s\n' '{miss}' ;;
  *'"op":"job.cancel"'*) printf '%s\n' '{{"ok":true,"memberNode":"{member}"}}' ;;
  *'"op":"resolve"'*) printf '%s\n' '["{ssh}"]' ;;
  *'"op":"sign"'*) printf '%s\n' '"fixture-signature"' ;;
  *) exit 1 ;;
esac
"#, ssh = ssh.display(), miss = receipt_reply("reserve-miss"))).unwrap();
        // A read is in flight, one file each, until the test lets the reads go. A read that is
        // never let go ends by itself after a minute.
        std::fs::write(&ssh, format!(r#"#!/bin/sh
request=$(cat)
case "$1" in
  admin-action*)
    : > {home}/read.$$
    n=0; while [ ! -e {home}/go ] && [ $n -lt 600 ]; do sleep 0.1; n=$((n+1)); done
    printf '%s\n' '{{"ok":true,"summary":"read"}}' ;;
  'admin-job start'*) printf '%s\n' '{{"ok":true,"job":"{id}","record":{{"id":"{id}","node":"{member}","action":"server.stop"}}}}' ;;
  'admin-job cancel'*) : > {home}/cancelled; printf '%s\n' '{{"ok":false,"refused":"cancel","summary":"It has ended."}}' ;;
  *) exit 3 ;;
esac
"#, home = home.display())).unwrap();
        for script in [&admin, &ssh] {
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let server = Server::new(Config::for_test(&home, home.join("ragon"), 3100)).unwrap();
        install(&server, &home);
        let runner = server.admin.parts().runner;
        let read = RunRequest {
            node: member.into(), action: "labs.list".into(), inputs: json!({}), risk: "read".into(), job: false,
            step_up: false, request_key: String::new(), admin_id: "sample".into(), admin_name: "sample".into(),
        };
        let in_flight = || {
            std::fs::read_dir(&home).unwrap().flatten().filter(|file| file.file_name().to_string_lossy().starts_with("read.")).count()
        };
        // One more than there are places: the fifth waits for one.
        let reads: Vec<_> = (0..=MEMBER_PLACES).map(|_| tokio::spawn(runner.run(read.clone()))).collect();
        let started = tokio::time::Instant::now();
        while in_flight() < MEMBER_PLACES && started.elapsed() < Duration::from_secs(20) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(in_flight(), MEMBER_PLACES);

        let start = RunRequest { action: "server.stop".into(), risk: "change".into(), job: true, ..read.clone() };
        let answer = runner.run(start).await;
        assert!(matches!(answer, RunAnswer::Started { ref job, member: true } if job == id), "{answer:?}");
        let board = server.admin.jobs.board();
        let cancel = tokio::time::timeout(Duration::from_secs(30), board.cancel(member, id, "sample", "sample"));
        let cancel = cancel.await.expect("a cancel does not wait for the reads");
        assert!(matches!(cancel, Err(JobError::Refused(ref said)) if said == "It has ended."), "{cancel:?}");
        assert!(home.join("cancelled").is_file());
        assert_eq!(in_flight(), MEMBER_PLACES, "reads keep their limit");

        // A read that finds no place in time says the node is busy; the others are not disturbed.
        assert!(matches!(runner.run(read).await, RunAnswer::Busy));
        std::fs::write(home.join("go"), "").unwrap();
        let mut answers = Vec::new();
        for read in reads {
            answers.push(read.await.unwrap());
        }
        let _ = std::fs::remove_dir_all(&home);
        let done = answers.iter().filter(|answer| matches!(answer, RunAnswer::Done { result } if result["summary"] == "read")).count();
        let busy = answers.iter().filter(|answer| matches!(answer, RunAnswer::Busy)).count();
        assert_eq!((done, busy), (MEMBER_PLACES, 1), "{answers:?}");
    }

    #[test]
    fn every_list_row_needs_a_job_id_a_node_id_and_a_complete_starter() {
        let row = json!({
            "id": "abcdef0123456789",
            "node": "22222222-2222-4222-8222-222222222222",
            "admin": { "id": "u1", "username": "ana" },
            "state": "done",
        });
        assert!(valid_index_row(&row));
        for (field, value) in [
            ("id", json!("not-a-job")),
            ("id", json!(7)),
            ("node", json!("../member")),
            ("node", json!("")),
            ("node", json!("n".repeat(129))),
            ("admin", json!({ "id": "u1", "username": " " })),
            ("admin", json!({ "id": "u1" })),
            ("admin", json!({ "id": 1, "username": "ana" })),
            ("admin", Value::Null),
        ] {
            let mut bad = row.clone();
            bad[field] = value;
            assert!(!valid_index_row(&bad), "{field}: {bad}");
        }
        assert!(is_node_id("node-b") && is_node_id("a.b_c-d") && !is_node_id("-node"));
    }

    // A shell builtin sends the greeting before Python starts. The fixture
    // tests warm routing even when the interpreter is slow to start under load.
    fn write_warm_admin_fixture(script: &Path, python: &str) -> std::io::Result<()> {
        std::fs::write(script.with_extension("py"), python)?;
        std::fs::write(
            script,
            r#"#!/bin/sh
if [ "$#" -eq 2 ] && [ "$1" = admin-exec ] && [ "$2" = --read-worker ]; then
    printf '%s\n' '{"ready":true,"mode":"read-only"}'
fi
exec python3 "${0}.py" "$@"
"#,
        )?;
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700))
    }

    #[tokio::test]
    async fn warm_worker_serves_reads_while_every_change_spawns_a_fresh_process() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        let config = home.join(".config/dreamference");
        let bin = home.join(".local/bin");
        let result = async {
            std::fs::create_dir_all(&config)?;
            std::fs::create_dir_all(&bin)?;
            let id = "11111111-1111-4111-8111-111111111111";
            std::fs::write(config.join("node-id"), id)?;
            let script = bin.join("ragon-admin");
            write_warm_admin_fixture(
                &script,
                r#"import json, os, sys, time
from pathlib import Path

if sys.argv[1:] == ["admin-exec", "--read-worker"]:
    for raw in sys.stdin:
        req = json.loads(raw)
        if req.get("op") == "job.receipt":
            reply = {"ok": True, "node": req["node"], "job": None}
        else:
            reply = {"ok": True, "fields": {"pid": os.getpid(), "mode": "warm"}}
        sys.stdout.write(json.dumps(reply) + "\n")
        sys.stdout.flush()
    sys.exit(0)

if sys.argv[1:] == ["admin-exec"]:
    req = json.loads(sys.stdin.read())
    if req.get("op") == "job.receipt":
        sys.stdout.write(json.dumps({"ok": True, "node": req["node"], "job": None}) + "\n")
        sys.exit(0)
    if req.get("inputs", {}).get("slow"):
        home = Path(os.environ["HOME"])
        started = home / "write-started"
        started.touch()
        while started.exists() and not (home / "release-write").exists():
            time.sleep(0.01)
    sys.stdout.write(json.dumps({"ok": True, "fields": {"pid": os.getpid(), "mode": "fresh"}}) + "\n")
    sys.exit(0)

sys.exit(2)
"#,
            )?;
            let server = Server::new(Config::for_test(home, home.join("ragon"), 3102))?;
            install(&server, home);
            let runner = server.admin.parts().runner.clone();

            let read_req = RunRequest {
                node: id.into(),
                action: "labs.list".into(),
                inputs: json!({}),
                risk: "read".into(),
                job: false,
                step_up: false,
                request_key: String::new(),
                admin_id: "sample".into(),
                admin_name: "sample".into(),
            };
            let RunAnswer::Done { result: r1 } = runner.run(read_req.clone()).await else {
                panic!("expected read 1 done");
            };
            let RunAnswer::Done { result: r2 } = runner.run(read_req.clone()).await else {
                panic!("expected read 2 done");
            };
            assert_eq!(r1["fields"]["mode"], "warm");
            assert_eq!(r1["fields"]["pid"], r2["fields"]["pid"]);

            // Consecutive changes while the warm worker is idle still get distinct fresh PIDs.
            let write_req = RunRequest {
                action: "labs.set".into(),
                inputs: json!({"switch": "sample", "on": true}),
                risk: "change".into(),
                ..read_req.clone()
            };
            let RunAnswer::Done { result: w1 } = runner.run(write_req.clone()).await else {
                panic!("expected write 1 done");
            };
            let RunAnswer::Done { result: w2 } = runner.run(write_req.clone()).await else {
                panic!("expected write 2 done");
            };
            assert_eq!(w1["fields"]["mode"], "fresh");
            assert_eq!(w2["fields"]["mode"], "fresh");
            assert_ne!(w1["fields"]["pid"], r1["fields"]["pid"]);
            assert_ne!(w1["fields"]["pid"], w2["fields"]["pid"]);

            // A read completes on the warm worker concurrently during an in-flight change.
            let slow_write = RunRequest {
                inputs: json!({"switch": "sample", "on": true, "slow": true}),
                ..write_req
            };
            let runner_write = runner.clone();
            let write_task = tokio::spawn(async move { runner_write.run(slow_write).await });
            let started = home.join("write-started");
            tokio::time::timeout(Duration::from_secs(30), async {
                while !started.is_file() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("fresh write did not reach its fixture");

            let read_answer = tokio::time::timeout(Duration::from_secs(30), runner.run(read_req)).await;
            let write_waited = !write_task.is_finished();
            std::fs::write(home.join("release-write"), "")?;
            let RunAnswer::Done { result: r3 } =
                read_answer.expect("warm read waited for the fresh write")
            else {
                panic!("expected concurrent read done");
            };
            assert!(write_waited, "fresh write finished before it was released");
            assert_eq!(r3["fields"]["mode"], "warm");
            assert_eq!(r3["fields"]["pid"], r1["fields"]["pid"]);
            let RunAnswer::Done { result: w3 } = write_task.await.unwrap() else {
                panic!("expected slow write done");
            };
            assert_eq!(w3["fields"]["mode"], "fresh");
            assert_ne!(w3["fields"]["pid"], r1["fields"]["pid"]);

            Ok::<_, std::io::Error>(())
        }
        .await;
        result.unwrap();
    }

    #[tokio::test]
    async fn windows_admin_mode_starts_the_native_runner() {
        let home = tempfile::tempdir().unwrap();
        let state = home.path().join(".local/state/dreamference");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("vllm-18000.log"), "native runner fixture\n").unwrap();

        // Give the real native read worker its own protocol stream, separate from libtest output.
        let launcher = home.path().join("ragon.exe");
        std::os::unix::fs::symlink(
            std::env::current_exe().unwrap(),
            home.path().join("runner-tests"),
        )
        .unwrap();
        std::fs::write(
            &launcher,
            r#"#!/bin/sh
[ "$#" = 2 ] && [ "$1" = admin-exec ] && [ "$2" = --read-worker ] || exit 1
export RAGON_NATIVE_ADMIN_TEST=1
exec "$HOME/runner-tests" --exact admin::runtime::tests::native_admin_worker_fixture --nocapture 3>&1 1>/dev/null
"#,
        )
        .unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();

        let runner = resolve_admin_executable_for(home.path(), &launcher, None, None, true).unwrap();
        let worker = super::super::warm_worker::WarmReadWorker::new(
            home.path().to_path_buf(),
            runner,
            std::time::Duration::from_secs(5),
        );
        let answer = worker
            .query(&json!({"action": "server.logs", "inputs": {"port": 18000, "lines": 10}}), RESPONSE_CAP)
            .await
            .expect("Windows Admin must start its native read worker without ragon-admin");
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["fields"]["items"][0]["text"], "native runner fixture");
    }

    #[test]
    fn native_admin_worker_fixture() {
        if std::env::var_os("RAGON_NATIVE_ADMIN_TEST").is_none() {
            return;
        }
        let home = ragon_node_locator::home_dir().unwrap();
        let mut input = std::io::stdin().lock();
        let mut output = std::fs::OpenOptions::new().write(true).open("/dev/fd/3").unwrap();
        assert_eq!(super::super::native_runner::run_read_worker_io(&home, &mut input, &mut output), 0);
    }

    #[test]
    fn windows_admin_native_fallback_skips_the_advisor_program() {
        let home = tempfile::tempdir().unwrap();
        let launcher = home.path().join("ragon.exe");
        std::fs::write(&launcher, "native fixture").unwrap();
        std::fs::create_dir(home.path().join("advisor-runtime")).unwrap();
        std::fs::write(home.path().join("ragon-admin.exe"), "Advisor fixture").unwrap();

        let runner = resolve_admin_executable_for(home.path(), &launcher, None, None, true).unwrap();
        assert_eq!(runner, launcher);
    }

    #[test]
    fn resolve_admin_executable_covers_windows_and_macos_install_paths() {
        let root = std::env::temp_dir().join(format!("ragon-admin-paths-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();

        // 1. Windows: missing binary falls back to `.local/bin/ragon-admin.exe` (!is_file()).
        let win_home = root.join("win-home");
        let win_launcher = root.join("win-app/ragon.exe");
        std::fs::create_dir_all(&win_home).unwrap();
        let fallback_win =
            resolve_admin_executable_for(&win_home, &win_launcher, None, None, true).unwrap();
        assert_eq!(fallback_win, win_home.join(".local/bin/ragon-admin.exe"));
        assert!(!fallback_win.is_file());

        // Windows PATH discovery (`;`-separated) with `.cmd` and `.exe` precedence.
        let win_path_a = root.join("win-path-a");
        let win_path_b = root.join("win-path-b");
        std::fs::create_dir_all(&win_path_a).unwrap();
        std::fs::create_dir_all(&win_path_b).unwrap();
        let cmd_bin = win_path_a.join("ragon-admin.cmd");
        std::fs::write(&cmd_bin, "@echo off\r\n").unwrap();
        let joined_win_path = format!("{};{}", win_path_a.display(), win_path_b.display());
        assert_eq!(
            resolve_admin_executable_for(
                &win_home,
                &win_launcher,
                None,
                Some(OsStr::new(&joined_win_path)),
                true
            ).unwrap(),
            cmd_bin
        );
        let exe_on_path = win_path_b.join("ragon-admin.exe");
        std::fs::write(&exe_on_path, "mz").unwrap();
        assert_eq!(
            resolve_admin_executable_for(
                &win_home,
                &win_launcher,
                None,
                Some(OsStr::new(&joined_win_path)),
                true
            ).unwrap(),
            cmd_bin
        );
        let exe_in_first = win_path_a.join("ragon-admin.exe");
        std::fs::write(&exe_in_first, "mz").unwrap();
        assert_eq!(
            resolve_admin_executable_for(
                &win_home,
                &win_launcher,
                None,
                Some(OsStr::new(&joined_win_path)),
                true
            ).unwrap(),
            exe_in_first
        );

        // Windows sibling of `ragon.exe` beats PATH.
        std::fs::create_dir_all(win_launcher.parent().unwrap()).unwrap();
        let win_sibling = win_launcher.parent().unwrap().join("ragon-admin.exe");
        std::fs::write(&win_sibling, "mz").unwrap();
        assert_eq!(
            resolve_admin_executable_for(
                &win_home,
                &win_launcher,
                None,
                Some(OsStr::new(&joined_win_path)),
                true
            ).unwrap(),
            win_sibling
        );

        // Windows AppData\Local venv\Scripts beats launcher sibling.
        let win_appdata = win_home.join("AppData/Local/dreamference/venv/Scripts/ragon-admin.exe");
        std::fs::create_dir_all(win_appdata.parent().unwrap()).unwrap();
        std::fs::write(&win_appdata, "mz").unwrap();
        assert_eq!(
            resolve_admin_executable_for(
                &win_home,
                &win_launcher,
                None,
                Some(OsStr::new(&joined_win_path)),
                true
            ).unwrap(),
            win_appdata
        );

        // Explicit RAGON_ADMIN_BIN override wins over all locations.
        let win_override = root.join("override-ragon-admin.exe");
        let missing = resolve_admin_executable_for(&win_home, &win_launcher, Some(win_override.as_os_str()), Some(OsStr::new(&joined_win_path)), true).unwrap_err();
        assert!(missing.to_string().contains(win_override.to_str().unwrap()), "nothing else is taken for it: {missing}");
        std::fs::write(&win_override, "mz").unwrap();
        assert_eq!(
            resolve_admin_executable_for(
                &win_home,
                &win_launcher,
                Some(win_override.as_os_str()),
                Some(OsStr::new(&joined_win_path)),
                true
            ).unwrap(),
            win_override
        );

        // 2. macOS: venv without `.local/bin/ragon-admin` symlink, Application Support venv, and PATH.
        let mac_home = root.join("mac-home");
        let mac_launcher = root.join("Ragon.app/Contents/MacOS/ragon");
        std::fs::create_dir_all(&mac_home).unwrap();
        let mac_path_dir = root.join("opt-homebrew-bin");
        std::fs::create_dir_all(&mac_path_dir).unwrap();
        let mac_brew = mac_path_dir.join("ragon-admin");
        std::fs::write(&mac_brew, "#!/bin/sh\n").unwrap();
        assert_eq!(
            resolve_admin_executable_for(
                &mac_home,
                &mac_launcher,
                None,
                Some(mac_path_dir.as_os_str()),
                false
            ).unwrap(),
            mac_brew
        );

        let mac_app_support =
            mac_home.join("Library/Application Support/dreamference/venv/bin/ragon-admin");
        std::fs::create_dir_all(mac_app_support.parent().unwrap()).unwrap();
        std::fs::write(&mac_app_support, "#!/bin/sh\n").unwrap();
        assert_eq!(
            resolve_admin_executable_for(
                &mac_home,
                &mac_launcher,
                None,
                Some(mac_path_dir.as_os_str()),
                false
            ).unwrap(),
            mac_app_support
        );

        let mac_share_venv = mac_home.join(".local/share/dreamference/venv/bin/ragon-admin");
        std::fs::create_dir_all(mac_share_venv.parent().unwrap()).unwrap();
        std::fs::write(&mac_share_venv, "#!/bin/sh\n").unwrap();
        assert_eq!(
            resolve_admin_executable_for(
                &mac_home,
                &mac_launcher,
                None,
                Some(mac_path_dir.as_os_str()),
                false
            ).unwrap(),
            mac_share_venv
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// #6465: the sidecar archive puts the Advisor's `ragon-admin.exe` into the node's `bin`, which
    /// install.ps1 also puts on `PATH`. A Python for Linux nodes runs behind it: it never serves Admin mode.
    struct AdvisorNode {
        root: tempfile::TempDir,
        home: PathBuf,
        launcher: PathBuf,
        program: PathBuf,
    }

    fn advisor_node() -> AdvisorNode {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
        let bin = root.path().join("current/bin");
        std::fs::create_dir_all(bin.join("advisor-runtime")).unwrap();
        std::fs::write(bin.join("advisor-runtime/python.exe"), "mz").unwrap();
        let program = bin.join("ragon-admin.exe");
        std::fs::write(&program, "mz").unwrap();
        AdvisorNode { home, launcher: bin.join("ragon.exe"), program, root }
    }

    #[test]
    fn windows_admin_mode_skips_the_advisor_program_beside_the_launcher() {
        let node = advisor_node();
        let elsewhere = node.root.path().join("elsewhere/ragon.exe");
        let without = resolve_admin_executable_for(&node.home, &elsewhere, None, None, true).unwrap();
        assert!(!without.is_file());
        assert_eq!(resolve_admin_executable_for(&node.home, &node.launcher, None, None, true).unwrap(), without);
    }

    #[test]
    fn windows_admin_mode_skips_the_advisor_program_on_path() {
        let node = advisor_node();
        let elsewhere = node.root.path().join("elsewhere/ragon.exe");
        let without = resolve_admin_executable_for(&node.home, &elsewhere, None, None, true).unwrap();
        let bin = node.program.parent().unwrap();
        for launcher in [&elsewhere, &node.launcher] {
            assert_eq!(resolve_admin_executable_for(&node.home, launcher, None, Some(bin.as_os_str()), true).unwrap(), without);
        }
        // A Python install further on in PATH is still found.
        let venv = node.root.path().join("venv/Scripts");
        std::fs::create_dir_all(&venv).unwrap();
        std::fs::write(venv.join("ragon-admin.exe"), "mz").unwrap();
        let path = format!("{};{}", bin.display(), venv.display());
        assert_eq!(
            resolve_admin_executable_for(&node.home, &node.launcher, None, Some(OsStr::new(&path)), true).unwrap(),
            venv.join("ragon-admin.exe")
        );
    }

    #[test]
    fn windows_admin_mode_takes_the_program_that_the_user_names_beside_the_advisor() {
        let node = advisor_node();
        let named = node.root.path().join("mine/ragon-admin.exe");
        std::fs::create_dir_all(named.parent().unwrap()).unwrap();
        std::fs::write(&named, "mz").unwrap();
        // The Advisor's own program too, when it is named.
        for chosen in [&named, &node.program] {
            assert_eq!(
                &resolve_admin_executable_for(&node.home, &node.launcher, Some(chosen.as_os_str()), None, true).unwrap(),
                chosen
            );
        }
    }

    #[test]
    fn windows_admin_mode_takes_a_python_install_beside_the_advisor() {
        let node = advisor_node();
        let venv = node.home.join(".local/share/dreamference/venv/Scripts/ragon-admin.exe");
        std::fs::create_dir_all(venv.parent().unwrap()).unwrap();
        std::fs::write(&venv, "mz").unwrap();
        let path = node.program.parent().unwrap().as_os_str();
        assert_eq!(resolve_admin_executable_for(&node.home, &node.launcher, None, Some(path), true).unwrap(), venv);
    }

    #[test]
    fn windows_admin_mode_names_no_file_when_the_advisor_program_is_in_the_users_own_bin() {
        let node = advisor_node();
        let bin = node.home.join(".local/bin");
        std::fs::create_dir_all(bin.join("advisor-runtime")).unwrap();
        std::fs::write(bin.join("ragon-admin.exe"), "mz").unwrap();
        for path in [None, Some(bin.as_os_str())] {
            let answer = resolve_admin_executable_for(&node.home, &node.launcher, None, path, true).unwrap();
            assert!(!answer.is_file(), "PATH {path:?}: {answer:?}");
        }
        // A Python install is still found, and so is what the user names.
        let venv = node.home.join(".local/share/dreamference/venv/Scripts/ragon-admin.exe");
        std::fs::create_dir_all(venv.parent().unwrap()).unwrap();
        std::fs::write(&venv, "mz").unwrap();
        assert_eq!(resolve_admin_executable_for(&node.home, &node.launcher, None, None, true).unwrap(), venv);
        let named = bin.join("ragon-admin.exe");
        assert_eq!(resolve_admin_executable_for(&node.home, &node.launcher, Some(named.as_os_str()), None, true).unwrap(), named);
    }

    #[cfg(unix)]
    #[test]
    fn windows_admin_mode_skips_a_link_to_the_advisor_program() {
        use std::os::unix::fs::symlink;
        let node = advisor_node();
        let shouted = node.root.path().join("shouted/Ragon-Admin.EXE");
        std::fs::create_dir_all(shouted.with_file_name("advisor-runtime")).unwrap();
        std::fs::write(&shouted, "mz").unwrap();
        let python = node.root.path().join("python/ragon-admin.exe");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, "mz").unwrap();
        let elsewhere = node.root.path().join("elsewhere/ragon.exe");
        for dir in [".local/share/dreamference/venv/Scripts", ".local/bin"] {
            let link = node.home.join(dir).join("ragon-admin.exe");
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            for program in [&node.program, &shouted] {
                symlink(program, &link).unwrap();
                let answer = resolve_admin_executable_for(&node.home, &elsewhere, None, None, true).unwrap();
                assert!(!answer.is_file(), "{link:?} to {program:?}: {answer:?}");
                // Linux and Mac follow the link as before, and so does Windows when the user names it.
                let unix = link.with_file_name("ragon-admin");
                symlink(program, &unix).unwrap();
                let path = unix.parent().unwrap().as_os_str();
                assert_eq!(resolve_admin_executable_for(&node.home, &elsewhere, None, Some(path), false).unwrap(), unix);
                assert_eq!(resolve_admin_executable_for(&node.home, &elsewhere, Some(link.as_os_str()), None, true).unwrap(), link);
                std::fs::remove_file(&unix).unwrap();
                std::fs::remove_file(&link).unwrap();
            }
            // A link to a Python install's program is taken.
            symlink(&python, &link).unwrap();
            assert_eq!(resolve_admin_executable_for(&node.home, &elsewhere, None, None, true).unwrap(), link);
            std::fs::remove_file(&link).unwrap();
        }
    }

    #[test]
    fn mac_node_admin_mode_falls_back_to_the_launcher() {
        let home = tempfile::tempdir().unwrap();
        let launcher = home.path().join("ragon");
        let node_id = home.path().join(".config/dreamference/node-id");
        std::fs::create_dir_all(node_id.parent().unwrap()).unwrap();
        std::fs::write(&launcher, "launcher").unwrap();
        std::fs::write(&node_id, "11111111-1111-4111-8111-111111111111\n").unwrap();
        let python = home.path().join(".local/bin/ragon-admin");
        let resolve = |mac| resolve_admin_executable_on(home.path(), &launcher, None, None, false, mac).unwrap();
        assert_eq!(resolve(false), python, "Linux nodes use ragon-admin");
        assert_eq!(resolve(true), launcher, "Mac nodes use admin-exec without ragon-admin");
        std::fs::remove_file(node_id).unwrap();
        assert_eq!(resolve(true), python, "a Mac client uses ragon-admin");
    }

    #[test]
    fn linux_and_mac_admin_mode_look_at_no_advisor_runtime() {
        let node = advisor_node();
        let program = node.program.with_file_name("ragon-admin");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        let elsewhere = node.root.path().join("elsewhere/ragon");
        let path = program.parent().unwrap().as_os_str();
        assert_eq!(resolve_admin_executable_for(&node.home, &node.launcher, None, None, false).unwrap(), program);
        assert_eq!(resolve_admin_executable_for(&node.home, &elsewhere, None, Some(path), false).unwrap(), program);
    }

    /// What the page gets: with the Advisor's program there, the answers of a node without any `ragon-admin`.
    #[tokio::test]
    async fn windows_admin_mode_answers_beside_the_advisor_as_without_a_ragon_admin() {
        let node = advisor_node();
        let id = "11111111-1111-4111-8111-111111111111";
        std::fs::write(node.home.join(".config/dreamference/node-id"), id).unwrap();
        let started = node.root.path().join("started");
        std::fs::write(&node.program, format!(
            "#!/bin/sh\n: > '{}'\n[ \"$2\" = --read-worker ] && exit 2\necho '{{\"ok\":false,\"summary\":\"This node runs Windows; this action needs Linux for now.\"}}'\n",
            started.display()
        )).unwrap();
        std::fs::set_permissions(&node.program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bin = node.program.parent().unwrap().to_path_buf();
        let elsewhere = node.root.path().join("elsewhere/ragon.exe");
        let mut without = None;
        for (launcher, path) in [(elsewhere.clone(), None), (node.launcher.clone(), None), (elsewhere, Some(bin))] {
            let server = Server::new(Config::for_test(&node.home, launcher.clone(), 3100)).unwrap();
            let place = format!("{launcher:?}, PATH {path:?}");
            let home = node.home.clone();
            let native = launcher.clone();
            let resolver: super::super::warm_worker::ExecutableResolver = Arc::new(move || {
                resolve_admin_executable_for(&home, &launcher, None, path.as_deref().map(Path::as_os_str), true)
            });
            let runtime = LocalRuntime {
                home: node.home.clone(),
                windows: true,
                launcher: native,
                resolver: resolver.clone(),
                catalogue: server.policy.admin_actions.clone(),
                member_reads: Arc::new(Semaphore::new(MEMBER_PLACES)),
                member_changes: Arc::new(Semaphore::new(MEMBER_PLACES)),
                locks: server.admin.shared_state(),
                read_worker: Arc::new(super::super::warm_worker::WarmReadWorker::with_resolver(node.home.clone(), resolver, ACTION_TIMEOUT)),
            };
            let mut said = Vec::new();
            // As the page asks (with a key) and as another part of the server does.
            for (action, key) in [("server.options", ""), ("server.options", "fixture-request"), ("airgap.set", "fixture-request")] {
                let request = RunRequest {
                    node: id.into(), action: action.into(), inputs: json!({}), risk: "read".into(), job: false, step_up: false,
                    request_key: key.into(), admin_id: "sample".into(), admin_name: "sample".into(),
                };
                said.push(match runtime.run(request).await {
                    RunAnswer::Unavailable => "unavailable".to_string(),
                    RunAnswer::Failed { reason } => format!("failed: {reason}"),
                    RunAnswer::Done { result } => format!("done: {result}"),
                    _ => "another answer".to_string(),
                });
            }
            assert_eq!(&said, without.get_or_insert_with(|| said.clone()), "{place}");
            assert!(matches!(runtime.board_list(None).await, Err(JobError::Unavailable)), "{place}");
            assert!(!started.exists(), "the Advisor's program was started: {place}");
        }
    }

    /// What the user named, and only that: another installation never stands in for it.
    #[test]
    fn an_override_that_leads_to_no_file_is_refused_by_its_name() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let installed = home.join(".local/bin/ragon-admin");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::write(&installed, "#!/bin/sh\n").unwrap();
        let named = root.path().join("chosen/ragon-admin.exe");
        for windows in [false, true] {
            for value in [named.as_os_str(), OsStr::new("no-such-ragon-admin")] {
                let answer = format!("{:?}", resolve_admin_executable_for(&home, &root.path().join("ragon"), Some(value), None, windows));
                assert!(answer.starts_with("Err(") && answer.contains(value.to_str().unwrap()), "windows {windows}, {value:?}: {answer}");
            }
        }
    }

    #[tokio::test]
    async fn installed_venv_runner_without_local_bin_symlink_serves_warm_reads_availability_and_fresh_writes() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        let config = home.join(".config/dreamference");
        let venv_bin = home.join("Library/Application Support/dreamference/venv/bin");
        let result = async {
            std::fs::create_dir_all(&config)?;
            let id = "11111111-1111-4111-8111-111111111111";
            std::fs::write(config.join("node-id"), id)?;
            let server = Server::new(Config::for_test(home, home.join("ragon"), 3103))?;
            install(&server, home);
            let runner = server.admin.parts().runner.clone();

            // Before `ragon-admin` is installed anywhere under `home`, availability and reads fail closed.
            assert!(runner.availability(id.into()).await.is_none());
            let read_req = RunRequest {
                node: id.into(),
                action: "labs.list".into(),
                inputs: json!({}),
                risk: "read".into(),
                job: false,
                step_up: false,
                request_key: String::new(),
                admin_id: "sample".into(),
                admin_name: "sample".into(),
            };
            assert!(matches!(runner.run(read_req.clone()).await, RunAnswer::Unavailable));

            // Install `ragon-admin` in macOS Application Support venv (no `.local/bin` link) after startup.
            std::fs::create_dir_all(&venv_bin)?;
            let script = venv_bin.join("ragon-admin");
            write_warm_admin_fixture(
                &script,
                r#"import json, os, sys

def answer(req, mode):
    if req.get("op") == "availability":
        return {
            "ok": True,
            "fields": {
                "platform": "darwin",
                "actions": {"labs.list": {"state": "ready", "pid": os.getpid(), "mode": mode}},
            },
        }
    return {
        "ok": True,
        "fields": {
            "pid": os.getpid(),
            "mode": mode,
            "userprofile_matches_home": os.environ.get("USERPROFILE") == os.environ.get("HOME"),
            "utf8": os.environ.get("PYTHONUTF8"),
        },
    }

if sys.argv[1:] == ["admin-exec", "--read-worker"]:
    for raw in sys.stdin:
        req = json.loads(raw)
        rid = req.pop("_rid", None)
        rep = answer(req, "warm")
        if rid is not None:
            rep["_rid"] = rid
        sys.stdout.write(json.dumps(rep) + "\n")
        sys.stdout.flush()
    sys.exit(0)

if sys.argv[1:] == ["admin-exec"]:
    req = json.loads(sys.stdin.read())
    sys.stdout.write(json.dumps(answer(req, "fresh")) + "\n")
    sys.exit(0)

sys.exit(2)
"#,
            )?;

            let avail = runner.availability(id.into()).await.expect("availability resolved");
            let warm_pid = avail["labs.list"]["pid"].as_i64().unwrap();
            assert_eq!(avail["labs.list"]["mode"], "warm");

            let RunAnswer::Done { result: r1 } = runner.run(read_req.clone()).await else {
                panic!("expected warm read done");
            };
            assert_eq!(r1["fields"]["pid"].as_i64(), Some(warm_pid));
            assert_eq!(r1["fields"]["userprofile_matches_home"], json!(true));
            assert_eq!(r1["fields"]["utf8"], json!("1"));

            let write_req = RunRequest {
                action: "labs.set".into(),
                inputs: json!({"switch": "sample", "on": true}),
                risk: "change".into(),
                ..read_req
            };
            let RunAnswer::Done { result: w1 } = runner.run(write_req).await else {
                panic!("expected fresh write done");
            };
            assert_eq!(w1["fields"]["mode"], json!("fresh"));
            assert_ne!(w1["fields"]["pid"].as_i64(), Some(warm_pid));
            assert_eq!(w1["fields"]["userprofile_matches_home"], json!(true));

            Ok::<_, std::io::Error>(())
        }
        .await;
        result.unwrap();
    }

    #[test]
    fn durable_receipt_maps_intent_changed_and_ownership_refusals_to_conflict() {
        let node = "11111111-1111-4111-8111-111111111111";
        let other_node = "22222222-2222-4222-8222-222222222222";
        let job = "feedface00000001";
        assert_eq!(
            classify_receipt_answer(&json!({ "ok": true, "node": node, "job": null }), node, "fleet.run"),
            Ok(DurableReceipt::None)
        );
        assert_eq!(
            classify_receipt_answer(
                &json!({ "ok": true, "node": node, "action": "fleet.run", "job": job }),
                node,
                "fleet.run"
            ),
            Ok(DurableReceipt::Replay(job.into()))
        );
        assert_eq!(
            classify_receipt_answer(
                &json!({ "ok": false, "refused": "intent_changed", "summary": "different inputs" }),
                node,
                "fleet.run"
            ),
            Ok(DurableReceipt::Conflict)
        );
        assert_eq!(
            classify_receipt_answer(
                &json!({ "ok": false, "refused": "ownership", "summary": "another node or action" }),
                node,
                "fleet.run"
            ),
            Ok(DurableReceipt::Conflict)
        );
        assert_eq!(
            classify_receipt_answer(
                &json!({ "ok": true, "node": node, "action": "update.run", "job": job }),
                node,
                "fleet.run"
            ),
            Ok(DurableReceipt::Conflict)
        );
        assert_eq!(
            classify_receipt_answer(
                &json!({ "ok": true, "node": other_node, "action": "fleet.run", "job": job }),
                node,
                "fleet.run"
            ),
            Ok(DurableReceipt::Conflict)
        );
    }
}
