//! One run of a standalone (`cron`) or same-machine chat (`heartbeat`) automation (§4.4).
//!
//! The order: admission has already happened (§4.5, the scheduler's), so this starts at the run
//! record. Checks that need no app-server (project, prompt) come first, then the app-server is
//! started; requirements and the resolved default are read before a working copy is made, so a
//! run skipped for its permissions leaves nothing behind.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use chrono::{DateTime, SecondsFormat, Utc};
use ragon_automations::{
    AutomationError,
    ADDITIONAL_CONTEXT_KEY, AutomationFile, AutomationInfo, AutomationKind, AutomationPatch,
    AutomationStatus, AutomationStore, DEFAULT_KEEP_WORKTREES, EarlierAttempt, LoadedAutomation, MAX_ID_LEN,
    MAX_STANDALONE_PROMPT_CHARS, RunMode, RunRecord, RunState, THREAD_SOURCE_AUTOMATION,
    HEARTBEAT_CLIENT_ID_PREFIX, TURN_TRIGGER_CRON, TURN_TRIGGER_HEARTBEAT, format_automation_info, format_heartbeat_envelope,
    has_findings, parse_rrule, validate_automation_id, validate_heartbeat_prompt,
};
use serde_json::{Value, json};

use crate::appserver::{Client, Incoming, RpcError, Transport};
use crate::browser_report::BrowserReport;
use crate::env::{BACKGROUND, CLASS_KEY};
use crate::limits::{Limits, SEAT_WAIT};
use crate::permissions::{
    Requirements, SKIP_FEATURE_OFF, SKIP_FULL_ACCESS_AIRGAPPED, SKIP_NO_LIVE_APP_SERVER, SKIP_WINDOWS_SANDBOX,
    approval_policy_param, describe_approval, describe_sandbox, mode_is_full_access, policy_is_contained,
    windows_sandbox_holds,
};
use crate::turn_clock::TurnClock;
use crate::worktree;

/// How long a setup request (initialize, config, thread start) may take.
pub const SETUP_WAIT: Duration = Duration::from_secs(60);

/// Namespace and name of the tool a run may use on its own automation (row 31 of §1).
pub const TOOL_NAMESPACE: &str = "codex_app";
/// The tool's name.
pub const TOOL_NAME: &str = "automation_update";

/// The machine facts a run asks about; the tests replace them.
pub trait Host {
    /// Whether `/airgapped` is `on` for a run in `cwd`. Unknown counts as on (fail closed).
    fn airgapped_on(&self, cwd: &Path) -> bool;
    /// Whether `/airgapped` is `on` for a turn in the chat `thread`, whose own level comes first.
    fn airgapped_in_thread(&self, thread: &str, cwd: &Path) -> bool;
    /// Whether scheduled desk work is enabled for `codex_home`.
    fn desk_work_enabled(&self, _codex_home: &Path) -> bool { false }
    /// Whether `ragon browser serve` can drive a browser here (`ragon_browser::can_drive_browser`).
    fn can_drive_browser(&self) -> bool { cfg!(any(target_os = "linux", target_os = "macos")) }
    /// The clock, in epoch milliseconds.
    fn now_ms(&self) -> i64;
}

/// The real machine: the air-gap reader, and the system clock.
pub struct SystemHost;

/// Whether a resolved level means no network for the run: `on`, or anything the reader had to
/// pass over (an unreadable or invalid tier counts as `on`, AU-6 fails closed).
pub fn level_counts_as_on(resolved: &ragon_airgapped::Resolved) -> bool {
    resolved.level != ragon_airgapped::Level::Off || !resolved.invalid.is_empty()
}

/// The `ragon` to run: `RAGON_BIN`, the running executable when it is `ragon` (or `ragon` beside
/// `ragon-automation-run-one`), the installed link, then the name (a timer's PATH usually lacks
/// `~/.local/bin`).
pub fn ragon_program() -> PathBuf {
    ragon_program_with(
        std::env::var_os("RAGON_BIN"),
        std::env::current_exe().ok(),
        ragon_airgapped::home_dir(),
    )
}

/// Resolves the `ragon` binary from explicit inputs (for unit tests and [`ragon_program`]).
pub fn ragon_program_with(
    ragon_bin: Option<std::ffi::OsString>,
    current_exe: Option<PathBuf>,
    home: Option<PathBuf>,
) -> PathBuf {
    let ragon_name = if cfg!(windows) { "ragon.exe" } else { "ragon" };
    if let Some(p) = ragon_bin.filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(exe) = current_exe {
        if exe.file_name().is_some_and(|n| n == ragon_name) {
            return exe;
        }
        let sibling = exe.with_file_name(ragon_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    if let Some(home) = home {
        let link = home.join(".local/bin").join(ragon_name);
        if link.exists() {
            return link;
        }
    }
    PathBuf::from(ragon_name)
}

impl Host for SystemHost {
    fn airgapped_on(&self, cwd: &Path) -> bool {
        // The one reader (`ragon-airgapped`), asked in process, for the folder the run works in.
        let resolved = ragon_airgapped::resolve_automation_in(cwd);
        level_counts_as_on(&resolved)
    }

    fn airgapped_in_thread(&self, thread: &str, cwd: &Path) -> bool {
        level_counts_as_on(&ragon_airgapped::resolve_automation_thread_in(thread, cwd))
    }

    fn desk_work_enabled(&self, codex_home: &Path) -> bool {
        ragon_desk::desk_work_enabled(codex_home)
    }

    fn now_ms(&self) -> i64 {
        Utc::now().timestamp_millis()
    }
}

/// What one run needs.
pub struct RunInput<'a> {
    /// The store the record and `memory.md` live in.
    pub store: &'a AutomationStore,
    /// The automation.
    pub automation: &'a LoadedAutomation,
    /// This run's id.
    pub run_id: String,
    /// The scheduled time.
    pub scheduled_at_ms: i64,
    /// The project directory of this run (one of the automation's `cwds`).
    pub project: PathBuf,
    /// This machine's node id, for the record.
    pub machine: Option<String>,
    /// Process and time limits.
    pub limits: Limits,
    /// Replaces the limit's deadline (tests).
    pub deadline_override: Option<Duration>,
}

/// Notifications the runner never reads and whose size Codex does not bound (the turn's whole
/// diff, a patch) or repeats piece by piece: left out, so none can reach the line limit.
const UNREAD_NOTIFICATIONS: [&str; 3] =
    ["turn/diff/updated", "item/fileChange/patchUpdated", "item/commandExecution/outputDelta"];

/// The `automation_update` dynamic tool, as upstream injects it: lazily loaded in `codex_app`.
pub fn dynamic_tools() -> Value {
    json!([{
        "type": "namespace",
        "name": TOOL_NAMESPACE,
        "description": "Tools of the desktop app.",
        "tools": [{
            "type": "function",
            "name": TOOL_NAME,
            "description": "Create, update, view, or delete recurring automations.",
            "deferLoading": true,
            "inputSchema": {
                "type": "object",
                "properties": {"mode": {"type": "string", "enum": ["view", "create", "update", "delete"]}},
                "required": ["mode"],
                "additionalProperties": true
            }
        }]
    }])
}

fn iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// How the error of a run starts when its result could not be written.
const UNSAVED: &str = "cannot save the run result";

struct Ctx<'a> {
    input: &'a RunInput<'a>,
    host: &'a dyn Host,
    rec: RunRecord,
    browser_report: Option<BrowserReport>,
    /// The run was at `/airgapped on` at some point: its result goes to no messenger, whatever the level is later.
    local_only: bool,
    finish_scope: &'a mut dyn FnMut(),
}

