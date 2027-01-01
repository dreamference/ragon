//! Native cross-platform Admin runner (`ragon admin-exec`, `--read-worker`, `--job <id>`).
//!
//! Windows and macOS nodes do not carry the Python `ragon-admin` wheel (WINDOWS_NODE WN1, MAC_NODE
//! MN1). Instead, the launcher binary (`ragon` / `ragon.exe`) implements the exact `admin-exec`
//! wire contract over this module so `ragon-web-server` executes local reads (on one warm
//! read-only worker) and changes/jobs (each in its own fresh process) identically across Linux,
//! Windows and macOS nodes.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use ragon_supervisor::mac_pictures;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::policy::{AdminCatalogue, AdminLists, POLICY_JSON, Policy};
use super::job_runner::{self, Ending, Files};
use super::{ask_actions, job_process, telemetry_export};

static NODE_VERSION: OnceLock<&'static str> = OnceLock::new();

const MAX_REQUEST_BYTES: usize = 1_048_576;
const READ_WORKER_GREETING: &str = "{\"ready\":true,\"mode\":\"read-only\"}\n";
const BAD_REQUEST_MSG: &str = "The request is not one JSON object with an action.";
const TOO_LARGE_MSG: &str = "The request is too large.";
const BUSY_UNREADABLE_MSG: &str = "Could not read the running job store on this node.";
const INTENT_CHANGED_MSG: &str = "This request id was already used for different inputs.";
const UNKNOWN_ACTION_MSG: &str = "This node does not know that action. Update it to use this page.";
const READ_ONLY_WORKER_MSG: &str =
    "The warm read-only worker refuses state-changing or job operations.";
const AIRGAPPED_MSG: &str = "This node is air-gapped.";
const NO_SOURCE_MSG: &str = "This node was installed without the source tree.";
const WRONG_NODE_MSG: &str = "This node is not the requested target.";
const NOT_LONG_MSG: &str = "This action does not run as a job.";
const NO_JOB_MSG: &str = "No such job on this node.";
const CERT_LIFECYCLE_MSG: &str = super::CERT_LIFECYCLE_UNAVAILABLE_REASON;

const NON_WARM_READ_ACTIONS: &[&str] = &[
    "diag.bundle",
    "audit.egress",
    "node.fetch",
    "fleet.run",
    "main-model.inspect",
];
const PURE_INSTRUCTION_READS: &[&str] = &[
    "host.root-helper.status",
    "host.root-helper.install",
    "host.root-helper.remove",
];
const RUNTIME_ROOT_ACTIONS: &[&str] = &[
    "host.setup",
    "host.root-helper.status",
    "host.root-helper.install",
    "host.root-helper.remove",
];
const LAB_SWITCHES: &[(&str, &str, &str, &str)] = &[
    (
        "dflash2",
        "labs",
        "Enable DFlash-2 speculative attention kernel when supported.",
        "Set switch off and restart the model server.",
    ),
    (
        "kv_fp8",
        "labs",
        "Store KV cache pages in FP8 precision.",
        "Set switch off and restart the model server.",
    ),
    (
        "shared_throttle",
        "accounts",
        "Use the same password throttle for every sign-in client on the primary.",
        "Switch it off here and restart the primary accounts service.",
    ),
];
const ALERT_KINDS: &[(&str, &str)] = &[
    ("nodeDown", "node-down"),
    ("diskFull", "disk-full"),
    ("memoryPressure", "memory-pressure"),
    ("backupFailed", "backup-failed"),
    ("updateFailed", "update-failed"),
];

fn embedded_catalogue() -> &'static AdminCatalogue {
    static CATALOGUE: OnceLock<AdminCatalogue> = OnceLock::new();
    CATALOGUE.get_or_init(|| {
        Policy::parse(POLICY_JSON)
            .expect("compiled policy.json")
            .admin_actions
    })
}

pub fn platform_code() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

fn resolve_home_env() -> PathBuf {
    ragon_node_locator::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn config_dir(home: &Path) -> PathBuf {
    home.join(".config").join("dreamference")
}

fn state_dir(home: &Path) -> PathBuf {
    home.join(".local").join("state").join("dreamference")
}

fn jobs_dir(home: &Path) -> PathBuf {
    state_dir(home).join("admin-jobs")
}

fn codex_home_dir(home: &Path) -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".ragon"))
}

pub(super) fn user_config_path(home: &Path) -> PathBuf {
    config_dir(home).join("config.toml")
}

fn now_iso_utc() -> String {
    let fmt = time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::now_utc()
        .format(&fmt)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

pub(super) fn refused(summary: &str, code: &str) -> Value {
    json!({
        "ok": false,
        "summary": summary,
        "fields": {},
        "log": [],
        "once": {},
        "refused": code,
    })
}

fn greyed(reason: &str, code: Option<&str>) -> Value {
    let mut out = json!({
        "ok": false,
        "summary": reason,
        "fields": {},
        "log": [],
        "once": {},
        "greyed": true,
        "reason": reason,
    });
    if let Some(c) = code {
        out["refused"] = json!(c);
    }
    out
}

pub(super) fn ok_answer(summary: impl Into<String>, fields: Value) -> Value {
    json!({
        "ok": true,
        "summary": summary.into(),
        "fields": fields,
        "log": [],
        "once": {},
    })
}

fn valid_hex_len(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_node_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn read_json_file(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// A state object that will be written back. An absent file can start empty.
fn state_object_to_change(path: &Path) -> Option<serde_json::Map<String, Value>> {
    match ragon_airgapped::read_file(path) {
        None => Some(serde_json::Map::new()),
        Some(text) => serde_json::from_str(&text.ok()?).ok(),
    }
}

pub(super) fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_with(path, |file| file.write_all(bytes))
}

pub(super) fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), rand::random::<u32>()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

pub(super) fn atomic_write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    let mut text = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    text.push(b'\n');
    atomic_write_bytes(path, &text)
}

fn read_node_id(home: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(crate::cli::admin_node_id_file(home)).ok()?;
    let trimmed = raw.trim();
    valid_node_id(trimmed).then(|| trimmed.to_string())
}

fn known_node_ids(home: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(local) = read_node_id(home) {
        out.push(local);
    }
    if let Ok(entries) = std::fs::read_dir(config_dir(home).join("nodes")) {
        let mut names: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            if let Some(val) = read_json_file(&entry.path())
                && !crate::policy::unpaired_record(&val)
                && let Some(id) = val.get("node").and_then(Value::as_str)
                && valid_node_id(id)
                && !out.iter().any(|k| k == id)
                && !names.iter().any(|k| k == id)
            {
                names.push(id.to_string());
            }
        }
        names.sort();
        out.extend(names);
    }
    out
}

/// The first of `files` that sets the air gap, or cannot be read.
fn sets_airgap(files: &[PathBuf]) -> Option<&PathBuf> {
    files.iter().find(|file| {
        ragon_airgapped::read_file(file).is_some_and(|text| {
            let read = [((*file).clone(), text)];
            ragon_airgapped::resolve_read(None, None, &read).level == ragon_airgapped::Level::On
        })
    })
}

/// The user-level files beside the one Admin writes: on Windows the one in the folder that `HOME` names.
fn old_config_paths(home: &Path) -> Vec<PathBuf> {
    ragon_airgapped::with_old_home(&user_config_path(home)).split_off(1)
}

/// Whether this process's environment holds the node at `on`, read as every other part reads it: in
/// any capitals, and a value that is not a level counts as `on`.
fn environment_sets_airgap() -> bool {
    let value = std::env::var_os(ragon_airgapped::ENV_VAR);
    let value = value.as_deref().map(std::ffi::OsStr::to_string_lossy);
    ragon_airgapped::resolve_read(None, value.as_deref(), &[]).level == ragon_airgapped::Level::On
}

/// The strictest of Admin's own file and the environment: an `off` in one does not lift an `on` in the other.
fn node_airgap_level(home: &Path) -> String {
    let files = ragon_airgapped::with_old_home(&user_config_path(home));
    let on = sets_airgap(&files).is_some() || environment_sets_airgap();
    if on { "on" } else { "off" }.to_string()
}

fn is_developer_action(action: &str) -> bool {
    matches!(
        action,
        "audit.egress" | "codex.build" | "codex.test" | "desktop.build"
    ) || action.starts_with("swe-bench.")
}

fn has_source_tree(home: &Path) -> bool {
    home.join("codex").is_dir() || home.join("desktop").is_dir()
}

/// Start the native runner with the version displayed by the launcher.
pub fn run_cli_with_version(args: &[String], node_version: &'static str) -> i32 {
    NODE_VERSION.get_or_init(|| node_version);
    run_cli(args)
}

/// CLI entry point for `ragon admin-exec [--read-worker | --job <id>]`.
pub fn run_cli(args: &[String]) -> i32 {
    let home = resolve_home_env();
    let mut read_worker = false;
    let mut job_id: Option<String> = None;
    let mut work_id: Option<String> = None;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--read-worker" => {
                read_worker = true;
                idx += 1;
            }
            "--job" => {
                let Some(val) = args.get(idx + 1) else {
                    return 2;
                };
                job_id = Some(val.clone());
                idx += 2;
            }
            // What `--job` starts and holds (job_runner.rs).
            "--work" => {
                let Some(val) = args.get(idx + 1) else {
                    return 2;
                };
                work_id = Some(val.clone());
                idx += 2;
            }
            _ if let Some(val) = args[idx].strip_prefix("--job=") => {
                job_id = Some(val.to_string());
                idx += 1;
            }
            _ => return 2,
        }
    }
    if usize::from(read_worker) + usize::from(job_id.is_some()) + usize::from(work_id.is_some()) > 1 {
        return 1;
    }
    if read_worker {
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        let mut reader = stdin.lock();
        let mut writer = stdout.lock();
        return run_read_worker_io(&home, &mut reader, &mut writer);
    }
    if let Some(id) = job_id {
        return run_job(&home, &id);
    }
    if let Some(id) = work_id {
        if !valid_hex_len(&id, 16)
            || !read_json_file(&jobs_dir(&home).join(format!("{id}.json"))).is_some_and(|record| is_open(&record))
        {
            return 1;
        }
        let Ok(_lives) = job_runner::begin(&Files::new(jobs_dir(&home), &id)) else { return 1 };
        return execute_job(&home, &id);
    }
    let mut buf = Vec::new();
    if std::io::stdin()
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .is_err()
    {
        let _ = writeln!(std::io::stdout(), "{}", refused(BAD_REQUEST_MSG, "request"));
        return 0;
    }
    let answer = if buf.len() > MAX_REQUEST_BYTES {
        refused(TOO_LARGE_MSG, "request")
    } else {
        match serde_json::from_slice::<Value>(&buf) {
            Ok(val) if val.is_object() => run_one(&home, &val),
            _ => refused(BAD_REQUEST_MSG, "request"),
        }
    };
    let _ = writeln!(std::io::stdout(), "{answer}");
    let _ = std::io::stdout().flush();
    0
}

pub fn run_read_worker_io(
    home: &Path,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> i32 {
    if output.write_all(READ_WORKER_GREETING.as_bytes()).is_err() || output.flush().is_err() {
        return 1;
    }
    loop {
        match read_bounded_line_sync(input, MAX_REQUEST_BYTES) {
            Ok(None) => return 0,
            Err(()) => {
                let ans = refused(TOO_LARGE_MSG, "request");
                let _ = writeln!(output, "{ans}");
                let _ = output.flush();
            }
            Ok(Some(line)) => {
                let ans = match serde_json::from_str::<Value>(&line) {
                    Ok(mut req) if req.is_object() => {
                        let rid = req
                            .as_object_mut()
                            .and_then(|m| m.remove("_rid"))
                            .filter(|v| v.is_u64() || v.is_i64() || v.is_string());
                        let mut reply = if is_read_worker_allowed(&req) {
                            run_one(home, &req)
                        } else {
                            refused(READ_ONLY_WORKER_MSG, "read_only_worker")
                        };
                        if let (Some(id_val), Some(obj)) = (rid, reply.as_object_mut()) {
                            obj.insert("_rid".into(), id_val);
                        }
                        reply
                    }
                    _ => refused(BAD_REQUEST_MSG, "request"),
                };
                if writeln!(output, "{ans}").is_err() || output.flush().is_err() {
                    return 1;
                }
            }
        }
    }
}

fn read_bounded_line_sync(input: &mut dyn BufRead, cap: usize) -> Result<Option<String>, ()> {
    let mut out = Vec::new();
    let mut overflow = false;
    loop {
        let buf = input.fill_buf().map_err(|_| ())?;
        if buf.is_empty() {
            return if out.is_empty() && !overflow {
                Ok(None)
            } else {
                Err(())
            };
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if !overflow && out.len().saturating_add(pos) <= cap {
                out.extend_from_slice(&buf[..pos]);
            } else {
                overflow = true;
            }
            input.consume(pos + 1);
            if overflow {
                return Err(());
            }
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            return String::from_utf8(out).map(Some).map_err(|_| ());
        }
        let n = buf.len();
        if !overflow && out.len().saturating_add(n) <= cap {
            out.extend_from_slice(buf);
        } else {
            overflow = true;
        }
        input.consume(n);
    }
}

fn is_read_worker_allowed(request: &Value) -> bool {
    if let Some(op) = request.get("op").and_then(Value::as_str) {
        return match op {
            "availability" | "choices" | "show" => true,
            "job.receipt" => request.get("inline").and_then(Value::as_bool) == Some(true),
            _ => false,
        };
    }
    if request.get("op").is_some() || request.get("stepUp").and_then(Value::as_bool) == Some(true)
    {
        return false;
    }
    let Some(action) = request.get("action").and_then(Value::as_str) else {
        return false;
    };
    let inputs = request.get("inputs").unwrap_or(&Value::Null);
    if !inputs.is_object() && !inputs.is_null() {
        return false;
    }
    if NON_WARM_READ_ACTIONS.contains(&action) {
        return false;
    }
    let cat = embedded_catalogue();
    let Some(entry) = cat.actions().get(action) else {
        return false;
    };
    if entry.get("inherit").is_some() {
        return false;
    }
    let normalized_inputs = if inputs.is_object() {
        inputs.clone()
    } else {
        json!({})
    };
    let eff = cat.effective(action, &normalized_inputs);
    let root_ok = eff.root == "none" || PURE_INSTRUCTION_READS.contains(&action);
    eff.risk == "read" && !eff.long && !eff.cuts && root_ok
}

pub fn run_one(home: &Path, request: &Value) -> Value {
    if let Some(op) = request.get("op").and_then(Value::as_str) {
        return match op {
            "availability" => availability_op(home, request),
            "choices" => choices_op(home, request),
            "show" => run_action(home, request, true),
            "job.start" | "job.receipt" | "job.reserve" | "job.claimed" | "job.list"
            | "job.status" | "job.cancel" | "job.log" | "job.bundle" | "job.index"
            | "job.repair" | "job.unknown" => job_op(home, op, request),
            _ => refused(BAD_REQUEST_MSG, "request"),
        };
    }
    if request.get("op").is_some() {
        return refused(BAD_REQUEST_MSG, "request");
    }
    run_action(home, request, false)
}

fn valid_admin_obj(raw: Option<&Value>) -> bool {
    match raw {
        None => true,
        Some(Value::Object(map)) => {
            map.get("id").is_none_or(Value::is_string)
                && map.get("username").is_none_or(Value::is_string)
        }
        Some(_) => false,
    }
}

fn default_lists(home: &Path) -> AdminLists {
    let mut lists = AdminLists::new();
    let nodes = known_node_ids(home);
    if !nodes.is_empty() {
        lists.insert("node.list".into(), nodes);
    }
    lists.insert(
        "labs.list".into(),
        LAB_SWITCHES.iter().map(|(name, _, _, _)| (*name).into()).collect(),
    );
    lists.insert(
        "cert.list".into(),
        vec!["web".into(), "forge".into(), "accounts".into()],
    );
    lists
}

/// A model pick requires a complete inventory, even when the name contains no slash.
fn action_lists(home: &Path, entry: &Value) -> Result<AdminLists, String> {
    let mut lists = default_lists(home);
    if entry["inputs"].as_object().is_some_and(|fields| fields.values().any(|kind| kind == "pick:model.list")) {
        lists.insert("model.list".into(), list_local_models(home)?);
    }
    Ok(lists)
}

fn run_action(home: &Path, request: &Value, show_only: bool) -> Value {
    let Some(action) = request.get("action").and_then(Value::as_str) else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let inputs = match request.get("inputs") {
        None => json!({}),
        Some(val) if val.is_object() => val.clone(),
        Some(_) => return refused(BAD_REQUEST_MSG, "request"),
    };
    if request
        .get("stepUp")
        .is_some_and(|v| !v.is_boolean())
        || !valid_admin_obj(request.get("admin"))
    {
        return refused(BAD_REQUEST_MSG, "request");
    }
    let cat = embedded_catalogue();
    let Some(entry) = cat.actions().get(action) else {
        return refused(UNKNOWN_ACTION_MSG, "unknown_action");
    };
    if is_backup_mutation(action) {
        return greyed(BACKUP_UNAVAILABLE, None);
    }
    if !show_only && let Some(reason) = native_unavailable(action) {
        return greyed(reason, Some("unavailable"));
    }
    let lists = match action_lists(home, entry) {
        Ok(lists) => lists,
        Err(why) => return refused(&why, "unreadable"),
    };
    if let Err(err) = cat.vet_inputs(action, &inputs, &lists) {
        return refused(&err, "inputs");
    }
    if show_only {
        let cmd = format_command(action, &inputs);
        return ok_answer(cmd.clone(), json!({ "command": cmd }));
    }
    if let Some(key) = request.get("requestKey") {
        let Some(key_str) = key.as_str().filter(|s| valid_hex_len(s, 64)) else {
            return refused(BAD_REQUEST_MSG, "request");
        };
        // Receipts that cannot be read may hold this ID.
        if receipts_to_change(home).is_none_or(|receipts| receipts.contains_key(key_str)) {
            return refused(BUSY_UNREADABLE_MSG, "ownership");
        }
    }
    if let Some(blocked) = check_blocked(home, cat, action, entry, &inputs) {
        return blocked;
    }
    dispatch_native_action(home, action, &inputs)
}

/// Native Admin capability gaps. The same reason is shown before a click and when a client submits it.
fn native_unavailable(action: &str) -> Option<&'static str> {
    native_unavailable_on(action, cfg!(windows))
}

/// [`native_unavailable`] with the platform given (for the tests).
fn native_unavailable_on(action: &str, windows: bool) -> Option<&'static str> {
    match action {
        "night.status" | "night.every.list" | "night.enable" | "night.disable" | "night.pause"
        | "night.resume" | "night.every.add" | "night.every.drop" | "night.run" => {
            Some("Admin cannot manage the Night Shift scheduler on this node.")
        }
        "forge.status" | "forge.storage" | "forge.on" | "forge.off" => {
            Some("Admin cannot manage the Forge service on this node.")
        }
        "server.options" if windows => {
            Some("Server start options are managed with the local server command on this node.")
        }
        "server.stop" | "server.remove" => {
            Some("Manage the model server with the local server command on this node.")
        }
        "clear.model-cache" => Some("Admin cannot clear the model cache on this node."),
        "code.setup" | "docs.setup" => Some("Admin cannot set up sidecar indexes on this node."),
        "placement.show" | "placement.set" => {
            Some("Admin cannot access the active placement policy on this node.")
        }
        "metrics.history" | "monitor.history" | "energy.show" => {
            Some("Historical measurements are unavailable on this node.")
        }
        "host.root-helper.status" => Some("Admin cannot verify the root helper on this node."),
        "host.setup" => Some("Admin cannot perform host setup on this node."),
        _ => None,
    }
}

fn check_blocked(
    home: &Path,
    cat: &AdminCatalogue,
    action: &str,
    entry: &Value,
    inputs: &Value,
) -> Option<Value> {
    if let Some(spec) = entry.get("planned").and_then(Value::as_str) {
        let reason = format!("Comes with the {spec} work; not in this build yet.");
        return Some(greyed(&reason, None));
    }
    if matches!(action, "cert.renew" | "cert.revoke") {
        return Some(greyed(CERT_LIFECYCLE_MSG, Some("cert_lifecycle_unavailable")));
    }
    if is_developer_action(action) && !has_source_tree(home) {
        return Some(refused(NO_SOURCE_MSG, "no_source"));
    }
    let eff = cat.effective(action, inputs);
    if eff.network && node_airgap_level(home) != "off" {
        return Some(refused(AIRGAPPED_MSG, "airgapped"));
    }
    if let Some(reason) = native_unavailable(action) {
        return Some(greyed(reason, Some("unavailable")));
    }
    if !has_native_handler(action) {
        return Some(greyed(
            "This node's runner does not carry this action yet.",
            None,
        ));
    }
    None
}

fn format_command(action: &str, inputs: &Value) -> String {
    let mut parts = vec!["ragon".to_string()];
    parts.extend(action.split('.').map(str::to_string));
    if let Some(map) = inputs.as_object() {
        for (k, v) in map {
            match v {
                Value::Bool(true) => parts.push(format!("--{k}")),
                Value::Bool(false) | Value::Null => {}
                Value::String(s) => {
                    parts.push(format!("--{k}"));
                    parts.push(s.clone());
                }
                other => {
                    parts.push(format!("--{k}"));
                    parts.push(other.to_string());
                }
            }
        }
    }
    parts.join(" ")
}

pub fn has_native_handler(action: &str) -> bool {
    has_native_handler_on(action, platform_code())
}

fn has_native_handler_on(action: &str, platform: &str) -> bool {
    if matches!(action, "settings.get" | "settings.set") {
        return platform == "darwin";
    }
    matches!(
        action,
        "dashboard.summary"
            | "metrics.history"
            | "energy.show"
            | "quiet-hours.set"
            | "status"
            | "server.logs"
            | "server.stop"
            | "server.remove"
            | "logs"
            | "airgap.status"
            | "airgap.set"
            | telemetry_export::STATUS
            | telemetry_export::SET
            | telemetry_export::OFF
            | "searxng.status"
            | "google.status"
            | "images.status"
            | "voice.status"
            | "desktop.status"
            | "code.setup"
            | "docs.setup"
            | "labs.list"
            | "labs.set"
            | "node.id"
            | "node.status"
            | "node.list"
            | "fleet.tag.set"
            | "fleet.tag.remove"
            | "model.list"
            | "main-model.set"
            | "clear.model-cache"
            | "host.check"
            | "host.setup"
            | "host.root-helper.status"
            | "host.root-helper.install"
            | "host.root-helper.remove"
            | "diag.bundle"
            | "forge.status"
            | "forge.storage"
            | "forge.on"
            | "forge.off"
            | "cert.list"
            | "audit.search"
            | "audit.export"
            | "alerts.list"
            | "alerts.set"
            | "placement.show"
            | "placement.set"
            | "storage.usage"
            | "storage.clean"
            | "backup.status"
            | "backup.destinations"
            | "night.status"
            | "night.enable"
            | "night.disable"
            | "night.pause"
            | "night.resume"
            | "night.every.list"
            | "night.every.add"
            | "night.every.drop"
            | "night.run"
            | "endpoints"
            | "monitor.status"
            | "monitor.history"
    )
}

