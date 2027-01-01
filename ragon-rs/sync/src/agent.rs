//! The sync agent (specs/DREAMFERENCE_RAGON_SYNC.md §3, §5): one cycle a second, on every
//! enabled device, the node included.
//!
//! Each cycle it:
//! 1. scans `sessions/` and `archived_sessions/` and uploads what each of this device's interactive
//!    rollouts gained since the last cycle, whole lines only, by offset and prefix hash. `ragon exec`
//!    sessions stay out unless `[sync] exec`, and a thread whose folder is under `[sync] exclude`
//!    never leaves the device (one published before its folder was excluded is withdrawn);
//! 2. publishes the archive state (where the thread's newest rollout lies) and the name
//!    (`session_index.jsonl`) of each published thread when they change, with its clock's reading;
//! 3. deletes a thread on the hub once every rollout of it has been gone from this device for two
//!    scans in a row (`ragon delete`, or the TUI's `/delete`);
//! 4. reads the hub's manifest and applies what other devices decided about this device's threads:
//!    a deletion by archiving for seven days before rechecking the family and deleting it,
//!    and an archive state with `ragon archive` or
//!    `ragon unarchive`, Codex's own commands, never by moving files (Phase 0 found that moving a
//!    rollout breaks Codex's reads of it). A deleted thread with turns the hub never had stays on
//!    this device, unpublished, and `ragon sync status` says so.
//!
//! It never writes another device's thread into this device's store (that is `[sync] replicate`,
//! Phase 4), and it keeps its own state in `~/.ragon/sync/agent.json`.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use ragon_web_server::auth;
use ragon_web_server::sync_store;
use ragon_web_server::sync_store::Chain;
use ragon_web_server::sync_store::Clock;
use ragon_web_server::sync_store::Hlc;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;

use crate::client::HubClient;
use crate::client::UploadParams;
use crate::client::Uploaded;
use crate::config::DeviceFile;
use crate::config::Settings;
use crate::config::sync_dir;
use crate::scan;
use crate::scan::Local;

/// How often a running agent looks.
pub const INTERVAL: Duration = Duration::from_secs(1);
/// How many scans a thread must be missing in before it counts as deleted here.
const MISSING_SCANS: u32 = 2;
const REMOTE_DELETE_GRACE_SECONDS: u64 = 7 * 24 * 60 * 60;
/// How long one of Codex's commands may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// What the agent remembers of one of this device's rollouts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolloutState {
    pub thread: String,
    /// The ids the hub keeps it under: its own, or a continuation's when another device owned
    /// them first (§8).
    pub hub_rollout: String,
    pub hub_thread: String,
    pub fork_of: Option<String>,
    pub file: String,
    /// How much the hub holds, and its hash; the chain at the last chunk boundary.
    pub offset: u64,
    pub hash: String,
    pub chain: String,
    pub chain_len: u64,
    /// The file's size and modification time when it was last read to its end.
    pub stamp: (u64, u128),
    /// `session_meta.source` and `cwd`, read once.
    pub source: String,
    pub cwd: String,
    /// Why it is not published, when it is not.
    pub held: Option<String>,
}

/// What the agent remembers of one of this device's threads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadState {
    pub hub_thread: String,
    /// The archive state and name last published.
    pub archived: Option<bool>,
    pub name: Option<String>,
    /// The newest archive reading from another device that was applied here.
    pub applied_archive: String,
    /// Scans in a row in which no rollout of it was found.
    pub missing: u32,
    /// A sub-agent's thread whose deleted parent was kept here: it leaves the hub all the same.
    #[serde(default)]
    pub parent_deleted: bool,
}

/// A conversation whose hub copy is not continued by this device's file: it is not uploaded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    /// When it was found, in Unix milliseconds.
    pub since_ms: u64,
    /// `ragon fork` continued the local history since: nothing is left to do, so it is not shown.
    pub forked: bool,
}

/// The exact family that the hub acknowledged before the archive command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ArchivedFamily {
    /// Absent if the command's completion was never recorded.
    archived_at: Option<u64>,
    /// Archive-relative file paths and their acknowledged decompressed lengths and hashes.
    files: BTreeMap<String, (u64, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub cursor: u64,
    pub rollouts: BTreeMap<String, RolloutState>,
    pub threads: BTreeMap<String, ThreadState>,
    /// Threads deleted on the hub: never published again from here.
    pub deleted: BTreeSet<String>,
    /// Same-device divergences held until the user continues in a separate conversation.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conflicts: BTreeMap<String, Conflict>,
    /// Threads deleted elsewhere but kept here for their unsent turns, and what the user is told.
    #[serde(default)]
    pub kept: BTreeMap<String, String>,
    #[serde(default)]
    archives: BTreeMap<String, ArchivedFamily>,
    pub clock: String,
}

/// What one cycle did, for `ragon sync status` and the tests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    pub uploads: usize,
    pub bytes: u64,
    pub published: Vec<String>,
    pub deleted_on_hub: Vec<String>,
    pub applied: Vec<String>,
    pub errors: Vec<String>,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// When a thread was made, in Unix milliseconds: its id is a UUIDv7, which begins with that.
fn made_ms(thread: &str) -> u64 {
    let digits: String = thread.chars().filter(char::is_ascii_hexdigit).take(12).collect();
    u64::from_str_radix(&digits, 16).unwrap_or(0)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub struct Agent {
    codex_home: PathBuf,
    ragon: PathBuf,
    pub device: DeviceFile,
    pub settings: Settings,
    pub state: State,
    /// Inventories already verified in this process, usable only during the grace period.
    archive_observations: BTreeMap<String, Vec<Local>>,
    clock: Clock,
    /// The state as last written, so an idle cycle writes nothing.
    saved: String,
    /// The status as last written, and when.
    status_written: (String, std::time::Instant),
}

fn state_path(codex_home: &Path) -> PathBuf {
    sync_dir(codex_home).join("agent.json")
}

pub fn status_path(codex_home: &Path) -> PathBuf {
    sync_dir(codex_home).join("agent-status.json")
}

/// The chain over a rollout's first `length` bytes, or over all of it when it is shorter.
fn chain_of(local: &Local, length: u64) -> std::io::Result<Chain> {
    let mut bytes = scan::reader_from(local, 0)?.0.take(length);
    let mut chain = Chain::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = bytes.read(&mut buffer)?;
        if count == 0 {
            return Ok(chain);
        }
        chain.push(&buffer[..count]);
    }
}

