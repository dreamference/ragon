// R4: live per-request rows for the Admin Server page, read only from the `status` action's fields.
// The engine reports counts today (`sessions`, `queue`); per-request rows are read from an optional
// `requests` list that the engine does not yet send, so a node without it shows the counts only.

export type WaitReason = "queue" | "memory" | "session" | "other";

export interface RequestRow {
  id: string;
  /** Prompt tokens read so far, and the prompt length. */
  readDone: number;
  readTotal: number;
  /** Prompt tokens served from the cache, and tokens generated so far. */
  cached: number;
  generated: number;
  /** Milliseconds spent waiting in the queue, 0 when running. */
  waitMs: number;
  reason?: WaitReason;
}

export interface RequestView {
  rows: RequestRow[];
  /** True when the node sent a `requests` list, even an empty one. */
  perRequest: boolean;
  residents?: number;
  running?: number;
  waiting?: number;
}

export const maxRows = 64;
const reasons = new Set<string>(["queue", "memory", "session", "other"]);

function whole(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

function row(value: unknown): RequestRow | undefined {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return undefined;
  const f = value as Record<string, unknown>;
  const readDone = whole(f.read_done), readTotal = whole(f.read_total), cached = whole(f.cached), generated = whole(f.generated);
  if (typeof f.id !== "string" || !/^[A-Za-z0-9._-]{1,32}$/.test(f.id)) return undefined;
  if (readDone === undefined || readTotal === undefined || cached === undefined || generated === undefined) return undefined;
  if (readDone > readTotal || cached > readTotal) return undefined;
  const waitMs = f.wait_ms === undefined ? 0 : whole(f.wait_ms);
  if (waitMs === undefined) return undefined;
  const reason = typeof f.reason === "string" && reasons.has(f.reason) ? f.reason as WaitReason : undefined;
  return { id: f.id, readDone, readTotal, cached, generated, waitMs, ...(reason ? { reason } : {}) };
}

export function parseRequests(status: Record<string, unknown> | undefined): RequestView {
  const list = status?.requests;
  if (Array.isArray(list) && list.length > maxRows) return { rows: [], perRequest: false };
  const rows = Array.isArray(list) ? list.map(row).filter((r): r is RequestRow => r !== undefined) : [];
  return { rows, perRequest: Array.isArray(list), residents: whole(status?.sessions), running: whole(status?.running), waiting: whole(status?.queue) };
}

/** Whole percent of the prompt read, 100 for an empty prompt. */
export function readPercent(r: RequestRow): number {
  return r.readTotal === 0 ? 100 : Math.floor((r.readDone * 100) / r.readTotal);
}

/** The popover line: quiet when nothing runs or waits. */
export function requestsLine(view: RequestView): { label: string; detail: string; warn: boolean } | undefined {
  const { running, waiting } = view;
  if (!running && !waiting && view.rows.length === 0) return undefined;
  const detail = view.rows.slice(0, 5).map(r => `${r.id}: reading ${r.readDone.toLocaleString("en")} of ${r.readTotal.toLocaleString("en")}, ${r.generated.toLocaleString("en")} generated`).join("\n");
  const counts = [
    running === undefined ? "" : `${running} running`,
    waiting === undefined ? "" : `${waiting} waiting`,
  ].filter(Boolean);
  return { label: counts.join(", ") || "Live requests", detail: detail || "The server reports counts only.", warn: (waiting ?? 0) > 0 };
}