fn availability_op(home: &Path, request: &Value) -> Value {
    let has_source = match request.get("hasSource") {
        None => has_source_tree(home),
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return refused(BAD_REQUEST_MSG, "request"),
    };
    let platform = request
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or_else(|| platform_code());
    let airgapped = request
        .get("airgapped")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| node_airgap_level(home) != "off");

    let cat = embedded_catalogue();
    let mut actions_out = Map::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();

    let mut names: Vec<&String> = cat.actions().keys().collect();
    names.sort();
    for name in names {
        let entry = &cat.actions()[name];
        let root = entry["root"].as_str().unwrap_or("none");
        let risk = entry["risk"].as_str().unwrap_or("read");
        let long = entry.get("long").and_then(Value::as_bool).unwrap_or(false);
        let network = entry.get("network").and_then(Value::as_bool).unwrap_or(false);
        let handler = has_native_handler_on(name, platform);

        let (state, reason): (&str, Option<String>) =
            if root != "none" && !RUNTIME_ROOT_ACTIONS.contains(&name.as_str()) {
                if root == "manual" {
                    (
                        "manual",
                        Some("This action is a command a person runs as root on the node.".into()),
                    )
                } else {
                    (
                        "ticket",
                        Some("This action needs the root helper and runs through a root ticket.".into()),
                    )
                }
            } else if let Some(spec) = entry.get("planned").and_then(Value::as_str) {
                (
                    "planned",
                    Some(format!("Comes with the {spec} work; not in this build yet.")),
                )
            } else if is_backup_mutation(name) {
                ("not_wired", Some(BACKUP_UNAVAILABLE.into()))
            } else if matches!(name.as_str(), "cert.renew" | "cert.revoke") {
                ("lifecycle", Some(CERT_LIFECYCLE_MSG.into()))
            } else if let Some(reason) = native_unavailable(name) {
                ("not_wired", Some(reason.into()))
            } else if is_developer_action(name) && !has_source {
                ("no_source", Some(NO_SOURCE_MSG.into()))
            } else if airgapped && network {
                ("airgapped", Some(AIRGAPPED_MSG.into()))
            } else if !handler {
                (
                    "not_wired",
                    Some("This node's runner does not carry this action yet.".into()),
                )
            } else {
                ("ready", None)
            };

        let no_key = entry.get("noKey").and_then(Value::as_bool).unwrap_or(false);
        let cuts = entry.get("cuts").and_then(Value::as_bool).unwrap_or(false);
        let has_inherit = entry.get("inherit").is_some_and(|v| !v.is_null());
        let min_scope: Value = if no_key {
            Value::Null
        } else if risk == "danger" {
            json!("admin")
        } else if risk == "read" && !long && !has_inherit {
            json!("read")
        } else {
            json!("operate")
        };
        let warm_read = !NON_WARM_READ_ACTIONS.contains(&name.as_str())
            && !has_inherit
            && risk == "read"
            && !long
            && !cuts
            && (root == "none" || PURE_INSTRUCTION_READS.contains(&name.as_str()));
        *counts.entry(state.to_string()).or_insert(0) += 1;
        let mut row = json!({
            "state": state,
            "risk": risk,
            "long": long,
            "root": root,
            "network": network,
            "primaryOnly": name.starts_with("node.user.") || name.starts_with("node.group."),
            "noKey": no_key,
            "minScope": min_scope,
            "warmRead": warm_read,
            "cli": handler,
            "handler": handler,
        });
        if let Some(why) = reason {
            row["reason"] = json!(why);
        }
        actions_out.insert(name.clone(), row);
    }

    let ready_count = counts.get("ready").copied().unwrap_or(0);
    ok_answer(
        format!("{ready_count} ready action(s)"),
        json!({
            "platform": platform,
            "hasSource": has_source,
            "airgapped": airgapped,
            "actions": actions_out,
            "counts": counts,
        }),
    )
}

fn choices_op(home: &Path, request: &Value) -> Value {
    let Some(list_name) = request.get("list").and_then(Value::as_str).filter(|s| !s.is_empty())
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let values = match list_name {
        "model.list" => match list_local_models(home) {
            Ok(models) => models,
            Err(why) => return refused(&why, "unreadable"),
        },
        name => {
            let key = if name == "labs.switches" { "labs.list" } else { name };
            default_lists(home).remove(key).unwrap_or_default()
        }
    };
    let items: Vec<Value> = values
        .into_iter()
        .map(|v| json!({ "id": v, "label": v }))
        .collect();
    ok_answer(
        format!("{} choice(s)", items.len()),
        json!({ "list": list_name, "items": items }),
    )
}

// ---- Native action dispatch ---------------------------------------------------------------

fn model_port(home: &Path) -> u16 {
    read_json_file(&config_dir(home).join("node-advertise.json"))
        .and_then(|v| v.get("port").and_then(Value::as_u64))
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(8000)
}

fn model_port_online(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn configured_model(home: &Path) -> Option<String> {
    if let Some(adv) = read_json_file(&config_dir(home).join("node-advertise.json"))
        && let Some(m) = adv.get("model").and_then(Value::as_str).filter(|s| !s.is_empty())
    {
        return Some(m.to_string());
    }
    if let Ok(text) = std::fs::read_to_string(user_config_path(home))
        && let Ok(tbl) = text.parse::<toml::Table>()
        && let Some(m) = tbl.get("model").and_then(toml::Value::as_str).filter(|s| !s.is_empty())
    {
        return Some(m.to_string());
    }
    None
}

/// The models on the disk and in the settings; a folder that is not there has none, and one that
/// cannot be read is an error for the page.
fn list_local_models(home: &Path) -> Result<Vec<String>, String> {
    use std::io::ErrorKind::NotFound;
    let mut set = BTreeSet::new();
    for folder in [".local/share/dreamference/models", ".cache/huggingface/hub"] {
        let unread = |why: std::io::Error| format!("Could not read the model folder ~/{folder}: {why}.");
        let path = home.join(folder);
        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(why) if why.kind() == NotFound && path.symlink_metadata().is_err_and(|e| e.kind() == NotFound) => continue,
            Err(why) => return Err(unread(why)),
        };
        for entry in entries {
            let entry = entry.map_err(unread)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() && !name.starts_with('.') {
                let id = name
                    .strip_prefix("models--")
                    .map_or(name.clone(), |rest| rest.replace("--", "/"));
                set.insert(id);
            }
        }
    }
    if let Some(cfg_m) = configured_model(home) {
        set.insert(cfg_m);
    }
    Ok(set.into_iter().collect())
}

#[cfg(test)]
thread_local! {
    static TEST_DISK_BYTES: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

fn host_disk_bytes(path: &Path) -> (u64, u64) {
    #[cfg(test)]
    if let Some(reading) = TEST_DISK_BYTES.get() {
        return reading;
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        if let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) {
            let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) } == 0 {
                let bsize = stat.f_frsize as u64;
                let total = (stat.f_blocks as u64).saturating_mul(bsize);
                let free = (stat.f_bavail as u64).saturating_mul(bsize);
                if total > 0 {
                    return (free, total);
                }
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        let mut total = 0;
        let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
        if ok != 0 && total > 0 {
            return (free, total);
        }
    }
    let _ = path;
    (100_000_000_000, 500_000_000_000)
}

fn disk_problem(free: u64, total: u64) -> Option<Value> {
    (u128::from(free) * 10 < u128::from(total)).then(|| {
        let free_gb = free / 1_000_000_000;
        json!({ "kind": "disk-full", "freeGb": free_gb, "detail": format!("{free_gb} GB free") })
    })
}

/// `(used, installed)` in GB; None when this machine cannot be measured.
fn host_memory_gb() -> Option<(f64, f64)> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
            let mut total_kb: Option<u64> = None;
            let mut avail_kb: Option<u64> = None;
            for line in meminfo.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    total_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
                } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    avail_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
                }
            }
            if let (Some(t), Some(a)) = (total_kb, avail_kb)
                && t > 0
            {
                let total_gb = (t as f64) / 1_000_000.0;
                let used_gb = (t.saturating_sub(a) as f64) / 1_000_000.0;
                return Some(((used_gb * 10.0).round() / 10.0, (total_gb * 10.0).round() / 10.0));
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Some((used, total)) = mac_memory_bytes() {
        let gb = |bytes: u64| (bytes as f64 / 100_000_000.0).round() / 10.0;
        return Some((gb(used), gb(total)));
    }
    None
}

/// `(used, installed)`, "used" as Activity Monitor counts it: app, wired and compressed memory.
#[cfg(target_os = "macos")]
#[allow(deprecated)] // libc points `mach_host_self` to the mach2 crate
fn mac_memory_bytes() -> Option<(u64, u64)> {
    let mut total: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: `total` is the u64 that `hw.memsize` writes and `size` its length.
    let read = unsafe {
        libc::sysctlbyname(c"hw.memsize".as_ptr(), (&raw mut total).cast(), &mut size, std::ptr::null_mut(), 0)
    };
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // Each `mach_host_self` hands out one more reference to the host port: asked once per process.
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // SAFETY: no arguments; it returns this task's name for the host port.
    let host = *HOST.get_or_init(|| unsafe { libc::mach_host_self() });
    // SAFETY: `stats` is a vm_statistics64 and `count` its size in integers.
    let asked = unsafe {
        libc::host_statistics64(host, libc::HOST_VM_INFO64, (&raw mut stats).cast(), &mut count)
    };
    // SAFETY: sysconf only reads a system constant.
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    if read != 0 || asked != 0 || total == 0 {
        return None;
    }
    let app = u64::from(stats.internal_page_count).saturating_sub(u64::from(stats.purgeable_count));
    let pages = app + u64::from(stats.wire_count) + u64::from(stats.compressor_page_count);
    Some((pages.saturating_mul(page).min(total), total))
}

fn read_fleet_tags(home: &Path) -> Option<BTreeMap<String, Vec<String>>> {
    let legacy = state_dir(home).join("fleet-tags.json");
    let mut tags = ask_actions::read_tags(&legacy)?;
    // The canonical writer's edits take precedence for nodes it has already recorded.
    tags.extend(ask_actions::read_tags(&ask_actions::fleet_tags_path(home))?);
    Some(tags)
}

const BACKUP_UNAVAILABLE: &str = "Backups from this page require a Linux node in this version.";

fn is_backup_mutation(action: &str) -> bool {
    matches!(action, "backup.destination" | "backup.set" | "backup.now" | "backup.restore")
}

fn check_target_node(home: &Path, inputs: &Value) -> Result<String, Value> {
    let local = read_node_id(home).unwrap_or_default();
    let wanted = inputs.get("node").and_then(Value::as_str).unwrap_or_default();
    if local.is_empty() || local != wanted {
        return Err(refused(WRONG_NODE_MSG, "wrong_node"));
    }
    Ok(local)
}

fn dispatch_native_action(home: &Path, action: &str, inputs: &Value) -> Value {
    if let Some(reason) = native_unavailable(action) {
        return greyed(reason, Some("unavailable"));
    }
    match action {
        "dashboard.summary" => action_dashboard_summary(home),
        "status" | "monitor.status" | "endpoints" => action_server_status(home),
        "server.logs" | "logs" => action_logs(home, inputs),
        "quiet-hours.set" => action_quiet_hours_set(home, inputs),
        "airgap.status" => action_airgap_status(home),
        "airgap.set" => action_airgap_set(home, inputs),
        telemetry_export::STATUS | telemetry_export::SET | telemetry_export::OFF => {
            telemetry_export::act(home, action, inputs)
        }
        "searxng.status" | "google.status" | "images.status" | "voice.status"
        | "desktop.status" => action_sidecar_status(home, action),
        "labs.list" => action_labs_list(home),
        "labs.set" => action_labs_set(home, inputs),
        "node.id" => {
            let id = read_node_id(home).unwrap_or_default();
            ok_answer(id.clone(), json!({ "id": id }))
        }
        "node.status" | "node.list" => action_node_list(home),
        "settings.get" | "settings.set" => {
            action_mac_settings(home, mac_pictures::memory_gb(), action, inputs)
        }

        "fleet.tag.set" | "fleet.tag.remove" => action_fleet_tag(home, action, inputs),
        "model.list" => action_model_list(home),
        "main-model.set" => action_main_model_set(home, inputs),
        "host.check" => action_host_check(home),
        "host.root-helper.install" | "host.root-helper.remove" => {
            let cmd = if cfg!(windows) {
                "ragon.exe server status"
            } else {
                "sudo ragon server status"
            };
            ok_answer(
                "Run this command from an administrator shell on the node.",
                json!({ "manual": true, "command": cmd, "requiresLocalOperator": true }),
            )
        }
        "diag.bundle" => action_diag_bundle(home, inputs, None),
        "cert.list" => action_cert_list(home),
        "audit.search" | "audit.export" => action_audit(home, action, inputs),
        "alerts.list" => action_alerts_list(home),
        "alerts.set" => action_alerts_set(home, inputs),
        "storage.usage" => action_storage_usage(home, inputs),
        "storage.clean" => action_storage_clean(home, inputs),
        "backup.status" => action_backup_status(),
        "backup.destinations" => ok_answer(BACKUP_UNAVAILABLE, json!({ "node": inputs["node"], "items": [] })),
        "backup.destination" | "backup.set" | "backup.now" | "backup.restore" => {
            greyed(BACKUP_UNAVAILABLE, None)
        }
        _ => greyed("This node's runner does not carry this action yet.", None),
    }
}

fn action_mac_settings(home: &Path, memory_gb: Option<u32>, action: &str, inputs: &Value) -> Value {
    let server = inputs["section"] == "server";
    if action == "settings.get" {
        let offered = server && mac_pictures::available(memory_gb);
        let fields = if offered {
            vec![json!({
                "name": mac_pictures::FIELD,
                "kind": "bool",
                "value": mac_pictures::requested(home),
                "help": format!("Enable picture input. {}", mac_pictures::HELP),
                "restart": true,
            })]
        } else {
            Vec::new()
        };
        let note = if offered { "" } else if server {
            mac_pictures::UNAVAILABLE
        } else {
            "This section has no settings yet."
        };
        return ok_answer(note, json!({
            "section": inputs["section"], "fields": fields, "items": fields, "raw": "", "note": note,
        }));
    }
    let Some(values) = inputs["values"].as_object().filter(|values| server && values.len() == 1) else {
        return refused("This setting is not available on the node.", "inputs");
    };
    let Some(on) = values.get(mac_pictures::FIELD).and_then(Value::as_bool) else {
        return refused("This setting is not available on the node.", "inputs");
    };
    match mac_pictures::change(home, memory_gb, on) {
        Ok(()) => ok_answer(mac_pictures::RESTART, json!({"restart": true})),
        Err(why) => refused(&why, "inputs"),
    }
}

fn action_dashboard_summary(home: &Path) -> Value {
    dashboard_summary(home, ragon_supervisor::mac_chip::brand().as_deref())
}

fn dashboard_summary(home: &Path, chip: Option<&str>) -> Value {
    dashboard_summary_of(home, chip, host_memory_gb())
}

fn dashboard_summary_of(home: &Path, chip: Option<&str>, memory: Option<(f64, f64)>) -> Value {
    let node_id = read_node_id(home).unwrap_or_default();
    let port = model_port(home);
    let server_up = model_port_online(port);
    let (free_bytes, total_bytes) = host_disk_bytes(home);
    // Zero installed memory is the dashboard's "not measured", as the Python runner answers it.
    let (used_gb, total_gb) = memory.unwrap_or((0.0, 0.0));
    let level = node_airgap_level(home);
    let has_src = has_source_tree(home);
    let fleet_tags = read_fleet_tags(home).unwrap_or_default();
    let node_tags = fleet_tags.get(&node_id).cloned().unwrap_or_default();
    let problems: Vec<_> = disk_problem(free_bytes, total_bytes).into_iter().collect();
    ok_answer(
        format!("{} problem(s)", problems.len()),
        json!({
            "nodeId": node_id,
            "up": true,
            "version": NODE_VERSION.get().copied()
                .or_else(|| option_env!("RAGON_VERSION").filter(|version| !version.is_empty()))
                .unwrap_or(env!("CARGO_PKG_VERSION")),
            "platform": platform_code(),
            "hasSource": has_src,
            "sources": { "codex": has_src, "desktop": has_src },
            "airgapped": level != "off",
            "airgapLevel": level,
            "model": configured_model(home),
            "serverUp": server_up,
            "sessions": 0,
            "memory": { "usedGb": used_gb, "totalGb": total_gb },
            "gpu": { "name": chip, "inUse": server_up },
            "temperatureC": null,
            "watts": null,
            "disk": { "freeGb": free_bytes / 1_000_000_000, "totalGb": total_bytes / 1_000_000_000 },
            "lastBackup": { "state": "none", "when": null, "detail": "" },
            "bridges": { "signal": false, "telegram": crate::telegram_app::supervised_running(home), "discord": false, "matrix": false },
            "tags": node_tags,
            "fleetTags": fleet_tags,
            "history": [],
            "problems": problems,
        }),
    )
}

fn action_server_status(home: &Path) -> Value {
    server_status_of(home, host_memory_gb())
}

fn server_status_of(home: &Path, memory: Option<(f64, f64)>) -> Value {
    let port = model_port(home);
    let online = model_port_online(port);
    // Unknown is null, never a figure someone could take for enough.
    let avail_bytes = memory.map(|(used, total)| ((total - used).max(0.0) * 1_000_000_000.0) as u64);
    ok_answer(
        if online {
            "Model server readings"
        } else {
            "Model server readings unavailable"
        },
        json!({
            "port": port,
            "health": if online { "ok" } else { "down" },
            "sessions": 0,
            "queue": 0,
            "mem_available_bytes": avail_bytes,
        }),
    )
}

/// The model server's log: the service's own for the web home of a Windows node, else the one under `home`.
fn engine_log_file(home: &Path, port: u16, service_dir: Option<PathBuf>) -> PathBuf {
    service_dir
        .and_then(|dir| crate::primary_only::state_folder_in(&dir).ok())
        .map(|state| state.join(ragon_supervisor::cli::ENGINE_LOG))
        .unwrap_or_else(|| state_dir(home).join(format!("vllm-{port}.log")))
}

fn action_logs(home: &Path, inputs: &Value) -> Value {
    let limit = inputs
        .get("lines")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(100)
        .min(5000);
    let port = inputs
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or_else(|| model_port(home));
    let log_file = engine_log_file(home, port, crate::cli::admin_windows_node_dir(home));
    let lines: Vec<Value> = std::fs::read_to_string(log_file)
        .unwrap_or_default()
        .lines()
        .rev()
        .take(limit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .enumerate()
        .map(|(idx, text)| json!({ "sequence": idx, "time": "", "text": text }))
        .collect();
    ok_answer(
        format!("{} log line(s)", lines.len()),
        json!({ "items": lines, "events": lines }),
    )
}

fn action_quiet_hours_set(home: &Path, inputs: &Value) -> Value {
    let record = json!({
        "from": inputs.get("from").and_then(Value::as_str).unwrap_or(""),
        "to": inputs.get("to").and_then(Value::as_str).unwrap_or(""),
    });
    if atomic_write_json(&state_dir(home).join("quiet-hours.json"), &record).is_err() {
        return refused("Could not save quiet hours.", "config_unwritable");
    }
    ok_answer("Quiet hours updated.", json!({ "changed": true, "quiet_hours": record }))
}

fn sidecar_card(home: &Path, id: &str) -> Value {
    let present = state_dir(home).join(format!("sidecar-{id}.json")).is_file();
    json!({
        "id": id,
        "running": present,
        "enabled": present,
        "state": if present { "running" } else { "stopped" },
        "memoryBytes": null,
        "settings": {},
    })
}

fn action_sidecar_status(home: &Path, action: &str) -> Value {
    let id = action.split('.').next().unwrap_or("sidecar");
    let card = sidecar_card(home, id);
    ok_answer(format!("Sidecar {id} status."), card)
}

/// Check the rights needed to preserve the contents and replace the directory entry.
#[cfg(target_os = "macos")]
fn policy_entry_replaceable(path: &Path, _: &std::fs::Metadata) -> bool {
    use rustix::fs::{Access, AtFlags, CWD, accessat};
    // Darwin's extended faccessat modes (_READ_OK | _DELETE_OK, <sys/unistd.h>).
    // For deletion the kernel consults the parent as well, including ACLs and sticky ownership.
    let rights = Access::from_bits_retain((1 << 9) | (1 << 12));
    accessat(
        CWD,
        path,
        rights,
        AtFlags::EACCESS | AtFlags::SYMLINK_NOFOLLOW,
    )
    .is_ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn policy_entry_replaceable(path: &Path, file: &std::fs::Metadata) -> bool {
    use rustix::fs::{Access, AtFlags, CWD, accessat};
    use std::os::unix::fs::MetadataExt;
    let Some(dir) = path.parent() else {
        return false;
    };
    let Ok(parent) = dir.metadata() else {
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{StatxAttributes as Attr, StatxFlags, statx};
        // An immutable/append-only inode or a mounted file cannot be renamed over.
        let permits = |entry: &Path, blocked| {
            statx(CWD, entry, AtFlags::empty(), StatxFlags::empty()).is_ok_and(|info| {
                info.stx_attributes_mask.contains(blocked)
                    && !info.stx_attributes.intersects(blocked)
            })
        };
        let protected = Attr::IMMUTABLE | Attr::APPEND;
        if !permits(path, protected | Attr::MOUNT_ROOT) || !permits(dir, protected) {
            return false;
        }
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let owns_sticky_entry = parent.mode() & 0o1000 == 0 || parent.uid() == uid || file.uid() == uid;
    owns_sticky_entry && accessat(CWD, path, Access::READ_OK, AtFlags::EACCESS).is_ok()
}

#[cfg(windows)]
fn policy_entry_replaceable(path: &Path, file: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_DATA};
    !file.permissions().readonly()
        && std::fs::OpenOptions::new()
            .access_mode(DELETE | FILE_READ_DATA)
            .open(path)
            .is_ok()
}

/// The writer needs a sibling in this directory (or permission to create the missing directories).
fn can_replace_policy(path: &Path) -> bool {
    use std::io::ErrorKind::NotFound;
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && policy_entry_replaceable(path, &meta) => {}
        Err(why) if why.kind() == NotFound => {}
        _ => return false,
    }
    for dir in path.ancestors().skip(1) {
        match dir.metadata() {
            Err(why)
                if why.kind() == NotFound
                    && dir.symlink_metadata().is_err_and(|e| e.kind() == NotFound) =>
            {
                continue;
            }
            Ok(meta) if meta.is_dir() => {
                #[cfg(unix)]
                {
                    use rustix::fs::{Access, AtFlags, CWD, accessat};
                    return accessat(
                        CWD,
                        dir,
                        Access::WRITE_OK | Access::EXEC_OK,
                        AtFlags::EACCESS,
                    )
                    .is_ok();
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    use windows_sys::Win32::Storage::FileSystem::{
                        FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
                    };
                    let access = if Some(dir) == path.parent() {
                        FILE_ADD_FILE
                    } else {
                        FILE_ADD_SUBDIRECTORY
                    };
                    return std::fs::OpenOptions::new()
                        .access_mode(access)
                        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                        .open(dir)
                        .is_ok();
                }
            }
            _ => return false,
        }
    }
    false
}

fn action_airgap_status(home: &Path) -> Value {
    air_gap_status(home, telemetry_export::not_confirmed)
}

/// `not_confirmed`: why the telemetry export did not confirm the setting, also while none runs.
fn air_gap_status(home: &Path, not_confirmed: impl Fn(&Path) -> Option<String>) -> Value {
    let configured = node_airgap_level(home);
    let open = if configured == "on" { not_confirmed(home) } else { None };
    let level = if open.is_some() { "off".to_string() } else { configured.clone() };
    let env_held = environment_sets_airgap();
    let items: Vec<Value> = [
        "searxng", "google", "images", "voice", "codex", "code", "docs", "desktop",
    ]
    .into_iter()
    .map(|id| sidecar_card(home, id))
    .collect();
    let unconfirmed =
        open.map(|why| format!("Air-gap is set to on for this node, but not confirmed: {why}."));
    let mut answer = ok_answer(
        match &unconfirmed {
            Some(sentence) => sentence.clone(),
            None if level == "on" => "Air-gap is on for this node.".to_string(),
            None => "Air-gap is off for this node.".to_string(),
        },
        json!({
            "node": read_node_id(home),
            "level": level,
            "configured": configured,
            "tier": if env_held { "env" } else { "user" },
            "overrideTier": if env_held { Value::String("env".into()) } else { Value::Null },
            "writable": can_replace_policy(&user_config_path(home)),
            "lastAudit": null,
            "items": items,
        }),
    );
    if let Some(sentence) = unconfirmed {
        answer["fields"]["unconfirmed"] = Value::String(sentence);
    }
    answer
}

/// Admin does not answer "off" while a file that it does not write keeps the air gap on.
fn refused_by_old_home(files: &[PathBuf]) -> Option<Value> {
    let file = sets_airgap(files)?;
    let why = format!("Air-gap stays on: {} still says so. Change ragon_airgapped there first.", file.display());
    Some(refused(&why, "stricter_tier"))
}

fn action_airgap_set(home: &Path, inputs: &Value) -> Value {
    set_air_gap(home, inputs, telemetry_export::ended, telemetry_export::lifted)
}

/// `export_ended` is asked once the policy says "on": the change is confirmed after the export ended
/// and the next one has answered that it reads the air gap as on. `export_lifted` is told of "off".
fn set_air_gap(
    home: &Path,
    inputs: &Value,
    export_ended: impl Fn(&Path) -> Result<(), String>,
    export_lifted: impl Fn(&Path) -> Result<(), String>,
) -> Value {
    let Some(wanted) = inputs
        .get("level")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "on" | "off"))
    else {
        return refused("`level` is not one of the choices.", "inputs");
    };
    if wanted == "off" && environment_sets_airgap() {
        return refused(
            "Air-gap stays on: DREAMFERENCE_RAGON_AIRGAPPED holds this node air-gapped.",
            "stricter_tier",
        );
    }
    if wanted == "off"
        && let Some(refusal) = refused_by_old_home(&old_config_paths(home))
    {
        return refusal;
    }
    let path = user_config_path(home);
    if !can_replace_policy(&path) {
        return refused("Could not update the node air-gap configuration file.", "config_unwritable");
    }
    let mut table = match std::fs::read_to_string(&path) {
        Ok(text) => match text.parse::<toml::Table>() {
            Ok(table) => table,
            Err(_) => return refused("Could not parse the node air-gap configuration file.", "config_unwritable"),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(_) => return refused("Could not read the node air-gap configuration file.", "config_unwritable"),
    };
    table.insert("ragon_airgapped".into(), toml::Value::String(wanted.into()));
    let Ok(rendered) = toml::to_string(&table) else {
        return refused("Could not update the node air-gap configuration file.", "config_unwritable");
    };
    if atomic_write_bytes(&path, rendered.as_bytes()).is_err() {
        return refused("Could not update the node air-gap configuration file.", "config_unwritable");
    }
    if wanted == "on"
        && let Err(why) = export_ended(home)
    {
        return refused(
            &format!("The air-gap setting is saved, but Air-gap is not confirmed as on: {why}."),
            "export",
        );
    }
    if wanted == "off"
        && let Err(why) = export_lifted(home)
    {
        return refused(
            &format!("Air-gap is off for this node, but the telemetry export stays held: {why}."),
            "export",
        );
    }
    ok_answer(
        format!("Air-gap set to {wanted}."),
        json!({ "changed": true, "level": wanted }),
    )
}