fn uncertain(path: &Path) -> String {
    format!("incomplete rollout family: could not verify {}; sync will retry the scan", path.display())
}

/// The rollouts on disk that the scan left out: a second copy of one, a link. `Err` when a folder
/// cannot be listed whole, or changed since the scan.
fn left_out(home: &Path, locals: &[Local]) -> Result<Vec<PathBuf>, String> {
    let mut files: BTreeSet<_> = locals.iter().map(|local| local.path.clone()).collect();
    let mut found = Vec::new();
    let mut dirs = Vec::new();
    for root in ["sessions", "archived_sessions"] {
        let path = home.join(root);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => dirs.push(path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(uncertain(&path)),
        }
    }
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|_| uncertain(&dir))? {
            let entry = entry.map_err(|_| uncertain(&dir))?;
            let kind = entry.file_type().map_err(|_| uncertain(&entry.path()))?;
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if scan::parse_name(&entry.file_name().to_string_lossy()).is_some() {
                if !kind.is_file() || !files.remove(&entry.path()) {
                    found.push(entry.path());
                }
            } else if kind.is_symlink() {
                return Err(uncertain(&entry.path()));
            }
        }
    }
    files.first().map_or(Ok(found), |path| Err(uncertain(path)))
}

/// The thread that started this rollout's, from its own first line; `Err` when that line cannot be trusted.
fn parent_of(local: &Local) -> Result<Option<String>, String> {
    let uncertain = || uncertain(&local.path);
    let mut line = Vec::new();
    let reader = scan::reader_from(local, 0).map_err(|_| uncertain())?.0;
    BufReader::new(reader.take(1 << 20)).read_until(b'\n', &mut line).map_err(|_| uncertain())?;
    if line.last() != Some(&b'\n') {
        return Err(uncertain());
    }
    let line: Value = serde_json::from_slice(&line).map_err(|_| uncertain())?;
    let meta = line.get("payload").ok_or_else(uncertain)?;
    if line["type"] != "session_meta" || meta["id"].as_str() != Some(local.thread.as_str()) || meta["source"].is_null() {
        return Err(uncertain());
    }
    let explicit = meta.get("parent_thread_id").filter(|value| !value.is_null());
    let spawn = meta.pointer("/source/subagent/thread_spawn");
    let spawned_by = spawn.and_then(|value| value.get("parent_thread_id"));
    if spawn.is_some() && spawned_by.is_none() || explicit.zip(spawned_by).is_some_and(|(a, b)| a != b) {
        return Err(uncertain());
    }
    let Some(value) = explicit.or(spawned_by) else { return Ok(None) };
    value.as_str().filter(|id| sync_store::valid_id(id)).map(|id| Some(id.to_string())).ok_or_else(uncertain)
}

/// Verify the inventory used for a family decision. The ordinary display scan
/// skips unreadable entries and coalesces plain and compressed copies.
fn family_edges(home: &Path, locals: &[Local]) -> Result<Vec<(String, String)>, String> {
    if let Some(path) = left_out(home, locals)?.first() {
        return Err(uncertain(path));
    }
    let mut edges = Vec::new();
    for local in locals {
        if let Some(parent) = parent_of(local)? {
            edges.push((local.thread.clone(), parent));
        }
    }
    Ok(edges)
}

