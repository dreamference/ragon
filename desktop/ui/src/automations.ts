// Scheduled automations UI model (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§0.2, 3, 4.5, 4.6, 5, 9):
// classification of automations (`active`, `paused`, `invalid`, `foreign`), Inbox vs All-runs
// filtering, 3-consecutive-skips notice detection, owner-scoped primary routing, and resolved
// unattended permissions + upstream security advice.

export type AutomationKind = "cron" | "heartbeat";
export type AutomationStatus = "ACTIVE" | "PAUSED";
export type RunMode = "worktree" | "local";
export type CatchUpPolicy = "once" | "skip";
export type NotifyPolicy = "findings" | "always" | "never";

export type RunState =
  | "starting"
  | "running"
  | "needs_approval"
  | "done"
  | "failed"
  | "timed_out"
  | "skipped"
  | "missed";

export interface AutomationFileView {
  version: number;
  id: string;
  kind: AutomationKind;
  name: string;
  prompt: string;
  status: AutomationStatus;
  rrule: string;
  cwds: string[];
  model?: string | null;
  reasoning_effort?: string | null;
  target_thread_id?: string | null;
  destination?: string | null;
  created_at: number;
  updated_at: number;
  extra?: Record<string, unknown>;
}

export interface AutomationSidecar {
  node?: string | null;
  run_in?: RunMode | null;
  catch_up?: CatchUpPolicy | null;
  catch_up_hours?: number | null;
  notify?: NotifyPolicy | null;
  max_minutes?: number | null;
  kind?: "night" | null;
  role?: "window" | "template" | null;
  window_end?: string | null;
  test?: string | null;
  best_of?: number | null;
}

export interface AutomationView {
  id: string;
  file: AutomationFileView | null;
  sidecar: AutomationSidecar;
  owner: string;
  foreign: boolean;
  valid: boolean;
  validation_error: string | null;
  next_due_ms: number | null;
}

export interface AutomationListResponse {
  machine: string;
  automations: AutomationView[];
}

export interface AutomationRun {
  run_id: string;
  automation_id: string;
  scheduled_at_ms: number;
  started_at_ms?: number | null;
  ended_at_ms?: number | null;
  state: RunState;
  machine?: string | null;
  thread_id?: string | null;
  worktree?: string | null;
  branch?: string | null;
  diff_stat?: string | null;
  final_message?: string | null;
  error?: string | null;
  sandbox?: string | null;
  approval_policy?: string | null;
  findings: boolean;
  read: boolean;
  archived: boolean;
  pinned: boolean;
  skip_reason?: string | null;
  night_task_id?: string | null;
  night_repo?: string | null;
  night_task?: string | null;
}

export interface NightTaskLike {
  id: string;
  repo: string;
  task: string;
  status: string;
  branch: string | null;
  at: string | null;
  result?: unknown;
}

export interface AutomationRunsResponse {
  runs: AutomationRun[];
  latest: number | null;
}

export interface AutomationRunDiff {
  run_id: string;
  branch: string | null;
  diff_stat: string | null;
  diff: string | null;
}

export interface AutomationApplyResult {
  applied: boolean;
  cwd?: string;
  message: string;
  run: AutomationRun;
}

export interface AutomationDiscardResult {
  discarded: boolean;
  snapshot: string | null;
  snapshot_ref: string | null;
  run: AutomationRun;
}

export type AutomationBadgeState = "active" | "paused" | "invalid" | "foreign";

/** Visual badge state of an automation row (§4.6: active, paused, invalid, foreign). */
export function automationBadgeState(view: AutomationView): AutomationBadgeState {
  if (!view.valid || !view.file) return "invalid";
  if (view.foreign) return "foreign";
  return view.file.status === "ACTIVE" ? "active" : "paused";
}

/** Effective execution mode (`sidecar.run_in`, else `file.extra.execution_environment`, default `worktree`). */
export function effectiveRunIn(view: AutomationView): RunMode {
  if (view.sidecar.run_in === "local" || view.sidecar.run_in === "worktree") return view.sidecar.run_in;
  if (view.file?.extra?.execution_environment === "local") return "local";
  return "worktree";
}

/** Whether an automation or run belongs to Night Shift (`night` kind, §4.8). */
export function isNightAutomation(view?: AutomationView | null, run?: AutomationRun | null): boolean {
  if (view?.sidecar.kind === "night") return true;
  if (run?.automation_id === "night-shift" || Boolean(run?.night_task_id)) return true;
  return false;
}