fn action_labs_list(home: &Path) -> Value {
    let table = std::fs::read_to_string(user_config_path(home))
        .ok()
        .and_then(|t| t.trim_start_matches('\u{feff}').parse::<toml::Table>().ok())
        .unwrap_or_default();
    let switches: Vec<Value> = LAB_SWITCHES
        .iter()
        .map(|(name, section, effect, rollback)| {
            let on = table
                .get(*section)
                .and_then(toml::Value::as_table)
                .and_then(|settings| settings.get(*name))
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            json!({
                "name": name,
                "on": on,
                "effect": effect,
                "rollback": rollback,
            })
        })
        .collect();
    ok_answer(
        format!("{} experimental switch(es)", switches.len()),
        json!({ "switches": switches }),
    )
}

/// The user's settings for an action that writes them back: empty only when there is no file, and
/// `None` when what is there cannot be read whole.
fn settings_to_change(path: &Path) -> Option<toml::Table> {
    match ragon_airgapped::read_file(path) {
        None => Some(toml::Table::new()),
        Some(text) => text.ok()?.trim_start_matches('\u{feff}').parse().ok(),
    }
}

fn action_labs_set(home: &Path, inputs: &Value) -> Value {
    let Some(name) = inputs.get("switch").and_then(Value::as_str) else {
        return refused("Unknown switch.", "inputs");
    };
    let Some(on) = inputs.get("on").and_then(Value::as_bool) else {
        return refused("Boolean `on` is required.", "inputs");
    };
    let Some((_, section, _, _)) = LAB_SWITCHES.iter().find(|(known, _, _, _)| *known == name)
    else {
        return refused("Unknown switch.", "inputs");
    };
    let path = user_config_path(home);
    let Some(mut table) = settings_to_change(&path) else {
        return refused("Could not read settings.", "config_unwritable");
    };
    let settings = table
        .entry(*section)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(settings) = settings.as_table_mut() else {
        return refused("The switch settings must be a table.", "config_unwritable");
    };
    settings.insert(name.to_string(), toml::Value::Boolean(on));
    let Ok(rendered) = toml::to_string(&table) else {
        return refused("Could not save switch.", "config_unwritable");
    };
    if atomic_write_bytes(&path, rendered.as_bytes()).is_err() {
        return refused("Could not save switch.", "config_unwritable");
    }
    ok_answer(
        format!("Switch {name} set to {on}."),
        json!({ "changed": true, "switch": name, "on": on }),
    )
}

fn action_node_list(home: &Path) -> Value {
    let adv = read_json_file(&config_dir(home).join("node-advertise.json")).unwrap_or_else(|| json!({}));
    let local_role = if adv.get("auth").and_then(Value::as_str) == Some("primary") {
        "primary"
    } else {
        "member"
    };
    let has_src = has_source_tree(home);
    let local_id = read_node_id(home);
    let mut nodes = Vec::new();
    if let Some(ref id) = local_id {
        let name = adv
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(id.as_str());
        nodes.push(json!({
            "id": id,
            "name": name,
            "state": "online",
            "role": local_role,
            "hasSource": has_src,
        }));
    }
    for id in known_node_ids(home) {
        if Some(&id) != local_id.as_ref() {
            let rec = read_json_file(&config_dir(home).join("nodes").join(format!("{id}.json")))
                .unwrap_or_else(|| json!({}));
            let name = rec
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id.as_str());
            nodes.push(json!({
                "id": id,
                "name": name,
                "state": "unknown",
                "role": "member",
                "hasSource": null,
            }));
        }
    }
    ok_answer(
        format!("{} node(s)", nodes.len()),
        json!({ "nodes": nodes, "items": nodes }),
    )
}

fn action_fleet_tag(home: &Path, action: &str, inputs: &Value) -> Value {
    let Some(node) = inputs.get("node").and_then(Value::as_str) else {
        return refused("Missing node.", "inputs");
    };
    let Some(tag) = inputs.get("tag").and_then(Value::as_str) else {
        return refused("Missing tag.", "inputs");
    };
    match update_fleet_tags(home, node, tag, action == "fleet.tag.set") {
        Ok(tags) => ok_answer("Fleet tags updated.", json!({ "node": node, "tags": tags, "changed": true })),
        Err(_) => refused("Could not update fleet tags.", "config_unwritable"),
    }
}

fn update_fleet_tags(home: &Path, node: &str, tag: &str, add: bool) -> std::io::Result<Vec<String>> {
    let path = ask_actions::fleet_tags_path(home);
    std::fs::create_dir_all(state_dir(home))?;
    // Use the canonical writer's lock across the read, merge, and atomic replacement.
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut map = read_fleet_tags(home)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "Unreadable fleet tags"))?;
    let tags = map.entry(node.to_string()).or_default();
    if add {
        tags.push(tag.to_string());
        tags.sort();
        tags.dedup();
    } else {
        tags.retain(|entry| entry != tag);
    }
    let updated = tags.clone();
    atomic_write_json(&path, &json!(map))?;
    // Once copied, retire the old store so later canonical deletions stay deleted.
    match std::fs::remove_file(state_dir(home).join("fleet-tags.json")) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(updated)
}

fn action_model_list(home: &Path) -> Value {
    let models = match list_local_models(home) {
        Ok(models) => models,
        Err(why) => return refused(&why, "unreadable"),
    };
    let items: Vec<Value> = models
        .iter()
        .map(|m| json!({ "id": m, "name": m }))
        .collect();
    ok_answer(
        format!("{} model(s)", items.len()),
        json!({ "items": items, "models": models }),
    )
}

fn action_main_model_set(home: &Path, inputs: &Value) -> Value {
    let Some(model) = inputs
        .get("modelName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return refused("Model name required.", "inputs");
    };
    let path = user_config_path(home);
    let Some(mut table) = settings_to_change(&path) else {
        return refused("Could not read settings.", "config_unwritable");
    };
    table.insert("model".into(), toml::Value::String(model.into()));
    let Ok(rendered) = toml::to_string(&table) else {
        return refused("Could not save model.", "config_unwritable");
    };
    if atomic_write_bytes(&path, rendered.as_bytes()).is_err() {
        return refused("Could not save model.", "config_unwritable");
    }
    ok_answer(
        format!("Main model set to {model}."),
        json!({ "changed": true, "model": model, "restartRequired": true }),
    )
}

fn action_host_check(home: &Path) -> Value {
    let node = read_node_id(home).unwrap_or_default();
    let (free_bytes, _) = host_disk_bytes(home);
    let disk_ok = free_bytes >= 10_000_000_000;
    let checks = vec![
        json!({
            "id": "disk_space",
            "state": if disk_ok { "ok" } else { "warn" },
            "message": format!("{} GB free on node storage.", free_bytes / 1_000_000_000),
        }),
        json!({
            "id": "supervisor",
            "state": "ok",
            "message": format!("Native {} node runner ready.", platform_code()),
        }),
    ];
    ok_answer(
        "Host check complete.",
        json!({
            "node": node,
            "ok": disk_ok,
            "checks": checks,
            "downloadOnly": true,
        }),
    )
}

fn build_minimized_tar_gz(node_id: &str) -> std::io::Result<Vec<u8>> {
    let payload = serde_json::to_vec_pretty(&json!({
        "node": node_id,
        "platform": platform_code(),
        "version": env!("CARGO_PKG_VERSION"),
        "collectedAt": now_iso_utc(),
    }))
    .map_err(std::io::Error::other)?;
    let mut tar_bytes = Vec::with_capacity(1536 + payload.len());
    let mut header = [0u8; 512];
    let name = b"summary.json";
    header[..name.len()].copy_from_slice(name);
    header[100..107].copy_from_slice(b"0000600");
    header[108..115].copy_from_slice(b"0000000");
    header[116..123].copy_from_slice(b"0000000");
    let size_oct = format!("{:011o}", payload.len());
    header[124..135].copy_from_slice(size_oct.as_bytes());
    header[136..147].copy_from_slice(b"00000000000");
    header[148..156].fill(b' ');
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let cksum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    let chk_str = format!("{cksum:06o}\0 ");
    header[148..156].copy_from_slice(chk_str.as_bytes());

    tar_bytes.extend_from_slice(&header);
    tar_bytes.extend_from_slice(&payload);
    let pad = (512 - (payload.len() % 512)) % 512;
    tar_bytes.resize(tar_bytes.len() + pad + 1024, 0);

    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar_bytes)?;
    gz.finish()
}

fn action_diag_bundle(home: &Path, inputs: &Value, job_id: Option<&str>) -> Value {
    let local = match check_target_node(home, inputs) {
        Ok(id) => id,
        Err(ans) => return ans,
    };
    let Ok(bytes) = build_minimized_tar_gz(&local) else {
        return refused("Support bundle collection or redaction failed.", "bundle_failed");
    };
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let sha = format!("{:x}", hasher.finalize());
    let file_name = match job_id {
        Some(jid) => format!("ragon-support-{local}-{jid}.tar.gz"),
        None => format!("ragon-support-{local}.tar.gz"),
    };
    if let Some(jid) = job_id {
        let dir = jobs_dir(home).join(jid);
        if atomic_write_bytes(&dir.join("bundle.tar.gz"), &bytes).is_err() {
            return refused("Support bundle collection or redaction failed.", "bundle_failed");
        }
        let meta = json!({
            "node": local,
            "job": jid,
            "fileName": file_name,
            "byteSize": bytes.len(),
            "sha256": sha,
        });
        let _ = atomic_write_json(&dir.join("bundle.json"), &meta);
    }
    ok_answer(
        "Support bundle ready.",
        json!({
            "node": local,
            "fileName": file_name,
            "byteSize": bytes.len(),
            "sha256": sha,
            "entryCount": 1,
            "redactedCount": 0,
            "downloadOnly": true,
        }),
    )
}

fn action_cert_list(home: &Path) -> Value {
    let tls = codex_home_dir(home).join("web/tls");
    let has_cert = tls.join("server.pem").is_file() || tls.join("cert.pem").is_file();
    let certs = if has_cert {
        vec![json!({
            "service": "web",
            "state": "valid",
            "fingerprint": null,
            "expiresAt": null,
            "subjectAltNames": [],
            "evidence": "local_tls",
        })]
    } else {
        Vec::new()
    };
    ok_answer(
        format!("{} certificate(s)", certs.len()),
        json!({
            "nodeId": read_node_id(home).unwrap_or_default(),
            "certificatesUnavailable": false,
            "certificatesReason": null,
            "certificates": certs,
            "regularKeys": [],
            "regularKeysUnavailable": false,
        }),
    )
}

fn action_audit(home: &Path, action: &str, inputs: &Value) -> Value {
    let from = inputs.get("from").and_then(Value::as_str).unwrap_or("");
    let to = inputs.get("to").and_then(Value::as_str).unwrap_or("");
    if !from.is_empty() && !to.is_empty() && to < from {
        return refused("Invalid audit period.", "inputs");
    }
    let who_filter = inputs.get("who").and_then(Value::as_str).unwrap_or("");
    let act_filter = inputs
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let node_filter = inputs.get("node").and_then(Value::as_str).unwrap_or("");
    let res_filter = inputs.get("result").and_then(Value::as_str).unwrap_or("any");

    let audit_path = state_dir(home).join("admin-audit.jsonl");
    let lines = super::audit::audit_files(&audit_path).into_iter()
        .filter_map(|path| std::fs::File::open(path).ok())
        .flat_map(|file| std::io::BufReader::new(file).split(b'\n'));
    let mut items = Vec::new();
    for (idx, line) in lines.enumerate() {
        let Ok(line) = line else { continue };
        let Ok(line) = std::str::from_utf8(&line) else {
            continue;
        };
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let when = row.get("time").and_then(Value::as_str).unwrap_or("");
        let day = when.get(..10).unwrap_or(when);
        if (!from.is_empty() && day < from) || (!to.is_empty() && day > to) {
            continue;
        }
        let user = row.get("user").and_then(Value::as_str).unwrap_or("");
        let uid = row.get("userId").and_then(Value::as_str).unwrap_or("");
        if !who_filter.is_empty() && who_filter != user && who_filter != uid {
            continue;
        }
        let act = row.get("action").and_then(Value::as_str).unwrap_or("");
        if !act_filter.is_empty() && !act.to_ascii_lowercase().contains(&act_filter) {
            continue;
        }
        let nd = row.get("node").and_then(Value::as_str).unwrap_or("");
        if !node_filter.is_empty() && node_filter != nd {
            continue;
        }
        let res_raw = row.get("result").and_then(Value::as_str).unwrap_or("ok");
        let res_head = res_raw.split(':').next().unwrap_or("ok").trim();
        if res_filter != "any" && res_filter != res_head {
            continue;
        }
        let via = row.get("via").and_then(Value::as_str).unwrap_or("page");
        items.push(json!({
            "id": format!("audit-{idx}"),
            "when": when,
            "who": user,
            "action": act,
            "what": act,
            "node": nd,
            "result": res_head,
            "via": via,
        }));
    }
    if action == "audit.export" {
        let mut ndjson = String::new();
        for item in &items {
            let line = json!({
                "when": item["when"],
                "who": item["who"],
                "what": item["what"],
                "action": item["action"],
                "node": item["node"],
                "result": item["result"],
                "via": item["via"],
            });
            ndjson.push_str(&line.to_string());
            ndjson.push('\n');
        }
        ok_answer(
            format!("{} audit line(s)", items.len()),
            json!({ "items": items, "lines": items, "ndjson": ndjson }),
        )
    } else {
        ok_answer(
            format!("{} audit line(s)", items.len()),
            json!({ "items": items, "events": items, "lines": items }),
        )
    }
}

fn alert_channels(settings: &Value) -> Map<String, Value> {
    let nested = settings.get("channels");
    ALERT_KINDS.iter().map(|(_, kind)| {
        // The notice filter gives legacy flat values priority when both layouts are present.
        let value = settings.get(*kind).or_else(|| nested.and_then(|channels| channels.get(*kind)));
        let channel = match value.and_then(Value::as_str) {
            Some("dashboard and phone") => "dashboardAndPhone",
            Some(value) => value,
            None => "dashboard",
        };
        ((*kind).to_string(), json!(channel))
    }).collect()
}

fn action_alerts_list(home: &Path) -> Value {
    let settings = read_json_file(&state_dir(home).join("admin-alerts.json"))
        .unwrap_or_else(|| json!({}));
    let channels = alert_channels(&settings);
    let (free, total) = host_disk_bytes(home);
    let alerts: Vec<_> = disk_problem(free, total)
        .into_iter()
        .map(|problem| {
            let node = read_node_id(home).unwrap_or_default();
            let id_node = if node.is_empty() { "local" } else { &node };
            json!({
                "id": format!("{id_node}:disk-full"),
                "kind": "disk-full",
                "node": node,
                "message": problem["detail"],
                "detail": problem["detail"],
                "fixAction": "storage.clean",
            })
        })
        .collect();
    ok_answer(
        format!("{} active alert(s)", alerts.len()),
        json!({
            "alerts": alerts,
            "items": alerts,
            "channels": channels,
            "quietFrom": settings.get("quietFrom").cloned().unwrap_or(Value::Null),
            "quietTo": settings.get("quietTo").cloned().unwrap_or(Value::Null),
        }),
    )
}