fn descendants(edges: &[(String, String)], roots: &BTreeSet<String>) -> BTreeSet<String> {
    let mut found = roots.clone();
    loop {
        let before = found.len();
        for (child, parent) in edges {
            if found.contains(parent) {
                found.insert(child.clone());
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

impl Agent {
    /// The agent of a paired device; `None` before `ragon sync enable`.
    pub fn load(codex_home: &Path, ragon: &Path, settings: Settings) -> Option<Agent> {
        let device = DeviceFile::load(codex_home)?;
        let state: State = std::fs::read_to_string(state_path(codex_home)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let clock = Clock::default();
        if let Some(seen) = Hlc::parse(&state.clock) {
            clock.observe(&seen);
        }
        let saved = serde_json::to_string(&State { clock: String::new(), ..state.clone() }).unwrap_or_default();
        let status_written = (String::new(), std::time::Instant::now());
        Some(Agent { codex_home: codex_home.to_path_buf(), ragon: ragon.to_path_buf(), device, settings, state, archive_observations: BTreeMap::new(), clock, saved, status_written })
    }

    /// Keeps the state, when a cycle changed it: an idle agent writes nothing.
    pub fn save(&mut self) -> std::io::Result<()> {
        let now = serde_json::to_string(&State { clock: String::new(), ..self.state.clone() }).unwrap_or_default();
        if now == self.saved {
            return Ok(());
        }
        self.state.clock = self.clock.tick(&self.device.device).to_string();
        auth::write_private(&state_path(&self.codex_home), &serde_json::to_string(&self.state).unwrap_or_default())?;
        self.saved = now;
        Ok(())
    }

    fn reading(&self) -> String {
        self.clock.tick(&self.device.device).to_string()
    }

    /// One cycle against the hub.
    pub async fn cycle(&mut self, hub: &HubClient) -> Report {
        self.cycle_with_clock(hub, unix_now).await
    }

    /// The part of a cycle that needs no hub, for an agent that finds none: the deletions this
    /// device already took on go on (§5.4).
    pub async fn cycle_without_hub(&mut self) -> Report {
        let mut report = Report::default();
        self.check_archives(&unix_now, &mut report).await;
        self.save_or_tell(&mut report);
        report
    }

    async fn check_archives(&mut self, now: &impl Fn() -> u64, report: &mut Report) {
        for thread in self.state.archives.keys().cloned().collect::<Vec<_>>() {
            self.check_archive(&thread, now, report).await;
        }
    }

    fn save_or_tell(&mut self, report: &mut Report) {
        if let Err(err) = self.save() {
            report.errors.push(format!("could not keep the agent's state: {err}"));
        }
    }

    /// One cycle with an injectable wall clock (Unix seconds), including across device restarts.
    pub async fn cycle_with_clock(&mut self, hub: &HubClient, now: impl Fn() -> u64) -> Report {
        let mut report = Report::default();
        self.check_archives(&now, &mut report).await;
        let locals = scan::scan(&self.codex_home);
        self.notice_forks(&locals);
        let mut publishable = std::borrow::Cow::Borrowed(&locals);
        if !self.state.deleted.is_empty() {
            match family_edges(&self.codex_home, &locals) {
                Err(err) => {
                    // Only the family decision waits (§5.4): a thread that surely has no parent is in no deleted family.
                    let unsure: BTreeSet<_> = locals.iter().filter(|local| !matches!(parent_of(local), Ok(None))).map(|local| &local.thread).collect();
                    publishable.to_mut().retain(|local| !unsure.contains(&local.thread));
                    report.errors.push(err);
                }
                Ok(edges) => {
                    let present: BTreeSet<&str> = locals.iter().map(|local| local.thread.as_str()).collect();
                    let missing = edges.iter().filter(|(_, parent)| !present.contains(parent.as_str()) && !self.state.deleted.contains(parent))
                        .map(|(_, parent)| parent.clone()).collect();
                    let unresolved = descendants(&edges, &missing);
                    if !unresolved.is_empty() {
                        publishable.to_mut().retain(|local| !unresolved.contains(&local.thread));
                    }
                    let private = descendants(&edges, &self.state.deleted);
                    for (child, parent) in &edges {
                        if private.contains(parent) {
                            if let Some(state) = self.state.threads.get_mut(child) {
                                state.parent_deleted = true;
                            }
                        }
                    }
                    self.state.deleted = private;
                }
            }
        }
        self.publish(hub, &publishable, &mut report).await;
        self.publish_meta(hub, &publishable, &mut report).await;
        self.notice_deletions(hub, &locals, &mut report).await;
        if let Err(err) = self.apply_manifest(hub, &now, &mut report).await {
            report.errors.push(err);
        }
        // The same file can hold up more than one step.
        let mut told = BTreeSet::new();
        report.errors.retain(|err| told.insert(err.clone()));
        self.save_or_tell(&mut report);
        report
    }

    /// A conflict whose local history the user continued with `ragon fork` since it was found is settled.
    fn notice_forks(&mut self, locals: &[Local]) {
        let Some(first) = self.state.conflicts.values().filter(|conflict| !conflict.forked).map(|conflict| conflict.since_ms).min() else { return };
        for local in locals.iter().filter(|local| made_ms(&local.thread) >= first) {
            let Some(meta) = scan::session_meta(local) else { continue };
            let Some(origin) = meta.get("forked_from_id").and_then(Value::as_str) else { continue };
            if let Some(conflict) = self.state.conflicts.get_mut(origin)
                && made_ms(&local.thread) >= conflict.since_ms
            {
                conflict.forked = true;
            }
        }
    }

    /// Whether a rollout stays on this device, and why.
    fn hold_reason(&self, state: &RolloutState) -> Option<String> {
        if self.state.deleted.contains(&state.thread) {
            return Some("deleted on the hub".to_string());
        }
        if state.source == "exec" && !self.settings.exec {
            return Some("a `ragon exec` session ([sync] exec is off)".to_string());
        }
        if !state.cwd.is_empty() && self.settings.excluded(&state.cwd) {
            return Some("its folder is excluded ([sync] exclude)".to_string());
        }
        None
    }

    async fn publish(&mut self, hub: &HubClient, locals: &[Local], report: &mut Report) {
        for local in locals {
            let entry = self.state.rollouts.entry(local.rollout.clone()).or_insert_with(|| {
                let meta = scan::session_meta(local).unwrap_or_default();
                RolloutState {
                    thread: local.thread.clone(),
                    hub_rollout: local.rollout.clone(),
                    hub_thread: local.thread.clone(),
                    file: local.file.clone(),
                    hash: sync_store::prefix_hash(b""),
                    chain: Chain::new().saved().0,
                    source: meta.get("source").map(sync_store::source_name).unwrap_or_default(),
                    cwd: meta.get("cwd").and_then(Value::as_str).unwrap_or_default().to_string(),
                    ..RolloutState::default()
                }
            });
            if entry.source.is_empty() && entry.offset == 0 {
                // Codex writes `session_meta` first; a file caught before it is read again.
                let meta = scan::session_meta(local).unwrap_or_default();
                entry.source = meta.get("source").map(sync_store::source_name).unwrap_or_default();
                entry.cwd = meta.get("cwd").and_then(Value::as_str).unwrap_or_default().to_string();
            }
            let state = entry.clone();
            let held = self.hold_reason(&state);
            // In a conflict the hub holds a copy, also when the state that knew of it was lost.
            let conflict = self.state.conflicts.contains_key(&local.thread);
            let excluded_now = held.as_deref().is_some_and(|why| why.contains("exclude")) && state.held.is_none() && (state.offset > 0 || conflict);
            if let Some(entry) = self.state.rollouts.get_mut(&local.rollout) {
                entry.held = held.clone();
            }
            if excluded_now {
                // Published before its folder was excluded: off the hub, kept here.
                match hub.withdraw(&state.hub_thread).await {
                    Ok(_) => {
                        if let Some(entry) = self.state.rollouts.get_mut(&local.rollout) {
                            (entry.offset, entry.hash, entry.chain, entry.chain_len, entry.stamp) =
                                (0, sync_store::prefix_hash(b""), Chain::new().saved().0, 0, (0, 0));
                        }
                        self.state.threads.remove(&state.thread);
                        self.state.conflicts.remove(&state.thread);
                    }
                    Err(err) => {
                        // Not held yet, so the next cycle withdraws it again.
                        if let Some(entry) = self.state.rollouts.get_mut(&local.rollout) {
                            entry.held = None;
                        }
                        report.errors.push(err);
                    }
                }
                continue;
            }
            if held.is_some() || conflict || state.source.is_empty() || state.stamp == local.stamp {
                continue;
            }
            match self.upload(hub, local, report).await {
                Ok(()) => {}
                Err(err) => report.errors.push(format!("{}: {err}", local.file)),
            }
        }
    }

    /// Uploads what one rollout gained, from what the hub holds to its last whole line.
    async fn upload(&mut self, hub: &HubClient, local: &Local, report: &mut Report) -> Result<(), String> {
        let Some(mut state) = self.state.rollouts.get(&local.rollout).cloned() else { return Ok(()) };
        let read_error = |err: std::io::Error| format!("could not read it: {err}");
        let (whole, end) = scan::line_bounds(local, state.chain_len).map_err(read_error)?;
        if whole < state.offset {
            return Err("it is shorter than what the hub holds; it was rewritten".to_string());
        }
        let tail_len = state.offset.checked_sub(state.chain_len)
            .filter(|&len| len < sync_store::CHUNK as u64)
            .ok_or("the agent's state is unreadable")?;
        let (mut reader, start) = scan::reader_from(local, state.chain_len).map_err(read_error)?;
        if start != state.chain_len {
            return Err("it is shorter than what the hub holds; it was rewritten".to_string());
        }
        let mut tail = vec![0; tail_len as usize];
        reader.read_exact(&mut tail).map_err(read_error)?;
        let mut chain = Chain::resume(&state.chain, state.chain_len, tail).ok_or("the agent's state is unreadable")?;
        while state.offset < whole {
            let count = (whole - state.offset).min(sync_store::UPLOAD_CAP as u64) as usize;
            let mut piece = vec![0; count];
            reader.read_exact(&mut piece).map_err(read_error)?;
            let params = UploadParams {
                offset: state.offset,
                prefix: chain.digest(),
                thread: (state.offset == 0).then(|| state.hub_thread.clone()),
                file: (state.offset == 0).then(|| state.file.clone()),
                archived: local.archived,
                fork_of: state.fork_of.clone().filter(|_| state.offset == 0),
            };
            chain.push(&piece);
            match hub.upload(&state.hub_rollout, &params, piece).await? {
                Uploaded::Taken { length, hash } => {
                    if length != chain.len() || hash != chain.digest() {
                        return Err("the hub's hash differs from this device's".to_string());
                    }
                    state.offset = length;
                    state.hash = hash;
                    report.uploads += 1;
                    report.bytes += count as u64;
                }
                Uploaded::Mismatch { length, hash } => {
                    // The hub holds more or other than this agent remembers (its state was lost,
                    // or an upload's answer was): resume where the hub is, if it holds this
                    // device's own bytes.
                    let recovered = chain_of(local, length).map_err(read_error)?;
                    if recovered.len() != length || recovered.digest() != hash {
                        // Known as published, so that its deletion and its archive state still go both ways.
                        self.state.threads.entry(state.thread.clone()).or_default().hub_thread = state.hub_thread;
                        self.state.conflicts.insert(state.thread, Conflict { since_ms: now_ms(), forked: false });
                        return Ok(());
                    }
                    (state.chain, state.chain_len) = recovered.saved();
                    (state.offset, state.hash) = (length, hash);
                    self.state.rollouts.insert(local.rollout.clone(), state);
                    // The next cycle continues from there.
                    return Ok(());
                }
                Uploaded::Owned { fork, thread } => {
                    state.fork_of = Some(state.hub_rollout.clone());
                    state.hub_rollout = fork;
                    state.hub_thread = thread;
                    (state.offset, state.hash, state.chain, state.chain_len) = (0, sync_store::prefix_hash(b""), Chain::new().saved().0, 0);
                    self.state.rollouts.insert(local.rollout.clone(), state);
                    return Ok(());
                }
                Uploaded::Gone => {
                    self.state.deleted.insert(state.thread.clone());
                    state.held = Some("deleted on the hub".to_string());
                    self.state.rollouts.insert(local.rollout.clone(), state);
                    return Ok(());
                }
            }
        }
        // Keep the chain at its last boundary, and the file's stamp once it is read to its end.
        (state.chain, state.chain_len) = chain.saved();
        if whole == end {
            state.stamp = local.stamp;
        }
        if state.offset > 0 {
            report.published.push(state.hub_thread.clone());
            self.state.threads.entry(state.thread.clone()).or_default().hub_thread = state.hub_thread.clone();
        }
        self.state.rollouts.insert(local.rollout.clone(), state);
        Ok(())
    }

    /// Archive state and names of the threads this device has published.
    async fn publish_meta(&mut self, hub: &HubClient, locals: &[Local], report: &mut Report) {
        // A few hundred bytes a thread: read whole each cycle (a deletion rewrites it).
        let names = scan::names(&self.codex_home);
        let threads: Vec<String> = self.state.threads.keys().cloned().collect();
        for thread in threads {
            if self.state.deleted.contains(&thread) { continue; }
            let mine: Vec<&Local> = locals.iter().filter(|local| local.thread == thread).collect();
            let Some(newest) = mine.iter().max_by(|a, b| a.file.cmp(&b.file)) else { continue };
            let Some(state) = self.state.threads.get(&thread).cloned() else { continue };
            let mut body = serde_json::Map::new();
            if state.archived != Some(newest.archived) {
                body.insert("archived".to_string(), json!(newest.archived));
                body.insert("archived_hlc".to_string(), json!(self.reading()));
            }
            let name = names.get(&thread).cloned();
            if name.is_some() && name != state.name {
                body.insert("name".to_string(), json!(name));
                body.insert("name_hlc".to_string(), json!(self.reading()));
            }
            if body.is_empty() {
                continue;
            }
            match hub.set_meta(&state.hub_thread, Value::Object(body.clone())).await {
                Ok(_) => {
                    let entry = self.state.threads.entry(thread.clone()).or_default();
                    if body.contains_key("archived") {
                        entry.archived = Some(newest.archived);
                    }
                    if body.contains_key("name") {
                        entry.name = name;
                    }
                }
                Err(err) => report.errors.push(err),
            }
        }
    }

    /// A thread with no rollout left on this device was deleted here: delete it on the hub.
    async fn notice_deletions(&mut self, hub: &HubClient, locals: &[Local], report: &mut Report) {
        let mut present: BTreeSet<String> = locals.iter().map(|local| local.thread.clone()).collect();
        if self.state.threads.keys().any(|id| !present.contains(id)) {
            // A file that does not read is still there by its name; a folder that does not list may hold any thread.
            match left_out(&self.codex_home, locals) {
                Ok(paths) => present.extend(paths.iter().filter_map(|path| Some(scan::parse_name(&path.file_name()?.to_string_lossy())?.0))),
                Err(err) => {
                    report.errors.push(err);
                    return;
                }
            }
        }
        let threads: Vec<String> = self.state.threads.keys().cloned().collect();
        for thread in threads {
            let leaves = self.state.threads.get(&thread).is_some_and(|state| state.parent_deleted);
            if present.contains(&thread) && !leaves {
                if let Some(state) = self.state.threads.get_mut(&thread) {
                    state.missing = 0;
                }
                continue;
            }
            let Some(state) = self.state.threads.get_mut(&thread) else { continue };
            state.missing += 1;
            if state.missing < MISSING_SCANS {
                continue;
            }
            let hub_thread = state.hub_thread.clone();
            match hub.delete(&hub_thread).await {
                Ok(held) => {
                    if held {
                        report.deleted_on_hub.push(hub_thread);
                    }
                    self.forget_thread(&thread);
                }
                Err(err) => report.errors.push(err),
            }
        }
    }

    fn forget_thread(&mut self, thread: &str) {
        self.state.threads.remove(thread);
        self.state.conflicts.remove(thread);
        self.state.rollouts.retain(|_, rollout| rollout.thread != thread);
    }

    /// The local thread a hub thread id is, when it is one of this device's.
    fn local_thread(&self, hub_thread: &str) -> Option<String> {
        self.state.threads.iter().find(|(_, state)| state.hub_thread == hub_thread).map(|(thread, _)| thread.clone())
    }

    fn family_files(&self, thread: &str) -> Result<(BTreeSet<String>, Vec<Local>), String> {
        let locals = scan::scan(&self.codex_home);
        let edges = family_edges(&self.codex_home, &locals)?;
        let family = descendants(&edges, &BTreeSet::from([thread.to_string()]));
        let files = locals.into_iter().filter(|local| family.contains(&local.thread)).collect();
        Ok((family, files))
    }

    fn keep(&mut self, thread: &str, reason: &str, report: &mut Report) {
        let name = scan::names(&self.codex_home).remove(thread).map(|name| format!("\"{name}\" ")).unwrap_or_default();
        let told = format!(
            "the conversation {name}({thread}) was deleted on another device, but {reason}: it is kept here and no longer synced. `ragon resume {thread}` opens it, `ragon delete {thread}` deletes it"
        );
        report.errors.push(told.clone());
        self.state.kept.insert(thread.to_string(), told);
    }

    fn suppress_family(&mut self, thread: &str, family: &BTreeSet<String>) {
        self.state.deleted.insert(thread.to_owned());
        for child in family.iter().filter(|child| *child != thread) {
            self.state.deleted.insert(child.clone());
            if let Some(state) = self.state.threads.get_mut(child) {
                state.parent_deleted = true;
            }
        }
    }

    /// The family as it is now, when its files are the recorded ones, unchanged; `None` when they are
    /// not. Listed again after the files were read: one that appeared meanwhile was not verified.
    fn verified_family(&self, thread: &str) -> Result<Option<(BTreeSet<String>, Vec<Local>)>, String> {
        let (mut family, mut locals) = self.family_files(thread)?;
        for _ in 0..3 {
            if !self.archive_matches(&locals, &self.state.archives[thread], true)? {
                return Ok(None);
            }
            let (family_now, now) = self.family_files(thread)?;
            if now.len() == locals.len() && now.iter().all(|local| locals.contains(local)) {
                return Ok(Some((family, locals)));
            }
            (family, locals) = (family_now, now);
        }
        Err(format!("the files of {thread} keep changing; sync will retry"))
    }

    /// Archives what is still live of a recorded family. The files when every one was then seen archived
    /// and unchanged; `None` when a file changed, appeared, went, or did not move.
    async fn archive_family(&self, thread: &str) -> Result<Option<Vec<Local>>, String> {
        let mut asked = BTreeSet::new();
        loop {
            // Before every command: Codex archives spawned descendants along with a member, and a
            // turn may have been written while the last command ran.
            let verified = self.verified_family(thread).map_err(|err| format!("could not verify archive {thread}: {err}"))?;
            let Some((family, locals)) = verified else { return Ok(None) };
            let live = |member: &str| locals.iter().any(|local| local.thread == member && !local.archived);
            let next = std::iter::once(thread).chain(family.iter().map(String::as_str)).find(|member| live(member) && !asked.contains(*member));
            let Some(member) = next else { return Ok(locals.iter().all(|local| local.archived).then_some(locals)) };
            self.codex(&["archive", member]).await.map_err(|err| format!("could not archive {member} here: {err}"))?;
            asked.insert(member.to_owned());
        }
    }

    async fn archive_deleted(&mut self, thread: &str, now: &impl Fn() -> u64, report: &mut Report) -> Result<(), String> {
        self.state.deleted.insert(thread.to_owned());
        let (family, locals) = self.family_files(thread)?;
        let mut files = BTreeMap::new();
        for local in &locals {
            let chain = chain_of(local, u64::MAX).map_err(|err| format!("could not verify {}: {err}", local.file))?;
            let fingerprint = (chain.len(), chain.digest());
            if !self.state.rollouts.get(&local.rollout).is_some_and(|ack| ack.thread == local.thread
                && ack.offset == fingerprint.0 && ack.hash == fingerprint.1) {
                self.suppress_family(thread, &family);
                self.keep(thread, "has turns that were never sent from this one", report);
                self.forget_thread(thread);
                return Ok(());
            }
            files.insert(local.file.clone(), fingerprint);
        }
        if !locals.iter().any(|local| local.thread == thread) {
            return Err(format!("could not locate {thread} to archive; sync will retry"));
        }

        // Record the evidence before the command. Recovery verifies the archive before starting a fresh grace period.
        self.state.archives.insert(thread.to_owned(), ArchivedFamily { archived_at: None, files });
        self.finish_archive(thread, now, report).await
    }

    /// Carries out a recorded archive, also one that was interrupted or failed, without the hub. The
    /// intent stays on an error: `check_archive` tries again every cycle (§5.4).
    async fn finish_archive(&mut self, thread: &str, now: &impl Fn() -> u64, report: &mut Report) -> Result<(), String> {
        // No file moves before the intent is on disk; an earlier save may have failed.
        self.save().map_err(|err| format!("could not record archive intent for {thread}: {err}"))?;
        let archived = self.archive_family(thread).await?;
        // The seven days start here, with the family seen archived, not when a command returned.
        let now = now();
        let family = self.family_files(thread).map(|(family, _)| family).unwrap_or_default();
        self.suppress_family(thread, &family);
        if let Some(locals) = archived {
            self.remember_archive(thread, locals);
            self.state.archives.get_mut(thread).expect("recorded archive intent").archived_at = Some(now);
            report.applied.push(format!("archived {thread}"));
        } else {
            self.keep(thread, "its archive changed", report);
            self.state.archives.remove(thread);
        }
        self.forget_thread(thread);
        Ok(())
    }

    /// Whether the family's files are the recorded ones, unchanged, all of them archived; with
    /// `or_live`, a file still under `sessions/` counts too. Names are compared without `.zst`, which
    /// Codex may add at any time (§5.2).
    fn archive_matches(&self, locals: &[Local], archive: &ArchivedFamily, or_live: bool) -> Result<bool, String> {
        if locals.len() != archive.files.len() {
            return Ok(false);
        }
        let root = self.codex_home.join("archived_sessions");
        for local in locals {
            // A recorded name is a file's name alone; live files sit in dated folders, archived ones do not.
            let in_place = (or_live && !local.archived) || local.path.parent() == Some(root.as_path());
            // An intent saved by an earlier build may name a rollout with its `.zst`.
            let recorded = archive.files.get(&local.file).or_else(|| archive.files.get(&format!("{}.zst", local.file)));
            let Some(expected) = recorded.filter(|_| in_place) else {
                return Ok(false);
            };
            let chain = chain_of(local, u64::MAX).map_err(|err| format!("could not verify {}: {err}", local.file))?;
            if chain.len() != expected.0 || chain.digest() != expected.1 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn check_archive(&mut self, thread: &str, now: &impl Fn() -> u64, report: &mut Report) {
        let previous = self.archive_observations.remove(thread);
        let archive = &self.state.archives[thread];
        let Some(start) = archive.archived_at else {
            if let Err(err) = self.finish_archive(thread, now, report).await {
                report.errors.push(err);
            }
            return;
        };
        let in_grace = now().saturating_sub(start) < REMOTE_DELETE_GRACE_SECONDS;
        let checked = self.family_files(thread).and_then(|(_, locals)| {
            // Validate the full inventory on every check. At the deadline, always hash its bytes.
            if in_grace && previous.as_ref() == Some(&locals) {
                return Ok(Some(locals));
            }
            self.archive_matches(&locals, archive, false).map(|matches| matches.then_some(locals))
        });
        match checked {
            Ok(Some(locals)) if in_grace => {
                self.remember_archive(thread, locals);
                return;
            }
            Ok(Some(_)) => match self.codex(&["delete", "--force", thread]).await {
                Ok(()) => report.applied.push(format!("deleted {thread}")),
                Err(err) => {
                    report.errors.push(format!("could not delete {thread} here: {err}"));
                    return;
                }
            },
            Err(err) => {
                report.errors.push(format!("could not verify archive {thread}: {err}"));
                return;
            }
            Ok(None) => self.keep(thread, "its archive changed", report),
        }
        self.state.archives.remove(thread);
    }

    fn remember_archive(&mut self, thread: &str, locals: Vec<Local>) {
        if locals.iter().all(|local| local.stamp.1 != 0) {
            self.archive_observations.insert(thread.to_owned(), locals);
        }
    }

    /// What other devices decided about this device's threads.
    async fn apply_manifest(&mut self, hub: &HubClient, now: &impl Fn() -> u64, report: &mut Report) -> Result<(), String> {
        let manifest = hub.manifest(self.state.cursor, 0).await?;
        let mut waits = false;
        for tombstone in manifest.get("tombstones").and_then(Value::as_array).cloned().unwrap_or_default() {
            let by = tombstone.get("by").and_then(Value::as_str).unwrap_or_default();
            let withdrawn = tombstone.get("withdrawn").and_then(Value::as_bool).unwrap_or(false);
            let Some(hub_thread) = tombstone.get("thread").and_then(Value::as_str) else { continue };
            if by == self.device.device || withdrawn {
                continue;
            }
            let Some(thread) = self.local_thread(hub_thread) else { continue };
            if !self.state.kept.contains_key(&thread) && !self.state.archives.contains_key(&thread)
                && !self.state.threads.get(&thread).is_some_and(|state| state.parent_deleted) {
                if let Err(err) = self.archive_deleted(&thread, now, report).await {
                    report.errors.push(err);
                    waits = true;
                }
            }
        }
        for record in manifest.get("rollouts").and_then(Value::as_array).cloned().unwrap_or_default() {
            for key in ["archived_hlc", "name_hlc"] {
                if let Some(seen) = record.get(key).and_then(Value::as_str).and_then(Hlc::parse) {
                    self.clock.observe(&seen);
                }
            }
            if record.get("owner").and_then(Value::as_str) != Some(self.device.device.as_str()) {
                continue;
            }
            let Some(hub_thread) = record.get("thread").and_then(Value::as_str) else { continue };
            let Some(thread) = self.local_thread(hub_thread) else { continue };
            if self.state.deleted.contains(&thread) { continue; }
            let Some(reading) = record.get("archived_hlc").and_then(Value::as_str).and_then(Hlc::parse) else { continue };
            let archived = record.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let Some(state) = self.state.threads.get(&thread).cloned() else { continue };
            let applied = Hlc::parse(&state.applied_archive);
            if reading.device == self.device.device || applied.as_ref().is_some_and(|applied| reading <= *applied) {
                continue;
            }
            if state.archived != Some(archived) {
                let command = if archived { "archive" } else { "unarchive" };
                match self.codex(&[command, &thread]).await {
                    Ok(()) => report.applied.push(format!("{command}d {thread}")),
                    Err(err) => {
                        report.errors.push(format!("could not {command} {thread} here: {err}"));
                        continue;
                    }
                }
            }
            // What the files say now, not what was asked: a command that left the rollout where it
            // was must not make the next cycle publish the old state over the new one as a change.
            let lies_archived = scan::scan(&self.codex_home)
                .into_iter()
                .filter(|local| local.thread == thread)
                .max_by(|a, b| a.file.cmp(&b.file))
                .map_or(archived, |newest| newest.archived);
            if let Some(entry) = self.state.threads.get_mut(&thread) {
                entry.archived = Some(lies_archived);
                entry.applied_archive = reading.to_string();
            }
        }
        // A deletion that could not be carried out yet is asked for again.
        if let Some(cursor) = manifest.get("cursor").and_then(Value::as_u64).filter(|_| !waits) {
            self.state.cursor = cursor;
        }
        Ok(())
    }

    /// One of Codex's own commands through this `ragon`, as the user would run it.
    async fn codex(&self, args: &[&str]) -> Result<(), String> {
        let mut command = tokio::process::Command::new(&self.ragon);
        command.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
        let output = tokio::time::timeout(COMMAND_TIMEOUT, command.output())
            .await
            .map_err(|_| format!("`ragon {}` took too long", args.join(" ")))?
            .map_err(|err| format!("could not run ragon: {err}"))?;
        if output.status.success() {
            Ok(())
        } else {
            let said = String::from_utf8_lossy(&output.stderr);
            Err(format!("`ragon {}` failed: {}", args.join(" "), said.trim()))
        }
    }

    /// How many rollouts have bytes the hub does not hold yet.
    pub fn pending(&self, locals: &[Local]) -> usize {
        locals
            .iter()
            .filter(|local| !self.state.conflicts.contains_key(&local.thread))
            .filter(|local| self.state.rollouts.get(&local.rollout).is_none_or(|state| state.held.is_none() && state.stamp != local.stamp))
            .count()
    }

    /// What `ragon sync status` reads: written when it changes, and at least every 30 seconds so
    /// its time says the agent is alive.
    /// A thread kept for its unsent turns has its line for as long as it is here: a cycle's errors
    /// are gone a second later.
    pub fn write_status(&mut self, hub: &str, hub_node: Option<&str>, report: &Report, pending: usize) {
        let mut errors = report.errors.clone();
        if !self.state.kept.is_empty() {
            let here: BTreeSet<String> = scan::scan(&self.codex_home).into_iter().map(|local| local.thread).collect();
            let kept = self.state.kept.iter().filter(|(thread, told)| here.contains(*thread) && !report.errors.contains(told));
            errors.extend(kept.map(|(_, told)| told.clone()));
        }
        let conflicts: Vec<_> = self.state.conflicts.iter().filter(|(_, conflict)| !conflict.forked).map(|(thread, _)| {
            format!("Sync conflict for {thread}: the hub's copy differs from this device's file. Run `ragon fork {thread}` to continue the local history separately.")
        }).collect();
        let body = json!({
            "hub": hub,
            "hub_node": hub_node,
            "device": self.device.device,
            "cursor": self.state.cursor,
            "published": self.state.threads.len(),
            "pending": pending,
            "errors": errors,
            "conflicts": conflicts,
        });
        let text = body.to_string();
        if text == self.status_written.0 && self.status_written.1.elapsed() < Duration::from_secs(30) {
            return;
        }
        let mut status = body;
        status["at"] = json!(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
        let _ = auth::write_private(&status_path(&self.codex_home), &status.to_string());
        self.status_written = (text, std::time::Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-sync-agent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn paired(home: &Path, settings: Settings) -> Agent {
        let device = DeviceFile { device: "device-a".to_string(), name: "test".to_string(), secret: "not-a-secret".to_string(), port: 3100, local: true };
        device.save(home).unwrap();
        Agent::load(home, Path::new("/nonexistent/ragon"), settings).unwrap()
    }

    fn rollout(thread: &str, source: &str, cwd: &str) -> RolloutState {
        RolloutState { thread: thread.to_string(), source: source.to_string(), cwd: cwd.to_string(), ..RolloutState::default() }
    }

    fn local(rollout: &str, stamp: (u64, u128)) -> Local {
        Local { path: PathBuf::new(), file: String::new(), thread: String::new(), rollout: rollout.to_string(), archived: false, compressed: false, stamp }
    }

    #[test]
    fn an_unpaired_device_has_no_agent() {
        let home = scratch("unpaired");
        assert!(Agent::load(&home, Path::new("/nonexistent/ragon"), Settings::default()).is_none());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn hold_reason_names_what_keeps_a_rollout_here() {
        let home = scratch("hold");
        let mut agent = paired(&home, Settings { exclude: vec![PathBuf::from("/secret")], ..Settings::default() });

        assert_eq!(agent.hold_reason(&rollout("t", "cli", "/work")), None);
        assert!(agent.hold_reason(&rollout("t", "exec", "/work")).unwrap().contains("[sync] exec"));
        assert!(agent.hold_reason(&rollout("t", "cli", "/secret/inner")).unwrap().contains("[sync] exclude"));
        // A folder not read yet excludes nothing, and a sibling with the same prefix is not inside.
        assert_eq!(agent.hold_reason(&rollout("t", "cli", "")), None);
        assert_eq!(agent.hold_reason(&rollout("t", "cli", "/secret-not")), None);

        agent.settings.exec = true;
        assert_eq!(agent.hold_reason(&rollout("t", "exec", "/work")), None);

        // A deletion outranks every other reason.
        agent.state.deleted.insert("t".to_string());
        assert!(agent.hold_reason(&rollout("t", "cli", "/secret/inner")).unwrap().contains("deleted on the hub"));
        assert_eq!(agent.hold_reason(&rollout("other", "cli", "/work")), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn forgetting_a_thread_takes_only_its_own_rollouts() {
        let home = scratch("forget");
        let mut agent = paired(&home, Settings::default());
        agent.state.threads.insert("t1".to_string(), ThreadState { hub_thread: "hub-1".to_string(), ..ThreadState::default() });
        agent.state.threads.insert("t2".to_string(), ThreadState { hub_thread: "hub-2".to_string(), ..ThreadState::default() });
        agent.state.rollouts.insert("r1".to_string(), rollout("t1", "cli", ""));
        agent.state.rollouts.insert("r2".to_string(), rollout("t2", "cli", ""));

        assert_eq!(agent.local_thread("hub-1").as_deref(), Some("t1"));
        assert_eq!(agent.local_thread("t1"), None);

        agent.forget_thread("t1");

        assert_eq!(agent.local_thread("hub-1"), None);
        assert_eq!(agent.local_thread("hub-2").as_deref(), Some("t2"));
        assert_eq!(agent.state.rollouts.keys().collect::<Vec<_>>(), ["r2"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn pending_counts_rollouts_with_bytes_the_hub_lacks() {
        let home = scratch("pending");
        let mut agent = paired(&home, Settings::default());
        agent.state.rollouts.insert("same".to_string(), RolloutState { stamp: (10, 1), ..RolloutState::default() });
        agent.state.rollouts.insert("grown".to_string(), RolloutState { stamp: (10, 1), ..RolloutState::default() });
        agent.state.rollouts.insert("held".to_string(), RolloutState { stamp: (10, 1), held: Some("kept".to_string()), ..RolloutState::default() });

        assert_eq!(agent.pending(&[]), 0);
        assert_eq!(agent.pending(&[local("same", (10, 1))]), 0);
        assert_eq!(agent.pending(&[local("grown", (20, 2))]), 1);
        assert_eq!(agent.pending(&[local("held", (20, 2))]), 0);
        assert_eq!(agent.pending(&[local("new", (1, 1))]), 1);
        assert_eq!(agent.pending(&[local("same", (10, 1)), local("grown", (20, 2)), local("held", (20, 2)), local("new", (1, 1))]), 2);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_idle_agent_writes_nothing_and_a_new_one_reads_what_was_kept() {
        let home = scratch("save");
        let mut agent = paired(&home, Settings::default());
        agent.state.cursor = 7;
        agent.save().unwrap();
        let path = state_path(&home);
        let kept: State = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(kept.cursor, 7);
        assert!(Hlc::parse(&kept.clock).is_some());

        std::fs::remove_file(&path).unwrap();
        agent.save().unwrap();
        assert!(!path.exists(), "no change, so no write");

        agent.state.cursor = 8;
        agent.save().unwrap();
        let kept: State = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        let next = Agent::load(&home, Path::new("/nonexistent/ragon"), Settings::default()).unwrap();
        assert_eq!(next.state, kept);
        // The clock goes on from the reading it kept, never back.
        assert!(Hlc::parse(&next.reading()).unwrap() > Hlc::parse(&kept.clock).unwrap());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_state_file_that_cannot_be_read_starts_the_agent_afresh() {
        let home = scratch("corrupt");
        let _ = paired(&home, Settings::default());
        std::fs::write(state_path(&home), "{ not json").unwrap();
        let agent = Agent::load(&home, Path::new("/nonexistent/ragon"), Settings::default()).unwrap();
        assert_eq!(agent.state, State::default());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_state_from_before_kept_threads_keeps_its_deletions() {
        let home = scratch("before-kept");
        let _ = paired(&home, Settings::default());
        let old = r#"{"cursor":9,"rollouts":{},"threads":{"t":{"hub_thread":"h","archived":null,"name":null,"applied_archive":"","missing":0}},"deleted":["gone"],"clock":""}"#;
        std::fs::write(state_path(&home), old).unwrap();
        let agent = Agent::load(&home, Path::new("/nonexistent/ragon"), Settings::default()).unwrap();
        assert_eq!(agent.state.cursor, 9);
        assert!(agent.state.deleted.contains("gone") && agent.state.threads.contains_key("t"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_status_is_written_when_it_changes() {
        let home = scratch("status");
        let mut agent = paired(&home, Settings::default());
        agent.state.cursor = 3;
        agent.state.threads.insert("t".to_string(), ThreadState::default());
        let report = Report { errors: vec!["the hub is away".to_string()], ..Report::default() };

        agent.write_status("http://node:3100", None, &report, 2);
        let path = status_path(&home);
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["hub"], "http://node:3100");
        assert_eq!(written["device"], "device-a");
        assert_eq!(written["cursor"], 3);
        assert_eq!(written["published"], 1);
        assert_eq!(written["pending"], 2);
        assert_eq!(written["errors"], json!(["the hub is away"]));
        assert!(written["at"].is_u64());

        std::fs::remove_file(&path).unwrap();
        agent.write_status("http://node:3100", None, &report, 2);
        assert!(!path.exists(), "the same status within 30 seconds is not written again");

        agent.write_status("http://node:3100", None, &report, 1);
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(&home);
    }
}