/** Target `cwd` sent on `POST /api/automations/runs/<run>/apply` (null when unambiguous, avoiding unrelated-repo 403s). */
export function applyTargetCwd(
  run: AutomationRun,
  automation?: AutomationView | null,
  defaultCwd?: string | null,
): string | null {
  if (isNightAutomation(automation, run)) return null;
  const cwds = automation?.file?.cwds ?? [];
  if (cwds.length > 1 && defaultCwd && cwds.includes(defaultCwd)) return defaultCwd;
  return null;
}

function isNightTaskMarkedReadInPrefs(
  taskId: string | null | undefined,
  stampMs: number,
  seen?: string | null,
  read?: readonly string[],
): boolean {
  if (!taskId) return false;
  if (read?.includes(taskId)) return true;
  if (!seen) return false;
  const markedMs = Date.parse(seen);
  if (Number.isNaN(markedMs)) return false;
  return stampMs <= markedMs;
}

/** Synthesizes an `AutomationRun` view from a finished `night/tasks/<id>.json` entry when no run record exists yet. */
export function synthesizeNightTaskRun(
  task: NightTaskLike,
  seen?: string | null,
  read?: readonly string[],
): AutomationRun | null {
  if (!task.id || task.status === "queued" || task.status === "running" || task.status === "unknown") return null;
  const res = task.result && typeof task.result === "object" ? (task.result as Record<string, unknown>) : {};
  let state: RunState = "failed";
  let findings = true;
  let error: string | null = null;
  let skipReason: string | null = null;
  if (task.status === "done") {
    state = "done";
    findings = true;
  } else if (task.status === "no-change") {
    state = "done";
    findings = false;
  } else if (task.status === "cancelled" || task.status === "cancel-requested") {
    state = "skipped";
    findings = false;
    skipReason = "cancelled";
  } else if (task.status === "interrupted") {
    state = "timed_out";
    findings = true;
    error = "interrupted at window end";
  } else if (task.status === "stalled") {
    state = "failed";
    findings = true;
    error = "stalled";
  } else {
    const hint = (typeof res.hint === "string" && res.hint.trim()) || (typeof res.error === "string" && res.error.trim()) || task.status;
    state = "failed";
    findings = true;
    error = String(hint);
  }
  const parsedAt = task.at ? Date.parse(task.at) : Number.NaN;
  const stampMs = Number.isNaN(parsedAt) ? 0 : parsedAt;
  const lastMsg = typeof res.last_message === "string" && res.last_message.trim() ? res.last_message.trim() : null;
  const diffStat = typeof res.diff_stat === "string" && res.diff_stat.trim() ? res.diff_stat.trim() : null;
  const session = typeof res.session === "string" && res.session.trim() ? res.session.trim() : null;
  const branchRaw = (typeof res.branch === "string" && res.branch) || task.branch || null;
  const markedRead = isNightTaskMarkedReadInPrefs(task.id, stampMs, seen, read);

  return {
    run_id: `night-${task.id}`.slice(0, 128),
    automation_id: "night-shift",
    scheduled_at_ms: stampMs,
    started_at_ms: stampMs,
    ended_at_ms: stampMs,
    state,
    thread_id: session,
    branch: task.status === "done" ? branchRaw : null,
    diff_stat: diffStat,
    final_message: lastMsg ?? `${task.task.trim()} (${task.status})`.trim(),
    error,
    sandbox: "workspace-write",
    approval_policy: "never",
    findings,
    read: markedRead,
    archived: !findings,
    pinned: false,
    skip_reason: skipReason,
    night_task_id: task.id,
    night_repo: task.repo || null,
    night_task: task.task || null,
  };
}

/**
 * Merges `/api/automations/runs` with `night/tasks/` entries so Night Shift results appear once in
 * the unified Scheduled inbox (never twice), enriched with task prompt/repo and `nightSeen`/`nightRead`.
 */
export function mergeNightTasksIntoRuns(
  runs: readonly AutomationRun[],
  tasks: readonly NightTaskLike[],
  seen?: string | null,
  read?: readonly string[],
): AutomationRun[] {
  const byTaskId = new Map(tasks.map((t) => [t.id, t]));
  const represented = new Set<string>();
  const out: AutomationRun[] = runs.map((run) => {
    const inferredId = run.night_task_id ?? (run.automation_id === "night-shift" && run.run_id.startsWith("night-") ? run.run_id.slice(6) : null);
    if (!inferredId) return run;
    represented.add(inferredId);
    const task = byTaskId.get(inferredId);
    const stamp = runStampMs(run);
    // A persisted run record owns its read flag: an explicit read:false (Mark unread) beats the per-task nightRead list.
    const nextRead = run.read || isNightTaskMarkedReadInPrefs(inferredId, stamp, seen);
    const nextRepo = run.night_repo ?? task?.repo ?? null;
    const nextTask = run.night_task ?? task?.task ?? null;
    if (nextRead === run.read && nextRepo === (run.night_repo ?? null) && nextTask === (run.night_task ?? null) && run.night_task_id === inferredId) {
      return run;
    }
    return {
      ...run,
      night_task_id: inferredId,
      read: nextRead,
      night_repo: nextRepo,
      night_task: nextTask,
    };
  });

  for (const task of tasks) {
    if (represented.has(task.id)) continue;
    const syn = synthesizeNightTaskRun(task, seen, read);
    if (syn) out.push(syn);
  }
  return out;
}