/// Holds `admin-alerts.lock` until the file is dropped.
fn hold_alerts(home: &Path) -> std::io::Result<std::fs::File> {
    let dir = state_dir(home);
    std::fs::create_dir_all(&dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(dir.join("admin-alerts.lock"))?;
    file.lock()?;
    Ok(file)
}

fn action_alerts_set(home: &Path, inputs: &Value) -> Value {
    let q_from = inputs.get("quietFrom").and_then(Value::as_str);
    let q_to = inputs.get("quietTo").and_then(Value::as_str);
    if q_from.is_some() != q_to.is_some() {
        return refused("quietFrom and quietTo must be provided together.", "inputs");
    }
    let path = state_dir(home).join("admin-alerts.json");
    // Held from the read to the write; the Python runner's `alerts.set` takes the same file.
    let Ok(_held) = hold_alerts(home) else {
        return refused("Could not lock alert settings.", "config_unwritable");
    };
    let Some(mut stored) = state_object_to_change(&path) else {
        return refused("Could not read alert settings.", "config_unwritable");
    };
    let mut channels = stored.remove("channels").and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for (field, kind) in ALERT_KINDS {
        let legacy = stored.remove(*kind);
        if let Some(val) = inputs.get(*field).and_then(Value::as_str).map(|val| json!(val)).or(legacy) {
            channels.insert((*kind).to_string(), val);
        }
    }
    stored.insert("channels".into(), Value::Object(channels));
    if let (Some(f), Some(t)) = (q_from, q_to) {
        stored.insert("quietFrom".into(), json!(f));
        stored.insert("quietTo".into(), json!(t));
    }
    if atomic_write_json(&path, &Value::Object(stored.clone())).is_err() {
        return refused("Could not update alert settings.", "config_unwritable");
    }
    let channels = alert_channels(&Value::Object(stored.clone()));
    stored.insert("channels".into(), Value::Object(channels));
    stored.insert("changed".into(), json!(true));
    ok_answer("Alert settings updated.", Value::Object(stored))
}

/// Entries one size walk reads at most, as the Python runner bounds it (`local_reads.py`).
const MAX_WALK_ENTRIES: usize = 10_000;

/// The bytes of the regular files under `folder`; links are neither followed nor counted.
fn dir_bytes(folder: &Path) -> u64 {
    let mut total = 0;
    let mut seen = 0;
    let mut stack = if folder.is_dir() { vec![folder.to_path_buf()] } else { Vec::new() };
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_WALK_ENTRIES {
                return total;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

fn action_storage_usage(home: &Path, inputs: &Value) -> Value {
    let local = match check_target_node(home, inputs) {
        Ok(id) => id,
        Err(ans) => return ans,
    };
    let (free_bytes, total_bytes) = host_disk_bytes(home);
    let share = home.join(".local/share/dreamference");
    let sizes = [
        ("models", dir_bytes(&share.join("models")) + dir_bytes(&home.join(".cache/huggingface"))),
        ("caches", dir_bytes(&home.join(".cache/dreamference"))),
        ("logs", dir_bytes(&state_dir(home).join("logs"))),
        ("indexes", dir_bytes(&share.join("index"))),
        ("sessions", dir_bytes(&codex_home_dir(home).join("sessions"))),
    ];
    let used: u64 = sizes.iter().map(|(_, bytes)| bytes).sum();
    let kinds: Map<String, Value> = sizes.iter().map(|(kind, bytes)| ((*kind).to_string(), json!(bytes))).collect();
    ok_answer(
        format!("{} GB free", free_bytes / 1_000_000_000),
        json!({
            "node": local,
            "kinds": kinds,
            "usage": kinds,
            "usedBytes": used,
            "freeBytes": free_bytes,
            "totalBytes": total_bytes,
        }),
    )
}

/// A rotated log (`x.log.1`, `x.log.gz`), never the live `x.log`.
fn is_rotated_log(name: &str) -> bool {
    name.ends_with(".log.gz")
        || name.rsplit_once(".log.").is_some_and(|(_, number)| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

fn clean_rotated_logs(log_dir: &Path) -> (u64, bool) {
    let Ok(entries) = std::fs::read_dir(log_dir) else { return (0, false) };
    let mut freed = 0;
    let mut changed = false;
    for entry in entries.flatten() {
        // `DirEntry::metadata` does not follow links. A file in use or already gone keeps no other.
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() && entry.file_name().to_str().is_some_and(is_rotated_log) && std::fs::remove_file(entry.path()).is_ok() {
            freed += meta.len();
            changed = true;
        }
    }
    (freed, changed)
}

/// `docker image prune -f` through `program`: dangling images only.
fn prune_unused_images(program: &str) -> Result<bool, Value> {
    let failed = || refused("Could not prune unused container images.", "command_failed");
    match ragon_safegit::programs::given(program).and_then(|mut command| command.args(["image", "prune", "-f"]).stdin(Stdio::null()).output()) {
        Ok(done) if done.status.success() => Ok(String::from_utf8_lossy(&done.stdout)
            .lines()
            .any(|line| line.starts_with("deleted:") || line.starts_with("untagged:"))),
        Ok(_) => Err(failed()),
        Err(_) => Err(refused("Container runtime is unavailable on this node.", "unavailable")),
    }
}

fn action_storage_clean(home: &Path, inputs: &Value) -> Value {
    let local = match check_target_node(home, inputs) {
        Ok(id) => id,
        Err(ans) => return ans,
    };
    let kind = inputs.get("kind").and_then(Value::as_str).unwrap_or_default();
    let (freed, changed) = match kind {
        "caches" => {
            let cache_tmp = home.join(".cache/dreamference/tmp");
            if cache_tmp.is_dir() && !cache_tmp.is_symlink() {
                let before = dir_bytes(&cache_tmp);
                if std::fs::remove_dir_all(&cache_tmp).is_err() {
                    return refused("Could not remove the temporary cache.", "cleanup_failed");
                }
                (before, true)
            } else {
                (0, false)
            }
        }
        "rotatedLogs" => clean_rotated_logs(&state_dir(home).join("logs")),
        "unusedImages" => match prune_unused_images("docker") {
            Ok(changed) => {
                let summary = if changed { "Removed unused container images." } else { "No unused container images were removed." };
                return ok_answer(summary, json!({ "node": local, "kind": kind, "freedBytes": 0, "changed": changed }));
            }
            Err(answer) => return answer,
        },
        _ => return refused("Unsupported clean-up kind.", "inputs"),
    };
    let summary = if changed {
        format!("Cleaned {kind} ({freed} bytes freed).")
    } else {
        format!("No {kind} were removed.")
    };
    ok_answer(summary, json!({ "node": local, "kind": kind, "freedBytes": freed, "changed": changed }))
}

fn action_backup_status() -> Value {
    ok_answer(
        BACKUP_UNAVAILABLE,
        json!({
            "unavailableReason": BACKUP_UNAVAILABLE,
            "destination": "", "next": "", "fingerprint": "", "timezone": "UTC",
            "schedule": null, "last": null, "backups": [],
        }),
    )
}

// ---- Durable jobs and receipts (`JOB_OPS`, vector-identical to Python AdminJobs) ----------

fn receipts_path(home: &Path) -> PathBuf {
    jobs_dir(home).join("receipts.json")
}

fn index_path(home: &Path) -> PathBuf {
    jobs_dir(home).join("index.json")
}

/// Holds `index` or `receipts` from its read to its write: every operation and every job is a process of
/// its own. One that needs both takes `receipts` first. Let go when the file is dropped.
fn hold_store(home: &Path, store: &str) -> std::io::Result<std::fs::File> {
    let dir = jobs_dir(home);
    std::fs::create_dir_all(&dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(dir.join(format!(".{store}.lock")))?;
    file.lock()?;
    Ok(file)
}

/// Receipts that will be written back. An absent file starts empty; `None` is one that cannot be read.
fn receipts_to_change(home: &Path) -> Option<Map<String, Value>> {
    state_object_to_change(&receipts_path(home))
}

fn load_receipts(home: &Path) -> Map<String, Value> {
    receipts_to_change(home).unwrap_or_default()
}

fn save_receipts(home: &Path, map: &Map<String, Value>) -> std::io::Result<()> {
    atomic_write_json(&receipts_path(home), &Value::Object(map.clone()))
}

/// The job index to be written back, on the same terms as `receipts_to_change`: a list of rows.
fn index_to_change(home: &Path) -> Option<Vec<Value>> {
    match ragon_airgapped::read_file(&index_path(home)) {
        None => Some(Vec::new()),
        Some(text) => serde_json::from_str(&text.ok()?).ok().filter(|rows: &Vec<Value>| rows.iter().all(Value::is_object)),
    }
}

fn load_index(home: &Path) -> Vec<Value> {
    index_to_change(home).unwrap_or_default()
}

fn save_index(home: &Path, entries: &[Value]) -> std::io::Result<()> {
    atomic_write_json(&index_path(home), &Value::Array(entries.to_vec()))
}

fn index_projection(record: &Value) -> Value {
    let mut row = json!({
        "id": record["id"],
        "node": record["node"],
        "action": record["action"],
        "admin": record["admin"],
        "started": record["started"],
        "ended": record["ended"],
        "state": record["state"],
    });
    if record.get("unknown") == Some(&Value::Bool(true)) {
        row["unknown"] = json!(true);
    }
    row
}

fn valid_index_record(record: &Value) -> bool {
    let Some(id) = record.get("id").and_then(Value::as_str) else {
        return false;
    };
    let Some(node) = record.get("node").and_then(Value::as_str) else {
        return false;
    };
    let Some(action) = record.get("action").and_then(Value::as_str) else {
        return false;
    };
    let Some(admin) = record.get("admin").and_then(Value::as_object) else {
        return false;
    };
    let valid_admin = ["id", "username"].iter().all(|k| {
        admin
            .get(*k)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    });
    valid_hex_len(id, 16) && valid_node_id(node) && !action.is_empty() && valid_admin
}

fn upsert_index_entry(home: &Path, record: &Value) -> std::io::Result<Value> {
    let _held = hold_store(home, "index")?;
    let mut entries = index_to_change(home)
        .ok_or_else(|| std::io::Error::other("the job index cannot be read"))?;
    let projected = place_row(&mut entries, record);
    save_index(home, &entries)?;
    Ok(projected)
}

/// Puts the record's row in place of the one with its ID, or at the end.
fn place_row(entries: &mut Vec<Value>, record: &Value) -> Value {
    let projected = index_projection(record);
    let id = projected["id"].as_str().unwrap_or_default();
    if let Some(existing) = entries.iter_mut().find(|e| e["id"].as_str() == Some(id)) {
        *existing = projected.clone();
    } else {
        entries.push(projected.clone());
    }
    projected
}

/// Writes the receipts, if any, then the index, both held by the caller. The index comes last, so a
/// refusal never has a row to take back; the receipts are put back as they were, an absent file absent.
fn write_stores(
    home: &Path,
    receipts: Option<(Map<String, Value>, Map<String, Value>)>,
    index: Vec<Value>,
    write: &impl Fn(&Path, &Value) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let path = receipts_path(home);
    let before = match receipts {
        Some((before, after)) => {
            let absent = !path.try_exists()?;
            write(&path, &Value::Object(after))?;
            Some((!absent).then_some(before))
        }
        None => None,
    };
    let written = write(&index_path(home), &Value::Array(index));
    if written.is_err()
        && let Some(before) = before
    {
        // One that cannot be put back is bound to this job only: its retry completes it.
        let _ = match before {
            Some(before) => write(&path, &Value::Object(before)),
            None => std::fs::remove_file(&path),
        };
    }
    written
}

fn job_owner_in_index(index: &[Value], job_id: &str) -> Option<String> {
    index
        .iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(job_id))
        .and_then(|e| e.get("node").and_then(Value::as_str).map(str::to_string))
}

/// Whether a receipt of this node names a job that no start finished: its row is written last and its
/// process comes after that, so an open or missing record with neither is one that was cut off or is
/// still being written. `None` when the index cannot be read.
fn never_started(home: &Path, job_id: &str) -> Option<bool> {
    let dir = jobs_dir(home);
    let ended = read_json_file(&dir.join(format!("{job_id}.json"))).is_some_and(|record| !is_open(&record));
    if ended || dir.join(format!("{job_id}.pid")).exists() {
        return Some(false);
    }
    Some(job_owner_in_index(&index_to_change(home)?, job_id).is_none())
}

fn job_op(home: &Path, op: &str, request: &Value) -> Value {
    match op {
        "job.claimed" => job_claimed(home, request),
        "job.receipt" => job_receipt(home, request, false),
        "job.reserve" => job_receipt(home, request, true),
        "job.index" | "job.repair" => job_index_with(home, op, request, atomic_write_json),
        "job.unknown" => job_unknown_op(home, request),
        "job.start" => job_start_op(home, request),
        "job.list" => job_list_op(home, request),
        "job.status" => job_status_op(home, request),
        "job.cancel" => job_cancel_op(home, request),
        "job.log" => job_log_op(home, request),
        "job.bundle" => job_bundle_op(home, request),
        _ => refused(BAD_REQUEST_MSG, "request"),
    }
}

fn job_claimed(home: &Path, request: &Value) -> Value {
    let Some(key) = request
        .get("requestKey")
        .and_then(Value::as_str)
        .filter(|s| valid_hex_len(s, 64))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let Some(receipts) = receipts_to_change(home) else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    json!({ "ok": true, "claimed": receipts.contains_key(key) })
}

/// The inputs with every omitted boolean as false, as the Python runner compares them.
fn canonical_inputs(action: &str, inputs: &Value) -> Value {
    let cat = embedded_catalogue();
    let mut result = inputs.as_object().cloned().unwrap_or_default();
    if let Some(spec) = cat.actions().get(action).and_then(|e| e.get("inputs")).and_then(Value::as_object) {
        for (name, kind) in spec {
            if kind.as_str() == Some("bool") {
                result.entry(name.clone()).or_insert(Value::Bool(false));
            }
        }
    }
    let inner = result.get("action").and_then(Value::as_str).map(str::to_string);
    if let Some(inner) = inner
        && cat.actions().get(inner.as_str()).is_some()
        && let Some(nested) = result.get("inputs").filter(|v| v.is_object()).cloned()
    {
        result.insert("inputs".to_string(), canonical_inputs(&inner, &nested));
    }
    Value::Object(result)
}

/// A digest of an action and its inputs; `None` when the request carries no inputs.
fn intent_digest(action: &str, request: &Value) -> Option<String> {
    let inputs = request.get("inputs").filter(|v| v.is_object())?;
    let text = json!([action, canonical_inputs(action, inputs)]).to_string();
    Some(format!("{:x}", Sha256::digest(text.as_bytes())))
}

fn job_receipt(home: &Path, request: &Value, reserve: bool) -> Value {
    let Some(key) = request
        .get("requestKey")
        .and_then(Value::as_str)
        .filter(|s| valid_hex_len(s, 64))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let Some(node) = request
        .get("node")
        .and_then(Value::as_str)
        .filter(|s| valid_node_id(s))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let Some(action) = request
        .get("action")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let inline = match request.get("inline") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return refused(BAD_REQUEST_MSG, "request"),
    };
    if reserve && inline {
        return refused(BAD_REQUEST_MSG, "request");
    }

    // A plain read needs no hold: the file is replaced whole.
    let _held = match reserve.then(|| hold_store(home, "receipts")).transpose() {
        Ok(held) => held,
        Err(_) => return refused(BUSY_UNREADABLE_MSG, "ownership"),
    };
    let Some(mut receipts) = receipts_to_change(home) else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    if inline {
        // A request ID that belongs to a job is a conflict, as in the Python runner.
        if receipts.contains_key(key) {
            return refused(INTENT_CHANGED_MSG, "intent_changed");
        }
        return json!({ "ok": true, "node": node, "job": Value::Null });
    }

    let intent = intent_digest(action, request);
    if let Some(existing) = receipts.get(key) {
        // Before the destination is compared: the same ID for something else is a conflict.
        if let (Some(asked), Some(kept)) =
            (intent.as_deref(), existing.get("intent").and_then(Value::as_str))
            && asked != kept
        {
            return refused(INTENT_CHANGED_MSG, "intent_changed");
        }
        let ex_node = existing.get("node").and_then(Value::as_str).unwrap_or("");
        let ex_action = existing.get("action").and_then(Value::as_str).unwrap_or("");
        if ex_node != node || ex_action != action {
            return refused(BUSY_UNREADABLE_MSG, "ownership");
        }
        if let Some(job_id) = existing.get("job").and_then(Value::as_str) {
            let Some(index) = index_to_change(home) else {
                return refused(BUSY_UNREADABLE_MSG, "ownership");
            };
            if let Some(owner) = job_owner_in_index(&index, job_id)
                && owner != node
            {
                return refused(BUSY_UNREADABLE_MSG, "ownership");
            }
            // A member's job is named without a row too: `job.repair` puts the row back.
            if read_node_id(home).as_deref() == Some(node) {
                match never_started(home, job_id) {
                    None => return refused(BUSY_UNREADABLE_MSG, "ownership"),
                    Some(true) => return json!({ "ok": true, "node": node, "job": Value::Null }),
                    Some(false) => {}
                }
            }
            return json!({ "ok": true, "job": job_id, "node": node, "action": action });
        }
        return json!({ "ok": true, "node": node, "job": Value::Null });
    }

    if reserve {
        receipts.insert(
            key.to_string(),
            match &intent {
                Some(intent) => json!({ "node": node, "action": action, "job": Value::Null, "intent": intent }),
                None => json!({ "node": node, "action": action, "job": Value::Null }),
            },
        );
        if save_receipts(home, &receipts).is_err() {
            return refused(BUSY_UNREADABLE_MSG, "ownership");
        }
    }
    json!({ "ok": true, "node": node, "job": Value::Null })
}

/// `job.index` and `job.repair`, with `write` for what puts the two stores on disk.
fn job_index_with(home: &Path, op: &str, request: &Value, write: impl Fn(&Path, &Value) -> std::io::Result<()>) -> Value {
    let Some(record) = request.get("record").filter(|v| valid_index_record(v)) else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    // Held until the index has the job.
    let (mut receipts_held, mut binding) = (None, None);
    if op == "job.index"
        && let Some(raw_key) = request.get("requestKey")
    {
        let Some(key) = raw_key.as_str().filter(|s| valid_hex_len(s, 64)) else {
            return refused(BAD_REQUEST_MSG, "request");
        };
        let Ok(held) = hold_store(home, "receipts") else {
            return refused(BUSY_UNREADABLE_MSG, "ownership");
        };
        let Some(before) = receipts_to_change(home) else {
            return refused(BUSY_UNREADABLE_MSG, "ownership");
        };
        let rec_node = record["node"].as_str().unwrap_or("");
        let rec_action = record["action"].as_str().unwrap_or("");
        let rec_id = record["id"].as_str().unwrap_or("");
        if let Some(existing) = before.get(key) {
            let ex_node = existing.get("node").and_then(Value::as_str).unwrap_or("");
            let ex_action = existing.get("action").and_then(Value::as_str).unwrap_or("");
            let ex_job = existing.get("job").and_then(Value::as_str);
            if ex_node != rec_node
                || ex_action != rec_action
                || (ex_job.is_some() && ex_job != Some(rec_id))
            {
                return refused(BAD_REQUEST_MSG, "request");
            }
        }
        let mut after = before.clone();
        after.insert(
            key.to_string(),
            json!({ "node": rec_node, "action": rec_action, "job": rec_id }),
        );
        receipts_held = Some(held);
        binding = Some((before, after));
    }
    let Ok(_index_held) = hold_store(home, "index") else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    let Some(mut entries) = index_to_change(home) else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    let entry = place_row(&mut entries, record);
    if write_stores(home, binding, entries, &write).is_err() {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    }
    drop(receipts_held);
    json!({ "ok": true, "entry": entry })
}

fn job_unknown_op(home: &Path, request: &Value) -> Value {
    let Some(node) = request
        .get("node")
        .and_then(Value::as_str)
        .filter(|s| valid_node_id(s))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let Some(id) = request
        .get("job")
        .and_then(Value::as_str)
        .filter(|s| valid_hex_len(s, 16))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let Ok(_held) = hold_store(home, "index") else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    let Some(mut entries) = index_to_change(home) else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    let Some(found) = entries
        .iter_mut()
        .find(|e| e["id"].as_str() == Some(id) && e["node"].as_str() == Some(node))
    else {
        return refused(NO_JOB_MSG, "no_job");
    };
    found["unknown"] = json!(true);
    let updated = found.clone();
    if save_index(home, &entries).is_err() {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    }
    json!({ "ok": true, "node": node, "job": id, "entry": updated })
}

/// The answer to a start whose request ID is already bound: to its job, or to something else. None for
/// a job that was never started, so a reader without the hold is never told of one that may be taken back.
fn started_before(home: &Path, receipts: &Map<String, Value>, key: &str, node: &str, action: &str) -> Option<Value> {
    let existing = receipts.get(key)?;
    let ex_node = existing.get("node").and_then(Value::as_str).unwrap_or("");
    let ex_action = existing.get("action").and_then(Value::as_str).unwrap_or("");
    if ex_node != node || ex_action != action {
        return Some(refused(BUSY_UNREADABLE_MSG, "ownership"));
    }
    let jid = existing.get("job").and_then(Value::as_str)?;
    match never_started(home, jid) {
        None => return Some(refused(BUSY_UNREADABLE_MSG, "ownership")),
        Some(true) => return None,
        Some(false) => {}
    }
    let Some(rec) = read_json_file(&jobs_dir(home).join(format!("{jid}.json"))) else {
        return Some(refused(BUSY_UNREADABLE_MSG, "ownership"));
    };
    Some(json!({ "ok": true, "job": jid, "record": scrub_job_record(rec) }))
}

fn job_start_op(home: &Path, request: &Value) -> Value {
    job_start_with(home, request, atomic_write_json)
}

/// `job.start`, with `write` for what puts the job's record and the two stores on disk.
fn job_start_with(home: &Path, request: &Value, write: impl Fn(&Path, &Value) -> std::io::Result<()>) -> Value {
    let Some(node) = request
        .get("node")
        .and_then(Value::as_str)
        .filter(|s| valid_node_id(s))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let local_id = read_node_id(home).unwrap_or_default();
    if local_id.is_empty() || node != local_id {
        return refused(WRONG_NODE_MSG, "wrong_node");
    }
    let Some(action) = request.get("action").and_then(Value::as_str) else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let Some(inputs) = request.get("inputs").filter(|v| v.is_object()) else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let Some(admin) = request.get("admin").filter(|v| valid_index_record(&json!({
        "id": "0123456789abcdef",
        "node": node,
        "action": action,
        "admin": v,
    }))) else {
        return refused(BAD_REQUEST_MSG, "request");
    };

    let req_key = match request.get("requestKey") {
        None => None,
        Some(v) => {
            let Some(s) = v.as_str().filter(|k| valid_hex_len(k, 64)) else {
                return refused(BAD_REQUEST_MSG, "request");
            };
            Some(s.to_string())
        }
    };
    if is_backup_mutation(action) {
        return greyed(BACKUP_UNAVAILABLE, None);
    }
    if let Some(ref key) = req_key
        && let Some(answer) = started_before(home, &load_receipts(home), key, node, action)
    {
        return answer;
    }

    let cat = embedded_catalogue();
    let Some(entry) = cat.actions().get(action) else {
        return refused(UNKNOWN_ACTION_MSG, "unknown_action");
    };
    let lists = match action_lists(home, entry) {
        Ok(lists) => lists,
        Err(why) => return refused(&why, "unreadable"),
    };
    if let Err(err) = cat.vet_inputs(action, inputs, &lists) {
        return refused(&err, "inputs");
    }
    let eff = cat.effective(action, inputs);
    let self_demote = action == "node.user.demote"
        && inputs.get("name").and_then(Value::as_str) == admin["username"].as_str();
    if !(eff.long || eff.cuts || self_demote) {
        return refused(NOT_LONG_MSG, "not_long");
    }
    if let Some(blocked) = check_blocked(home, cat, action, entry, inputs) {
        return blocked;
    }

    // Read again under the hold: the same request may have started its job meanwhile.
    let held = match req_key.as_ref().map(|_| hold_store(home, "receipts")).transpose() {
        Ok(held) => held,
        Err(_) => return refused(BUSY_UNREADABLE_MSG, "ownership"),
    };
    // Receipts are read and written back only for a request with an ID.
    let Some(receipts) = (match req_key {
        Some(_) => receipts_to_change(home),
        None => Some(Map::new()),
    }) else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    // Hold the index across the retry decision and the row write.
    let Ok(index_held) = hold_store(home, "index") else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    if let Some(ref key) = req_key
        && let Some(answer) = started_before(home, &receipts, key, node, action)
    {
        return answer;
    }
    let Some(mut index) = index_to_change(home) else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    // A start that was cut off left its record: this one takes its place.
    let cut_off = req_key
        .as_ref()
        .and_then(|key| receipts.get(key)?.get("job")?.as_str())
        .filter(|id| {
            valid_hex_len(id, 16)
                && read_json_file(&jobs_dir(home).join(format!("{id}.json"))).is_some()
                && never_started(home, id) == Some(true)
        });
    let job_id = cut_off.map_or_else(|| format!("{:016x}", rand::random::<u64>()), str::to_string);
    let record = json!({
        "id": job_id,
        "node": node,
        "action": action,
        "inputs": inputs,
        "admin": admin,
        "started": now_iso_utc(),
        "ended": Value::Null,
        "state": "running",
    });
    let rec_path = jobs_dir(home).join(format!("{job_id}.json"));
    place_row(&mut index, &record);
    let binding = req_key.map(|key| {
        let mut after = receipts.clone();
        after.insert(key, json!({ "node": node, "action": action, "job": job_id }));
        (receipts, after)
    });
    let written = write(&rec_path, &record).and_then(|()| write_stores(home, binding, index, &write));
    if written.is_err() {
        // A refused start leaves nothing behind: no job runs that could end it.
        let _ = std::fs::remove_file(&rec_path);
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    }
    drop(index_held);
    drop(held);
    spawn_detached_job(home, &job_id);
    json!({ "ok": true, "job": job_id, "record": scrub_job_record(record) })
}

fn spawn_detached_job(home: &Path, job_id: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let mut cmd = Command::new(&exe);
        cmd.args(["admin-exec", "--job", job_id])
            .current_dir(home)
            .env("HOME", home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.env("USERPROFILE", home);
        if let Ok(child) = cmd.spawn() {
            let pid_path = jobs_dir(home).join(format!("{job_id}.pid"));
            let _ = atomic_write_bytes(&pid_path, job_process::record_of(child.id()).as_bytes());
            return;
        }
    }
    // Fallback when invoked from a unit test binary that does not accept `admin-exec --job`.
    let _ = execute_job(home, job_id);
}

fn is_open(record: &Value) -> bool {
    matches!(record.get("state").and_then(Value::as_str), Some("queued" | "running"))
}

/// The job's program: this one again, held by the runner.
#[cfg(not(test))]
fn work_command(home: &Path, job_id: &str) -> std::io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["admin-exec", "--work", job_id]).current_dir(home);
    Ok(command)
}

#[cfg(test)]
fn work_command(home: &Path, _job_id: &str) -> std::io::Result<Command> {
    Ok(cancel_tests::work(home))
}

/// `--job`: runs the job's program where a cancel can end it with all that it started, and writes down
/// the end of one that left no result.
fn run_job(home: &Path, job_id: &str) -> i32 {
    if !valid_hex_len(job_id, 16) {
        return 1;
    }
    let rec_path = jobs_dir(home).join(format!("{job_id}.json"));
    let open = || read_json_file(&rec_path).is_some_and(|record| is_open(&record));
    let ran = work_command(home, job_id).and_then(|command| job_runner::run(&Files::new(jobs_dir(home), job_id), open, command));
    let (code, why) = match &ran {
        Ok(ran) => match ran.code {
            Some(code) => (code, format!("The job's program ended without a result (exit code {code}).")),
            None => return 0,
        },
        Err(err) => (1, format!("The job's program could not be run: {err}.")),
    };
    if let Some(mut record) = read_json_file(&rec_path).filter(is_open) {
        record["state"] = json!("failed");
        record["ended"] = json!(now_iso_utc());
        record["result"] = json!({ "ok": false, "summary": why });
        let _ = atomic_write_json(&rec_path, &record);
        let _ = upsert_index_entry(home, &record);
    }
    code
}

pub fn execute_job(home: &Path, job_id: &str) -> i32 {
    if !valid_hex_len(job_id, 16) {
        return 1;
    }
    let rec_path = jobs_dir(home).join(format!("{job_id}.json"));
    let Some(mut record) = read_json_file(&rec_path) else {
        return 1;
    };
    if matches!(
        record.get("state").and_then(Value::as_str),
        Some("done" | "failed" | "cancelled" | "interrupted")
    ) {
        return 0;
    }
    let action = record["action"].as_str().unwrap_or("").to_string();
    let inputs = record.get("inputs").cloned().unwrap_or_else(|| json!({}));
    let result = if action == "diag.bundle" {
        action_diag_bundle(home, &inputs, Some(job_id))
    } else {
        dispatch_native_action(home, &action, &inputs)
    };
    let log_path = jobs_dir(home).join(format!("{job_id}.log"));
    let summary = result
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("Done.");
    let _ = atomic_write_bytes(&log_path, format!("{summary}\n").as_bytes());

    // Re-read in case `job.cancel` marked it cancelled while executing.
    if let Some(latest) = read_json_file(&rec_path)
        && latest.get("state").and_then(Value::as_str) == Some("cancelled")
    {
        return 0;
    }
    let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
    record["state"] = json!(if ok { "done" } else { "failed" });
    record["ended"] = json!(now_iso_utc());
    record["result"] = scrub_job_result(result);
    let _ = atomic_write_json(&rec_path, &record);
    let _ = upsert_index_entry(home, &record);
    if ok { 0 } else { 1 }
}

fn scrub_job_result(mut result: Value) -> Value {
    if let Some(obj) = result.as_object_mut() {
        obj.remove("once");
    }
    result
}

fn scrub_job_record(mut record: Value) -> Value {
    if let Some(obj) = record.as_object_mut() {
        obj.remove("inputs");
        if let Some(res) = obj.get_mut("result").and_then(Value::as_object_mut) {
            res.remove("once");
        }
    }
    record
}

/// Refresh a local record when its detached process has exited without recording an outcome.
fn refresh_local_job(home: &Path, id: &str) -> Option<Value> {
    let dir = jobs_dir(home);
    let path = dir.join(format!("{id}.json"));
    let record = read_json_file(&path)?;
    if !is_open(&record) {
        return Some(record);
    }
    let Ok(pid) = std::fs::read_to_string(dir.join(format!("{id}.pid"))) else {
        return Some(record);
    };
    if !job_process::recorded_process_is_gone(&pid) {
        return Some(record);
    }
    let Ok(Some(_held)) = Files::new(dir, id).try_hold_idle() else {
        return Some(record);
    };
    let mut latest = read_json_file(&path)?;
    if is_open(&latest) {
        let mut interrupted = latest.clone();
        interrupted["state"] = json!("interrupted");
        interrupted["ended"] = json!(now_iso_utc());
        interrupted["result"] = json!({ "ok": false, "summary": "The job process exited without recording a result." });
        if atomic_write_json(&path, &interrupted).is_ok() {
            latest = interrupted;
        }
    }
    Some(latest)
}

fn job_list_op(home: &Path, request: &Value) -> Value {
    let filter_node = match request.get("node") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if valid_node_id(s) => Some(s.as_str()),
        Some(_) => return refused(BAD_REQUEST_MSG, "request"),
    };
    let Some(index) = index_to_change(home) else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    let jobs: Vec<Value> = index
        .into_iter()
        .filter(|row| match filter_node {
            Some(wanted) => row.get("node").and_then(Value::as_str) == Some(wanted),
            None => true,
        })
        .map(|row| {
            let Some(id) = row["id"].as_str().filter(|id| valid_hex_len(id, 16)) else { return row };
            if is_open(&row)
                && let Some(record) = refresh_local_job(home, id)
                && !is_open(&record)
                && record["node"] == row["node"]
            {
                return upsert_index_entry(home, &record).unwrap_or_else(|_| index_projection(&record));
            }
            row
        })
        .collect();
    json!({ "ok": true, "jobs": jobs })
}

fn job_status_op(home: &Path, request: &Value) -> Value {
    let Some(id) = request
        .get("job")
        .and_then(Value::as_str)
        .filter(|s| valid_hex_len(s, 16))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    if let Some(rec) = refresh_local_job(home, id) {
        if rec["state"] == "interrupted" {
            let _ = upsert_index_entry(home, &rec);
        }
        return json!({ "ok": true, "local": true, "record": scrub_job_record(rec) });
    }
    let Some(index) = index_to_change(home) else {
        return refused(BUSY_UNREADABLE_MSG, "ownership");
    };
    if let Some(entry) = index
        .into_iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(id))
    {
        return json!({ "ok": true, "local": false, "record": entry });
    }
    refused(NO_JOB_MSG, "no_job")
}

