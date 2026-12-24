// Scheduled automations UI model (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§0.2, 3, 4.5, 4.6, 5, 9):
// classification of automations (`active`, `paused`, `invalid`, `foreign`), Inbox vs All-runs
// filtering, 3-consecutive-skips notice detection, owner-scoped primary routing, and resolved
// unattended permissions + upstream security advice.

import { isUnread } from "./nightinbox";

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
  /** Why nothing on this computer runs them (the desktop app off Linux). */
  not_run_here?: string;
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
  /** Night Shift's: the project and the words of the task. */
  night_repo?: string | null;
  night_task?: string | null;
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

/** The last part of a folder's path. */
export const folderName = (folder: string): string => folder.split(/[\\/]/).filter(Boolean).pop() ?? folder;

/** A time in words (UTC), or nothing for none. */
export function stampWords(ms: number | null | undefined): string {
  const at = new Date(ms ?? NaN);
  return Number.isNaN(at.getTime()) ? "" : at.toISOString().replace("T", " ").replace(/\.\d{3}Z$/, " UTC");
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

/** The unread runs in the Inbox (§4.6). */
export const unreadInboxRuns = (runs: readonly AutomationRun[]): AutomationRun[] => runs.filter((run) => isInboxRun(run) && !run.read);

/** The unread runs Scheduled's badge counts: Night Shift's tasks have their own marks (nightinbox.ts). */
export const badgeRuns = (runs: readonly AutomationRun[], withNight = false): AutomationRun[] => unreadInboxRuns(runs).filter((run) => withNight || !isNightAutomation(null, run));

/** A run by its Night Shift task's first line, else its automation's name (`[features] night_in_scheduled`). */
export const runTitle = (run: AutomationRun, automation?: AutomationView | null): string =>
  run.night_task?.trim().split("\n")[0] || automation?.file?.name?.trim() || run.automation_id;

/** Whether a run is the result of a Night Shift task. The run of an automation that queues tasks names one too, without its result. */
export const isNightResult = (run: AutomationRun): boolean => run.automation_id === "night-shift" && Boolean(run.night_task_id);

/** When the run of each Night Shift task ended, by the task's id. */
export const nightRunEnds = (runs: readonly AutomationRun[]): Record<string, number> =>
  Object.fromEntries(runs.filter(isNightResult).map((run) => [run.night_task_id, runStampMs(run)]));

/** Whether a finished task's result is among the runs. A marked run is kept as it was, though an interrupted task goes on the next night. */
export const shownAsRun = (task: { id: string; at: string | null }, ends: Record<string, number>): boolean =>
  ends[task.id] !== undefined && !(Date.parse(task.at ?? "") > ends[task.id]);

/** The Night Shift runs still unread that the marks of Night Shift's own inbox (nightinbox.ts) say were read; not one that goes on the next night. */
export const readBefore = (runs: readonly AutomationRun[], seen: string | null, read: readonly string[]): AutomationRun[] =>
  runs.filter((run) => !run.read && !run.archived && run.state !== "timed_out" && isNightResult(run)
    && !isUnread({ id: run.night_task_id!, status: "done", at: new Date(runStampMs(run)).toISOString() }, seen, read));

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

/** Whether `[features] scheduled_view` is on: automations in Scheduled, off by default. The editor has none. */
export function scheduledViewOn(config: Record<string, unknown> | null | undefined, host: string): boolean {
  return host !== "ide" && (config?.features as Record<string, unknown> | undefined)?.scheduled_view === true;
}

/** Whether Night Shift's results are runs like the others (`[features] night_in_scheduled`, off by default; only with `scheduled_view`). */
export function nightInScheduledOn(config: Record<string, unknown> | null | undefined, host: string): boolean {
  return scheduledViewOn(config, host) && (config?.features as Record<string, unknown>).night_in_scheduled === true;
}

/**
 * The folder Apply names. None for a run with its worktree: `ragon web` applies into the checkout the
 * worktree was made from, and a folder named here could be another project of the same automation.
 * Without one, a Night Shift task's own project, else the folder on screen when it is a project of the automation.
 */
export function applyFolder(automation: AutomationView | null | undefined, run: AutomationRun, shown: string | null | undefined): string | null {
  if (run.worktree) return null;
  if (run.night_repo) return run.night_repo;
  if (!shown) return null;
  const plain = (folder: string) => folder.replace(/[\\/]+$/, "");
  return (automation?.file?.cwds ?? []).some((cwd) => plain(cwd) === plain(shown)) ? shown : null;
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
