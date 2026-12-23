//! One run of a standalone automation (§4.4).
//!
//! The order: admission has already happened (§4.5, the scheduler's), so this starts at the run
//! record. Checks that need no app-server (project, prompt) come first, then the app-server is
//! started; requirements and the resolved default are read before a working copy is made, so a
//! run skipped for its permissions leaves nothing behind.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use ragon_automations::{
    ADDITIONAL_CONTEXT_KEY, AutomationInfo, AutomationKind, AutomationStore, LoadedAutomation,
    MAX_STANDALONE_PROMPT_CHARS, RunMode, RunRecord, RunState, THREAD_SOURCE_AUTOMATION,
    TURN_TRIGGER_CRON, format_automation_info, has_findings, validate_automation_id,
};
use serde_json::{Value, json};

use crate::appserver::{Client, Incoming, RpcError, Transport};
use crate::browser_report::BrowserReport;
use crate::limits::Limits;
use crate::permissions::{
    Requirements, SKIP_FEATURE_OFF, SKIP_FULL_ACCESS_AIRGAPPED, approval_policy_param,
    describe_approval, describe_sandbox, mode_is_full_access, policy_is_contained,
};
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
    /// Whether scheduled desk work is enabled on this node.
    fn desk_work_enabled(&self) -> bool { false }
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
        std::env::var_os("HOME").map(PathBuf::from),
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

    fn desk_work_enabled(&self) -> bool {
        user_home().as_deref().is_some_and(ragon_desk::desk_work_enabled)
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

fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

fn iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

struct Ctx<'a> {
    input: &'a RunInput<'a>,
    host: &'a dyn Host,
    rec: RunRecord,
    browser_report: Option<BrowserReport>,
}

impl Ctx<'_> {
    fn save(&self) {
        let _ = self.input.store.save_run(&self.rec);
    }

    fn end(mut self, state: RunState, error: Option<String>) -> RunRecord {
        self.rec.state = state;
        self.rec.error = error;
        self.rec.ended_at_ms = Some(self.host.now_ms());
        self.save();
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
    let now = host.now_ms();
    let rec = RunRecord::starting(
        input.run_id.clone(),
        input.automation.id.clone(),
        input.scheduled_at_ms,
        now,
        input.machine.clone(),
    );
    let mut ctx = Ctx { input, host, rec, browser_report: None };
    // The id names a file and a folder: nothing runs under one the store would refuse, and
    // nothing runs that cannot leave a record.
    if let Err(e) = validate_automation_id(&input.run_id) {
        ctx.rec.state = RunState::Failed;
        ctx.rec.error = Some(format!("invalid run id: {e}"));
        ctx.rec.ended_at_ms = Some(now);
        return ctx.rec;
    }
    if let Err(e) = input.store.save_run(&ctx.rec) {
        ctx.rec.state = RunState::Failed;
        ctx.rec.error = Some(format!("cannot write the run record: {e}"));
        ctx.rec.ended_at_ms = Some(now);
        return ctx.rec;
    }
    execute(ctx, connect)
}