impl Ctx<'_> {
    fn save(&self) {
        let _ = self.input.store.save_run(&self.rec);
    }

    /// Whether `/airgapped` is `on` now for the folder of the run or the chat it writes in.
    fn airgapped(&self) -> bool {
        let file = self.input.automation.file.as_ref();
        let folder = file.and_then(|file| file.cwds.first()).map_or(self.input.project.as_path(), Path::new);
        let thread = file.and_then(|file| file.target_thread_id.as_deref());
        [folder, self.input.project.as_path()].iter().any(|cwd| self.host.airgapped_on(cwd))
            || thread.is_some_and(|thread| self.host.airgapped_in_thread(thread, folder))
    }

    /// Saves a result with the level it was written at.
    fn save_result(&mut self) -> ragon_automations::Result<()> {
        self.local_only |= self.airgapped();
        self.rec.report_eligible = !self.local_only;
        self.input.store.save_run(&self.rec)
    }

    fn end(self, state: RunState, error: Option<String>) -> RunRecord {
        self.end_with_cleanup(state, error, None::<fn(&mut RunRecord)>)
    }

    fn end_with_cleanup(
        mut self,
        state: RunState,
        error: Option<String>,
        cleanup: Option<impl FnOnce(&mut RunRecord)>,
    ) -> RunRecord {
        self.rec.state = state;
        self.rec.error = error;
        self.rec.ended_at_ms = Some(self.host.now_ms());
        self.local_only |= self.airgapped();
        self.rec.report_eligible = !self.local_only;
        if let Some(cleanup) = cleanup {
            (self.finish_scope)();
            let saved = self.input.store.finish_quiet_run(&mut self.rec, cleanup);
            match saved {
                Ok(()) => {
                    let left = self.rec.worktree.is_some() || self.rec.earlier_attempts.iter().any(|a| a.worktree.is_some());
                    if left {
                        worktree::enforce_cap(self.input.store, DEFAULT_KEEP_WORKTREES);
                    }
                }
                // The automation was deleted meanwhile: a skipped run has nothing to tell.
                Err(AutomationError::NotFound(_)) if state == RunState::Skipped => {}
                Err(error) => {
                    self.rec.report_eligible = false;
                    self.rec.state = RunState::Failed;
                    self.rec.findings = true;
                    self.rec.error = Some(format!("{UNSAVED}: {error}"));
                }
            }
        }
        self.rec
    }

    fn skip(mut self, reason: &str) -> RunRecord {
        self.rec.skip_reason = Some(reason.to_owned());
        self.rec.archived = true;
        self.end(RunState::Skipped, None)
    }

    fn fail(self, error: impl Into<String>) -> RunRecord {
        let mut ctx = self;
        ctx.rec.findings = true;
        let error = error.into();
        ctx.end(RunState::Failed, Some(error))
    }
}

/// Publish after all resources owned by the attempt have been released.
fn publish(store: &AutomationStore, mut record: RunRecord) -> RunRecord {
    match store.save_run(&record) {
        Ok(()) => {
            if record.worktree.is_some() || record.earlier_attempts.iter().any(|attempt| attempt.worktree.is_some()) {
                worktree::enforce_cap(store, DEFAULT_KEEP_WORKTREES);
            }
        }
        Err(AutomationError::NotFound(_)) if record.state == RunState::Skipped => {}
        Err(error) => {
            record.report_eligible = false;
            record.state = RunState::Failed;
            record.findings = true;
            record.error = Some(format!("{UNSAVED}: {error}"));
        }
    }
    record
}