/** Timestamp used to order runs newest-first. */
export function runStampMs(run: AutomationRun): number {
  return run.ended_at_ms ?? run.started_at_ms ?? run.scheduled_at_ms;
}

/** Whether a skipped run is the 3-consecutive-skips inbox alert (§4.5). */
export function isConsecutiveSkipAlert(run: AutomationRun): boolean {
  return run.state === "skipped" && !run.archived;
}

/**
 * Whether `run` belongs in Scheduled's **Inbox** tab (§4.5, §4.6):
 * unarchived runs with findings, runs awaiting approval (Q10), or the 3-consecutive-skips notice.
 */
export function isInboxRun(run: AutomationRun): boolean {
  if (run.archived) return false;
  if (run.state === "starting" || run.state === "running") return false;
  return Boolean(run.findings) || run.state === "needs_approval" || run.state === "skipped";
}

/** Runs shown in the Inbox tab, pinned first then newest first. */
export function filterInboxRuns(runs: readonly AutomationRun[]): AutomationRun[] {
  return runs
    .filter(isInboxRun)
    .slice()
    .sort((a, b) => Number(b.pinned) - Number(a.pinned) || runStampMs(b) - runStampMs(a) || b.run_id.localeCompare(a.run_id));
}

/** Runs shown in the All runs tab (every run, including runs without findings archived at once, §4.6). */
export function sortAllRuns(runs: readonly AutomationRun[]): AutomationRun[] {
  return runs
    .slice()
    .sort((a, b) => Number(b.pinned) - Number(a.pinned) || runStampMs(b) - runStampMs(a) || b.run_id.localeCompare(a.run_id));
}

/** Count of unread runs in the Inbox (drives the unread dot/badge on the sidebar entry, §4.6). */
export function unreadInboxCount(runs: readonly AutomationRun[], excludeNightTaskIds: ReadonlySet<string> = new Set()): number {
  let total = 0;
  for (const run of runs) {
    if (!isInboxRun(run) || run.read) continue;
    if (run.night_task_id && excludeNightTaskIds.has(run.night_task_id)) continue;
    total += 1;
  }
  return total;
}

/** Read, unarchived Inbox runs that "Archive all read" archives (§4.6). */
export function archivableReadRuns(runs: readonly AutomationRun[]): AutomationRun[] {
  return filterInboxRuns(runs).filter((run) => run.read);
}

/** Whether a run currently holds a worktree or branch that Apply / Discard can act on. */
export function canActOnWorktree(run: AutomationRun): boolean {
  if (run.state === "starting" || run.state === "running" || run.state === "needs_approval") return false;
  return Boolean(run.worktree || run.branch);
}

/** One-line summary of a run for the Inbox and All runs rows. */
export function runSummaryLine(run: AutomationRun): string {
  const first = (text?: string | null) =>
    text?.split(/\r?\n/).map((l) => l.trim()).find((l) => l.length > 0 && l !== "NO_FINDINGS") ?? null;
  if (run.state === "needs_approval") return first(run.error) ?? first(run.final_message) ?? "Waiting for your approval in Work";
  if (run.state === "skipped") {
    return first(run.error) ?? (first(run.skip_reason) ? `Skipped: ${first(run.skip_reason)}` : "Skipped");
  }
  if (run.state === "missed") return "Missed while the machine was off";
  if (run.state === "starting" || run.state === "running") return "Running now…";
  if (run.state === "timed_out") return first(run.error) ?? "Timed out at the run limit";
  if (run.state === "failed") return first(run.error) ?? first(run.final_message) ?? "Run failed";
  if (!run.findings) return "Completed with no findings";
  return first(run.final_message) ?? first(run.diff_stat) ?? "Completed with no findings";
}

/**
 * Builds the owner-scoped collection path `/api/automations/owners/<encoded>/entries` matching
 * `ragon_automations_sched::api::owner_collection` when targeting a foreign owner via a primary.
 */