fn execute<T, F>(mut ctx: Ctx<'_>, connect: F) -> RunRecord
where
    T: Transport,
    F: FnOnce(&Path, bool, bool) -> Result<Client<T>, String>,
{
    // The time limit counts from here, the same moment the scope's `RuntimeMaxSec` does.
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
    if file.kind != AutomationKind::Cron {
        return ctx.fail("heartbeat runs are not started by the standalone runner");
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
    let unattended_browser = !airgapped && crate::env::bridge_browser_enabled(input.store.codex_home());
    if unattended_browser {
        ctx.browser_report = Some(BrowserReport::default());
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
        let dest = worktree::worktree_path(input.store.codex_home(), &input.run_id);
        let branch = worktree::branch_name(&input.automation.id, &input.run_id);
        if worktree::exists(project, &dest, &branch) {
            // Another run's worktree or branch: it is neither used nor removed here.
            return ctx.fail("this run's worktree or branch already exists");
        }
        managed = Some((dest.clone(), branch.clone()));
        if let Err(e) = worktree::add(project, &dest, &branch) {
            cleanup(&mut ctx, project, managed.as_ref());
            return ctx.fail(e);
        }
        ctx.rec.worktree = Some(dest.to_string_lossy().into_owned());
        ctx.rec.branch = Some(branch);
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
    let before = git.then(|| worktree::snapshot(&thread_cwd));

    // DK-6: a scheduled desk task has the undo snapshot a live one has. A run that cannot be
    // undone does not start.
    if ctx.host.desk_work_enabled() && !git && crate::desk::is_desk_folder(project, user_home().as_deref()) {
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
            return ctx.fail(format!("turn/start: {e}"));
        }
    };
    ctx.rec.state = RunState::Running;
    ctx.save();

    let limit = input.deadline_override.unwrap_or_else(|| input.limits.deadline());
    let deadline = started_at + limit;
    let mut end = wait_for_turn(&mut ctx, &mut client, &thread_id, turn_id.as_deref(), deadline, sent_never.is_some());

    // Steps 7 and 8: the record, the diff stat, the findings.
    // A run changed something when the working copy or `HEAD` differs from the start.
    // A snapshot git could not take counts as a change: unknown is worth a look.
    let changed = before.as_ref().is_some_and(|b| match (b, worktree::snapshot(&thread_cwd)) {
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
        if client.skipped_frame() {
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
    ctx.end(end.state, end.error)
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
}

fn needs_user(method: &str) -> bool {
    method.contains("requestApproval")
        || method.contains("licitation")
        || method.contains("requestUserInput")
        || matches!(method, "execCommandApproval" | "applyPatchApproval")
}

fn wait_for_turn<T: Transport>(
    ctx: &mut Ctx<'_>,
    client: &mut Client<T>,
    thread_id: &str,
    turn_id: Option<&str>,
    deadline: Instant,
    sent_never: bool,
) -> TurnEnd {
    let mut final_message = String::new();
    let mut waiting_for_approval = false;
    let end = |state, error: Option<String>, final_message: String| TurnEnd { state, error, final_message };
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            interrupt(client, thread_id, turn_id);
            let note = if waiting_for_approval { "needs approval at the time limit" } else { "time limit reached" };
            return end(RunState::TimedOut, Some(note.to_owned()), final_message);
        }
        match client.next(left) {
            Err(RpcError::Timeout) => continue,
            Err(RpcError::Closed) => {
                let late = Instant::now() + Duration::from_secs(1) >= deadline;
                return if late {
                    end(RunState::TimedOut, Some("time limit reached".to_owned()), final_message)
                } else {
                    end(RunState::Failed, Some("app-server exited".to_owned()), final_message)
                };
            }
            Err(e) => return end(RunState::Failed, Some(e.to_string()), final_message),
            Ok(Incoming::Notification { method, params }) => {
                if let Some(report) = &mut ctx.browser_report {
                    report.observe(&method, &params, thread_id, turn_id);
                }
                match method.as_str() {
                    "item/completed" if params.get("threadId").and_then(Value::as_str).is_none_or(|t| t == thread_id) => {
                        if params.pointer("/item/type").and_then(Value::as_str) == Some("agentMessage") {
                            if let Some(t) = params.pointer("/item/text").and_then(Value::as_str) {
                                final_message = t.to_owned();
                            }
                        }
                    }
                    "turn/completed" if params.get("threadId").and_then(Value::as_str) == Some(thread_id)
                        && turn_id.is_none_or(|id| params.pointer("/turn/id").and_then(Value::as_str) == Some(id)) => {
                        let message = params.pointer("/turn/error/message").and_then(Value::as_str).map(str::to_owned);
                        return match params.pointer("/turn/status").and_then(Value::as_str) {
                            Some("completed") => end(RunState::Done, None, final_message),
                            Some("interrupted") => end(RunState::Failed, Some(message.unwrap_or_else(|| "interrupted".to_owned())), final_message),
                            _ => end(RunState::Failed, Some(message.unwrap_or_else(|| "turn failed".to_owned())), final_message),
                        };
                    }
                    _ => {}
                }
            }
            Ok(Incoming::Request { id, method, .. }) => {
                if method == "item/tool/call" {
                    let _ = client.respond(&id, json!({
                        "success": false,
                        "contentItems": [{"type": "inputText", "text": "automation_update is not available in this run"}]
                    }));
                } else if needs_user(&method) {
                    if sent_never {
                        // Under `never` nobody is asked; if one arrives anyway it is refused.
                        let _ = client.respond_error(&id, -32000, "no one is available to answer");
                    } else if !waiting_for_approval {
                        // Q10: the run waits, as an interactive thread in that mode would.
                        waiting_for_approval = true;
                        ctx.rec.state = RunState::NeedsApproval;
                        ctx.save();
                    }
                } else {
                    let _ = client.respond_error(&id, -32601, "method not supported by the runner");
                }
            }
        }
    }
}

fn interrupt<T: Transport>(client: &mut Client<T>, thread_id: &str, turn_id: Option<&str>) {
    if let Some(turn_id) = turn_id {
        let _ = client.fire("turn/interrupt", json!({"threadId": thread_id, "turnId": turn_id}));
    }
}