fn job_cancel_op(home: &Path, request: &Value) -> Value {
    job_cancel_with(home, request, job_process::Held::end)
}

/// `job.cancel`, with `end` for what ends the job's process once it is known to be that.
fn job_cancel_with(home: &Path, request: &Value, end: impl FnOnce(&job_process::Held) -> Result<(), &'static str>) -> Value {
    let Some(id) = request
        .get("job")
        .and_then(Value::as_str)
        .filter(|s| valid_hex_len(s, 16))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    cancel_job(home, id, || job_runner::end(Files::new(jobs_dir(home), id)), end, atomic_write_json)
}

/// Ends the job with `end` and marks it with `write`. It is shown as cancelled only when that is written
/// down; an answer that something failed also says what was stopped by then. A job that no runner holds
/// is ended through `held` only while the process its `.pid` file names is held (job_process.rs).
fn cancel_job(
    home: &Path,
    id: &str,
    end: impl FnOnce() -> Result<Ending, String>,
    held: impl FnOnce(&job_process::Held) -> Result<(), &'static str>,
    write: impl FnOnce(&Path, &Value) -> std::io::Result<()>,
) -> Value {
    let rec_path = jobs_dir(home).join(format!("{id}.json"));
    let Some(mut rec) = read_json_file(&rec_path) else {
        return refused(NO_JOB_MSG, "no_job");
    };
    let local_refusal = |summary: &str, code: &str| {
        let mut answer = refused(summary, code);
        answer["local"] = json!(true);
        answer
    };
    let mut did = "The job has ended.".to_string();
    if is_open(&rec) {
        let mut ending = match end() {
            Ok(ending) => ending,
            Err(why) => return local_refusal(&why, "cancel"),
        };
        // No runner has begun (one that is just starting, or one of a version before): nothing is
        // stopped or called cancelled unless the recorded process is held first.
        if ending.outcome == job_runner::Outcome::Unproven {
            let process = std::fs::read_to_string(jobs_dir(home).join(format!("{id}.pid"))).ok();
            let mut stopped = false;
            let ended = job_process::stop(process.as_deref(), |one| {
                stopped = true;
                held(one)
            });
            if let Err(why) = ended {
                return local_refusal(why, "not_stopped");
            }
            ending.outcome = if stopped { job_runner::Outcome::Ended } else { job_runner::Outcome::Gone };
        }
        did = ending.outcome.did();
        // It may have finished just before.
        let Some(latest) = read_json_file(&rec_path) else {
            return local_refusal(&format!("{did} The record of the job could not be read again, so the job is not marked as cancelled."), "cancel");
        };
        rec = latest;
        if is_open(&rec) {
            rec["state"] = json!("cancelled");
            rec["ended"] = json!(now_iso_utc());
            rec["result"] = match ending.outcome {
                job_runner::Outcome::Ended => Value::Null,
                _ => json!({ "summary": format!("The job was cancelled. {did}") }),
            };
            let marked = write(&rec_path, &rec).and_then(|()| match read_json_file(&rec_path) {
                Some(now) if now["state"] == "cancelled" => Ok(()),
                _ => Err(std::io::Error::other("it does not read back")),
            });
            if let Err(err) = marked {
                return local_refusal(&format!("{did} The job could not be marked as cancelled ({err}), so it is still shown as running. Cancel it again."), "cancel");
            }
        }
        ending.marked();
    }
    let listed = load_index(home).into_iter().find(|row| row["id"].as_str() == Some(id));
    if listed.is_none_or(|row| row["state"] != rec["state"])
        && let Err(err) = upsert_index_entry(home, &rec)
    {
        return local_refusal(&format!("{did} The job has ended, but the list of jobs could not be updated ({err}). Cancel it again."), "cancel");
    }
    json!({ "ok": true, "local": true, "record": scrub_job_record(rec) })
}

fn job_log_op(home: &Path, request: &Value) -> Value {
    let Some(id) = request
        .get("job")
        .and_then(Value::as_str)
        .filter(|s| valid_hex_len(s, 16))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let from = request
        .get("from")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    let Some(rec) = refresh_local_job(home, id) else {
        return refused(NO_JOB_MSG, "no_job");
    };
    if rec["state"] == "interrupted" {
        let _ = upsert_index_entry(home, &rec);
    }
    let all_lines: Vec<String> = std::fs::read_to_string(jobs_dir(home).join(format!("{id}.log")))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let total = all_lines.len();
    let slice: Vec<String> = if from < total {
        all_lines[from..].to_vec()
    } else {
        Vec::new()
    };
    let state = rec.get("state").and_then(Value::as_str).unwrap_or("unknown");
    json!({
        "ok": true,
        "local": true,
        "node": rec["node"],
        "job": id,
        "lines": slice,
        "next": total,
        "state": state,
        "done": matches!(state, "done" | "failed" | "cancelled"),
        "ended": super::jobs::ended(state),
    })
}