/// Runs one standalone automation and returns its final record (also saved in the store).
///
/// Args:
///     input: The run's inputs.
///     host: The machine facts (airgapped level, clock).
///     connect: Starts the app-server for a folder, told whether `/airgapped` is `on` (it fixes
///         the level in the child's environment) and whether to declare the unattended browser;
///         not called when the run is skipped first.
pub fn run<T, F>(input: &RunInput<'_>, host: &dyn Host, connect: F) -> RunRecord
where
    T: Transport,
    F: FnOnce(&Path, bool, bool) -> Result<Client<T>, String>,
{
    match run_attempt(input, Vec::new(), host, connect, &mut || {}) {
        Ok((record, false)) => publish(input.store, record),
        Ok((record, true)) => record,
        Err(record) => *record,
    }
}

/// One attempt of a run, carrying the evidence of previous failed attempts into its record.
fn run_attempt<T, F>(
    input: &RunInput<'_>,
    earlier: Vec<EarlierAttempt>,
    host: &dyn Host,
    connect: F,
    cleanup_attempt: &mut dyn FnMut(),
) -> Result<(RunRecord, bool), Box<RunRecord>>
where
    T: Transport,
    F: FnOnce(&Path, bool, bool) -> Result<Client<T>, String>,
{
    let now = host.now_ms();
    let mut rec = RunRecord::starting(
        input.run_id.clone(),
        input.automation.id.clone(),
        input.scheduled_at_ms,
        now,
        input.machine.clone(),
    );
    rec.earlier_attempts = earlier;
    let mut finalized = false;
    let mut finish_scope = || {
        cleanup_attempt();
        finalized = true;
    };
    let mut ctx = Ctx {
        input,
        host,
        rec,
        browser_report: None,
        local_only: false,
        finish_scope: &mut finish_scope,
    };
    ctx.local_only = ctx.airgapped();
    // The id names a file and a folder: nothing runs under one the store would refuse, and
    // nothing runs that cannot leave a record.
    if let Err(e) = validate_automation_id(&input.run_id) {
        ctx.rec.state = RunState::Failed;
        ctx.rec.error = Some(format!("invalid run id: {e}"));
        ctx.rec.ended_at_ms = Some(now);
        return Err(Box::new(ctx.rec));
    }
    if let Err(e) = input.store.save_run(&ctx.rec) {
        ctx.rec.state = RunState::Failed;
        ctx.rec.error = Some(format!("cannot write the run record: {e}"));
        ctx.rec.ended_at_ms = Some(now);
        return Err(Box::new(ctx.rec));
    }
    let record = execute(ctx, connect);
    if !finalized {
        cleanup_attempt();
    }
    Ok((record, finalized))
}

/// AU-4: runs an automation up to `sidecar.effective_attempts()` times, one after the other, and
/// returns the last record. A further attempt starts only after a failed one and only while the
/// run's time limit has not passed; its deadline is what is left of it. A skipped or finished
/// run is never repeated. The record says how many attempts were made.
pub fn run_attempts<T, F>(input: &RunInput<'_>, host: &dyn Host, connect: F) -> RunRecord
where
    T: Transport,
    F: FnMut(&Path, bool, bool) -> Result<Client<T>, String>,
{
    run_attempts_with_cleanup(input, host, connect, || {})
}

/// The CLI also owns the Linux scope of an attempt. Stop it after the client has dropped
/// and before trying again or making the final record visible to deletion.
pub(crate) fn run_attempts_with_cleanup<T, F>(
    input: &RunInput<'_>, host: &dyn Host, mut connect: F, mut cleanup_attempt: impl FnMut(),
) -> RunRecord
where
    T: Transport,
    F: FnMut(&Path, bool, bool) -> Result<Client<T>, String>,
{
    let attempts = input.automation.sidecar.effective_attempts();
    let started = Instant::now();
    let limit = input.deadline_override.unwrap_or_else(|| input.limits.deadline());
    let mut made = 0;
    let mut earlier: Vec<EarlierAttempt> = Vec::new();
    loop {
        made += 1;
        let left = limit.saturating_sub(started.elapsed());
        let attempt = RunInput {
            store: input.store,
            automation: input.automation,
            run_id: input.run_id.clone(),
            scheduled_at_ms: input.scheduled_at_ms,
            project: input.project.clone(),
            machine: input.machine.clone(),
            limits: input.limits.clone(),
            deadline_override: Some(left),
        };
        let (mut rec, finalized) = match run_attempt(&attempt, earlier.clone(), host, &mut connect, &mut cleanup_attempt) {
            Ok(result) => result,
            Err(record) => return *record,
        };
        // A turn whose record alone was lost did its work: another attempt would do it twice.
        let unsaved = rec.error.as_deref().is_some_and(|e| e.starts_with(UNSAVED));
        let again = rec.state == RunState::Failed
            && !unsaved
            && made < attempts
            && !limit.saturating_sub(started.elapsed()).is_zero();
        if !again {
            if attempts > 1 || made > 1 {
                rec.attempts = made;
            }
            return if finalized && (attempts == 1 || unsaved) { rec } else { publish(input.store, rec) };
        }
        earlier.push(EarlierAttempt {
            attempt: made,
            worktree: rec.worktree,
            branch: rec.branch,
            error: rec.error,
        });
    }
}

fn execute<T, F>(mut ctx: Ctx<'_>, connect: F) -> RunRecord
where
    T: Transport,
    F: FnOnce(&Path, bool, bool) -> Result<Client<T>, String>,
{
    // The time limit counts from here, the same moment the scope's `RuntimeMaxSec` does; what the
    // turn waits for the model is not part of it (`TurnClock`).
    let started_at = Instant::now();
    let input = ctx.input;
    let Some(file) = input.automation.file.as_ref().filter(|_| input.automation.is_valid()) else {
        return ctx.skip("invalid automation file");
    };
    // The `night` kind is an ordinary cron file whose sidecar says otherwise; its tasks run through
    // `ragon exec -s workspace-write` (Q11), never through a thread with the user's default.
    if input.automation.sidecar.is_night() {
        return ctx.fail("a night-kind automation runs through Night Shift, not this runner");
    }
    if file.kind == AutomationKind::Heartbeat {
        if !ragon_automations::chat_heartbeats_enabled(input.store.codex_home()) {
            return ctx.skip("chat heartbeats are disabled");
        }
        return execute_heartbeat(ctx, started_at, |cwd, airgapped| {
            connect(cwd, airgapped, false)
        });
    }
    if file.prompt.chars().count() > MAX_STANDALONE_PROMPT_CHARS {
        return ctx.fail(format!(
            "prompt is longer than {MAX_STANDALONE_PROMPT_CHARS} characters"
        ));
    }
    let project = input.project.as_path();
    if !project.is_dir() {
        return ctx.skip("project not found");
    }

    let airgapped = ctx.host.airgapped_on(project);
    let unattended_browser = !airgapped
        && ctx.host.can_drive_browser()
        && crate::env::bridge_browser_enabled(input.store.codex_home());
    if unattended_browser {
        ctx.browser_report = Some(BrowserReport::for_own_server());
    }
    let mut client = match connect(project, airgapped, unattended_browser) {
        Ok(c) => c,
        Err(e) => return ctx.fail(format!("could not start the app-server: {e}")),
    };
    let init = json!({
        "clientInfo": {"name": "ragon-automations", "title": null, "version": env!("CARGO_PKG_VERSION")},
        "capabilities": {"experimentalApi": true, "optOutNotificationMethods": UNREAD_NOTIFICATIONS}
    });
    if let Err(e) = client
        .request("initialize", init, SETUP_WAIT)
        .and_then(|_| client.notify("initialized", None))
    {
        return ctx.fail(e.to_string());
    }

    // Step 5: requirements and the resolved default are read, never decided.
    let requirements = match client.request("configRequirements/read", Value::Null, SETUP_WAIT) {
        Ok(v) => Requirements::from_response(&v),
        Err(e) => return ctx.fail(format!("could not read requirements: {e}")),
    };
    if requirements.automations_disabled() {
        return ctx.skip(SKIP_FEATURE_OFF);
    }
    let config = match client.request(
        "config/read",
        json!({"cwd": project.to_string_lossy()}),
        SETUP_WAIT,
    ) {
        Ok(v) => v,
        Err(e) => return ctx.fail(format!("could not read the configuration: {e}")),
    };
    if cfg!(windows) {
        match client.request("windowsSandbox/readiness", Value::Null, SETUP_WAIT) {
            Ok(readiness) if windows_sandbox_holds(&config, &readiness) => {}
            Ok(_) => return ctx.skip(SKIP_WINDOWS_SANDBOX),
            Err(e) => return ctx.fail(format!("could not read the state of the Windows sandbox: {e}")),
        }
    }
    let default_mode = config
        .pointer("/config/sandbox_mode")
        .and_then(Value::as_str)
        .unwrap_or("");
    if airgapped && mode_is_full_access(default_mode) {
        return ctx.skip(SKIP_FULL_ACCESS_AIRGAPPED);
    }

    // Step 2: the working copy. If the automation was removed while the app-server started, stop
    // before making a worktree or `memory.md` (which would recreate folders outside the trash).
    if !input.store.automation_toml_path(&input.automation.id).is_file() {
        return ctx.skip("automation was removed");
    }
    let git = worktree::is_git_repo(project);
    let mut managed: Option<(PathBuf, String)> = None;
    let thread_cwd: PathBuf = if git && input.automation.sidecar.effective_run_in() == RunMode::Worktree {
        let checkout_id = ctx.rec.checkout_id();
        let dest = worktree::worktree_path(input.store.codex_home(), &checkout_id);
        let branch = worktree::branch_name(&input.automation.id, &checkout_id);
        if worktree::exists(project, &dest, &branch) {
            // Another run's worktree or branch: it is neither used nor removed here.
            return ctx.fail("this run's worktree or branch already exists");
        }
        // Restart marks this record interrupted without rerunning it. Save the checkout
        // before asking Git to create it so even a partial setup remains accounted for.
        ctx.rec.worktree = Some(dest.to_string_lossy().into_owned());
        ctx.rec.branch = Some(branch.clone());
        if let Err(e) = input.store.save_run(&ctx.rec) {
            ctx.rec.worktree = None;
            ctx.rec.branch = None;
            return ctx.fail(format!("cannot record the run's worktree: {e}"));
        }
        managed = Some((dest.clone(), branch.clone()));
        if let Err(e) = worktree::add(project, &dest, &branch) {
            cleanup(&mut ctx, project, managed.as_ref());
            return ctx.fail(e);
        }
        // A project that is a folder of its repository runs in the same folder of the worktree.
        let prefix = worktree::prefix(project);
        if prefix.as_os_str().is_empty() { dest } else { dest.join(prefix) }
    } else {
        project.to_path_buf()
    };
    if !input.store.automation_toml_path(&input.automation.id).is_file() {
        cleanup(&mut ctx, project, managed.as_ref());
        return ctx.skip("automation was removed");
    }
    let original_head = managed.as_ref().and_then(|(dest, _)| worktree::head(dest).ok().flatten());
    let before = git.then(|| worktree::snapshot(&thread_cwd));

    // DK-6: a scheduled desk task has the undo snapshot a live one has. A run that cannot be
    // undone does not start.
    if ctx.host.desk_work_enabled(input.store.codex_home()) && !git && crate::desk::is_desk_folder(project, ragon_airgapped::home_dir().as_deref()) {
        let notices = match crate::desk::snapshot_before_run(input.store.codex_home(), project, &input.run_id) {
            Ok(notices) => notices,
            Err(error) => return ctx.fail(format!("could not take the undo snapshot of the desk folder: {error}")),
        };
        if !notices.is_empty() {
            ctx.rec.final_message = Some(notices.join("\n"));
            ctx.rec.findings = true;
            if let Err(error) = input.store.save_run(&ctx.rec) {
                return ctx.fail(format!("could not publish undo warnings before the run: {error}"));
            }
        }
    }

    let memory_path = match input.store.ensure_memory_file(&input.automation.id) {
        Ok(p) => p,
        Err(e) => {
            cleanup(&mut ctx, project, managed.as_ref());
            return ctx.fail(format!("memory.md: {e}"));
        }
    };
    let memory_bytes = std::fs::metadata(&memory_path).map(|m| m.len()).unwrap_or(0);
    let scheduled_iso = iso(input.scheduled_at_ms);
    let info = format_automation_info(&AutomationInfo {
        automation_id: &input.automation.id,
        name: &file.name,
        run_id: &input.run_id,
        scheduled_time_iso: &scheduled_iso,
        memory_path: &memory_path,
        memory_bytes,
    });

    // thread/start: no `sandbox`; `approvalPolicy` only when requirements allow `never`.
    let mut params = json!({
        "cwd": thread_cwd.to_string_lossy(),
        "threadSource": THREAD_SOURCE_AUTOMATION,
        "dynamicTools": dynamic_tools(),
    });
    if let Some(model) = &file.model {
        params["model"] = json!(model);
    }
    if airgapped {
        // As `ragon web` does for a thread at `on`: no plugin is loaded and the sandbox's network
        // is off (the launcher's configuration turns it on by default).
        params["config"] = json!({
            "features.plugins": false,
            "sandbox_workspace_write.network_access": false,
        });
    }
    let sent_never = approval_policy_param(&requirements);
    if let Some(policy) = sent_never {
        params["approvalPolicy"] = json!(policy);
    }
    let started = match client.request("thread/start", params, SETUP_WAIT) {
        Ok(v) => v,
        Err(e) => {
            cleanup(&mut ctx, project, managed.as_ref());
            return ctx.fail(format!("thread/start: {e}"));
        }
    };
    let sandbox = started.get("sandbox").cloned().unwrap_or(Value::Null);
    ctx.rec.sandbox = Some(describe_sandbox(&sandbox));
    ctx.rec.approval_policy = Some(
        started
            .get("approvalPolicy")
            .map_or_else(|| "unknown".to_owned(), describe_approval),
    );
    ctx.rec.thread_id = started.pointer("/thread/id").and_then(Value::as_str).map(str::to_owned);
    // The default may only be known now (a profile, project trust). At `on` only a sandbox that
    // keeps the network away is accepted; an unknown one is refused, as full access is.
    if airgapped && !policy_is_contained(&sandbox) {
        cleanup(&mut ctx, project, managed.as_ref());
        return ctx.skip(SKIP_FULL_ACCESS_AIRGAPPED);
    }
    let Some(thread_id) = ctx.rec.thread_id.clone() else {
        cleanup(&mut ctx, project, managed.as_ref());
        return ctx.fail("thread/start returned no thread id");
    };

    // turn/start: the prompt, the trigger and `automation_info`; never a sandbox or a policy.
    let mut turn = json!({
        "threadId": thread_id,
        "input": [{"type": "text", "text": file.prompt, "text_elements": []}],
        "turnTrigger": TURN_TRIGGER_CRON,
        "additionalContext": {ADDITIONAL_CONTEXT_KEY: {"value": info, "kind": "application"}},
    });
    if let Some(effort) = &file.reasoning_effort {
        turn["effort"] = json!(effort);
    }
    let turn_id = match client.request("turn/start", turn, SETUP_WAIT) {
        Ok(v) => v.pointer("/turn/id").and_then(Value::as_str).map(str::to_owned),
        Err(e) => {
            cleanup(&mut ctx, project, managed.as_ref());
            drop(client);
            return ctx.fail(format!("turn/start: {e}"));
        }
    };
    ctx.rec.state = RunState::Running;
    ctx.save();

    let limit = input.deadline_override.unwrap_or_else(|| input.limits.deadline());
    let clock = TurnClock::new(limit, SEAT_WAIT, started_at.elapsed(), Instant::now());
    let mut end = wait_for_turn(&mut ctx, &mut client, &thread_id, turn_id.as_deref(), clock, sent_never.is_some(), None);
    let skipped_frame = client.skipped_frame();
    // A terminal record permits deletion. End the owned app-server before publishing it.
    drop(client);

    // Steps 7 and 8: the record, the diff stat, the findings.
    // A run changed something when the working copy or `HEAD` differs from the start.
    // A snapshot git could not take counts as a change: unknown is worth a look.
    let changed = end.file_changed
        || before.as_ref().is_some_and(|b| match (b, worktree::snapshot(&thread_cwd)) {
            (Some(b), Some(a)) => *b != a,
            _ => true,
        });
    if changed {
        ctx.rec.diff_stat = Some(worktree::diff_stat(&thread_cwd));
    }
    let final_text = end.final_message.trim().to_owned();
    // BR-2: what the read-only browser refused is part of the report, and worth a look.
    let mut report = ctx.browser_report.take();
    if let Some(report) = &mut report {
        if skipped_frame {
            report.mark_incomplete();
        }
    }
    let report = report.unwrap_or_default();
    if !report.is_complete() && end.state == RunState::Done {
        end.state = RunState::Failed;
        end.error = Some(crate::browser_report::INCOMPLETE.into());
    }
    let denials = report.finish();
    let mut shown = final_text.clone();
    if !denials.is_empty() {
        shown.push_str("\n\nBrowser actions denied (unattended, read-only):\n");
        for line in &denials {
            shown.push_str("- ");
            shown.push_str(line);
            shown.push('\n');
        }
    }
    // What the undo snapshot leaves out was published before the run; it stays at the top of the report.
    let notices = ctx.rec.final_message.take();
    ctx.rec.findings = notices.is_some()
        || !denials.is_empty()
        || match end.state {
            RunState::Done => has_findings(changed, &final_text),
            _ => true,
        };
    let parts: Vec<String> = notices.into_iter().chain([shown.trim_end().to_owned()]).filter(|part| !part.trim().is_empty()).collect();
    ctx.rec.final_message = (!parts.is_empty()).then(|| parts.join("\n\n"));
    ctx.rec.archived = !ctx.rec.findings;
    if end.state == RunState::Done && !ctx.rec.findings
        && let (Some((dest, branch)), Some(head)) = (managed.as_ref(), original_head.as_ref())
    {
        drop(client);
        return ctx.end_with_cleanup(end.state, end.error, Some(|record: &mut RunRecord| {
            if worktree::remove_quiet(project, dest, branch, head, &record.checkout_id()) {
                record.worktree = None;
                if worktree::delete_merged_branch(project, branch) {
                    record.branch = None;
                }
            }
        }));
    }
    ctx.end(end.state, end.error)
}

#[derive(PartialEq, Eq)]
enum NonGitSnapshot {
    Complete(BTreeMap<PathBuf, (u64, u128)>),
    Overflow,
}

enum BeforeSnapshot {
    Git(Option<String>),
    NonGit(NonGitSnapshot),
    None,
}

fn non_git_snapshot(root: &Path) -> NonGitSnapshot {
    const MAX_ENTRIES: usize = 2_000;
    const MAX_DEPTH: usize = 4;

    fn walk(
        base: &Path,
        dir: &Path,
        depth: usize,
        out: &mut BTreeMap<PathBuf, (u64, u128)>,
    ) -> bool {
        if depth > MAX_DEPTH {
            return true;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            if out.len() >= MAX_ENTRIES {
                return false;
            }
            let path = entry.path();
            if path.file_name().and_then(|n| n.to_str()) == Some(".git") {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                return false;
            };
            let rel = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
            if meta.is_dir() {
                if !walk(base, &path, depth + 1, out) {
                    return false;
                }
            } else {
                let mtime_ns = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                out.insert(rel, (meta.len(), mtime_ns));
            }
        }
        true
    }

    let mut map = BTreeMap::new();
    if walk(root, root, 0, &mut map) {
        NonGitSnapshot::Complete(map)
    } else {
        NonGitSnapshot::Overflow
    }
}

fn execute_heartbeat<T, F>(mut ctx: Ctx<'_>, started_at: Instant, connect: F) -> RunRecord
where
    T: Transport,
    F: FnOnce(&Path, bool) -> Result<Client<T>, String>,
{
    let input = ctx.input;
    let Some(file) = input.automation.file.as_ref().filter(|_| input.automation.is_valid()) else {
        return ctx.skip("invalid automation file");
    };
    if let (Some(owner_node), Some(local_machine)) = (
        input.automation.sidecar.node.as_deref().filter(|s| !s.is_empty()),
        input.machine.as_deref().filter(|s| !s.is_empty()),
    ) && owner_node != local_machine
    {
        return ctx.skip(&format!("automation owner mismatch: owned by {owner_node}"));
    }
    let Some(tid) = file.target_thread_id.as_deref() else {
        return ctx.skip("invalid automation file");
    };
    if tid.is_empty()
        || tid != tid.trim()
        || tid.len() > MAX_ID_LEN
        || tid.contains(['/', '\\'])
        || matches!(tid, "." | "..")
        || tid.contains("://")
        || tid.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return ctx.skip("invalid automation file");
    }
    if file.destination.as_deref().is_some_and(|d| d != "thread") {
        return ctx.skip("invalid automation file");
    }
    let now_iso = iso(ctx.host.now_ms());
    let envelope = match format_heartbeat_envelope(&input.automation.id, &now_iso, &file.prompt) {
        Ok(env) => env,
        Err(e) => return ctx.fail(e.to_string()),
    };

    if file.cwds.iter().any(|cwd| !Path::new(cwd).is_dir()) {
        return ctx.skip("project not found");
    }

    let codex_home = input.store.codex_home();
    if has_rollout_for_thread(&codex_home.join("archived_sessions"), tid, 0)
        && !has_rollout_for_thread(&codex_home.join("sessions"), tid, 0)
    {
        // Q9: archiving the chat pauses the heartbeat and keeps it.
        let pause = AutomationPatch {
            status: Some(AutomationStatus::Paused),
            ..AutomationPatch::default()
        };
        let _ = input.store.update(&input.automation.id, &pause, None, ctx.host.now_ms());
        return ctx.skip("target thread is archived");
    }
    if let Some(foreign_dev) =
        foreign_sync_thread_owner(codex_home, tid, input.machine.as_deref())
        && !has_rollout_for_thread(&codex_home.join("sessions"), tid, 0)
    {
        return ctx.skip(&format!(
            "thread owner mismatch: target thread is owned by another device ({foreign_dev})"
        ));
    }

    let initial_cwd = if let Some(first) = file.cwds.first() {
        PathBuf::from(first)
    } else if input.project.is_dir() {
        input.project.clone()
    } else {
        let _ = std::fs::create_dir_all(codex_home);
        codex_home.to_path_buf()
    };
    // The strictest of the folder's level and the chat's own: a chat at `off` lifts nothing here.
    let host = ctx.host;
    let airgapped_at = |cwd: &Path| host.airgapped_on(cwd) || host.airgapped_in_thread(tid, cwd);
    let initial_airgapped = airgapped_at(&initial_cwd);
    let mut client = match connect(&initial_cwd, initial_airgapped) {
        Ok(c) => c,
        Err(e) if e == SKIP_NO_LIVE_APP_SERVER => return ctx.skip(SKIP_NO_LIVE_APP_SERVER),
        Err(e) => return ctx.fail(format!("could not start the app-server: {e}")),
    };
    let init = json!({
        "clientInfo": {"name": "ragon-automations", "title": null, "version": env!("CARGO_PKG_VERSION")},
        "capabilities": {"experimentalApi": true}
    });
    if let Err(e) = client
        .request("initialize", init, SETUP_WAIT)
        .and_then(|_| client.notify("initialized", None))
    {
        return ctx.fail(e.to_string());
    }

    let requirements = match client.request("configRequirements/read", Value::Null, SETUP_WAIT) {
        Ok(v) => Requirements::from_response(&v),
        Err(e) => return ctx.fail(format!("could not read requirements: {e}")),
    };
    if requirements.automations_disabled() {
        return ctx.skip(SKIP_FEATURE_OFF);
    }

    let store_owner = store_owner_account(codex_home).or_else(|| {
        file.extra
            .get("owner")
            .or_else(|| file.extra.get("account_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    if let Some(ref expected_acct) = store_owner
        && let Ok(acct_resp) = client.request("account/read", json!({}), SETUP_WAIT)
        && let Some(active_acct) = acct_resp
            .pointer("/account/accountId")
            .or_else(|| acct_resp.pointer("/account/id"))
            .or_else(|| acct_resp.get("accountId"))
            .or_else(|| acct_resp.get("userId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        && active_acct != expected_acct
    {
        return ctx.skip("thread owner mismatch: app-server account does not match automation owner");
    }

    let described = match client.request("thread/read", json!({"threadId": tid}), SETUP_WAIT) {
        Ok(v) => v.get("thread").cloned().unwrap_or(Value::Null),
        Err(RpcError::Server(msg)) => {
            return ctx.skip(&format!("target thread not found: {msg}"));
        }
        Err(e) => return ctx.fail(format!("thread/read: {e}")),
    };
    if described.is_object() {
        if described
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|got| got != tid)
        {
            return ctx.skip("target thread mismatch");
        }
        if let Some(reason) = check_thread_owner_and_locality(
            &described,
            codex_home,
            input.machine.as_deref(),
            store_owner.as_deref(),
        ) {
            return ctx.skip(&reason);
        }
        if described.pointer("/status/type").and_then(Value::as_str) == Some("active") {
            return ctx.skip("the target thread is mid-turn");
        }
    }

    if !input.store.automation_toml_path(&input.automation.id).is_file() {
        return ctx.skip("automation was removed");
    }

    let mut resume_params = json!({
        "threadId": tid,
        "excludeTurns": true,
    });
    if initial_airgapped
        && described.pointer("/status/type").and_then(Value::as_str) == Some("notLoaded")
    {
        resume_params["config"] = json!({"features.plugins": false});
    }
    let resumed = match client.request("thread/resume", resume_params, SETUP_WAIT) {
        Ok(v) => v,
        Err(RpcError::Server(msg)) => {
            let lower = msg.to_ascii_lowercase();
            if lower.contains("not found")
                || lower.contains("no such thread")
                || lower.contains("unknown thread")
            {
                return ctx.skip(&format!("target thread not found: {msg}"));
            }
            return ctx.fail(format!("thread/resume: {msg}"));
        }
        Err(e) => return ctx.fail(format!("thread/resume: {e}")),
    };
    if let Some(resumed_thread) = resumed.get("thread")
        && resumed_thread.is_object()
    {
        if resumed_thread
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|got| got != tid)
        {
            return ctx.skip("target thread mismatch");
        }
        if let Some(reason) = check_thread_owner_and_locality(
            resumed_thread,
            codex_home,
            input.machine.as_deref(),
            store_owner.as_deref(),
        ) {
            return ctx.skip(&reason);
        }
        if resumed_thread.pointer("/status/type").and_then(Value::as_str) == Some("active") {
            return ctx.skip("the target thread is mid-turn");
        }
    }

    let named_cwd = resumed
        .get("cwd")
        .and_then(Value::as_str)
        .or_else(|| resumed.pointer("/thread/cwd").and_then(Value::as_str))
        .or_else(|| described.get("cwd").and_then(Value::as_str))
        .filter(|s| !s.is_empty());
    let thread_cwd = match named_cwd {
        Some(path) => {
            let p = PathBuf::from(path);
            if !p.is_dir() {
                return ctx.skip("project not found");
            }
            p
        }
        None => initial_cwd,
    };

    let airgapped = initial_airgapped || airgapped_at(&thread_cwd);
    ctx.local_only |= airgapped;
    let config = match client.request(
        "config/read",
        json!({"cwd": thread_cwd.to_string_lossy()}),
        SETUP_WAIT,
    ) {
        Ok(v) => v,
        Err(e) => return ctx.fail(format!("could not read the configuration: {e}")),
    };
    if cfg!(windows) {
        match client.request("windowsSandbox/readiness", Value::Null, SETUP_WAIT) {
            Ok(readiness) if windows_sandbox_holds(&config, &readiness) => {}
            Ok(_) => return ctx.skip(SKIP_WINDOWS_SANDBOX),
            Err(e) => return ctx.fail(format!("could not read the state of the Windows sandbox: {e}")),
        }
    }
    let default_mode = config
        .pointer("/config/sandbox_mode")
        .and_then(Value::as_str)
        .unwrap_or("");
    if airgapped && mode_is_full_access(default_mode) {
        return ctx.skip(SKIP_FULL_ACCESS_AIRGAPPED);
    }

    let sandbox = resumed.get("sandbox").cloned().unwrap_or(Value::Null);
    if !sandbox.is_null() {
        ctx.rec.sandbox = Some(describe_sandbox(&sandbox));
    } else if !default_mode.is_empty() {
        ctx.rec.sandbox = Some(default_mode.to_owned());
    }
    // The chat's own policy, never changed from here: a turn's override would stay with the chat, and
    // whoever has the chat open may choose another one meanwhile. What the turn asks is declined.
    ctx.rec.approval_policy = resumed.get("approvalPolicy").map(describe_approval);
    ctx.rec.thread_id = Some(tid.to_owned());

    if airgapped && !policy_is_contained(&sandbox) {
        return ctx.skip(SKIP_FULL_ACCESS_AIRGAPPED);
    }
    if !input.store.automation_toml_path(&input.automation.id).is_file() {
        return ctx.skip("automation was removed");
    }

    let git = worktree::is_git_repo(&thread_cwd);
    let before = if git {
        BeforeSnapshot::Git(worktree::snapshot(&thread_cwd))
    } else if thread_cwd != codex_home {
        BeforeSnapshot::NonGit(non_git_snapshot(&thread_cwd))
    } else {
        BeforeSnapshot::None
    };

    let memory_path = match input.store.ensure_memory_file(&input.automation.id) {
        Ok(p) => p,
        Err(e) => return ctx.fail(format!("memory.md: {e}")),
    };
    let memory_bytes = std::fs::metadata(&memory_path).map(|m| m.len()).unwrap_or(0);
    let scheduled_iso = iso(input.scheduled_at_ms);
    let info = format_automation_info(&AutomationInfo {
        automation_id: &input.automation.id,
        name: &file.name,
        run_id: &input.run_id,
        scheduled_time_iso: &scheduled_iso,
        memory_path: &memory_path,
        memory_bytes,
    });

    let message_id = format!("{HEARTBEAT_CLIENT_ID_PREFIX}{}", input.run_id);
    let mut turn = json!({
        "threadId": tid,
        "input": [{"type": "text", "text": envelope, "text_elements": []}],
        "turnTrigger": TURN_TRIGGER_HEARTBEAT,
        "clientUserMessageId": message_id,
        // For this turn only: the user's own turns in the thread stay interactive.
        "responsesapiClientMetadata": {CLASS_KEY: BACKGROUND},
        "additionalContext": {ADDITIONAL_CONTEXT_KEY: {"value": info, "kind": "application"}},
    });
    if let Some(model) = &file.model {
        turn["model"] = json!(model);
    }
    if let Some(effort) = &file.reasoning_effort {
        turn["effort"] = json!(effort);
    }
    // Somebody may have written in the chat since it was resumed.
    match client.request("thread/read", json!({"threadId": tid}), SETUP_WAIT) {
        Ok(v) if v.pointer("/thread/status/type").and_then(Value::as_str) == Some("active") => {
            return ctx.skip("the target thread is mid-turn");
        }
        Ok(_) => {}
        Err(e) => return ctx.fail(format!("thread/read: {e}")),
    }
    let turn_id = match client.request("turn/start", turn, SETUP_WAIT) {
        Ok(v) => match v.pointer("/turn/id").and_then(Value::as_str) {
            Some(id) => id.to_owned(),
            None => return ctx.fail("turn/start named no turn"),
        },
        Err(e) => return ctx.fail(format!("turn/start: {e}")),
    };
    // The record names the turn only once it is known to be the heartbeat's.
    ctx.rec.state = RunState::Running;
    ctx.save();

    let limit = input.deadline_override.unwrap_or_else(|| input.limits.deadline());
    let clock = TurnClock::new(limit, SEAT_WAIT, started_at.elapsed(), Instant::now());
    let end = wait_for_turn(&mut ctx, &mut client, tid, Some(&turn_id), clock, true, Some(&message_id));
    if end.state == RunState::Skipped {
        return ctx.skip(end.error.as_deref().unwrap_or_default());
    }

    let snapshot_changed = match &before {
        BeforeSnapshot::Git(b) => match (b, worktree::snapshot(&thread_cwd)) {
            (Some(b), Some(a)) => *b != a,
            _ => true,
        },
        BeforeSnapshot::NonGit(NonGitSnapshot::Complete(before_map)) => {
            match non_git_snapshot(&thread_cwd) {
                NonGitSnapshot::Complete(after_map) => *before_map != after_map,
                NonGitSnapshot::Overflow => true,
            }
        }
        BeforeSnapshot::NonGit(NonGitSnapshot::Overflow) => true,
        BeforeSnapshot::None => false,
    };
    let changed = end.file_changed || snapshot_changed;
    if changed && git {
        ctx.rec.diff_stat = Some(worktree::diff_stat(&thread_cwd));
    }
    let final_text = end.final_message.trim().to_owned();
    ctx.rec.final_message = (!final_text.is_empty()).then(|| final_text.clone());
    ctx.rec.findings = match end.state {
        RunState::Done => has_findings(changed, &final_text),
        _ => true,
    };
    ctx.rec.archived = !ctx.rec.findings;
    ctx.end(end.state, end.error)
}

fn has_rollout_for_thread(dir: &Path, thread_id: &str, depth: usize) -> bool {
    if depth > 4 || !dir.is_dir() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let suffix_jsonl = format!("-{thread_id}.jsonl");
    let suffix_zst = format!("-{thread_id}.jsonl.zst");
    let prefix_revert = format!("-{thread_id}_");
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_dir() {
            if has_rollout_for_thread(&path, thread_id, depth + 1) {
                return true;
            }
        } else if ft.is_file()
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with("rollout-")
            && (name.ends_with(&suffix_jsonl)
                || name.ends_with(&suffix_zst)
                || name.contains(&prefix_revert))
        {
            return true;
        }
    }
    false
}

fn local_sync_device_id(codex_home: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(codex_home.join("sync/device.toml")).ok()?;
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = trimmed.split_once('=') else { continue };
        if matches!(k.trim(), "device" | "id" | "device_id") {
            let unquoted = v.trim().trim_matches('"').trim_matches('\'').trim();
            if !unquoted.is_empty() {
                return Some(unquoted.to_owned());
            }
        }
    }
    None
}

fn foreign_sync_thread_owner(
    codex_home: &Path,
    thread_id: &str,
    local_machine: Option<&str>,
) -> Option<String> {
    let entries = std::fs::read_dir(codex_home.join("sync/hub/rollouts")).ok()?;
    let local_sync = local_sync_device_id(codex_home);
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else { continue };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else { continue };
        if val.get("thread").and_then(Value::as_str) != Some(thread_id) {
            continue;
        }
        let owner = val
            .get("device")
            .or_else(|| val.get("owner"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        if local_machine != Some(owner) && local_sync.as_deref() != Some(owner) {
            return Some(owner.to_owned());
        }
    }
    None
}

fn store_owner_account(codex_home: &Path) -> Option<String> {
    let read_json = |p: PathBuf| {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    };
    if let Some(v) = read_json(codex_home.join("web/served-account.json"))
        && let Some(uid) = v.get("user_id").and_then(Value::as_str).filter(|s| !s.is_empty())
    {
        return Some(uid.to_owned());
    }
    let primary = ragon_primary_store::primary(codex_home).ok()??;
    ragon_primary_store::read_bound(codex_home, &primary).ok()??
        .pointer("/tokens/account_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn check_thread_owner_and_locality(
    thread: &Value,
    codex_home: &Path,
    local_machine: Option<&str>,
    expected_owner: Option<&str>,
) -> Option<String> {
    if let Some(envs) = thread.get("environments").and_then(Value::as_array)
        && envs.iter().any(|env| {
            env.get("environmentId")
                .or_else(|| env.get("environment_id"))
                .and_then(Value::as_str)
                .is_some_and(|id| id != "local")
        })
    {
        return Some(
            "remote-session threads are not supported on same-machine heartbeats".to_owned(),
        );
    }
    if thread.get("remote") == Some(&Value::Bool(true))
        || thread.pointer("/extra/remoteSession") == Some(&Value::Bool(true))
        || thread.pointer("/extra/remote") == Some(&Value::Bool(true))
        || thread.get("source").and_then(Value::as_str) == Some("remote")
        || thread.pointer("/source/custom").and_then(Value::as_str) == Some("remote-session")
        || thread
            .get("cwd")
            .and_then(Value::as_str)
            .is_some_and(|cwd| cwd.contains("://"))
    {
        return Some(
            "remote-session threads are not supported on same-machine heartbeats".to_owned(),
        );
    }
    if thread.get("ephemeral") == Some(&Value::Bool(true))
        || thread
            .get("parentThreadId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    {
        return Some("target thread cannot be ephemeral or a subagent thread".to_owned());
    }
    if let Some(tm) = thread
        .get("ownerNode")
        .or_else(|| thread.get("node"))
        .or_else(|| thread.get("machine"))
        .or_else(|| thread.pointer("/extra/ownerNode"))
        .or_else(|| thread.pointer("/extra/node"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        && local_machine.is_some_and(|local| local != tm)
    {
        return Some(format!("thread owner mismatch: target thread is hosted on {tm}"));
    }
    if let Some(to) = thread
        .get("owner")
        .or_else(|| thread.get("accountId"))
        .or_else(|| thread.get("userId"))
        .or_else(|| thread.pointer("/extra/owner"))
        .or_else(|| thread.pointer("/extra/accountId"))
        .or_else(|| thread.pointer("/extra/userId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        match expected_owner {
            Some(exp) if exp != to => {
                return Some(format!(
                    "thread owner mismatch: thread belongs to {to}, expected {exp}"
                ));
            }
            None if local_machine != Some(to) => {
                return Some(format!("thread owner mismatch: thread belongs to {to}"));
            }
            _ => {}
        }
    }
    if let Some(rollout_str) = thread.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let rollout_path = Path::new(rollout_str);
        let canon_home = codex_home
            .canonicalize()
            .unwrap_or_else(|_| codex_home.to_path_buf());
        let resolved = rollout_path
            .canonicalize()
            .unwrap_or_else(|_| normalize_lexical(rollout_path));
        if resolved.starts_with(canon_home.join("archived_sessions")) {
            return Some("target thread is archived".to_owned());
        }
        if !resolved.starts_with(&canon_home) {
            return Some(
                "thread owner mismatch: target thread rollout is outside this user's home"
                    .to_owned(),
            );
        }
    }
    None
}

fn cleanup(ctx: &mut Ctx<'_>, project: &Path, managed: Option<&(PathBuf, String)>) {
    if let Some((dest, branch)) = managed {
        worktree::remove(project, dest, branch);
        ctx.rec.worktree = None;
        ctx.rec.branch = None;
    }
}

struct TurnEnd {
    state: RunState,
    error: Option<String>,
    final_message: String,
    file_changed: bool,
}

const FORBIDDEN_TOOL_PERMISSION_KEYS: &[&str] = &[
    "sandbox",
    "sandboxMode",
    "sandbox_mode",
    "sandboxPolicy",
    "sandbox_policy",
    "approvalPolicy",
    "approval_policy",
    "permissions",
    "approvalsReviewer",
    "approvals_reviewer",
];

fn has_forbidden_permission_key(val: &Value) -> Option<&str> {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                if FORBIDDEN_TOOL_PERMISSION_KEYS.contains(&k.as_str()) {
                    return Some(k.as_str());
                }
                if let Some(nested) = has_forbidden_permission_key(v) {
                    return Some(nested);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(has_forbidden_permission_key),
        _ => None,
    }
}

/// The `cwds` a run may set on its own automation: folders already in its list, at least one.
/// The list decides what later runs can write, their `/airgapped` level and which folders are
/// trusted, and nobody is there to approve a wider one (spec section 5). A path is compared as
/// written, so a folder below a listed one or a path with `..` counts as a new one.
fn narrowed_cwds(current: &[String], wanted: &Value) -> Result<Vec<String>, String> {
    let wanted = wanted.as_array().ok_or("cwds must be a list of folders")?;
    let mut kept: Vec<String> = Vec::new();
    for item in wanted {
        let cwd = item.as_str().map(str::trim).unwrap_or_default();
        if !current.iter().any(|known| known == cwd) {
            return Err(format!(
                "an automation run cannot add a folder to its cwds (`{cwd}`): only the user can, outside the run"
            ));
        }
        if !kept.iter().any(|known| known == cwd) {
            kept.push(cwd.to_owned());
        }
    }
    if kept.is_empty() {
        return Err("an automation run must keep at least one folder in its cwds".to_owned());
    }
    Ok(kept)
}

fn handle_in_run_tool_call(ctx: &Ctx<'_>, params: &Value) -> Value {
    let reply = |success: bool, text: String| {
        json!({
            "success": success,
            "contentItems": [{"type": "inputText", "text": text}]
        })
    };
    let tool = params.get("tool").and_then(Value::as_str).unwrap_or("");
    let ns = params.get("namespace").and_then(Value::as_str);
    if tool != TOOL_NAME || !matches!(ns, None | Some(TOOL_NAMESPACE)) {
        return reply(false, format!("tool `{tool}` is not available in this run"));
    }
    let Some(args) = params.get("arguments").and_then(Value::as_object) else {
        return reply(false, "automation_update is not available in this run".to_owned());
    };
    if let Some(bad) = has_forbidden_permission_key(&Value::Object(args.clone())) {
        return reply(
            false,
            format!("automation_update cannot change sandbox or approval permissions (`{bad}`)"),
        );
    }
    let own_id = ctx.input.automation.id.as_str();
    match args.get("mode").and_then(Value::as_str) {
        Some("view") => {
            let target = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(own_id);
            if target != own_id {
                return reply(
                    false,
                    format!("an automation run can inspect only its own automation (`{own_id}`)"),
                );
            }
            match ctx.input.store.load(own_id) {
                Ok(loaded) => reply(
                    true,
                    serde_json::to_string_pretty(&loaded.file).unwrap_or_else(|_| "{}".to_owned()),
                ),
                Err(e) => reply(false, e.to_string()),
            }
        }
        Some("update") => {
            let Some(req_id) = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return reply(false, "update requires `id`".to_owned());
            };
            if req_id != own_id {
                return reply(
                    false,
                    format!(
                        "an automation run can update only its own automation (`{own_id}`), not `{req_id}`"
                    ),
                );
            }
            let current: AutomationFile = match ctx.input.store.load(own_id).ok().and_then(|l| l.file) {
                Some(f) => f,
                None => return reply(false, "automation file is invalid".to_owned()),
            };
            let mut patch = AutomationPatch::default();
            if let Some(name) = args.get("name").and_then(Value::as_str) {
                if name.trim().is_empty() {
                    return reply(false, "name must be non-empty".to_owned());
                }
                patch.name = Some(name.trim().to_owned());
            }
            if let Some(prompt) = args.get("prompt").and_then(Value::as_str) {
                if prompt.trim().is_empty() {
                    return reply(false, "prompt must be non-empty".to_owned());
                }
                if current.kind == AutomationKind::Heartbeat {
                    if let Err(e) = validate_heartbeat_prompt(own_id, prompt) {
                        return reply(false, e.to_string());
                    }
                } else if prompt.chars().count() > MAX_STANDALONE_PROMPT_CHARS {
                    return reply(false, "prompt exceeds character limit".to_owned());
                }
                patch.prompt = Some(prompt.to_owned());
            }
            if let Some(status) = args.get("status").and_then(Value::as_str) {
                patch.status = match status.trim().to_ascii_uppercase().as_str() {
                    "ACTIVE" => Some(AutomationStatus::Active),
                    "PAUSED" => Some(AutomationStatus::Paused),
                    _ => return reply(false, "status must be ACTIVE or PAUSED".to_owned()),
                };
            }
            if let Some(rrule) = args.get("rrule").and_then(Value::as_str) {
                if let Err(e) = parse_rrule(rrule.trim()) {
                    return reply(false, e.to_string());
                }
                patch.rrule = Some(rrule.trim().to_owned());
            }
            if current.kind == AutomationKind::Heartbeat && args.contains_key("cwds") {
                return reply(false, "a heartbeat automation cannot change cwds".to_owned());
            }
            if let Some(cwds) = args.get("cwds").filter(|cwds| !cwds.is_null()) {
                match narrowed_cwds(&current.cwds, cwds) {
                    Ok(kept) => patch.cwds = Some(kept),
                    Err(why) => return reply(false, why),
                }
            }
            match ctx.input.store.update(own_id, &patch, None, ctx.host.now_ms()) {
                Ok(updated) => reply(
                    true,
                    serde_json::to_string_pretty(&updated.file).unwrap_or_else(|_| "{}".to_owned()),
                ),
                Err(e) => reply(false, e.to_string()),
            }
        }
        Some("create") => reply(
            false,
            "an automation run can update only its own automation, never create another".to_owned(),
        ),
        Some("delete") => reply(
            false,
            "an automation run cannot delete an automation".to_owned(),
        ),
        _ => reply(false, "automation_update is not available in this run".to_owned()),
    }
}

fn needs_user(method: &str) -> bool {
    method.contains("requestApproval")
        || method.contains("licitation")
        || method.contains("requestUserInput")
        || matches!(method, "execCommandApproval" | "applyPatchApproval")
}

/// The helper chats a completed item says its turn started. They ask under their own id. One that a
/// turn only writes to or waits for stays with whoever started it.
fn started_helpers(item: &Value) -> Vec<String> {
    let text = |key: &str| item.get(key).and_then(Value::as_str);
    let named = match text("type") {
        Some("collabAgentToolCall") if text("tool") == Some("spawnAgent") => {
            item.get("receiverThreadIds").and_then(Value::as_array).cloned()
        }
        Some("subAgentActivity") if text("kind") == Some("started") => {
            item.get("agentThreadId").map(|id| vec![id.clone()])
        }
        _ => None,
    };
    named.unwrap_or_default().iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// A request on a shared app-server that this run has not answered.
struct Asked {
    thread: String,
    turn: Option<String>,
    id: Value,
    method: String,
    params: Value,
}

/// How many of them a heartbeat keeps in view.
const MAX_ASKED: usize = 64;

const SKIP_JOINED_A_TURN: &str = "the heartbeat's message joined the turn that was running in the chat";

const SKIP_ANSWERED_BY_A_PERSON: &str = "the turn was already being answered by a person";

/// What of a shared app-server is this heartbeat's. Its message may have entered a turn that was
/// already running: `turn/start` then names that turn, and it stays with whoever started it.
struct Mine<'a> {
    thread_id: &'a str,
    turn_id: Option<&'a str>,
    message_id: &'a str,
    turn_is_mine: bool,
    helpers: HashSet<String>,
    asked: Vec<Asked>,
}

impl Mine<'_> {
    fn in_turn(&self, thread: &str, turn: Option<&str>) -> bool {
        thread == self.thread_id && turn.is_none_or(|t| Some(t) == self.turn_id)
    }

    fn owns(&self, thread: &str, turn: Option<&str>) -> bool {
        self.turn_is_mine && (self.in_turn(thread, turn) || self.helpers.contains(thread))
    }

    /// Takes in a notification; `Err` when the turn turns out to be somebody else's.
    fn observe(&mut self, method: &str, params: &Value) -> Result<(), ()> {
        let text = |path: &str| params.pointer(path).and_then(Value::as_str);
        let Some(thread) = text("/threadId") else { return Ok(()) };
        match method {
            "serverRequest/resolved" => self.asked.retain(|a| Some(&a.id) != params.get("requestId")),
            "turn/completed" => {
                let turn = text("/turn/id");
                self.asked.retain(|a| a.thread != thread || a.turn.as_deref() != turn);
            }
            "item/started" | "item/completed" => {
                let turn = text("/turnId");
                if !self.turn_is_mine && self.in_turn(thread, turn) {
                    match text("/item/type") {
                        // A new turn may shorten the chat or run a hook before its message shows.
                        Some("contextCompaction" | "hookPrompt") => {}
                        Some("userMessage") if text("/item/clientId") == Some(self.message_id) => self.turn_is_mine = true,
                        _ => return Err(()),
                    }
                }
                if method == "item/completed" && self.owns(thread, turn) {
                    self.helpers.extend(params.get("item").map(started_helpers).unwrap_or_default());
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The requests kept so far that are now known to be the heartbeat's.
    fn take_owned(&mut self) -> Vec<Asked> {
        let (mine, rest) = std::mem::take(&mut self.asked).into_iter()
            .partition(|a| self.owns(&a.thread, a.turn.as_deref()));
        self.asked = rest;
        mine
    }
}

/// `unattended`: nobody answers for this turn, so what it asks is declined at once. `shared_as`: the
/// app-server also serves other clients and their chats, and the message was sent under this id.
fn wait_for_turn<T: Transport>(
    ctx: &mut Ctx<'_>,
    client: &mut Client<T>,
    thread_id: &str,
    turn_id: Option<&str>,
    mut clock: TurnClock,
    unattended: bool,
    shared_as: Option<&str>,
) -> TurnEnd {
    let mut final_message = String::new();
    let mut file_changed = false;
    let mut waiting_for_approval = false;
    let mut shared = shared_as.map(|message_id| Mine {
        thread_id,
        turn_id,
        message_id,
        turn_is_mine: false,
        helpers: HashSet::new(),
        asked: Vec::new(),
    });
    // The command items of the heartbeat's turn, on an app-server that stays up after the run.
    let mut commands: Vec<String> = Vec::new();
    let end = |state, error: Option<String>, final_message: String, file_changed: bool| TurnEnd {
        state,
        error,
        final_message,
        file_changed,
    };
    loop {
        let left = clock.left(Instant::now());
        if left.is_zero() {
            match &shared {
                None => interrupt(client, thread_id, turn_id),
                Some(mine) if mine.turn_is_mine => stop_shared_turn(client, thread_id, turn_id, commands),
                Some(_) => {}
            }
            let note = if waiting_for_approval { "needs approval at the time limit" } else { "time limit reached" };
            return end(RunState::TimedOut, Some(note.to_owned()), final_message, file_changed);
        }
        match client.next(left) {
            Err(RpcError::Timeout) => continue,
            Err(RpcError::Closed) => {
                let late = clock.left(Instant::now()) <= Duration::from_secs(1);
                return if late {
                    end(RunState::TimedOut, Some("time limit reached".to_owned()), final_message, file_changed)
                } else {
                    let why = client.transport_mut().ended_by().unwrap_or_else(|| "app-server exited".to_owned());
                    end(RunState::Failed, Some(why), final_message, file_changed)
                };
            }
            Err(e) => return end(RunState::Failed, Some(e.to_string()), final_message, file_changed),
            Ok(Incoming::Notification { method, params }) => {
                if let Some(report) = &mut ctx.browser_report {
                    report.observe(&method, &params, thread_id, turn_id);
                }
                let from = params.get("threadId").and_then(Value::as_str);
                if from.is_none_or(|t| t == thread_id) {
                    clock.observe(Instant::now(), &method, &params);
                }
                if shared.is_some() {
                    note_command(&mut commands, &method, &params, thread_id, turn_id);
                }
                if let Some(mine) = &mut shared {
                    let known = mine.turn_is_mine;
                    if mine.observe(&method, &params).is_err() {
                        return end(RunState::Skipped, Some(SKIP_JOINED_A_TURN.to_owned()), String::new(), false);
                    }
                    if mine.turn_is_mine && !known {
                        // A message too large to read may have been the first one of this turn.
                        if client.skipped_frame() {
                            let error = "could not tell whether the turn is the heartbeat's own";
                            return end(RunState::Failed, Some(error.to_owned()), final_message, file_changed);
                        }
                        // A tab may have been given a request of this turn meanwhile; only one answers.
                        match ctx.input.store.claim_turn(&mut ctx.rec, turn_id.unwrap_or_default()) {
                            Ok(true) => {}
                            Ok(false) => {
                                return end(RunState::Skipped, Some(SKIP_ANSWERED_BY_A_PERSON.to_owned()), String::new(), false);
                            }
                            Err(e) => {
                                let error = format!("cannot record the heartbeat's turn: {e}");
                                return end(RunState::Failed, Some(error), final_message, file_changed);
                            }
                        }
                    }
                    for asked in mine.take_owned() {
                        let own_chat = asked.thread == thread_id;
                        answer(ctx, client, &asked, own_chat, unattended, &mut waiting_for_approval);
                    }
                }
                let turn = params.get("turnId").and_then(Value::as_str);
                let own_item = match &shared {
                    Some(mine) => mine.turn_is_mine && from.is_some_and(|t| mine.in_turn(t, turn)),
                    None => from.is_none_or(|t| t == thread_id),
                };
                match method.as_str() {
                    "item/completed" if own_item => {
                        match params.pointer("/item/type").and_then(Value::as_str) {
                            Some("agentMessage") => {
                                if let Some(t) = params.pointer("/item/text").and_then(Value::as_str) {
                                    final_message = t.to_owned();
                                }
                            }
                            Some("fileChange") => {
                                let status = params.pointer("/item/status").and_then(Value::as_str);
                                if !matches!(status, Some("failed" | "declined")) {
                                    file_changed = true;
                                }
                            }
                            _ => {}
                        }
                    }
                    "turn/completed" if from == Some(thread_id)
                        && turn_id.is_none_or(|id| params.pointer("/turn/id").and_then(Value::as_str) == Some(id)) => {
                        let message = params.pointer("/turn/error/message").and_then(Value::as_str).map(str::to_owned);
                        if shared.as_ref().is_some_and(|mine| !mine.turn_is_mine) {
                            let error = message.unwrap_or_else(|| "the turn ended without the heartbeat's message".to_owned());
                            return end(RunState::Failed, Some(error), final_message, file_changed);
                        }
                        return match params.pointer("/turn/status").and_then(Value::as_str) {
                            Some("completed") => end(RunState::Done, None, final_message, file_changed),
                            Some("interrupted") => end(RunState::Failed, Some(message.unwrap_or_else(|| "interrupted".to_owned())), final_message, file_changed),
                            _ => end(RunState::Failed, Some(message.unwrap_or_else(|| "turn failed".to_owned())), final_message, file_changed),
                        };
                    }
                    _ => {}
                }
            }
            Ok(Incoming::Request { id, method, params }) => {
                let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
                let (named, turn) = (text("threadId"), text("turnId"));
                let Some(mine) = &mut shared else {
                    if named.as_deref().is_none_or(|t| t == thread_id) {
                        let asked = Asked { thread: thread_id.to_owned(), turn, id, method, params };
                        let waited = waiting_for_approval;
                        answer(ctx, client, &asked, true, unattended, &mut waiting_for_approval);
                        if waiting_for_approval && !waited {
                            clock.asks_approval(Instant::now());
                        }
                    }
                    continue;
                };
                // On a shared app-server another turn's requests are not ours to answer or deny, and one
                // that names no thread (a token refresh, a v1 approval) is a broadcast for someone else.
                let Some(thread) = named else { continue };
                let asked = Asked { thread, turn, id, method, params };
                let own_chat = asked.thread == thread_id;
                let may_be_ours = if own_chat { mine.in_turn(thread_id, asked.turn.as_deref()) } else { needs_user(&asked.method) };
                if mine.owns(&asked.thread, asked.turn.as_deref()) {
                    answer(ctx, client, &asked, own_chat, unattended, &mut waiting_for_approval);
                } else if may_be_ours {
                    if mine.asked.len() >= MAX_ASKED {
                        if mine.turn_is_mine {
                            stop_shared_turn(client, thread_id, turn_id, std::mem::take(&mut commands));
                        }
                        let error = format!("more than {MAX_ASKED} requests of other chats are waiting for an answer");
                        return end(RunState::Failed, Some(error), final_message, file_changed);
                    }
                    mine.asked.push(asked);
                }
            }
        }
    }
}

/// Answers what this run's own turn (`own_chat`) or one of its helper chats asked.
fn answer<T: Transport>(
    ctx: &mut Ctx<'_>,
    client: &mut Client<T>,
    asked: &Asked,
    own_chat: bool,
    unattended: bool,
    waiting_for_approval: &mut bool,
) {
    if needs_user(&asked.method) {
        if unattended {
            let _ = client.respond_error(&asked.id, -32000, "no one is available to answer");
        } else if !*waiting_for_approval {
            // Q10: the run waits, as an interactive thread in that mode would.
            *waiting_for_approval = true;
            ctx.rec.state = RunState::NeedsApproval;
            let _ = ctx.save_result();
        }
    } else if !own_chat {
        // Only what needs a person is answered for a helper chat.
    } else if asked.method == "item/tool/call" {
        let result = handle_in_run_tool_call(ctx, &asked.params);
        let _ = client.respond(&asked.id, result);
    } else {
        let _ = client.respond_error(&asked.id, -32601, "method not supported by the runner");
    }
}

/// Keeps the item of a command the turn started.
fn note_command(commands: &mut Vec<String>, method: &str, params: &Value, thread_id: &str, turn_id: Option<&str>) {
    let text = |path: &str| params.pointer(path).and_then(Value::as_str);
    if method == "item/started"
        && text("/threadId") == Some(thread_id)
        && text("/turnId") == turn_id
        && text("/item/type") == Some("commandExecution")
        && let Some(item) = text("/item/id")
    {
        commands.push(item.to_owned());
    }
}

/// Interrupts a turn on an app-server that stays up, and ends the background terminals its
/// `commands` started (the interrupt leaves them running; those of earlier turns are not ours).
fn stop_shared_turn<T: Transport>(client: &mut Client<T>, thread_id: &str, turn_id: Option<&str>, mut commands: Vec<String>) {
    const WAIT: Duration = Duration::from_secs(10);
    let Some(turn_id) = turn_id else { return };
    let _ = client.request("turn/interrupt", json!({"threadId": thread_id, "turnId": turn_id}), WAIT);
    // What arrived before the answer may name a command not read yet.
    while let Ok(message) = client.next(Duration::ZERO) {
        if let Incoming::Notification { method, params } = message {
            note_command(&mut commands, &method, &params, thread_id, Some(turn_id));
        }
    }
    if commands.is_empty() {
        return;
    }
    let mut ours = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let Ok(page) = client.request("thread/backgroundTerminals/list", json!({"threadId": thread_id, "cursor": cursor}), WAIT) else { break };
        for terminal in page["data"].as_array().into_iter().flatten() {
            if terminal["itemId"].as_str().is_some_and(|item| commands.iter().any(|c| c == item))
                && let Some(process) = terminal["processId"].as_str()
            {
                ours.push(process.to_owned());
            }
        }
        cursor = page["nextCursor"].clone();
        if cursor.as_str().is_none() {
            break;
        }
    }
    for process in ours {
        let _ = client.request("thread/backgroundTerminals/terminate", json!({"threadId": thread_id, "processId": process}), WAIT);
    }
}

fn interrupt<T: Transport>(client: &mut Client<T>, thread_id: &str, turn_id: Option<&str>) {
    if let Some(turn_id) = turn_id {
        let _ = client.fire("turn/interrupt", json!({"threadId": thread_id, "turnId": turn_id}));
    }
}
