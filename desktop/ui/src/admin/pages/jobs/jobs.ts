import type { Inputs, Job, JobState } from "../../transport";
import { jobsText } from "./english";

export const NO_CANCEL_ACTIONS: ReadonlySet<string> = new Set([
  "forge.restore",
  "node.user.import",
  "node.migrate",
  "fleet.import",
  "backup.restore",
]);

const KNOWN_STATES: ReadonlySet<string> = new Set([
  "queued",
  "running",
  "cancelling",
  "done",
  "failed",
  "cancelled",
  "interrupted",
  "unknown",
]);

export type JobsStateFilter = "all" | "active" | "completed";
export type JobsScope = "node" | "fleet";

export function isJobActive(state: JobState): boolean {
  return state === "queued" || state === "running" || state === "cancelling" || state === "unknown";
}

export function isJobCancellable(job: Pick<Job, "state" | "action" | "cancellable">): boolean {
  if (job.state !== "queued" && job.state !== "running") return false;
  if (job.cancellable === false) return false;
  if (job.action && NO_CANCEL_ACTIONS.has(job.action)) return false;
  return true;
}

export function isJobRetryable(job: Pick<Job, "state" | "action" | "inputs">): boolean {
  if (job.state !== "failed" && job.state !== "interrupted") return false;
  if (!job.action || !job.inputs) return false;
  // The Admin API records a secret as "<secret>" and an upload as "<upload>", alone or one per list item.
  const redacted = (item: unknown) => item === "<secret>" || item === "<upload>";
  for (const value of Object.values(job.inputs)) {
    if (redacted(value) || (Array.isArray(value) && value.some(redacted))) return false;
  }
  return true;
}

export function humanActionLabel(actionId: string, catalogueLabel?: string): string {
  if (catalogueLabel && catalogueLabel.trim() && catalogueLabel !== actionId) {
    return catalogueLabel.trim();
  }
  const known = jobsText.actionNames[actionId];
  if (known) return known;
  const cleaned = actionId
    .split(".")
    .map(part => part.replace(/[-_]+/g, " ").trim())
    .filter(Boolean)
    .join(": ");
  if (!cleaned) return actionId;
  return cleaned.charAt(0).toUpperCase() + cleaned.slice(1);
}

function asObject(value: unknown): Record<string, unknown> | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

function parseJobState(raw: unknown): JobState {
  return typeof raw === "string" && KNOWN_STATES.has(raw) ? (raw as JobState) : "unknown";
}

function parseInputs(raw: unknown): Inputs | undefined {
  const obj = asObject(raw);
  if (!obj) return undefined;
  const out: Inputs = {};
  for (const [key, value] of Object.entries(obj)) {
    if (typeof value === "string" || typeof value === "boolean" || typeof value === "number") {
      out[key] = value;
    } else if (Array.isArray(value) && value.every(item => typeof item === "string")) {
      out[key] = value;
    }
  }
  return out;
}

/**
 * Parses an index row (`admin/jobs`) or detail record (`admin/job` / `rel11-api-ops` `Operation`)
 * into a unified `Job` view model, preserving any existing log or pending-cancel state.
 */
export function parseJobRecord(
  raw: unknown,
  resolveLabel: (actionId: string) => string,
  previous?: Job,
): Job | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const id = typeof obj.id === "string" ? obj.id : null;
  const node = typeof obj.node === "string" ? obj.node : previous?.node ?? null;
  if (!id || !node) return null;
  const action = typeof obj.action === "string" ? obj.action : previous?.action;
  const rawState = parseJobState(obj.state ?? previous?.state ?? "unknown");
  const state: JobState =
    previous?.state === "cancelling" && (rawState === "queued" || rawState === "running")
      ? "cancelling"
      : rawState;

  const started =
    typeof obj.started === "string"
      ? obj.started
      : typeof obj.startedAt === "string"
        ? obj.startedAt
        : typeof obj.submittedAt === "string"
          ? obj.submittedAt
          : previous?.started;
  const ended =
    typeof obj.ended === "string"
      ? obj.ended
      : typeof obj.endedAt === "string"
        ? obj.endedAt
        : obj.ended === null || obj.endedAt === null
          ? null
          : previous?.ended;

  const progress =
    typeof obj.progress === "number" && Number.isFinite(obj.progress)
      ? Math.max(0, Math.min(100, Math.round(obj.progress)))
      : state === "done" ? undefined : previous?.progress;
  const stage =
    typeof obj.stage === "string" && obj.stage.trim()
      ? obj.stage.trim()
      : state === "done" ? undefined : previous?.stage;

  const resultObj = asObject(obj.result);
  const resultSummary =
    typeof resultObj?.summary === "string" && resultObj.summary.trim()
      ? resultObj.summary.trim()
      : undefined;
  const note = typeof obj.note === "string" && obj.note.trim() ? obj.note.trim() : undefined;
  const errorField =
    typeof obj.error === "string" && obj.error.trim()
      ? obj.error.trim()
      : asObject(obj.error) && typeof asObject(obj.error)?.message === "string"
        ? String(asObject(obj.error)?.message).trim()
        : undefined;

  const summary = resultSummary ?? note ?? errorField ?? previous?.summary;
  const error =
    state === "failed" || state === "interrupted"
      ? errorField ?? note ?? resultSummary ?? previous?.error
      : undefined;

  const adminObj = asObject(obj.admin);
  const admin =
    typeof adminObj?.username === "string" && adminObj.username.trim()
      ? adminObj.username.trim()
      : typeof obj.admin === "string" && obj.admin.trim()
        ? obj.admin.trim()
        : previous?.admin;

  const log = Array.isArray(obj.log)
    ? obj.log.filter((line): line is string => typeof line === "string")
    : previous?.log ?? [];

  const inputs = parseInputs(obj.inputs) ?? previous?.inputs;
  const cancellable =
    typeof obj.cancellable === "boolean"
      ? obj.cancellable
      : action
        ? !NO_CANCEL_ACTIONS.has(action)
        : previous?.cancellable;

  const label = action ? resolveLabel(action) : previous?.label ?? id;

  return {
    id,
    node,
    ...(action ? { action } : {}),
    label,
    state,
    ...(cancellable !== undefined ? { cancellable } : {}),
    ...(started !== undefined ? { started } : {}),
    ...(ended !== undefined ? { ended } : {}),
    ...(progress !== undefined ? { progress } : {}),
    ...(stage !== undefined ? { stage } : {}),
    ...(summary !== undefined ? { summary } : {}),
    ...(error !== undefined ? { error } : {}),
    ...(previous?.cancelError && isJobActive(state) ? { cancelError: previous.cancelError } : {}),
    ...(admin !== undefined ? { admin } : {}),
    ...(inputs !== undefined ? { inputs } : {}),
    log,
    ...(previous?.wholeLog ? { wholeLog: true } : {}),
  };
}

export function filterAndSortJobs(
  items: readonly Job[],
  filter: JobsStateFilter,
): Job[] {
  return items
    .filter(job => {
      if (filter === "active") return isJobActive(job.state);
      if (filter === "completed") return !isJobActive(job.state);
      return true;
    })
    .slice()
    .sort((a, b) => {
      const activeDiff = Number(isJobActive(b.state)) - Number(isJobActive(a.state));
      if (activeDiff !== 0) return activeDiff;
      return (b.started ?? "").localeCompare(a.started ?? "");
    });
}