fn job_bundle_op(home: &Path, request: &Value) -> Value {
    let Some(id) = request
        .get("job")
        .and_then(Value::as_str)
        .filter(|s| valid_hex_len(s, 16))
    else {
        return refused(BAD_REQUEST_MSG, "request");
    };
    let rec_path = jobs_dir(home).join(format!("{id}.json"));
    let Some(rec) = read_json_file(&rec_path) else {
        return refused(NO_JOB_MSG, "no_job");
    };
    if rec.get("action").and_then(Value::as_str) != Some("diag.bundle") {
        return refused("This job has no downloadable support bundle.", "no_bundle");
    }
    let starter = rec
        .pointer("/admin/id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let caller = request
        .pointer("/admin/id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if starter.is_empty() || starter != caller {
        return refused(
            "Only the admin who requested this job may download its bundle.",
            "unowned_job",
        );
    }
    match rec.get("state").and_then(Value::as_str) {
        Some("queued" | "running") => {
            return refused("The support bundle job has not finished yet.", "not_ready");
        }
        Some("done") => {}
        _ => return refused("Support bundle collection or redaction failed.", "bundle_failed"),
    }
    let Some(meta) = read_json_file(&jobs_dir(home).join(id).join("bundle.json")) else {
        return refused("Support bundle collection or redaction failed.", "bundle_failed");
    };
    json!({
        "ok": true,
        "local": true,
        "node": meta["node"],
        "job": id,
        "fileName": meta["fileName"],
        "byteSize": meta["byteSize"],
        "sha256": meta["sha256"],
    })
}

#[cfg(test)]
mod cancel_tests;

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn mac_admin_offers_picture_input_only_from_64_gb() {
        use super::{action_mac_settings, json, mac_pictures};

        let home = tempfile::tempdir().unwrap();
        let read = |gb| action_mac_settings(home.path(), Some(gb), "settings.get", &json!({"section":"server"}));
        let write = |gb, on| action_mac_settings(home.path(), Some(gb), "settings.set",
            &json!({"section":"server","values":{"pictureInput":on}}));
        for gb in [32, 36, 48] {
            assert_eq!(read(gb)["fields"]["fields"], json!([]));
            let refused = write(gb, true);
            assert_eq!(refused["ok"], false, "{refused}");
            assert_eq!(refused["summary"], mac_pictures::UNAVAILABLE);
        }
        let reply = read(64);
        let field = &reply["fields"]["fields"][0];
        assert_eq!(field["name"], "pictureInput");
        assert_eq!(field["value"], false);
        assert!(field["help"].as_str().unwrap().contains(mac_pictures::HELP));
        assert_eq!(field["restart"], true);
        assert_eq!(write(64, true)["ok"], true);
        assert_eq!(read(64)["fields"]["fields"][0]["value"], true);
        assert_eq!(write(64, false)["ok"], true);
        assert_eq!(read(64)["fields"]["fields"][0]["value"], false);
    }

    /// Bug #6462: each `mach_host_self` hands out one more reference to the host port.
    #[cfg(target_os = "macos")]
    #[test]
    fn reading_the_memory_again_keeps_no_further_host_port_reference() {
        unsafe extern "C" {
            static mach_task_self_: u32;
            fn mach_port_get_refs(task: u32, name: u32, right: u32, refs: *mut u32) -> i32;
        }
        /// `MACH_PORT_RIGHT_SEND`.
        const SEND: u32 = 0;
        #[allow(deprecated)] // the measurement itself asks libc for the port
        // SAFETY: no arguments; it returns this task's name for the host port.
        let host = unsafe { libc::mach_host_self() };
        let held = || {
            let mut refs = 0;
            // SAFETY: the task's own port, a name it holds and a u32 to write the count to.
            assert_eq!(unsafe { mach_port_get_refs(mach_task_self_, host, SEND, &raw mut refs) }, 0);
            refs
        };
        super::mac_memory_bytes().expect("this Mac's memory");
        let before = held();
        for _ in 0..50 {
            super::mac_memory_bytes().expect("this Mac's memory");
        }
        assert_eq!(held(), before);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_reports_its_own_memory_and_what_is_in_use() {
        let asked = std::process::Command::new("sysctl").args(["-n", "hw.memsize"]).output().unwrap();
        let installed: f64 = String::from_utf8_lossy(&asked.stdout).trim().parse::<f64>().unwrap() / 1e9;
        let (used, total) = super::host_memory_gb().expect("a Mac can be measured");
        assert!((total - installed).abs() <= 0.1, "total {total} GB, installed {installed} GB");
        assert!(used > 1.0 && used <= total, "used {used} GB of {total} GB");
    }

    #[test]
    fn a_machine_that_cannot_be_measured_reports_no_memory_figure() {
        use serde_json::{Value, json};

        let home = tempfile::tempdir().unwrap();
        let card = super::dashboard_summary_of(home.path(), None, None);
        assert_eq!(card["fields"]["memory"], json!({"usedGb": 0.0, "totalGb": 0.0}));
        let server = super::server_status_of(home.path(), None);
        assert_eq!(server["fields"]["mem_available_bytes"], Value::Null);
    }

    #[test]
    fn server_options_are_refused_on_windows_only() {
        assert_eq!(
            super::native_unavailable_on("server.options", true),
            Some("Server start options are managed with the local server command on this node.")
        );
        assert_eq!(super::native_unavailable_on("server.options", false), None);
    }

    #[test]
    fn a_service_web_home_reads_the_service_engine_log() {
        let home = std::path::Path::new("web");
        let node = std::path::PathBuf::from("node-dir");
        assert_eq!(
            super::engine_log_file(home, 18000, Some(node.clone())),
            node.join("node").join(ragon_supervisor::cli::ENGINE_LOG)
        );
        assert_eq!(
            super::engine_log_file(home, 18000, None),
            home.join(".local/state/dreamference/vllm-18000.log")
        );
    }

    #[test]
    fn native_alerts_lists_the_active_disk_cleanup() {
        use serde_json::json;

        let home = tempfile::tempdir().unwrap();
        let request = json!({"action": "alerts.list", "inputs": {}});
        super::TEST_DISK_BYTES.set(Some((50_000_000_000, 100_000_000_000)));
        let healthy = super::run_one(home.path(), &request);
        super::TEST_DISK_BYTES.set(Some((4_000_000_000, 100_000_000_000)));
        let low = super::run_one(home.path(), &request);
        super::TEST_DISK_BYTES.set(None);
        assert_eq!(healthy["fields"]["alerts"], json!([]));
        assert_eq!(low["summary"], "1 active alert(s)");
        let alert = &low["fields"]["alerts"][0];
        assert_eq!(alert["kind"], "disk-full");
        assert_eq!(alert["detail"], "4 GB free");
        assert_eq!(alert["fixAction"], "storage.clean");
        assert_eq!(low["fields"]["items"], low["fields"]["alerts"]);
    }

    #[test]
    fn native_alert_settings_round_trip_nested_and_legacy_channels() {
        let home = tempfile::tempdir().unwrap();
        let state = super::state_dir(home.path());
        std::fs::create_dir_all(&state).unwrap();
        let path = state.join("admin-alerts.json");
        std::fs::write(&path, r#"{"channels":{"disk-full":"dashboardAndPhone","node-down":"dashboard"},"node-down":"dashboardAndPhone"}"#).unwrap();
        let list = || super::run_one(home.path(), &serde_json::json!({"action": "alerts.list"}));
        let before = list();
        assert_eq!(before["fields"]["channels"]["disk-full"], "dashboardAndPhone");
        assert_eq!(before["fields"]["channels"]["node-down"], "dashboardAndPhone");

        let saved = super::run_one(home.path(), &serde_json::json!({
            "action": "alerts.set", "inputs": {"nodeDown": "dashboard"}
        }));
        assert_eq!(saved["ok"], true, "{saved}");
        let stored = super::read_json_file(&path).unwrap();
        assert!(stored.get("node-down").is_none());
        assert_eq!(stored["channels"]["node-down"], "dashboard");
        assert_eq!(stored["channels"]["disk-full"], "dashboardAndPhone");
        assert_eq!(list()["fields"]["channels"], saved["fields"]["channels"]);
    }

    #[test]
    fn native_dashboard_reports_the_release_version() {
        let Some(version) = option_env!("RAGON_VERSION").filter(|version| !version.is_empty()) else {
            return;
        };
        let home = tempfile::tempdir().unwrap();
        let config = super::config_dir(home.path());
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("node-advertise.json"), r#"{"port":0}"#).unwrap();

        let answer = super::run_one(home.path(), &serde_json::json!({"action": "dashboard.summary"}));
        assert_eq!(answer["fields"]["version"], version);
    }

    /// The card that Admin asks for names the chip of this machine: a Mac's own, and none elsewhere.
    #[test]
    fn the_dashboard_answer_carries_the_chip_of_this_machine() {
        let home = tempfile::tempdir().unwrap();
        let answer = super::run_one(home.path(), &serde_json::json!({ "action": "dashboard.summary" }));
        let gpu = &answer["fields"]["gpu"];
        let name = gpu["name"].as_str();
        if cfg!(target_os = "macos") {
            let out = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "machdep.cpu.brand_string"]).output().unwrap();
            assert_eq!(name, Some(String::from_utf8(out.stdout).unwrap().trim()), "{answer}");
        } else {
            assert!(gpu.is_object() && name.is_none(), "{answer}");
        }
        assert!(gpu.get("untested").is_none());
    }

    #[test]
    fn the_dashboard_names_each_mac_chip() {
        let home = tempfile::tempdir().unwrap();
        for chip in ["Apple M2 Max", "Apple M2 Ultra", "Apple M3 Max", "Apple M4 Pro", "Apple M5 Max"] {
            let answer = super::dashboard_summary(home.path(), Some(chip));
            let gpu = &answer["fields"]["gpu"];
            assert_eq!(gpu["name"], chip);
            assert!(gpu["inUse"].is_boolean());
            assert!(gpu.get("untested").is_none());
        }
    }

    /// "Remove unused images" runs the runtime's prune, and a runtime that fails or is missing is
    /// reported, never answered as a clean-up.
    #[cfg(unix)]
    #[test]
    fn unused_images_are_pruned_or_the_failure_is_said() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("runtime");
        let run = |body: &str| {
            std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            super::prune_unused_images(script.to_str().unwrap())
        };
        assert!(run(r#"test "$*" = "image prune -f""#).is_ok());
        assert!(run("exit 1").is_err());
        assert!(super::prune_unused_images(dir.join("absent").to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;
    use job_process::tests::Running;

    #[test]
    fn native_fleet_tags_share_the_admin_state_file() {
        let home = tempfile::tempdir().unwrap();
        let state = state_dir(home.path());
        let canonical = state.join("admin-fleet-tags.json");
        let legacy = state.join("fleet-tags.json");
        atomic_write_json(&canonical, &json!({"node-a":["existing"]})).unwrap();
        atomic_write_json(&legacy, &json!({"node-a":["obsolete"],"node-b":["legacy"]})).unwrap();

        let answer = run_one(home.path(), &json!({
            "action":"fleet.tag.set", "inputs":{"node":"node-a","tag":"native"}
        }));
        assert_eq!(answer["ok"], true, "{answer}");
        let admin_tags = |node| super::super::ask_actions::node_tags_in(&canonical, node).unwrap();
        assert_eq!(admin_tags("node-a"), ["existing", "native"]);
        assert_eq!(admin_tags("node-b"), ["legacy"]);

        // The dashboard and placement reader both see changes by the canonical writer.
        atomic_write_json(&canonical, &json!({"node-a":["from-admin"]})).unwrap();
        assert_eq!(admin_tags("node-a"), ["from-admin"]);
        let answer = run_one(home.path(), &json!({"action":"dashboard.summary"}));
        assert_eq!(answer["fields"]["fleetTags"], json!({"node-a":["from-admin"]}));
    }

    /// An empty model folder is a list without models; one that cannot be listed is an error
    /// (tracker #4273).
    #[cfg(unix)]
    #[test]
    fn a_model_folder_that_cannot_be_read_is_no_empty_list() {
        let home = tempfile::tempdir().unwrap();
        let hub = home.path().join(".cache/huggingface/hub");
        let choices = || choices_op(home.path(), &json!({ "op": "choices", "list": "model.list" }));
        assert_eq!((&choices()["ok"], &choices()["fields"]["items"]), (&json!(true), &json!([])));
        std::fs::create_dir_all(hub.join("models--org--big")).unwrap();
        assert_eq!(choices()["fields"]["items"][0]["id"], "org/big");
        std::fs::remove_dir_all(&hub).unwrap();
        // A loop: listing it fails for every user, root included.
        std::os::unix::fs::symlink(&hub, &hub).unwrap();
        for answer in [choices(), action_model_list(home.path())] {
            assert_eq!(answer["ok"], false, "{answer}");
            assert!(answer["summary"].as_str().unwrap().contains("~/.cache/huggingface/hub"), "{answer}");
        }
    }

    #[test]
    fn a_file_in_place_of_model_inventory_refuses_both_reads() {
        let home = tempfile::tempdir().unwrap();
        let hub = home.path().join(".cache/huggingface/hub");
        std::fs::create_dir_all(hub.parent().unwrap()).unwrap();
        std::fs::write(&hub, b"not a directory").unwrap();
        for request in [json!({"op":"choices","list":"model.list"}), json!({"action":"model.list"})] {
            let answer = run_one(home.path(), &request);
            assert_eq!(answer["ok"], false, "{answer}");
            assert!(answer["summary"].as_str().unwrap().contains(".cache/huggingface/hub"));
        }
    }

    #[test]
    fn setting_the_main_model_requires_and_saves_an_offered_model() {
        let home = tempfile::tempdir().unwrap();
        let set = |name| run_one(home.path(), &json!({"action":"main-model.set","inputs":{"modelName":name}}));
        let policy = user_config_path(home.path());
        for name in ["plain", "org/model"] {
            assert_eq!(set(name)["ok"], false);
            assert!(!policy.exists());
        }
        let hub = home.path().join(".cache/huggingface/hub");
        std::fs::create_dir_all(hub.join("models--org--model")).unwrap();
        let answer = set("org/model");
        assert_eq!(answer["ok"], true, "{answer}");
        let saved = std::fs::read_to_string(&policy).unwrap();
        assert_eq!(saved.parse::<toml::Table>().unwrap()["model"].as_str(), Some("org/model"));
        assert_eq!(set("unlisted")["ok"], false);
        std::fs::remove_dir_all(&hub).unwrap();
        std::fs::write(&hub, b"not a directory").unwrap();
        assert_eq!(set("org/model")["ok"], false);
        assert_eq!(std::fs::read_to_string(policy).unwrap(), saved);
    }

    fn projected_policy_writable(home: &Path) -> bool {
        let result = run_one(home, &json!({"action":"airgap.status"}));
        assert_eq!(result["ok"], true, "{result}");
        let mut answer = json!({"ok":true,"result":result});
        crate::sidecars::sanitize_admin_sidecar_response("airgap.status", &mut answer);
        answer["result"]["fields"]["configWritable"]
            .as_bool()
            .unwrap()
    }

    #[test]
    fn native_airgap_status_projects_policy_writability() {
        let home = tempfile::tempdir().unwrap();
        let policy = user_config_path(home.path());
        let writable = || projected_policy_writable(home.path());
        std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
        assert!(writable());
        assert!(!policy.exists());
        std::fs::write(&policy, b"").unwrap();
        assert!(writable());
        std::fs::remove_file(&policy).unwrap();
        std::fs::create_dir(&policy).unwrap();
        assert!(!writable());
    }

    fn set_policy_on_for_test(home: &Path) -> Value {
        let inputs = json!({"level":"on"});
        if keeps_its_state(home) {
            return run_one(home, &json!({"action":"airgap.set","inputs":inputs}));
        }
        // Keep exporter state out of the host profile when the platform stores it outside home.
        set_air_gap(home, &inputs, |_| Ok(()), |_| unreachable!())
    }

    #[test]
    fn airgap_replacement_of_a_readonly_policy() {
        let home = tempfile::tempdir().unwrap();
        let policy = user_config_path(home.path());
        std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
        let before = "keep = 7\nragon_airgapped = \"off\"\n";
        std::fs::write(&policy, before).unwrap();
        let original_mode = policy.metadata().unwrap().permissions();
        #[cfg(unix)]
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o444);
        #[cfg(windows)]
        let mode = {
            let mut mode = original_mode.clone();
            mode.set_readonly(true);
            mode
        };
        std::fs::set_permissions(&policy, mode).unwrap();

        let writable = projected_policy_writable(home.path());
        let result = set_policy_on_for_test(home.path());
        let saved = std::fs::read_to_string(&policy).unwrap();
        std::fs::set_permissions(&policy, original_mode).unwrap();
        assert_eq!(writable, cfg!(unix));
        assert_eq!(result["ok"], writable, "{result}");
        if writable {
            let table: toml::Table = saved.parse().unwrap();
            assert_eq!(table["ragon_airgapped"].as_str(), Some("on"));
            assert_eq!(table["keep"].as_integer(), Some(7));
        } else {
            assert_eq!(result["refused"], "config_unwritable");
            assert_eq!(saved, before);
        }
    }

    #[cfg(unix)]
    #[test]
    fn airgap_replacement_in_a_shared_sticky_directory() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let home = tempfile::tempdir().unwrap();
        let policy = user_config_path(home.path());
        let dir = policy.parent().unwrap();
        let before = "fixture = \"sticky policy replacement test\"\n";
        if let Some(fixture) = std::env::var_os("RAGON_TEST_FOREIGN_STICKY_DIR") {
            // The multi-user gate supplies a disposable directory and file owned by a second uid.
            std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(fixture, dir).unwrap();
            let uid = home.path().metadata().unwrap().uid();
            assert_ne!(dir.metadata().unwrap().uid(), uid);
            let file = policy.symlink_metadata().unwrap();
            assert!(file.is_file());
            assert_eq!(file.mode() & 0o777, 0o660);
            assert_ne!(file.uid(), uid);
        } else {
            // With a single uid, use an indeterminate target in the same kind of directory.
            std::fs::create_dir_all(dir).unwrap();
            let other = home.path().join("other.toml");
            std::fs::write(&other, before).unwrap();
            std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o660)).unwrap();
            std::os::unix::fs::symlink(&other, &policy).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o1777)).unwrap();
        }
        assert_eq!(dir.metadata().unwrap().mode() & 0o7777, 0o1777);
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .open(&policy)
                .is_ok()
        );
        assert_eq!(std::fs::read_to_string(&policy).unwrap(), before);
        let writable = projected_policy_writable(home.path());
        let result = set_policy_on_for_test(home.path());
        assert!(!writable, "{result}");
        assert_eq!(result["refused"], "config_unwritable", "{result}");
        assert_eq!(std::fs::read_to_string(&policy).unwrap(), before);
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_admin_does_not_write_holds_the_air_gap_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("config.toml");
        let files = [old.clone()];
        assert!(refused_by_old_home(&files).is_none(), "no file");
        std::fs::write(&old, "ragon_airgapped = \"off\"\n").unwrap();
        assert!(refused_by_old_home(&files).is_none());
        for text in ["ragon_airgapped = \"on\"\n", "note = \"open\nragon_airgapped = \"off\"\n"] {
            std::fs::write(&old, text).unwrap();
            let refusal = refused_by_old_home(&files).expect("it says on, or cannot be read");
            assert_eq!(refusal["ok"], false, "{refusal}");
            assert!(refusal["summary"].as_str().unwrap().contains(&old.display().to_string()), "{refusal}");
        }
    }

    /// The level at the gate of the actions that need the network, in a process whose environment has the
    /// value: the shared reader's, or stricter where Admin's own file says `on`.
    #[test]
    fn the_action_gate_reads_the_environment_as_the_shared_reader_does() {
        const CASE: &str = "RAGON_ADMIN_GATE_CASE";
        const NAME: &str = "the_action_gate_reads_the_environment_as_the_shared_reader_does";
        let blocked = |answer: &Value| answer.to_string().contains(AIRGAPPED_MSG);
        if let Some(home) = std::env::var_os(CASE).map(PathBuf::from) {
            let on = ragon_airgapped::resolve(&[]).level == ragon_airgapped::Level::On;
            let cat = embedded_catalogue();
            let none = json!({});
            // Nothing runs, whatever the gate says: this build has no handler for these.
            let mut actions = cat.actions().iter().filter(|(id, entry)| {
                let shown = entry.get("planned").is_none() && !is_developer_action(id) && !id.starts_with("cert.");
                shown
                    && !has_native_handler(id)
                    && cat.effective(id, &none).network
                    && cat.vet_inputs(id, &none, &default_lists(&home)).is_ok()
            });
            let (id, _) = actions.next().expect("an action that needs the network");
            assert_eq!(blocked(&run_one(&home, &json!({ "action": id }))), on, "{id}");
            assert_eq!(node_airgap_level(&home), if on { "on" } else { "off" });
            let status = run_one(&home, &json!({ "action": "airgap.status" }));
            assert_eq!(status["fields"]["overrideTier"] == "env", on, "{status}");
            let lifted = run_one(&home, &json!({ "action": "airgap.set", "inputs": { "level": "off" } }));
            assert_eq!(lifted["ok"] == false && lifted.to_string().contains("stricter_tier"), on, "{lifted}");
            println!("gate asked: {}", if on { "on" } else { "off" });
            return;
        }
        let path = module_path!().split_once("::").map_or(NAME.to_string(), |(_, path)| format!("{path}::{NAME}"));
        for (value, level) in [
            (None, "off"),
            (Some(""), "off"),
            (Some("off"), "off"),
            (Some(" OFF "), "off"),
            (Some("on"), "on"),
            (Some("ON"), "on"),
            (Some("True"), "on"),
            (Some("1"), "on"),
            (Some("yes"), "on"),
            (Some("no"), "on"),
            (Some("0"), "on"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args([path.as_str(), "--exact", "--nocapture", "--test-threads=1"]);
            child.current_dir(home.path()).env("HOME", home.path()).env("USERPROFILE", home.path());
            child.env("CODEX_HOME", home.path().join(".ragon")).env(CASE, home.path());
            child.env_remove("DREAMFERENCE_CONFIG_PATH").env_remove(ragon_airgapped::ENV_VAR);
            child.envs(value.map(|value| (ragon_airgapped::ENV_VAR, value)));
            let out = child.output().unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            let asked = said.contains(&format!("gate asked: {level}\n"));
            assert!(out.status.success() && asked, "{value:?}: {said}{}", String::from_utf8_lossy(&out.stderr));
        }
    }

    /// Admin shows the level and offers what needs the network by it.
    #[test]
    fn a_policy_file_that_cannot_be_read_is_an_air_gap_and_a_missing_one_is_not() {
        let home = tempfile::tempdir().unwrap();
        let policy = user_config_path(home.path());
        assert_eq!(node_airgap_level(home.path()), "off", "no file");
        std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
        for (text, level) in [
            ("ragon_airgapped = \"off\"\n", "off"),
            ("model = \"x\"\n", "off"),
            ("ragon_airgapped = \"on\"\n", "on"),
            ("ragon_airgapped = true\n", "on"),
            ("ragon_airgapped = \"ofF?\"\n", "on"),
            ("ragon_airgapped = \n", "on"),
        ] {
            std::fs::write(&policy, text).unwrap();
            assert_eq!(node_airgap_level(home.path()), level, "{text}");
        }
        std::fs::remove_file(&policy).unwrap();
        std::fs::create_dir(&policy).unwrap();
        assert_eq!(node_airgap_level(home.path()), "on", "a folder");
        std::fs::remove_dir(&policy).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.path().join("gone.toml"), &policy).unwrap();
            assert_eq!(node_airgap_level(home.path()), "on", "a link to nothing");
        }
    }

    #[test]
    fn a_settings_action_leaves_a_file_it_cannot_read() {
        let requests = [
            json!({"action":"main-model.set","inputs":{"modelName":"org/model"}}),
            json!({"action":"labs.set","inputs":{"switch":LAB_SWITCHES[0].0,"on":true}}),
        ];
        for request in requests {
            let home = tempfile::tempdir().unwrap();
            let hub = home.path().join(".cache/huggingface/hub");
            std::fs::create_dir_all(hub.join("models--org--model")).unwrap();
            let path = user_config_path(home.path());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            for original in [b"other = 42\nbroken = [\n".as_slice(), b"other = '\xff'\n"] {
                std::fs::write(&path, original).unwrap();
                let answer = run_one(home.path(), &request);
                assert_eq!(answer["ok"], false, "{request}: {answer}");
                assert_eq!(answer["refused"], "config_unwritable", "{answer}");
                assert_eq!(std::fs::read(&path).unwrap(), original, "{request}");
            }
            // A byte order mark is no fault, and the other settings stay.
            std::fs::write(&path, "\u{feff}other = 42\n").unwrap();
            let answer = run_one(home.path(), &request);
            assert_eq!(answer["ok"], true, "{request}: {answer}");
            let saved: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
            assert_eq!(saved["other"].as_integer(), Some(42), "{request}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_settings_action_leaves_a_link_to_nothing() {
        for request in [
            json!({"action":"main-model.set","inputs":{"modelName":"org/model"}}),
            json!({"action":"labs.set","inputs":{"switch":LAB_SWITCHES[0].0,"on":true}}),
        ] {
            let home = tempfile::tempdir().unwrap();
            let hub = home.path().join(".cache/huggingface/hub");
            std::fs::create_dir_all(hub.join("models--org--model")).unwrap();
            let path = user_config_path(home.path());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let target = home.path().join("gone.toml");
            std::os::unix::fs::symlink(&target, &path).unwrap();
            let answer = run_one(home.path(), &request);
            assert_eq!(answer["ok"], false, "{request}: {answer}");
            assert_eq!(answer["refused"], "config_unwritable", "{answer}");
            assert_eq!(std::fs::read_link(&path).unwrap(), target, "{request}");
        }
    }

    #[test]
    fn air_gap_set_preserves_an_unreadable_or_malformed_config() {
        for original in [b"other = 42\nbroken = [\n".as_slice(), b"other = '\xff'\n"] {
            for level in ["on", "off"] {
                let home = tempfile::tempdir().unwrap();
                let path = user_config_path(home.path());
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, original).unwrap();

                let answer = set_air_gap(home.path(), &json!({ "level": level }), |_| Ok(()), |_| Ok(()));
                assert_eq!(answer["ok"], false, "{level}: {answer}");
                assert_eq!(std::fs::read(path).unwrap(), original, "{level}");
            }
        }
    }

    #[test]
    fn the_air_gap_is_confirmed_only_after_the_telemetry_export_ended() {
        let home = tempfile::tempdir().unwrap();
        let policy = user_config_path(home.path());
        let asked = std::cell::Cell::new(0);
        let running = |at: &Path| {
            asked.set(asked.get() + 1);
            assert!(std::fs::read_to_string(user_config_path(at)).unwrap().contains("\"on\""), "asked too early");
            Err("the export has not ended".to_string())
        };
        let lifted = std::cell::Cell::new(0);
        let lift = |_: &Path| {
            lifted.set(lifted.get() + 1);
            Ok(())
        };
        let answer = set_air_gap(home.path(), &json!({ "level": "on" }), running, lift);
        assert_eq!((&answer["ok"], &answer["refused"]), (&json!(false), &json!("export")), "{answer}");
        assert_eq!(
            answer["summary"],
            "The air-gap setting is saved, but Air-gap is not confirmed as on: the export has not ended."
        );
        assert!(std::fs::read_to_string(&policy).unwrap().contains("\"on\""), "the air gap stays on");
        assert_eq!(set_air_gap(home.path(), &json!({ "level": "on" }), |_| Ok(()), lift)["ok"], true);
        assert_eq!((asked.get(), lifted.get()), (1, 0));
        // Off lets the export go on: there is nothing to wait for, but a refusal to take back.
        assert_eq!(set_air_gap(home.path(), &json!({ "level": "off" }), running, lift)["ok"], true);
        assert_eq!((asked.get(), lifted.get()), (1, 1));
        let answer = set_air_gap(home.path(), &json!({ "level": "off" }), running, |_| Err("no space".into()));
        assert_eq!((&answer["ok"], &answer["refused"]), (&json!(false), &json!("export")), "{answer}");
        assert!(std::fs::read_to_string(&policy).unwrap().contains("\"off\""));
    }

    /// Not on Windows, nor where the environment puts the state elsewhere: a test does not write there.
    fn keeps_its_state(home: &Path) -> bool {
        ragon_log::telemetry::export_dir(home).is_some_and(|dir| dir.starts_with(home))
    }

    /// #1692: no exporter is beside this test program, so nobody is asked. The file that Admin leaves is the
    /// one that holds a later exporter (`ragon-rs/telemetry-export/tests/program.rs`,
    /// `an_air_gap_set_on_while_the_program_was_missing_holds_the_first_export_under_an_override`).
    #[test]
    fn an_air_gap_set_on_without_the_exporter_is_in_the_file_that_the_exporter_reads() {
        let home = tempfile::tempdir().unwrap();
        if !keeps_its_state(home.path()) {
            return;
        }
        let answer = action_airgap_set(home.path(), &json!({ "level": "on" }));
        assert_eq!(answer["ok"], true, "{answer}");
        let file = home.path().join(".config/dreamference/config.toml");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "ragon_airgapped = \"on\"\n");
    }

    /// Admin itself names its policy file for an exporter whose home folder is another one, at every change,
    /// also without the exporter; what it cannot name it does not report as done (#1784, #1692).
    #[test]
    fn a_change_of_the_air_gap_names_the_policy_file_for_the_export() {
        let home = tempfile::tempdir().unwrap();
        if !keeps_its_state(home.path()) {
            return;
        }
        let policy = home.path().join(".config/dreamference/config.toml");
        let name = home.path().join(".local/state/dreamference/logs/telemetry-export/admin-policy");
        for level in ["on", "off"] {
            let _ = std::fs::remove_file(&name);
            let answer = action_airgap_set(home.path(), &json!({ "level": level }));
            assert_eq!(answer["ok"], true, "{answer}");
            assert_eq!(std::fs::read_to_string(&name).ok().as_deref(), policy.to_str(), "{level}");
        }
        std::fs::remove_dir_all(home.path().join(".local")).unwrap();
        std::fs::write(home.path().join(".local"), "no folder").unwrap();
        for level in ["on", "off"] {
            let answer = action_airgap_set(home.path(), &json!({ "level": level }));
            assert_eq!((&answer["ok"], &answer["refused"]), (&json!(false), &json!("export")), "{answer}");
            assert!(std::fs::read_to_string(&policy).unwrap().contains(level), "the policy itself is saved");
        }
    }

    /// #1562: also between two runs of the export, when none holds its lock.
    #[test]
    fn a_status_never_says_on_while_the_air_gap_is_not_confirmed() {
        let home = tempfile::tempdir().unwrap();
        let why = || Some("an environment value keeps the export on".to_string());
        assert_eq!(set_air_gap(home.path(), &json!({ "level": "on" }), |_| Ok(()), |_| Ok(()))["ok"], true);
        let status = air_gap_status(home.path(), |_| why());
        assert_eq!((&status["fields"]["level"], &status["fields"]["configured"]), (&json!("off"), &json!("on")));
        assert_eq!(
            status["summary"],
            "Air-gap is set to on for this node, but not confirmed: an environment value keeps the export on."
        );
        // What the sidecars page gets of it: why, and a button that can be pressed (#1700).
        let mut wire = json!({ "ok": true, "result": air_gap_status(home.path(), |_| why()) });
        crate::sidecars::sanitize_admin_sidecar_response("airgap.status", &mut wire);
        let fields = &wire["result"]["fields"];
        assert_eq!(fields["configWritable"], true, "{wire}");
        assert_eq!(fields["unconfirmed"], wire["result"]["summary"], "{wire}");
        // A policy that cannot be replaced: the reason stays, and the button does not offer it (#4112).
        let policy = user_config_path(home.path());
        #[cfg(unix)]
        let kept = home.path().join("kept.toml");
        #[cfg(unix)]
        {
            std::fs::rename(&policy, &kept).unwrap();
            std::os::unix::fs::symlink(&kept, &policy).unwrap();
        }
        #[cfg(windows)]
        let mode = policy.metadata().unwrap().permissions();
        #[cfg(windows)]
        {
            let mut readonly = mode.clone();
            readonly.set_readonly(true);
            std::fs::set_permissions(&policy, readonly).unwrap();
        }
        let mut wire = json!({ "ok": true, "result": air_gap_status(home.path(), |_| why()) });
        #[cfg(unix)]
        std::fs::rename(&kept, &policy).unwrap();
        #[cfg(windows)]
        std::fs::set_permissions(&policy, mode).unwrap();
        crate::sidecars::sanitize_admin_sidecar_response("airgap.status", &mut wire);
        let fields = &wire["result"]["fields"];
        assert_eq!(fields["configWritable"], false, "{wire}");
        assert_eq!(fields["unconfirmed"], wire["result"]["summary"], "{wire}");
        let status = air_gap_status(home.path(), |_| None);
        assert!(status["fields"].get("unconfirmed").is_none(), "{status}");
        assert_eq!((&status["fields"]["level"], &status["summary"]), (&json!("on"), &json!("Air-gap is on for this node.")));
        assert_eq!(set_air_gap(home.path(), &json!({ "level": "off" }), |_| Ok(()), |_| Ok(()))["ok"], true);
        assert_eq!(air_gap_status(home.path(), |_| why())["summary"], "Air-gap is off for this node.");
    }

    const RECEIPT_VECTORS: &str = include_str!("../../vectors/admin-job-receipts.json");

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ragon-native-runner-{tag}-{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(config_dir(&dir)).unwrap();
        std::fs::write(
            config_dir(&dir).join("node-id"),
            "11111111-1111-4111-8111-111111111111",
        )
        .unwrap();
        std::fs::write(
            config_dir(&dir).join("node-advertise.json"),
            r#"{"name":"Native Node","auth":"primary","port":19876}"#,
        )
        .unwrap();
        dir
    }

    #[test]
    fn replays_every_shared_job_receipt_vector_step() {
        let home = temp_home("vectors");
        let vectors: Value = serde_json::from_str(RECEIPT_VECTORS).unwrap();
        let steps = vectors["steps"].as_array().unwrap();
        for step in steps {
            let name = step["name"].as_str().unwrap();
            let reply = run_one(&home, &step["request"]);
            assert_eq!(reply, step["reply"], "vector step `{name}` mismatch");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    fn assert_backup_refused(action: &str, inputs: Value) {
        let home = tempfile::tempdir().unwrap();
        let destination = home.path().join("ragon-backups");
        std::fs::create_dir(&destination).unwrap();
        let inputs = if action == "backup.destination" {
            json!({"destination": destination, "passphrase": "test passphrase"})
        } else {
            inputs
        };
        let answer = run_one(home.path(), &json!({"action": action, "inputs": inputs}));
        assert_eq!(answer["greyed"], true, "{action}: {answer}");
        assert_eq!(answer["ok"], false);
        assert_eq!(answer["reason"], "Backups from this page require a Linux node in this version.");
        assert!(!state_dir(home.path()).join("backups/state.json").exists());
        assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 0);
        let status = run_one(home.path(), &json!({"action": "backup.status"}));
        assert!(status["fields"]["last"].is_null());
        for platform in ["darwin", "win32"] {
            let availability = run_one(home.path(), &json!({"op": "availability", "platform": platform}));
            let row = &availability["fields"]["actions"][action];
            assert_ne!(row["state"], "ready");
            assert_eq!(row["reason"], answer["reason"]);
        }
    }

    #[test]
    fn native_backup_now_refuses() {
        assert_backup_refused("backup.now", json!({}));
    }

    #[test]
    fn native_backup_schedule_refuses() {
        assert_backup_refused("backup.set", json!({"every": "day", "at": "02:30"}));
    }

    #[test]
    fn native_backup_destination_refuses() {
        assert_backup_refused("backup.destination", json!({}));
    }

    #[test]
    fn native_backup_restore_refuses() {
        assert_backup_refused("backup.restore", json!({"backup": "backup-1.tar.gz"}));
    }

    #[test]
    fn native_backup_jobs_refuse_with_the_platform_reason() {
        for (action, inputs) in [
            ("backup.now", json!({})),
            ("backup.restore", json!({"backup": "backup-1.tar.gz"})),
        ] {
            let home = temp_home("backup-job");
            let answer = run_one(
                &home,
                &json!({
                    "op": "job.start",
                    "node": "11111111-1111-4111-8111-111111111111",
                    "action": action,
                    "inputs": inputs,
                    "admin": { "id": "u1", "username": "ana" },
                }),
            );
            assert_eq!(answer["greyed"], true, "{action}: {answer}");
            assert_eq!(answer["reason"], "Backups from this page require a Linux node in this version.");
            assert!(!jobs_dir(&home).exists(), "{action} left a job behind");
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    #[test]
    fn native_backup_status_ignores_old_success_and_archive() {
        let home = tempfile::tempdir().unwrap();
        let archive = home.path().join("backup-1.tar.gz");
        std::fs::write(&archive, b"old summary").unwrap();
        let path = state_dir(home.path()).join("backups/state.json");
        atomic_write_json(&path, &json!({"destination": home.path(), "last": {
            "ok": true, "file": "backup-1.tar.gz", "createdAt": "yesterday", "message": "Backup completed."
        }})).unwrap();
        let saved = std::fs::read(&path).unwrap();
        let status = run_one(home.path(), &json!({"action": "backup.status"}));
        assert_eq!(status["ok"], true);
        let fields = &status["fields"];
        assert_eq!(fields["unavailableReason"], "Backups from this page require a Linux node in this version.");
        for key in ["destination", "next", "fingerprint"] {
            assert_eq!(fields[key], "");
        }
        assert!(fields["last"].is_null() && fields["schedule"].is_null());
        assert_eq!(fields["backups"], json!([]));
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        assert_eq!(std::fs::read(&archive).unwrap(), b"old summary");
    }

    #[test]
    fn native_admin_5857_unimplemented_actions_explain_their_unavailability() {
        let home = temp_home("no-simulated-success");
        let node = read_node_id(&home).unwrap();
        let cases = [
            ("night.run", json!({ "ignoreOpenSessions": false })),
            ("night.every.add", json!({ "daily": true, "test": false, "task": "Check the queue" })),
            ("night.every.drop", json!({ "id": "missing" })),
            ("night.enable", json!({})),
            ("night.disable", json!({})),
            ("night.pause", json!({ "for": "1h" })),
            ("night.resume", json!({})),
            ("night.status", json!({})),
            ("night.every.list", json!({})),
            ("forge.on", json!({})),
            ("forge.off", json!({})),
            ("forge.status", json!({})),
            ("forge.storage", json!({})),
            ("server.stop", json!({})),
            ("server.remove", json!({})),
            ("clear.model-cache", json!({})),
            ("code.setup", json!({})),
            ("docs.setup", json!({})),
            ("placement.show", json!({})),
            ("placement.set", json!({ "node": node, "accepts": false })),
            ("energy.show", json!({ "node": node, "period": "24h" })),
            ("metrics.history", json!({ "node": node, "period": "24h" })),
            ("monitor.history", json!({ "window": "24h" })),
            ("host.root-helper.status", json!({})),
            ("host.setup", json!({})),
        ];
        let mut failures = Vec::new();
        for (action, inputs) in cases {
            let answer = run_one(&home, &json!({ "action": action, "inputs": inputs }));
            if answer["ok"] != false || answer["greyed"] != true
                || answer["reason"].as_str().is_none_or(str::is_empty)
            {
                failures.push(format!("{action}: {answer}"));
            }
            for platform in ["darwin", "win32"] {
                let availability = run_one(&home, &json!({ "op": "availability", "platform": platform, "airgapped": false }));
                let state = &availability["fields"]["actions"][action];
                if state["state"] != "not_wired" || state["reason"] != answer["reason"] {
                    failures.push(format!("{platform} {action}: {state}"));
                }
            }
        }
        let _ = std::fs::remove_dir_all(home);
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn native_admin_5857_storage_reports_the_files_it_removed() {
        let home = temp_home("actual-clean");
        let node = read_node_id(&home).unwrap();
        let clean = |kind| run_one(&home, &json!({ "action": "storage.clean", "inputs": { "node": node, "kind": kind } }));
        let cache = home.join(".cache/dreamference/tmp");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("discard"), b"cache").unwrap();
        let removed = clean("caches");
        let empty = clean("caches");
        let logs = clean("rotatedLogs");
        let _ = std::fs::remove_dir_all(home);
        assert_eq!((&removed["ok"], &removed["fields"]["changed"], &removed["fields"]["freedBytes"]), (&json!(true), &json!(true), &json!(5)));
        for no_change in [empty, logs] {
            assert_eq!((&no_change["ok"], &no_change["fields"]["changed"]), (&json!(true), &json!(false)), "{no_change}");
        }
    }

    #[test]
    fn windows_and_mac_availability_has_no_platform_greyed_core_actions() {
        let home = temp_home("avail");
        for plat in ["win32", "darwin"] {
            let ans = run_one(
                &home,
                &json!({ "op": "availability", "platform": plat, "hasSource": false, "airgapped": false }),
            );
            assert_eq!(ans["ok"], true);
            assert_eq!(ans["fields"]["platform"], plat);
            for action in [
                "dashboard.summary",
                "status",
                "server.logs",
                "airgap.status",
                "airgap.set",
                "labs.list",
                "labs.set",
                "host.check",
                "diag.bundle",
                "audit.search",
                "audit.export",
                "alerts.list",
                "alerts.set",
                "storage.usage",
                "storage.clean",
                "backup.status",
                "node.list",
                "model.list",
            ] {
                assert_eq!(
                    ans["fields"]["actions"][action]["state"], "ready",
                    "{plat}: {action} must be ready, not greyed"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn shared_throttle_is_listed_and_written_to_accounts() {
        let home = temp_home("shared-throttle");
        let path = user_config_path(&home);
        atomic_write_bytes(&path, b"[accounts]\nother = true\n").unwrap();
        let listed = || {
            let result = action_labs_list(&home);
            result["fields"]["switches"]
                .as_array()
                .unwrap()
                .iter()
                .find(|switch| switch["name"] == "shared_throttle")
                .unwrap()["on"]
                .clone()
        };
        assert_eq!(listed(), false);
        for on in [true, false] {
            let inputs = json!({ "switch": "shared_throttle", "on": on });
            assert_eq!(action_labs_set(&home, &inputs)["ok"], true);
            assert_eq!(listed(), on);
            let settings: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
            assert_eq!(settings["accounts"]["shared_throttle"].as_bool(), Some(on));
            assert_eq!(settings["accounts"]["other"].as_bool(), Some(true));
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn native_dashboard_reports_configured_supervised_telegram() {
        const NODE_FIXTURE: &str = "RAGON_TEST_DASHBOARD_TELEGRAM_NODE";
        if let Some(node) = std::env::var_os(NODE_FIXTURE).map(PathBuf::from) {
            let home = node.join("user");
            // Tracker #2182: the state folder that the supervisor names, whatever it is called.
            let state = std::env::var_os(ragon_supervisor::sidecar::STATE_DIR_VAR).map_or_else(|| node.join("node"), PathBuf::from);
            let state_path = state.join("sidecars-state.json");
            let request = json!({"action": "dashboard.summary", "inputs": {}});
            let status = || run_one(&home, &request)["fields"]["bridges"]["telegram"].clone();
            assert_eq!(status(), false);
            std::fs::write(&state_path, r#"[{"id":"bridge-telegram","state":"running","port":3192}]"#).unwrap();
            assert_eq!(status(), false);
            let secret = node.join("secrets/telegram-bot-token");
            std::fs::write(&secret, "9:fixture").unwrap();
            assert_eq!(status(), true);
            std::fs::remove_file(secret).unwrap();
            assert_eq!(status(), false);
            return;
        }

        // A supervisor from before 0.9.12 does not name its state folder.
        for named in [None, Some("node"), Some("two")] {
            let dir = tempfile::tempdir().unwrap();
            for folder in ["node", "two", "user", "secrets"] {
                std::fs::create_dir(dir.path().join(folder)).unwrap();
            }
            let test = format!("{}::native_dashboard_reports_configured_supervised_telegram",
                module_path!().split_once("::").unwrap().1);
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", &test])
                .env(NODE_FIXTURE, dir.path())
                .env(crate::node_sidecars::NODE_DIR_VAR, dir.path())
                .env_remove(ragon_supervisor::sidecar::STATE_DIR_VAR)
                .env("CODEX_HOME", dir.path().join("other-profile"));
            if let Some(named) = named {
                command.env(ragon_supervisor::sidecar::STATE_DIR_VAR, dir.path().join(named));
            }
            let output = command.output().unwrap();
            assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{named:?}: {}", String::from_utf8_lossy(&output.stdout));
        }
    }

    #[test]
    fn read_worker_io_serves_reads_and_refuses_mutations() {
        let home = temp_home("rw");
        let input_lines = format!(
            "{}\n{}\n{}\n",
            json!({ "action": "dashboard.summary", "inputs": {} }),
            json!({ "action": "labs.set", "inputs": { "switch": "dflash2", "on": true } }),
            json!({ "op": "choices", "list": "node.list" }),
        );
        let mut cursor = std::io::Cursor::new(input_lines.into_bytes());
        let mut out = Vec::new();
        assert_eq!(run_read_worker_io(&home, &mut cursor, &mut out), 0);
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0], json!({ "ready": true, "mode": "read-only" }));
        assert_eq!(lines[1]["ok"], true);
        assert_eq!(
            lines[1]["fields"]["nodeId"],
            "11111111-1111-4111-8111-111111111111"
        );
        assert_eq!(lines[2]["ok"], false);
        assert_eq!(lines[2]["refused"], "read_only_worker");
        assert_eq!(lines[3]["ok"], true);
        assert_eq!(
            lines[3]["fields"]["items"][0]["id"],
            "11111111-1111-4111-8111-111111111111"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Every `job.*` operation and every job is a process of its own: `calls` at the same moment.
    fn at_once(calls: Vec<Box<dyn FnOnce() -> Value + Send>>) -> Vec<Value> {
        let together = std::sync::Arc::new(std::sync::Barrier::new(calls.len()));
        let threads: Vec<_> = calls
            .into_iter()
            .map(|call| {
                let together = together.clone();
                std::thread::spawn(move || {
                    together.wait();
                    call()
                })
            })
            .collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).collect()
    }

    /// Tracker #6429.
    #[test]
    fn jobs_6429_unknown_returns_the_row_identity() {
        let home = temp_home("unknown-row");
        let node = "22222222-2222-4222-8222-222222222222";
        let id = "0123456789abcdef";
        let record = json!({
            "id": id, "node": node, "action": "server.stop",
            "admin": { "id": "u1", "username": "sample" },
            "started": "2026-12-01T00:00:00Z", "ended": null, "state": "running",
        });
        assert_eq!(run_one(&home, &json!({"op":"job.index","record":record}))["ok"], true);
        let reply = run_one(&home, &json!({"op":"job.unknown","node":node,"job":id}));
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["node"], node);
        assert_eq!(reply["job"], id);
        assert_eq!(reply["entry"]["unknown"], true);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Tracker #4977: a job index or request receipts that cannot be read are not written over.
    #[test]
    fn jobs_4977_an_unreadable_store_is_refused_and_left_as_it_is() {
        let node = "11111111-1111-4111-8111-111111111111";
        let row = json!({ "id": "0123456789abcdef", "node": node, "action": "chat.stop",
            "admin": { "id": "u1", "username": "ana" },
            "started": "2026-12-01T00:00:00Z", "ended": null, "state": "running" });
        let (key, bound) = ("ab".repeat(32), "cd".repeat(32));
        let receipts = json!({
            &key: { "node": node, "action": "chat.stop", "job": null, "intent": "ef".repeat(32) },
            &bound: { "node": node, "action": "chat.stop", "job": "0123456789abcdef" },
        });
        let start = |request_key: Option<&str>| {
            let mut request = json!({ "op": "job.start", "node": node, "action": "diag.bundle",
                "inputs": { "node": node }, "admin": { "id": "u1", "username": "ana" } });
            if let Some(key) = request_key {
                request["requestKey"] = json!(key);
            }
            request
        };
        let cases = [
            ("index.json", "not JSON", json!({ "op": "job.index", "record": row })),
            ("index.json", "{}", start(None)),
            ("index.json", "[1]", json!({ "op": "job.index", "record": row })),
            ("index.json", "[1]", start(None)),
            ("index.json", "not JSON", json!({ "op": "job.index", "record": row, "requestKey": key })),
            ("index.json", "not JSON", json!({ "op": "job.receipt", "node": node, "action": "chat.stop", "requestKey": bound })),
            ("index.json", "not JSON", json!({ "op": "job.reserve", "node": node, "action": "chat.stop", "requestKey": bound })),
            ("index.json", "not JSON", json!({ "op": "job.list" })),
            ("receipts.json", "not JSON", json!({ "op": "job.index", "record": row, "requestKey": key })),
            ("receipts.json", "[]", start(Some(&key))),
            ("receipts.json", "not JSON", json!({ "op": "job.reserve", "node": node, "action": "diag.bundle",
                "inputs": { "node": node }, "requestKey": key })),
            ("receipts.json", "not JSON", json!({ "op": "job.claimed", "requestKey": key })),
            ("receipts.json", "not JSON", json!({ "action": "model.list", "inputs": {}, "requestKey": key })),
        ];
        let mut wrong = Vec::new();
        for (file, damaged, request) in cases {
            let home = temp_home("unreadable-store");
            let path = jobs_dir(&home).join(file);
            std::fs::create_dir_all(jobs_dir(&home)).unwrap();
            atomic_write_json(&index_path(&home), &json!([row])).unwrap();
            atomic_write_json(&receipts_path(&home), &receipts).unwrap();
            std::fs::write(&path, damaged).unwrap();
            let stores = || [index_path(&home), receipts_path(&home)].map(|path| std::fs::read_to_string(path).unwrap());
            let before = stores();
            let answer = run_one(&home, &request);
            let kept = stores() == before;
            // A refused start leaves no job record behind.
            let records = std::fs::read_dir(jobs_dir(&home)).unwrap().filter(|entry| {
                let name = entry.as_ref().unwrap().file_name().into_string().unwrap();
                name.len() == 21 && name.ends_with(".json")
            });
            let records = records.count();
            if answer["ok"] != false || answer["summary"] != BUSY_UNREADABLE_MSG || !kept || records != 0 {
                wrong.push(format!("{request} on {file} holding {damaged}: kept={kept} records={records}: {answer}"));
            }
            let _ = std::fs::remove_dir_all(&home);
        }
        assert!(wrong.is_empty(), "bug #4977:\n{}", wrong.join("\n"));
    }

    /// Tracker #4977: a start that cannot write one of its files leaves none of it behind.
    #[test]
    fn jobs_4977_a_start_that_cannot_be_written_down_leaves_nothing_behind() {
        let node = "11111111-1111-4111-8111-111111111111";
        let request = json!({ "op": "job.start", "node": node, "action": "diag.bundle", "inputs": { "node": node },
            "requestKey": "ab".repeat(32), "admin": { "id": "u1", "username": "ana" } });
        let row = json!({ "id": "0123456789abcdef", "node": node, "action": "chat.stop",
            "admin": { "id": "u1", "username": "ana" },
            "started": "2026-12-01T00:00:00Z", "ended": null, "state": "done" });
        let mut wrong = Vec::new();
        for full in ["index.json", "receipts.json"] {
            let home = temp_home("start-full-disk");
            atomic_write_json(&index_path(&home), &json!([row])).unwrap();
            let answer = job_start_with(&home, &request, |path, value| {
                if path.ends_with(full) {
                    return Err(std::io::Error::other("the disk is full"));
                }
                atomic_write_json(path, value)
            });
            let mut files: Vec<String> = std::fs::read_dir(jobs_dir(&home)).unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| !name.starts_with('.'))
                .collect();
            files.sort();
            if answer["summary"] != BUSY_UNREADABLE_MSG || files != ["index.json"] || load_index(&home) != [row.clone()] {
                wrong.push(format!("{full} not written: {files:?} {:?}: {answer}", load_index(&home)));
            }
            let _ = std::fs::remove_dir_all(&home);
        }
        assert!(wrong.is_empty(), "bug #4977:\n{}", wrong.join("\n"));
    }

    /// Tracker #4977: a start or a member's row that cannot be written down leaves every file as it was,
    /// a file that was not there included.
    #[test]
    fn jobs_4977_what_cannot_be_written_down_leaves_nothing_behind() {
        let node = "11111111-1111-4111-8111-111111111111";
        let admin = json!({ "id": "u1", "username": "sample" });
        let row = json!({ "id": "0123456789abcdef", "node": node, "action": "chat.stop", "admin": admin,
            "started": "2026-12-01T00:00:00Z", "ended": null, "state": "done" });
        let (key, other) = ("ab".repeat(32), "cd".repeat(32));
        let bound = json!({ &other: { "node": node, "action": "chat.stop", "job": "0123456789abcdef" } });
        let start = json!({ "op": "job.start", "node": node, "action": "diag.bundle", "inputs": { "node": node },
            "requestKey": key, "admin": admin });
        let mut added = row.clone();
        added["id"] = json!("fedcba9876543210");
        let bind = json!({ "op": "job.index", "record": added, "requestKey": key });
        let mut wrong = Vec::new();
        for request in [start, bind] {
            for full in ["index.json", "receipts.json"] {
                for (index, receipts) in [(None, None), (Some(json!([row])), None), (Some(json!([row])), Some(bound.clone()))] {
                    let home = temp_home("full-disk");
                    for (path, kept) in [(index_path(&home), &index), (receipts_path(&home), &receipts)] {
                        if let Some(kept) = kept {
                            atomic_write_json(&path, kept).unwrap();
                        }
                    }
                    let write = |path: &Path, value: &Value| {
                        if path.ends_with(full) {
                            return Err(std::io::Error::other("the disk is full"));
                        }
                        atomic_write_json(path, value)
                    };
                    let answer = match request["op"].as_str() {
                        Some("job.start") => job_start_with(&home, &request, write),
                        _ => job_index_with(&home, "job.index", &request, write),
                    };
                    let mut files: Vec<String> = std::fs::read_dir(jobs_dir(&home)).unwrap()
                        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                        .filter(|name| !name.starts_with('.'))
                        .collect();
                    files.sort();
                    let mut expected = Vec::new();
                    expected.extend(index.is_some().then_some("index.json"));
                    expected.extend(receipts.is_some().then_some("receipts.json"));
                    let kept = read_json_file(&index_path(&home)) == index && read_json_file(&receipts_path(&home)) == receipts;
                    if answer["summary"] != BUSY_UNREADABLE_MSG || files != expected || !kept {
                        wrong.push(format!("{} with {expected:?}, {full} not written: {files:?} {:?}: {answer}", request["op"], load_index(&home)));
                    }
                    let _ = std::fs::remove_dir_all(&home);
                }
            }
        }
        assert!(wrong.is_empty(), "bug #4977:\n{}", wrong.join("\n"));
    }

    /// Tracker #4977: when the receipts cannot be put back either, no row stays and the same request completes.
    #[test]
    fn jobs_4977_a_receipt_that_stays_behind_is_completed_by_the_same_request() {
        let node = "11111111-1111-4111-8111-111111111111";
        let admin = json!({ "id": "u1", "username": "sample" });
        let (key, other) = ("ab".repeat(32), "cd".repeat(32));
        let bound = json!({ &other: { "node": node, "action": "chat.stop", "job": "0123456789abcdef" } });
        let start = json!({ "op": "job.start", "node": node, "action": "diag.bundle", "inputs": { "node": node },
            "requestKey": key, "admin": admin });
        let bind = json!({ "op": "job.index", "requestKey": key, "record": {
            "id": "fedcba9876543210", "node": node, "action": "chat.stop", "admin": admin,
            "started": "2026-12-01T00:00:00Z", "ended": null, "state": "running" } });
        for (request, from) in [(&start, "index.json"), (&start, "receipts.json"), (&bind, "index.json"), (&bind, "receipts.json")] {
            let home = temp_home("stays-behind");
            atomic_write_json(&receipts_path(&home), &bound).unwrap();
            let full = std::cell::Cell::new(false);
            // The disk is full from this file on.
            let write = |path: &Path, value: &Value| {
                full.set(full.get() || path.ends_with(from));
                if full.get() {
                    return Err(std::io::Error::other("the disk is full"));
                }
                atomic_write_json(path, value)
            };
            let answer = match request["op"].as_str() {
                Some("job.start") => job_start_with(&home, request, write),
                _ => job_index_with(&home, "job.index", request, write),
            };
            assert_eq!(answer["summary"], BUSY_UNREADABLE_MSG, "{answer}");
            assert!(!index_path(&home).exists(), "bug #4977: {} left {:?} when {from} was not written", request["op"], load_index(&home));
            let again = run_one(&home, request);
            assert_eq!(again["ok"], true, "{again}");
            assert_eq!(load_index(&home).len(), 1, "{}", request["op"]);
            assert!(receipts_to_change(&home).unwrap().contains_key(&other), "{}", request["op"]);
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// Tracker #4977: no other process changes the index between a start's check of it and its row.
    #[test]
    fn jobs_4977_a_start_holds_the_index_from_its_check_to_its_row() {
        let home = temp_home("start-holds");
        let node = "11111111-1111-4111-8111-111111111111";
        let request = json!({ "op": "job.start", "node": node, "action": "diag.bundle", "inputs": { "node": node },
            "admin": { "id": "u1", "username": "ana" } });
        let held = std::cell::Cell::new(false);
        let answer = job_start_with(&home, &request, |path, value| {
            if !path.ends_with("index.json") {
                let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false)
                    .open(jobs_dir(&home).join(".index.lock"))?;
                held.set(lock.try_lock().is_err());
            }
            atomic_write_json(path, value)
        });
        assert_eq!(answer["ok"], true, "{answer}");
        assert!(held.get(), "bug #4977: the index was free while the job's record was written");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Tracker #4977: a second request reads the stores while the first start writes its row. It is
    /// told of a job only when that job has its row, whether the row can be written or not.
    #[test]
    fn jobs_4977_a_duplicate_start_is_told_of_no_job_before_its_row() {
        let node = "11111111-1111-4111-8111-111111111111";
        let key = "ab".repeat(32);
        let start = json!({ "op": "job.start", "node": node, "action": "diag.bundle", "inputs": { "node": node },
            "requestKey": key, "admin": { "id": "u1", "username": "sample" } });
        let receipt = json!({ "op": "job.receipt", "node": node, "action": "diag.bundle", "requestKey": key });
        let mut wrong = Vec::new();
        for full in [true, false] {
            let home = temp_home("duplicate");
            let (second, read) = (std::cell::RefCell::new(None), std::cell::RefCell::new(Value::Null));
            let first = job_start_with(&home, &start, |path, value| {
                if path.ends_with("index.json") {
                    *read.borrow_mut() = run_one(&home, &receipt);
                    let (root, request) = (home.clone(), start.clone());
                    let (tell, told) = std::sync::mpsc::channel();
                    let thread = std::thread::spawn(move || {
                        let answer = run_one(&root, &request);
                        let _ = tell.send(());
                        answer
                    });
                    // One that does not wait for this start has its answer by now.
                    let _ = told.recv_timeout(std::time::Duration::from_secs(2));
                    *second.borrow_mut() = Some(thread);
                    if full {
                        return Err(std::io::Error::other("the disk is full"));
                    }
                }
                atomic_write_json(path, value)
            });
            let second = second.into_inner().unwrap().join().unwrap();
            assert_eq!(first["ok"], !full, "{first}");
            assert_eq!(second["ok"], true, "{second}");
            let read = read.into_inner();
            if read["ok"] != true || !read["job"].is_null() {
                wrong.push(format!("the receipt named a job without a row: {read}"));
            }
            let index = load_index(&home);
            let job = second["job"].as_str().unwrap();
            if index.len() != 1 || index[0]["id"] != job || !jobs_dir(&home).join(format!("{job}.json")).exists() {
                wrong.push(format!("the second start was told of {job}, the index has {index:?}"));
            }
            if !full && first["job"] != second["job"] {
                wrong.push(format!("one request started two jobs: {first} {second}"));
            }
            let _ = std::fs::remove_dir_all(&home);
        }
        assert!(wrong.is_empty(), "bug #4977:\n{}", wrong.join("\n"));
    }

    /// Tracker #4977: a start whose process ends between its two stores ran no job. Its receipt names
    /// none, and the same request starts it.
    #[test]
    fn jobs_4977_a_start_cut_off_before_its_row_is_started_by_the_same_request() {
        let node = "11111111-1111-4111-8111-111111111111";
        let key = "ab".repeat(32);
        let start = json!({ "op": "job.start", "node": node, "action": "diag.bundle", "inputs": { "node": node },
            "requestKey": key, "admin": { "id": "u1", "username": "sample" } });
        let receipt = json!({ "op": "job.receipt", "node": node, "action": "diag.bundle", "requestKey": key });
        let home = temp_home("cut-off");
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            job_start_with(&home, &start, |path, value| {
                assert!(!path.ends_with("index.json"), "the process ends here");
                atomic_write_json(path, value)
            })
        }));
        assert!(cut.is_err());
        let bound = receipts_to_change(&home).unwrap()[&key]["job"].as_str().unwrap().to_string();
        assert!(jobs_dir(&home).join(format!("{bound}.json")).exists());

        let mut wrong = Vec::new();
        for op in ["job.receipt", "job.reserve"] {
            let mut request = receipt.clone();
            request["op"] = json!(op);
            let answer = run_one(&home, &request);
            if answer["ok"] != true || !answer["job"].is_null() {
                wrong.push(format!("{op} named a job that never ran: {answer}"));
            }
        }
        // Whether it ran cannot be told from an index that cannot be read.
        std::fs::write(index_path(&home), "{").unwrap();
        for request in [&start, &receipt] {
            let answer = run_one(&home, request);
            if answer["refused"] != "ownership" {
                wrong.push(format!("{} with an unreadable index: {answer}", request["op"]));
            }
        }
        std::fs::remove_file(index_path(&home)).unwrap();

        let again = run_one(&home, &start);
        assert_eq!(again["ok"], true, "{again}");
        let index = load_index(&home);
        if index.len() != 1 || index[0]["id"] != again["job"] {
            wrong.push(format!("the same request was told of {}, the index has {index:?}", again["job"]));
        }
        if again["job"] != bound && jobs_dir(&home).join(format!("{bound}.json")).exists() {
            wrong.push(format!("the record of {bound} stays behind"));
        }
        assert_eq!(run_one(&home, &start)["job"], again["job"]);
        assert_eq!(run_one(&home, &receipt)["job"], again["job"]);
        assert!(wrong.is_empty(), "bug #4977:\n{}", wrong.join("\n"));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Tracker #4977: without a row, a member's job is still named, since that is how the primary gets its
    /// row back (`job.repair` in runtime.rs), and so is a job of this node that ran.
    #[test]
    fn jobs_4977_a_receipt_still_names_a_job_that_ran_without_its_row() {
        let (local, member) = ("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222");
        let (job, key) = ("0123456789abcdef", "ab".repeat(32));
        for (node, state, pid) in [(member, None, false), (local, Some("done"), false), (local, Some("running"), true)] {
            let home = temp_home("no-row");
            let bound = json!({ &key: { "node": node, "action": "diag.bundle", "job": job } });
            atomic_write_json(&receipts_path(&home), &bound).unwrap();
            if let Some(state) = state {
                let record = json!({ "id": job, "node": node, "action": "diag.bundle", "state": state });
                atomic_write_json(&jobs_dir(&home).join(format!("{job}.json")), &record).unwrap();
            }
            if pid {
                std::fs::write(jobs_dir(&home).join(format!("{job}.pid")), "1").unwrap();
            }
            for op in ["job.receipt", "job.reserve"] {
                let answer = run_one(&home, &json!({ "op": op, "node": node, "action": "diag.bundle", "requestKey": key }));
                assert_eq!(answer["job"], job, "{op} {node} {state:?}: {answer}");
            }
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// Tracker #4977: a durable row or a process marker preserves a request's binding even when
    /// the job record cannot be recovered.
    #[test]
    fn jobs_4977_a_start_never_takes_the_place_of_a_job_that_ran() {
        let node = "11111111-1111-4111-8111-111111111111";
        let (job, key) = ("0123456789abcdef", "ab".repeat(32));
        let start = json!({ "op": "job.start", "node": node, "action": "diag.bundle", "inputs": { "node": node },
            "requestKey": key, "admin": { "id": "u1", "username": "sample" } });
        let row = json!({ "id": job, "node": node, "action": "diag.bundle", "admin": { "id": "u1", "username": "sample" },
            "started": "2026-12-01T00:00:00Z", "ended": null, "state": "running" });
        for (rows, has_marker) in [(json!([row]), false), (json!([]), true)] {
            let home = temp_home("keeps-its-files");
            let bound = json!({ &key: { "node": node, "action": "diag.bundle", "job": job } });
            atomic_write_json(&receipts_path(&home), &bound).unwrap();
            atomic_write_json(&index_path(&home), &rows).unwrap();
            let dir = jobs_dir(&home);
            let record = dir.join(format!("{job}.json"));
            let marker = dir.join(format!("{job}.pid"));
            std::fs::write(&record, "{").unwrap();
            if has_marker {
                std::fs::write(&marker, "1").unwrap();
            }
            let stores = || [index_path(&home), receipts_path(&home)].map(|path| std::fs::read(path).unwrap());
            let before = stores();
            let answer = run_one(&home, &start);
            assert_eq!(answer, refused(BUSY_UNREADABLE_MSG, "ownership"), "bug #4977: rows={rows}, marker={has_marker}");
            assert_eq!(stores(), before, "the index and request binding must stay unchanged");
            assert_eq!(std::fs::read(&record).unwrap(), b"{");
            if has_marker {
                assert_eq!(std::fs::read(&marker).unwrap(), b"1");
            }
            let records = std::fs::read_dir(&dir).unwrap().filter(|entry| {
                let name = entry.as_ref().unwrap().file_name().into_string().unwrap();
                name.len() == 21 && name.ends_with(".json")
            });
            assert_eq!(records.count(), 1, "the retry must leave only the original job");
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// Tracker #4977: a job looked up in an index that cannot be read is not answered as one that does not exist.
    #[test]
    fn jobs_4977_a_status_from_an_unreadable_index_is_refused() {
        let home = temp_home("status-unreadable");
        let status = json!({ "op": "job.status", "job": "0123456789abcdef" });
        assert_eq!(run_one(&home, &status)["refused"], "no_job");
        std::fs::create_dir_all(jobs_dir(&home)).unwrap();
        std::fs::write(index_path(&home), "{").unwrap();
        let answer = run_one(&home, &status);
        assert_eq!(answer["refused"], "ownership", "bug #4977: {answer}");
        assert_eq!(answer["summary"], BUSY_UNREADABLE_MSG);
        assert_eq!(std::fs::read_to_string(index_path(&home)).unwrap(), "{");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Tracker #6151.
    #[test]
    fn jobs_6151_writers_at_once_lose_no_row_no_end_and_no_receipt() {
        let home = temp_home("writers");
        let local = "11111111-1111-4111-8111-111111111111";
        let member = "22222222-2222-4222-8222-222222222222";
        let row = |id: &str, node: &str, action: &str| {
            json!({ "id": id, "node": node, "action": action, "inputs": {}, "admin": { "id": "u1", "username": "ana" },
                "started": "2026-12-01T00:00:00Z", "ended": null, "state": "running" })
        };
        let mut calls: Vec<Box<dyn FnOnce() -> Value + Send>> = Vec::new();
        for n in 0..16 {
            let (ends, starts) = (format!("{n:016x}"), format!("{:016x}", n + 100));
            let record = row(&ends, local, "labs.list");
            atomic_write_json(&jobs_dir(&home).join(format!("{ends}.json")), &record).unwrap();
            upsert_index_entry(&home, &record).unwrap();
            let at = home.clone();
            calls.push(Box::new(move || json!(execute_job(&at, &ends))));
            let at = home.clone();
            let request = json!({ "op": "job.index", "record": row(&starts, member, "chat.stop"), "requestKey": format!("{n:064x}") });
            calls.push(Box::new(move || run_one(&at, &request)));
        }
        at_once(calls);
        let listed = run_one(&home, &json!({ "op": "job.list" }));
        let mut states: Vec<(String, String)> = listed["jobs"].as_array().unwrap().iter()
            .map(|row| (row["id"].as_str().unwrap().to_string(), row["state"].as_str().unwrap().to_string()))
            .collect();
        states.sort();
        let expected: Vec<(String, String)> = (0..16).map(|n| (format!("{n:016x}"), "done".to_string()))
            .chain((0..16).map(|n| (format!("{:016x}", n + 100), "running".to_string())))
            .collect();
        assert_eq!(states, expected);
        for n in 0..16 {
            let claimed = run_one(&home, &json!({ "op": "job.claimed", "requestKey": format!("{n:064x}") }));
            assert_eq!(claimed["claimed"], true, "receipt {n}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Tracker #6151.
    #[test]
    fn jobs_6151_one_request_sent_twice_at_once_starts_one_job() {
        let home = temp_home("twice");
        let node = "11111111-1111-4111-8111-111111111111";
        let calls = (0..8).map(|_| {
            let at = home.clone();
            let request = json!({ "op": "job.start", "node": node, "action": "diag.bundle", "inputs": { "node": node },
                "requestKey": "ab".repeat(32), "admin": { "id": "u1", "username": "ana" } });
            Box::new(move || run_one(&at, &request)) as Box<dyn FnOnce() -> Value + Send>
        }).collect();
        let answers = at_once(calls);
        assert_eq!(answers[0]["ok"], true, "{}", answers[0]);
        assert!(answers.iter().all(|answer| answer["job"] == answers[0]["job"]), "{answers:?}");
        assert_eq!(load_index(&home).len(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn diag_bundle_job_lifecycle_produces_verified_archive() {
        let home = temp_home("bundle");
        let node_id = "11111111-1111-4111-8111-111111111111";
        let started = run_one(
            &home,
            &json!({
                "op": "job.start",
                "node": node_id,
                "action": "diag.bundle",
                "inputs": { "node": node_id },
                "requestKey": "abababababababababababababababababababababababababababababababab",
                "admin": { "id": "u1", "username": "ana" },
            }),
        );
        assert_eq!(started["ok"], true);
        let job_id = started["job"].as_str().unwrap();
        let _ = execute_job(&home, job_id);

        let status = run_one(&home, &json!({ "op": "job.status", "job": job_id }));
        assert_eq!(status["record"]["state"], "done");

        let wrong_owner = run_one(
            &home,
            &json!({
                "op": "job.bundle",
                "job": job_id,
                "admin": { "id": "u2", "username": "bo" },
            }),
        );
        assert_eq!(wrong_owner["refused"], "unowned_job");

        let bundle = run_one(
            &home,
            &json!({
                "op": "job.bundle",
                "job": job_id,
                "admin": { "id": "u1", "username": "ana" },
            }),
        );
        assert_eq!(bundle["ok"], true);
        assert!(bundle["byteSize"].as_u64().unwrap() > 20);
        let gz_path = jobs_dir(&home).join(job_id).join("bundle.tar.gz");
        let raw = std::fs::read(gz_path).unwrap();
        assert_eq!(&raw[..2], &[0x1f, 0x8b]);

        let _ = std::fs::remove_dir_all(&home);
    }

    /// Trackers #1813, #1950: a machine that only may have the key, or whose account gave it back.
    #[test]
    fn a_pairing_that_is_not_confirmed_is_no_known_node() {
        let home = tempfile::tempdir().unwrap();
        let nodes = config_dir(home.path()).join("nodes");
        std::fs::create_dir_all(&nodes).unwrap();
        let id = "22222222-2222-4222-8222-222222222222";
        for mark in ["unconfirmed", "unpair_confirmed", "wipe_confirmed"] {
            let mut record = json!({ "node": id, "name": "Attic", "user": "sample" });
            for (marked, known) in [(true, 0), (false, 1)] {
                record[mark] = json!(marked);
                std::fs::write(nodes.join(format!("{id}.json")), record.to_string()).unwrap();
                assert_eq!(known_node_ids(home.path()).len(), known, "{mark}");
            }
        }
    }

    #[test]
    fn audit_retention_prunes_expired_rows_and_preserves_rotated_search() {
        use super::super::audit::{AuditFile, AuditSink};
        use time::format_description::well_known::Rfc3339;
        let home = tempfile::tempdir().unwrap();
        let state = state_dir(home.path());
        std::fs::create_dir_all(&state).unwrap();
        let path = state.join("admin-audit.jsonl");
        let rotated = path.with_extension("jsonl.20010101T000000");
        let expired = b"{\"time\":\"2001-01-01T00:00:00Z\",\"action\":\"expired\"}\n";
        std::fs::write(&rotated, expired).unwrap();
        let now = time::OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
        let mut fixture = expired.to_vec();
        fixture.extend_from_slice(json!({ "time": now, "action": "recent" }).to_string().as_bytes());
        fixture.resize(10 * 1024 * 1024 + 128, b' ');
        fixture.push(b'\n');
        std::fs::write(&path, fixture).unwrap();

        AuditFile::new(path.clone()).record(&json!({ "time": now, "action": "new" }));

        assert!(!rotated.exists());
        assert!(std::fs::metadata(&path).unwrap().len() < 1024);
        for action in ["audit.search", "audit.export"] {
            let reply = action_audit(home.path(), action, &json!({}));
            let rows = reply["fields"]["items"].as_array().unwrap();
            let found: Vec<_> = rows.iter().filter_map(|row| row["action"].as_str()).collect();
            assert_eq!(found, ["recent", "new"]);
        }
    }

    #[test]
    fn audit_reads_the_good_rows_around_a_cut_character() {
        let home = tempfile::tempdir().unwrap();
        let state = state_dir(home.path());
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("admin-audit.jsonl"),
            b"{\"action\":\"first\"}\n{\"action\":\"broken\xc3\"}\n{\"action\":\"last\"}\n",
        ).unwrap();

        for action in ["audit.search", "audit.export"] {
            let reply = action_audit(home.path(), action, &json!({}));
            let rows = reply["fields"]["items"].as_array().unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["action"], "first");
            assert_eq!(rows[1]["action"], "last");
        }
    }

    const JOB: &str = "00112233445566aa";

    /// A running job's record and its pid file (`None`: there is none), as `spawn_detached_job` leaves them.
    fn running_job(home: &Path, pid_file: Option<&str>) -> Value {
        std::fs::create_dir_all(jobs_dir(home)).unwrap();
        atomic_write_json(&jobs_dir(home).join(format!("{JOB}.json")), &json!({ "id": JOB, "node": "n1", "action": "diag.bundle", "state": "running" })).unwrap();
        let path = jobs_dir(home).join(format!("{JOB}.pid"));
        let _ = std::fs::remove_file(&path);
        if let Some(text) = pid_file {
            std::fs::write(path, text).unwrap();
        }
        json!({ "job": JOB })
    }

    fn state_of(home: &Path) -> Value {
        read_json_file(&jobs_dir(home).join(format!("{JOB}.json"))).unwrap()["state"].clone()
    }

    fn assert_not_stopped(home: &Path, answer: &Value, case: &str) {
        assert_eq!((answer["ok"].as_bool(), answer["refused"].as_str()), (Some(false), Some("not_stopped")), "{case}: {answer}");
        assert_eq!(state_of(home), "running", "{case}");
    }

    #[test]
    fn a_log_read_settles_a_job_whose_program_is_gone() {
        let home = tempfile::tempdir().unwrap();
        let process = Running::start(false);
        running_job(home.path(), Some(&job_process::record_of(process.0.id())));
        let dir = jobs_dir(home.path());
        upsert_index_entry(home.path(), &read_json_file(&dir.join(format!("{JOB}.json"))).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{JOB}.log")), "first\nlast\n").unwrap();
        let read = || {
            let answer = run_one(home.path(), &json!({ "op": "job.log", "owner": "n1", "job": JOB, "from": 0 }));
            assert_eq!(answer["lines"], json!(["first", "last"]), "{answer}");
            (answer["state"].clone(), answer["ended"].clone())
        };

        assert_eq!(read(), (json!("running"), json!(false)));
        drop(process);

        assert_eq!(read(), (json!("interrupted"), json!(true)));
        assert_eq!(state_of(home.path()), "interrupted");
        assert_eq!(load_index(home.path())[0]["state"], "interrupted");
    }

    #[test]
    fn a_job_whose_program_is_gone_is_listed_as_interrupted() {
        for status_first in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let process = Running::start(false);
            let request = running_job(home.path(), Some(&job_process::record_of(process.0.id())));
            let path = jobs_dir(home.path()).join(format!("{JOB}.json"));
            upsert_index_entry(home.path(), &read_json_file(&path).unwrap()).unwrap();
            let listed = || job_list_op(home.path(), &json!({}))["jobs"][0]["state"].clone();
            let status = || job_status_op(home.path(), &request)["record"]["state"].clone();

            assert_eq!(listed(), "running");
            drop(process);
            let worker = std::fs::File::create(jobs_dir(home.path()).join(format!("{JOB}.work"))).unwrap();
            worker.lock().unwrap();
            assert_eq!(status(), "running");
            #[cfg(unix)]
            let _inherited_worker = worker.try_clone().unwrap();
            worker.unlock().unwrap();
            drop(worker);

            assert_eq!(if status_first { status() } else { listed() }, "interrupted");
            assert_eq!(state_of(home.path()), "interrupted");
            assert_eq!(load_index(home.path())[0]["state"], "interrupted");
        }
    }

    #[test]
    fn a_cancel_ends_only_the_process_the_job_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let mut process = Running::start(false);
        let pid = process.0.id();
        let record = job_process::record_of(pid);
        assert_eq!(record.split(' ').count(), 2, "{record}");
        // Another start time: the number went to another process, so the job itself is over.
        let request = running_job(dir.path(), Some(&format!("{pid} 1")));
        assert_eq!(job_cancel_op(dir.path(), &request)["ok"], true);
        assert!(process.alive(), "a process that is not the job's was ended");
        assert_eq!(state_of(dir.path()), "cancelled");
        // No start time (an older pid file): nothing says the process is the job's.
        let request = running_job(dir.path(), Some(&pid.to_string()));
        assert_not_stopped(dir.path(), &job_cancel_op(dir.path(), &request), "no start time");
        assert!(process.alive(), "an unidentified process was ended");
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn a_cancel_with_a_stable_process_identity_ends_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let mut process = Running::start(false);
        let record = job_process::record_of(process.0.id());
        let request = running_job(dir.path(), Some(&record));
        assert_eq!(job_cancel_op(dir.path(), &request)["ok"], true);
        assert!(!process.alive(), "the job's process goes on");
        assert_eq!(state_of(dir.path()), "cancelled");
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    #[test]
    fn a_cancel_without_a_stable_process_identity_refuses_a_live_job() {
        let dir = tempfile::tempdir().unwrap();
        let mut process = Running::start(false);
        let record = job_process::record_of(process.0.id());
        assert_eq!(record.split_whitespace().count(), 2);
        let request = running_job(dir.path(), Some(&record));
        assert_not_stopped(dir.path(), &job_cancel_op(dir.path(), &request), "live job");
        assert!(process.alive());
        drop(process);
        assert_eq!(job_cancel_op(dir.path(), &request)["ok"], true);
        assert_eq!(state_of(dir.path()), "cancelled");
    }

    /// No record of the process, or none that can be read, says nothing of whether the job runs.
    #[test]
    fn a_cancel_without_a_readable_process_record_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut process = Running::start(false);
        let pid = process.0.id();
        let start = job_process::record_of(pid);
        for text in [None, Some(String::new()), Some("job 1".into()), Some(format!("{pid} soon")), Some(format!("{start} 7")), Some("0 1".into())] {
            let request = running_job(dir.path(), text.as_deref());
            assert_not_stopped(dir.path(), &job_cancel_op(dir.path(), &request), &format!("{text:?}"));
        }
        assert!(process.alive());
    }

    #[test]
    fn admin_setters_refuse_invalid_state_without_changing_its_bytes() {
        let home = tempfile::tempdir().unwrap();
        let node = "11111111-1111-4111-8111-111111111111";
        std::fs::create_dir_all(config_dir(home.path())).unwrap();
        std::fs::write(config_dir(home.path()).join("node-id"), node).unwrap();
        let state = state_dir(home.path());
        std::fs::create_dir_all(&state).unwrap();
        let mut outcomes = Vec::new();
        for (action, file, inputs) in [
            ("fleet.tag.set", "fleet-tags.json", json!({ "node": node, "tag": "batch" })),
            ("alerts.set", "admin-alerts.json", json!({ "quietFrom": "22:00", "quietTo": "07:00" })),
        ] {
            let path = state.join(file);
            let reply = dispatch_native_action(home.path(), action, &inputs);
            assert_eq!(reply["ok"], true, "{action} must accept a missing file: {reply}");
            for original in [b"{broken".as_slice(), b"\xff", b"[]"] {
                std::fs::write(&path, original).unwrap();
                let reply = dispatch_native_action(home.path(), action, &inputs);
                let preserved = std::fs::read(&path).unwrap() == original;
                if reply["ok"] != false || !preserved {
                    outcomes.push((action, original, reply["ok"].clone(), preserved));
                }
            }
        }
        assert!(outcomes.is_empty(), "expected each setter to refuse and preserve bytes: {outcomes:?}");
    }

    #[test]
    fn a_cancel_that_did_not_end_the_job_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let mut process = Running::start(true);
        let request = running_job(dir.path(), Some(&job_process::record_of(process.0.id())));
        let answer = job_cancel_with(dir.path(), &request, job_process::tests::end_in_vain);
        assert_not_stopped(dir.path(), &answer, "still running");
        assert!(process.alive());
    }

    #[test]
    fn alerts_set_keeps_the_field_another_writer_saves_meanwhile() {
        let home = tempfile::tempdir().unwrap();
        let state = state_dir(home.path());
        std::fs::create_dir_all(&state).unwrap();
        let path = state.join("admin-alerts.json");
        std::fs::write(&path, r#"{"channels":{}}"#).unwrap();
        // The Python runner's side: it holds the lock from its read to its write.
        let lock = std::fs::File::create(state.join("admin-alerts.lock")).unwrap();
        lock.lock().unwrap();
        let mut stored = read_json_file(&path).unwrap();
        let root = home.path().to_path_buf();
        let second = std::thread::spawn(move || {
            dispatch_native_action(&root, "alerts.set", &json!({ "diskFull": "dashboardAndPhone" }))
        });
        // An unlocked writer finishes here, and is then written over.
        std::thread::sleep(std::time::Duration::from_millis(500));
        stored["channels"]["node-down"] = json!("dashboardAndPhone");
        std::fs::write(&path, stored.to_string()).unwrap();
        drop(lock);
        let reply = second.join().unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        let channels = read_json_file(&path).unwrap()["channels"].clone();
        assert_eq!(channels["node-down"], "dashboardAndPhone", "{channels}");
        assert_eq!(channels["disk-full"], "dashboardAndPhone", "{channels}");
    }
}
