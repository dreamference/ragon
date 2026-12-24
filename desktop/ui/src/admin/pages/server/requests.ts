// The rows of the running requests on the Admin Server page, read from the `status` action's fields.
// Its counts are always there (`running`, `queue`). The optional `requests` list is one entry per
// request; a node that does not send it shows the counts and a note.

export type WaitReason = "queue" | "memory" | "session" | "other";

export interface RequestRow {
  id: string;
  /** Prompt tokens read so far, and the prompt's length. */
  readDone: number;
  readTotal: number;
  /** Prompt tokens taken from the cache, and tokens generated so far. */
  cached: number;
  generated: number;
  /** Milliseconds waited, 0 for a request that did not wait. */
  waitMs: number;
  reason?: WaitReason;
}

export interface RequestView {
  /** The rows to show, or undefined when the node sent no list. */
  rows: RequestRow[] | undefined;
  /** Whether the node sent more good rows than are shown. */
  more: boolean;
}

export const maxRows = 64;

function whole(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

function reasonOf(value: string): WaitReason {
  return value === "queue" || value === "memory" || value === "session" ? value : "other";
}

function rowOf(value: unknown): RequestRow | undefined {
  if (value === null || typeof value !== "object") return undefined;
  const fields = value as Record<string, unknown>;
  const { id, reason } = fields;
  const readDone = whole(fields.read_done), readTotal = whole(fields.read_total);
  const cached = whole(fields.cached), generated = whole(fields.generated);
  const waitMs = fields.wait_ms === undefined ? 0 : whole(fields.wait_ms);
  if (typeof id !== "string" || !/^[A-Za-z0-9._-]{1,32}$/.test(id)) return undefined;
  if (readDone === undefined || readTotal === undefined || cached === undefined || generated === undefined || waitMs === undefined) return undefined;
  if (readDone > readTotal || cached > readTotal) return undefined;
  if (reason !== undefined && typeof reason !== "string") return undefined;
  return { id, readDone, readTotal, cached, generated, waitMs, ...(reason ? { reason: reasonOf(reason) } : {}) };
}

/** The rows of a `status` reply: malformed ones and repeated ids are dropped, and at most `maxRows` are kept. */
export function requestsOf(status: Record<string, unknown> | undefined): RequestView {
  const list = status?.requests;
  if (!Array.isArray(list)) return { rows: undefined, more: false };
  const rows = new Map<string, RequestRow>();
  for (const entry of list) {
    const row = rowOf(entry);
    if (!row || rows.has(row.id)) continue;
    if (rows.size === maxRows) return { rows: [...rows.values()], more: true };
    rows.set(row.id, row);
  }
  return { rows: [...rows.values()], more: false };
}

/** The part of the prompt read, rounded down; an empty prompt is read. */
export function readShare(row: RequestRow): number {
  return row.readTotal === 0 ? 1 : Math.floor(row.readDone * 100 / row.readTotal) / 100;
}