export function ownerCollectionPath(owner: string): string {
  if (!owner || owner === "." || owner === ".." || /[\\/%]/.test(owner)) {
    throw new Error("invalid automation owner");
  }
  const bytes = new TextEncoder().encode(owner);
  let segment = "";
  for (const byte of bytes) {
    const ch = String.fromCharCode(byte);
    if (/^[A-Za-z0-9._~-]$/.test(ch)) segment += ch;
    else segment += `%${byte.toString(16).toUpperCase().padStart(2, "0")}`;
  }
  return `/api/automations/owners/${segment}/entries`;
}

export function mutationPathForOwner(
  localMachine: string | null | undefined,
  owner: string | null | undefined,
  suffix = "",
): string {
  if (owner && localMachine && owner !== localMachine) {
    return `${ownerCollectionPath(owner)}${suffix}`;
  }
  return `/api/automations${suffix}`;
}

// -- Resolved Permissions & Upstream Advice (§0.2, §1.1 row 17, §5, §9) -----------------------

export interface ResolvedAutomationPermissions {
  sandbox: string;
  approvalPolicy: string;
  elevatedRisk: boolean;
  airgappedBlocked: boolean;
  automationsDisabledByRequirements: boolean;
  neverForbiddenByRequirements: boolean;
  advice: string;
  presetHint: string;
}

/**
 * Computes the unattended run permissions from `config/read`, `configRequirements/read`, and the
 * machine's `/airgapped` state, alongside upstream's advice (§0.2, §1.1 row 17, §5, §9).
 */
export function resolveAutomationPermissions(options: {
  config?: Record<string, unknown> | null;
  requirements?: Record<string, unknown> | null;
  airgappedOn?: boolean;
}): ResolvedAutomationPermissions {
  const cfg = (options.config?.config && typeof options.config.config === "object"
    ? (options.config.config as Record<string, unknown>)
    : options.config) ?? {};
  const reqRoot = (options.requirements?.requirements && typeof options.requirements.requirements === "object"
    ? (options.requirements.requirements as Record<string, unknown>)
    : options.requirements) ?? {};

  const rawMode = typeof cfg.sandbox_mode === "string" && cfg.sandbox_mode ? cfg.sandbox_mode : "workspace-write";
  const wsWrite = cfg.sandbox_workspace_write && typeof cfg.sandbox_workspace_write === "object"
    ? (cfg.sandbox_workspace_write as Record<string, unknown>)
    : {};
  const netOn = Boolean(wsWrite.network_access) && !options.airgappedOn;

  let sandbox: string;
  if (rawMode === "danger-full-access") {
    sandbox = "danger-full-access";
  } else if (rawMode === "read-only") {
    sandbox = `read-only (${netOn ? "network on" : "network off"})`;
  } else {
    sandbox = `workspace-write (${netOn ? "network on" : "network off"})`;
  }

  const allowedApprovals = Array.isArray(reqRoot.allowedApprovalPolicies)
    ? (reqRoot.allowedApprovalPolicies.filter((v) => typeof v === "string") as string[])
    : null;
  const neverAllowed = allowedApprovals === null || allowedApprovals.includes("never");
  const userApproval = typeof cfg.approval_policy === "string" && cfg.approval_policy ? cfg.approval_policy : "on-request";
  const approvalPolicy = neverAllowed ? "never" : `${userApproval} (fallback; requirements disallow "never")`;

  const featReqs = reqRoot.featureRequirements && typeof reqRoot.featureRequirements === "object"
    ? (reqRoot.featureRequirements as Record<string, unknown>)
    : {};
  const automationsDisabledByRequirements = featReqs.in_app_local_automation === false;
  const elevatedRisk = rawMode === "danger-full-access";
  const airgappedBlocked = elevatedRisk && Boolean(options.airgappedOn);

  const advice = elevatedRisk
    ? "Elevated risk: your default sandbox is full access, so unattended runs can edit files, run commands, and reach the network without asking. Upstream recommends `workspace-write` with selective command rules."
    : "Scheduled runs inherit your default sandbox for the project folder and cannot raise their own permissions.";
  const presetHint = "Lower-risk local automation preset: `sandbox_mode = \"workspace-write\"` with `approval_policy = \"on-request\"` (optionally `approvals_reviewer = \"auto_review\"`).";

  return {
    sandbox,
    approvalPolicy,
    elevatedRisk,
    airgappedBlocked,
    automationsDisabledByRequirements,
    neverForbiddenByRequirements: !neverAllowed,
    advice,
    presetHint,
  };
}
